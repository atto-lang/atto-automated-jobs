use std::{fs, path::Path, process::Command};

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(dir)
        .args(args)
        .env("GIT_AUTHOR_NAME", "t")
        .env("GIT_AUTHOR_EMAIL", "t@example.com")
        .env("GIT_COMMITTER_NAME", "t")
        .env("GIT_COMMITTER_EMAIL", "t@example.com")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim().to_string()
}

fn carrier(args: &[&str]) -> (bool, String, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_ci-carrier"))
        .args(args)
        .output()
        .unwrap();
    let text = |b: Vec<u8>| String::from_utf8(b).unwrap();
    (out.status.success(), text(out.stdout), text(out.stderr))
}

#[test]
fn plans_and_writes_a_workflow_that_ends_in_a_block() {
    let dir = std::env::temp_dir().join(format!("ci-carrier-cli-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join(".github/workflows")).unwrap();
    git(&dir, &["init", "-q", "-b", "main"]);
    fs::write(dir.join("README.md"), "x\n").unwrap();
    // The run block is the last thing in the file, so its final newline is the file's.
    let workflow = "on: { pull_request: { paths: ['src/**'] } }\njobs:\n  a:\n    runs-on: ubuntu-latest\n    steps:\n      - uses: actions/checkout@v4\n      - run: |\n          echo one\n          echo two\n";
    fs::write(dir.join(".github/workflows/a.yml"), workflow).unwrap();
    fs::write(
        dir.join(".github/workflows/b.yml"),
        "on: { pull_request: { paths: ['docs/**'] } }\njobs: { b: { runs-on: x, steps: [] } }\n",
    )
    .unwrap();
    git(&dir, &["add", "-A"]);
    git(&dir, &["commit", "-q", "-m", "base"]);
    fs::create_dir_all(dir.join("src")).unwrap();
    fs::write(dir.join("src/lib.rs"), "\n").unwrap();
    git(&dir, &["add", "-A"]);
    git(&dir, &["commit", "-q", "-m", "change"]);
    let head = git(&dir, &["rev-parse", "HEAD"]);
    let source = dir.to_str().unwrap();

    let (ok, out, err) = carrier(&[
        "plan", "--source", source, "--head", "HEAD", "--base", "HEAD~1",
    ]);
    assert!(ok, "{err}");
    assert_eq!(out, ".github/workflows/a.yml\n");

    let written = dir.join("out");
    let (ok, _, err) = carrier(&[
        "push",
        "--source",
        source,
        "--repository",
        "example/source",
        "--head",
        "HEAD",
        "--base",
        "HEAD~1",
        "--out",
        written.to_str().unwrap(),
    ]);
    assert!(ok, "{err}");
    let text = fs::read_to_string(written.join("a.yml")).unwrap();
    let yaml: serde_yaml_ng::Value = serde_yaml_ng::from_str(&text).unwrap();
    let steps = yaml["jobs"]["a"]["steps"].as_sequence().unwrap();
    assert_eq!(steps[0]["with"]["ref"].as_str(), Some(head.as_str()));
    assert_eq!(steps[2]["run"].as_str(), Some("echo one\necho two\n"));
    assert!(!written.join("b.yml").exists());
    fs::remove_dir_all(&dir).unwrap();
}
