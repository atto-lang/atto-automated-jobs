//! Keeps one issue text with the nightly checks that fail.
//!
//! A nightly run covers only what changed, so a check that did not run says nothing
//! about an earlier failure. An entry therefore stays until the same check passes, or
//! until its job no longer exists.

use std::collections::{BTreeMap, BTreeSet, HashSet};

const ENTRY: &str = "- `";
pub(crate) const SILENT: &str = "**No complete result:** ";
/// GitHub refuses an issue text of more than 65536 characters.
const LIMIT: usize = 60_000;

/// What one part of the run said about its jobs.
#[derive(Default)]
pub struct Results {
    pub passed: BTreeSet<String>,
    /// Job and the step that failed.
    pub failed: BTreeMap<String, String>,
    /// The part reached its end.
    pub complete: bool,
}

/// What is known after a night, whatever it was read from.
pub struct Night<'a> {
    pub passed: BTreeSet<String>,
    /// Check, the step that failed, and the run that shows it.
    pub failed: BTreeMap<String, (String, String)>,
    /// All checks that the repository has now.
    pub existing: HashSet<String>,
    /// One line about checks without a result, or nothing. A comment is written when
    /// this line changes, so it should not hold anything that differs every night.
    pub silence: String,
    /// More about the silence, for the issue text only.
    pub silence_details: String,
    /// What to say when the silence is over.
    pub silence_over: &'a str,
    pub intro: String,
    pub run: &'a str,
    pub date: &'a str,
}

pub struct Report {
    /// The new issue text, or nothing if the issue can be closed.
    pub body: Option<String>,
    /// What changed since the old text, or nothing if all is as before.
    pub comment: Option<String>,
}

/// An entry keeps its job name between backticks, so a name cannot contain one.
pub(crate) fn key(id: &str) -> String {
    id.replace('`', "'")
}

pub fn results(log: &str) -> Results {
    let mut all = Results::default();
    let mut output_of_failed_step = false;
    for line in log.lines() {
        if output_of_failed_step {
            output_of_failed_step = line != ">>>";
        } else if line.starts_with("<<<LOG ") {
            output_of_failed_step = true;
        } else if let Some((_, id)) = line.strip_prefix("PASS ").and_then(|l| l.split_once("s ")) {
            all.passed.insert(key(id));
        } else if let Some((_, rest)) = line.strip_prefix("FAIL ").and_then(|l| l.split_once("s "))
        {
            let (id, step) = rest.split_once(" :: ").unwrap_or((rest, ""));
            all.failed.insert(key(id), step.into());
        } else if let Some(rest) = line.strip_prefix("UNKNOWN ") {
            // Printed after the result, which is then not to be trusted.
            all.passed
                .remove(&key(rest.split(" :: ").next().unwrap_or(rest)));
        } else if let Some(counts) = line.strip_prefix("SUMMARY ") {
            all.complete = counts.ends_with(" notrun=0");
        }
    }
    all
}

/// `logs` has one entry per part, without a log if the part left none.
/// `existing` holds the names of all jobs that the repository has now.
pub fn update(
    old: &str,
    logs: &[Option<String>],
    existing: &HashSet<String>,
    run: &str,
    date: &str,
) -> Report {
    let parts: Vec<Option<Results>> = logs.iter().map(|l| l.as_deref().map(results)).collect();
    let silent: Vec<String> = parts
        .iter()
        .enumerate()
        .filter(|(_, part)| !part.as_ref().is_some_and(|p| p.complete))
        .map(|(i, _)| format!("part {}", i + 1))
        .collect();

    let mut night = Night {
        passed: BTreeSet::new(),
        failed: BTreeMap::new(),
        existing: existing.iter().map(|id| key(id)).collect(),
        silence: String::new(),
        silence_details: String::new(),
        silence_over: "All parts gave a complete result again.",
        intro: "The nightly run found checks that fail on `main`. This text is updated by \
            `combined-pr-check.yml`; please do not edit the list.\n\n\
            A check leaves the list when it passes. The nightly run only repeats checks whose \
            files changed, so a repaired check can stay here until it runs again.\n"
            .into(),
        run,
        date,
    };
    if !silent.is_empty() {
        night.silence = format!("{SILENT}{} of {}", silent.join(", "), logs.len());
        night.silence_details = format!(
            " ([run]({run})). Checks of these parts may not have run, so an earlier entry stays."
        );
    }
    for part in parts.into_iter().flatten() {
        night.passed.extend(part.passed);
        let failed = part.failed.into_iter();
        night
            .failed
            .extend(failed.map(|(id, step)| (id, (step, run.to_string()))));
    }
    merge(old, &night)
}

/// Brings the old issue text up to date.
pub fn merge(old: &str, night: &Night) -> Report {
    let Night {
        silence, run, date, ..
    } = night;
    let before: BTreeMap<String, String> = old
        .lines()
        .filter_map(|line| {
            let id = line.strip_prefix(ENTRY)?.split('`').next()?;
            Some((id.to_string(), line.to_string()))
        })
        .collect();
    let mut now = before.clone();
    now.retain(|id, _| !night.passed.contains(id));
    for (id, (step, url)) in &night.failed {
        // Between backticks, so that a name such as `@team` or `#12` stays plain text.
        let step: String = step.chars().filter(|c| *c != '`').take(100).collect();
        now.entry(id.clone())
            .or_insert_with(|| format!("{ENTRY}{id}`: `{step}`, [since {date}]({url})"));
    }
    now.retain(|id, _| night.existing.contains(id));

    let names = |ids: Vec<&String>| -> String {
        let shown: Vec<String> = ids.iter().take(50).map(|id| format!("- `{id}`")).collect();
        let rest = ids.len().saturating_sub(50);
        let more = if rest > 0 {
            format!("\n- and {rest} more")
        } else {
            String::new()
        };
        shown.join("\n") + &more
    };
    let silence_before = old
        .lines()
        .find(|l| l.starts_with(SILENT))
        .map_or("", |l| l.split(" ([").next().unwrap_or(l));
    let mut news = vec![];
    for (title, ids) in [
        (
            "Now failing",
            now.keys().filter(|id| !before.contains_key(*id)).collect(),
        ),
        (
            "Passing again, or removed",
            before
                .keys()
                .filter(|id| !now.contains_key(*id))
                .collect::<Vec<_>>(),
        ),
    ] {
        if !ids.is_empty() {
            news.push(format!("**{title}:**\n{}", names(ids)));
        }
    }
    if *silence != silence_before {
        news.push(if silence.is_empty() {
            night.silence_over.into()
        } else {
            silence.clone()
        });
    }
    let comment =
        (!news.is_empty()).then(|| format!("[Nightly run]({run})\n\n{}", news.join("\n\n")));
    if now.is_empty() && silence.is_empty() {
        return Report {
            body: None,
            comment,
        };
    }

    let mut head = night.intro.clone();
    if !silence.is_empty() {
        head += &format!("\n{silence}{}\n", night.silence_details);
    }
    let list = |lines: Vec<String>| format!("{head}\n{}\n", lines.join("\n"));
    let mut body = list(now.values().cloned().collect());
    if body.len() > LIMIT {
        body = list(now.keys().map(|id| format!("{ENTRY}{id}`")).collect());
    }
    Report {
        body: Some(body),
        comment,
    }
}
