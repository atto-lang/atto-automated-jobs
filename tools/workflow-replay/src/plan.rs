//! Turns `.github/workflows` into a flat list of jobs, one per matrix combination.

use serde_json::{json, Map, Value};
use std::{fs, path::Path};

pub struct Plan {
    pub jobs: Vec<Value>,
    /// Jobs that cannot be replayed here, each with the reason.
    pub skipped: Vec<String>,
}

pub fn build(source: &Path, skip_workflows: &[String]) -> Result<Plan, String> {
    let dir = source.join(".github/workflows");
    let mut files: Vec<_> = fs::read_dir(&dir)
        .map_err(|e| format!("{}: {e}", dir.display()))?
        .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
        .filter(|name| name.ends_with(".yml") || name.ends_with(".yaml"))
        .filter(|name| !skip_workflows.contains(name))
        .collect();
    files.sort();
    let mut plan = Plan {
        jobs: vec![],
        skipped: vec![],
    };
    for file in files {
        let text = fs::read_to_string(dir.join(&file)).map_err(|e| format!("{file}: {e}"))?;
        add_workflow(&mut plan, &file, &text)?;
    }
    Ok(plan)
}

pub fn add_workflow(plan: &mut Plan, file: &str, text: &str) -> Result<(), String> {
    let mut yaml: serde_yaml_ng::Value =
        serde_yaml_ng::from_str(text).map_err(|e| format!("{file}: {e}"))?;
    yaml.apply_merge().map_err(|e| format!("{file}: {e}"))?;
    // Only `jobs`, `env` and `defaults` matter; `on` may hold keys JSON cannot express.
    let part = |key: &str| -> Result<Value, String> {
        yaml.get(key).map_or(Ok(Value::Null), |v| {
            serde_json::to_value(v).map_err(|e| format!("{file}: {key}: {e}"))
        })
    };
    let (jobs, env, defaults) = (part("jobs")?, part("env")?, part("defaults")?);
    for (name, job) in jobs.as_object().into_iter().flatten() {
        if let Some(reason) = cannot_replay(job) {
            plan.skipped.push(format!("{file} / {name}: {reason}"));
            continue;
        }
        let mut merged_env = env.as_object().cloned().unwrap_or_default();
        merged_env.extend(job["env"].as_object().cloned().unwrap_or_default());
        let default = |key: &str| match &job["defaults"]["run"][key] {
            Value::Null => defaults["run"][key].clone(),
            value => value.clone(),
        };
        let steps: Vec<Value> = job["steps"]
            .as_array()
            .into_iter()
            .flatten()
            .map(step)
            .collect();
        for matrix in combinations(&job["strategy"]["matrix"]) {
            plan.jobs.push(json!({
                "wf": file, "job": name, "matrix": matrix, "env": merged_env,
                "timeout": job["timeout-minutes"], "shell": default("shell"),
                "wd": default("working-directory"), "steps": steps,
            }));
        }
    }
    Ok(())
}

fn cannot_replay(job: &Value) -> Option<String> {
    if !job["uses"].is_null() {
        return Some("reusable workflow".into());
    }
    for key in ["container", "services"] {
        if !job[key].is_null() {
            return Some(format!("needs `{key}`"));
        }
    }
    if job["strategy"]["matrix"].is_string() {
        return Some("matrix computed at run time".into());
    }
    let runner = job["runs-on"].to_string();
    (!runner.contains("ubuntu")).then(|| format!("runs on {runner}"))
}

fn step(step: &Value) -> Value {
    let keys = ["name", "if", "run", "uses", "with", "env", "shell"];
    let renamed = [("wd", "working-directory"), ("coe", "continue-on-error")];
    let pairs = keys.iter().map(|k| (*k, *k)).chain(renamed);
    let present = pairs.filter(|(_, from)| !step[*from].is_null());
    Value::Object(
        present
            .map(|(to, from)| (to.to_string(), step[from].clone()))
            .collect(),
    )
}

/// Follows GitHub's rules for `exclude` and `include`.
pub fn combinations(matrix: &Value) -> Vec<Map<String, Value>> {
    let empty = Map::new();
    let matrix = matrix.as_object().unwrap_or(&empty);
    let axes: Vec<_> = matrix
        .iter()
        .filter(|(key, _)| !matches!(key.as_str(), "include" | "exclude"))
        .filter_map(|(key, values)| Some((key, values.as_array()?)))
        .collect();
    let objects = |key: &str| -> Vec<Map<String, Value>> {
        let list = matrix
            .get(key)
            .and_then(Value::as_array)
            .into_iter()
            .flatten();
        list.filter_map(|v| v.as_object().cloned()).collect()
    };
    let mut base: Vec<Map<String, Value>> = if axes.is_empty() {
        vec![]
    } else {
        vec![Map::new()]
    };
    for (key, values) in &axes {
        base = base
            .iter()
            .flat_map(|combo| {
                values.iter().map(move |value| {
                    let mut next = combo.clone();
                    next.insert((*key).clone(), value.clone());
                    next
                })
            })
            .collect();
    }
    let excluded = objects("exclude");
    base.retain(|combo| {
        !excluded
            .iter()
            .any(|e| e.iter().all(|(k, v)| combo.get(k) == Some(v)))
    });
    let mut combos = base.clone();
    let mut extra = vec![];
    for include in objects("include") {
        // An entry extends every combination whose original values it does not change.
        let mut used = false;
        for (original, combo) in base.iter().zip(&mut combos) {
            if include
                .iter()
                .all(|(k, v)| original.get(k).is_none_or(|old| old == v))
            {
                combo.extend(include.clone());
                used = true;
            }
        }
        if !used {
            extra.push(include);
        }
    }
    combos.extend(extra);
    if combos.is_empty() && axes.is_empty() {
        combos.push(Map::new());
    }
    combos
}

/// The name used in results and skip lists: `workflow / job {matrix}`.
pub fn job_id(job: &Value) -> String {
    let matrix = match job["matrix"].as_object() {
        Some(m) if !m.is_empty() => format!(" {}", job["matrix"]),
        _ => String::new(),
    };
    format!("{} / {}{matrix}", text(&job["wf"]), text(&job["job"]))
}

pub fn text(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}
