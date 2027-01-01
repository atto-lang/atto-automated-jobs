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

## Output

| Line | Meaning |
| --- | --- |
| `PASS 3s workflow / job {matrix}` | every step that should run succeeded |
| `FAIL 3s workflow / job :: step (exit 1)` | the first failing step; its last 45 lines follow in `<<<LOG … >>>` |
| `NOT_RUN …` | the time budget ran out first |
| `UNKNOWN … :: expression` | an expression the tool does not know; do not trust this job's result |

`plan` lists the jobs it leaves out: reusable workflows, jobs on other systems than
Ubuntu, and jobs that need a container or a service.

## Differences from GitHub

- All jobs share one checkout and its Rust `target` folders, which Git is told to
  ignore. Everything else that is untracked is deleted between jobs. Use
  `--fresh-target` for jobs that refuse ignored files; it is slower.
- On a GitHub runner all steps together get the memory of the machine minus 3 GB.
  A step that needs more fails instead of stopping the runner.
- Steps see a pull request event for the tested commit, and no tokens.
- Of the actions, only `actions/checkout`, `actions/setup-node` (always Node 22) and
  `dtolnay/rust-toolchain` have an effect. Uploads and caches are left out.
- Job conditions (`jobs.*.if`) and `needs` are ignored, so more jobs run than on GitHub.
- A step may take at most 20 minutes.
- `${{ steps.… }}` outputs are not available.
