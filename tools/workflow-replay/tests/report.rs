use std::collections::HashSet;
use workflow_replay::report::{results, update, Report};

const RUN: &str = "https://github.com/o/r/actions/runs/1";

fn night(old: &str, logs: &[Option<&str>], jobs: &[&str]) -> Report {
    let logs: Vec<Option<String>> = logs.iter().map(|l| l.map(str::to_string)).collect();
    let jobs: HashSet<String> = jobs.iter().map(|id| id.to_string()).collect();
    update(old, &logs, &jobs, RUN, "2027-01-02")
}

const A: &str = r#"a.yml / test {"mode":"debug"}"#;
const B: &str = r#"a.yml / test {"mode":"release"}"#;
const C: &str = "c.yml / probe";

fn log(lines: &[String]) -> String {
    lines.join("\n") + "\nSUMMARY pass=1 fail=1 notrun=0\n"
}
fn pass(id: &str) -> String {
    format!("PASS 12s {id}")
}
fn fail(id: &str) -> String {
    format!("FAIL 3s {id} :: Run `it` @team #12 (exit 1)\n<<<LOG {id}\nsome output\n>>>")
}

#[test]
fn a_failure_stays_until_the_same_matrix_job_passes() {
    let first = night("", &[Some(&log(&[fail(A), pass(B)]))], &[A, B, C]);
    let body = first.body.unwrap();
    assert!(body.contains(&format!(
        "- `{A}`: `Run it @team #12 (exit 1)`, [since 2027-01-02]({RUN})"
    )));
    assert!(!body.contains(B));
    assert!(first.comment.unwrap().contains("**Now failing:**"));

    // It did not run this night, and its sibling passed.
    let second = night(&body, &[Some(&log(&[pass(B), pass(C)]))], &[A, B, C]);
    assert_eq!(second.body.as_deref(), Some(body.as_str()));
    assert!(
        second.comment.is_none(),
        "nothing changed, so nothing is said"
    );

    let third = night(&body, &[Some(&log(&[pass(A)]))], &[A, B, C]);
    assert!(third.body.is_none(), "the issue can be closed");
    assert!(third
        .comment
        .unwrap()
        .contains("**Passing again, or removed:**"));
}

#[test]
fn a_repeated_failure_keeps_its_first_date() {
    let old = format!("- `{A}`: old step, [since 2026-12-30](u)\n");
    let new = night(&old, &[Some(&log(&[fail(A)]))], &[A]);
    assert!(new.body.unwrap().contains(old.trim_end()));
    assert!(new.comment.is_none());
}

#[test]
fn an_entry_goes_when_its_job_no_longer_exists() {
    let old = format!("- `{A}`: s, [since x](u)\n- `{C}`: s, [since x](u)\n");
    let new = night(&old, &[Some(&log(&[]))], &[A, B]);
    let body = new.body.unwrap();
    assert!(body.contains(A) && !body.contains(C));
}

#[test]
fn a_part_without_a_complete_result_never_counts_as_passed() {
    let old = format!("- `{A}`: s, [since x](u)\n");
    let cut = pass(B);
    let late = format!("{}\nNOT_RUN {A}\nSUMMARY pass=1 fail=0 notrun=1\n", pass(B));
    let good = log(&[pass(C)]);
    let new = night(
        &old,
        &[None, Some(&cut), Some(&late), Some(&good)],
        &[A, B, C],
    );
    let body = new.body.unwrap();
    assert!(body.contains(A));
    assert!(body.contains("**No complete result:** part 1, part 2, part 3 of 4"));

    // The same parts are silent again: no new comment. Later all is well.
    let again = night(
        &body,
        &[None, Some(&cut), Some(&late), Some(&good)],
        &[A, B, C],
    );
    assert!(again.comment.is_none());
    let well = night(&body, &[Some(&log(&[pass(A)]))], &[A, B, C]);
    assert!(well.body.is_none());
    assert!(well
        .comment
        .unwrap()
        .contains("All parts gave a complete result again."));
}

#[test]
fn only_silence_opens_an_issue_too() {
    let new = night("", &[None], &[A]);
    assert!(new.body.is_some() && new.comment.is_some());
    let quiet = night("", &[Some(&log(&[pass(A)]))], &[A]);
    assert!(quiet.body.is_none() && quiet.comment.is_none());
}

#[test]
fn output_of_a_failed_step_is_not_read_as_a_result() {
    let text = format!("FAIL 3s {A} :: s (exit 1)\n<<<LOG {A}\nPASS 1s {B}\nSUMMARY pass=9 fail=0 notrun=0\n>>>\nPASS 1s {C}\n");
    let all = results(&text);
    assert_eq!(all.passed.iter().collect::<Vec<_>>(), [C]);
    assert!(all.failed.contains_key(A) && !all.complete);
}

#[test]
fn an_unknown_expression_cancels_a_pass() {
    let all = results(&format!("{}\nUNKNOWN {A} :: needs.x.result\n", pass(A)));
    assert!(all.passed.is_empty());
}

#[test]
fn a_very_long_list_keeps_every_name() {
    let ids: Vec<String> = (0..600)
        .map(|n| format!("workflow-with-a-rather-long-name-{n}.yml / job"))
        .collect();
    let lines: Vec<String> = ids
        .iter()
        .map(|id| format!("FAIL 1s {id} :: {} (exit 1)", "x".repeat(300)))
        .collect();
    let jobs: Vec<&str> = ids.iter().map(String::as_str).collect();
    let new = night("", &[Some(&log(&lines))], &jobs);
    let body = new.body.unwrap();
    assert!(body.len() < 65_536 && ids.iter().all(|id| body.contains(id.as_str())));
    assert!(new.comment.unwrap().contains("and 550 more"));
    let again = night(&body, &[Some(&log(&lines))], &jobs);
    assert!(again.comment.is_none(), "the short form is read back");
}
