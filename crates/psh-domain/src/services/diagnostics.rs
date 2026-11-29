//! Operator diagnostics: what `psh diagnose` reports.
//!
//! The report is meant to be shared with whoever helps debug an instance, so
//! it carries counts and sizes only. Nothing in it names a user, a file or a
//! key, and nothing in it can be used to reach the instance.

use std::sync::Arc;

use crate::Result;
use crate::model::diagnostics::InstanceStats;
use crate::ports::DiagnosticsStore;
use crate::time::Clock;

#[derive(Debug, Clone)]
pub struct DiagnosticsService {
    store: Arc<dyn DiagnosticsStore>,
    clock: Arc<dyn Clock>,
}

impl DiagnosticsService {
    pub fn new(store: Arc<dyn DiagnosticsStore>, clock: Arc<dyn Clock>) -> Self {
        Self { store, clock }
    }

    pub async fn instance_stats(&self) -> Result<InstanceStats> {
        self.store.instance_stats(self.clock.now()).await
    }
}
