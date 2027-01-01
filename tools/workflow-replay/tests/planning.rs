use serde_json::{json, Value};
use std::collections::HashMap;
use workflow_replay::{expr, plan};

fn combos(matrix: Value) -> Vec<Value> {
    plan::combinations(&matrix)
        .into_iter()
        .map(Value::Object)
        .collect()
}

#[test]
fn matrix_follows_github_rules() {
    assert_eq!(combos(Value::Null), [json!({})]);
    assert_eq!(
        combos(json!({"include": [{"a": 1}, {"a": 2}]})),
        [json!({"a": 1}), json!({"a": 2})]
    );
    assert_eq!(
        combos(json!({"os": ["l", "w"], "v": [1, 2], "exclude": [{"os": "w", "v": 1}]})),
        [
            json!({"os": "l", "v": 1}),
            json!({"os": "l", "v": 2}),
            json!({"os": "w", "v": 2})
        ]
    );
    // The first entry extends a match, the second extends all, the third is a job of its own.
    assert_eq!(
        combos(json!({"os": ["l", "w"], "include": [{"os": "l", "x": 1}, {"y": 2}, {"os": "m"}]})),
        [
            json!({"os": "l", "x": 1, "y": 2}),
            json!({"os": "w", "y": 2}),
            json!({"os": "m"})
        ]
    );
}

#[test]
fn jobs_that_cannot_be_replayed_are_listed_with_a_reason() {
    let mut plan = plan::Plan {
        jobs: vec![],
        skipped: vec![],
    };
    let yaml = "on: [push]\nenv: {A: 1, B: 2}\njobs:\n  ok:\n    runs-on: ubuntu-24.04\n    env: {B: 3}\n    steps: [{run: 'true', working-directory: d}]\n  mac: {runs-on: macos-15, steps: []}\n  reuse: {uses: ./x.yml}\n  db: {runs-on: ubuntu-24.04, services: {pg: {image: pg}}, steps: []}\n";
    plan::add_workflow(&mut plan, "w.yml", yaml).unwrap();
    assert_eq!(plan.jobs.len(), 1);
    assert_eq!(plan.jobs[0]["env"], json!({"A": 1, "B": 3}));
    assert_eq!(plan.jobs[0]["steps"][0]["wd"], "d");
    assert_eq!(plan::job_id(&plan.jobs[0]), "w.yml / ok");
    assert_eq!(
        plan.skipped,
        [
            "w.yml / mac: runs on \"macos-15\"",
            "w.yml / reuse: reusable workflow",
            "w.yml / db: needs `services`"
        ]
    );
}

#[test]
fn expressions_and_conditions() {
    let (matrix, env) = (
        json!({"os": "l"}),
        HashMap::from([("E".to_string(), "e".to_string())]),
    );
    let ctx = expr::Context {
        matrix: &matrix,
        env: &env,
        sha: "abc",
        repository: "o/r",
        temp: "/t",
    };
    let mut unknown = vec![];
    let source =
        "${{ github.event.pull_request.head.sha || github.sha }} ${{matrix.os}} ${{ env.E }} $X";
    assert_eq!(expr::expand(source, &ctx, &mut unknown), "abc l e $X");
    let mut run =
        |condition: Value, failed| expr::should_run(&condition, failed, &ctx, &mut unknown);
    assert!(run(Value::Null, false) && !run(Value::Null, true));
    assert!(run(json!("always()"), true) && run(json!("${{ failure() }}"), true));
    assert!(!run(json!("failure()"), false));
    assert!(run(json!("matrix.os == 'l'"), false) && !run(json!("matrix.os == 'w'"), false));
    assert!(!run(json!("matrix.os == 'l'"), true));
    assert!(run(
        json!("${{ !cancelled() && steps.id.outcome == 'success' }}"),
        true
    ));
    assert!(!run(json!("hashFiles('x') != ''"), false));
    assert_eq!(unknown, ["hashFiles('x') != ''"]);
}

#[test]
fn finished_jobs_are_read_from_a_log() {
    let log =
        "x\nPASS 3s a.yml / j {\"v\":1}\nFAIL 10s b.yml / k :: Step (exit 1)\nNOT_RUN c.yml / l\n";
    assert_eq!(
        workflow_replay::finished(log),
        ["a.yml / j {\"v\":1}", "b.yml / k"]
    );
}
