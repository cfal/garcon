use std::{
    cell::{Cell, OnceCell, RefCell},
    collections::{BTreeMap, BTreeSet, HashMap, VecDeque},
    future::Future,
    path::Path,
    rc::Rc,
    time::Duration,
};

use async_trait::async_trait;
use garcon_chats::chat_id_allocator::AllocationError;
use garcon_contract::{
    agent_settings::create_empty_agent_settings,
    chat_id::{ChatId, chat_id_from_epoch_microseconds},
    chat_modes::{PermissionMode, ThinkingMode},
    command_output::{CommandCapture, CommandOutcomeKind},
    error_codes::ErrorCode,
    script::{ScriptStepReply, ScriptStepRequest},
    start_selection::{ResolvedModelSelection, ResolvedStartSelection},
    workflow_workspace::{WorkflowWorkspaceCall, WorkflowWorkspaceResult},
    workflows::{
        WorkflowBundle, WorkflowCause, WorkflowData, WorkflowOperationKind,
        WorkflowOperationStatus, WorkflowSemanticsVersion, WorkflowTarget, WorkflowValidateRequest,
    },
};
use garcon_execution::managed_operation::{
    ManagedAttemptFence, ManagedAttemptFenced, ManagedChatStart, ManagedCheckpoint,
    ManagedCommandOutcome, ManagedDispatch, ManagedDispatchError, ManagedForkPermissionPolicy,
    ManagedPointFork, ManagedSignalScript, ManagedStartKind, ManagedStopOutcome, ManagedTurnEvent,
    ManagedTurnEvidence, ManagedTurnKey, ManagedUnknownReason, observer::ManagedWatchError,
};
use garcon_interface::domain_error::DomainError;
use garcon_js::clock::ManualClock;
use garcon_remote_client::operation_result::ExecutionOperationResult;
use garcon_stores::workflows::{
    WorkflowJournal, WorkflowJournalOptions,
    errors::WorkflowStoreErrorKind,
    identity::operation_id,
    records::{
        AbandonRequest, AddOperationRequest, AttemptRecord, AttemptStatus, CommitOutcome,
        DecideRequest, JournalCommit, JournalEventKind, NewOperation, OpenedJournal,
        OperationRecord, PinnedBundle, Receipt, RetryRequest, RunBudget, RunConsent, RunDetail,
        RunSnapshot, RunSource, RunStatus, RunTargets, RunTerminal, StartRunRequest, StopRequest,
    },
    store::WorkflowStoreOptions,
};
use garcon_workflows::Interrupt;
use serde_json::json;
use tokio::{
    sync::{mpsc, oneshot},
    task::LocalSet,
};
use tokio_util::sync::CancellationToken;

use super::{
    super::{evaluation_worker::EvaluationBudget, launch::LaunchBatch},
    DriverDeps, WorkflowDriver, WorkspaceWorkflowOperations,
    ports::{
        AdmissionGeneration, ApprovedLaunch, LaunchAdmission, LaunchCheck, ManagedExecution,
        SignalScriptExecutor, TurnEvents,
    },
    workspace::{WorkspaceCallContext, WorkspaceEvidence},
};

mod bounds;
mod command_outcomes;
mod mixed_executors;
mod program_drift;
mod project_lookup;
mod races;
#[path = "receipt_tests.rs"]
mod receipt_tests;
mod recovery;
mod rights;
mod script_readiness;
mod sessions;
mod signals;
mod timers;
mod workspace;

const RUN: &str = "1700000000000000";
const FIRST_CHILD: u64 = 1_700_000_000_000_001;
const EXECUTOR: &str = "local";
const WAIT_STEP: Duration = Duration::from_millis(5);
const WAIT_STEPS: usize = 2_000;
const START_MS: i64 = 1_735_776_000_000;

const ONE_AGENT: &str = r#"
async def run(wf, inputs):
    return (await wf.start_chat_blocking("Draft.", name="write"))["text"]

workflow(name="One", run=run)
"#;

const REVIEW: &str = r#"
async def run(wf, inputs):
    draft = await wf.start_chat_blocking("Draft.", name="write")
    while True:
      answer = await wf.ask("Ready?", name="review", choices=[{"id": "revise", "fields": {"feedback": "text"}}, {"id": "approve"}], data={ "text": draft["text"] })
      if answer["choice"] == "approve":
          return draft["text"]
      draft = await wf.fork(draft["checkpoint"], "Revise.", name="fix", data={ "feedback": answer["feedback"] })

workflow(name="Review", run=run)
"#;

const FAN_OUT: &str = r#"
async def run(wf, inputs):
    async def verify(branch, item):
        return (await branch.ask("Check.", name="check", choices=[{"id": "ok"}], data=item["data"]))["choice"]
    return await wf.each("Find.", name="research", signal="finding", schema={"claim": "text"}, subscribers={"verify": verify, "audit": verify})

workflow(name="Fan out", run=run)
"#;

const SHELL: &str = r#"
async def run(wf, inputs):
    return (await wf.run_shell_blocking("""printf '%s' "$GARCON_WORKFLOW_INPUT_JSON" > out.json""", name="print", data={ "zeta": "last", "label": 'a $name; "q"', "alpha": { "b": "two", "a": "one" } }))["exit_code"]

workflow(name="Shell", run=run)
"#;

const DECISION_ONLY: &str = r#"
async def run(wf, inputs):
    return (await wf.ask("Continue?", name="choose", choices=[{"id": "yes"}, {"id": "no"}]))["choice"]

workflow(name="Choice", run=run)
"#;

fn on_local<F: Future>(future: F) -> F::Output {
    garcon_eval_client::install_host(&garcon_cases::evaluation_host()).unwrap();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("test runtime");
    LocalSet::new().block_on(&runtime, future)
}

async fn until(label: &str, mut done: impl FnMut() -> bool) {
    for _ in 0..WAIT_STEPS {
        if done() {
            return;
        }
        tokio::time::sleep(WAIT_STEP).await;
    }
    panic!("timed out waiting for {label}");
}

async fn settle_quietly() {
    for _ in 0..20 {
        tokio::time::sleep(WAIT_STEP).await;
    }
}

fn launch(executor_id: &str, model: &str) -> ApprovedLaunch {
    agent_launch(executor_id, "claude", model)
}

fn agent_launch(executor_id: &str, agent_id: &str, model: &str) -> ApprovedLaunch {
    ApprovedLaunch {
        provider_revision: None,
        executor_id: executor_id.into(),
        project_path: "/synthetic/project".into(),
        requested_project_path: "/synthetic/project".into(),
        agent_id: agent_id.into(),
        script_permissions: None,
        selection: ResolvedStartSelection {
            model_selection: ResolvedModelSelection {
                model: model.into(),
                api_provider_id: None,
                model_endpoint_id: None,
                model_protocol: None,
            },
            permission_mode: PermissionMode::Default,
            thinking_mode: ThinkingMode::None,
            agent_settings: create_empty_agent_settings("claude"),
        },
        generation: AdmissionGeneration::default(),
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(super) struct Checked {
    run_id: String,
    action_id: String,
    preview_digest: String,
    fork_chat: Option<String>,
}

#[derive(Default)]
pub(super) struct FakeAdmission {
    on_ready: RefCell<Option<Box<dyn FnOnce()>>>,
    generation: Cell<AdmissionGeneration>,
    calls: Cell<usize>,
    confirmed: Cell<usize>,
    checks: RefCell<Vec<Checked>>,
    refuse: Cell<bool>,
    refuse_confirmation: Cell<bool>,
    script_down: Cell<bool>,
    probes: Cell<usize>,
    gate: RefCell<Option<(usize, oneshot::Receiver<()>)>>,
    scripted: RefCell<VecDeque<ApprovedLaunch>>,
    by_action: RefCell<HashMap<String, ApprovedLaunch>>,
}

impl FakeAdmission {
    fn refuse(&self) {
        self.refuse.set(true);
    }

    fn then(&self, launch: ApprovedLaunch) {
        self.scripted.borrow_mut().push_back(launch);
    }

    fn for_action(&self, action: &str, launch: ApprovedLaunch) {
        self.by_action.borrow_mut().insert(action.into(), launch);
    }

    fn hold_call(&self, call: usize) -> oneshot::Sender<()> {
        let (release, held) = oneshot::channel();
        self.gate.replace(Some((call, held)));
        release
    }
}

fn revoked() -> DomainError {
    DomainError::new(
        ErrorCode::VALIDATION_FAILED,
        "The executor grant was revoked.",
        403,
        false,
    )
}

#[async_trait(?Send)]
impl LaunchAdmission for FakeAdmission {
    async fn resolve_resume(
        &self,
        chat: &garcon_chats::registry_contracts::ChatRegistryEntry,
    ) -> Result<garcon_contract::workflows::WorkflowSettings, DomainError> {
        Ok(crate::workflows::launch::resume_settings(chat))
    }

    fn executor_ready(&self, _: &str) -> bool {
        let callback = self.on_ready.take();
        if let Some(callback) = callback {
            callback();
        }
        true
    }

    fn generation(&self) -> AdmissionGeneration {
        self.generation.get()
    }

    async fn refresh_script_ready(&self, _: &str) -> bool {
        self.probes.set(self.probes.get() + 1);
        !self.script_down.get()
    }

    async fn recheck(
        &self,
        batch: &mut LaunchBatch<'_>,
        check: &LaunchCheck<'_>,
    ) -> Result<ApprovedLaunch, DomainError> {
        self.calls.set(self.calls.get() + 1);
        let gated = self
            .gate
            .borrow()
            .as_ref()
            .is_some_and(|(call, _)| *call == self.calls.get());
        let held = if gated {
            self.gate.borrow_mut().take()
        } else {
            None
        };
        if let Some((_, held)) = held {
            let _ = held.await;
        }
        self.checks.borrow_mut().push(Checked {
            run_id: check.run_id.into(),
            action_id: check.action.id.clone(),
            preview_digest: batch.snapshot.consent.preview_digest.clone(),
            fork_chat: check.fork_source.map(|source| source.chat_id.clone()),
        });
        if self.refuse.get() {
            return Err(revoked());
        }
        if let Some(scripted) = self.scripted.borrow_mut().pop_front() {
            return Ok(scripted);
        }
        let mut approved = self
            .by_action
            .borrow()
            .get(&check.action.id)
            .cloned()
            .unwrap_or_else(|| launch(EXECUTOR, "synthetic-model"));
        approved.generation = self.generation();
        Ok(approved)
    }

    fn confirm(&self, _: &LaunchCheck<'_>, _: &ApprovedLaunch) -> Result<(), DomainError> {
        self.confirmed.set(self.confirmed.get() + 1);
        if self.refuse_confirmation.get() {
            return Err(revoked());
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
pub(super) enum Reply {
    Accept,
    Refuse,
    SessionLimit,
    Uncertain,
    ForkCopyUncertain,
}

#[derive(Debug, Clone)]
pub(super) struct Dispatched {
    turn: ManagedTurnKey,
    command: String,
    agent_id: Option<String>,
    workflow_input: Option<String>,
    executor_id: Option<String>,
    project_path: String,
    checkpoint: Option<ManagedCheckpoint>,
    fork_model: Option<String>,
    script_profile: garcon_contract::script_permissions::ScriptTurnProfile,
    fork_policy: Option<ManagedForkPermissionPolicy>,
    fence: ManagedAttemptFence,
    watched: bool,
    claimed: bool,
}

struct Hold {
    released: oneshot::Receiver<()>,
    after_acceptance: bool,
    dispatch: usize,
}

pub(super) struct FakeManaged {
    registry: Rc<garcon_chats::store::ChatRegistry>,
    wave_observers: OnceCell<Rc<Cell<usize>>>,
    journal: Rc<WorkflowJournal>,
    replies: RefCell<VecDeque<Reply>>,
    hold: RefCell<Option<Hold>>,
    stop_hold: RefCell<Option<oneshot::Receiver<()>>>,
    dispatched: RefCell<Vec<Dispatched>>,
    accepted: Cell<usize>,
    stops: RefCell<Vec<ManagedTurnKey>>,
    continuation: RefCell<Option<(ManagedTurnKey, ManagedTurnKey)>>,
    fenced_stops: RefCell<Vec<bool>>,
    watches: Rc<RefCell<HashMap<String, mpsc::UnboundedSender<ManagedTurnEvent>>>>,
    watch_limit: Cell<Option<usize>>,
    signal_scripts: Rc<TestSignalScripts>,
}

#[derive(Default)]
struct TestSignalScripts {
    enabled: Cell<bool>,
    received: Cell<usize>,
    ordinal: Cell<u64>,
    calls: RefCell<Vec<ScriptStepRequest>>,
    replies: RefCell<VecDeque<ScriptStepReply>>,
    hold: RefCell<Option<oneshot::Receiver<()>>>,
    recorded: RefCell<
        Vec<(
            String,
            garcon_contract::script_result::ScriptResultStatus,
            Option<String>,
        )>,
    >,
}

#[async_trait(?Send)]
impl SignalScriptExecutor for Rc<TestSignalScripts> {
    fn is_current(&self, _: &ManagedSignalScript) -> bool {
        self.enabled.get()
    }

    async fn step(
        &self,
        request: ScriptStepRequest,
        _: &CancellationToken,
    ) -> ExecutionOperationResult<ScriptStepReply> {
        self.calls.borrow_mut().push(request);
        let held = self.hold.borrow_mut().take();
        if let Some(held) = held {
            let _ = held.await;
        }
        Ok(self
            .replies
            .borrow_mut()
            .pop_front()
            .expect("a scripted reply"))
    }
}

impl FakeManaged {
    fn register_child(
        &self,
        turn: &ManagedTurnKey,
        fence: &ManagedAttemptFence,
        permissions: Option<garcon_contract::script_permissions::ScriptPermissions>,
    ) {
        if let Some(reservation) = fence.child().filter(|r| r.bind_owner) {
            let mut child = rights::workflow_chat(&turn.chat_id);
            child.entry.script_permissions = permissions.unwrap();
            self.registry
                .register_chat(child, Some(reservation))
                .unwrap();
        }
    }

    fn reply(&self, reply: Reply) {
        self.replies.borrow_mut().push_back(reply);
    }

    fn hold_before_fence(&self) -> oneshot::Sender<()> {
        self.hold(false, 0)
    }

    fn hold_after_acceptance(&self) -> oneshot::Sender<()> {
        self.hold(true, 0)
    }

    fn hold(&self, after_acceptance: bool, dispatch: usize) -> oneshot::Sender<()> {
        let (release, released) = oneshot::channel();
        self.hold.replace(Some(Hold {
            released,
            after_acceptance,
            dispatch,
        }));
        release
    }

    fn hold_first_stop(&self) -> oneshot::Sender<()> {
        let (release, released) = oneshot::channel();
        self.stop_hold.replace(Some(released));
        release
    }

    async fn release_hold(&self, after_acceptance: bool, dispatch: usize) {
        let held = self
            .hold
            .borrow_mut()
            .take_if(|hold| hold.after_acceptance == after_acceptance && hold.dispatch == dispatch);
        if let Some(hold) = held {
            let _ = hold.released.await;
        }
    }

    fn count(&self) -> usize {
        self.dispatched.borrow().len()
    }

    fn dispatched(&self, index: usize) -> Dispatched {
        self.dispatched.borrow()[index].clone()
    }

    fn link_continuation(&self, original: &ManagedTurnKey) -> ManagedTurnKey {
        assert!(
            self.watches
                .borrow()
                .contains_key(original.chat_id.as_str())
        );
        let continuation = ManagedTurnKey {
            chat_id: original.chat_id.clone(),
            turn_id: "script-reply".into(),
        };
        self.continuation
            .replace(Some((original.clone(), continuation.clone())));
        continuation
    }

    fn stops(&self) -> Vec<ManagedTurnKey> {
        self.stops.borrow().clone()
    }

    fn emit(&self, turn: &ManagedTurnKey, event: ManagedTurnEvent) {
        self.watches
            .borrow()
            .get(turn.chat_id.as_str())
            .expect("the turn is watched")
            .send(event)
            .expect("the driver is observing the turn");
    }

    fn succeed(&self, turn: &ManagedTurnKey, text: &str) {
        self.emit(
            turn,
            ManagedTurnEvent::Settled {
                evidence: ManagedTurnEvidence::AgentSucceeded {
                    text: text.into(),
                    checkpoint: checkpoint(turn),
                },
            },
        );
    }

    fn signal(&self, turn: &ManagedTurnKey, key: &str, payload: &str) {
        let data: serde_json::Value = garcon_js::json::from_str(payload).unwrap();
        let ordinal = self.signal_scripts.ordinal.get() + 1;
        self.signal_scripts.ordinal.set(ordinal);
        self.signal_scripts.replies.borrow_mut().push_back(
            serde_json::from_value(
                json!({"kind":"emitted","items":[{"name":"finding","key":key,"data":data}]}),
            )
            .unwrap(),
        );
        self.emit(
            turn,
            ManagedTurnEvent::SignalScript {
                occurrence: ManagedSignalScript {
                    turn: turn.clone(),
                    invocation_id: format!("00000000-0000-4000-8000-{ordinal:012}"),
                    transcript_view_id: "view-a".into(),
                    request_ordinal: ordinal,
                    executor_id: EXECUTOR.into(),
                    agent_ownership_epoch: "epoch-a".into(),
                    source: Ok(format!("emit_signal('finding', '{key}', {payload})")),
                },
            },
        );
    }

    async fn record(
        &self,
        turn: &ManagedTurnKey,
        dispatched: Dispatched,
    ) -> Result<ManagedDispatch, ManagedDispatchError> {
        let claimed = self.wave_observers.get().is_none()
            && self
                .journal
                .attempts(RUN.into(), None)
                .await
                .expect("read dispatch claims")
                .items
                .iter()
                .any(|attempt| {
                    attempt.status == AttemptStatus::Claimed
                        && attempt
                            .reservation
                            .as_ref()
                            .is_some_and(|reservation| reservation.turn_id == turn.turn_id)
                });
        let fence = dispatched.fence.clone();
        let index = self.dispatched.borrow().len();
        self.dispatched.borrow_mut().push(Dispatched {
            watched: self.watches.borrow().contains_key(turn.chat_id.as_str()),
            claimed,
            ..dispatched
        });
        self.release_hold(false, index).await;
        if fence.is_closed() {
            return Err(ManagedDispatchError::Refused(Box::new(
                ManagedAttemptFenced,
            )));
        }
        self.accepted.set(self.accepted.get() + 1);
        self.release_hold(true, index).await;
        match self
            .replies
            .borrow_mut()
            .pop_front()
            .unwrap_or(Reply::Accept)
        {
            Reply::Accept => Ok(ManagedDispatch {
                turn: turn.clone(),
                accepted_at: "2025-01-02T00:00:00.000Z".into(),
            }),
            Reply::SessionLimit => Err(ManagedDispatchError::Refused(
                DomainError::new(ErrorCode::SESSION_LIMIT, "Session limit reached", 429, true)
                    .into(),
            )),
            Reply::Refuse => Err(ManagedDispatchError::Refused(
                "The executor is offline.".into(),
            )),
            Reply::Uncertain => Err(ManagedDispatchError::Uncertain(
                "The executor link closed after scheduling.".into(),
            )),
            Reply::ForkCopyUncertain => Err(ManagedDispatchError::ForkCopyUncertain(
                "The executor link closed while copying the native session.".into(),
            )),
        }
    }
}

struct FakeEvents {
    wave_observers: Option<Rc<Cell<usize>>>,
    events: mpsc::UnboundedReceiver<ManagedTurnEvent>,
    chat_id: String,
    watches: Rc<RefCell<HashMap<String, mpsc::UnboundedSender<ManagedTurnEvent>>>>,
    signal_scripts: Rc<TestSignalScripts>,
}

impl Drop for FakeEvents {
    fn drop(&mut self) {
        self.watches.borrow_mut().remove(&self.chat_id);
    }
}

#[async_trait(?Send)]
impl TurnEvents for FakeEvents {
    async fn next(&mut self) -> Option<ManagedTurnEvent> {
        if let Some(observers) = self.wave_observers.take() {
            observers.set(observers.get() + 1);
        }
        let event = self.events.recv().await;
        if matches!(&event, Some(ManagedTurnEvent::SignalScript { .. })) {
            self.signal_scripts
                .received
                .set(self.signal_scripts.received.get() + 1);
        }
        event
    }
}

#[async_trait(?Send)]
impl ManagedExecution for FakeManaged {
    fn signal_script_executor(&self, _: &str) -> Option<Box<dyn SignalScriptExecutor>> {
        self.signal_scripts
            .enabled
            .get()
            .then(|| Box::new(self.signal_scripts.clone()) as Box<dyn SignalScriptExecutor>)
    }

    async fn record_signal_script(
        &self,
        occurrence: &ManagedSignalScript,
        _key: Option<garcon_ledger::store::LedgerKey>,
        status: garcon_contract::script_result::ScriptResultStatus,
        code: Option<String>,
        _cancel: &tokio_util::sync::CancellationToken,
        _shutdown: &tokio_util::sync::CancellationToken,
    ) {
        self.signal_scripts.recorded.borrow_mut().push((
            occurrence.invocation_id.clone(),
            status,
            code,
        ));
    }

    fn watch(
        &self,
        turn: ManagedTurnKey,
        _: garcon_execution::managed_operation::ManagedSignalIntake,
    ) -> Result<Box<dyn TurnEvents>, ManagedWatchError> {
        let mut watches = self.watches.borrow_mut();
        if watches.contains_key(turn.chat_id.as_str()) {
            return Err(ManagedWatchError::AlreadyWatched {
                chat_id: turn.chat_id.to_string(),
            });
        }
        if self
            .watch_limit
            .get()
            .is_some_and(|limit| watches.len() >= limit)
        {
            return Err(ManagedWatchError::TooManyWatches);
        }
        let (sender, receiver) = mpsc::unbounded_channel();
        watches.insert(turn.chat_id.to_string(), sender);
        Ok(Box::new(FakeEvents {
            wave_observers: self.wave_observers.get().cloned(),
            events: receiver,
            chat_id: turn.chat_id.to_string(),
            watches: self.watches.clone(),
            signal_scripts: self.signal_scripts.clone(),
        }))
    }

    async fn start(
        &self,
        request: ManagedChatStart,
    ) -> Result<ManagedDispatch, ManagedDispatchError> {
        let turn = ManagedTurnKey {
            chat_id: request.input.chat_id.clone(),
            turn_id: request.turn_id.clone(),
        };
        self.register_child(&turn, &request.fence, request.script_permissions);
        let dispatched = Dispatched {
            turn: turn.clone(),
            command: request.input.command,
            agent_id: Some(request.input.agent_id),
            workflow_input: match request.kind {
                ManagedStartKind::Agent => None,
                ManagedStartKind::Shell(input) => Some(input.as_str().to_owned()),
            },
            executor_id: request.input.executor_id,
            project_path: request.input.project_path,
            checkpoint: None,
            fork_model: None,
            script_profile: request.script_profile,
            fork_policy: None,
            fence: request.fence,
            watched: false,
            claimed: false,
        };
        self.record(&turn, dispatched).await
    }

    async fn fork(
        &self,
        request: ManagedPointFork,
    ) -> Result<ManagedDispatch, ManagedDispatchError> {
        let turn = ManagedTurnKey {
            chat_id: request.chat_id.clone(),
            turn_id: request.turn_id.clone(),
        };
        self.register_child(&turn, &request.fence, request.script_permissions);
        let dispatched = Dispatched {
            turn: turn.clone(),
            command: request.command,
            agent_id: None,
            workflow_input: None,
            executor_id: Some(request.executor_id),
            project_path: request.project_path,
            checkpoint: Some(request.checkpoint),
            fork_model: request.settings.model,
            script_profile: request.script_profile,
            fork_policy: Some(request.permission_policy),
            fence: request.fence,
            watched: false,
            claimed: false,
        };
        self.record(&turn, dispatched).await
    }

    async fn stop(&self, turn: &ManagedTurnKey) -> ExecutionOperationResult<ManagedStopOutcome> {
        let fenced = self
            .dispatched
            .borrow()
            .iter()
            .any(|dispatched| dispatched.turn == *turn && dispatched.fence.is_closed());
        self.fenced_stops.borrow_mut().push(fenced);
        let target = self
            .continuation
            .borrow()
            .as_ref()
            .filter(|(original, _)| {
                original == turn && self.watches.borrow().contains_key(turn.chat_id.as_str())
            })
            .map_or_else(|| turn.clone(), |(_, reply)| reply.clone());
        self.stops.borrow_mut().push(target);
        let held = self.stop_hold.borrow_mut().take();
        if let Some(held) = held {
            let _ = held.await;
        }
        Ok(ManagedStopOutcome::InterruptRequested)
    }
}

pub(super) fn checkpoint(turn: &ManagedTurnKey) -> ManagedCheckpoint {
    ManagedCheckpoint {
        route: Box::new(garcon_stores::workflows::records::CheckpointRoute {
            agent_id: "claude".into(),
            selection: garcon_contract::start_selection::ResolvedModelSelection {
                model: "synthetic-model".into(),
                api_provider_id: None,
                model_endpoint_id: None,
                model_protocol: None,
            },
        }),
        source: turn.clone(),
        transcript_view_id: "view-a".into(),
        ordinal: 7,
        anchor_ordinal: 6,
        agent_ownership_epoch: "epoch-a".into(),
    }
}

pub(super) struct Harness {
    dir: tempfile::TempDir,
    journal: Rc<WorkflowJournal>,
    managed: Rc<FakeManaged>,
    admission: Rc<FakeAdmission>,
    allocation_fails: Rc<Cell<bool>>,
    clock: Rc<ManualClock>,
    workspace: Rc<FakeWorkspace>,
    driver: Rc<WorkflowDriver>,
}

struct Composed {
    driver: Rc<WorkflowDriver>,
    managed: Rc<FakeManaged>,
    admission: Rc<FakeAdmission>,
    allocation_fails: Rc<Cell<bool>>,
    workspace: Rc<FakeWorkspace>,
}

#[derive(Default)]
pub(crate) struct FakeWorkspace {
    directory: OnceCell<garcon_remote_client::directory::AgentDirectory>,
    archived: RefCell<Option<ChatId>>,
    pub(in crate::workflows) rules:
        RefCell<garcon_contract::script_permissions::ExecutorScriptRules>,
    read_scope: RefCell<Option<String>>,
    managed: std::rc::Weak<FakeManaged>,
    missing_chat: Cell<bool>,
    resume_executor: Cell<Option<&'static str>>,
    chat_script_permissions: RefCell<garcon_contract::script_permissions::ScriptPermissions>,
    resume_calls: Cell<usize>,
    resume_ledger: RefCell<Option<Rc<garcon_ledger::service::TranscriptLedgerService>>>,
    session_id: Cell<Option<&'static str>>,
    resume_hold: RefCell<Option<oneshot::Receiver<()>>>,
    uncertain_start: Cell<bool>,
    uncertain_steer: Cell<bool>,
    resume_inputs: RefCell<Vec<(ManagedTurnKey, String)>>,
    resume_fence: RefCell<Option<Rc<dyn Fn() -> bool>>>,

    calls: RefCell<Vec<WorkflowWorkspaceCall>>,
    hold: RefCell<Option<oneshot::Receiver<()>>>,
    scheduled: Cell<usize>,
}

#[async_trait(?Send)]
impl WorkspaceWorkflowOperations for FakeWorkspace {
    fn directory(&self) -> &garcon_remote_client::directory::AgentDirectory {
        self.directory.get_or_init(|| {
            garcon_remote_client::directory::AgentDirectory::new(Rc::new(rights::Agents))
        })
    }
    fn archived(&self, id: &ChatId) -> bool {
        self.archived.borrow().as_ref() == Some(id)
    }
    fn rules(&self, _: &str) -> Option<garcon_contract::script_permissions::ExecutorScriptRules> {
        Some(self.rules.borrow().clone())
    }

    fn resume_chat(
        &self,
        chat_id: &ChatId,
    ) -> Option<garcon_chats::registry_contracts::ChatRegistryEntry> {
        if self.missing_chat.get() {
            return None;
        }
        let mut chat = garcon_chats::store::NewChatRegistryEntry::new(
            chat_id.clone(),
            "claude".into(),
            "synthetic-model".into(),
            "/synthetic/project".into(),
            garcon_contract::preambles::ChatPreambleSelection {
                revision: 0,
                ordered_preamble_ids: vec![],
            },
        )
        .entry;
        if let Some(executor) = self.resume_executor.get() {
            chat.executor_id =
                garcon_js::optional_nullable::OptionalNullable::some(executor.into());
        }
        chat.agent_session_id = self.session_id.get().map(str::to_owned);
        chat.agent_ownership_epoch = "epoch-a".into();
        chat.chat_script_permissions = self.chat_script_permissions.borrow().clone();
        Some(chat)
    }

    async fn resume(
        &self,
        request: super::workspace::ResumeRequest,
    ) -> Result<super::workspace::ResumeAccepted, ManagedDispatchError> {
        self.resume_calls.set(self.resume_calls.get() + 1);
        let held = self.resume_hold.borrow_mut().take();
        if let Some(held) = held {
            let _ = held.await;
        }
        let fence = request.fence;
        let dispatch_allowed =
            Rc::new(move || !fence.signal.is_cancelled() && (fence.is_current)());
        if !dispatch_allowed() {
            return Err(ManagedDispatchError::Refused(revoked().into()));
        }
        self.resume_fence.replace(Some(dispatch_allowed));
        let active = if !request.allow_steer {
            None
        } else if let Some(ledger) = self.resume_ledger.borrow().as_ref() {
            ledger.active_run_id(request.chat_id.as_str())
        } else {
            Some("active".into())
        };
        let steered = active.is_some();
        let turn = ManagedTurnKey {
            chat_id: request.chat_id,
            turn_id: active.unwrap_or(request.turn_id),
        };
        self.resume_inputs
            .borrow_mut()
            .push((turn.clone(), request.prompt));
        if steered && self.uncertain_steer.get() {
            return Err(ManagedDispatchError::Uncertain(
                "The executor link closed after steering.".into(),
            ));
        }
        let events = self
            .managed
            .upgrade()
            .unwrap()
            .watch(
                turn.clone(),
                garcon_execution::managed_operation::ManagedSignalIntake::None,
            )
            .unwrap();
        Ok(super::workspace::ResumeAccepted {
            turn,
            steered,
            uncertain_start: !steered && self.uncertain_start.get(),
            events,
        })
    }

    async fn execute(
        &self,
        call: &WorkflowWorkspaceCall,
        context: WorkspaceCallContext<'_>,
    ) -> ExecutionOperationResult<WorkspaceEvidence> {
        self.read_scope.replace(context.executor.map(str::to_owned));
        self.calls.borrow_mut().push(call.clone());
        let hold = self.hold.borrow_mut().take();
        if let Some(hold) = hold {
            let _ = hold.await;
        }
        if let WorkflowWorkspaceCall::SchedulePrompt { chat_id, schedule } = call {
            if !(context.dispatch_allowed)() {
                return Err(ManagedDispatchError::Refused(revoked().into()).into());
            }
            self.scheduled.set(self.scheduled.get() + 1);
            return Ok(WorkflowWorkspaceResult::SchedulePrompt {
                chat_id: chat_id.clone(),
                outcome: garcon_contract::workflow_workspace::WorkflowScheduleOutcome::Scheduled {
                    receipt: garcon_contract::script::ScriptScheduledPrompt {
                        schedule_id: "00000000-0000-4000-8000-000000000001".into(),
                        next_run_at: "2027-01-01T00:00:00.000Z".into(),
                        interval_minutes: None,
                        end_at: None,
                        busy: schedule.busy,
                    },
                },
            }
            .into());
        }
        let WorkflowWorkspaceCall::ListChats { limit, offset, .. } = call else {
            return Err(revoked().into());
        };
        Ok(WorkflowWorkspaceResult::ListChats {
            items: vec![],
            page: garcon_contract::workflow_workspace::WorkflowPage {
                offset: *offset,
                limit: *limit,
                total: 0,
                has_more: false,
                next_offset: None,
            },
        }
        .into())
    }
}

fn validated_program(bundle: &WorkflowBundle) -> garcon_contract::workflows::WorkflowProgram {
    garcon_eval_client::install_host(&garcon_cases::evaluation_host()).unwrap();
    garcon_workflows::validate(
        &WorkflowValidateRequest {
            draft_revision: 1,
            bundle: bundle.clone(),
        },
        &Interrupt::new(),
    )
    .program
    .expect("the synthetic workflow loads")
}

async fn open_journal(dir: &Path) -> (Rc<WorkflowJournal>, OpenedJournal) {
    let (journal, opened) = WorkflowJournal::open(
        dir,
        WorkflowJournalOptions {
            clock: Rc::new(ManualClock::new(1_735_776_000_000)),
            retain_executor_references: None,
            retain_provider_references: None,
            store: WorkflowStoreOptions::default(),
        },
    )
    .await
    .expect("the workflow journal opens");
    (Rc::new(journal), opened)
}

fn compose(
    sessions: super::SessionSlots,
    registry: Rc<garcon_chats::store::ChatRegistry>,
    journal: &Rc<WorkflowJournal>,
    budget: Option<EvaluationBudget>,
    clock: Rc<ManualClock>,
) -> Composed {
    let managed = Rc::new(FakeManaged {
        registry: registry.clone(),
        wave_observers: OnceCell::new(),
        journal: journal.clone(),
        replies: RefCell::default(),
        hold: RefCell::default(),
        stop_hold: RefCell::default(),
        dispatched: RefCell::default(),
        accepted: Cell::new(0),
        stops: RefCell::default(),
        continuation: RefCell::default(),
        fenced_stops: RefCell::default(),
        watches: Rc::default(),
        watch_limit: Cell::new(None),
        signal_scripts: Rc::new(TestSignalScripts {
            enabled: Cell::new(true),
            ..Default::default()
        }),
    });
    let admission = Rc::new(FakeAdmission::default());
    let workspace = Rc::new(FakeWorkspace {
        managed: Rc::downgrade(&managed),
        ..Default::default()
    });
    let allocation_fails = Rc::new(Cell::new(false));
    let next_chat = Rc::new(Cell::new(FIRST_CHILD));
    let next_id = Rc::new(Cell::new(0u64));
    let deps = DriverDeps {
        sessions,
        journal: journal.clone(),
        clock,
        workspace: workspace.clone(),
        managed: managed.clone(),
        admission: admission.clone(),
        registry: registry.clone(),
        allocate_chat_id: Rc::new({
            let allocation_fails = allocation_fails.clone();
            move || -> Result<ChatId, AllocationError> {
                if allocation_fails.get() {
                    return Err(AllocationError::Exhausted);
                }
                loop {
                    let id = next_chat.get();
                    next_chat.set(id + 1);
                    let chat = chat_id_from_epoch_microseconds(id)?;
                    if !registry.has_chat(&chat) {
                        return Ok(chat);
                    }
                }
            }
        }),
        new_id: Rc::new(move || {
            next_id.set(next_id.get() + 1);
            format!("id-{}", next_id.get())
        }),
    };
    let driver = match budget {
        Some(budget) => WorkflowDriver::with_budget(deps, budget),
        None => WorkflowDriver::new(deps),
    };
    Composed {
        driver,
        managed,
        admission,
        allocation_fails,
        workspace,
    }
}

impl Harness {
    async fn open() -> Self {
        Self::open_with(None).await
    }

    async fn open_wide() -> Self {
        let harness = Self::open().await;
        harness.managed.wave_observers.set(Rc::default()).unwrap();
        harness
    }

    async fn open_with(budget: Option<EvaluationBudget>) -> Self {
        let dir = tempfile::tempdir().expect("temporary workspace");
        let (journal, _) = open_journal(dir.path()).await;
        Self::composed(dir, journal, budget).await
    }

    async fn composed(
        dir: tempfile::TempDir,
        journal: Rc<WorkflowJournal>,
        budget: Option<EvaluationBudget>,
    ) -> Self {
        Self::with_sessions(dir, journal, budget, super::SessionSlots::default()).await
    }

    async fn with_sessions(
        dir: tempfile::TempDir,
        journal: Rc<WorkflowJournal>,
        budget: Option<EvaluationBudget>,
        sessions: super::SessionSlots,
    ) -> Self {
        let registry = garcon_chats::store::ChatRegistry::open(dir.path())
            .await
            .unwrap();
        registry
            .register_workflow_run(
                ChatId::parse_str(RUN).unwrap(),
                garcon_chats::registry_contracts::WorkflowRunEntry {
                    parent_chat_id: None,
                    definition_id: Some("example".into()),
                    project_path: "/synthetic/project".into(),
                    executor_id: EXECUTOR.into(),
                    title: "Example".into(),
                },
            )
            .await
            .unwrap();
        let clock = Rc::new(ManualClock::new(START_MS));
        let Composed {
            driver,
            managed,
            admission,
            allocation_fails,
            workspace,
        } = compose(sessions, registry, &journal, budget, clock.clone());
        Self {
            dir,
            journal,
            managed,
            admission,
            allocation_fails,
            clock,
            workspace,
            driver,
        }
    }

    async fn restart(self) -> (Self, OpenedJournal) {
        self.restart_with_sessions(Default::default()).await
    }

    async fn restart_with_sessions(self, sessions: super::SessionSlots) -> (Self, OpenedJournal) {
        self.driver.drain().await;
        self.journal.close().await;
        let (journal, opened) = open_journal(self.dir.path()).await;
        (
            Self::with_sessions(self.dir, journal, None, sessions).await,
            opened,
        )
    }

    async fn close(self) {
        self.driver.drain().await;
        self.journal.close().await;
    }

    async fn start(&self, source: &str, launches: u32) {
        let request = self.start_request(source, launches);
        self.start_run(request).await;
    }

    async fn start_run(&self, request: StartRunRequest) {
        self.journal
            .start_run(request)
            .await
            .expect("the run starts");
    }

    fn start_request(&self, source: &str, launches: u32) -> StartRunRequest {
        let semantics_version = WorkflowSemanticsVersion::Monty;
        let bundle = WorkflowBundle {
            run_defaults: None,
            entry: "main.py".into(),
            semantics_version,
            files: BTreeMap::from([("main.py".into(), source.into())]),
        };
        let digest = bundle.digest();
        let program = validated_program(&bundle);
        StartRunRequest {
            receipt: receipt("start"),
            run_id: RUN.into(),
            source: RunSource::Unsaved {
                bundle: Box::new(PinnedBundle {
                    digest: digest.clone(),
                    bundle,
                }),
            },
            snapshot: RunSnapshot {
                snapshot_version: crate::workflows::preview::WORKFLOW_SNAPSHOT_VERSION,
                chat_rights: None,
                ticket_store_id: None,
                evaluator_version: semantics_version.as_str().into(),
                bundle_digest: digest,
                target: WorkflowTarget {
                    executor_id: EXECUTOR.into(),
                    project_path: "/synthetic/project".into(),
                    agent_id: "claude".into(),
                    ..Default::default()
                },
                name: program.name.clone(),
                inputs: WorkflowData::new(),
                inputs_digest: "inputs-1".into(),
                program,
                consent: RunConsent {
                    preview_digest: "preview-1".into(),
                    bypass_confirmed: false,
                    confirmed_by: "user-a".into(),
                    confirmed_username: None,
                    confirmed_at: "2025-01-02T00:00:00.000Z".into(),
                },
                targets: RunTargets {
                    executors: BTreeSet::from([EXECUTOR.into()]),
                    api_providers: BTreeSet::new(),
                    selections: Vec::new(),
                },
                budget: RunBudget {
                    launches,
                    per_action: BTreeMap::new(),
                },
            },
        }
    }

    async fn run(&self) -> RunDetail {
        self.journal
            .run(RUN.into())
            .await
            .expect("the run reads")
            .expect("the run exists")
    }

    async fn operations(&self) -> Vec<OperationRecord> {
        self.journal
            .operations(RUN.into(), None)
            .await
            .expect("operations read")
            .items
    }

    async fn attempts(&self) -> Vec<AttemptRecord> {
        self.journal
            .attempts(RUN.into(), None)
            .await
            .expect("attempts read")
            .items
    }

    async fn until_run(&self, label: &str, done: impl Fn(&RunDetail) -> bool) -> RunDetail {
        for _ in 0..WAIT_STEPS {
            let run = self.run().await;
            if done(&run) {
                return run;
            }
            tokio::time::sleep(WAIT_STEP).await;
        }
        panic!("timed out waiting for {label}");
    }

    async fn until_attempts(
        &self,
        label: &str,
        done: impl Fn(&[AttemptRecord]) -> bool,
    ) -> Vec<AttemptRecord> {
        for _ in 0..WAIT_STEPS {
            let attempts = self.attempts().await;
            if done(&attempts) {
                return attempts;
            }
            tokio::time::sleep(WAIT_STEP).await;
        }
        panic!("timed out waiting for {label}");
    }

    async fn until_operations(
        &self,
        label: &str,
        done: impl Fn(&[OperationRecord]) -> bool,
    ) -> Vec<OperationRecord> {
        for _ in 0..WAIT_STEPS {
            let operations = self.operations().await;
            if done(&operations) {
                return operations;
            }
            tokio::time::sleep(WAIT_STEP).await;
        }
        panic!("timed out waiting for {label}");
    }

    async fn until_wave(
        &self,
        expected: usize,
        settled: Option<&ManagedTurnKey>,
    ) -> Vec<AttemptRecord> {
        use tokio::time::{Instant, timeout_at};

        const STALL: Duration = Duration::from_secs(10);
        const TOTAL: Duration = Duration::from_secs(90);
        let observers = self.managed.wave_observers.get().expect("wide harness");
        let start = Instant::now();
        let deadline = start + TOTAL;
        let mut last_progress = start;
        let mut previous = (0, 0, 0, 0, 0);
        loop {
            let dispatched = self.managed.count();
            let observed = observers.get();
            let confirmed = self.admission.confirmed.get();
            let now = Instant::now();
            let checks = self.admission.calls.get();
            let revision = self.journal.revision();
            let progress = (checks, confirmed, dispatched, observed, revision);
            if progress != previous {
                last_progress = now;
                previous = progress;
            }
            assert!(
                now < deadline && now - last_progress < STALL,
                "timed out waiting for {expected} starts after {:?}, journal revision {revision}, checks {checks}, admitted {confirmed}, dispatched {dispatched}, accepted {}, observers started {observed}, watches {}",
                now - start,
                self.managed.accepted.get(),
                self.managed.watches.borrow().len()
            );
            if dispatched >= expected && observed >= expected {
                break;
            }
            tokio::time::sleep(WAIT_STEP).await;
        }
        let attempts = timeout_at(deadline.min(last_progress + STALL), self.attempts())
            .await
            .unwrap_or_else(|_| panic!("timed out reading claims for {expected} starts"));
        assert_eq!(attempts.len(), expected);
        self.assert_wave_claims(&attempts, settled);
        attempts
    }

    fn assert_wave_claims(&self, attempts: &[AttemptRecord], settled: Option<&ManagedTurnKey>) {
        let dispatched = self.managed.dispatched.borrow();
        assert_eq!(dispatched.len(), attempts.len());
        let mut reservations = HashMap::new();
        for attempt in attempts {
            assert!(attempt.chat_confirmed);
            let reservation = attempt.reservation.as_ref().expect("reserved launch");
            let key = (
                reservation.chat_id.as_deref().expect("reserved chat"),
                reservation.turn_id.as_str(),
            );
            assert!(reservations.insert(key, attempt.status).is_none());
        }
        for dispatch in dispatched.iter() {
            assert!(dispatch.watched);
            let turn = &dispatch.turn;
            let status = if settled == Some(turn) {
                AttemptStatus::Succeeded
            } else {
                AttemptStatus::Claimed
            };
            assert_eq!(
                reservations.remove(&(turn.chat_id.as_str(), turn.turn_id.as_str())),
                Some(status),
                "reservation for {turn:?}"
            );
        }
        assert!(reservations.is_empty());
    }

    async fn until_dispatched(&self, count: usize) {
        until(&format!("{count} dispatches"), || {
            self.managed.count() >= count
        })
        .await;
    }

    async fn decide(&self, operation_id: &str, choice: &str, fields: WorkflowData) {
        self.journal
            .decide(DecideRequest {
                approve_bypass: false,
                selections: Vec::new(),
                bypass_settings: None,
                receipt: receipt(&format!("decide-{operation_id}")),
                run_id: RUN.into(),
                operation_id: operation_id.into(),
                choice_id: choice.into(),
                fields,
            })
            .await
            .expect("the decision is recorded");
        self.driver.wake(RUN);
    }

    async fn stop(&self) -> Vec<garcon_stores::workflows::records::AttemptRef> {
        self.journal
            .stop(StopRequest {
                receipt: receipt("stop"),
                run_id: RUN.into(),
            })
            .await
            .expect("the run stops")
            .result
            .claimed
    }
}

fn receipt(operation: &str) -> Receipt {
    Receipt {
        actor: "user-a".into(),
        operation_id: operation.into(),
        intent_digest: format!("intent-{operation}"),
    }
}

fn pending_decisions(operations: &[OperationRecord]) -> Vec<&OperationRecord> {
    operations
        .iter()
        .filter(|operation| {
            operation.kind == WorkflowOperationKind::UserDecision
                && operation.status == WorkflowOperationStatus::Pending
        })
        .collect()
}

#[test]
fn a_fresh_agent_turn_is_claimed_watched_and_dispatched_once_before_completing() {
    on_local(async {
        let harness = Harness::open().await;
        harness.start(ONE_AGENT, 2).await;
        for _ in 0..5 {
            harness.driver.wake(RUN);
        }
        harness.until_dispatched(1).await;
        let first = harness.managed.dispatched(0);
        assert!(first.watched && first.claimed);
        assert_eq!(first.command, "Draft.");
        assert_eq!(first.agent_id.as_deref(), Some("claude"));
        assert_eq!(first.workflow_input, None);
        assert_eq!(first.executor_id.as_deref(), Some(EXECUTOR));
        harness
            .until_attempts("a confirmed chat link", |attempts| {
                attempts
                    .first()
                    .is_some_and(|attempt| attempt.chat_confirmed)
            })
            .await;
        for _ in 0..5 {
            harness.driver.wake(RUN);
        }
        harness.managed.succeed(&first.turn, "Synthetic draft");
        let run = harness
            .until_run("completion", |run| {
                run.summary.status == RunStatus::Completed
            })
            .await;
        assert_eq!(
            run.terminal,
            Some(RunTerminal::Completed {
                result: json!("Synthetic draft")
            })
        );
        assert_eq!(harness.managed.count(), 1);
        assert_eq!(run.summary.budget.launches_used, 1);
        harness.close().await;
    });
}

#[test]
fn each_review_pass_forks_the_exact_recorded_checkpoint() {
    on_local(async {
        let harness = Harness::open().await;
        harness.start(REVIEW, 4).await;
        harness
            .admission
            .for_action("fix", launch(EXECUTOR, "review-model"));
        harness.driver.wake(RUN);
        harness.until_dispatched(1).await;
        let write = harness.managed.dispatched(0);
        harness.managed.succeed(&write.turn, "First draft");
        let operations = harness
            .until_operations("the first review", |ops| pending_decisions(ops).len() == 1)
            .await;
        let review = pending_decisions(&operations)[0].id.clone();
        harness
            .decide(
                &review,
                "revise",
                WorkflowData::from([("feedback".into(), json!("Add an example."))]),
            )
            .await;
        harness.until_dispatched(2).await;
        let fix = harness.managed.dispatched(1);
        assert_eq!(fix.checkpoint, Some(checkpoint(&write.turn)));
        assert_eq!(fix.fork_model.as_deref(), Some("review-model"));
        assert_eq!(fix.executor_id.as_deref(), Some(EXECUTOR));
        assert_eq!(fix.project_path, "/synthetic/project");
        let fork_checks: Vec<Checked> = harness
            .admission
            .checks
            .borrow()
            .iter()
            .filter(|check| matches!(check.action_id.as_str(), "fix" | "fix_b"))
            .cloned()
            .collect();
        assert_eq!(fork_checks.len(), 2);
        assert!(fork_checks.iter().all(|check| check.run_id == RUN
            && check.preview_digest == "preview-1"
            && check.fork_chat.as_deref() == Some(write.turn.chat_id.as_str())));
        assert!(fix.watched && fix.claimed);
        assert!(fix.command.starts_with("Revise.\n\n"));
        assert!(fix.command.contains(r#"{"feedback":"Add an example."}"#));
        harness.managed.succeed(&fix.turn, "Second draft");
        let operations = harness
            .until_operations("the second review", |ops| {
                pending_decisions(ops).len() == 1 && ops.len() == 4
            })
            .await;
        let review = pending_decisions(&operations)[0].id.clone();
        harness
            .decide(&review, "approve", WorkflowData::new())
            .await;
        let run = harness
            .until_run("completion", |run| {
                run.summary.status == RunStatus::Completed
            })
            .await;
        assert_eq!(
            run.terminal,
            Some(RunTerminal::Completed {
                result: json!("Second draft")
            })
        );
        assert_eq!(harness.managed.count(), 2);
        harness.close().await;
    });
}

#[test]
fn a_fork_target_on_another_executor_blocks_without_dispatch() {
    on_local(async {
        let harness = Harness::open().await;
        harness.start(REVIEW, 4).await;
        harness
            .admission
            .for_action("fix", launch("remote-b", "synthetic-model"));
        harness.driver.wake(RUN);
        harness.until_dispatched(1).await;
        let write = harness.managed.dispatched(0);
        harness.managed.succeed(&write.turn, "First draft");
        let operations = harness
            .until_operations("the review", |ops| pending_decisions(ops).len() == 1)
            .await;
        let review = pending_decisions(&operations)[0].id.clone();
        harness
            .decide(
                &review,
                "revise",
                WorkflowData::from([("feedback".into(), json!("More."))]),
            )
            .await;
        let run = harness
            .until_run("the block", |run| run.summary.status == RunStatus::Blocked)
            .await;
        assert!(matches!(run.terminal, Some(RunTerminal::Blocked { .. })));
        settle_quietly().await;
        assert_eq!(harness.managed.count(), 1);
        harness.close().await;
    });
}

#[test]
fn a_changed_recorded_call_blocks_the_run_without_dispatch() {
    on_local(async {
        let harness = Harness::open().await;
        harness.start(ONE_AGENT, 2).await;
        let committed = harness
            .journal
            .commit(
                RUN.into(),
                JournalCommit {
                    expected_version: 0,
                    operations: vec![NewOperation {
                        id: operation_id(RUN, &[], 1),
                        branch_path: Vec::new(),
                        sequence: 1,
                        action_id: "write".into(),
                        occurrence: 1,
                        kind: WorkflowOperationKind::Agent,
                        intent_digest: "sha256:different".into(),
                        data: WorkflowData::new(),
                        fork_source: None,
                        causes: Vec::new(),
                        source: None,
                    }],
                    subscriptions: Vec::new(),
                    deliveries: Vec::new(),
                    terminal: None,
                },
            )
            .await
            .expect("the synthetic history commits");
        assert!(matches!(committed, CommitOutcome::Committed { .. }));
        harness.driver.wake(RUN);
        harness
            .until_run("the block", |run| run.summary.status == RunStatus::Blocked)
            .await;
        settle_quietly().await;
        assert_eq!(harness.managed.count(), 0);
        assert!(harness.attempts().await.is_empty());
        harness.close().await;
    });
}

#[test]
fn a_refused_admission_blocks_before_any_claim_or_budget_charge() {
    on_local(async {
        let harness = Harness::open().await;
        harness.start(ONE_AGENT, 2).await;
        harness.admission.refuse();
        harness.driver.wake(RUN);
        let run = harness
            .until_run("the block", |run| run.summary.status == RunStatus::Blocked)
            .await;
        assert_eq!(run.summary.budget.launches_used, 0);
        assert!(harness.attempts().await.is_empty());
        assert_eq!(harness.managed.count(), 0);
        harness.close().await;
    });
}

#[test]
fn a_launch_changed_after_the_claim_is_a_definite_failure_without_dispatch() {
    on_local(async {
        let harness = Harness::open().await;
        harness.start(ONE_AGENT, 2).await;
        harness.admission.then(launch(EXECUTOR, "synthetic-model"));
        harness.admission.then(launch(EXECUTOR, "another-model"));
        harness.driver.wake(RUN);
        let attempts = harness
            .until_attempts("the failed attempt", |attempts| {
                attempts
                    .first()
                    .is_some_and(|attempt| attempt.status == AttemptStatus::Failed)
            })
            .await;
        assert_eq!(attempts.len(), 1);
        assert_eq!(harness.admission.calls.get(), 2);
        settle_quietly().await;
        assert_eq!(harness.managed.count(), 0);
        harness.close().await;
    });
}

#[test]
fn a_literal_shell_command_receives_its_data_only_as_canonical_input_json() {
    on_local(async {
        let harness = Harness::open().await;
        harness.start(SHELL, 1).await;
        harness
            .admission
            .for_action("print", agent_launch(EXECUTOR, "shell", "shell"));
        harness.driver.wake(RUN);
        harness.until_dispatched(1).await;
        let command = harness.managed.dispatched(0);
        assert!(command.watched && command.claimed);
        assert_eq!(command.agent_id.as_deref(), Some("shell"));
        assert_eq!(
            command.command,
            r#"printf '%s' "$GARCON_WORKFLOW_INPUT_JSON" > out.json"#
        );
        assert_eq!(
            command.workflow_input.as_deref(),
            Some(r#"{"alpha":{"a":"one","b":"two"},"label":"a $name; \"q\"","zeta":"last"}"#)
        );
        harness.managed.emit(
            &command.turn,
            ManagedTurnEvent::Settled {
                evidence: ManagedTurnEvidence::CommandSettled {
                    outcome: ManagedCommandOutcome {
                        outcome: CommandOutcomeKind::Finished,
                        exit_code: Some(0),
                        signal: None,
                        capture: CommandCapture::Complete,
                        stdout: String::new(),
                        stderr: String::new(),
                    },
                },
            },
        );
        let run = harness
            .until_run("completion", |run| {
                run.summary.status == RunStatus::Completed
            })
            .await;
        assert_eq!(
            run.terminal,
            Some(RunTerminal::Completed { result: json!(0) })
        );
        harness.close().await;
    });
}
