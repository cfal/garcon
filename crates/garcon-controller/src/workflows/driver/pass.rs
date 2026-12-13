use std::{
    collections::{BTreeMap, HashMap, HashSet},
    rc::Rc,
};

use garcon_base::log::Logger;
use garcon_contract::workflows::{
    WorkflowAction, WorkflowData, WorkflowDiagnostic, WorkflowOperationKind,
    WorkflowOperationStatus, WorkflowRunOrigin, WorkflowSemanticsVersion,
};
use garcon_execution::managed_operation::ManagedForkPermissionPolicy;
use garcon_stores::workflows::{
    errors::WorkflowStoreErrorKind,
    records::{
        AttemptStatus, Checkpoint, CheckpointSource, CloseIntakeRequest, CommitOutcome,
        NewOperation, OperationRecord, RunSnapshot,
    },
};
use garcon_workflows::Domain;
use tokio::sync::SemaphorePermit;

use super::{
    PassEnd, WorkflowDriver,
    attempt::Prepared,
    blocked, diagnostic,
    evaluation::{Frontier, LiveJob, LiveReply},
    ports::LaunchCheck,
    snapshot::{Loaded, LoadedRun, load},
};

const LOAD_ATTEMPTS: usize = 3;
pub(super) const MAX_PREPARED_PER_PASS: usize = 64;

pub(super) struct RunContext {
    pub(super) run_id: String,
    pub(super) snapshot: RunSnapshot,
    pub(super) version: u64,
    pub(super) semantics: WorkflowSemanticsVersion,
    pub(super) fork_permissions: ManagedForkPermissionPolicy,
    pub(super) pr_review: bool,
}

impl RunContext {
    pub(super) fn action(&self, index: usize) -> Option<&WorkflowAction> {
        self.snapshot.program.actions.get(index)
    }
}

pub(super) struct Candidate {
    pub(super) operation_id: String,
    action_id: String,
    pub(super) kind: WorkflowOperationKind,
    data: WorkflowData,
    fork_source: Option<String>,
}

impl Candidate {
    fn from_record(record: OperationRecord) -> Self {
        Self {
            operation_id: record.id,
            action_id: record.action_id,
            kind: record.kind,
            data: record.data,
            fork_source: record.fork_source,
        }
    }

    fn from_admitted(operation: NewOperation) -> Option<Self> {
        operation.kind.launches().then(|| Self {
            operation_id: operation.id,
            action_id: operation.action_id,
            kind: operation.kind,
            data: operation.data,
            fork_source: operation.fork_source,
        })
    }
}

pub(super) fn live_domain(run_id: &str, snapshot: &RunSnapshot) -> Domain {
    Domain::Live {
        run_id: run_id.to_owned(),
        launch_digest: snapshot.consent.preview_digest.clone(),
    }
}

impl WorkflowDriver {
    async fn admit_evaluation(&self) -> Option<SemaphorePermit<'_>> {
        tokio::select! {
            biased;
            () = self.cancel.cancelled() => None,
            permit = self.gate.acquire() => permit.ok(),
        }
    }

    async fn load_stable(&self, run_id: &str) -> Option<LoadedRun> {
        for _ in 0..LOAD_ATTEMPTS {
            match load(&self.deps.journal, run_id).await {
                Ok(Loaded::Ready(run)) => return Some(*run),
                Ok(Loaded::Inactive) => return None,
                Ok(Loaded::Moved) => {}
                Err(error) => {
                    self.logger.warn(&format!(
                        "Workflow run {run_id} could not be read: {}",
                        error.message
                    ));
                    return None;
                }
            }
        }
        self.logger.warn(&format!(
            "Workflow run {run_id} kept changing while it was read; waiting for the next wake"
        ));
        None
    }

    pub(super) async fn pass(&self, run_id: &str) -> PassEnd {
        if self.sealed.get() {
            return PassEnd::Done;
        }
        let Some(permit) = self.admit_evaluation().await else {
            return PassEnd::Done;
        };
        let Some(loaded) = self.load_stable(run_id).await else {
            return PassEnd::Done;
        };
        let LoadedRun {
            detail,
            bundle,
            operations,
            events,
        } = loaded;
        let version = detail.summary.journal_version;
        let remaining = detail
            .summary
            .budget
            .launch_limit
            .saturating_sub(detail.summary.budget.launches_used);
        let pending: Vec<OperationRecord> = operations
            .iter()
            .filter(|operation| {
                operation.status == WorkflowOperationStatus::Pending
                    && (operation.kind.launches()
                        || operation.kind == WorkflowOperationKind::Workspace)
            })
            .cloned()
            .collect();
        let attempt_counts: HashMap<String, u32> = operations
            .iter()
            .map(|operation| (operation.id.clone(), operation.attempts))
            .collect();
        let job = LiveJob {
            domain: live_domain(run_id, &detail.snapshot),
            evaluator_version: detail.snapshot.evaluator_version.clone(),
            version,
            bundle_digest: detail.summary.bundle_digest.clone(),
            pinned_digest: detail.snapshot.bundle_digest.clone(),
            bundle,
            inputs: detail.snapshot.inputs.clone(),
            operations,
            events,
        };
        let reply = self.worker.run(job, &self.cancel).await;
        drop(permit);
        let mut frontier = match reply {
            Ok(LiveReply::Frontier(frontier)) => frontier,
            Ok(LiveReply::Blocked(diagnostic)) => {
                return self.block(run_id, version, diagnostic).await;
            }
            Ok(LiveReply::Interrupted) if !self.cancel.is_cancelled() => {
                return self
                    .block(
                        run_id,
                        version,
                        diagnostic(
                            "workflow-evaluation-deadline",
                            "Workflow evaluation exceeded its time budget.",
                        ),
                    )
                    .await;
            }
            Err(error) if !self.cancel.is_cancelled() => {
                return self
                    .block(
                        run_id,
                        version,
                        diagnostic(
                            "workflow-evaluation-failed",
                            &format!("Workflow evaluation could not finish: {error}"),
                        ),
                    )
                    .await;
            }
            Ok(LiveReply::Interrupted) | Err(_) => return PassEnd::Done,
        };
        let mut version = version;
        let mut admitted = Vec::new();
        if let Some(commit) = frontier.commit.take() {
            let proposed = commit.operations.clone();
            match self.deps.journal.commit(run_id.to_owned(), commit).await {
                Ok(CommitOutcome::Committed {
                    version: committed,
                    admitted: ids,
                }) => {
                    version = committed;
                    let ids: HashSet<String> = ids.into_iter().collect();
                    admitted = proposed
                        .into_iter()
                        .filter(|operation| ids.contains(&operation.id))
                        .collect();
                    if admitted
                        .iter()
                        .any(|operation| operation.kind == WorkflowOperationKind::Timer)
                    {
                        self.timer_changed.notify_one();
                    }
                }
                Ok(CommitOutcome::Mismatch { operation_id, .. }) => {
                    self.logger.warn(&format!(
                        "Workflow run {run_id} is blocked: {operation_id} no longer matches its recorded call"
                    ));
                    return PassEnd::Done;
                }
                Err(error) => return self.commit_refused(run_id, version, &error).await,
            }
        }
        if self.close_intakes(run_id, &frontier, &attempt_counts).await {
            return PassEnd::Again;
        }
        if self.sealed.get() {
            return PassEnd::Done;
        }
        let Some(semantics) =
            WorkflowSemanticsVersion::from_tag(&detail.snapshot.evaluator_version)
        else {
            return PassEnd::Done;
        };
        let workspace = pending
            .iter()
            .filter(|operation| operation.kind == WorkflowOperationKind::Workspace)
            .map(|operation| (operation.id.as_str(), &operation.data))
            .chain(
                admitted
                    .iter()
                    .filter(|operation| operation.kind == WorkflowOperationKind::Workspace)
                    .map(|operation| (operation.id.as_str(), &operation.data)),
            )
            .next();
        if let Some((operation_id, data)) = workspace {
            return self
                .drive_workspace(run_id, version, operation_id, data, &detail.snapshot)
                .await;
        }
        let run = Rc::new(RunContext {
            run_id: run_id.to_owned(),
            snapshot: detail.snapshot,
            version,
            semantics,
            fork_permissions: fork_permissions(semantics, &detail.summary.origin),
            pr_review: matches!(detail.summary.origin, WorkflowRunOrigin::PullRequest { .. }),
        });
        let candidates: Vec<Candidate> = pending
            .into_iter()
            .filter(|operation| operation.kind.launches())
            .map(Candidate::from_record)
            .chain(admitted.into_iter().filter_map(Candidate::from_admitted))
            .filter(|candidate| {
                !self
                    .attempts
                    .borrow()
                    .contains_key(&(run.run_id.clone(), candidate.operation_id.clone()))
            })
            .collect();
        if remaining == 0 {
            return self
                .limit_exhausted(&run.run_id, candidates.into_iter().map(|c| c.operation_id))
                .await;
        }
        let limit = MAX_PREPARED_PER_PASS.min(usize::try_from(remaining).unwrap_or(usize::MAX));
        self.admit(run, candidates, limit, &frontier.signals).await
    }

    async fn close_intakes(
        &self,
        run_id: &str,
        frontier: &Frontier,
        attempt_counts: &HashMap<String, u32>,
    ) -> bool {
        let mut closed = false;
        for producer in &frontier.closable {
            let (Some(attempt), Some(signal)) = (
                attempt_counts.get(producer).copied(),
                frontier.signals.get(producer).cloned(),
            ) else {
                continue;
            };
            match self
                .deps
                .journal
                .close_intake(CloseIntakeRequest {
                    run_id: run_id.to_owned(),
                    producer_operation_id: producer.clone(),
                    attempt,
                    signal_id: signal,
                })
                .await
            {
                Ok(_) => closed = true,
                Err(error) => self.logger.warn(&format!(
                    "Workflow run {run_id} could not close the intake of {producer}: {}",
                    error.message
                )),
            }
        }
        closed
    }

    async fn admit(
        &self,
        run: Rc<RunContext>,
        candidates: Vec<Candidate>,
        limit: usize,
        signals: &BTreeMap<String, String>,
    ) -> PassEnd {
        let mut prepared = Vec::new();
        for candidate in candidates.into_iter().take(limit) {
            match self.prepare(&run, candidate, signals).await {
                Ok(Some(ready)) => prepared.push(ready),
                Ok(None) => return PassEnd::Done,
                Err(diagnostic) => return self.block(&run.run_id, run.version, diagnostic).await,
            }
        }
        if self.sealed.get() {
            return PassEnd::Done;
        }
        for ready in prepared {
            self.spawn_attempt(run.clone(), ready);
        }
        PassEnd::Done
    }

    async fn prepare(
        &self,
        run: &RunContext,
        candidate: Candidate,
        signals: &BTreeMap<String, String>,
    ) -> Result<Option<Prepared>, WorkflowDiagnostic> {
        let (action_index, action) = run
            .snapshot
            .program
            .actions
            .iter()
            .enumerate()
            .find(|(_, action)| action.id == candidate.action_id)
            .ok_or_else(|| blocked("A recorded operation names an undeclared action."))?;
        let source = match &candidate.fork_source {
            None if candidate.kind == WorkflowOperationKind::Fork => {
                return Err(blocked("A fork operation has no checkpoint source."));
            }
            None => None,
            Some(reference) => {
                let checkpoint = match self
                    .deps
                    .journal
                    .checkpoint_source(run.run_id.clone(), reference.clone(), run.version)
                    .await
                {
                    Ok(checkpoint) => checkpoint,
                    Err(error) if error.kind == WorkflowStoreErrorKind::StaleVersion => {
                        self.wake(&run.run_id);
                        return Ok(None);
                    }
                    Err(error) => {
                        self.logger.warn(&format!(
                            "Workflow run {} could not read a fork checkpoint: {}",
                            run.run_id, error.message
                        ));
                        return Ok(None);
                    }
                };
                Some(confirmed_source(run, checkpoint)?)
            }
        };
        let launch = self
            .deps
            .admission
            .recheck(&LaunchCheck {
                run_id: &run.run_id,
                snapshot: &run.snapshot,
                action,
                fork_source: source.as_ref().map(|checkpoint| &checkpoint.capture),
            })
            .await
            .map_err(|error| diagnostic("workflow-admission-refused", &error.message))?;
        if let Some(source) = &source
            && source.capture.executor_id != launch.executor_id
        {
            return Err(blocked(
                "A point fork must run on the executor that produced its checkpoint.",
            ));
        }
        Ok(Some(Prepared {
            signal: signals.get(&candidate.operation_id).cloned(),
            operation_id: candidate.operation_id,
            kind: candidate.kind,
            data: candidate.data,
            action_index,
            source: source.map(|checkpoint| checkpoint.capture),
            launch,
        }))
    }
}

pub(super) fn fork_permissions(
    semantics: WorkflowSemanticsVersion,
    origin: &WorkflowRunOrigin,
) -> ManagedForkPermissionPolicy {
    if !semantics.is_v1() && *origin == WorkflowRunOrigin::Manual {
        ManagedForkPermissionPolicy::ApprovedDestination
    } else {
        ManagedForkPermissionPolicy::SourceCeiling
    }
}

fn confirmed_source(
    run: &RunContext,
    source: Option<CheckpointSource>,
) -> Result<Checkpoint, WorkflowDiagnostic> {
    let CheckpointSource {
        checkpoint,
        attempt,
    } = source.ok_or_else(|| blocked("The fork checkpoint is not recorded in this run."))?;
    let capture = &checkpoint.capture;
    let confirmed = checkpoint.run_id == run.run_id
        && attempt.is_some_and(|attempt| {
            attempt.operation_id == checkpoint.operation_id
                && attempt.number == checkpoint.attempt
                && attempt.status == AttemptStatus::Succeeded
                && match &attempt.reservation {
                    Some(reservation) => {
                        attempt.chat_confirmed
                            && reservation.executor_id == capture.executor_id
                            && reservation.chat_id.as_deref() == Some(capture.chat_id.as_str())
                            && reservation.turn_id == capture.source_turn_id
                    }
                    None => !run.semantics.is_v1(),
                }
        });
    if !confirmed {
        return Err(blocked(
            "The fork checkpoint is not linked to a confirmed successful turn of this run.",
        ));
    }
    Ok(checkpoint)
}
