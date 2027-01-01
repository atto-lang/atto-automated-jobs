//! Decides whether a pull request starts a workflow.

use serde_yaml_ng::Value;

/// What GitHub's filters look at.
#[derive(Clone, Copy)]
pub struct PullRequest<'a> {
    /// The branch it will be merged into.
    pub base: &'a str,
    /// The paths it changes.
    pub changed: &'a [String],
    /// Only workflows whose `branches` filter selects the base. Such a filter with a
    /// branch that does not exist holds a workflow back for the combined check.
    pub held: bool,
}

/// An unknown filter is an error,
/// so that a check is never left out by mistake.
pub fn starts(workflow: &Value, request: PullRequest) -> Result<bool, String> {
    let changed = request.changed;
    let on = workflow.get("on").ok_or("no `on`")?;
    let filters = match on {
        Value::String(event) => return Ok(!request.held && event == "pull_request"),
        Value::Sequence(events) => {
            return Ok(!request.held && events.iter().any(|e| e.as_str() == Some("pull_request")))
        }
        _ => match on.get("pull_request") {
            None => return Ok(false),
            Some(filters) => filters,
        },
    };
    let list = |key: &str| -> Result<Option<Vec<&str>>, String> {
        match filters.get(key) {
            None => Ok(None),
            Some(Value::String(one)) => Ok(Some(vec![one])),
            Some(Value::Sequence(many)) => many
                .iter()
                .map(Value::as_str)
                .collect::<Option<_>>()
                .map(Some)
                .ok_or(format!("`{key}` is not a list of strings")),
            Some(_) => Err(format!("`{key}` is not a list")),
        }
    };
    for key in filters.as_mapping().into_iter().flat_map(|m| m.keys()) {
        if !matches!(
            key.as_str(),
            Some("paths" | "paths-ignore" | "types" | "branches")
        ) {
            return Err(format!("unknown pull request filter {key:?}"));
        }
    }
    for pattern in [list("paths")?, list("paths-ignore")?, list("branches")?]
        .into_iter()
        .flatten()
        .flatten()
    {
        if pattern.contains(['?', '+', '[', '\\']) {
            return Err(format!("unknown pattern {pattern}"));
        }
    }
    if let Some(types) = list("types")? {
        if !types.contains(&"synchronize") {
            return Ok(false);
        }
    }
    match list("branches")? {
        Some(branches) if !selected(&branches, request.base) => return Ok(false),
        None if request.held => return Ok(false),
        _ => {}
    }
    if let Some(paths) = list("paths")? {
        return Ok(changed.iter().any(|file| selected(&paths, file)));
    }
    if let Some(ignored) = list("paths-ignore")? {
        return Ok(changed.iter().any(|file| !selected(&ignored, file)));
    }
    Ok(true)
}

/// The last pattern that matches decides; `!` takes a file out again.
fn selected(patterns: &[&str], file: &str) -> bool {
    let mut selected = false;
    for pattern in patterns {
        match pattern.strip_prefix('!') {
            Some(pattern) if matches(pattern.as_bytes(), file.as_bytes()) => selected = false,
            None if matches(pattern.as_bytes(), file.as_bytes()) => selected = true,
            _ => {}
        }
    }
    selected
}

/// `*` stays within one folder, `**` does not, and `**/` may also match nothing.
fn matches(pattern: &[u8], file: &[u8]) -> bool {
    match pattern {
        [] => file.is_empty(),
        [b'*', b'*', b'/', rest @ ..] if matches(rest, file) => true,
        [b'*', b'*', rest @ ..] => (0..=file.len()).any(|i| matches(rest, &file[i..])),
        [b'*', rest @ ..] => {
            let end = file.iter().position(|c| *c == b'/').unwrap_or(file.len());
            (0..=end).any(|i| matches(rest, &file[i..]))
        }
        [first, rest @ ..] => file
            .split_first()
            .is_some_and(|(c, tail)| c == first && matches(rest, tail)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(on: &str, changed: &[&str]) -> Result<bool, String> {
        run_for(on, changed, "main", false)
    }

    fn run_for(on: &str, changed: &[&str], base: &str, held: bool) -> Result<bool, String> {
        let yaml = serde_yaml_ng::from_str(&format!("on: {on}")).unwrap();
        let changed: Vec<String> = changed.iter().map(|s| s.to_string()).collect();
        starts(
            &yaml,
            PullRequest {
                base,
                changed: &changed,
                held,
            },
        )
    }

    #[test]
    fn events_and_filters() {
        assert_eq!(run("[push, pull_request]", &["a"]), Ok(true));
        assert_eq!(run("{push: {paths: [a]}}", &["a"]), Ok(false));
        assert_eq!(run("{pull_request: }", &["a"]), Ok(true));
        assert_eq!(run("{pull_request: {types: [closed]}}", &["a"]), Ok(false));
        assert!(run("{pull_request: {branches-ignore: [main]}}", &["a"]).is_err());
        assert_eq!(run("{pull_request: {branches: [main]}}", &["a"]), Ok(true));
        assert_eq!(
            run("{pull_request: {branches: ['x/*']}}", &["a"]),
            Ok(false)
        );
        let ignore = "{pull_request: {paths-ignore: ['docs/**']}}";
        assert_eq!(run(ignore, &["docs/a.md"]), Ok(false));
        assert_eq!(run(ignore, &["docs/a.md", "b"]), Ok(true));
    }

    #[test]
    fn held_workflows_run_only_in_the_combined_check() {
        let held = "{pull_request: {branches: [combined-check], paths: ['src/**']}}";
        assert_eq!(run(held, &["src/a"]), Ok(false));
        let combined = |on: &str, file: &str| run_for(on, &[file], "combined-check", true);
        assert_eq!(combined(held, "src/a"), Ok(true));
        assert_eq!(combined(held, "docs/a"), Ok(false));
        // GitHub starts these itself.
        for on in [
            "pull_request",
            "[push, pull_request]",
            "{pull_request: }",
            "{pull_request: {paths: ['src/**']}}",
            "{pull_request: {branches: [main]}}",
        ] {
            assert_eq!(combined(on, "src/a"), Ok(false), "{on}");
        }
    }

    #[test]
    fn paths() {
        assert!(run("{pull_request: {paths: ['a?']}}", &["a"]).is_err());
        for (pattern, file, expected) in [
            ("src/**", "src/a/b.cs", true),
            ("src/**", "srcs/a", false),
            ("src/*", "src/a/b.cs", false),
            ("src/*x.cs", "src/max.cs", true),
            ("**/x.md", "x.md", true),
            ("**/x.md", "a/b/x.md", true),
            ("*.md", "a/x.md", false),
            ("a.b", "aXb", false),
        ] {
            assert_eq!(selected(&[pattern], file), expected, "{pattern} {file}");
        }
        assert!(!selected(&["src/**", "!src/gen/**"], "src/gen/a"));
        assert!(selected(
            &["src/**", "!src/gen/**", "src/gen/a"],
            "src/gen/a"
        ));
    }
}
