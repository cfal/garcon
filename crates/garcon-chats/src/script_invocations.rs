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
        ScriptErrorCode, ScriptObject, ScriptOutcome, ScriptProfile, ScriptReturn, ScriptStepReply,
        ScriptStepRequest, object_depth_is_valid, script_encoded_len, script_fits_encoded,
    },
    script_frame::ScriptFrameError,
    script_permissions::{ScriptPermissions, ScriptTurnProfile},
    script_result::{
        MAX_SCRIPT_DIAGNOSTIC_BYTES, SCRIPT_EFFECT_BYTES, ScriptEffect, ScriptEffectStatus,
        ScriptErrorPhase, ScriptPersistStatus, ScriptResultEnvelope, ScriptResultError,
    },
};
use garcon_interface::resources::{AgentResourceScope, ExecutorCallOptions, ExecutorResult};
use garcon_ledger::{contracts::TranscriptViewId, store::LedgerKey};
use tokio::time::{Instant, timeout_at};
use tokio_util::{sync::CancellationToken, task::TaskTracker};

use crate::{
    agent_command_usage::{
        ScriptFollowUpSuppression, ScriptQueueOutcome, ScriptStateFailure, ScriptUsage,
    },
    script_state::{ScriptStateError, ScriptStateStore},
};

const MAX_CHAT_REQUESTS: usize = 8;
const MAX_REQUESTS: usize = 128;
const INVOCATION_TIMEOUT: Duration = Duration::from_secs(20);
const STEP_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_FOLLOW_UPS: usize = 5;

#[derive(Debug, Default)]
pub struct ScriptReplyChain {
    replies: Cell<usize>,
    lifetime: CancellationToken,
}

impl ScriptReplyChain {
    pub fn reserve_follow_up(&self) -> bool {
        if self.lifetime.is_cancelled() || self.replies.get() >= MAX_FOLLOW_UPS {
            return false;
        }
        self.replies.set(self.replies.get() + 1);
        true
    }

    pub fn restart_budget(&self) {
        self.replies.set(0);
    }

    pub fn lifetime(&self) -> &CancellationToken {
        &self.lifetime
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScriptInvocationKind {
    Python,
    ChatId,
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
    pub kind: ScriptInvocationKind,
    pub profile: ScriptTurnProfile,
    pub policy_revision: String,
    pub permissions: ScriptPermissions,
}

#[derive(Debug, Clone)]
pub struct ScriptInvocation {
    pub origin: ScriptInvocationOrigin,
    pub ordinal: u64,
    pub at: String,
}

pub type ScriptDisclosureGuard = Rc<dyn Fn() -> bool>;

pub struct ScriptHostRequest<'a> {
    pub invocation: &'a ScriptInvocation,
    pub call: ScriptCall,
    pub index: u32,
    pub budget: &'a ScriptBudget,
    pub signal: &'a CancellationToken,
    pub prior_disclosure: ScriptDisclosureGuard,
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
    approval_deadline: Instant,
}

impl ScriptBudget {
    fn new(deadline: Instant) -> Self {
        Self {
            deadline: Cell::new(deadline),
            approval_deadline: deadline + Duration::from_secs(300),
        }
    }

    pub fn deadline(&self) -> Instant {
        self.deadline.get()
    }

    pub fn approval_deadline(&self) -> Instant {
        self.approval_deadline
    }

    pub fn exclude_approval_wait(&self, waited: Duration) {
        self.deadline
            .set((self.deadline.get() + waited).min(self.approval_deadline));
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
    after_result: Vec<Box<dyn FnOnce()>>,
}

impl HostEvidence {
    fn disclosed(&self) -> bool {
        self.disclosures.iter().all(|guard| guard())
    }
}

#[async_trait(?Send)]
pub trait ScriptInvocationPorts {
    fn is_current(&self, origin: &ScriptInvocationOrigin) -> bool;
    fn allows_chat_id(&self, origin: &ScriptInvocationOrigin) -> bool;
    fn allows_persist(&self, origin: &ScriptInvocationOrigin) -> bool;

    async fn call(&self, _request: ScriptHostRequest<'_>) -> ScriptHostOutcome {
        ScriptHostOutcome::disabled()
    }

    async fn disclose_chat_id(
        &self,
        invocation: &ScriptInvocation,
        signal: &CancellationToken,
    ) -> ExecutorResult<()>;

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
        disclosures: Vec<ScriptDisclosureGuard>,
        signal: &CancellationToken,
    ) -> ExecutorResult<()>;
}

struct Pending {
    invocation: ScriptInvocation,
    input: InvocationInput,
    enqueued_at: Instant,
}

enum InvocationInput {
    Script(Result<String, ScriptFrameError>),
    ChatId,
}

#[derive(Default)]
struct ChatFifo {
    pending: VecDeque<Pending>,
    active: Option<(String, CancellationToken)>,
}

pub struct ScriptInvocations {
    chats: RefCell<HashMap<String, ChatFifo>>,
    count: Cell<usize>,
    closed: Cell<bool>,
    tasks: TaskTracker,
    ports: Rc<dyn ScriptInvocationPorts>,
    persist: Option<Rc<ScriptStateStore>>,
    usage: Rc<ScriptUsage>,
}

impl ScriptInvocations {
    pub fn new(ports: Rc<dyn ScriptInvocationPorts>) -> Rc<Self> {
        Self::with_persist(ports, None)
    }

    pub fn with_persist(
        ports: Rc<dyn ScriptInvocationPorts>,
        persist: Option<Rc<ScriptStateStore>>,
    ) -> Rc<Self> {
        Self::with_usage(ports, persist, Rc::default())
    }

    pub fn with_usage(
        ports: Rc<dyn ScriptInvocationPorts>,
        persist: Option<Rc<ScriptStateStore>>,
        usage: Rc<ScriptUsage>,
    ) -> Rc<Self> {
        Rc::new(Self {
            chats: RefCell::default(),
            count: Cell::default(),
            closed: Cell::default(),
            tasks: TaskTracker::new(),
            ports,
            persist,
            usage,
        })
    }

    pub fn enqueue(
        self: &Rc<Self>,
        origin: &ScriptInvocationOrigin,
        ordinal: u64,
        at: &str,
        source: Result<&str, ScriptFrameError>,
    ) -> bool {
        let source = source.and_then(|value| {
            if value.len() > SCRIPT_MAX_SOURCE_BYTES {
                return Err(ScriptFrameError::TooLarge);
            }
            Ok(value.to_owned())
        });
        self.enqueue_input(origin, ordinal, at, InvocationInput::Script(source))
    }

    pub fn enqueue_chat_id(
        self: &Rc<Self>,
        origin: &ScriptInvocationOrigin,
        ordinal: u64,
        at: &str,
    ) -> bool {
        self.enqueue_input(origin, ordinal, at, InvocationInput::ChatId)
    }

    fn enqueue_input(
        self: &Rc<Self>,
        origin: &ScriptInvocationOrigin,
        ordinal: u64,
        at: &str,
        input: InvocationInput,
    ) -> bool {
        let kind = match &input {
            InvocationInput::Script(_) => ScriptInvocationKind::Python,
            InvocationInput::ChatId => ScriptInvocationKind::ChatId,
        };
        if kind != origin.kind
            || self.closed.get()
            || self.count.get() >= MAX_REQUESTS
            || !self.ports.is_current(origin)
        {
            self.usage
                .queue(kind, ScriptQueueOutcome::Refused, Duration::ZERO);
            return false;
        }
        let chat = origin.ledger_key.chat_id();
        let mut chats = self.chats.borrow_mut();
        let spawn = !chats.contains_key(chat);
        let fifo = chats.entry(chat.to_owned()).or_default();
        if fifo.pending.len() + usize::from(fifo.active.is_some()) >= MAX_CHAT_REQUESTS {
            self.usage
                .queue(kind, ScriptQueueOutcome::Refused, Duration::ZERO);
            return false;
        }
        let now = Instant::now();
        fifo.pending.push_back(Pending {
            invocation: ScriptInvocation {
                origin: origin.clone(),
                ordinal,
                at: at.to_owned(),
            },
            input,
            enqueued_at: now,
        });
        self.count.set(self.count.get() + 1);
        drop(chats);
        if spawn {
            let owner = self.clone();
            let chat = chat.to_owned();
            self.tasks
                .spawn_local(async move { owner.run_chat(&chat).await });
        }
        true
    }

    pub fn discard_source(&self, chat: &str) {
        self.discard(chat, None);
    }

    pub fn discard_run(&self, chat: &str, run: &str) {
        self.discard(chat, Some(run));
    }

    fn discard(&self, chat: &str, run: Option<&str>) {
        let mut chats = self.chats.borrow_mut();
        let Some(fifo) = chats.get_mut(chat) else {
            return;
        };
        let before = fifo.pending.len();
        fifo.pending.retain(|item| {
            let retain = run.is_some_and(|run| item.invocation.origin.run_id != run);
            if !retain {
                self.record_queue(item, ScriptQueueOutcome::Cancelled);
            }
            retain
        });
        self.count
            .set(self.count.get() - (before - fifo.pending.len()));
        if let Some((active, token)) = &fifo.active
            && run.is_none_or(|run| run == active)
        {
            token.cancel();
        }
    }

    pub fn shutdown(&self) {
        self.closed.set(true);
        let mut count = 0;
        for fifo in self.chats.borrow_mut().values_mut() {
            for item in fifo.pending.drain(..) {
                self.record_queue(&item, ScriptQueueOutcome::Cancelled);
            }
            if let Some((_, signal)) = &fifo.active {
                signal.cancel();
                count += 1;
            }
        }
        self.count.set(count);
        self.tasks.close();
        if let Some(persist) = &self.persist {
            persist.shutdown();
        }
    }

    pub async fn drain(&self) {
        self.tasks.wait().await;
        if let Some(persist) = &self.persist {
            persist.drain().await;
        }
    }

    async fn run_chat(&self, chat: &str) {
        loop {
            let (pending, signal) = {
                let mut chats = self.chats.borrow_mut();
                let Some(fifo) = chats.get_mut(chat) else {
                    return;
                };
                let Some(pending) = fifo.pending.pop_front() else {
                    chats.remove(chat);
                    return;
                };
                let signal = CancellationToken::new();
                fifo.active = Some((pending.invocation.origin.run_id.clone(), signal.clone()));
                (pending, signal)
            };
            let result = contain_future("chat.script", self.run_one(pending, &signal)).await;
            if !matches!(&result, Ok(Ok(()))) {
                signal.cancel();
            }
            let logger = create_logger("chat:script");
            match result {
                Ok(Ok(())) => {}
                Ok(Err(_)) => logger.warn("Script result could not be recorded or delivered."),
                Err(report) => report.log(&logger, "Script invocation stopped."),
            }
            if let Some(fifo) = self.chats.borrow_mut().get_mut(chat)
                && fifo.active.take().is_some()
            {
                self.count.set(self.count.get() - 1);
            }
        }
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
            invocation,
            input,
            enqueued_at,
        } = pending;
        let deadline = enqueued_at + INVOCATION_TIMEOUT;
        let origin = &invocation.origin;
        let current = || {
            !signal.is_cancelled()
                && !origin.lifetime.is_cancelled()
                && self.ports.is_current(origin)
        };
        let source = match input {
            InvocationInput::Script(source) => source,
            InvocationInput::ChatId => {
                let allowed = self.ports.allows_chat_id(origin);
                self.usage.operation(
                    origin.kind,
                    &ScriptCall::ChatId,
                    allowed.then_some(ScriptEffectStatus::Accepted),
                    !allowed,
                );
                if allowed {
                    return self.ports.disclose_chat_id(&invocation, signal).await;
                }
                return Ok(());
            }
        };
        let mut evidence = HostEvidence::default();
        let (mut result, persist) = match source.as_deref() {
            Ok(source) => {
                self.evaluate_with_persist(&invocation, source, signal, deadline, &mut evidence)
                    .await
            }
            Err(error) => (
                Err(diagnostic(
                    ScriptErrorPhase::Frame,
                    error.code(),
                    error.message(),
                )),
                ScriptPersistStatus::Unchanged,
            ),
        };
        if !current() {
            if !matches!(&result, Ok(ScriptReturn::Silent)) {
                self.usage.suppressed(
                    ScriptInvocationKind::Python,
                    ScriptFollowUpSuppression::Stale,
                );
            }
            return Ok(());
        }
        let view = origin.view_id.to_string();
        let ordinal = invocation.ordinal;
        if !evidence.disclosed() {
            result = Err(disclosure_revoked());
        }
        let result = match result {
            Ok(value) => ScriptResultEnvelope::success(view, ordinal, value, persist),
            Err(error) => ScriptResultEnvelope::failure(
                view,
                ordinal,
                error,
                if persist == ScriptPersistStatus::Committed {
                    ScriptPersistStatus::Unknown
                } else {
                    persist
                },
            ),
        }
        .with_effects(evidence.effects);
        let finished = self
            .ports
            .finish(&invocation, result, evidence.disclosures, signal)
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
            pending.invocation.origin.kind,
            outcome,
            pending.enqueued_at.elapsed(),
        );
    }

    async fn evaluate_with_persist(
        &self,
        invocation: &ScriptInvocation,
        source: &str,
        signal: &CancellationToken,
        deadline: Instant,
        evidence: &mut HostEvidence,
    ) -> (Result<ScriptReturn, ScriptResultError>, ScriptPersistStatus) {
        let origin = &invocation.origin;
        let budget = ScriptBudget::new(deadline);
        let Some(store) = self
            .persist
            .as_ref()
            .filter(|_| self.ports.allows_persist(origin))
        else {
            let evaluated = self
                .evaluate(invocation, source, signal, &budget, None, evidence)
                .await;
            return (
                evaluated.map(|(result, _)| result),
                ScriptPersistStatus::Unchanged,
            );
        };
        let state_error = |error: crate::script_state::ScriptStateError| {
            (
                Err(diagnostic(
                    ScriptErrorPhase::Persist,
                    error.code(),
                    &error.to_string(),
                )),
                error.persist_status(),
            )
        };
        if Instant::now() >= deadline {
            return (Err(deadline_error()), ScriptPersistStatus::Unchanged);
        }
        let snapshot = match store.load(&origin.ledger_key, &origin.view_id).await {
            Ok(snapshot) => snapshot,
            Err(error) => {
                self.usage.state_failure(ScriptStateFailure::Load);
                return state_error(error);
            }
        };
        let (value, Some(data)) = (match self
            .evaluate(
                invocation,
                source,
                signal,
                &budget,
                Some(snapshot.data.clone()),
                evidence,
            )
            .await
        {
            Ok(result) => result,
            Err(error) => return (Err(error), ScriptPersistStatus::Discarded),
        }) else {
            return (Err(invalid_reply()), ScriptPersistStatus::Discarded);
        };
        if !evidence.disclosed() {
            return (Err(disclosure_revoked()), ScriptPersistStatus::Discarded);
        }
        if data == snapshot.data {
            return (Ok(value), ScriptPersistStatus::Unchanged);
        }
        let deadline = budget.deadline();
        if Instant::now() >= deadline {
            return (Err(deadline_error()), ScriptPersistStatus::Discarded);
        }
        let guard = Rc::new({
            let signal = signal.clone();
            let ports = self.ports.clone();
            let origin = origin.clone();
            let disclosures = evidence.disclosures.clone();
            move || {
                !signal.is_cancelled()
                    && !origin.lifetime.is_cancelled()
                    && Instant::now() < deadline
                    && ports.is_current(&origin)
                    && disclosures.iter().all(|guard| guard())
            }
        });
        match store
            .commit(&origin.ledger_key, &origin.view_id, &snapshot, data, guard)
            .await
        {
            Ok(status) => (Ok(value), status),
            Err(error) => {
                let kind = match error {
                    ScriptStateError::Conflict => ScriptStateFailure::CommitConflict,
                    ScriptStateError::Unknown => ScriptStateFailure::CommitUnknown,
                    _ => ScriptStateFailure::CommitRefused,
                };
                self.usage.state_failure(kind);
                state_error(error)
            }
        }
    }

    async fn evaluate(
        &self,
        invocation: &ScriptInvocation,
        source: &str,
        signal: &CancellationToken,
        budget: &ScriptBudget,
        persist: Option<ScriptObject>,
        evidence: &mut HostEvidence,
    ) -> Result<(ScriptReturn, Option<ScriptObject>), ScriptResultError> {
        let origin = &invocation.origin;
        let persist_enabled = persist.is_some();
        let mut request = ScriptStepRequest {
            libraries: origin.libraries.as_deref().ok_or_else(|| diagnostic(
                ScriptErrorPhase::Compile,
                "PREAMBLE_UNAVAILABLE",
                "A selected script preamble is unavailable or conflicts with another selection. Review this chat's preambles.",
            ))?.to_vec(),
            version: SCRIPT_VERSION,
            source: source.to_owned(),
            profile: ScriptProfile::Interactive {
                persist,
                args: None,
            },
            answers: Vec::new(),
        };
        loop {
            let deadline = budget.deadline();
            if signal.is_cancelled()
                || origin.lifetime.is_cancelled()
                || !self.ports.is_current(origin)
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
            if Instant::now() >= deadline {
                return Err(deadline_error());
            }
            let too_large = || {
                diagnostic(
                    ScriptErrorPhase::Limit,
                    "SCRIPT_TOO_LARGE",
                    "The script request exceeds its size limit.",
                )
            };
            if !script_fits_encoded(&request.answers, SCRIPT_MAX_PREFIX_BYTES) {
                return Err(too_large());
            }
            let request_bytes =
                script_encoded_len(&request, SCRIPT_MAX_STEP_BYTES).ok_or_else(too_large)?;
            let step_deadline = deadline.min(Instant::now() + STEP_TIMEOUT);
            let timeout_ms = step_deadline
                .saturating_duration_since(Instant::now())
                .as_millis();
            if timeout_ms == 0 {
                return Err(deadline_error());
            }
            let step_signal = signal.child_token();
            let guard = step_signal.clone().drop_guard();
            let step = self.ports.step(
                origin,
                request.clone(),
                ExecutorCallOptions {
                    signal: Some(step_signal),
                    timeout_ms: Some(timeout_ms as f64),
                    dispatch_deadline: None,
                },
            );
            let began = Instant::now();
            let reply = tokio::select! {
                biased;
                () = signal.cancelled() => Err(diagnostic(ScriptErrorPhase::Transport, "CANCELLED", "The script was cancelled.")),
                () = origin.lifetime.cancelled() => Err(diagnostic(ScriptErrorPhase::Transport, "CANCELLED", "The script origin changed.")),
                result = timeout_at(step_deadline, step) => result.map_err(|_| deadline_error())
                    .and_then(|result| result
                        .map_err(|_| diagnostic(ScriptErrorPhase::Transport, "STEP_UNAVAILABLE", "The originating executor could not evaluate the script."))),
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
            match reply {
                ScriptStepReply::Need { index, call } => {
                    if index as usize != request.answers.len()
                        || (index as usize) >= SCRIPT_MAX_CALLS
                        || !call.is_valid()
                    {
                        return Err(invalid_reply());
                    }
                    let digest = call.digest().map_err(|_| invalid_reply())?;
                    let answer = match call {
                        ScriptCall::ChatId if self.ports.allows_chat_id(origin) => {
                            self.usage.operation(
                                ScriptInvocationKind::Python,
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
                                ScriptInvocationKind::Python,
                                &ScriptCall::ChatId,
                                Some(ScriptEffectStatus::Rejected),
                                true,
                            );
                            return Err(ScriptResultError {
                                call_index: Some(index),
                                function: Some("chat_id".into()),
                                ..diagnostic(
                                    ScriptErrorPhase::Host,
                                    "PERMISSION_DENIED",
                                    "Chat ID disclosure is disabled.",
                                )
                            });
                        }
                        other => {
                            if !script_fits_encoded(
                                &evidence.effects,
                                SCRIPT_EFFECT_BYTES - MAX_EFFECT_BYTES_PER_CALL - 1,
                            ) {
                                return Err(diagnostic(
                                    ScriptErrorPhase::Limit,
                                    "SCRIPT_EFFECTS_TOO_LARGE",
                                    "No room remains for another operation receipt.",
                                ));
                            }
                            let prior_disclosure = Rc::new({
                                let disclosures = evidence.disclosures.clone();
                                move || disclosures.iter().all(|guard| guard())
                            });
                            let outcome = self
                                .ports
                                .call(ScriptHostRequest {
                                    invocation,
                                    call: other,
                                    index,
                                    budget,
                                    signal,
                                    prior_disclosure,
                                })
                                .await;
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
                            outcome.answer?
                        }
                    };
                    request.answers.push(ScriptAnswer {
                        index,
                        call_digest: digest,
                        outcome: ScriptOutcome::Success(answer),
                    });
                    if !request.answers.last().is_some_and(|answer| {
                        script_fits_encoded(&answer.outcome, SCRIPT_MAX_VALUE_BYTES)
                    }) {
                        return Err(diagnostic(
                            ScriptErrorPhase::Limit,
                            "SCRIPT_ANSWER_TOO_LARGE",
                            "The host answer exceeds the script data limit.",
                        ));
                    }
                }
                ScriptStepReply::Done { result, persist } => {
                    if persist.is_some() != persist_enabled
                        || persist.as_ref().is_some_and(|data| {
                            !object_depth_is_valid(data)
                                || !script_fits_encoded(data, SCRIPT_MAX_VALUE_BYTES)
                        })
                    {
                        return Err(invalid_reply());
                    }
                    if let ScriptReturn::Value(value) = &result
                        && (!value.depth_is_valid(0)
                            || !script_fits_encoded(value, SCRIPT_MAX_VALUE_BYTES))
                    {
                        return Err(invalid_reply());
                    }
                    return Ok((result, persist));
                }
                ScriptStepReply::Failed {
                    code,
                    library_id,
                    line,
                    message,
                } => {
                    if !request.accepts_diagnostic_location(library_id.as_deref(), line)
                        || message.is_empty()
                        || message.len() > MAX_SCRIPT_DIAGNOSTIC_BYTES
                    {
                        return Err(invalid_reply());
                    }
                    return Err(step_failure(code, library_id.as_deref(), line));
                }
                ScriptStepReply::Emitted { .. } => {
                    return Err(invalid_reply());
                }
            }
        }
    }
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

fn deadline_error() -> ScriptResultError {
    diagnostic(
        ScriptErrorPhase::Limit,
        "DEADLINE_EXCEEDED",
        "The script exceeded its deadline.",
    )
}

fn step_failure(
    code: ScriptErrorCode,
    library_id: Option<&str>,
    line: Option<u32>,
) -> ScriptResultError {
    use ScriptErrorPhase::*;
    let (phase, message) = match code {
        ScriptErrorCode::Syntax => (Compile, "Python could not compile the script."),
        ScriptErrorCode::Runtime => (Runtime, "Python failed while running the script."),
        ScriptErrorCode::InvalidResult | ScriptErrorCode::ResultTooLarge => {
            (Result, "The return value is invalid or too large.")
        }
        ScriptErrorCode::MemoryLimit
        | ScriptErrorCode::DepthLimit
        | ScriptErrorCode::DeadlineExceeded => (Limit, "The script exceeded an evaluation limit."),
        _ => (Transport, "The executor did not complete the script."),
    };
    let code = serde_json::to_value(code)
        .ok()
        .and_then(|value| value.as_str().map(str::to_owned));
    let mut error = diagnostic(phase, code.as_deref().unwrap_or("STEP_FAILED"), message);
    if let (Some(id), Some(number)) = (library_id, line) {
        error.message = format!("{message} Preamble {id}.py:{number}.");
    }
    error.line = line;
    error
}

#[cfg(test)]
mod tests;
