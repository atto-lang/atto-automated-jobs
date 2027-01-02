# ci-carrier

Runs a public repository's pull request workflows on another public repository,
the carrier, at one exact commit of the source. Use it when the source's own
Actions runs start no steps, or are queued for hours.

A carrier run is supplemental evidence for one commit. It never reports a status
to the source repository and does not replace a required check there.

## Use

```sh
cargo build --release --locked
ci-carrier plan --source ../atto-index.rs --head "$HEAD"
ci-carrier push --source ../atto-index.rs --repository atto-lang/atto-index.rs \
  --head "$HEAD" --carrier the1mills/atto-ci-mirror-test --carrier-checkout ../carrier
ci-carrier wait --carrier the1mills/atto-ci-mirror-test \
  --branch ci/atto-index-1234567 --expect 7
```

- **`plan`** prints the workflows that a pull request from `--base` (default
  `origin/main`) to `--head` starts. It reads each workflow's `pull_request` filters
  at `--head`, with the same rules as [`workflow-replay`](../workflow-replay/README.md).
- **`push`** converts those workflows, or the ones named with `--workflow`, and
  pushes them to a new branch of the carrier. By default the branch is
  `ci/<source name>-<first 7 characters of the commit>`. It prints the branch and
  the `wait` command. The carrier checkout is a clone of the carrier. Only its
  object store is used: its working tree, index and branches are left alone. With
  `--out DIR`, `push` writes the converted files to `DIR` and pushes nothing.
- **`wait`** polls once a minute until `--expect` runs on the branch have finished.
  It then prints one line per run: the conclusion, the workflow file and the run's
  URL. It exits with 0 when every run succeeded, 1 when one did not, and 3 on
  timeout.

`push` refuses a branch that already exists, because another session may be
waiting on it. Pass `--replace` only for a branch you pushed yourself.

## What changes in a workflow

- The workflow runs on `push`. Its `concurrency` is dropped, so it cannot cancel
  other sessions' runs. `permissions` are kept, or set to `contents: read` when the
  workflow has none.
- Each `actions/checkout` of the source is pinned. It checks out `--repository` at
  the full commit, without credentials; its other settings, such as `path` and
  `fetch-depth`, stay. A step after each checkout fails the job unless `HEAD` and
  its tree are exactly that commit's.
- Checkouts of other repositories are kept as they are. So is a checkout of the
  source at another ref, such as `main`; `push` prints a warning about it.
- `${{ github.sha }}`, `${{ github.event.pull_request.head.sha }}` and
  `${{ github.repository }}` name the source commit and repository, and
  `github.event_name` is `pull_request`. Anything else that reads the pull request
  event, such as `github.event.pull_request.number`, is empty on the carrier; `push`
  prints a warning for each one. So do the `GITHUB_SHA` and `GITHUB_REPOSITORY`
  environment variables, which GitHub sets to the carrier's values.
- `--drop-job ID` leaves a job out. A job that calls a reusable workflow must be
  left out this way, because it would run the carrier's copy.
- `--continue-on-error` lets every step except checkout and the tree check fail
  without stopping its job. Use it to see which steps fail, not as a pass.

## Why `wait` uses GraphQL

All sessions on one machine share one GitHub token and its hourly limits.
`gh run list` on the carrier costs about ten REST requests, because the carrier has
hundreds of workflows. `wait` sends one GraphQL request per poll. It asks for the
branch commit's check suites, which name each run's workflow file. The GraphQL
`workflow { name }` field is not used, because it can show a label from an earlier
run of the same file. A failed request is retried at the next poll.

## Tests

```sh
cargo test --locked
```

The tests need `git`. They never reach the network.
