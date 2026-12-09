//! Installs that run in the background, so the dashboard can show how far
//! each one got. Jobs live in memory: a restart forgets them, and a
//! finished job is forgotten after [`KEEP`].

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::Serialize;

/// How long a finished job stays readable.
pub const KEEP: Duration = Duration::from_secs(10 * 60);

/// Where an install is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "phase", rename_all = "camelCase")]
pub enum Phase {
    /// Receiving the package: `done` of `total` bytes.
    Downloading {
        done: u64,
        total: u64,
    },
    /// Checking the package against the signed index's SHA-256.
    Verifying,
    /// Checking the package's files and moving them into place.
    Unpacking,
    /// Installed; `version` is now live.
    Done {
        version: String,
    },
    Failed {
        message: String,
    },
}

impl Phase {
    pub fn finished(&self) -> bool {
        matches!(self, Self::Done { .. } | Self::Failed { .. })
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Job {
    pub id: String,
    pub plugin: String,
    pub version: String,
    /// Whether another version was installed when the job started.
    pub update: bool,
    #[serde(flatten)]
    pub phase: Phase,
    #[serde(skip)]
    finished_at: Option<Instant>,
}

#[derive(Debug, Clone, Default)]
pub struct InstallJobs {
    jobs: Arc<Mutex<HashMap<String, Job>>>,
}

impl InstallJobs {
    /// Starts tracking an install of `plugin`, or `None` while another one
    /// of the same plugin is still running.
    pub fn begin(&self, plugin: &str, version: &str, update: bool, total: u64) -> Option<Job> {
        let mut jobs = self.lock();
        let now = Instant::now();
        jobs.retain(|_, job| job.finished_at.is_none_or(|at| now - at < KEEP));
        if jobs
            .values()
            .any(|job| job.plugin == plugin && !job.phase.finished())
        {
            return None;
        }
        let job = Job {
            id: hex::encode(super::nonce()),
            plugin: plugin.into(),
            version: version.into(),
            update,
            phase: Phase::Downloading { done: 0, total },
            finished_at: None,
        };
        jobs.insert(job.id.clone(), job.clone());
        Some(job)
    }

    /// Moves job `id` on. A finished job does not change any more.
    pub fn report(&self, id: &str, phase: Phase) {
        let mut jobs = self.lock();
        if let Some(job) = jobs.get_mut(id)
            && !job.phase.finished()
        {
            if phase.finished() {
                job.finished_at = Some(Instant::now());
            }
            job.phase = phase;
        }
    }

    pub fn get(&self, id: &str) -> Option<Job> {
        self.lock().get(id).cloned()
    }

    /// Jobs still running.
    pub fn running(&self) -> Vec<Job> {
        let mut running: Vec<Job> = self
            .lock()
            .values()
            .filter(|job| !job.phase.finished())
            .cloned()
            .collect();
        running.sort_by(|a, b| a.plugin.cmp(&b.plugin));
        running
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, Job>> {
        // A panic while holding the lock leaves plain data behind; keep going.
        self.jobs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_running_install_per_plugin() {
        let jobs = InstallJobs::default();
        let first = jobs.begin("csv-viewer", "1.0.0", false, 10).unwrap();
        assert!(jobs.begin("csv-viewer", "1.0.0", false, 10).is_none());
        assert!(jobs.begin("json-viewer", "1.0.0", false, 10).is_some());
        jobs.report(
            &first.id,
            Phase::Downloading {
                done: 10,
                total: 10,
            },
        );
        jobs.report(
            &first.id,
            Phase::Done {
                version: "1.0.0".into(),
            },
        );
        // A finished job does not move back.
        jobs.report(&first.id, Phase::Verifying);
        assert_eq!(
            jobs.get(&first.id).unwrap().phase,
            Phase::Done {
                version: "1.0.0".into()
            }
        );
        assert!(jobs.begin("csv-viewer", "1.0.1", true, 10).is_some());
        assert_eq!(jobs.running().len(), 2);
    }

    #[test]
    fn finished_jobs_are_forgotten() {
        let jobs = InstallJobs::default();
        let job = jobs.begin("csv-viewer", "1.0.0", false, 10).unwrap();
        jobs.report(
            &job.id,
            Phase::Failed {
                message: "no".into(),
            },
        );
        jobs.lock().get_mut(&job.id).unwrap().finished_at =
            Some(Instant::now() - KEEP - Duration::from_secs(1));
        jobs.begin("json-viewer", "1.0.0", false, 10).unwrap();
        assert!(jobs.get(&job.id).is_none());
    }

    #[test]
    fn a_job_serializes_flat() {
        let jobs = InstallJobs::default();
        let job = jobs.begin("csv-viewer", "1.0.0", false, 10).unwrap();
        let value = serde_json::to_value(&job).unwrap();
        assert_eq!(value["phase"], "downloading");
        assert_eq!(value["total"], 10);
        assert_eq!(value["plugin"], "csv-viewer");
    }
}
