use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, VecDeque},
    rc::Rc,
    time::Duration,
};

use async_trait::async_trait;
use garcon_base::{
    log::{Logger, create_logger},
    panic_containment::contain_future,
};
use garcon_contract::{
    script::{
        SCRIPT_MAX_CALLS, SCRIPT_MAX_PREFIX_BYTES, SCRIPT_MAX_SOURCE_BYTES, SCRIPT_MAX_STEP_BYTES,
        SCRIPT_MAX_VALUE_BYTES, SCRIPT_VERSION, ScriptAnswer, ScriptCall, ScriptCallResult,
        ScriptErrorCode, ScriptFailureDetail, ScriptFunction, ScriptObject, ScriptOutcome,
        ScriptProfile, ScriptReturn, ScriptStepReply, ScriptStepRequest, ScriptSyntaxConstruct,
        ScriptValue, script_encoded_len, script_fits_encoded,
    },
    script_frame::ScriptFrameError,
    script_permissions::{DenialCause, ScriptActivityPhase, ScriptPermissions, ScriptTurnProfile},
    script_result::{
        SCRIPT_EFFECT_BYTES, ScriptChatDataStatus, ScriptEffect, ScriptEffectStatus,
        ScriptErrorPhase, ScriptResultEnvelope, ScriptResultError, script_tool_id,
    },
};
use garcon_interface::{
    errors::{AgentIntegrationErrorCode, executor_disconnect::as_agent_integration_error},
    resources::{AgentResourceScope, ExecutorCallOptions, ExecutorResult},
};
use garcon_ledger::{contracts::TranscriptViewId, store::LedgerKey};
use tokio::time::{Instant, timeout_at};
use tokio_util::{sync::CancellationToken, task::TaskTracker};

use crate::{
    agent_command_usage::{
        ScriptChatDataFailure, ScriptFollowUpSuppression, ScriptQueueOutcome, ScriptUsage,
        ScriptUsageKind,
    },
    script_activities::{ScriptActivityStore, ScriptActivityUpdate},
    script_state::{ScriptStateError, ScriptStateSnapshot, ScriptStateStore},
};

const MAX_CHAT_REQUESTS: usize = 8;
const MAX_REQUESTS: usize = 128;
const INVOCATION_TIMEOUT: Duration = Duration::from_secs(20);
const STEP_TIMEOUT: Duration = Duration::from_secs(10);
pub const MAX_COMMANDS_PER_INPUT: usize = 25;
pub const COMMAND_LIMIT_ERROR_CODE: &str = "COMMAND_LIMIT_REACHED";

pub enum ScriptAdmission {
    Run,
    LimitReached,
    Refused,
}

#[derive(Debug, Default)]
pub struct ScriptReplyChain {
    commands: Cell<usize>,
    generation: Cell<u64>,
    lifetime: CancellationToken,
}

impl ScriptReplyChain {
    pub fn admit(&self) -> ScriptAdmission {
        if self.lifetime.is_cancelled() {
            return ScriptAdmission::Refused;
        }
        let commands = self.commands.replace(self.commands.get().saturating_add(1));
        if commands < MAX_COMMANDS_PER_INPUT {
            return ScriptAdmission::Run;
        }
        if commands == MAX_COMMANDS_PER_INPUT {
            return ScriptAdmission::LimitReached;
        }
        ScriptAdmission::Refused
    }

    pub fn generation(&self) -> u64 {
        self.generation.get()
    }

    pub fn still_exhausted(&self, generation: u64) -> bool {
        !self.lifetime.is_cancelled()
            && self.generation.get() == generation
            && self.commands.get() > MAX_COMMANDS_PER_INPUT
    }

    pub fn restart_budget(&self) {
        self.commands.set(0);
        self.generation.set(self.generation.get().saturating_add(1));
    }

    pub fn lifetime(&self) -> &CancellationToken {
        &self.lifetime
    }
}

fn command_limit_message() -> String {
    format!(
        "Not run: {MAX_COMMANDS_PER_INPUT} commands used since the last message. Sum up what is done, name open helper chats, and wait for a new message. Further blocks get no answer. Messages from other chats start a fresh limit. Workflow reports still arrive, but allow no further blocks."
    )
}

fn open_script_message(summary: Option<String>) -> String {
    if let Some(summary) = summary {
        let shortened = garcon_js::utf16::truncate(&summary, 240);
        let ellipsis = if shortened.len() == summary.len() {
            ""
        } else {
            "…"
        };
        format!(
            "This garcon-script was ignored. An earlier garcon-script in this chat has a pending approval request: \"{shortened}{ellipsis}\". Do not send any more garcon-scripts until the user has resolved that request. Tell the user that it is waiting for them. The result of the earlier script will arrive by itself."
        )
    } else {
        "This garcon-script was ignored. An earlier garcon-script in this chat is still running. Do not send another one until its result has arrived. It will arrive by itself.".into()
    }
}

#[derive(Debug, Clone)]
pub struct ScriptInvocationOrigin {
    pub selection_revision: u64,
    pub libraries: Option<Rc<[garcon_contract::script_library::ScriptLibrary]>>,
    pub ledger_key: LedgerKey,
    pub view_id: TranscriptViewId,
    pub run_id: String,
    pub ownership_epoch: String,
    pub scope: AgentResourceScope,
    pub lifetime: CancellationToken,
    pub reply_chain: Rc<ScriptReplyChain>,
    pub managed: bool,
    pub legacy: bool,
    pub profile: ScriptTurnProfile,
    pub policy_revision: String,
    pub permissions: ScriptPermissions,
}

#[derive(Debug, Clone)]
pub struct ScriptInvocation {
    pub origin: ScriptInvocationOrigin,
    pub invocation_id: String,
    pub ordinal: u64,
    pub at: String,
}

pub type ScriptDisclosureGuard = Rc<dyn Fn() -> bool>;

#[derive(Clone)]
pub struct SuccessorOwner {
    pub epoch: String,
    pub policy_revision: u64,
}

pub enum OwnChange {
    None,
    HandedOff(SuccessorOwner),
    Deleted,
}

#[derive(Default)]
pub struct ReplacedOwners(RefCell<HashMap<(String, String), Option<SuccessorOwner>>>);

impl ReplacedOwners {
    pub fn deleted(&self, chat: &str, epoch: &str) {
        self.record(chat, epoch, None);
    }

    pub fn handed_off(&self, chat: &str, epoch: &str, successor: SuccessorOwner) {
        self.record(chat, epoch, Some(successor));
    }

    fn record(&self, chat: &str, epoch: &str, successor: Option<SuccessorOwner>) {
        self.0
            .borrow_mut()
            .entry((chat.to_owned(), epoch.to_owned()))
            .or_insert(successor);
    }

    pub fn change(&self, chat: &str, epoch: &str) -> OwnChange {
        let replaced = self.0.borrow();
        let mut change = OwnChange::None;
        let mut owner = (chat.to_owned(), epoch.to_owned());
        for _ in 0..replaced.len() {
            match replaced.get(&owner) {
                None => break,
                Some(None) => return OwnChange::Deleted,
                Some(Some(successor)) => {
                    owner.1.clone_from(&successor.epoch);
                    change = OwnChange::HandedOff(successor.clone());
                }
            }
        }
        change
    }
}

struct ChatData<'a> {
    scripts: &'a ScriptInvocations,
    store: &'a Rc<ScriptStateStore>,
    origin: &'a ScriptInvocationOrigin,
    signal: &'a CancellationToken,
    budget: &'a ScriptBudget,
    saved: RefCell<ScriptStateSnapshot>,
    status: Cell<ScriptChatDataStatus>,
}

impl ChatData<'_> {
    async fn save(
        &self,
        data: ScriptObject,
        disclosed: ScriptDisclosureGuard,
    ) -> Result<(), ScriptResultError> {
        if !disclosed() {
            return Err(disclosure_revoked());
        }
        if self.saved.borrow().data == data {
            return Ok(());
        }
        let deadline = self.budget.deadline();
        if Instant::now() >= deadline {
            return Err(deadline_error());
        }
        let guard = Rc::new({
            let signal = self.signal.clone();
            let ports = self.scripts.ports.clone();
            let origin = self.origin.clone();
            move || {
                !signal.is_cancelled()
                    && !origin.lifetime.is_cancelled()
                    && Instant::now() < deadline
                    && ports.is_current(&origin)
                    && ports.allows_chat_data(&origin)
                    && disclosed()
            }
        });
        let snapshot = self.saved.borrow().clone();
        match self
            .store
            .commit(
                &self.origin.ledger_key,
                &self.origin.view_id,
                &snapshot,
                data,
                guard,
            )
            .await
        {
            Ok(saved) => {
                self.saved.replace(saved);
                self.status.set(ScriptChatDataStatus::Committed);
                Ok(())
            }
            Err(error) => {
                let kind = match error {
                    ScriptStateError::Conflict => ScriptChatDataFailure::CommitConflict,
                    ScriptStateError::Unknown => ScriptChatDataFailure::CommitUnknown,
                    _ => ScriptChatDataFailure::CommitRefused,
                };
                self.scripts.usage.chat_data_failure(kind);
                if error == ScriptStateError::Unknown
                    || self.status.get() != ScriptChatDataStatus::Committed
                {
                    self.status.set(error.chat_data_status());
                }
                Err(diagnostic(
                    ScriptErrorPhase::ChatData,
                    error.code(),
                    &error.to_string(),
                ))
            }
        }
    }
}

pub struct PendingChatData<'a> {
    state: &'a ChatData<'a>,
    data: ScriptObject,
}

impl ScriptHostRequest<'_> {
    pub async fn save_chat_data(&self) -> Result<(), ScriptResultError> {
        if let Some(pending) = &self.pending_chat_data {
            pending
                .state
                .save(pending.data.clone(), self.prior_disclosure.clone())
                .await?;
        }
        Ok(())
    }
}

pub struct PreambleSnapshot {
    pub access: garcon_stores::preambles::store::data::DataAccess,
    pub current_values: ScriptObject,
}

type PreambleSnapshots = HashMap<String, Result<PreambleSnapshot, ScriptResultError>>;
type PreambleWrite<'a> = (&'a mut PreambleSnapshot, String, Option<ScriptValue>);

fn preamble_write<'a>(
    snapshots: &'a mut PreambleSnapshots,
    call: &ScriptCall,
) -> Result<Option<PreambleWrite<'a>>, ScriptResultError> {
    let (id, key, value) = match call {
        ScriptCall::SetPreambleData { id, key, value } => (id, key, Some(value.clone())),
        ScriptCall::DeletePreambleData { id, key } => (id, key, None),
        _ => return Ok(None),
    };
    let snapshot = snapshots
        .get_mut(id)
        .and_then(|entry| entry.as_mut().ok())
        .filter(|snapshot| snapshot.access.functions.contains(&call.function()))
        .ok_or_else(invalid_reply)?;
    Ok(Some((snapshot, key.clone(), value)))
}

pub struct ScriptHostRequest<'a> {
    pub preamble: Option<&'a PreambleSnapshot>,
    pub pending_chat_data: Option<PendingChatData<'a>>,
    pub invocation: &'a ScriptInvocation,
    pub call: ScriptCall,
    pub index: u32,
    pub budget: &'a ScriptBudget,
    pub signal: &'a CancellationToken,
    pub prior_disclosure: ScriptDisclosureGuard,
    pub replaced: Rc<ReplacedOwners>,
    pub legacy_ticket_identity: Option<serde_json::Value>,
    pub legacy_child: Option<&'a garcon_contract::garcon_agent_request::GarconAgentRequestOptions>,
    pub denial: &'a RefCell<Option<(ScriptResultError, DenialCause)>>,
}

pub struct ScriptHostOutcome {
    pub answer: Result<ScriptCallResult, ScriptResultError>,
    pub effect: Option<ScriptEffect>,
    pub disclosure: Option<ScriptDisclosureGuard>,
    pub after_result: Option<Box<dyn FnOnce()>>,
}

const MAX_EFFECT_BYTES_PER_CALL: usize = 4096;
const _: () =
    assert!(2 + SCRIPT_MAX_CALLS * (MAX_EFFECT_BYTES_PER_CALL + 1) <= SCRIPT_EFFECT_BYTES);

pub struct ScriptBudget {
    deadline: Cell<Instant>,
}

impl ScriptBudget {
    fn new(deadline: Instant) -> Self {
        Self {
            deadline: Cell::new(deadline),
        }
    }

    pub fn deadline(&self) -> Instant {
        self.deadline.get()
    }

    pub fn exclude_approval_wait(&self, waited: Duration) {
        self.deadline.set(self.deadline.get() + waited);
    }
}

impl ScriptHostOutcome {
    pub fn disabled() -> Self {
        Self {
            answer: Err(diagnostic(
                ScriptErrorPhase::Host,
                "PERMISSION_DENIED",
                "This script operation is disabled.",
            )),
            effect: None,
            disclosure: None,
            after_result: None,
        }
    }
}

#[derive(Default)]
struct HostEvidence {
    effects: Vec<ScriptEffect>,
    disclosures: Vec<ScriptDisclosureGuard>,
    replaced: Rc<ReplacedOwners>,
    after_result: Vec<Box<dyn FnOnce()>>,
    denial: Option<(ScriptResultError, DenialCause)>,
}

impl HostEvidence {
    fn disclosed(&self) -> bool {
        self.disclosures.iter().all(|guard| guard())
    }
}

#[async_trait(?Send)]
pub trait ScriptInvocationPorts {
    fn on_scripts_idle(&self, _chat: &str) {}
    fn is_current(&self, origin: &ScriptInvocationOrigin) -> bool;
    fn allows_chat_id(&self, origin: &ScriptInvocationOrigin) -> bool;
    fn pending_approval_summary(&self, _chat: &str) -> Option<String> {
        None
    }
    fn chat_id_denial_cause(&self, _origin: &ScriptInvocationOrigin) -> Option<DenialCause> {
        None
    }
    fn preamble_change(
        &self,
        _library: &garcon_contract::script_library::ScriptLibrary,
    ) -> Option<String> {
        None
    }

    async fn preamble_snapshot(
        &self,
        _library: &garcon_contract::script_library::ScriptLibrary,
    ) -> std::result::Result<Option<PreambleSnapshot>, String> {
        Ok(None)
    }

    fn allows_chat_data(&self, origin: &ScriptInvocationOrigin) -> bool;

    async fn call(&self, _request: ScriptHostRequest<'_>) -> ScriptHostOutcome {
        ScriptHostOutcome::disabled()
    }

    async fn legacy(
        &self,
        invocation: &ScriptInvocation,
        command: garcon_contract::garcon_commands::GarconEdgeCommand,
        budget: &ScriptBudget,
        signal: &CancellationToken,
    ) -> ExecutorResult<()>;

    async fn limit(
        &self,
        invocation: &ScriptInvocation,
        result: ScriptResultEnvelope,
        checks: Vec<ScriptDisclosureGuard>,
        signal: &CancellationToken,
    ) -> ExecutorResult<()> {
        self.finish(invocation, result, None, checks, signal).await
    }

    async fn step(
        &self,
        origin: &ScriptInvocationOrigin,
        request: ScriptStepRequest,
        options: ExecutorCallOptions,
    ) -> ExecutorResult<ScriptStepReply>;

    async fn finish(
        &self,
        invocation: &ScriptInvocation,
        result: ScriptResultEnvelope,
        denial_cause: Option<DenialCause>,
        disclosures: Vec<ScriptDisclosureGuard>,
        signal: &CancellationToken,
    ) -> ExecutorResult<()>;
}

struct Pending {
    observation: Option<garcon_base::subscription::Subscription>,
    invocation: ScriptInvocation,
    input: InvocationInput,
    enqueued_at: Instant,
}

enum InvocationInput {
    Script(Result<String, ScriptFrameError>),
    Legacy(Box<garcon_contract::garcon_commands::GarconEdgeCommand>),
}

#[derive(Default)]
struct ChatFifo {
    pending: VecDeque<Pending>,
    active: Option<ActiveInvocation>,
    reply_required: bool,
}

impl ActiveInvocation {
    fn is_open(&self) -> bool {
        !self.delivering && !self.signal.is_cancelled()
    }
}

impl ChatFifo {
    fn has_open_python(&self) -> bool {
        self.active
            .as_ref()
            .is_some_and(|active| active.tool_id.is_some() && active.is_open())
            || self
                .pending
                .iter()
                .any(|item| matches!(item.input, InvocationInput::Script(_)))
    }

    fn len(&self) -> usize {
        self.pending.len()
            + usize::from(self.active.as_ref().is_some_and(ActiveInvocation::is_open))
    }
}

struct ActiveInvocation {
    run_id: String,
    tool_id: Option<String>,
    signal: CancellationToken,
    delivering: bool,
}

pub struct ScriptInvocations {
    chats: RefCell<HashMap<String, ChatFifo>>,
    closed: Cell<bool>,
    tasks: TaskTracker,
    ports: Rc<dyn ScriptInvocationPorts>,
    chat_data: Option<Rc<ScriptStateStore>>,
    usage: Rc<ScriptUsage>,
    activities: Rc<ScriptActivityStore>,
}

impl ScriptInvocations {
    pub fn new(ports: Rc<dyn ScriptInvocationPorts>) -> Rc<Self> {
        Self::with_chat_data(ports, None)
    }

    pub fn with_chat_data(
        ports: Rc<dyn ScriptInvocationPorts>,
        chat_data: Option<Rc<ScriptStateStore>>,
    ) -> Rc<Self> {
        Self::with_usage(ports, chat_data, Rc::default())
    }

    pub fn with_usage(
        ports: Rc<dyn ScriptInvocationPorts>,
        chat_data: Option<Rc<ScriptStateStore>>,
        usage: Rc<ScriptUsage>,
    ) -> Rc<Self> {
        Self::with_usage_and_activities(ports, chat_data, usage, ScriptActivityStore::no_notify())
    }

    pub fn with_usage_and_activities(
        ports: Rc<dyn ScriptInvocationPorts>,
        chat_data: Option<Rc<ScriptStateStore>>,
        usage: Rc<ScriptUsage>,
        activities: Rc<ScriptActivityStore>,
    ) -> Rc<Self> {
        Rc::new(Self {
            chats: RefCell::default(),
            closed: Cell::default(),
            tasks: TaskTracker::new(),
            ports,
            chat_data,
            usage,
            activities,
        })
    }

    pub fn enqueue(
        self: &Rc<Self>,
        origin: &ScriptInvocationOrigin,
        ordinal: u64,
        at: &str,
        source: Result<&str, ScriptFrameError>,
    ) -> bool {
        self.enqueue_script(
            origin,
            &uuid::Uuid::new_v4().to_string(),
            ordinal,
            at,
            source,
            None,
        )
    }

    pub fn enqueue_script(
        self: &Rc<Self>,
        origin: &ScriptInvocationOrigin,
        invocation_id: &str,
        ordinal: u64,
        at: &str,
        source: Result<&str, ScriptFrameError>,
        observation: Option<garcon_base::subscription::Subscription>,
    ) -> bool {
        let source = source.and_then(|value| {
            if value.len() > SCRIPT_MAX_SOURCE_BYTES {
                return Err(ScriptFrameError::TooLarge);
            }
            Ok(value.to_owned())
        });
        self.enqueue_input(
            origin,
            invocation_id,
            ordinal,
            at,
            InvocationInput::Script(source),
            observation,
        )
    }

    fn answer_immediately(
        self: &Rc<Self>,
        invocation: ScriptInvocation,
        observation: Option<garcon_base::subscription::Subscription>,
        generation: Option<u64>,
    ) {
        self.usage.queue(
            ScriptUsageKind::from_legacy(invocation.origin.legacy),
            ScriptQueueOutcome::Refused,
            Duration::ZERO,
        );
        let owner = self.clone();
        let chat = invocation.origin.ledger_key.chat_id();
        let message = generation
            .is_none()
            .then(|| open_script_message(self.ports.pending_approval_summary(chat)));
        self.tasks.spawn_local(async move {
            let _observation = observation;
            let origin = &invocation.origin;
            let signal = &origin.lifetime;
            let delivery = async {
                if signal.is_cancelled() || !owner.ports.is_current(origin) {
                    return Ok(());
                }
                if let Some(generation) = generation {
                    return owner.limit_answer(&invocation, generation, signal).await;
                }
                let result = ScriptResultEnvelope::failure(
                    origin.view_id.to_string(),
                    invocation.ordinal,
                    diagnostic(
                        ScriptErrorPhase::Host,
                        "BUSY",
                        message.as_deref().unwrap_or_default(),
                    ),
                    ScriptChatDataStatus::Unchanged,
                );
                owner
                    .ports
                    .finish(&invocation, result, None, Vec::new(), signal)
                    .await
            };
            match contain_future("chat.script", delivery).await {
                Ok(Ok(())) => {}
                Ok(Err(_)) => create_logger("chat:script")
                    .warn("Refused script result could not be delivered."),
                Err(report) => {
                    report.log(&create_logger("chat:script"), "Script invocation stopped.")
                }
            }
        });
    }

    pub fn enqueue_legacy(
        self: &Rc<Self>,
        origin: &ScriptInvocationOrigin,
        ordinal: u64,
        at: &str,
        command: garcon_contract::garcon_commands::GarconEdgeCommand,
    ) -> bool {
        self.enqueue_input(
            origin,
            "",
            ordinal,
            at,
            InvocationInput::Legacy(Box::new(command)),
            None,
        )
    }

    pub fn enqueue_limit_answer(
        self: &Rc<Self>,
        origin: &ScriptInvocationOrigin,
        invocation_id: &str,
        ordinal: u64,
        at: &str,
        generation: u64,
        observation: Option<garcon_base::subscription::Subscription>,
    ) -> bool {
        let Some(invocation) = self.invocation(origin, invocation_id, ordinal, at) else {
            return false;
        };
        self.answer_immediately(invocation, observation, Some(generation));
        true
    }

    fn invocation(
        &self,
        origin: &ScriptInvocationOrigin,
        invocation_id: &str,
        ordinal: u64,
        at: &str,
    ) -> Option<ScriptInvocation> {
        if self.closed.get() || !self.ports.is_current(origin) {
            self.usage.queue(
                ScriptUsageKind::from_legacy(origin.legacy),
                ScriptQueueOutcome::Refused,
                Duration::ZERO,
            );
            return None;
        }
        Some(ScriptInvocation {
            origin: origin.clone(),
            invocation_id: invocation_id.to_owned(),
            ordinal,
            at: at.to_owned(),
        })
    }

    fn enqueue_input(
        self: &Rc<Self>,
        origin: &ScriptInvocationOrigin,
        invocation_id: &str,
        ordinal: u64,
        at: &str,
        input: InvocationInput,
        observation: Option<garcon_base::subscription::Subscription>,
    ) -> bool {
        let kind = ScriptUsageKind::from_legacy(origin.legacy);
        let Some(invocation) = self.invocation(origin, invocation_id, ordinal, at) else {
            return false;
        };
        let chat = origin.ledger_key.chat_id();
        let answer_now = !matches!(input, InvocationInput::Legacy(_))
            && self.chats.borrow_mut().get_mut(chat).is_some_and(|fifo| {
                if !fifo.has_open_python() {
                    return false;
                }
                fifo.reply_required = true;
                true
            });
        if answer_now {
            self.answer_immediately(invocation, observation, None);
            return true;
        }
        if self.running_count() >= MAX_REQUESTS {
            self.usage
                .queue(kind, ScriptQueueOutcome::Refused, Duration::ZERO);
            return false;
        }
        let mut chats = self.chats.borrow_mut();
        let spawn = !chats.contains_key(chat);
        let fifo = chats.entry(chat.to_owned()).or_default();
        if fifo.len() >= MAX_CHAT_REQUESTS {
            self.usage
                .queue(kind, ScriptQueueOutcome::Refused, Duration::ZERO);
            return false;
        }
        if matches!(input, InvocationInput::Script(_)) {
            fifo.reply_required = false;
        }
        let now = Instant::now();
        fifo.pending.push_back(Pending {
            observation,
            invocation,
            input,
            enqueued_at: now,
        });
        drop(chats);
        if let Some(tool_id) = activity_tool_id(invocation_id) {
            self.activities.record(ScriptActivityUpdate {
                chat_id: origin.ledger_key.chat_id(),
                request_view_id: origin.view_id.as_str(),
                request_ordinal: ordinal,
                tool_id: &tool_id,
                phase: ScriptActivityPhase::Queued,
                ownership_epoch: &origin.ownership_epoch,
                run_id: &origin.run_id,
            });
        }
        if spawn {
            let owner = self.clone();
            let chat = chat.to_owned();
            self.tasks
                .spawn_local(async move { owner.run_chat(&chat).await });
        }
        true
    }

    fn running_count(&self) -> usize {
        self.chats
            .borrow()
            .iter()
            .filter(|(chat, _)| self.ports.pending_approval_summary(chat).is_none())
            .map(|(_, fifo)| fifo.len())
            .sum()
    }

    pub fn has_running_scripts(&self, chat: &str) -> bool {
        self.chats.borrow().contains_key(chat)
            && self.ports.pending_approval_summary(chat).is_none()
    }

    pub fn discard_source(&self, chat: &str) {
        self.discard(chat, None);
    }

    pub fn discard_run(&self, chat: &str, run: &str) {
        self.discard(chat, Some(run));
    }

    fn discard(&self, chat: &str, run: Option<&str>) {
        let mut removed_activities = Vec::new();
        let active_activity = {
            let mut chats = self.chats.borrow_mut();
            let Some(fifo) = chats.get_mut(chat) else {
                return;
            };
            fifo.pending.retain(|item| {
                let retain = run.is_some_and(|run| item.invocation.origin.run_id != run);
                if !retain {
                    self.record_queue(item, ScriptQueueOutcome::Cancelled);
                    if let Some(tool_id) = invocation_tool_id(&item.invocation) {
                        removed_activities.push(tool_id);
                    }
                }
                retain
            });
            match &fifo.active {
                Some(active) if run.is_none_or(|run| run == active.run_id) => {
                    active.signal.cancel();
                    active.tool_id.clone()
                }
                _ => None,
            }
        };
        if let Some(tool_id) = active_activity {
            removed_activities.push(tool_id);
        }
        for tool_id in removed_activities {
            self.activities.remove(chat, &tool_id);
        }
    }

    pub fn shutdown(&self) {
        self.closed.set(true);
        let mut removed_activities = Vec::new();
        for (chat, fifo) in self.chats.borrow_mut().iter_mut() {
            for item in fifo.pending.drain(..) {
                self.record_queue(&item, ScriptQueueOutcome::Cancelled);
                if let Some(tool_id) = invocation_tool_id(&item.invocation) {
                    removed_activities.push((chat.clone(), tool_id));
                }
            }
            if let Some(active) = &fifo.active {
                active.signal.cancel();
                if let Some(tool_id) = &active.tool_id {
                    removed_activities.push((chat.clone(), tool_id.clone()));
                }
            }
        }
        for (chat, tool_id) in removed_activities {
            self.activities.remove(&chat, &tool_id);
        }
        self.activities.clear_all();
        self.tasks.close();
        if let Some(chat_data) = &self.chat_data {
            chat_data.shutdown();
        }
    }

    pub async fn drain(&self) {
        self.tasks.wait().await;
        if let Some(chat_data) = &self.chat_data {
            chat_data.drain().await;
        }
    }

    async fn run_chat(&self, chat: &str) {
        loop {
            let (pending, signal, tool_id) = {
                let mut chats = self.chats.borrow_mut();
                let Some(fifo) = chats.get_mut(chat) else {
                    return;
                };
                let Some(pending) = fifo.pending.pop_front() else {
                    chats.remove(chat);
                    drop(chats);
                    self.ports.on_scripts_idle(chat);
                    return;
                };
                let signal = if pending.observation.is_some() {
                    pending.invocation.origin.lifetime.child_token()
                } else {
                    CancellationToken::new()
                };
                let tool_id = invocation_tool_id(&pending.invocation);
                if let Some(tool_id) = &tool_id {
                    self.activities
                        .set_phase(chat, tool_id, ScriptActivityPhase::Running);
                }
                fifo.active = Some(ActiveInvocation {
                    run_id: pending.invocation.origin.run_id.clone(),
                    tool_id: tool_id.clone(),
                    signal: signal.clone(),
                    delivering: false,
                });
                (pending, signal, tool_id)
            };
            let result = contain_future("chat.script", self.run_one(pending, &signal)).await;
            if !matches!(&result, Ok(Ok(()))) {
                signal.cancel();
            }
            if let Some(tool_id) = &tool_id {
                self.activities.remove(chat, tool_id);
            }
            let logger = create_logger("chat:script");
            match result {
                Ok(Ok(())) => {}
                Ok(Err(_)) => logger.warn("Script result could not be recorded or delivered."),
                Err(report) => report.log(&logger, "Script invocation stopped."),
            }
            if let Some(fifo) = self.chats.borrow_mut().get_mut(chat) {
                fifo.active = None;
            }
        }
    }

    async fn limit_answer(
        &self,
        invocation: &ScriptInvocation,
        generation: u64,
        signal: &CancellationToken,
    ) -> ExecutorResult<()> {
        let origin = &invocation.origin;
        if origin.reply_chain.still_exhausted(generation) {
            let chain = origin.reply_chain.clone();
            let guard: ScriptDisclosureGuard = Rc::new(move || chain.still_exhausted(generation));
            let result = ScriptResultEnvelope::failure(
                origin.view_id.to_string(),
                invocation.ordinal,
                diagnostic(
                    ScriptErrorPhase::Limit,
                    COMMAND_LIMIT_ERROR_CODE,
                    &command_limit_message(),
                ),
                ScriptChatDataStatus::Unchanged,
            );
            return self
                .ports
                .limit(invocation, result, vec![guard], signal)
                .await;
        }
        Ok(())
    }

    async fn run_one(&self, pending: Pending, signal: &CancellationToken) -> ExecutorResult<()> {
        let alive = !signal.is_cancelled()
            && self.ports.is_current(&pending.invocation.origin)
            && !pending.invocation.origin.lifetime.is_cancelled();
        if !alive {
            self.record_queue(&pending, ScriptQueueOutcome::Cancelled);
            return Ok(());
        }
        self.record_queue(&pending, ScriptQueueOutcome::Started);
        let Pending {
            observation: _observation,
            invocation,
            input,
            ..
        } = pending;
        let budget = ScriptBudget::new(Instant::now() + INVOCATION_TIMEOUT);
        let origin = &invocation.origin;
        let current = || {
            !signal.is_cancelled()
                && !origin.lifetime.is_cancelled()
                && self.ports.is_current(origin)
        };
        let source = match input {
            InvocationInput::Script(source) => source,
            InvocationInput::Legacy(command) => {
                return self
                    .ports
                    .legacy(&invocation, *command, &budget, signal)
                    .await;
            }
        };
        let mut evidence = HostEvidence::default();
        let (mut result, chat_data) = match source.as_deref() {
            Ok(source) => {
                self.evaluate_with_chat_data(&invocation, source, signal, &budget, &mut evidence)
                    .await
            }
            Err(error) => (
                Err(diagnostic(
                    ScriptErrorPhase::Frame,
                    error.code(),
                    error.message(),
                )),
                ScriptChatDataStatus::Unchanged,
            ),
        };
        if !current() {
            if !matches!(&result, Ok(ScriptReturn::Silent)) {
                self.usage
                    .suppressed(ScriptUsageKind::Python, ScriptFollowUpSuppression::Stale);
            }
            return Ok(());
        }
        let view = origin.view_id.to_string();
        let ordinal = invocation.ordinal;
        if !evidence.disclosed() {
            result = Err(disclosure_revoked());
        }
        let denial_cause = match (&result, &evidence.denial) {
            (Err(error), Some((recorded, cause))) if recorded == error => Some(*cause),
            _ => None,
        };
        if let Some(fifo) = self.chats.borrow_mut().get_mut(origin.ledger_key.chat_id()) {
            if let Some(active) = &mut fifo.active {
                active.delivering = true;
            }
            if fifo.reply_required && matches!(result, Ok(ScriptReturn::Silent)) {
                result = Ok(ScriptReturn::Empty);
            }
        }
        let result = match result {
            Ok(value) => ScriptResultEnvelope::success(view, ordinal, value, chat_data),
            Err(error) => ScriptResultEnvelope::failure(
                view,
                ordinal,
                error,
                if chat_data == ScriptChatDataStatus::Committed {
                    ScriptChatDataStatus::PartlySaved
                } else {
                    chat_data
                },
            ),
        }
        .with_effects(evidence.effects);
        let finished = self
            .ports
            .finish(
                &invocation,
                result,
                denial_cause,
                evidence.disclosures,
                signal,
            )
            .await;
        if current() {
            for notify in evidence.after_result {
                notify();
            }
        }
        finished
    }

    fn record_queue(&self, pending: &Pending, outcome: ScriptQueueOutcome) {
        self.usage.queue(
            ScriptUsageKind::from_legacy(pending.invocation.origin.legacy),
            outcome,
            pending.enqueued_at.elapsed(),
        );
    }

    async fn evaluate_with_chat_data(
        &self,
        invocation: &ScriptInvocation,
        source: &str,
        signal: &CancellationToken,
        budget: &ScriptBudget,
        evidence: &mut HostEvidence,
    ) -> (
        Result<ScriptReturn, ScriptResultError>,
        ScriptChatDataStatus,
    ) {
        let origin = &invocation.origin;
        let state = if let Some(store) = self
            .chat_data
            .as_ref()
            .filter(|_| self.ports.allows_chat_data(origin))
        {
            let snapshot = match store.load(&origin.ledger_key, &origin.view_id).await {
                Ok(snapshot) => snapshot,
                Err(error) => {
                    self.usage.chat_data_failure(ScriptChatDataFailure::Load);
                    return (
                        Err(diagnostic(
                            ScriptErrorPhase::ChatData,
                            error.code(),
                            &error.to_string(),
                        )),
                        error.chat_data_status(),
                    );
                }
            };
            Some(ChatData {
                scripts: self,
                store,
                origin,
                signal,
                budget,
                saved: RefCell::new(snapshot),
                status: Cell::new(ScriptChatDataStatus::Unchanged),
            })
        } else {
            None
        };
        let result = self
            .evaluate(invocation, source, signal, budget, state.as_ref(), evidence)
            .await;
        let status = match state.map(|state| state.status.get()) {
            Some(ScriptChatDataStatus::Unchanged) if result.is_err() => {
                ScriptChatDataStatus::Discarded
            }
            Some(status) => status,
            None => ScriptChatDataStatus::Unchanged,
        };
        (result, status)
    }

    async fn preamble_snapshots(
        &self,
        libraries: &mut [garcon_contract::script_library::ScriptLibrary],
    ) -> PreambleSnapshots {
        let mut snapshots = HashMap::new();
        let mut remaining = garcon_contract::script::PREAMBLE_DATA_MAX_BYTES;
        for library in libraries {
            let snapshot = match self.ports.preamble_snapshot(library).await {
                Ok(None) => continue,
                Ok(Some(snapshot))
                    if !snapshot
                        .access
                        .functions
                        .contains(&ScriptFunction::GetPreambleData) =>
                {
                    Ok(snapshot)
                }
                Ok(Some(snapshot)) => {
                    if let Some(size) = script_encoded_len(&snapshot.current_values, remaining) {
                        remaining -= size;
                        library.data = Some(snapshot.current_values.clone());
                        Ok(snapshot)
                    } else {
                        Err(diagnostic(
                            ScriptErrorPhase::Limit,
                            "PREAMBLE_DATA_LIMIT",
                            &format!(
                                "Data for snippet {:?} exceeds the remaining share of 128 KiB.",
                                snapshot.access.title
                            ),
                        ))
                    }
                }
                Err(message) => Err(diagnostic(
                    ScriptErrorPhase::Runtime,
                    "PREAMBLE_DATA_UNAVAILABLE",
                    &message,
                )),
            };
            library.data_unavailable = snapshot.is_err();
            snapshots.insert(library.id.clone(), snapshot);
        }
        snapshots
    }

    fn check_step_access(
        &self,
        origin: &ScriptInvocationOrigin,
        signal: &CancellationToken,
        evidence: &HostEvidence,
    ) -> Result<(), ScriptResultError> {
        if signal.is_cancelled() || origin.lifetime.is_cancelled() || !self.ports.is_current(origin)
        {
            return Err(diagnostic(
                ScriptErrorPhase::Transport,
                "CANCELLED",
                "The script origin changed.",
            ));
        }
        if !evidence.disclosed() {
            return Err(disclosure_revoked());
        }
        Ok(())
    }

    async fn dispatch_step(
        &self,
        origin: &ScriptInvocationOrigin,
        request: &ScriptStepRequest,
        evidence: &HostEvidence,
        signal: CancellationToken,
        deadline: Instant,
    ) -> Result<ScriptStepReply, ScriptResultError> {
        use garcon_interface::errors::{
            AgentDeliveryOutcome, executor_disconnect::as_agent_call_error,
        };

        let mut pause = Duration::from_millis(50);
        loop {
            let remaining = deadline
                .saturating_duration_since(Instant::now())
                .as_millis();
            if remaining == 0 {
                return Err(deadline_error());
            }
            let options = ExecutorCallOptions {
                signal: Some(signal.clone()),
                timeout_ms: Some(remaining as f64),
                dispatch_deadline: None,
            };
            let error = match self.ports.step(origin, request.clone(), options).await {
                Ok(reply) => return Ok(reply),
                Err(error) => error,
            };
            if as_agent_call_error(&*error).is_some_and(|call| {
                call.code == AgentIntegrationErrorCode::EXECUTOR_BUSY
                    && call.outcome == AgentDeliveryOutcome::NotDispatched
            }) {
                tokio::time::sleep(pause).await;
                self.check_step_access(origin, &signal, evidence)?;
                pause = (pause * 2).min(Duration::from_secs(1));
                continue;
            }
            if as_agent_integration_error(&*error)
                .is_some_and(|error| error.code == AgentIntegrationErrorCode::TIMEOUT)
            {
                return Err(deadline_error());
            }
            return Err(diagnostic(
                ScriptErrorPhase::Transport,
                "STEP_UNAVAILABLE",
                "The originating executor could not evaluate the script.",
            ));
        }
    }

    async fn evaluate(
        &self,
        invocation: &ScriptInvocation,
        source: &str,
        signal: &CancellationToken,
        budget: &ScriptBudget,
        state: Option<&ChatData<'_>>,
        evidence: &mut HostEvidence,
    ) -> Result<ScriptReturn, ScriptResultError> {
        let origin = &invocation.origin;
        let chat_data = state.map(|state| state.saved.borrow().data.clone());
        let mut request = ScriptStepRequest {
            libraries: origin.libraries.as_deref().ok_or_else(|| diagnostic(
                ScriptErrorPhase::Compile,
                "PREAMBLE_UNAVAILABLE",
                "A selected script snippet is unavailable or conflicts with another selection. Review this chat's snippets.",
            ))?.to_vec(),
            version: SCRIPT_VERSION,
            source: source.to_owned(),
            profile: ScriptProfile::Interactive {
                chat_data,
                args: None,
            },
            answers: Vec::new(),
        };
        let mut answer_bytes = 2;
        let mut snapshots = self.preamble_snapshots(&mut request.libraries).await;
        loop {
            let deadline = budget.deadline();
            self.check_step_access(origin, signal, evidence)?;
            if Instant::now() >= deadline {
                return Err(deadline_error());
            }
            let too_large =
                |message| diagnostic(ScriptErrorPhase::Limit, "SCRIPT_TOO_LARGE", message);
            if answer_bytes > SCRIPT_MAX_PREFIX_BYTES {
                return Err(too_large(
                    "Call answers exceed 1 MiB. Request smaller pages or split the work across blocks.",
                ));
            }
            for library in &mut request.libraries {
                if let Some(snapshot @ Ok(_)) = snapshots.get_mut(&library.id)
                    && let Some(message) = self.ports.preamble_change(library)
                {
                    library.data_unavailable = true;
                    *snapshot = Err(diagnostic(
                        ScriptErrorPhase::Runtime,
                        "PREAMBLE_DATA_CHANGED",
                        &message,
                    ));
                }
            }
            let request_bytes = script_encoded_len(&request, SCRIPT_MAX_STEP_BYTES)
                .ok_or_else(|| too_large("The script request exceeds its size limit."))?;
            let step_deadline = deadline.min(Instant::now() + STEP_TIMEOUT);
            let step_signal = signal.child_token();
            let guard = step_signal.clone().drop_guard();
            let step = self.dispatch_step(origin, &request, evidence, step_signal, step_deadline);
            let began = Instant::now();
            let reply = tokio::select! {
                biased;
                () = signal.cancelled() => Err(diagnostic(ScriptErrorPhase::Transport, "CANCELLED", "The script was cancelled.")),
                () = origin.lifetime.cancelled() => Err(diagnostic(ScriptErrorPhase::Transport, "CANCELLED", "The script origin changed.")),
                result = timeout_at(step_deadline, step) => result.unwrap_or_else(|_| Err(deadline_error())),
            };
            let elapsed = began.elapsed();
            drop(guard);
            let reply =
                reply.inspect_err(|_| self.usage.step(request_bytes, None, elapsed, true))?;
            if signal.is_cancelled() || !self.ports.is_current(origin) {
                self.usage.step(request_bytes, None, elapsed, true);
                return Err(diagnostic(
                    ScriptErrorPhase::Transport,
                    "CANCELLED",
                    "The script origin changed.",
                ));
            }
            let reply_bytes = script_encoded_len(&reply, SCRIPT_MAX_STEP_BYTES);
            let failed = reply_bytes.is_none() || matches!(&reply, ScriptStepReply::Failed { .. });
            self.usage.step(request_bytes, reply_bytes, elapsed, failed);
            if reply_bytes.is_none() {
                return Err(invalid_reply());
            }
            if !evidence.disclosed() {
                return Err(disclosure_revoked());
            }
            if !request.accepts(&reply) {
                return Err(invalid_reply());
            }
            match reply {
                ScriptStepReply::Need {
                    index,
                    call,
                    chat_data,
                } => {
                    let digest = call.digest().map_err(|_| invalid_reply())?;
                    let answer = match call {
                        ScriptCall::ChatId if self.ports.allows_chat_id(origin) => {
                            self.usage.operation(
                                ScriptUsageKind::Python,
                                &ScriptCall::ChatId,
                                Some(ScriptEffectStatus::Accepted),
                                false,
                            );
                            ScriptCallResult::ChatId {
                                chat_id: origin.ledger_key.chat_id().to_owned(),
                            }
                        }
                        ScriptCall::ChatId => {
                            self.usage.operation(
                                ScriptUsageKind::Python,
                                &ScriptCall::ChatId,
                                Some(ScriptEffectStatus::Rejected),
                                true,
                            );
                            let error = ScriptResultError {
                                call_index: Some(index),
                                function: Some("chat_id".into()),
                                ..diagnostic(
                                    ScriptErrorPhase::Host,
                                    "PERMISSION_DENIED",
                                    "Chat ID disclosure is disabled.",
                                )
                            };
                            if let Some(cause) = self.ports.chat_id_denial_cause(origin) {
                                evidence.denial = Some((error.clone(), cause));
                            }
                            return Err(error);
                        }
                        other => {
                            let prior_disclosure = Rc::new({
                                let disclosures = evidence.disclosures.clone();
                                move || disclosures.iter().all(|guard| guard())
                            });
                            let change = preamble_write(&mut snapshots, &other)?;
                            let denial = RefCell::new(None);
                            let outcome = self
                                .ports
                                .call(ScriptHostRequest {
                                    preamble: change.as_ref().map(|(snapshot, _, _)| &**snapshot),
                                    pending_chat_data: state
                                        .zip(chat_data)
                                        .map(|(state, data)| PendingChatData { state, data }),
                                    invocation,
                                    call: other,
                                    index,
                                    budget,
                                    signal,
                                    prior_disclosure,
                                    replaced: evidence.replaced.clone(),
                                    legacy_child: None,
                                    legacy_ticket_identity: None,
                                    denial: &denial,
                                })
                                .await;
                            if let Err(error) = &outcome.answer
                                && let Some((recorded, cause)) = denial.borrow().as_ref()
                                && recorded == error
                            {
                                evidence.denial = Some((error.clone(), *cause));
                            }
                            if let Some(effect) = outcome.effect {
                                if effect.index() != index
                                    || !script_fits_encoded(&effect, MAX_EFFECT_BYTES_PER_CALL)
                                {
                                    return Err(invalid_reply());
                                }
                                evidence.effects.push(effect);
                            }
                            if let Some(disclosure) = outcome.disclosure {
                                evidence.disclosures.push(disclosure);
                            }
                            if let Some(notify) = outcome.after_result {
                                evidence.after_result.push(notify);
                            }
                            let answer = outcome.answer?;
                            if let Some((snapshot, key, value)) = change {
                                if let Some(value) = value {
                                    snapshot.current_values.insert(key, value);
                                } else {
                                    snapshot.current_values.remove(&key);
                                }
                            }
                            answer
                        }
                    };
                    let answer = ScriptAnswer {
                        index,
                        call_digest: digest,
                        outcome: ScriptOutcome::Success(answer),
                    };
                    if !script_fits_encoded(&answer.outcome, SCRIPT_MAX_VALUE_BYTES) {
                        return Err(diagnostic(
                            ScriptErrorPhase::Limit,
                            "SCRIPT_ANSWER_TOO_LARGE",
                            "The host answer exceeds the script data limit.",
                        ));
                    }
                    answer_bytes += usize::from(!request.answers.is_empty())
                        + script_encoded_len(&answer, SCRIPT_MAX_PREFIX_BYTES)
                            .ok_or_else(invalid_reply)?;
                    request.answers.push(answer);
                }
                ScriptStepReply::Done { result, chat_data } => {
                    if let Some((state, data)) = state.zip(chat_data) {
                        let disclosures = evidence.disclosures.clone();
                        state
                            .save(
                                data,
                                Rc::new(move || disclosures.iter().all(|guard| guard())),
                            )
                            .await?;
                    }
                    return Ok(result);
                }
                ScriptStepReply::Failed {
                    code,
                    library_id,
                    line,
                    detail,
                    ..
                } => {
                    if detail == Some(ScriptFailureDetail::UnavailablePreambleData) {
                        return Err(library_id
                            .and_then(|id| snapshots.remove(&id)?.err())
                            .unwrap_or_else(invalid_reply));
                    }
                    return Err(step_failure(
                        code,
                        library_id.as_deref(),
                        line,
                        detail,
                        request.answers.len(),
                        source,
                    ));
                }
                ScriptStepReply::Emitted { .. } => {
                    return Err(invalid_reply());
                }
            }
        }
    }
}

fn activity_tool_id(invocation_id: &str) -> Option<String> {
    (!invocation_id.is_empty()).then(|| script_tool_id(invocation_id))
}

fn invocation_tool_id(invocation: &ScriptInvocation) -> Option<String> {
    activity_tool_id(&invocation.invocation_id)
}

fn disclosure_revoked() -> ScriptResultError {
    diagnostic(
        ScriptErrorPhase::Host,
        "PERMISSION_DENIED",
        "The script grant is no longer current.",
    )
}

fn diagnostic(phase: ScriptErrorPhase, code: &str, message: &str) -> ScriptResultError {
    ScriptResultError {
        phase,
        code: code.to_owned(),
        message: message.to_owned(),
        line: None,
        call_index: None,
        function: None,
    }
}

fn invalid_reply() -> ScriptResultError {
    diagnostic(
        ScriptErrorPhase::Transport,
        "INVALID_STEP_REPLY",
        "The executor returned an invalid script step.",
    )
}

pub const SCRIPT_DEADLINE_MESSAGE: &str = "The script ran out of time. Earlier effects are kept. Use fewer calls, smaller pages and no long loops.";

fn deadline_error() -> ScriptResultError {
    diagnostic(
        ScriptErrorPhase::Limit,
        "DEADLINE_EXCEEDED",
        SCRIPT_DEADLINE_MESSAGE,
    )
}

const PYTHON_TYPE_NAMES: &[&str] = &[
    "NoneType",
    "bool",
    "int",
    "float",
    "str",
    "tuple",
    "list",
    "dict",
    "set",
    "frozenset",
    "bytes",
    "bytearray",
    "complex",
    "range",
    "generator",
    "function",
    "builtin_function_or_method",
    "method",
    "type",
    "object",
];
const STATEMENT_KEYWORDS: &[&str] = &[
    "def",
    "class",
    "return",
    "del",
    "assign",
    "augassign",
    "annotated",
    "for",
    "while",
    "if",
    "with",
    "match",
    "raise",
    "try",
    "assert",
    "global",
    "nonlocal",
    "import",
    "async",
    "yield",
];

fn python_type_name<'a>(name: &'a str, source: &str) -> Option<&'a str> {
    (PYTHON_TYPE_NAMES.contains(&name) || source.contains(name)).then_some(name)
}

fn syntax_name<'a>(
    construct: ScriptSyntaxConstruct,
    name: Option<&'a str>,
    source: &str,
) -> Option<&'a str> {
    name.filter(|name| {
        if construct == ScriptSyntaxConstruct::Statement {
            STATEMENT_KEYWORDS.contains(name)
        } else {
            source.contains(*name)
        }
    })
}

fn syntax_refusal(construct: ScriptSyntaxConstruct, name: Option<&str>) -> String {
    use ScriptSyntaxConstruct as Construct;
    if matches!(
        name,
        Some("get_preamble_data" | "set_preamble_data" | "delete_preamble_data")
    ) {
        return "Stored data functions work only inside a script snippet.".into();
    }
    const UNAVAILABLE: &str = "Use the functions and methods in your instructions instead.";
    const TYPES: &str =
        "Call results have the documented types. Compare their values directly instead.";
    let quoted =
        |fallback: &str| name.map_or_else(|| fallback.to_owned(), |name| format!("`{name}`"));
    let (problem, replacement) = match construct {
        Construct::Statement => {
            let replacement = match name {
                Some("try") => {
                    "A failed call ends the script with an error that says why. Check values with `if` instead."
                }
                Some("import") => "Use the names already defined in the block instead.",
                Some("async") => "Scripts run synchronously. Call the function directly.",
                Some("match") => "Use `if` and `elif` instead.",
                Some("class") => "Use a dictionary or a function instead.",
                Some("raise" | "assert") => r#"Use `fail("message")` instead."#,
                Some("global" | "nonlocal") => "Return the value from the function instead.",
                Some("yield") => "Return a list instead.",
                _ => UNAVAILABLE,
            };
            (
                format!("Scripts cannot use {}.", quoted("this statement")),
                replacement,
            )
        }
        Construct::Call => {
            let replacement = match name {
                Some("print") => "Return the text instead.",
                Some("type" | "isinstance") => TYPES,
                _ => UNAVAILABLE,
            };
            (
                format!("Scripts cannot call {}.", quoted("this function")),
                replacement,
            )
        }
        Construct::CallBeforeDefinition => (
            match name {
                Some(name) => format!("Scripts cannot call `{name}` before its definition."),
                None => "Scripts cannot call a function before its definition.".into(),
            },
            "Move the `def` above the call.",
        ),
        Construct::Name => {
            let replacement = match name {
                Some("print") => "Return the text instead.",
                Some("type" | "isinstance") => TYPES,
                Some("chat_data") => "`chat_data` is turned off for this chat.",
                Some(name) if name.starts_with('_') => {
                    "Names that begin with an underscore belong to Garcon. Choose another name."
                }
                _ => UNAVAILABLE,
            };
            (
                format!("Scripts cannot use the name {}.", quoted("this name")),
                replacement,
            )
        }
        Construct::Attribute => {
            let problem = format!("Scripts cannot use {}.", quoted("this attribute"));
            let replacement = match name.and_then(|name| name.split_once('.')) {
                Some((base, attribute)) => {
                    format!("Use `{base}[\"{attribute}\"]` for a dictionary value instead.")
                }
                None => "Only calls of the listed methods are available.".into(),
            };
            (format!("{problem} {replacement}"), "")
        }
        Construct::FString => (
            "Scripts cannot use f-strings.".into(),
            "Join text with `+` and `str()` instead.",
        ),
        Construct::Generator => (
            "Scripts cannot use generator expressions.".into(),
            "Use a list comprehension such as `[f(x) for x in items]` instead.",
        ),
        Construct::Lambda => (
            "Scripts cannot use `lambda`.".into(),
            "Define a function with `def` instead.",
        ),
        Construct::Await => (
            "Scripts cannot use `await`.".into(),
            "Scripts run synchronously. Call the function directly.",
        ),
        Construct::Format => (
            "Scripts cannot format text with `%`.".into(),
            "Join text with `+` and `str()` instead.",
        ),
        Construct::AugmentedAssign => (
            "Scripts cannot use `%=`.".into(),
            "Compute the value with `%` and assign it with `=` instead.",
        ),
        Construct::Expansion => (
            "Scripts cannot expand arguments with `*` or `**` here.".into(),
            "Pass each argument separately and write dictionary entries explicitly.",
        ),
        Construct::Annotation => (
            "Scripts cannot use type annotations.".into(),
            "Remove them from parameters and from the `def` line.",
        ),
        Construct::Decorator => ("Scripts cannot use decorators.".into(), "Remove them."),
        Construct::Function => (
            match name {
                Some(name) => format!("Scripts cannot define the function `{name}` this way."),
                None => "Scripts cannot define a function this way.".into(),
            },
            "Choose another function name.",
        ),
        Construct::Parameter => (
            match name {
                Some(name) => format!("Function parameter `{name}` is reserved or duplicated."),
                None => "A function parameter is reserved or duplicated.".into(),
            },
            "Rename the parameter or remove the duplicate.",
        ),
        Construct::Assign => {
            let replacement = match name {
                Some("chat_data") => {
                    "`chat_data` keeps its entries. Change them instead of replacing it."
                }
                _ => "Choose a name that is not reserved by Garcon.",
            };
            (
                format!("Scripts cannot assign to {}.", quoted("this name")),
                replacement,
            )
        }
        Construct::Depth => (
            "The script is nested too deeply.".into(),
            "Split it into named steps.",
        ),
        Construct::Set => ("Scripts cannot use a set.".into(), "Use a list instead."),
        Construct::Expression => ("Scripts cannot use this expression.".into(), UNAVAILABLE),
    };
    format!("{problem} {replacement}").trim_end().to_owned()
}

fn step_failure(
    code: ScriptErrorCode,
    library_id: Option<&str>,
    line: Option<u32>,
    detail: Option<ScriptFailureDetail>,
    answered: usize,
    source: &str,
) -> ScriptResultError {
    use ScriptErrorPhase as Phase;
    use ScriptFailureDetail::{
        Arguments, CallLimit, CallValueType, IntegerRange, NonFiniteNumber, NumberOperand,
        StringConversion, Syntax, ValueType,
    };
    let data = "strings, numbers, booleans, lists or dictionaries with string keys";
    let invalid = |message: String| diagnostic(Phase::Runtime, "INVALID_ARGUMENT", &message);
    let mut error = match (code, detail) {
        (ScriptErrorCode::Syntax, Some(Syntax { construct, name })) => diagnostic(
            Phase::Compile,
            "SYNTAX",
            &syntax_refusal(construct, syntax_name(construct, name.as_deref(), source)),
        ),
        (ScriptErrorCode::Syntax, _) => diagnostic(
            Phase::Compile,
            "SYNTAX",
            "The script uses syntax that Garcon cannot run. Check for an unclosed string, a typo or an unsupported construct near the marked line.",
        ),
        (ScriptErrorCode::Runtime, Some(ScriptFailureDetail::ScriptFailed { message })) => diagnostic(Phase::Runtime, "SCRIPT_FAILED", &message),
        (ScriptErrorCode::InvalidArgument, Some(Arguments { function })) if function == "fail" => invalid("Pass one nonblank string to `fail(message)`.".into()),
        (ScriptErrorCode::Runtime, _) => diagnostic(
            Phase::Runtime,
            "RUNTIME",
            "Python failed while running the script.",
        ),
        (ScriptErrorCode::InvalidArgument, Some(ValueType { name, key: false })) => {
            match python_type_name(&name, source) {
                Some(name) => invalid(format!(
                    "An argument is a `{name}`, which a call cannot take. Pass {data}, and leave an optional argument out instead of passing None."
                )),
                None => invalid(format!(
                    "An argument has an unsupported Python type. Pass {data}, and leave an optional argument out instead of passing None."
                )),
            }
        }
        (ScriptErrorCode::InvalidArgument, Some(ValueType { name, key: true })) => {
            match python_type_name(&name, source) {
                Some(name) => invalid(format!(
                    "A dictionary passed as an argument has a key of type `{name}`. Dictionary keys must be strings."
                )),
                None => invalid(
                    "A dictionary passed as an argument has a key with an unsupported Python type. Dictionary keys must be strings.".into(),
                ),
            }
        }
        (
            ScriptErrorCode::InvalidArgument,
            Some(CallValueType {
                function,
                name,
                key,
            }),
        ) => {
            let message = match (python_type_name(&name, source), key) {
                (Some(name), false) => format!(
                    "An argument is a `{name}`, which a call cannot take. Pass {data}, and leave an optional argument out instead of passing None."
                ),
                (Some(name), true) => format!(
                    "A dictionary passed as an argument has a key of type `{name}`. Dictionary keys must be strings."
                ),
                (None, false) => format!(
                    "An argument has an unsupported Python type. Pass {data}, and leave an optional argument out instead of passing None."
                ),
                (None, true) =>
                    "A dictionary passed as an argument has a key of an unsupported Python type. Dictionary keys must be strings.".into(),
            };
            let mut error = invalid(message);
            error.function = Some(function.clone());
            error.call_index = u32::try_from(answered)
                .ok()
                .filter(|index| (*index as usize) < SCRIPT_MAX_CALLS);
            error
        }
        (ScriptErrorCode::InvalidArgument, Some(StringConversion { name })) => {
            let message = match python_type_name(&name, source) {
                Some(name) => format!(
                    "`str()` cannot convert a `{name}`. Pass a string, number or boolean instead."
                ),
                None => "`str()` cannot convert this Python type. Pass a string, number or boolean instead.".into(),
            };
            invalid(message)
        }
        (ScriptErrorCode::InvalidArgument, Some(NumberOperand { name })) => {
            let message = match python_type_name(&name, source) {
                Some(name) => format!(
                    "The left operand of `%` is `{name}`, not a number. Use numeric operands, or join text with `+` and `str()`."
                ),
                None => "The left operand of `%` is not a number. Use numeric operands, or join text with `+` and `str()`.".into(),
            };
            invalid(message)
        }
        (ScriptErrorCode::InvalidArgument, Some(NonFiniteNumber)) => invalid(
            "An argument is a non-finite float. Pass a finite number or a string.".into(),
        ),
        (ScriptErrorCode::InvalidArgument, Some(IntegerRange)) => invalid(
            "An argument is an integer outside the signed 64-bit range.".into(),
        ),
        (ScriptErrorCode::InvalidArgument, Some(CallLimit)) => invalid(format!(
            "A script can make at most {SCRIPT_MAX_CALLS} calls. Split the work into several blocks."
        )),
        (ScriptErrorCode::InvalidArgument, Some(Arguments { function })) => {
            let hint = if function == "create_schedule" {
                "For after and every use durations like \"15m\", \"2h\" or \"1d\", without seconds."
            } else {
                "Check their names, order, types and allowed combinations in your instructions."
            };
            let mut error = invalid(format!("The arguments of `{function}` are invalid. {hint}"));
            error.function = Some(function.clone());
            error.call_index = u32::try_from(answered)
                .ok()
                .filter(|index| (*index as usize) < SCRIPT_MAX_CALLS);
            error
        }
        (ScriptErrorCode::InvalidArgument, Some(ScriptFailureDetail::MissingPreambleKey { key })) => diagnostic(
            Phase::Runtime, "PREAMBLE_DATA_MISSING", &format!("Snippet key {key:?} is missing. Supply a default."),
        ),
        (ScriptErrorCode::InvalidArgument, _) => invalid(
            "A call has an invalid argument. Check the names, order and types of the arguments in your instructions.".into(),
        ),
        (ScriptErrorCode::InvalidResult, Some(ValueType { name, key: false })) => {
            let message = match python_type_name(&name, source) {
                Some(name) => format!("The return value contains a `{name}`, which a script cannot return. Return {data}, tuples or None."),
                None => format!("The return value contains an unsupported Python type. Return {data}, tuples or None."),
            };
            diagnostic(Phase::Result, "INVALID_RESULT", &message)
        }
        (ScriptErrorCode::InvalidResult, Some(ValueType { name, key: true })) => {
            let message = match python_type_name(&name, source) {
                Some(name) => format!("The return value contains a dictionary with a key of type `{name}`. Dictionary keys must be strings."),
                None => "The return value contains a dictionary with a key of an unsupported Python type. Dictionary keys must be strings.".into(),
            };
            diagnostic(Phase::Result, "INVALID_RESULT", &message)
        }
        (ScriptErrorCode::InvalidResult, Some(NonFiniteNumber)) => diagnostic(
            Phase::Result,
            "INVALID_RESULT",
            "The return value contains a non-finite float. Return a finite number or a string.",
        ),
        (ScriptErrorCode::InvalidResult, Some(IntegerRange)) => diagnostic(
            Phase::Result,
            "INVALID_RESULT",
            "The return value contains an integer outside the signed 64-bit range. Return a smaller number or a string.",
        ),
        (ScriptErrorCode::InvalidResult, _) => diagnostic(
            Phase::Result,
            "INVALID_RESULT",
            "The return value is not valid script data.",
        ),
        (ScriptErrorCode::ResultTooLarge, _) => diagnostic(
            Phase::Result,
            "RESULT_TOO_LARGE",
            "A value is too large or nested too deeply. Keep each argument and the return value within 64 KiB and 32 levels, and return fewer or shorter fields.",
        ),
        (ScriptErrorCode::InvalidChatData, Some(Syntax { .. })) => diagnostic(
            Phase::ChatData,
            "INVALID_CHAT_DATA",
            "`chat_data` cannot be deleted or replaced. Change its entries instead.",
        ),
        (ScriptErrorCode::InvalidChatData, Some(ValueType { name, key })) => {
            let what = match (python_type_name(&name, source), key) {
                (Some(name), true) => format!("a dictionary key of type `{name}`"),
                (Some(name), false) => format!("a `{name}`"),
                (None, true) => "a dictionary key of an unsupported Python type".into(),
                (None, false) => "an unsupported Python type".into(),
            };
            diagnostic(
                Phase::ChatData,
                "INVALID_CHAT_DATA",
                &format!("`chat_data` cannot store {what}. Store {data}."),
            )
        }
        (ScriptErrorCode::InvalidChatData, Some(NonFiniteNumber)) => diagnostic(
            Phase::ChatData,
            "INVALID_CHAT_DATA",
            "`chat_data` cannot store a non-finite float. Store a finite number or a string.",
        ),
        (ScriptErrorCode::InvalidChatData, Some(IntegerRange)) => diagnostic(
            Phase::ChatData,
            "INVALID_CHAT_DATA",
            "`chat_data` cannot store an integer outside the signed 64-bit range.",
        ),
        (ScriptErrorCode::InvalidChatData, _) => diagnostic(
            Phase::ChatData,
            "INVALID_CHAT_DATA",
            "`chat_data` is too large or nested too deeply. Keep it within 64 KiB and 32 levels.",
        ),
        (ScriptErrorCode::MemoryLimit, _) => diagnostic(
            Phase::Limit,
            "MEMORY_LIMIT",
            "The script exceeded its memory limit. Work on smaller data.",
        ),
        (ScriptErrorCode::DepthLimit, _) => diagnostic(
            Phase::Limit,
            "DEPTH_LIMIT",
            "The script exceeded its nesting limit.",
        ),
        (ScriptErrorCode::DeadlineExceeded, _) => deadline_error(),
        (ScriptErrorCode::Cancelled, _) => diagnostic(
            Phase::Transport,
            "CANCELLED",
            "The script was cancelled before it finished.",
        ),
        (ScriptErrorCode::HistoryMismatch, _) => diagnostic(
            Phase::Transport,
            "HISTORY_MISMATCH",
            "The executor could not match the script's calls to the recorded answers. Check the receipts before running the block again.",
        ),
        (ScriptErrorCode::UnsupportedVersion, _) => diagnostic(
            Phase::Transport,
            "UNSUPPORTED_VERSION",
            "The executor does not know this script version. Update it.",
        ),
        (ScriptErrorCode::HostRefused, _) => diagnostic(
            Phase::Transport,
            "HOST_REFUSED",
            "An earlier call of the script was refused.",
        ),
        (ScriptErrorCode::HostUnknown, _) => diagnostic(
            Phase::Transport,
            "HOST_UNKNOWN",
            "The outcome of an earlier call is unknown. Inspect the receipts before any retry.",
        ),
    };
    if let (Some(id), Some(number)) = (library_id, line) {
        error.message = format!("{} Snippet {id}.py:{number}.", error.message);
    }
    error.line = line;
    error
}

#[cfg(test)]
mod tests;
