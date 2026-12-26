use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, atomic::AtomicBool},
    time::Duration,
};

use futures::{StreamExt, stream};
use garcon_base::{event_loop::EventLoopSteps, log::Logger};
use garcon_contract::workflows::WorkflowDiagnostic;
use garcon_stores::workflows::records::OpenedJournal;

use super::{PassEnd, WorkflowDriver, diagnostic};

const MAX_PROBES: usize = 4;
const PROBE_TIMEOUT: Duration = Duration::from_secs(10);
pub(super) const PROBE_INTERVAL: Duration = Duration::from_secs(1);

pub(super) struct Deferred {
    pub(super) version: u64,
    pub(super) retry: Retry,
}

#[derive(Clone, PartialEq, Eq)]
pub(super) enum Retry {
    Rights,
    Targets {
        rights: Option<std::rc::Rc<garcon_stores::workflows::records::WorkflowChatRights>>,
        plan: Option<BTreeSet<String>>,
        scripts: BTreeSet<String>,
        offline: BTreeSet<String>,
    },
    Evaluator,
    Ready,
    DeadlineExceeded,
    FailedAfterRecovery,
}

impl Retry {
    fn diagnostic(&self) -> WorkflowDiagnostic {
        match self {
            Self::Rights => diagnostic(
                "workflow-permission-required",
                "The chat that started this run may no longer use scripts or run child chats. The run will continue when access is restored.",
            ),
            Self::Targets { plan: Some(_), .. } => diagnostic(
                "workflow-executor-unavailable",
                "Waiting for the executors required by the workflow launch plan.",
            ),
            Self::Targets { offline, .. } if !offline.is_empty() => diagnostic(
                "workflow-executor-unavailable",
                "Waiting for the selected executor.",
            ),
            Self::Targets { .. } => diagnostic(
                "workflow-script-unavailable",
                "Waiting for script evaluation on the approved executor.",
            ),
            Self::Evaluator | Self::Ready => diagnostic(
                "evaluator-unavailable",
                "Workflow evaluation is unavailable. Waiting for recovery.",
            ),
            Self::DeadlineExceeded => diagnostic(
                "workflow-evaluation-deadline",
                "Workflow evaluation exceeded its deadline. Automatic replay is paused.",
            ),
            Self::FailedAfterRecovery => diagnostic(
                "evaluator-unavailable",
                "Workflow evaluation failed again after recovery. Automatic replay is paused.",
            ),
        }
    }
}

impl WorkflowDriver {
    pub(crate) async fn recover(&self, opened: &OpenedJournal) {
        self.start_timers();
        if !opened.recovered.is_empty() {
            self.logger.info(&format!(
                "{} workflow attempts were claimed before restart and are now unknown",
                opened.recovered.len()
            ));
        }
        let mut steps = EventLoopSteps::new("workflow recovery wakes");
        for run_id in &opened.active_run_ids {
            if self.sealed() {
                return;
            }
            self.wake(run_id);
            if steps.due() {
                steps.next().await;
            }
        }
    }

    pub(in crate::workflows) fn deferred_diagnostic(
        &self,
        id: &str,
        version: u64,
    ) -> Option<WorkflowDiagnostic> {
        self.state
            .borrow()
            .deferred
            .get(id)
            .filter(|d| d.version == version)
            .map(|d| d.retry.diagnostic())
    }

    pub(in crate::workflows) fn rights_changed(&self) {
        self.policy_changed.notify_waiters();
        let ids: Vec<_> = self
            .state
            .borrow()
            .deferred
            .iter()
            .filter(|(_, d)| d.retry == Retry::Rights)
            .map(|(id, _)| id.clone())
            .collect();
        for id in ids {
            self.clear_deferred(&id);
            self.wake(&id);
        }
    }

    pub(super) fn clear_deferred(&self, id: &str) {
        self.state.borrow_mut().deferred.remove(id);
    }

    pub(super) fn defer(&self, id: &str, version: u64, retry: Retry) -> PassEnd {
        let retry = if retry == Retry::Evaluator
            && self
                .state
                .borrow()
                .deferred
                .get(id)
                .is_some_and(|d| d.version == version && d.retry == Retry::Ready)
        {
            Retry::FailedAfterRecovery
        } else {
            retry
        };
        let Some(driver) = self.this.upgrade() else {
            return PassEnd::Done;
        };
        match &retry {
            Retry::Evaluator
                if !std::mem::replace(&mut self.state.borrow_mut().probing_evaluator, true) =>
            {
                self.tasks.spawn_local(async move {
                    driver.wait_for_evaluator().await;
                    driver.state.borrow_mut().probing_evaluator = false;
                });
            }
            Retry::Targets { .. }
                if !std::mem::replace(&mut self.state.borrow_mut().probing_executors, true) =>
            {
                self.tasks.spawn_local(async move {
                    driver.wait_for_executors().await;
                    driver.state.borrow_mut().probing_executors = false;
                });
            }
            _ => {}
        }
        self.state
            .borrow_mut()
            .deferred
            .insert(id.to_owned(), Deferred { version, retry });
        PassEnd::Deferred
    }

    pub(super) async fn probe_evaluator(
        &self,
        probe: impl FnOnce(Arc<AtomicBool>) -> bool + Send + 'static,
    ) -> bool {
        let cancelled = self.probe_cancelled.clone();
        tokio::task::spawn_blocking(move || probe(cancelled))
            .await
            .unwrap_or(false)
    }

    async fn wait_for_evaluator(&self) {
        while !self.sealed()
            && self
                .state
                .borrow()
                .deferred
                .values()
                .any(|d| d.retry == Retry::Evaluator)
        {
            tokio::select! {
                () = self.cancel.cancelled() => break,
                () = tokio::time::sleep(PROBE_INTERVAL) => {}
            }

            if !self.worker.wait_available(&self.cancel).await {
                break;
            }
            let pending: Vec<_> = self
                .state
                .borrow()
                .deferred
                .iter()
                .filter(|(_, d)| d.retry == Retry::Evaluator)
                .map(|(id, d)| (id.clone(), d.version))
                .collect();
            if pending.is_empty() {
                break;
            }
            if !self
                .probe_evaluator(garcon_eval_client::probe_with_cancel)
                .await
            {
                continue;
            }
            if !self.worker.wait_available(&self.cancel).await {
                break;
            }
            for (id, version) in pending {
                {
                    let mut state = self.state.borrow_mut();
                    let Some(d) = state.deferred.get_mut(&id) else {
                        continue;
                    };
                    if d.version != version || d.retry != Retry::Evaluator {
                        continue;
                    }
                    d.retry = Retry::Ready;
                }
                self.wake(&id);
            }
        }
    }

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

    async fn wait_for_executors(&self) {
        while !self.sealed() {
            tokio::select! {
                () = self.cancel.cancelled() => return,
                () = tokio::time::sleep(PROBE_INTERVAL) => {}
            }
            let mut pending = BTreeMap::new();
            let mut targets = BTreeSet::new();
            for (id, deferred) in self.state.borrow_mut().deferred.iter_mut() {
                if let Retry::Targets {
                    scripts, rights, ..
                } = &deferred.retry
                {
                    if !self.may_run(rights.as_deref()) {
                        deferred.retry = Retry::Rights;
                        continue;
                    }
                    targets.extend(scripts.iter().cloned());
                    pending.insert(id.clone(), deferred.version);
                }
            }
            if pending.is_empty() {
                return;
            }
            let ready = self.probe_executors(targets).await;
            for (id, version) in pending {
                let retry = self
                    .state
                    .borrow()
                    .deferred
                    .get(&id)
                    .filter(|d| d.version == version)
                    .map(|d| d.retry.clone());
                let Some(retry) = retry else { continue };
                let resume = match &retry {
                    Retry::Targets {
                        rights,
                        plan,
                        scripts,
                        offline,
                    } if self.may_run(rights.as_deref()) => {
                        !scripts.is_disjoint(&ready)
                            || offline
                                .iter()
                                .any(|id| self.deps.admission.executor_ready(id))
                            || plan.as_ref().is_some_and(|executors| {
                                executors
                                    .iter()
                                    .all(|id| self.deps.admission.executor_ready(id))
                            })
                    }
                    _ => false,
                };
                if resume
                    && self
                        .state
                        .borrow()
                        .deferred
                        .get(&id)
                        .is_some_and(|d| d.version == version && d.retry == retry)
                {
                    self.clear_deferred(&id);
                    self.wake(&id);
                }
            }
        }
    }
}
