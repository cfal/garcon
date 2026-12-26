use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    rc::Rc,
};

use garcon_base::{event_loop::EventLoopSteps, log::Logger};
use garcon_contract::workflows::{
    WorkflowAction, WorkflowData, WorkflowDiagnostic, WorkflowOperationKind, WorkflowRunOriginKind,
    WorkflowSettings,
};
use garcon_execution::managed_operation::ManagedForkPermissionPolicy;
use garcon_stores::workflows::{
    errors::WorkflowStoreErrorKind,
    records::{
        AttemptStatus, Checkpoint, CheckpointSource, CloseIntakeRequest, CommitOutcome,
        NewOperation, OperationOrigin, OperationRecord, RunSnapshot,
    },
};
use garcon_workflows::Domain;
use tokio::sync::SemaphorePermit;
use tokio_util::sync::CancellationToken;

use super::{
    super::launch::{LaunchBatch, MAX_PROJECT_LOOKUPS, script_target, static_executors},
    PassEnd, WorkflowDriver,
    attempt::{Prepared, Submission},
    blocked, diagnostic,
    evaluation::{ClosableIntake, Frontier, LiveJob, LiveReply},
    ports::LaunchCheck,
    recovery::Retry,
    snapshot::{Loaded, LoadedRun, load},
};

const LOAD_ATTEMPTS: usize = 3;
pub(super) const MAX_PREPARED_PER_PASS: usize = 64;

enum PrepareError {
    PlanUnavailable,
    InvocationUnavailable(String),
    InvocationRefused(String),
    Unavailable(String),
    Blocked(WorkflowDiagnostic),
}

impl From<WorkflowDiagnostic> for PrepareError {
    fn from(value: WorkflowDiagnostic) -> Self {
        Self::Blocked(value)
    }
}

pub(super) struct RunContext {
    pub(super) run_id: String,
    pub(super) pending_bypass: BTreeMap<String, WorkflowSettings>,
    pub(super) origin: WorkflowRunOriginKind,
    pub(super) approved_scopes: Vec<garcon_contract::workflows::WorkflowSettings>,
    pub(super) snapshot: RunSnapshot,
    pub(super) version: u64,
    pub(super) script_profile: garcon_contract::script_permissions::ScriptTurnProfile,
    pub(super) fork_permissions: ManagedForkPermissionPolicy,
}

impl RunContext {
    pub(super) fn action(&self, index: usize) -> Option<&WorkflowAction> {
        self.snapshot.program.actions.get(index)
    }
}

pub(super) struct Candidate {
    run_only: bool,
    has_prior_receipt: bool,
    approved_command: bool,
    pub(super) operation_id: String,
    pub(super) action_id: String,
    pub(super) kind: WorkflowOperationKind,
    pub(super) data: WorkflowData,
    fork_source: Option<String>,
}

fn invocation_data(origin: OperationOrigin, data: WorkflowData) -> WorkflowData {
    match origin {
        OperationOrigin::Program => data,
        OperationOrigin::RunOnly => WorkflowData::from([(
            "data".into(),
            serde_json::Value::Object(data.into_iter().collect()),
        )]),
    }
}

impl Candidate {
    pub(super) fn allows_steering(&self) -> bool {
        !self.has_prior_receipt && self.kind.allows_steering(&self.data)
    }

    fn from_record(
        record: OperationRecord,
        pending_with_receipt: &BTreeSet<String>,
        approved_commands: &BTreeSet<String>,
    ) -> Self {
        Self {
            has_prior_receipt: pending_with_receipt.contains(&record.id),
            approved_command: approved_commands.contains(&record.id),
            run_only: record.origin == OperationOrigin::RunOnly,
            operation_id: record.id,
            action_id: record.action_id,
            kind: record.kind,
            data: invocation_data(record.origin, record.data),
            fork_source: record.fork_source,
        }
    }

    fn from_admitted(operation: NewOperation) -> Option<Self> {
        operation.kind.launches().then(|| Self {
            has_prior_receipt: false,
            approved_command: false,
            run_only: false,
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
        if self.sealed() {
            return PassEnd::Done;
        }
        let Some(permit) = self.admit_evaluation().await else {
            return PassEnd::Done;
        };
        let cancellation = self.cancel.child_token();
        self.state
            .borrow_mut()
            .evaluating
            .insert(run_id.to_owned(), cancellation.clone());
        let end = self.evaluate_and_admit(run_id, permit, &cancellation).await;
        self.state.borrow_mut().evaluating.remove(run_id);
        end
    }

    async fn evaluate_and_admit(
        &self,
        run_id: &str,
        permit: SemaphorePermit<'_>,
        cancellation: &CancellationToken,
    ) -> PassEnd {
        let Some(loaded) = self.load_stable(run_id).await else {
            return PassEnd::Done;
        };
        let LoadedRun {
            mut detail,
            bundle,
            operations,
            events,
        } = loaded;
        let version = detail.summary.journal_version;
        if matches!(&detail.summary.origin, garcon_contract::workflows::WorkflowRunOrigin::Chat { chat_id } if detail.snapshot.chat_rights.as_ref().is_none_or(|stored| &stored.chat_id != chat_id))
        {
            return self
                .block(
                    run_id,
                    version,
                    blocked("The run has no verified starting chat permissions."),
                )
                .await;
        }
        if self
            .state
            .borrow()
            .deferred
            .get(run_id)
            .is_some_and(|d| d.version == version && d.retry != Retry::Ready)
        {
            return PassEnd::Deferred;
        }
        let remaining = detail
            .summary
            .budget
            .launch_limit
            .saturating_sub(detail.summary.budget.launches_used);
        let retry_only = !self.may_run(detail.snapshot.chat_rights.as_ref());
        if retry_only
            && !events.iter().any(|entry| {
                matches!(
                    entry.event,
                    garcon_stores::workflows::records::JournalEventKind::RetryAdmitted {
                        approved_command_attempt: Some(_),
                        ..
                    }
                )
            })
        {
            return self.defer(run_id, version, Retry::Rights);
        }
        let allowed = || {
            detail.snapshot.chat_rights.as_ref().is_none_or(|stored| {
                if retry_only {
                    self.command_rights(stored).is_ok()
                } else {
                    self.rights(stored).is_ok()
                }
            })
        };
        if !allowed() {
            return self.defer(run_id, version, Retry::Rights);
        }
        let job = LiveJob {
            target: Some(detail.snapshot.target.clone()),
            domain: live_domain(run_id, &detail.snapshot),
            evaluator_version: detail.snapshot.evaluator_version.clone(),
            version,
            bundle_digest: detail.summary.bundle_digest.clone(),
            pinned_digest: detail.snapshot.bundle_digest.clone(),
            bundle,
            approved_program: detail.snapshot.program.clone(),
            inputs: detail.snapshot.inputs.clone(),
            operations,
            events,
        };
        if self.is_fenced(run_id) {
            drop(permit);
            return if self.wait_unfenced(run_id).await {
                PassEnd::Again
            } else {
                PassEnd::Done
            };
        }
        let reply = self.worker.run_live(job, cancellation).await;
        if cancellation.is_cancelled() || self.sealed() {
            return PassEnd::Done;
        }
        drop(permit);
        if !allowed() {
            return self.defer(run_id, version, Retry::Rights);
        }
        let Frontier {
            mut commit,
            mut pending,
            pending_with_receipt,
            approved_commands,
            signals,
            mut closable,
        } = match reply {
            Ok(LiveReply::Frontier(frontier)) => frontier,
            Ok(LiveReply::Blocked(diagnostic)) => {
                return self.block(run_id, version, diagnostic).await;
            }
            Ok(LiveReply::Interrupted) => {
                return self.defer(run_id, version, Retry::DeadlineExceeded);
            }
            Ok(LiveReply::Unavailable) => return self.defer(run_id, version, Retry::Evaluator),
            Err(error) => {
                if error
                    .downcast_ref::<garcon_interface::domain_error::DomainError>()
                    .is_some_and(|e| {
                        e.code == garcon_contract::error_codes::ErrorCode::WORKFLOW_EVALUATION_BUSY
                    })
                {
                    return PassEnd::Again;
                }
                let retry = if error.source().is_some_and(|cause| {
                    cause.is::<super::super::evaluation_worker::DeadlineExceeded>()
                }) {
                    Retry::DeadlineExceeded
                } else {
                    Retry::Evaluator
                };
                return self.defer(run_id, version, retry);
            }
        };
        if retry_only {
            pending.retain(|op| approved_commands.contains(&op.id));
            if pending.is_empty() {
                if !commit
                    .as_ref()
                    .is_some_and(|c| c.terminal.is_some() && c.operations.is_empty())
                {
                    return self.defer(run_id, version, Retry::Rights);
                }
            } else {
                if let Some(stored) = detail.snapshot.chat_rights.as_mut() {
                    stored.approved.insert(
                        garcon_contract::script_permissions::ScriptPermissionKey::RunChildChats,
                    );
                }
                commit = None;
                closable.clear();
            }
        }
        self.clear_deferred(run_id);
        let mut version = version;
        let mut admitted = Vec::new();
        let terminal = commit
            .as_ref()
            .is_some_and(|commit| commit.terminal.is_some());
        if let Some(commit) = commit {
            let proposed = commit.operations.clone();
            match self.deps.journal.commit(run_id.to_owned(), commit).await {
                Ok(CommitOutcome::Committed {
                    version: committed,
                    admitted: ids,
                }) => {
                    if terminal {
                        self.retire_observers(run_id);
                        return PassEnd::Done;
                    }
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
                    self.retire_waiters(run_id);
                    self.logger.warn(&format!(
                        "Workflow run {run_id} failed: {operation_id} no longer matches its recorded call"
                    ));
                    return PassEnd::Done;
                }
                Err(error) => return self.commit_refused(run_id, version, &error).await,
            }
        }
        if self.close_intakes(run_id, closable).await {
            return PassEnd::Again;
        }
        if self.sealed() {
            return PassEnd::Done;
        }
        let mut recorded_turn = false;
        for (id, data) in pending
            .iter()
            .filter(|op| op.kind == WorkflowOperationKind::GetTurn)
            .map(|op| (&op.id, &op.data))
            .chain(
                admitted
                    .iter()
                    .filter(|op| op.kind == WorkflowOperationKind::GetTurn)
                    .map(|op| (&op.id, &op.data)),
            )
        {
            if self.sealed() {
                return PassEnd::Done;
            }
            match self
                .read_turn(
                    run_id,
                    version,
                    id,
                    data,
                    detail.snapshot.chat_rights.as_ref(),
                )
                .await
            {
                Some(PassEnd::Again) => recorded_turn = true,
                Some(end) => return end,
                None => {}
            }
        }
        if recorded_turn {
            return PassEnd::Again;
        }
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
        use garcon_contract::script_permissions::ScriptTurnProfile;
        let origin = detail.summary.origin.kind();
        let (script_profile, fork_permissions) = match origin {
            WorkflowRunOriginKind::Manual => (
                ScriptTurnProfile::Interactive,
                ManagedForkPermissionPolicy::ApprovedDestination,
            ),
            WorkflowRunOriginKind::Schedule | WorkflowRunOriginKind::Chat => (
                ScriptTurnProfile::Unattended,
                ManagedForkPermissionPolicy::SourceCeiling,
            ),
        };
        let run = Rc::new(RunContext {
            run_id: run_id.to_owned(),
            origin,
            approved_scopes: detail.approved_scopes,
            pending_bypass: detail.pending_bypass,
            snapshot: detail.snapshot,
            version,
            script_profile,
            fork_permissions,
        });
        let mut candidates: Vec<Candidate> = pending
            .into_iter()
            .filter(|operation| operation.kind.launches())
            .map(|op| Candidate::from_record(op, &pending_with_receipt, &approved_commands))
            .chain(admitted.into_iter().filter_map(Candidate::from_admitted))
            .filter(|candidate| !run.pending_bypass.contains_key(&candidate.operation_id))
            .filter(|candidate| {
                !self
                    .state
                    .borrow()
                    .attempts
                    .contains_key(&(run.run_id.clone(), candidate.operation_id.clone()))
            })
            .collect();
        if remaining == 0 {
            return self
                .limit_exhausted(&run.run_id, candidates.into_iter().map(|c| c.operation_id))
                .await;
        }
        let limit = MAX_PREPARED_PER_PASS.min(usize::try_from(remaining).unwrap_or(usize::MAX));
        if candidates.len() > limit {
            let active = self.deps.sessions.active_chat_snapshot();
            candidates.sort_by_key(|candidate| {
                let can_steer = candidate.allows_steering()
                    && candidate
                        .data
                        .get("chat_id")
                        .and_then(|id| id.as_str())
                        .is_some_and(|chat| active.contains(chat));
                (
                    !can_steer,
                    candidate.kind != WorkflowOperationKind::ResumeAgent,
                )
            });
        }
        self.admit(run, candidates, limit, &signals, cancellation)
            .await
    }

    async fn close_intakes(&self, run_id: &str, closable: Vec<ClosableIntake>) -> bool {
        let mut closed = false;
        for ClosableIntake {
            producer,
            attempt,
            signal,
        } in closable
        {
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

    async fn unavailable_script_targets(
        &self,
        candidates: &[Candidate],
        targets: &BTreeMap<&str, &str>,
        limit: usize,
    ) -> Result<BTreeSet<String>, WorkflowDiagnostic> {
        let mut scan = EventLoopSteps::new("workflow admission readiness");
        let mut waiting = BTreeSet::new();
        let mut ordinary = 0;
        for candidate in candidates {
            if let Some(&executor) = targets.get(candidate.action_id.as_str()) {
                if !waiting.contains(executor) {
                    waiting.insert(executor.to_owned());
                    if waiting.len() > MAX_PROJECT_LOOKUPS {
                        return Err(blocked(
                            "The approved workflow exceeds the executor lookup limit.",
                        ));
                    }
                }
            } else {
                ordinary += 1;
                if ordinary == limit {
                    break;
                }
            }
            if scan.due() {
                scan.next().await;
            }
        }
        if !waiting.is_empty() {
            let ready = self.probe_executors(waiting.clone()).await;
            waiting.retain(|id| !ready.contains(id));
        }
        Ok(waiting)
    }

    async fn admit(
        &self,
        run: Rc<RunContext>,
        candidates: Vec<Candidate>,
        limit: usize,
        signals: &BTreeMap<String, String>,
        cancellation: &CancellationToken,
    ) -> PassEnd {
        let Ok(rights) = run
            .snapshot
            .chat_rights
            .as_ref()
            .map(|stored| self.rights(stored))
            .transpose()
        else {
            return self.defer(&run.run_id, run.version, Retry::Rights);
        };
        let targets: BTreeMap<_, _> = run
            .snapshot
            .program
            .actions
            .iter()
            .filter_map(|action| {
                script_target(action, &run.snapshot.target)
                    .filter(|id| rights.as_ref().is_none_or(|r| r.target(id).is_ok()))
                    .map(|executor| (action.id.as_str(), executor))
            })
            .collect();
        let mut waiting = match self
            .unavailable_script_targets(&candidates, &targets, limit)
            .await
        {
            Ok(waiting) => waiting,
            Err(reason) => return self.block(&run.run_id, run.version, reason).await,
        };
        if !self.may_run(run.snapshot.chat_rights.as_ref()) {
            return self.defer(&run.run_id, run.version, Retry::Rights);
        }
        let generation = self.deps.admission.generation();
        let mut batch = LaunchBatch::new(&run.snapshot);
        let mut prepared = Vec::new();
        let mut plan_unavailable = false;
        let mut offline = BTreeSet::new();
        let mut selection = EventLoopSteps::new("workflow admission selection");
        let more_resumes = limit == MAX_PREPARED_PER_PASS
            && candidates
                .get(limit)
                .is_some_and(|candidate| candidate.kind == WorkflowOperationKind::ResumeAgent);
        for candidate in candidates {
            if prepared.len() == limit {
                break;
            }
            if selection.due() {
                selection.next().await;
            }
            if targets
                .get(candidate.action_id.as_str())
                .is_some_and(|id| waiting.contains(*id))
            {
                continue;
            }
            if candidate.kind == WorkflowOperationKind::ResumeAgent {
                prepared.push(Submission::Resume(candidate));
                continue;
            }
            let id = candidate.operation_id.clone();
            let result = self.prepare(&run, &mut batch, candidate, signals).await;
            if cancellation.is_cancelled() {
                return PassEnd::Done;
            }
            if self.deps.admission.generation() != generation {
                return PassEnd::Again;
            }
            if let Some(settings) = batch.pending_bypass.take() {
                if run
                    .pending_bypass
                    .values()
                    .any(|pending| pending == &settings)
                {
                    continue;
                }
                if let Err(error) = self
                    .deps
                    .journal
                    .request_bypass(run.run_id.clone(), id, settings)
                    .await
                {
                    return self.commit_refused(&run.run_id, run.version, &error).await;
                }
                return PassEnd::Again;
            }
            match result {
                Ok(Some(ready)) => prepared.push(Submission::Launch(Rc::new(ready))),
                Ok(None) => return PassEnd::Done,
                Err(PrepareError::PlanUnavailable) => {
                    plan_unavailable = true;
                }
                Err(PrepareError::InvocationUnavailable(executor)) => {
                    offline.insert(executor);
                }
                Err(PrepareError::Unavailable(executor)) => {
                    waiting.insert(executor);
                }
                Err(PrepareError::InvocationRefused(reason)) => {
                    if self.sealed() {
                        return PassEnd::Done;
                    }
                    return match self
                        .deps
                        .journal
                        .refuse_operation(run.run_id.clone(), id, super::bounded(&reason))
                        .await
                    {
                        Ok(()) => PassEnd::Again,
                        Err(error) => self.commit_refused(&run.run_id, run.version, &error).await,
                    };
                }
                Err(PrepareError::Blocked(diagnostic)) => {
                    return self.block(&run.run_id, run.version, diagnostic).await;
                }
            }
        }
        if self.sealed() {
            return PassEnd::Done;
        }
        if plan_unavailable || !waiting.is_empty() || !offline.is_empty() {
            if !self.wait_unfenced(&run.run_id).await {
                return PassEnd::Done;
            }
            match self.deps.journal.run_summary(run.run_id.clone()).await {
                Ok(summary)
                    if summary.status == garcon_stores::workflows::records::RunStatus::Active
                        && summary.archived_at.is_none() =>
                {
                    if summary.journal_version != run.version {
                        return PassEnd::Again;
                    }
                }
                Ok(_) => return PassEnd::Done,
                Err(error) => return self.store_failure(&run.run_id, &error),
            }
        }
        if self.deps.admission.generation() != generation {
            return PassEnd::Again;
        }
        if cancellation.is_cancelled() {
            return PassEnd::Done;
        }
        for ready in prepared {
            self.spawn_attempt(run.clone(), ready);
        }
        if more_resumes {
            return PassEnd::Again;
        }
        if !plan_unavailable && waiting.is_empty() && offline.is_empty() {
            PassEnd::Done
        } else {
            self.defer(
                &run.run_id,
                run.version,
                Retry::Targets {
                    rights: run.snapshot.chat_rights.clone().map(Rc::new),
                    plan: plan_unavailable.then(|| static_executors(&run.snapshot)),
                    scripts: waiting,
                    offline,
                },
            )
        }
    }

    async fn prepare(
        &self,
        run: &RunContext,
        batch: &mut LaunchBatch<'_>,
        candidate: Candidate,
        signals: &BTreeMap<String, String>,
    ) -> Result<Option<Prepared>, PrepareError> {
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
                return Err(blocked("A fork operation has no checkpoint source.").into());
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
        self.authorize_destination(run, action, &candidate.data)
            .map_err(PrepareError::InvocationRefused)?;
        let launch = self
            .deps
            .admission
            .recheck(
                batch,
                &LaunchCheck {
                    data: &candidate.data,
                    origin: run.origin,
                    approved_scopes: &run.approved_scopes,
                    run_id: &run.run_id,
                    action,
                    fork_source: source.as_ref().map(|checkpoint| &checkpoint.capture),
                },
            )
            .await
            .map_err(|error| {
                if error.code == garcon_contract::error_codes::ErrorCode::EXECUTOR_UNAVAILABLE {
                    return batch.invocation_executor.take().map_or(
                        PrepareError::PlanUnavailable,
                        PrepareError::InvocationUnavailable,
                    );
                }
                if error.code
                    == garcon_contract::error_codes::ErrorCode::WORKFLOW_EVALUATION_UNAVAILABLE
                    && let Some(executor) = script_target(action, &run.snapshot.target)
                        .map(str::to_owned)
                        .or_else(|| batch.invocation_executor.take())
                {
                    return PrepareError::Unavailable(executor);
                }
                if error.code == garcon_contract::error_codes::ErrorCode::VALIDATION_FAILED
                    && batch.invocation_executor.is_some()
                {
                    return PrepareError::InvocationRefused(error.message);
                }
                PrepareError::Blocked(diagnostic("workflow-admission-refused", &error.message))
            })?;
        if let Some(source) = &source
            && source.capture.executor_id != launch.executor_id
        {
            return Err(blocked(
                "A point fork must run on the executor that produced its checkpoint.",
            )
            .into());
        }
        Ok(Some(Prepared {
            signal: signals.get(&candidate.operation_id).cloned(),
            run_only: candidate.run_only,
            approved_command: candidate.approved_command,
            operation_id: candidate.operation_id,
            kind: candidate.kind,
            data: candidate.data,
            action_index,
            source: source.map(|checkpoint| checkpoint.capture),
            launch,
        }))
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
                            && attempt.receipt.as_ref().map_or_else(
                                || reservation.turn_id == capture.source_turn_id,
                                |receipt| {
                                    receipt.turn_id == capture.source_turn_id
                                        && receipt.chat_id == capture.chat_id
                                },
                            )
                    }
                    None => true,
                }
        });
    if !confirmed {
        return Err(blocked(
            "The fork checkpoint is not linked to a confirmed successful turn of this run.",
        ));
    }
    Ok(checkpoint)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn manual_input_cannot_replace_a_prompt_or_destination() {
        let input = WorkflowData::from([
            ("prompt".into(), json!("other")),
            ("project".into(), json!("/other")),
            ("label".into(), json!("added")),
        ]);
        assert_eq!(
            invocation_data(OperationOrigin::Program, input.clone()),
            input
        );
        assert_eq!(
            invocation_data(OperationOrigin::RunOnly, input.clone()),
            WorkflowData::from([("data".into(), json!(input))])
        );
    }
}
