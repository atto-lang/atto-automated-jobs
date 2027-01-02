//! Reads the latest result of every workflow that runs each night by itself, and keeps
//! one issue with those that fail.

use crate::report::{key, merge, Night, Report, SILENT};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Write,
    path::Path,
    process::{Command, Stdio},
};

const TITLE: &str = "Nightly checks are failing on main";

/// The workflows with a schedule, and whether each is due every day.
pub fn scheduled(source: &Path, skip: &[String]) -> Result<BTreeMap<String, bool>, String> {
    let dir = source.join(".github/workflows");
    let mut found = BTreeMap::new();
    for entry in fs::read_dir(&dir).map_err(|e| format!("{}: {e}", dir.display()))? {
        let name = entry.map_err(|e| e.to_string())?.file_name();
        let name = name.to_string_lossy().into_owned();
        if !(name.ends_with(".yml") || name.ends_with(".yaml")) || skip.contains(&name) {
            continue;
        }
        let text = fs::read_to_string(dir.join(&name)).map_err(|e| format!("{name}: {e}"))?;
        if let Some(daily) = schedule(&text).map_err(|e| format!("{name}: {e}"))? {
            found.insert(name, daily);
        }
    }
    Ok(found)
}

/// Nothing without a schedule, else whether one of its times is due every day.
pub fn schedule(workflow: &str) -> Result<Option<bool>, String> {
    let yaml: serde_yaml_ng::Value =
        serde_yaml_ng::from_str(workflow).map_err(|e| e.to_string())?;
    let Some(times) = yaml.get("on").and_then(|on| on.get("schedule")) else {
        return Ok(None);
    };
    let times = times.as_sequence().ok_or("`schedule` is not a list")?;
    Ok(Some(times.iter().any(|time| {
        let cron = time.get("cron").and_then(|c| c.as_str()).unwrap_or("");
        let fields: Vec<&str> = cron.split_whitespace().collect();
        fields.len() == 5 && fields[2..] == ["*", "*", "*"]
    })))
}

/// What the jobs of an unsuccessful run say.
pub enum Jobs {
    /// The job and step that failed.
    Failed(String),
    /// GitHub started no step, for example because the queue was full. That says
    /// nothing about the check.
    NothingRan,
}

/// `runs` are finished and unfinished runs on the main branch, in any order.
/// `jobs` is asked only about the unsuccessful runs that matter.
pub fn read<'a>(
    workflows: &BTreeMap<String, bool>,
    runs: &[Value],
    jobs: &mut dyn FnMut(u64) -> Result<Jobs, String>,
    run: &'a str,
    date: &'a str,
) -> Result<Night<'a>, String> {
    let text = |run: &Value, name: &str| run[name].as_str().unwrap_or("").to_string();
    let mut passed = BTreeSet::new();
    let mut failed = BTreeMap::new();
    let mut silent = vec![];
    for (file, daily) in workflows {
        let path = format!(".github/workflows/{file}");
        let mut mine: Vec<&Value> = runs
            .iter()
            .filter(|run| text(run, "path").split('@').next() == Some(path.as_str()))
            .collect();
        // Times look like 2027-01-01T04:37:00Z, so text order is time order.
        mine.sort_by_key(|run| std::cmp::Reverse(text(run, "created_at")));
        let mut reason = None;
        let mut known = false;
        for one in mine {
            let day = text(one, "created_at").chars().take(10).collect::<String>();
            let why = match (
                text(one, "status").as_str(),
                text(one, "conclusion").as_str(),
            ) {
                ("completed", "success") => {
                    passed.insert(key(file));
                    known = true;
                    break;
                }
                ("completed", "failure" | "timed_out" | "startup_failure") => {
                    let id = one["id"].as_u64().ok_or("a run has no number")?;
                    match jobs(id)? {
                        Jobs::Failed(step) => {
                            failed.insert(key(file), (step, text(one, "html_url")));
                            known = true;
                            break;
                        }
                        Jobs::NothingRan => "no step was started".to_string(),
                    }
                }
                ("completed", other) => other.replace('_', " "),
                (other, _) => other.replace('_', " "),
            };
            reason.get_or_insert(format!("[{why}, {day}]({})", text(one, "html_url")));
        }
        if !known && *daily {
            let reason = reason.unwrap_or("no run".into());
            silent.push(format!("  - {file}: {reason}"));
        }
    }
    let (silence, silence_details) = if silent.is_empty() {
        Default::default()
    } else {
        let shown = silent.len().min(150);
        let more = silent.len() - shown;
        let more = if more > 0 {
            format!("\n  - and {more} more")
        } else {
            String::new()
        };
        (
            format!("{SILENT}some checks have not finished in the last two days"),
            format!(
                " ([{} of {}]({run})). An earlier entry for them stays in the list.\n\n\
                 <details><summary>Checks without a result</summary>\n\n{}{more}\n\n</details>",
                silent.len(),
                workflows.len(),
                silent[..shown].join("\n")
            ),
        )
    };
    Ok(Night {
        passed,
        failed,
        existing: workflows.keys().map(|file| key(file)).collect(),
        silence,
        silence_details,
        silence_over: "Every nightly check has a recent result again.",
        intro: format!(
            "This issue lists the nightly checks that fail on `main`. The text is rewritten \
             every day, last on {date}; please do not edit it.\n\n\
             A check leaves the list when it passes. To check a repair at once, start its \
             workflow by hand on `main`.\n"
        ),
        run,
        date,
    })
}

fn gh(args: &[&str], input: Option<&str>) -> Result<String, String> {
    let mut child = Command::new("gh")
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("gh: {e}"))?;
    let mut stdin = child.stdin.take().ok_or("gh: no input")?;
    stdin
        .write_all(input.unwrap_or("").as_bytes())
        .map_err(|e| format!("gh: {e}"))?;
    drop(stdin);
    let output = child.wait_with_output().map_err(|e| format!("gh: {e}"))?;
    if !output.status.success() {
        let error = String::from_utf8_lossy(&output.stderr).into_owned();
        return Err(format!(
            "gh {}: {error}",
            args[..2.min(args.len())].join(" ")
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

fn runs(repository: &str, since: &str) -> Result<Vec<Value>, String> {
    let mut all = vec![];
    // A repair can also be checked by hand.
    for event in ["schedule", "workflow_dispatch"] {
        let url = format!(
            "repos/{repository}/actions/runs?event={event}&branch=main&per_page=100&created=%3E%3D{since}"
        );
        let lines = gh(
            &[
                "api",
                "--paginate",
                &url,
                "--jq",
                ".workflow_runs[] | {id, path, status, conclusion, created_at, html_url} | tojson",
            ],
            None,
        )?;
        for line in lines.lines() {
            all.push(serde_json::from_str(line).map_err(|e| format!("runs: {e}"))?);
        }
    }
    Ok(all)
}

/// Reads the answer of GitHub about the jobs of one run.
pub fn judge(answer: &Value) -> Jobs {
    let jobs = answer["jobs"].as_array().map_or(&[][..], Vec::as_slice);
    let ran = |job: &&Value| job["steps"].as_array().is_some_and(|s| !s.is_empty());
    let ended = |names: &[&str]| {
        let mut ran = jobs.iter().filter(ran);
        ran.find(|job| names.contains(&job["conclusion"].as_str().unwrap_or("")))
    };
    // A job that runs out of time can be called cancelled.
    let Some(job) = ended(&["failure", "timed_out"]).or_else(|| ended(&["cancelled"])) else {
        return Jobs::NothingRan;
    };
    let steps = job["steps"].as_array().into_iter().flatten();
    let step = steps
        .filter(|s| !matches!(s["conclusion"].as_str(), Some("success" | "skipped")))
        .find_map(|s| s["name"].as_str())
        .unwrap_or("unknown step");
    Jobs::Failed(format!(
        "{} / {step}",
        job["name"].as_str().unwrap_or("job")
    ))
}

/// Returns the new issue text. Only with `publish` is anything changed on GitHub.
pub fn report(
    workflows: &BTreeMap<String, bool>,
    repository: &str,
    since: &str,
    run: &str,
    date: &str,
    publish: bool,
) -> Result<Report, String> {
    let issues = format!(
        "repos/{repository}/issues?state=open&creator=github-actions%5Bbot%5D&per_page=100"
    );
    let wanted = format!("[.[] | select(.title == \"{TITLE}\")][0] | {{number, body}} | tojson");
    let issue: Value = serde_json::from_str(&gh(&["api", &issues, "--jq", &wanted], None)?)
        .map_err(|e| format!("issue: {e}"))?;
    let runs = runs(repository, since)?;
    let mut jobs = |id: u64| {
        let url = format!("repos/{repository}/actions/runs/{id}/jobs?per_page=100");
        let answer = gh(&["api", &url], None)?;
        let answer = serde_json::from_str(&answer).map_err(|e| format!("jobs of {id}: {e}"))?;
        Ok(judge(&answer))
    };
    let night = read(workflows, &runs, &mut jobs, run, date)?;
    let new = merge(issue["body"].as_str().unwrap_or(""), &night);
    if !publish {
        return Ok(new);
    }
    let on = ["-R", repository];
    let Some(number) = issue["number"].as_u64().map(|n| n.to_string()) else {
        if let Some(body) = &new.body {
            let create = ["issue", "create", on[0], on[1], "--title", TITLE];
            gh(&[&create[..], &["--body-file", "-"]].concat(), Some(body))?;
        }
        return Ok(new);
    };
    let change = |what: &str, text: &str| {
        let words = ["issue", what, &number, on[0], on[1], "--body-file", "-"];
        gh(&words, Some(text)).map(drop)
    };
    if let Some(comment) = &new.comment {
        change("comment", comment)?;
    }
    match &new.body {
        Some(body) => change("edit", body)?,
        None => gh(&["issue", "close", &number, on[0], on[1]], None).map(drop)?,
    }
    Ok(new)
}
