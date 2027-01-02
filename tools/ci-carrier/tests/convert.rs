use ci_carrier::{convert, finished, runs, substitute_text, triggered, Options};
use serde_yaml_ng::Value;

const SHA: &str = "0123456789abcdef0123456789abcdef01234567";
const TREE: &str = "89abcdef0123456789abcdef0123456789abcdef";

fn options<'a>(drop: &'a [String], keep_going: bool) -> Options<'a> {
    Options {
        repository: "atto-lang/example",
        sha: SHA,
        tree: TREE,
        drop_jobs: drop,
        continue_on_error: keep_going,
    }
}

fn yaml(text: &str) -> Value {
    serde_yaml_ng::from_str(text).unwrap()
}

fn steps<'a>(w: &'a Value, job: &str) -> &'a Vec<Value> {
    w["jobs"][job]["steps"].as_sequence().unwrap()
}

const WORKFLOW: &str = r#"
name: tests
on:
  pull_request:
    paths: ["src/**"]
concurrency: { group: x, cancel-in-progress: true }
env: { CARGO_TERM_COLOR: always }
jobs:
  test:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v4
        with:
          path: source
          fetch-depth: 0
          token: ${{ secrets.X }}
      - uses: actions/checkout@v4
        with:
          repository: atto-lang/other
          path: other
      - run: echo ${{ github.event.pull_request.head.sha || github.sha }} ${{ github.repository }}
        if: github.event_name == 'pull_request'
      - run: cargo test
"#;

#[test]
fn pins_the_source_checkout_and_keeps_its_other_settings() {
    let w = yaml(
        &convert("tests.yml", WORKFLOW, &options(&[], false))
            .unwrap()
            .text,
    );
    assert_eq!(w["on"], yaml("[push]"));
    assert!(w.get("concurrency").is_none());
    assert_eq!(w["permissions"]["contents"], yaml("read"));
    assert_eq!(w["env"]["CARGO_TERM_COLOR"], yaml("always"));
    let s = steps(&w, "test");
    let with = &s[0]["with"];
    assert_eq!(with["repository"], yaml("atto-lang/example"));
    assert_eq!(with["ref"], yaml(SHA));
    assert_eq!(with["persist-credentials"], yaml("false"));
    assert_eq!(with["path"], yaml("source"));
    assert_eq!(with["fetch-depth"], yaml("0"));
    assert!(with.get("token").is_none());
    assert_eq!(s[1]["name"], yaml("Verify pinned source tree"));
    assert_eq!(s[1]["working-directory"], yaml("source"));
    let check = s[1]["run"].as_str().unwrap();
    assert!(check.contains(SHA) && check.contains(TREE));
}

#[test]
fn leaves_other_repositories_alone() {
    let w = yaml(
        &convert("tests.yml", WORKFLOW, &options(&[], false))
            .unwrap()
            .text,
    );
    let s = steps(&w, "test");
    assert_eq!(s[2]["with"]["repository"], yaml("atto-lang/other"));
    assert!(s[2]["with"].get("ref").is_none());
    assert_eq!(s.len(), 5, "checkout, verify, other checkout, two runs");
}

#[test]
fn names_the_source_instead_of_the_carrier() {
    let w = yaml(
        &convert("tests.yml", WORKFLOW, &options(&[], false))
            .unwrap()
            .text,
    );
    let s = steps(&w, "test");
    assert_eq!(
        s[3]["run"].as_str().unwrap(),
        format!("echo {SHA} atto-lang/example")
    );
    assert_eq!(
        s[3]["if"].as_str().unwrap(),
        "'pull_request' == 'pull_request'"
    );
}

#[test]
fn substitution_keeps_longer_names() {
    let o = options(&[], false);
    assert_eq!(
        substitute_text("${{ github.repository_owner }} ${{ github.sha }}", &o),
        format!("${{{{ github.repository_owner }}}} {SHA}")
    );
    assert_eq!(
        substitute_text("${{ format('{0}', github.sha) }}", &o),
        format!("${{{{ format('{{0}}', '{SHA}') }}}}")
    );
}

#[test]
fn warns_about_what_still_depends_on_the_pull_request() {
    let text = r#"
on: pull_request
jobs:
  a:
    runs-on: ubuntu-latest
    steps:
      - run: echo ${{ github.event.pull_request.number }} $GITHUB_SHA
"#;
    let c = convert("a.yml", text, &options(&[], false)).unwrap();
    assert_eq!(c.warnings.len(), 2, "{:?}", c.warnings);
}

#[test]
fn a_source_checkout_at_another_ref_is_not_pinned() {
    let text = r#"
on: pull_request
jobs:
  a:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v4
        with: { ref: main, path: base }
"#;
    let c = convert("a.yml", text, &options(&[], false)).unwrap();
    let w = yaml(&c.text);
    let s = steps(&w, "a");
    assert_eq!(s.len(), 1);
    assert_eq!(s[0]["with"]["ref"], yaml("main"));
    assert_eq!(s[0]["with"]["repository"], yaml("atto-lang/example"));
    assert_eq!(c.warnings.len(), 1);
}

const TWO_JOBS: &str = r#"
on: pull_request
jobs:
  lint:
    runs-on: ubuntu-latest
    steps: [{ run: "true" }]
  test:
    runs-on: ubuntu-latest
    needs: lint
    steps: [{ uses: actions/checkout@v4 }, { run: "false" }]
"#;

#[test]
fn drops_jobs_and_refuses_broken_needs() {
    let drop = vec!["test".to_string()];
    let w = yaml(
        &convert("a.yml", TWO_JOBS, &options(&drop, false))
            .unwrap()
            .text,
    );
    assert!(w["jobs"].get("test").is_none());
    let drop = vec!["lint".to_string()];
    let e = convert("a.yml", TWO_JOBS, &options(&drop, false))
        .err()
        .unwrap();
    assert!(e.contains("needs the dropped job lint"), "{e}");
}

#[test]
fn continue_on_error_spares_checkout_and_verify() {
    let w = yaml(
        &convert("a.yml", TWO_JOBS, &options(&[], true))
            .unwrap()
            .text,
    );
    let s = steps(&w, "test");
    assert!(s[0].get("continue-on-error").is_none());
    assert!(s[1].get("continue-on-error").is_none());
    assert_eq!(s[2]["continue-on-error"], yaml("true"));
}

#[test]
fn refuses_reusable_workflow_jobs() {
    let text = "on: pull_request\njobs:\n  a:\n    uses: ./.github/workflows/b.yml\n";
    let e = convert("a.yml", text, &options(&[], false)).err().unwrap();
    assert!(e.contains("--drop-job a"), "{e}");
}

#[test]
fn plans_by_the_pull_request_filters() {
    let workflows = vec![
        (
            "src.yml".to_string(),
            "on: { pull_request: { paths: ['src/**'] } }\njobs: {}".to_string(),
        ),
        (
            "docs.yml".to_string(),
            "on: { pull_request: { paths: ['docs/**'] } }\njobs: {}".to_string(),
        ),
        ("push.yml".to_string(), "on: push\njobs: {}".to_string()),
    ];
    let changed = vec!["src/lib.rs".to_string()];
    assert_eq!(
        triggered(&workflows, &changed, "main").unwrap(),
        vec!["src.yml"]
    );
}

#[test]
fn reads_graphql_check_suites() {
    let answer: serde_json::Value = serde_json::from_str(
        r#"{"data":{"repository":{"ref":{"target":{"oid":"abc1234def","checkSuites":{"nodes":[
        {"status":"COMPLETED","conclusion":"SUCCESS","workflowRun":{"url":"u1","file":{"path":".github/workflows/a.yml"}}},
        {"status":"IN_PROGRESS","conclusion":null,"workflowRun":{"url":"u2","file":{"path":".github/workflows/b.yml"}}},
        {"status":"QUEUED","conclusion":null,"workflowRun":null}
        ]}}}}}}"#,
    )
    .unwrap();
    let (oid, found) = runs(&answer).unwrap();
    assert_eq!(oid, "abc1234def");
    assert_eq!(found.len(), 2);
    assert_eq!(found[1].path, ".github/workflows/b.yml");
    assert!(!finished(&found, 2));
    assert!(finished(&found[..1], 1));
    assert!(!finished(&found[..1], 2));
    let missing: serde_json::Value =
        serde_json::from_str(r#"{"data":{"repository":{"ref":null}}}"#).unwrap();
    assert!(runs(&missing).is_err());
}

#[test]
fn plain_shell_text_is_left_alone() {
    let o = options(&[], false);
    assert_eq!(substitute_text("echo github.sha", &o), "echo github.sha");
}
