# workflow-replay

Runs the shell steps of a repository's GitHub workflows one after another on one
machine. Use it to learn whether the tests behind many small workflows still pass
when GitHub is not starting those workflows, or when one runner per job would take
too many runners.

A result is evidence about the steps, not a replacement for a hosted check: it
never reports a status to the source repository.

## Use

```sh
cargo build --release --locked
workflow-replay plan --source ../atto-source.rs --out plan.json --skip-workflow ci.yml
workflow-replay run --plan plan.json --source ../atto-source.rs \
  --repository atto-lang/atto-source.rs --sha "$COMMIT" --shard 0/10
```

`run` **deletes every untracked file in the source checkout**, and workflow steps
may install software. It starts only on a GitHub runner, or with
`--disposable-checkout`.

### One combined check for a pull request

With `--changed-files` the plan holds only what GitHub starts for that pull request:
it follows the `pull_request` filters, the job conditions and the runner that a
matrix chooses. Jobs for other systems are listed and stay separate workflows.

```sh
git diff --name-only "$BASE...$HEAD" > changed.txt
workflow-replay plan --source . --changed-files changed.txt --base main \
  --skip-workflow combined-pr-check.yml --out plan.json
workflow-replay run --plan plan.json --source . --repository "$GITHUB_REPOSITORY" \
  --sha "$HEAD" --strict --fresh-target --step-minutes 90 --summary "$GITHUB_STEP_SUMMARY"
```

`--strict` fails a job when its result depends on something the tool does not know, or
when an action it names does not exist. The checkout folder must then have the name of
the repository, because some checks read it.
Leave out, with `--skip-workflow`, a workflow that checks which GitHub job it runs in:
the tool does not pretend to be that job.
A filter the tool does not know stops the plan, so no check is left out silently.

### Running narrow checks less often

A workflow can keep its file filters and still not start on every commit. Give its
pull request trigger a base branch that does not exist:

```yaml
on:
  pull_request:
    branches: [combined-check]
    paths: ['src/**']
```

GitHub then never starts it, and `plan --held-for combined-check` in place of `--base`
chooses exactly these workflows. Do not create a branch with that name.

If a runner dies, save its log and run only the jobs without a result:

```sh
workflow-replay finished shard-*.log > finished.txt
workflow-replay run … --skip-file finished.txt
```

A job on a GitHub runner looks like this:

```yaml
strategy:
  fail-fast: false
  max-parallel: 3            # leave runners for other work
  matrix: {shard: [0, 1, 2, 3]}
steps:
  - run: |
      git clone -q https://github.com/atto-lang/atto-source.rs.git source
      git -C source checkout -q "$COMMIT"
      workflow-replay plan --source source --out plan.json --skip-workflow ci.yml
      workflow-replay run --plan plan.json --source source \
        --repository atto-lang/atto-source.rs --sha "$COMMIT" --shard ${{ matrix.shard }}/4
```

### Reporting failed nightly checks

`report` updates the text of one GitHub issue from the logs of a nightly run. Save the
output of each part as `part-1.log`, `part-2.log` and so on, then:

```sh
workflow-replay report --source . --logs logs --parts 8 --issue issue.md \
  --run "$RUN_URL" --date "$(date -u +%F)" --comment comment.md
```

`issue.md` holds the current text of the issue, or nothing, and gets the new text. If it
is empty afterwards, nothing fails and the issue can be closed. `comment.md` says what
changed and is empty if nothing did.

A nightly run covers only what changed, so an entry stays until the same job (workflow,
job and matrix values) passes, or no longer exists. A part without a log, one that
stopped early and one that ran out of time are named in the text and never count as
passed. The entry of a job that its own `if:` skips stays too.

Use logs of `--strict` runs: without it, a job whose result is unknown is not reported.

### Workflows that each have their own nightly schedule

`nightly` reads the latest finished run of every workflow with a `schedule` and keeps
one issue, "Nightly checks are failing on main", with those that fail:

```sh
workflow-replay nightly --source . --repository atto-lang/atto-source.rs \
  --since 2027-01-01T00:00:00Z --run URL --date 2027-01-02
```

It only prints the text. With `--publish` it also creates, updates or closes the issue
through `gh`, which needs `actions: read` and `issues: write`. A run that GitHub
cancelled, or refused before any step started, is no result: an earlier failure stays,
and a daily check without any result since `--since` is listed separately. A passing run
started by hand on `main` counts too.

## Output

| Line | Meaning |
| --- | --- |
| `PASS 3s workflow / job {matrix}` | every step that should run succeeded |
| `FAIL 3s workflow / job :: step (exit 1)` | the first failing step; its last 45 lines follow in `<<<LOG … >>>` |
| `SKIP …` | the condition of the job itself does not hold |
| `NOT_RUN …` | the time budget ran out first |
| `UNKNOWN … :: expression` | an expression the tool does not know; do not trust this job's result |

`plan` lists the jobs it leaves out: reusable workflows, jobs on other systems than
Ubuntu, jobs on ARM, and jobs that need a container or a service.

## Differences from GitHub

- All jobs share one checkout and its Rust `target` folders, which Git is told to
  ignore. Everything else that is untracked is deleted between jobs. Use
  `--fresh-target` for jobs that refuse ignored files; it is slower.
- On a GitHub runner all steps together get the memory of the machine minus 3 GB.
  A step that needs more fails instead of stopping the runner.
- Steps see a pull request event for the tested commit, and no tokens.
- Of the actions, only `actions/checkout`, `actions/setup-node` (always Node 22) and
  `dtolnay/rust-toolchain` have an effect. `actions/setup-dotnet` and
  `actions/setup-python` check that the versions are there; install them before `run`.
  `actions/setup-java` and `graalvm/setup-graalvm` select a Java that the caller installed
  and named with `--jdk`, such as `--jdk temurin-25=DIR`, or `--jdk graalvm-25.3-25=DIR`
  for GraalVM 25.3 with Java 25. A strict run fails the job if that Java is missing.
  Uploads and caches are left out.
- `needs` is ignored, and so are job conditions (`jobs.*.if`) without
  `--changed-files`, so more jobs run than on GitHub.
- A step may take at most 20 minutes, or `--step-minutes`.
- Packages that a job installs, and files it writes to `/tmp` or the home folder, stay
  for the next job. Processes it leaves running are stopped.
- `github.head_ref` comes from `GITHUB_HEAD_REF`, which GitHub sets for pull requests.
- Of earlier steps, only the outputs of `run` steps are available, and only values of one line.
