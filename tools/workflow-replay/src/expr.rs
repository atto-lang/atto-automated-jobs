//! The small part of GitHub's expression language that workflow steps need here.
//! Anything else is recorded, so that a result which depends on it is not trusted.

use crate::plan::text;
use serde_json::Value;
use std::collections::HashMap;

pub struct Context<'a> {
    pub matrix: &'a Value,
    pub env: &'a HashMap<String, String>,
    /// What each finished step with an `id` wrote to `GITHUB_OUTPUT`.
    pub outputs: &'a HashMap<String, HashMap<String, String>>,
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

/// Splits at the first `operator` that is outside quotes and parentheses.
fn split<'a>(e: &'a str, operator: &str) -> Option<(&'a str, &'a str)> {
    let (mut depth, mut quoted) = (0, false);
    for (i, c) in e.char_indices() {
        match c {
            '\'' => quoted = !quoted,
            '(' if !quoted => depth += 1,
            ')' if !quoted => depth -= 1,
            ' ' if !quoted && depth == 0 && e[i..].starts_with(operator) => {
                return Some((&e[..i], &e[i + operator.len()..]));
            }
            _ => {}
        }
    }
    None
}

fn value(e: &str, ctx: &Context) -> Option<String> {
    if let Some((left, right)) = split(e, " || ") {
        let left = value(left.trim(), ctx);
        let known = left.is_some();
        // An unknown left side matters unless the right side holds anyway.
        return left
            .filter(|v| truthy(v))
            .or_else(|| value(right.trim(), ctx).filter(|v| known || truthy(v)));
    }
    if let Some((left, right)) = split(e, " && ") {
        let left = value(left.trim(), ctx)?;
        return if truthy(&left) {
            value(right.trim(), ctx)
        } else {
            Some(left)
        };
    }
    if let Some((left, right)) = split(e, " != ") {
        return Some((value(left.trim(), ctx)? != value(right.trim(), ctx)?).to_string());
    }
    if let Some((left, right)) = split(e, " == ") {
        return Some((value(left.trim(), ctx)? == value(right.trim(), ctx)?).to_string());
    }
    // No operator is left outside, so the parentheses belong together.
    if let Some(inner) = e.strip_prefix('(').and_then(|s| s.strip_suffix(')')) {
        return value(inner.trim(), ctx);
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
    if let Some((id, key)) = e
        .strip_prefix("steps.")
        .and_then(|e| e.split_once(".outputs."))
    {
        return Some(ctx.outputs.get(id)?.get(key).cloned().unwrap_or_default());
    }
    let set = |name: &str| ctx.env.get(name).filter(|v| !v.is_empty()).cloned();
    Some(match e {
        "github.sha" | "github.event.pull_request.head.sha" => ctx.sha.to_string(),
        "github.repository" | "github.event.pull_request.head.repo.full_name" => {
            ctx.repository.to_string()
        }
        "github.repository_id"
        | "github.event.repository.id"
        | "github.event.pull_request.head.repo.id"
        | "github.event.pull_request.number" => "1".into(),
        // Steps also see these as variables, and some compare the two.
        "github.run_id" => set("GITHUB_RUN_ID").unwrap_or("1".into()),
        "github.run_attempt" => set("GITHUB_RUN_ATTEMPT").unwrap_or("1".into()),
        "github.head_ref" => set("GITHUB_HEAD_REF")?,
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
    let mut terms = vec![];
    let mut rest = inner.trim();
    if split(rest, " || ").is_none() {
        while let Some((term, more)) = split(rest, " && ") {
            terms.push(term);
            rest = more;
        }
    }
    terms.push(rest);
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
