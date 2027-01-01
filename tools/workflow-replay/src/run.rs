//! Runs planned jobs one after another in a single checkout.

use crate::expr::{expand, should_run, Context};
use crate::java;
use crate::plan::{job_id, text};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use std::{env, fs, path::Path};

const MIN_FREE_GB: u64 = 9;
const MEMORY_GROUP: &str = "/sys/fs/cgroup/workflow-replay";
/// Memory that stays available to the runner itself.
const KEEP_FREE_KB: u64 = 3 << 20;

pub struct Options {
    pub source: String,
    pub repository: String,
    pub sha: String,
    pub budget: Duration,
    pub finished: HashSet<String>,
    /// Also delete Rust build folders between jobs.
    pub fresh_target: bool,
    /// A job whose result depends on something the tool does not know fails.
    pub strict: bool,
    /// No step may take longer, whatever its job allows.
    pub step_minutes: u64,
    /// The installed Java versions by name, such as `temurin-25`.
    pub jdks: Vec<(String, String)>,
    /// A Markdown table with one row per job is added to this file.
    pub summary: Option<String>,
}

struct Failure {
    step: String,
    code: String,
    log: String,
}

/// Returns the number of jobs that did not pass.
pub fn run(jobs: &[Value], opt: &Options) -> Result<usize, String> {
    let started = Instant::now();
    let name = opt.repository.rsplit('/').next().unwrap_or_default();
    if opt.strict && Path::new(&opt.source).file_name() != Some(name.as_ref()) {
        return Err(format!(
            "the checkout folder must be called {name}, as on GitHub; some checks read it"
        ));
    }
    limit_memory()?;
    let mut actions = HashMap::new();
    let (mut pass, mut fail, mut not_run) = (0, 0, 0);
    let mut table =
        String::from("| Result | Check | Time | First failing step |\n| --- | --- | --- | --- |\n");
    let mut row = |result: &str, id: &str, secs: u64, step: &str| {
        let cell = |s: &str| s.replace('|', "\\|").replace(['\n', '\r'], " ");
        table += &format!("| {result} | {} | {secs}s | {} |\n", cell(id), cell(step));
    };
    for job in jobs
        .iter()
        .filter(|job| !opt.finished.contains(&job_id(job)))
    {
        let id = job_id(job);
        if started.elapsed() > opt.budget {
            not_run += 1;
            println!("NOT_RUN {id}");
            row("not run", &id, 0, "");
            continue;
        }
        let begin = Instant::now();
        let mut unknown = vec![];
        let mut failure = None;
        if starts(job, opt, &mut unknown) {
            if opt.strict {
                failure = missing_action(job, &mut actions);
            }
            if failure.is_none() {
                failure = run_job(job, opt, &mut unknown)?;
                stop_leftovers(&id);
            }
        } else if unknown.is_empty() {
            println!("SKIP {id} :: {}", text(&job["if"]));
            row("skipped", &id, 0, "");
            continue;
        }
        if opt.strict && failure.is_none() && !unknown.is_empty() {
            failure = Some(Failure {
                step: "something this tool does not know".into(),
                code: "none".into(),
                log: unknown.join("\n"),
            });
        }
        let secs = begin.elapsed().as_secs();
        match &failure {
            None => {
                pass += 1;
                println!("PASS {secs}s {id}");
                row("pass", &id, secs, "");
            }
            Some(f) => {
                fail += 1;
                println!("FAIL {secs}s {id} :: {} (exit {})", f.step, f.code);
                println!("<<<LOG {id}\n{}\n>>>", f.log.trim_end());
                row("**fail**", &id, secs, &f.step);
            }
        }
        for expression in unknown {
            println!("UNKNOWN {id} :: {expression}");
        }
    }
    println!("SUMMARY pass={pass} fail={fail} notrun={not_run}");
    if let Some(path) = &opt.summary {
        let old = read(path);
        fs::write(path, format!("{old}{table}\n")).map_err(|e| format!("{path}: {e}"))?;
    }
    Ok(fail + not_run)
}

/// GitHub fetches every action before the first step and fails the job if one does not exist.
fn missing_action(job: &Value, known: &mut HashMap<String, Result<(), String>>) -> Option<Failure> {
    let steps = job["steps"].as_array().into_iter().flatten();
    for action in steps.filter_map(|step| step["uses"].as_str()) {
        let Some((path, version)) = action.split_once('@').filter(|(p, _)| !p.starts_with('.'))
        else {
            continue;
        };
        let repository: Vec<&str> = path.splitn(3, '/').take(2).collect();
        let found = known.entry(action.into()).or_insert_with(|| {
            let script =
                "d=$(mktemp -d) && trap 'rm -rf \"$d\"' EXIT && git init -q --bare \"$d\" && \
                git -C \"$d\" fetch -q --depth 1 --filter=tree:0 \"$1\" \"$2\"";
            let url = format!("https://github.com/{}.git", repository.join("/"));
            let out = Command::new("bash")
                .args(["-c", script, "bash", &url, version])
                .env("GIT_TERMINAL_PROMPT", "0")
                .output();
            match out {
                Ok(out) if out.status.success() => Ok(()),
                Ok(out) => Err(String::from_utf8_lossy(&out.stderr).into_owned()),
                Err(e) => Err(e.to_string()),
            }
        });
        if let Err(reason) = found {
            return Some(Failure {
                step: format!("Set up job: cannot fetch {action}"),
                code: "none".into(),
                log: reason.clone(),
            });
        }
    }
    None
}

/// Whether the condition of the job itself holds. Plans for a pull request carry it.
fn starts(job: &Value, opt: &Options, unknown: &mut Vec<String>) -> bool {
    let ctx = Context {
        matrix: &job["matrix"],
        env: &env::vars().collect(),
        outputs: &HashMap::new(),
        sha: &opt.sha,
        repository: &opt.repository,
        temp: "",
    };
    should_run(&job["if"], false, &ctx, unknown)
}

fn run_job(
    job: &Value,
    opt: &Options,
    unknown: &mut Vec<String>,
) -> Result<Option<Failure>, String> {
    let src = &opt.source;
    let temp = env::temp_dir()
        .join("workflow-replay")
        .display()
        .to_string();
    let _ = fs::remove_dir_all(&temp);
    let control = format!("{temp}/ctl");
    fs::create_dir_all(&control).map_err(|e| format!("{control}: {e}"))?;
    reset_checkout(opt)?;

    let mut vars: HashMap<String, String> = env::vars().filter(|(k, _)| !is_secret(k)).collect();
    for (key, value) in [
        ("CI", "true"),
        ("CARGO_TERM_COLOR", "never"),
        ("GITHUB_EVENT_NAME", "pull_request"),
        ("GITHUB_WORKSPACE", src),
        ("GITHUB_SHA", &opt.sha),
        ("GITHUB_REPOSITORY", &opt.repository),
        ("RUNNER_TEMP", &temp),
    ] {
        vars.insert(key.into(), value.into());
    }
    let mut outputs = HashMap::new();
    let expand_in = |source: &str,
                     vars: &HashMap<String, String>,
                     outputs: &HashMap<_, _>,
                     unknown: &mut Vec<String>| {
        let ctx = Context {
            matrix: &job["matrix"],
            env: vars,
            outputs,
            sha: &opt.sha,
            repository: &opt.repository,
            temp: &temp,
        };
        expand(source, &ctx, unknown)
    };
    for (key, value) in job["env"].as_object().into_iter().flatten() {
        let value = expand_in(&text(value), &vars, &outputs, unknown);
        vars.insert(key.clone(), value);
    }

    let mut failure: Option<Failure> = None;
    for step in job["steps"].as_array().into_iter().flatten() {
        let ctx = Context {
            matrix: &job["matrix"],
            env: &vars,
            outputs: &outputs,
            sha: &opt.sha,
            repository: &opt.repository,
            temp: &temp,
        };
        if !should_run(&step["if"], failure.is_some(), &ctx, unknown) {
            continue;
        }
        let body = match step["uses"].as_str() {
            None => text(&step["run"]),
            Some(action) => match action_script(action, &step["with"], opt) {
                Some(Action::Script(script)) => script,
                Some(Action::PrependPath(dir)) => {
                    prepend_path(&mut vars, &dir);
                    continue;
                }
                None => {
                    if opt.strict
                        && !WITHOUT_EFFECT.contains(&action.split('@').next().unwrap_or(""))
                    {
                        unknown.push(format!("uses {action}"));
                    }
                    continue;
                }
            },
        };
        let mut step_vars = vars.clone();
        for (key, value) in step["env"].as_object().into_iter().flatten() {
            step_vars.insert(
                key.clone(),
                expand_in(&text(value), &vars, &outputs, unknown),
            );
        }
        for (key, file) in [
            ("GITHUB_ENV", "env"),
            ("GITHUB_PATH", "path"),
            ("GITHUB_OUTPUT", "out"),
            ("GITHUB_STEP_SUMMARY", "summary"),
        ] {
            let path = format!("{control}/{file}");
            fs::write(&path, "").map_err(|e| format!("{path}: {e}"))?;
            step_vars.insert(key.into(), path);
        }
        let script = expand_in(&body, &vars, &outputs, unknown);

        let own = |key: &str| {
            if step[key].is_null() {
                &job[key]
            } else {
                &step[key]
            }
        };
        let shell = if step["uses"].is_null() {
            text(own("shell"))
        } else {
            String::new()
        };
        let Some((file, script, program)) = shell_command(&shell, &script, &control) else {
            unknown.push(format!("shell {shell}"));
            continue;
        };
        fs::write(file, script).map_err(|e| e.to_string())?;
        let dir = expand_in(&text(own("wd")), &vars, &outputs, unknown);
        let dir = Path::new(src).join(dir);
        let limit = job["timeout"]
            .as_u64()
            .unwrap_or(opt.step_minutes)
            .min(opt.step_minutes)
            * 60;
        let join = if on_github() {
            format!("echo $$ | sudo -n tee {MEMORY_GROUP}/cgroup.procs >/dev/null || exit 125; ")
        } else {
            String::new()
        };
        let command = format!(
            "{join}exec timeout -k 10 {limit} \
             {program} > {control}/log 2>&1"
        );
        let status = Command::new("bash")
            .args(["-c", &command])
            .current_dir(&dir)
            .env_clear()
            .envs(&step_vars)
            .stdin(Stdio::null())
            .status();
        for line in read(&format!("{control}/env")).lines() {
            if let Some((key, value)) = line.split_once('=') {
                vars.insert(key.into(), value.into());
            }
        }
        if let Some(id) = step["id"].as_str() {
            let written = read(&format!("{control}/out"));
            // A value over several lines is not supported, so the step stays unknown.
            if !written.lines().any(|line| !line.contains('=')) {
                let pairs = written.lines().filter_map(|line| line.split_once('='));
                let pairs = pairs.map(|(k, v)| (k.to_string(), v.to_string()));
                outputs.insert(id.to_string(), pairs.collect());
            }
        }
        for line in read(&format!("{control}/path"))
            .lines()
            .filter(|l| !l.is_empty())
        {
            prepend_path(&mut vars, line);
        }
        let code = match status {
            Ok(status) if status.success() => continue,
            Ok(status) => status.code().map_or("signal".into(), |c| c.to_string()),
            Err(e) => format!("could not start in {}: {e}", dir.display()),
        };
        if failure.is_none() && step["coe"] != json!(true) {
            let step = label(step);
            failure = Some(Failure {
                step,
                code,
                log: tail(&read(&format!("{control}/log")), 45),
            });
        }
    }
    Ok(failure)
}

/// Actions that change nothing a later step of the same job could see.
const WITHOUT_EFFECT: [&str; 4] = [
    "actions/checkout",
    "actions/upload-artifact",
    "actions/cache",
    "actions/setup-node",
];

/// The script file, its text and the command that runs it, as on GitHub's Linux runners.
fn shell_command(shell: &str, script: &str, control: &str) -> Option<(String, String, String)> {
    let file = format!("{control}/step.sh");
    Some(match shell {
        "" => {
            let program = format!("bash --noprofile --norc -e {file}");
            (file, script.into(), program)
        }
        "bash" => {
            let program = format!("bash --noprofile --norc -eo pipefail {file}");
            (file, script.into(), program)
        }
        "sh" => {
            let program = format!("sh -e {file}");
            (file, script.into(), program)
        }
        "pwsh" => {
            let file = format!("{control}/step.ps1");
            let script = format!(
                "$ErrorActionPreference = 'stop'\n{script}\n\
                 if ((Test-Path -LiteralPath variable:\\LASTEXITCODE)) {{ exit $LASTEXITCODE }}\n"
            );
            let program = format!("pwsh -command \". '{file}'\"");
            (file, script, program)
        }
        _ => return None,
    })
}

enum Action {
    Script(String),
    PrependPath(String),
}

/// The actions whose effect later steps rely on. Uploads and caches are left out.
fn action_script(action: &str, with: &Value, opt: &Options) -> Option<Action> {
    let (name, version) = action.split_once('@').unwrap_or((action, ""));
    match name {
        "actions/checkout" => {
            let repository = with["repository"].as_str().unwrap_or(&opt.repository);
            let reference = with["ref"].as_str().unwrap_or("HEAD");
            Some(Action::Script(match with["path"].as_str() {
                Some(path) => format!(
                    "git init -q '{path}' && cd '{path}' && git fetch -q --depth 1 \
                     'https://github.com/{repository}.git' '{reference}' && git checkout -q FETCH_HEAD"
                ),
                // The checkout is already there; some jobs also need its history.
                None if text(&with["fetch-depth"]) == "0" => {
                    "if [ -f .git/shallow ]; then git fetch -q --unshallow origin; fi\n\
                     git fetch -q origin main:refs/remotes/origin/main"
                        .into()
                }
                None => return None,
            }))
        }
        "actions/setup-node" => node_directory().map(Action::PrependPath),
        "actions/setup-dotnet" => Some(Action::Script(installed(
            "dotnet --list-sdks",
            &with["dotnet-version"],
        ))),
        "actions/setup-python" => Some(Action::Script(installed(
            "python3 --version | cut -d ' ' -f 2",
            &with["python-version"],
        ))),
        "dtolnay/rust-toolchain" => {
            let toolchain = match with["toolchain"].as_str() {
                Some(toolchain) => toolchain,
                None if version.len() == 40 || version == "master" => "stable",
                None => version,
            };
            // Only a GitHub runner's default may change; other machines keep their own.
            let select = if on_github() {
                format!("rustup default {toolchain}")
            } else {
                format!("echo RUSTUP_TOOLCHAIN={toolchain} >> \"$GITHUB_ENV\"")
            };
            let list = |flag: &str, key: &str| {
                let items = text(&with[key]).replace(char::is_whitespace, "");
                if items.is_empty() {
                    items
                } else {
                    format!(" {flag} {items}")
                }
            };
            Some(Action::Script(format!(
                "rustup toolchain install {toolchain} --profile minimal{}{} && {select}",
                list("-c", "components"),
                list("-t", "targets")
            )))
        }
        // Without a list of Javas, only a strict run needs to know that one is missing.
        _ if opt.jdks.is_empty() && !opt.strict => None,
        _ => java::select(name, with, &opt.jdks).map(Action::Script),
    }
}

/// Fails unless the machine already has each version; the caller installs them once.
fn installed(list: &str, versions: &Value) -> String {
    let versions = text(versions);
    let checks = versions.split_whitespace().map(|version| {
        let wanted = version.trim_end_matches(['x', '.']).replace('.', "\\.");
        format!(
            "{list} | grep -qE '^{wanted}([. ]|$)' || \
             {{ echo 'version {version} is not installed here'; {list}; exit 1; }}\n"
        )
    });
    checks.collect()
}

/// The newest Node 22 that GitHub's Ubuntu image carries.
fn node_directory() -> Option<String> {
    let root = "/opt/hostedtoolcache/node";
    let versions = fs::read_dir(root)
        .ok()?
        .filter_map(|e| e.ok()?.file_name().into_string().ok());
    let newest = versions.filter(|v| v.starts_with("22.")).max_by_key(|v| {
        v.split('.')
            .map(|n| n.parse().unwrap_or(0))
            .collect::<Vec<u32>>()
    })?;
    Some(format!("{root}/{newest}/x64/bin"))
}

/// Puts a memory limit on all steps. Without it, one step that runs out of memory
/// stops the whole runner, and the results of the batch end there.
fn limit_memory() -> Result<(), String> {
    if !on_github() {
        return Ok(());
    }
    let total = read("/proc/meminfo");
    let total = total
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1));
    let total: u64 = total
        .and_then(|kb| kb.parse().ok())
        .ok_or("cannot read /proc/meminfo")?;
    let limit = total.saturating_sub(KEEP_FREE_KB).max(total / 2) * 1024;
    let script = format!(
        "set -e; sudo -n mkdir -p {MEMORY_GROUP}\n\
         echo {limit} | sudo -n tee {MEMORY_GROUP}/memory.max\n\
         echo 0 | sudo -n tee {MEMORY_GROUP}/memory.swap.max"
    );
    let out = Command::new("bash")
        .args(["-c", &script])
        .output()
        .map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(format!(
            "cannot limit memory: {}",
            String::from_utf8_lossy(&out.stderr)
        ));
    }
    println!("memory limit for steps: {} MB", limit >> 20);
    Ok(())
}

/// Stops processes that a job left running. On GitHub every job has its own
/// machine; here they would take memory from the jobs that follow.
fn stop_leftovers(id: &str) {
    if !on_github() {
        return;
    }
    let script = format!(
        "pids=$(paste -sd, {MEMORY_GROUP}/cgroup.procs); test -n \"$pids\" || exit 0\n\
         ps -o rss=,comm= -p \"$pids\" | sort -rn | head -5\n\
         echo 1 | sudo -n tee {MEMORY_GROUP}/cgroup.kill >/dev/null"
    );
    match Command::new("bash").args(["-c", &script]).output() {
        Ok(out) => {
            for line in String::from_utf8_lossy(&out.stdout).lines() {
                println!("LEFT_RUNNING {id} :: {} (KB, name)", line.trim());
            }
            if !out.status.success() {
                println!("cannot stop leftovers of {id}");
            }
        }
        Err(e) => println!("cannot stop leftovers of {id}: {e}"),
    }
}

fn reset_checkout(opt: &Options) -> Result<(), String> {
    // An earlier job may have chosen another toolchain.
    let default = if on_github() {
        "rustup default stable >/dev/null 2>&1\n"
    } else {
        ""
    };
    let script = format!(
        "{default}free=$(df -Pk . | awk 'NR==2 {{ print int($4 / 1048576) }}')\n\
         if [ \"$free\" -lt {MIN_FREE_GB} ]; then find . -name target -type d -prune -exec rm -rf {{}} +; fi\n\
         git checkout -qf '{}' && git clean -ffdxq{}\n\
         grep -qx 'target/' .git/info/exclude 2>/dev/null || {{ mkdir -p .git/info && echo 'target/' >> .git/info/exclude; }}",
        opt.sha,
        if opt.fresh_target { "" } else { " -e target" }
    );
    let out = Command::new("bash")
        .args(["-c", &script])
        .current_dir(&opt.source)
        .output();
    let out = out.map_err(|e| format!("{}: {e}", opt.source))?;
    if out.status.success() {
        return Ok(());
    }
    Err(format!(
        "could not reset {}: {}",
        opt.source,
        String::from_utf8_lossy(&out.stderr)
    ))
}

pub fn on_github() -> bool {
    env::var("GITHUB_ACTIONS").as_deref() == Ok("true")
}

fn is_secret(key: &str) -> bool {
    let key = key.to_uppercase();
    key.ends_with("TOKEN") || key.contains("SECRET") || key.contains("PASSWORD")
}

fn prepend_path(vars: &mut HashMap<String, String>, dir: &str) {
    let old = vars.get("PATH").cloned().unwrap_or_default();
    vars.insert("PATH".into(), format!("{dir}:{old}"));
}

fn label(step: &Value) -> String {
    match step["name"].as_str() {
        Some(name) => name.into(),
        None => text(if step["run"].is_null() {
            &step["uses"]
        } else {
            &step["run"]
        })
        .lines()
        .next()
        .unwrap_or_default()
        .chars()
        .take(90)
        .collect(),
    }
}

fn read(path: &str) -> String {
    fs::read(path)
        .map(|b| String::from_utf8_lossy(&b).into_owned())
        .unwrap_or_default()
}

fn tail(log: &str, lines: usize) -> String {
    let all: Vec<&str> = log.lines().collect();
    all[all.len().saturating_sub(lines)..].join("\n")
}
