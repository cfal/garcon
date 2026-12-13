use std::{
    collections::{BTreeMap, BTreeSet},
    time::Duration,
};

use futures::{StreamExt, stream};

use super::{Deferred, Retry, WorkflowDriver, diagnostic};

const MAX_PROBES: usize = 4;
const PROBE_TIMEOUT: Duration = Duration::from_secs(10);
const PROBE_INTERVAL: Duration = Duration::from_secs(1);

impl WorkflowDriver {
    pub(super) async fn probe_executors(&self, targets: BTreeSet<String>) -> BTreeSet<String> {
        let probes = stream::iter(targets)
            .map(|id| async move {
                let ready = tokio::time::timeout(
                    PROBE_TIMEOUT,
                    self.deps.admission.refresh_script_ready(&id),
                )
                .await
                .unwrap_or(false);
                (id, ready)
            })
            .buffer_unordered(MAX_PROBES);
        tokio::pin!(probes);
        let mut ready = BTreeSet::new();
        loop {
            tokio::select! {
                () = self.cancel.cancelled() => break,
                result = probes.next() => match result {
                    Some((id, true)) => { ready.insert(id); }
                    Some((_, false)) => {}
                    None => break,
                }
            }
        }
        ready
    }

    pub(super) fn defer_executors(&self, id: &str, version: u64, targets: BTreeSet<String>) {
        self.deferred.borrow_mut().insert(
            id.to_owned(),
            Deferred {
                version,
                diagnostic: diagnostic(
                    "workflow-script-unavailable",
                    "Waiting for script evaluation on the approved executor.",
                ),
                retry: Retry::Executors(targets),
            },
        );
        self.start_executor_probes();
    }

    pub(super) fn defer_plan(&self, id: &str, version: u64, targets: BTreeSet<String>) {
        self.deferred.borrow_mut().insert(
            id.to_owned(),
            Deferred {
                version,
                diagnostic: diagnostic(
                    "workflow-executor-unavailable",
                    "Waiting for all approved executors before checking the workflow launch plan.",
                ),
                retry: Retry::Plan(targets),
            },
        );
        self.start_executor_probes();
    }

    fn start_executor_probes(&self) {
        if !self.probing_executors.replace(true)
            && let Some(driver) = self.this.upgrade()
        {
            self.tasks.spawn_local(async move {
                driver.wait_for_executors().await;
                driver.probing_executors.set(false);
            });
        }
    }

    async fn wait_for_executors(&self) {
        while !self.sealed.get() {
            tokio::select! {
                () = self.cancel.cancelled() => return,
                () = tokio::time::sleep(PROBE_INTERVAL) => {}
            }
            let mut pending = BTreeMap::new();
            let mut targets = BTreeSet::new();
            for (id, deferred) in self.deferred.borrow().iter() {
                match &deferred.retry {
                    Retry::Executors(waiting) => targets.extend(waiting.iter().cloned()),
                    Retry::Plan(_) => {}
                    _ => continue,
                }
                pending.insert(id.clone(), deferred.version);
            }
            if pending.is_empty() {
                return;
            }
            let ready = self.probe_executors(targets).await;
            for (id, version) in pending {
                let resume = self.deferred.borrow().get(&id).is_some_and(|d| {
                    d.version == version
                        && match &d.retry {
                            Retry::Executors(waiting) => !waiting.is_disjoint(&ready),
                            Retry::Plan(executors) => executors
                                .iter()
                                .all(|executor| self.deps.admission.executor_ready(executor)),
                            _ => false,
                        }
                });
                if resume {
                    self.clear_deferred(&id);
                    self.wake(&id);
                }
            }
        }
    }
}
