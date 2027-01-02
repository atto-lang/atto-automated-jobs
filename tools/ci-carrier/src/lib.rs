//! Turns a repository's pull request workflows into workflows that run on another
//! repository at one exact commit of the first, and reads their results.
//!
//! The carrier checks the source out from GitHub with no credentials, so it only
//! works for public sources. Nothing is copied into the carrier except workflow files.

use serde_json::Value as Json;
use serde_yaml_ng::{Mapping, Value};
use workflow_replay::trigger::{self, PullRequest};

/// What to carry and how.
pub struct Options<'a> {
    /// `owner/name` of the source repository.
    pub repository: &'a str,
    /// The full source commit every checkout of the source is pinned to.
    pub sha: &'a str,
    /// That commit's root tree, checked after each checkout.
    pub tree: &'a str,
    /// Jobs to leave out.
    pub drop_jobs: &'a [String],
    /// Let every step fail without stopping its job, to compare all steps.
    pub continue_on_error: bool,
}

/// A converted workflow and what may still depend on the pull request event.
pub struct Converted {
    pub text: String,
    pub warnings: Vec<String>,
}

fn key(name: &str) -> Value {
    Value::String(name.to_string())
}

/// The workflows whose `pull_request` trigger a change to `changed` starts.
/// `workflows` holds `(path, text)` pairs.
pub fn triggered(
    workflows: &[(String, String)],
    changed: &[String],
    base_branch: &str,
) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    for (path, text) in workflows {
        let yaml: Value = serde_yaml_ng::from_str(text).map_err(|e| format!("{path}: {e}"))?;
        let request = PullRequest {
            base: base_branch,
            changed,
            held: false,
        };
        if trigger::starts(&yaml, request).map_err(|e| format!("{path}: {e}"))? {
            out.push(path.clone());
        }
    }
    Ok(out)
}

/// Converts one workflow. `file` is its name, used in the carrier's workflow name.
pub fn convert(file: &str, text: &str, o: &Options) -> Result<Converted, String> {
    let workflow: Value = serde_yaml_ng::from_str(text).map_err(|e| format!("{file}: {e}"))?;
    let source = workflow
        .as_mapping()
        .ok_or(format!("{file}: not a mapping"))?;
    let mut out = Mapping::new();
    out.insert(key("name"), key(&format!("carrier {file} {}", o.sha)));
    out.insert(key("on"), Value::Sequence(vec![key("push")]));
    let permissions = source.get("permissions").cloned().unwrap_or_else(|| {
        let mut read = Mapping::new();
        read.insert(key("contents"), key("read"));
        Value::Mapping(read)
    });
    out.insert(key("permissions"), permissions);
    for name in ["env", "defaults"] {
        if let Some(value) = source.get(name) {
            out.insert(key(name), value.clone());
        }
    }
    let jobs = source
        .get("jobs")
        .and_then(Value::as_mapping)
        .ok_or(format!("{file}: no jobs"))?;
    let mut kept = Mapping::new();
    let mut warnings = Vec::new();
    for (id, job) in jobs {
        let name = id.as_str().unwrap_or_default();
        if o.drop_jobs.iter().any(|d| d == name) {
            continue;
        }
        if let Some(uses) = job.get("uses").and_then(Value::as_str) {
            return Err(format!(
                "{file}: job {name} calls the reusable workflow {uses}, which would run \
                 against the carrier. Leave it out with --drop-job {name} and carry what it \
                 does in a workflow of its own"
            ));
        }
        for need in needs(job) {
            if o.drop_jobs.iter().any(|d| d == need) {
                return Err(format!("{file}: job {name} needs the dropped job {need}"));
            }
        }
        kept.insert(id.clone(), convert_job(file, name, job, o, &mut warnings)?);
    }
    if kept.is_empty() {
        return Err(format!("{file}: no jobs left"));
    }
    out.insert(key("jobs"), Value::Mapping(kept));
    let mut out = Value::Mapping(out);
    substitute(&mut out, o);
    let mut pending = Vec::new();
    strings(&out, &mut |s| {
        for token in [
            "github.event.pull_request",
            "github.head_ref",
            "github.base_ref",
            "github.event.inputs",
            // Default variables that name the carrier, and cannot be overridden.
            "GITHUB_SHA",
            "GITHUB_REPOSITORY",
            "GITHUB_REF",
            "GITHUB_HEAD_REF",
        ] {
            if s.contains(token) && !pending.contains(&token) {
                pending.push(token);
            }
        }
    });
    for token in pending {
        let why = if token.starts_with("GITHUB_") {
            "which names the carrier, not the source"
        } else {
            "which is empty on the carrier's push event"
        };
        warnings.push(format!("{file}: still uses {token}, {why}"));
    }
    let text = serde_yaml_ng::to_string(&out).map_err(|e| format!("{file}: {e}"))?;
    Ok(Converted { text, warnings })
}

fn needs(job: &Value) -> Vec<&str> {
    match job.get("needs") {
        Some(Value::String(one)) => vec![one.as_str()],
        Some(Value::Sequence(many)) => many.iter().filter_map(Value::as_str).collect(),
        _ => Vec::new(),
    }
}

fn convert_job(
    file: &str,
    name: &str,
    job: &Value,
    o: &Options,
    warnings: &mut Vec<String>,
) -> Result<Value, String> {
    let mut job = job.clone();
    let Some(steps) = job.get_mut("steps").and_then(Value::as_sequence_mut) else {
        return Ok(job);
    };
    let mut out = Vec::new();
    for step in steps.drain(..) {
        let uses = step.get("uses").and_then(Value::as_str).unwrap_or_default();
        if uses.starts_with("actions/checkout@") {
            match checkout(&step, o) {
                Checkout::Source { step, path } => {
                    out.push(step);
                    out.push(verify(o, path.as_deref()));
                }
                Checkout::Other(step) => out.push(step),
                Checkout::OtherRef(step, r) => {
                    warnings.push(format!(
                        "{file}: job {name} checks the source out at {r}, not at the pinned \
                         commit; that checkout is kept as it is"
                    ));
                    out.push(step);
                }
            }
            continue;
        }
        let mut step = step;
        if o.continue_on_error {
            if let Some(map) = step.as_mapping_mut() {
                map.insert(key("continue-on-error"), Value::Bool(true));
            }
        }
        out.push(step);
    }
    *steps = out;
    Ok(job)
}

enum Checkout {
    /// A checkout of the source, now pinned; `path` is where it lands.
    Source { step: Value, path: Option<String> },
    /// A checkout of another repository, unchanged.
    Other(Value),
    /// A checkout of the source at some other revision, unchanged.
    OtherRef(Value, String),
}

fn checkout(step: &Value, o: &Options) -> Checkout {
    let with = step.get("with").and_then(Value::as_mapping);
    let text = |k: &str| with.and_then(|w| w.get(k)).and_then(Value::as_str);
    if let Some(repo) = text("repository") {
        let same = repo.eq_ignore_ascii_case(o.repository)
            || repo.replace(' ', "") == "${{github.repository}}";
        if !same {
            return Checkout::Other(step.clone());
        }
    }
    if let Some(r) = text("ref") {
        let mut probe = Value::String(r.to_string());
        substitute(&mut probe, o);
        if probe.as_str() != Some(o.sha) {
            let mut kept = step.clone();
            if let Some(w) = kept.get_mut("with").and_then(Value::as_mapping_mut) {
                w.insert(key("repository"), key(o.repository));
                w.insert(key("persist-credentials"), Value::Bool(false));
                w.remove("token");
            }
            return Checkout::OtherRef(kept, r.to_string());
        }
    }
    let mut new = with.cloned().unwrap_or_default();
    new.insert(key("repository"), key(o.repository));
    new.insert(key("ref"), key(o.sha));
    new.insert(key("persist-credentials"), Value::Bool(false));
    new.remove("token");
    let mut step = step.clone();
    if let Some(map) = step.as_mapping_mut() {
        map.insert(key("with"), Value::Mapping(new));
    }
    Checkout::Source {
        step,
        path: text("path").map(str::to_string),
    }
}

fn verify(o: &Options, path: Option<&str>) -> Value {
    let mut step = Mapping::new();
    step.insert(key("name"), key("Verify pinned source tree"));
    step.insert(key("shell"), key("bash"));
    step.insert(key("working-directory"), key(path.unwrap_or(".")));
    step.insert(
        key("run"),
        key(&format!(
            "test \"$(git rev-parse HEAD)\" = {sha}\n\
             test \"$(git rev-parse 'HEAD^{{tree}}')\" = {tree}\n\
             echo \"source {repo} commit {sha} tree {tree}\"\n",
            sha = o.sha,
            tree = o.tree,
            repo = o.repository
        )),
    );
    Value::Mapping(step)
}

fn strings(value: &Value, f: &mut impl FnMut(&str)) {
    match value {
        Value::String(s) => f(s),
        Value::Sequence(items) => items.iter().for_each(|v| strings(v, f)),
        Value::Mapping(map) => map.values().for_each(|v| strings(v, f)),
        _ => {}
    }
}

/// Replaces what names the pull request's head with the pinned commit, and the
/// carrier's own identity with the source's.
fn substitute(value: &mut Value, o: &Options) {
    match value {
        Value::String(s) => *s = substitute_text(s, o),
        Value::Sequence(items) => items.iter_mut().for_each(|v| substitute(v, o)),
        Value::Mapping(map) => {
            for (k, v) in map.iter_mut() {
                match v {
                    // An `if:` is an expression even without `${{ }}`.
                    Value::String(s) if k.as_str() == Some("if") && !s.contains("${{") => {
                        *s = substitute_expression(s, o)
                    }
                    _ => substitute(v, o),
                }
            }
        }
        _ => {}
    }
}

/// Whole `${{ … }}` expressions become plain text; inside larger expressions the
/// names become string literals. Text outside expressions is left alone.
pub fn substitute_text(text: &str, o: &Options) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(start) = rest.find("${{") {
        let Some(len) = rest[start..].find("}}") else {
            break;
        };
        out.push_str(&rest[..start]);
        let inner = rest[start + 3..start + len].trim();
        let whole = match inner {
            "github.sha"
            | "github.event.pull_request.head.sha"
            | "github.event.pull_request.head.sha || github.sha" => Some(o.sha),
            "github.repository" | "github.event.pull_request.head.repo.full_name" => {
                Some(o.repository)
            }
            "github.event_name" => Some("pull_request"),
            _ => None,
        };
        match whole {
            Some(v) => out.push_str(v),
            None => {
                let body = substitute_expression(&rest[start + 3..start + len], o);
                out.push_str(&format!("${{{{{body}}}}}"));
            }
        }
        rest = &rest[start + len + 2..];
    }
    out.push_str(rest);
    out
}

fn substitute_expression(text: &str, o: &Options) -> String {
    let sha = format!("'{}'", o.sha);
    let repo = format!("'{}'", o.repository);
    let mut out = replace_name(text, "github.event.pull_request.head.sha", &sha);
    out = replace_name(&out, "github.event.pull_request.head.repo.full_name", &repo);
    out = replace_name(&out, "github.sha", &sha);
    out = replace_name(&out, "github.repository", &repo);
    replace_name(&out, "github.event_name", "'pull_request'")
}

/// Replaces `name` where it is a whole name: not part of a longer one.
fn replace_name(text: &str, name: &str, with: &str) -> String {
    let part = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '.' || c == '-';
    let mut out = String::new();
    let mut rest = text;
    while let Some(i) = rest.find(name) {
        let before = rest[..i].chars().next_back();
        let after = rest[i + name.len()..].chars().next();
        out.push_str(&rest[..i]);
        if before.is_some_and(part) || after.is_some_and(part) {
            out.push_str(name);
        } else {
            out.push_str(with);
        }
        rest = &rest[i + name.len()..];
    }
    out.push_str(rest);
    out
}

/// One workflow run on the carrier.
#[derive(Debug, PartialEq)]
pub struct Run {
    pub status: String,
    pub conclusion: String,
    pub path: String,
    pub url: String,
}

/// The runs in an answer to [`QUERY`], and the commit they belong to.
pub fn runs(answer: &Json) -> Result<(String, Vec<Run>), String> {
    let target = answer
        .pointer("/data/repository/ref/target")
        .ok_or("the branch does not exist")?;
    let oid = target["oid"].as_str().unwrap_or_default().to_string();
    let nodes = target
        .pointer("/checkSuites/nodes")
        .and_then(Json::as_array)
        .ok_or("no check suites in the answer")?;
    let text = |v: &Json| v.as_str().unwrap_or_default().to_string();
    let runs = nodes
        .iter()
        .filter(|n| n["workflowRun"].is_object())
        .map(|n| Run {
            status: text(&n["status"]),
            conclusion: text(&n["conclusion"]),
            path: text(&n["workflowRun"]["file"]["path"]),
            url: text(&n["workflowRun"]["url"]),
        })
        .collect();
    Ok((oid, runs))
}

/// One GraphQL request per poll. GraphQL has its own hourly limit, which other
/// tools rarely use, unlike the REST limit that `gh run list` drains.
pub const QUERY: &str = "query($owner:String!,$name:String!,$ref:String!){repository(owner:$owner,name:$name){ref(qualifiedName:$ref){target{oid ... on Commit{checkSuites(first:100){nodes{status conclusion workflowRun{url file{path}}}}}}}}}";

/// Whether all `expect` runs have finished.
pub fn finished(runs: &[Run], expect: usize) -> bool {
    runs.len() >= expect && runs.iter().all(|r| r.status == "COMPLETED")
}
