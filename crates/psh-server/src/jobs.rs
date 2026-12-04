//! The outcome of background jobs and system mail, for the dashboard's
//! health panel.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use psh_domain::time::{Clock, SystemClock};
use serde::Serialize;

/// The last run of each job, shared between the jobs and the dashboard.
#[derive(Debug, Clone, Default)]
pub struct JobBoard(Arc<Mutex<BTreeMap<&'static str, JobRun>>>);

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JobRun {
    /// Unix seconds of the last run.
    pub last_run: i64,
    /// Whether the last run worked.
    pub ok: bool,
    /// What the last run did: rows purged, payloads deleted, messages sent.
    pub items: u64,
    pub runs: u64,
    pub failures: u64,
    /// Unix seconds of the last failure, if any.
    pub last_failure: Option<i64>,
}

impl JobBoard {
    /// Record one run of `job`: `Some(items)` when it worked.
    pub fn record(&self, job: &'static str, items: Option<u64>) {
        let now = SystemClock.now().0;
        let mut board = self
            .0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let run = board.entry(job).or_default();
        run.last_run = now;
        run.runs += 1;
        run.ok = items.is_some();
        run.items = items.unwrap_or(0);
        if items.is_none() {
            run.failures += 1;
            run.last_failure = Some(now);
        }
    }

    pub fn snapshot(&self) -> BTreeMap<&'static str, JobRun> {
        self.0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_successes_and_failures() {
        let board = JobBoard::default();
        board.record("sweep", Some(3));
        board.record("sweep", None);
        let run = &board.snapshot()["sweep"];
        assert_eq!(
            (run.runs, run.failures, run.ok, run.items),
            (2, 1, false, 0)
        );
        assert!(run.last_failure.is_some());
    }
}
