//! The small part of GitHub's expression language that workflow steps need here.
//! Anything else is recorded, so that a result which depends on it is not trusted.

use crate::plan::text;
use serde_json::Value;
use std::collections::HashMap;

pub struct Context<'a> {
    pub matrix: &'a Value,
    pub env: &'a HashMap<String, String>,
    pub sha: &'a str,
    pub repository: &'a str,
    pub temp: &'a str,
}

/// Replaces every `${{ … }}` in `source`.
pub fn expand(source: &str, ctx: &Context, unknown: &mut Vec<String>) -> String {
    let (mut out, mut rest) = (String::new(), source);
    while let Some((before, after)) = rest.split_once("${{") {
        let Some((inner, tail)) = after.split_once("}}") else {
            break;
        };
        out.push_str(before);
        match value(inner.trim(), ctx) {
            Some(v) => out.push_str(&v),
            None => unknown.push(inner.trim().to_string()),
        }
        rest = tail;
    }
    out + rest
}

fn value(e: &str, ctx: &Context) -> Option<String> {
    if let Some((left, right)) = e.split_once(" || ") {
        let left = value(left.trim(), ctx);
        return left
            .filter(|v| truthy(v))
            .or_else(|| value(right.trim(), ctx));
    }
    if let Some((left, right)) = e.split_once(" && ") {
        let left = value(left.trim(), ctx)?;
        return if truthy(&left) {
            value(right.trim(), ctx)
        } else {
            Some(left)
        };
    }
    if let Some((left, right)) = e.split_once(" != ") {
        return Some((value(left.trim(), ctx)? != value(right.trim(), ctx)?).to_string());
    }
    if let Some((left, right)) = e.split_once(" == ") {
        return Some((value(left.trim(), ctx)? == value(right.trim(), ctx)?).to_string());
    }
    if let Some(literal) = e.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')) {
        return Some(literal.to_string());
    }
    if let Some(key) = e.strip_prefix("matrix.") {
        return Some(text(&ctx.matrix[key]));
    }
    if let Some(key) = e.strip_prefix("env.") {
        return Some(ctx.env.get(key).cloned().unwrap_or_default());
    }
    Some(match e {
        "github.sha" | "github.event.pull_request.head.sha" => ctx.sha.to_string(),
        "github.repository" | "github.event.pull_request.head.repo.full_name" => {
            ctx.repository.to_string()
        }
        "github.repository_id"
        | "github.event.repository.id"
        | "github.event.pull_request.head.repo.id"
        | "github.event.pull_request.number"
        | "github.run_id"
        | "github.run_attempt" => "1".into(),
        "github.event_name" => "pull_request".into(),
        "github.workspace" => ctx.env.get("GITHUB_WORKSPACE").cloned().unwrap_or_default(),
        "runner.temp" => ctx.temp.to_string(),
        "runner.os" => "Linux".into(),
        // Steps never receive a token.
        "github.token" => String::new(),
        _ => return None,
    })
}

fn truthy(value: &str) -> bool {
    !matches!(value, "" | "false" | "0")
}

/// Decides whether a step runs. Conditions on earlier step outcomes count as true.
pub fn should_run(
    condition: &Value,
    failed: bool,
    ctx: &Context,
    unknown: &mut Vec<String>,
) -> bool {
    if condition.is_null() {
        return !failed;
    }
    let source = text(condition);
    let source = source.trim();
    let inner = source
        .strip_prefix("${{")
        .and_then(|s| s.strip_suffix("}}"))
        .unwrap_or(source);
    let (mut run, mut saw_status) = (true, false);
    let terms: Vec<&str> = if inner.contains(" || ") {
        vec![inner]
    } else {
        inner.split(" && ").collect()
    };
    for term in terms.into_iter().map(str::trim) {
        match term {
            "always()" | "!cancelled()" => saw_status = true,
            "success()" => run &= !failed,
            "failure()" => (run, saw_status) = (run && failed, true),
            _ if term.starts_with("steps.") && term.ends_with(".outcome == 'success'") => {}
            _ => match value(term, ctx) {
                Some(v) => run &= truthy(&v),
                None => {
                    unknown.push(term.to_string());
                    run = false;
                }
            },
        }
    }
    run && (saw_status || !failed)
}
