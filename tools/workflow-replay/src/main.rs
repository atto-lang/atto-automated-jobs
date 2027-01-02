//! Runs the shell steps of a repository's GitHub workflows on one machine.

use serde_json::Value;
use std::{collections::HashSet, env, fs, path::Path, process::ExitCode, time::Duration};
use workflow_replay::{nightly, plan, report, run, trigger::PullRequest};

const USAGE: &str = "\
workflow-replay plan --source DIR --out FILE [--skip-workflow NAME]...
                     [--changed-files FILE (--base BRANCH | --held-for BRANCH)]
workflow-replay run  --plan FILE --source DIR --repository OWNER/NAME --sha COMMIT
                     [--shard I/N] [--only TEXT] [--skip-file FILE] [--budget-minutes M]
                     [--fresh-target] [--disposable-checkout] [--strict] [--summary FILE]
                     [--step-minutes M] [--jdk NAME=DIR]...
workflow-replay finished LOG...      print the jobs that already have a result
workflow-replay report --source DIR --logs DIR --parts N --issue FILE --run URL --date DAY
                       --comment FILE   update the issue text about failing nightly checks
workflow-replay nightly --source DIR --repository OWNER/NAME --since TIME --run URL --date DAY
                        [--skip-workflow NAME]... [--publish]
                       report the workflows that run each night by themselves

`run` deletes every untracked file in DIR, and the steps may install software.
It therefore starts only on a GitHub runner, or with --disposable-checkout.";

fn main() -> ExitCode {
    match start(env::args().skip(1).collect()) {
        Ok(code) => code,
        Err(message) => {
            eprintln!("{message}");
            ExitCode::from(2)
        }
    }
}

fn start(args: Vec<String>) -> Result<ExitCode, String> {
    let (command, rest) = args.split_first().ok_or(USAGE)?;
    if command == "finished" {
        for path in rest {
            let log = fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?;
            workflow_replay::finished(&log)
                .iter()
                .for_each(|id| println!("{id}"));
        }
        return Ok(ExitCode::SUCCESS);
    }
    let mut options: Vec<(&str, &str)> = vec![];
    let mut words = rest.iter();
    while let Some(word) = words.next() {
        let value = if matches!(
            word.as_str(),
            "--disposable-checkout" | "--fresh-target" | "--strict" | "--publish"
        ) {
            "yes"
        } else {
            words.next().ok_or(USAGE)?
        };
        options.push((word, value));
    }
    let known: &[&str] = match command.as_str() {
        "plan" => &[
            "--source",
            "--out",
            "--skip-workflow",
            "--changed-files",
            "--base",
            "--held-for",
        ],
        "run" => &[
            "--plan",
            "--source",
            "--repository",
            "--sha",
            "--shard",
            "--only",
            "--skip-file",
            "--budget-minutes",
            "--disposable-checkout",
            "--fresh-target",
            "--strict",
            "--summary",
            "--step-minutes",
            "--jdk",
        ],
        "report" => &[
            "--source",
            "--logs",
            "--parts",
            "--issue",
            "--run",
            "--date",
            "--comment",
        ],
        "nightly" => &[
            "--source",
            "--repository",
            "--since",
            "--run",
            "--date",
            "--skip-workflow",
            "--publish",
        ],
        _ => return Err(USAGE.into()),
    };
    if let Some((name, _)) = options.iter().find(|(name, _)| !known.contains(name)) {
        return Err(format!("unknown option {name}\n{USAGE}"));
    }
    let get = |name: &str| options.iter().find(|(n, _)| *n == name).map(|(_, v)| *v);
    let need = |name: &str| get(name).ok_or(format!("{name} is missing\n{USAGE}"));

    let skip: Vec<String> = options
        .iter()
        .filter(|(n, _)| *n == "--skip-workflow")
        .map(|(_, v)| v.to_string())
        .collect();

    if command == "plan" {
        let changed: Option<Vec<String>> = match get("--changed-files") {
            Some(path) => {
                let list = fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?;
                Some(list.lines().map(str::to_string).collect())
            }
            None => None,
        };
        let request = match &changed {
            Some(changed) => Some(PullRequest {
                base: match get("--held-for") {
                    Some(branch) => branch,
                    None => need("--base")?,
                },
                changed,
                held: get("--held-for").is_some(),
            }),
            None => None,
        };
        let plan = plan::build(Path::new(need("--source")?), &skip, request)?;
        let out = need("--out")?;
        fs::write(out, Value::from(plan.jobs.clone()).to_string())
            .map_err(|e| format!("{out}: {e}"))?;
        println!("{} jobs", plan.jobs.len());
        plan.skipped
            .iter()
            .for_each(|line| println!("skipped {line}"));
        plan.not_started
            .iter()
            .for_each(|line| println!("not started {line}"));
        return Ok(ExitCode::SUCCESS);
    }

    if command == "report" {
        let parts = need("--parts")?.parse::<usize>();
        let parts = parts.map_err(|_| "--parts needs a number")?;
        let dir = Path::new(need("--logs")?);
        let logs: Vec<Option<String>> = (1..=parts)
            .map(|n| fs::read(dir.join(format!("part-{n}.log"))).ok())
            .map(|log| log.map(|bytes| String::from_utf8_lossy(&bytes).into_owned()))
            .collect();
        let plan = plan::build(Path::new(need("--source")?), &[], None)?;
        let existing = plan.jobs.iter().map(plan::job_id).collect();
        let issue = need("--issue")?;
        let old = fs::read_to_string(issue).map_err(|e| format!("{issue}: {e}"))?;
        let new = report::update(&old, &logs, &existing, need("--run")?, need("--date")?);
        // An empty file means that nothing fails, or that nothing changed.
        for (file, text) in [(issue, new.body), (need("--comment")?, new.comment)] {
            fs::write(file, text.unwrap_or_default()).map_err(|e| format!("{file}: {e}"))?;
        }
        return Ok(ExitCode::SUCCESS);
    }

    if command == "nightly" {
        let workflows = nightly::scheduled(Path::new(need("--source")?), &skip)?;
        let new = nightly::report(
            &workflows,
            need("--repository")?,
            need("--since")?,
            need("--run")?,
            need("--date")?,
            get("--publish").is_some(),
        )?;
        println!("{} scheduled workflows\n", workflows.len());
        println!(
            "{}",
            new.body
                .as_deref()
                .unwrap_or("No nightly check is known to fail.")
        );
        if let Some(comment) = new.comment {
            println!("\nNew comment:\n\n{comment}");
        }
        return Ok(ExitCode::SUCCESS);
    }

    if !run::on_github() && get("--disposable-checkout").is_none() {
        return Err(
            "refusing to wipe a checkout outside a GitHub runner; see --disposable-checkout".into(),
        );
    }
    let (shard, shards) = get("--shard")
        .unwrap_or("0/1")
        .split_once('/')
        .and_then(|(i, n)| Some((i.parse::<usize>().ok()?, n.parse::<usize>().ok()?)))
        .filter(|(i, n)| i < n)
        .ok_or("--shard must look like 0/10")?;
    let file = need("--plan")?;
    let text = fs::read_to_string(file).map_err(|e| format!("{file}: {e}"))?;
    let jobs: Vec<Value> = serde_json::from_str(&text).map_err(|e| format!("{file}: {e}"))?;
    let finished: HashSet<String> = match get("--skip-file") {
        Some(path) => {
            let list = fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?;
            list.lines().map(str::to_string).collect()
        }
        None => HashSet::new(),
    };
    let only = get("--only").unwrap_or("");
    let wanted = jobs
        .into_iter()
        .filter(|job| plan::job_id(job).contains(only));
    let wanted = wanted.filter(|job| !finished.contains(&plan::job_id(job)));
    let mine: Vec<Value> = wanted
        .enumerate()
        .filter(|(i, _)| i % shards == shard)
        .map(|(_, job)| job)
        .collect();
    let minutes = |name: &str, usual: u64| -> Result<u64, String> {
        get(name).map_or(Ok(usual), |v| {
            v.parse().map_err(|_| format!("{name} needs a number"))
        })
    };
    let source = fs::canonicalize(need("--source")?).map_err(|e| e.to_string())?;
    let jdks = options
        .iter()
        .filter(|(name, _)| *name == "--jdk")
        .map(|(_, v)| {
            v.split_once('=')
                .map(|(n, d)| (n.to_string(), d.to_string()))
        })
        .collect::<Option<Vec<_>>>()
        .ok_or("--jdk must look like temurin-25=DIR")?;
    let options = run::Options {
        jdks,
        source: source.display().to_string(),
        repository: need("--repository")?.into(),
        sha: need("--sha")?.into(),
        budget: Duration::from_secs(60 * minutes("--budget-minutes", 120)?),
        finished,
        fresh_target: get("--fresh-target").is_some(),
        strict: get("--strict").is_some(),
        step_minutes: minutes("--step-minutes", 20)?,
        summary: get("--summary").map(str::to_string),
    };
    Ok(if run::run(&mine, &options)? == 0 {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}
