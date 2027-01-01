#![cfg(unix)]
use std::{fs, path::Path, process::Command};

fn git(dir: &Path, args: &[&str]) -> String {
    let identity = ["-c", "user.name=t", "-c", "user.email=t@example.invalid"];
    let out = Command::new("git")
        .args(identity)
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim().to_string()
}

#[test]
fn replays_steps_in_a_clean_checkout() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("replay");
    let _ = fs::remove_dir_all(&dir);
    let repo = dir.join("repo");
    fs::create_dir_all(repo.join(".github/workflows")).unwrap();
    fs::write(
        repo.join(".github/workflows/w.yml"),
        r#"
on: [push]
jobs:
  passes:
    runs-on: ubuntu-24.04
    steps:
      - uses: actions/checkout@v4
      - id: first
        run: |
          echo "FROM=earlier" >> "$GITHUB_ENV"
          echo "said=a=b" >> "$GITHUB_OUTPUT"
          mkdir target; touch leftover target/built
      - run: test "${{ steps.first.outputs.said }}${{ steps.first.outputs.none }}" = a=b
      - run: test "$FROM" = earlier && test -z "$SAMPLE_TOKEN"
  sees_no_leftovers:
    runs-on: ubuntu-24.04
    steps: [{run: test ! -e leftover && test -z "$(git status --porcelain --untracked-files=all)"}]
  fails:
    runs-on: ubuntu-24.04
    steps:
      - {name: Break, run: "echo reason; exit 7"}
      - {name: Skipped, run: "echo not printed > skipped-step; exit 8"}
      - {if: always(), run: test ! -e skipped-step}
  elsewhere:
    runs-on: ubuntu-24.04
    steps:
      - run: mkdir "$RUNNER_TEMP/away"
      - {working-directory: "${{ runner.temp }}/away", run: test "$(basename "$PWD")" = away}
  pipe:
    runs-on: ubuntu-24.04
    strategy: {matrix: {shell: [bash, sh]}}
    steps: [{run: "false | true"}]
  strict_pipe:
    runs-on: ubuntu-24.04
    steps: [{shell: bash, run: "false | true"}]
"#,
    )
    .unwrap();
    git(&repo, &["init", "-q"]);
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-qm", "x"]);
    let sha = git(&repo, &["rev-parse", "HEAD"]);
    let (plan, skip) = (dir.join("plan.json"), dir.join("skip"));
    fs::write(&skip, "w.yml / pipe {\"shell\":\"sh\"}\n").unwrap();
    let tool = || {
        let mut tool = Command::new(env!("CARGO_BIN_EXE_workflow-replay"));
        tool.env_remove("GITHUB_ACTIONS")
            .env("SAMPLE_TOKEN", "x")
            .env("TMPDIR", &dir);
        tool
    };
    assert!(tool()
        .arg("plan")
        .arg("--source")
        .arg(&repo)
        .arg("--out")
        .arg(&plan)
        .status()
        .unwrap()
        .success());
    let run = |extra: &[&str]| {
        let mut run = tool();
        run.arg("run")
            .arg("--plan")
            .arg(&plan)
            .arg("--source")
            .arg(&repo);
        run.args(["--repository", "o/r", "--sha", &sha])
            .arg("--skip-file")
            .arg(&skip)
            .args(extra);
        let out = run.output().unwrap();
        (
            out.status.code().unwrap(),
            String::from_utf8(out.stdout).unwrap(),
        )
    };

    // A developer's checkout must not be wiped by accident.
    fs::write(repo.join("precious"), "").unwrap();
    assert_eq!(run(&[]), (2, String::new()));
    assert!(repo.join("precious").exists());

    let (code, out) = run(&["--disposable-checkout"]);
    let results: Vec<String> = out
        .lines()
        .filter(|l| l.starts_with("PASS") || l.starts_with("FAIL") || l.starts_with("SUMMARY"))
        .map(|l| {
            l.split_whitespace()
                .filter(|w| !w.ends_with('s') || w.len() > 4)
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect();
    assert_eq!(code, 1);
    assert_eq!(
        results,
        [
            "PASS w.yml / passes",
            "PASS w.yml / sees_no_leftovers",
            "FAIL w.yml / fails :: Break (exit 7)",
            "PASS w.yml / elsewhere",
            "PASS w.yml / pipe {\"shell\":\"bash\"}",
            "FAIL w.yml / strict_pipe :: false | true (exit 1)",
            "SUMMARY pass=4 fail=2 notrun=0",
        ],
        "{out}"
    );
    assert!(out.contains("<<<LOG w.yml / fails\nreason\n>>>"), "{out}");
    assert!(repo.join("target/built").exists());
    run(&[
        "--disposable-checkout",
        "--fresh-target",
        "--only",
        "sees_no",
    ]);
    assert!(!repo.join("target").exists());
    let (_, out) = run(&["--disposable-checkout", "--shard", "1/5"]);
    assert!(
        out.contains("w.yml / sees_no_leftovers") && out.contains("SUMMARY pass=1 fail=0"),
        "{out}"
    );
}

#[test]
fn strict_runs_need_the_name_of_the_repository() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("strict");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("plan.json"), "[]").unwrap();
    let run = |repository: &str| {
        Command::new(env!("CARGO_BIN_EXE_workflow-replay"))
            .args(["run", "--plan", "plan.json", "--source", ".", "--sha", "x"])
            .args([
                "--strict",
                "--disposable-checkout",
                "--repository",
                repository,
            ])
            .env_remove("GITHUB_ACTIONS")
            .current_dir(&dir)
            .status()
            .unwrap()
    };
    assert_eq!(run("o/strict").code(), Some(0));
    assert_eq!(run("o/other").code(), Some(2));
}
