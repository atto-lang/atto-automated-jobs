pub mod expr;
pub mod java;
pub mod nightly;
pub mod plan;
pub mod report;
pub mod run;
pub mod trigger;

/// Job names from the `PASS` and `FAIL` lines of a run's log.
pub fn finished(log: &str) -> Vec<String> {
    log.lines()
        .filter_map(|line| line.strip_prefix("PASS ").or(line.strip_prefix("FAIL ")))
        .filter_map(|line| line.split_once("s "))
        .map(|(_, id)| id.split(" :: ").next().unwrap_or(id).to_string())
        .collect()
}
