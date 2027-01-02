//! Runs a public repository's pull request workflows on a carrier repository.

use ci_carrier::{convert, finished, runs, triggered, Options, QUERY};
use std::{
    collections::HashMap,
    env, fs,
    path::Path,
    process::{Command, ExitCode, Stdio},
    thread,
    time::{Duration, Instant},
};

const USAGE: &str = "\
ci-carrier plan --source DIR --head COMMIT [--base REV] [--base-branch NAME]
    print the workflows that a pull request from REV to COMMIT starts
ci-carrier push --source DIR --repository OWNER/NAME --head COMMIT
                --carrier OWNER/NAME --carrier-checkout DIR
                [--workflow PATH]... [--base REV] [--base-branch NAME]
                [--drop-job ID]... [--continue-on-error] [--branch NAME]
                [--replace] [--out DIR]
    convert those workflows (or the ones named) and push them to a new carrier
    branch; with --out, write them to DIR and push nothing
ci-carrier wait --carrier OWNER/NAME --branch NAME --expect N
                [--interval-seconds S] [--timeout-minutes M]
    wait for the branch's N workflow runs with one GraphQL request per poll,
    then print them; exit 0 when all succeeded, 1 when one did not, 3 on timeout

REV defaults to origin/main and NAME to main. The source must be public: the
carrier checks it out from GitHub with no credentials.";

fn main() -> ExitCode {
    match start(env::args().skip(1).collect()) {
        Ok(code) => code,
        Err(message) => {
            eprintln!("{message}");
            ExitCode::from(2)
        }
    }
}

struct Args {
    values: HashMap<String, Vec<String>>,
    flags: Vec<String>,
}

impl Args {
    fn parse(rest: &[String], valued: &[&str], boolean: &[&str]) -> Result<Args, String> {
        let mut values: HashMap<String, Vec<String>> = HashMap::new();
        let mut flags = Vec::new();
        let mut it = rest.iter();
        while let Some(arg) = it.next() {
            if boolean.contains(&arg.as_str()) {
                flags.push(arg.clone());
            } else if valued.contains(&arg.as_str()) {
                let value = it.next().ok_or(format!("{arg} needs a value"))?;
                values.entry(arg.clone()).or_default().push(value.clone());
            } else {
                return Err(format!("unknown argument {arg}\n\n{USAGE}"));
            }
        }
        Ok(Args { values, flags })
    }
    fn one(&self, name: &str) -> Option<&str> {
        self.values
            .get(name)
            .and_then(|v| v.last())
            .map(String::as_str)
    }
    fn need(&self, name: &str) -> Result<&str, String> {
        self.one(name)
            .ok_or(format!("{name} is required\n\n{USAGE}"))
    }
    fn all(&self, name: &str) -> Vec<String> {
        self.values.get(name).cloned().unwrap_or_default()
    }
    fn has(&self, flag: &str) -> bool {
        self.flags.iter().any(|f| f == flag)
    }
}

fn start(args: Vec<String>) -> Result<ExitCode, String> {
    let (command, rest) = args.split_first().ok_or(USAGE)?;
    match command.as_str() {
        "plan" => {
            let a = Args::parse(
                rest,
                &["--source", "--head", "--base", "--base-branch"],
                &[],
            )?;
            let source = Path::new(a.need("--source")?);
            for path in plan(source, &a)? {
                println!("{path}");
            }
            Ok(ExitCode::SUCCESS)
        }
        "push" => push(rest),
        "wait" => wait(rest),
        "-h" | "--help" | "help" => {
            println!("{USAGE}");
            Ok(ExitCode::SUCCESS)
        }
        _ => Err(USAGE.into()),
    }
}

fn run(dir: &Path, program: &str, args: &[&str]) -> Result<String, String> {
    let out = Command::new(program)
        .current_dir(dir)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("{program}: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "{program} {}: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Output with trailing whitespace trimmed: for names and ids, never file contents.
fn git(dir: &Path, args: &[&str]) -> Result<String, String> {
    run(dir, "git", args).map(|s| s.trim_end().to_string())
}

fn full_commit(source: &Path, rev: &str) -> Result<String, String> {
    git(
        source,
        &["rev-parse", "--verify", &format!("{rev}^{{commit}}")],
    )
}

fn workflows_at(source: &Path, head: &str) -> Result<Vec<(String, String)>, String> {
    let listing = git(
        source,
        &["ls-tree", "--name-only", head, ".github/workflows/"],
    )?;
    let mut out = Vec::new();
    for path in listing.lines() {
        if path.ends_with(".yml") || path.ends_with(".yaml") {
            out.push((
                path.to_string(),
                run(source, "git", &["show", &format!("{head}:{path}")])?,
            ));
        }
    }
    Ok(out)
}

fn plan(source: &Path, a: &Args) -> Result<Vec<String>, String> {
    let head = full_commit(source, a.need("--head")?)?;
    let base = a.one("--base").unwrap_or("origin/main");
    let range = format!("{base}...{head}");
    let changed: Vec<String> = git(source, &["diff", "--name-only", &range])?
        .lines()
        .map(str::to_string)
        .collect();
    if changed.is_empty() {
        return Err(format!("{range} changes no files"));
    }
    triggered(
        &workflows_at(source, &head)?,
        &changed,
        a.one("--base-branch").unwrap_or("main"),
    )
}

fn push(rest: &[String]) -> Result<ExitCode, String> {
    let a = Args::parse(
        rest,
        &[
            "--source",
            "--repository",
            "--head",
            "--carrier",
            "--carrier-checkout",
            "--workflow",
            "--base",
            "--base-branch",
            "--drop-job",
            "--branch",
            "--out",
        ],
        &["--continue-on-error", "--replace"],
    )?;
    let source = Path::new(a.need("--source")?);
    let repository = a.need("--repository")?;
    let sha = full_commit(source, a.need("--head")?)?;
    let tree = git(source, &["rev-parse", &format!("{sha}^{{tree}}")])?;
    let mut chosen = a.all("--workflow");
    if chosen.is_empty() {
        chosen = plan(source, &a)?;
    }
    if chosen.is_empty() {
        return Err("no workflow starts for this change".into());
    }
    let drop_jobs = a.all("--drop-job");
    let options = Options {
        repository,
        sha: &sha,
        tree: &tree,
        drop_jobs: &drop_jobs,
        continue_on_error: a.has("--continue-on-error"),
    };
    let mut files = Vec::new();
    for path in &chosen {
        let text = run(source, "git", &["show", &format!("{sha}:{path}")])?;
        let name = Path::new(path)
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or(format!("{path}: no file name"))?;
        let converted = convert(name, &text, &options)?;
        for warning in &converted.warnings {
            eprintln!("warning: {warning}");
        }
        files.push((name.to_string(), converted.text));
    }
    if let Some(out) = a.one("--out") {
        fs::create_dir_all(out).map_err(|e| format!("{out}: {e}"))?;
        for (name, text) in &files {
            let target = Path::new(out).join(name);
            fs::write(&target, text).map_err(|e| format!("{}: {e}", target.display()))?;
        }
        println!("{} workflows written to {out}", files.len());
        return Ok(ExitCode::SUCCESS);
    }
    let carrier = a.need("--carrier")?;
    let checkout = Path::new(a.need("--carrier-checkout")?);
    let short = repository.rsplit('/').next().unwrap_or(repository);
    let short = short.strip_suffix(".rs").unwrap_or(short);
    let branch = a
        .one("--branch")
        .map(str::to_string)
        .unwrap_or_else(|| format!("ci/{short}-{}", &sha[..7]));
    let url = format!("https://github.com/{carrier}.git");
    let existing = git(
        checkout,
        &["ls-remote", &url, &format!("refs/heads/{branch}")],
    )?;
    if !existing.is_empty() && !a.has("--replace") {
        return Err(format!(
            "{carrier} already has {branch}. Another session may be using it; pass --replace \
             only if it is yours"
        ));
    }
    git(checkout, &["fetch", "-q", &url, "main"])?;
    let base = git(checkout, &["rev-parse", "FETCH_HEAD"])?;
    let commit = build_commit(
        checkout,
        &base,
        &files,
        &format!("carrier: {repository}@{sha}"),
    )?;
    let mut args = vec!["push", "-q", url.as_str()];
    let target = format!("{commit}:refs/heads/{branch}");
    let forced = format!("+{target}");
    args.push(if a.has("--replace") { &forced } else { &target });
    git(checkout, &args)?;
    println!("{branch}");
    eprintln!(
        "pushed {} workflows for {repository}@{sha}; wait with:\n  ci-carrier wait --carrier {carrier} --branch {branch} --expect {}",
        files.len(),
        files.len()
    );
    Ok(ExitCode::SUCCESS)
}

/// The carrier's main with its workflows replaced by `files`, built in a private
/// index so the checkout's working tree is never touched.
fn build_commit(
    checkout: &Path,
    base: &str,
    files: &[(String, String)],
    message: &str,
) -> Result<String, String> {
    let git_dir = git(checkout, &["rev-parse", "--absolute-git-dir"])?;
    let index = Path::new(&git_dir).join(format!("ci-carrier-index-{}", std::process::id()));
    let result = (|| {
        let with_index = |args: &[&str]| -> Result<String, String> {
            let out = Command::new("git")
                .current_dir(checkout)
                .env("GIT_INDEX_FILE", &index)
                .args(args)
                .stdin(Stdio::null())
                .output()
                .map_err(|e| format!("git: {e}"))?;
            if !out.status.success() {
                return Err(format!(
                    "git {}: {}",
                    args.join(" "),
                    String::from_utf8_lossy(&out.stderr).trim()
                ));
            }
            Ok(String::from_utf8_lossy(&out.stdout).trim_end().to_string())
        };
        with_index(&["read-tree", base])?;
        with_index(&[
            "rm",
            "-q",
            "-r",
            "--cached",
            "--ignore-unmatch",
            ".github/workflows",
        ])?;
        for (name, text) in files {
            let blob = hash_blob(checkout, text)?;
            let entry = format!("100644,{blob},.github/workflows/{name}");
            with_index(&["update-index", "--add", "--cacheinfo", &entry])?;
        }
        let tree = with_index(&["write-tree"])?;
        let out = Command::new("git")
            .current_dir(checkout)
            .args(["commit-tree", &tree, "-p", base, "-m", message])
            .envs(identity())
            .stdin(Stdio::null())
            .output()
            .map_err(|e| format!("git: {e}"))?;
        if !out.status.success() {
            return Err(format!(
                "git commit-tree: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            ));
        }
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    })();
    let _ = fs::remove_file(&index);
    result
}

fn hash_blob(checkout: &Path, text: &str) -> Result<String, String> {
    use std::io::Write;
    let mut child = Command::new("git")
        .current_dir(checkout)
        .args(["hash-object", "-w", "--stdin"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|e| format!("git: {e}"))?;
    child
        .stdin
        .take()
        .ok_or("git hash-object: no stdin")?
        .write_all(text.as_bytes())
        .map_err(|e| format!("git hash-object: {e}"))?;
    let out = child.wait_with_output().map_err(|e| format!("git: {e}"))?;
    if !out.status.success() {
        return Err("git hash-object failed".into());
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// A commit identity when the checkout has none configured.
fn identity() -> Vec<(&'static str, String)> {
    let mut out = Vec::new();
    for (name, email) in [
        ("GIT_AUTHOR_NAME", "GIT_AUTHOR_EMAIL"),
        ("GIT_COMMITTER_NAME", "GIT_COMMITTER_EMAIL"),
    ] {
        if env::var_os(name).is_none() {
            out.push((name, "ci-carrier".to_string()));
        }
        if env::var_os(email).is_none() {
            out.push((email, "ci-carrier@users.noreply.github.com".to_string()));
        }
    }
    out
}

fn wait(rest: &[String]) -> Result<ExitCode, String> {
    let a = Args::parse(
        rest,
        &[
            "--carrier",
            "--branch",
            "--expect",
            "--interval-seconds",
            "--timeout-minutes",
        ],
        &[],
    )?;
    let carrier = a.need("--carrier")?;
    let (owner, name) = carrier
        .split_once('/')
        .ok_or("--carrier must be OWNER/NAME")?;
    let branch = a.need("--branch")?;
    let expect: usize = a
        .need("--expect")?
        .parse()
        .map_err(|_| "--expect must be a number")?;
    let number = |flag: &str, default: u64| -> Result<u64, String> {
        a.one(flag).map_or(Ok(default), |v| {
            v.parse().map_err(|_| format!("{flag} must be a number"))
        })
    };
    let interval = Duration::from_secs(number("--interval-seconds", 60)?.max(15));
    let deadline = Instant::now() + Duration::from_secs(number("--timeout-minutes", 180)? * 60);
    let here = Path::new(".");
    let mut last = String::new();
    loop {
        let answer = run(
            here,
            "gh",
            &[
                "api",
                "graphql",
                "-f",
                &format!("query={QUERY}"),
                "-F",
                &format!("owner={owner}"),
                "-F",
                &format!("name={name}"),
                "-F",
                &format!("ref=refs/heads/{branch}"),
            ],
        );
        let parsed = answer
            .and_then(|text| serde_json::from_str(&text).map_err(|e| e.to_string()))
            .and_then(|json| runs(&json));
        match parsed {
            Ok((oid, found)) => {
                let done = found.iter().filter(|r| r.status == "COMPLETED").count();
                let line = format!(
                    "{} of {expect} runs finished at {}",
                    done,
                    &oid[..oid.len().min(7)]
                );
                if line != last {
                    eprintln!("{line}");
                    last = line;
                }
                if finished(&found, expect) {
                    for r in &found {
                        println!("{}\t{}\t{}", r.conclusion, r.path, r.url);
                    }
                    let all = found.iter().all(|r| r.conclusion == "SUCCESS");
                    return Ok(if all {
                        ExitCode::SUCCESS
                    } else {
                        ExitCode::from(1)
                    });
                }
            }
            // A busy limit or a network error is not a result: try again later.
            Err(e) => eprintln!("will retry: {e}"),
        }
        if Instant::now() >= deadline {
            eprintln!("timed out");
            return Ok(ExitCode::from(3));
        }
        thread::sleep(interval);
    }
}
