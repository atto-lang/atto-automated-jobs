use serde_json::{json, Value};
use std::collections::BTreeMap;
use workflow_replay::{
    nightly::{judge, read, schedule, Jobs},
    report::{merge, Report},
};

const RUN: &str = "https://github.com/o/r/actions/runs/1";

fn run(id: u64, file: &str, hour: u32, status: &str, conclusion: Option<&str>) -> Value {
    json!({
        "id": id, "path": format!(".github/workflows/{file}"), "status": status,
        "conclusion": conclusion, "created_at": format!("2027-01-02T{hour:02}:00:00Z"),
        "html_url": format!("u{id}"),
    })
}

/// Runs with an odd number failed in a step; those with an even number started none.
fn night(old: &str, files: &[(&str, bool)], runs: &[Value]) -> (Report, Vec<u64>) {
    let files: BTreeMap<String, bool> = files.iter().map(|(f, d)| (f.to_string(), *d)).collect();
    let mut asked = vec![];
    let mut jobs = |id: u64| {
        asked.push(id);
        Ok(if id % 2 == 1 {
            Jobs::Failed(format!("guest / step {id}"))
        } else {
            Jobs::NothingRan
        })
    };
    let night = read(&files, runs, &mut jobs, RUN, "2027-01-02").unwrap();
    (merge(old, &night), asked)
}

#[test]
fn the_latest_real_result_decides() {
    let runs = [
        run(1, "a.yml", 4, "completed", Some("failure")),
        run(2, "a.yml", 6, "completed", Some("failure")),
        run(4, "a.yml", 7, "completed", Some("cancelled")),
        run(6, "a.yml", 8, "queued", None),
        run(3, "b.yml", 4, "completed", Some("failure")),
        run(5, "b.yml", 5, "completed", Some("success")),
        run(7, "other.yml", 5, "completed", Some("failure")),
    ];
    let (new, asked) = night("", &[("a.yml", true), ("b.yml", true)], &runs);
    let body = new.body.unwrap();
    assert!(body.contains("- `a.yml`: `guest / step 1`, [since 2027-01-02](u1)"));
    assert!(!body.contains("b.yml") && !body.contains("other.yml"));
    assert!(!body.contains("No complete result"));
    assert_eq!(asked, [2, 1], "only runs that matter are looked up");
}

#[test]
fn a_check_without_a_result_is_listed_and_keeps_its_entry() {
    let old = "- `a.yml`: `s`, [since 2026-12-30](u)\n";
    let files = [("a.yml", true), ("b.yml", true), ("weekly.yml", false)];
    let runs = [
        run(2, "a.yml", 4, "completed", Some("failure")),
        run(4, "a.yml", 3, "queued", None),
    ];
    let (new, _) = night(old, &files, &runs);
    let body = new.body.unwrap();
    assert!(body.contains(old.trim_end()));
    assert!(body.contains("a.yml: [no step was started, 2027-01-02](u2)"));
    assert!(body.contains("b.yml: no run"));
    assert!(!body.contains("weekly.yml"));
    assert!(body.contains("[2 of 3]"));
    assert!(new.comment.unwrap().contains("No complete result"));

    // Another number of silent checks the next night is no news.
    let runs = [run(9, "b.yml", 4, "completed", Some("success"))];
    let (again, _) = night(&body, &files, &runs);
    assert!(again.comment.is_none(), "{:?}", again.comment);
    assert!(again.body.unwrap().contains("[1 of 3]"));
}

#[test]
fn the_issue_closes_when_all_pass_or_are_gone() {
    let old = "**No complete result:** some checks have not finished in the last two days ([1 of 2](u)). x\n\n- `a.yml`: `s`, [since x](u)\n- `gone.yml`: `s`, [since x](u)\n";
    let runs = [run(8, "a.yml", 4, "completed", Some("success"))];
    let (new, _) = night(old, &[("a.yml", true)], &runs);
    assert!(new.body.is_none());
    let comment = new.comment.unwrap();
    assert!(comment.contains("`gone.yml`") && comment.contains("recent result again"));
}

#[test]
fn a_lookup_that_fails_stops_the_report() {
    let files = BTreeMap::from([("a.yml".to_string(), true)]);
    let runs = [run(1, "a.yml", 4, "completed", Some("failure"))];
    let mut jobs = |_| Err("gh: 403".to_string());
    assert!(read(&files, &runs, &mut jobs, RUN, "d").is_err());
}

#[test]
fn jobs_without_steps_are_no_result() {
    let none = [
        json!({"jobs": []}),
        json!({"jobs": [{"name": "x", "conclusion": "failure", "steps": []}]}),
        json!({"jobs": [{"name": "x", "conclusion": "failure"}]}),
    ];
    assert!(none.iter().all(|a| matches!(judge(a), Jobs::NothingRan)));
    let step = |name: &str, end: &str| json!({"name": name, "conclusion": end});
    let job = |end: &str, steps: Value| json!({"name": "guest", "conclusion": end, "steps": steps});
    for (end, last) in [("failure", "failure"), ("cancelled", "cancelled")] {
        let steps = json!([
            step("one", "success"),
            step("two", last),
            step("three", "skipped")
        ]);
        let answer =
            json!({"jobs": [job("success", json!([step("z", "success")])), job(end, steps)]});
        assert!(matches!(judge(&answer), Jobs::Failed(s) if s == "guest / two"));
    }
}

#[test]
fn schedules() {
    let on = |on: &str| schedule(&format!("on: {on}\njobs: {{}}"));
    assert_eq!(on("push"), Ok(None));
    assert_eq!(on("{push: , workflow_dispatch: }"), Ok(None));
    assert_eq!(on("{schedule: [{cron: '37 4 * * *'}]}"), Ok(Some(true)));
    assert_eq!(on("{schedule: [{cron: '37 4 * * 1'}]}"), Ok(Some(false)));
    assert!(on("{schedule: daily}").is_err());
}
