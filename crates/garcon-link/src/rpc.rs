//! Ports `legacy/server/remote/transport/rpc.ts`.

use garcon_base::subscription::Subscription;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::error::Error;
use std::future::Future;
use std::rc::{Rc, Weak};
use std::time::Duration;

use futures::channel::oneshot;
use futures::future::LocalBoxFuture;
use garcon_base::domain_error::{DomainError, as_domain_error};
use garcon_base::errors::{SharedDiagnosticError, error_metadata};
use garcon_base::event_loop_stalls::ActivityTracker;
use garcon_base::executor_disconnect::{ExecutorSessionLostError, reconnect_timed_out};
use garcon_base::log::{Logger, ScopedLogger, create_logger};
use garcon_base::panic_containment::{contain_future, contain_sync, defer, test_fault};
use garcon_contract::error_codes::is_error_code;
use garcon_contract::git_error::{GitServiceError, is_git_service_error_code};
use garcon_contract::terminal::{
    TerminalStreamServerPayload, parse_terminal_stream_server_message,
};
use garcon_contract::terminal_error::TerminalError;
use garcon_interface::errors::{
    AgentCallError, AgentDeliveryOutcome, AgentIntegrationError, AgentIntegrationErrorCode,
    is_agent_integration_error_code,
};
use garcon_js::{
    is_safe_integer,
    json::{
        Opaque, as_number, contains_unpaired_surrogate_escape,
        parse_transcript_envelope_replacing_unpaired_surrogate_values,
    },
};
use indexmap::IndexMap;
use serde::Serialize;
use serde_json::{Value, json, value::RawValue};
use tokio::task::{JoinHandle, spawn_local};
use tokio::time::{Instant, sleep_until};
use tokio_util::sync::CancellationToken;

use crate::failure_reason::{
    Failure as ReportFailure, MALFORMED_DATA, failure_reason, is_parse_error,
};
use crate::limits::{BULK_CONTROL_BYTES, RPC_CALL_LIMIT, RPC_INSTALLATION_CALL_LIMIT};
use crate::message_session::SessionError;
use crate::rpc_admission::{RpcAdmission, RpcAdmissionBudgets, RpcAdmissionLease};
use crate::rpc_journal::{JournaledCall, RpcJournalOwner, RpcReplyJournal};
use crate::rpc_lane::{BulkConnectionControl, RpcLane, parse_bulk_control};
use crate::rpc_protocol::{
    ExecutorRpcRequest, OutstandingCall, OutstandingCallState, OutstandingCallStatus,
    ProducerAckFrame, ProducerAcknowledgement, ReplyAckFrame, RpcContinuity,
    SESSION_INSTALLATION_METHODS, rpc_continuity,
};
use crate::rpc_routing::{assert_rpc_lane, assert_rpc_reply_size, assert_rpc_request_size};
use crate::session_transport::SessionTransport;
use crate::terminal_protocol::{TerminalNotification, parse_terminal_notification};

pub const DEFAULT_RPC_TIMEOUT_MS: u64 = 120_000;
const REPLY_ACK_DELAY_MS: u64 = 250;
const REPLY_ACK_BATCH: usize = 1024;

pub type RpcResult = Result<Option<Opaque>, SessionError>;
pub type RpcReplyGuard = Rc<dyn Fn(usize) -> Result<(), SessionError>>;
pub type GuardRpcReply = Rc<dyn Fn(RpcReplyGuard)>;
pub type ObserveUndeliveredReply = Rc<dyn Fn(Rc<dyn Fn()>)>;
pub type RpcHandler = Rc<
    dyn Fn(
        Rc<ExecutorRpcRequest>,
        CancellationToken,
        GuardRpcReply,
        ObserveUndeliveredReply,
    ) -> LocalBoxFuture<'static, RpcResult>,
>;
pub type LateResultHandler =
    Rc<dyn Fn(Option<Opaque>) -> LocalBoxFuture<'static, Result<(), SessionError>>>;
pub type ProducerHandler = Rc<dyn Fn(RawProducerFrame<'_>) -> Result<(), SessionError>>;
pub type ProducerAckHandler = Rc<dyn Fn(Vec<ProducerAcknowledgement>) -> Result<(), SessionError>>;
pub type TerminalHandler = Rc<dyn Fn(TerminalNotification) -> Result<(), SessionError>>;
pub type TerminalDetachHandler =
    Rc<dyn Fn(Opaque) -> LocalBoxFuture<'static, Result<(), SessionError>>>;
pub type BulkControlHandler = Rc<dyn Fn(BulkConnectionControl) -> Result<(), SessionError>>;

pub struct RawProducerFrame<'a> {
    pub seq: u64,
    pub binding: Opaque,
    pub notification: Option<&'a str>,
    pub event: Option<&'a str>,
    pub wire_bytes: usize,
}

#[derive(Clone, Copy, Default)]
pub enum RpcTimeout {
    #[default]
    Default,
    None,
    Milliseconds(u64),
}

#[derive(Default)]
pub struct RpcCallOptions {
    pub timeout: RpcTimeout,
    pub signal: Option<CancellationToken>,
    pub dispatch_deadline: Option<Instant>,
    pub on_late_result: Option<LateResultHandler>,
    pub on_late_result_lost: Option<Rc<dyn Fn()>>,
}

const CANCELLED_AFTER_SEND: &str = "The request was cancelled after it was sent to the executor.";

#[derive(Default)]
pub struct ExecutorRpcContinuity {
    pub parked: Option<Rc<ParkedRpcCalls>>,
    pub journal: Option<Rc<RpcReplyJournal>>,
    pub admission: Option<Rc<RpcAdmissionBudgets>>,
    pub recovering: bool,
    pub activity: Option<Rc<ActivityTracker>>,
    pub new_id: Option<Rc<dyn Fn() -> String>>,
}

#[derive(Debug, thiserror::Error)]
#[error("{0}")]
struct ProtocolError(&'static str);

#[derive(Clone, Serialize)]
struct Failure {
    #[serde(skip_serializing_if = "Option::is_none")]
    domain: Option<&'static str>,
    code: &'static str,
    message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    status: Option<u16>,
    retryable: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    details: Option<Opaque>,
    #[serde(skip_serializing_if = "Option::is_none")]
    outcome: Option<&'static str>,
}

fn encode_failure(error: &(dyn Error + 'static)) -> Failure {
    let failure = |domain, code, message: String, status, retryable| Failure {
        domain,
        code,
        message,
        status,
        retryable,
        details: None,
        outcome: None,
    };
    if let Some(error) = error.downcast_ref::<GitServiceError>() {
        return failure(
            Some("git"),
            error.code.as_str(),
            error.message.clone(),
            Some(error.status),
            false,
        );
    }
    if let Some(error) = error.downcast_ref::<TerminalError>() {
        return failure(
            Some("terminal"),
            error.code.as_str(),
            error.message.clone(),
            Some(error.status),
            error.status >= 500,
        );
    }
    if let Some(error) = as_domain_error(error) {
        return failure(
            Some("executor"),
            error.code.as_str(),
            error.message.clone(),
            Some(error.status),
            error.retryable,
        );
    }
    let call = error.downcast_ref::<AgentCallError>();
    let lost = error.downcast_ref::<ExecutorSessionLostError>();
    let call = call.or(lost.map(|lost| &**lost));
    if let Some(agent) = call
        .map(|call| &**call)
        .or(error.downcast_ref::<AgentIntegrationError>())
    {
        return Failure {
            details: agent.details.clone(),
            outcome: call.map(|call| call.outcome.as_str()),
            ..failure(
                None,
                agent.code.as_str(),
                agent.message.clone(),
                None,
                agent.retryable,
            )
        };
    }
    let message = if is_parse_error(error) {
        MALFORMED_DATA.to_owned()
    } else {
        error.to_string()
    };
    failure(None, "PROVIDER_FAILURE", message, None, false)
}

fn decode_failure(value: &Value) -> Result<SessionError, SessionError> {
    let invalid = || protocol_error("Invalid RPC error");
    let message = value
        .get("message")
        .and_then(Value::as_str)
        .ok_or_else(invalid)?;
    let code = value
        .get("code")
        .filter(|code| code.is_string())
        .ok_or_else(invalid)?;
    let retryable = value
        .get("retryable")
        .and_then(Value::as_bool)
        .ok_or_else(invalid)?;
    let outcome = value
        .get("outcome")
        .map(|outcome| match outcome.as_str() {
            Some("unknown") => Ok(AgentDeliveryOutcome::Unknown),
            Some("not-dispatched") => Ok(AgentDeliveryOutcome::NotDispatched),
            Some("rejected") => Ok(AgentDeliveryOutcome::Rejected),
            _ => Err(invalid()),
        })
        .transpose()?;
    let status = || {
        value
            .get("status")
            .and_then(as_number)
            .filter(|status| status.fract() == 0.0 && (400.0..=599.0).contains(status))
            .map(|status| status as u16)
    };
    match value.get("domain").and_then(Value::as_str) {
        Some("executor") => {
            let invalid = || protocol_error("Invalid executor RPC error");
            Ok(Rc::new(DomainError::new(
                is_error_code(code).ok_or_else(invalid)?,
                message,
                status().ok_or_else(invalid)?,
                retryable,
            )))
        }
        Some("git") => {
            let code = is_git_service_error_code(code)
                .ok_or_else(|| protocol_error("Invalid Git RPC error"))?;
            Ok(Rc::new(GitServiceError::new(code, message)))
        }
        Some("terminal") => {
            let invalid = || protocol_error("Invalid terminal RPC error");
            let frame = parse_terminal_stream_server_message(&json!({
                "type": "terminal-error", "code": code, "message": message,
            }))
            .ok_or_else(invalid)?;
            let TerminalStreamServerPayload::TerminalError { code, .. } = frame.payload else {
                return Err(invalid());
            };
            Ok(Rc::new(TerminalError::with_status(
                code,
                message,
                status().ok_or_else(invalid)?,
            )))
        }
        _ if value.get("domain").is_some() => Err(protocol_error("Invalid provider RPC error")),
        _ => {
            let code = is_agent_integration_error_code(code)
                .ok_or_else(|| protocol_error("Invalid provider RPC error"))?;
            if let Some(outcome) = outcome {
                Ok(Rc::new(AgentCallError::with_code(outcome, message, code)))
            } else {
                let details = value.get("details").and_then(Value::as_object).cloned();
                Ok(Rc::new(AgentIntegrationError::new(
                    code, message, retryable, details,
                )))
            }
        }
    }
}

pub fn own_rpc_error(error: SessionError) -> Box<dyn Error> {
    // The public services expose owned errors. Preserve the classes consumers
    // inspect rather than replacing transport failures with their display text.
    if let Some(error) = error.downcast_ref::<ExecutorSessionLostError>() {
        return error.clone().into();
    }
    if let Some(error) = error.downcast_ref::<AgentCallError>() {
        return error.clone().into();
    }
    if let Some(error) = error.downcast_ref::<AgentIntegrationError>() {
        return error.clone().into();
    }
    if let Some(error) = error.downcast_ref::<GitServiceError>() {
        return error.clone().into();
    }
    if let Some(error) = error.downcast_ref::<TerminalError>() {
        return error.clone().into();
    }
    if let Some(error) = as_domain_error(error.as_ref()) {
        // The link's domain errors carry no cause; RPC does not transmit one.
        return DomainError {
            kind: error.kind.clone(),
            ..DomainError::new(
                error.code,
                error.message.clone(),
                error.status,
                error.retryable,
            )
        }
        .into();
    }
    let metadata = error_metadata(error.as_ref());
    Box::new(SharedDiagnosticError::new(Rc::clone(&error), metadata))
}

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "lowercase")]
enum ReplyFrame<'a> {
    Result {
        id: &'a str,
        #[serde(skip_serializing_if = "Option::is_none")]
        value: Option<Opaque>,
    },
    Error {
        id: &'a str,
        error: Failure,
    },
}

impl<'a> ReplyFrame<'a> {
    fn id(&self) -> &'a str {
        match self {
            Self::Result { id, .. } | Self::Error { id, .. } => id,
        }
    }
}

fn protocol_error(message: &'static str) -> SessionError {
    Rc::new(ProtocolError(message))
}

fn call_error(outcome: AgentDeliveryOutcome, message: &'static str) -> SessionError {
    Rc::new(AgentCallError::new(outcome, message))
}

fn unconfirmed_handler() -> SessionError {
    call_error(
        AgentDeliveryOutcome::Unknown,
        "Executor RPC handler failed; its outcome could not be confirmed",
    )
}

fn lost(outcome: AgentDeliveryOutcome, message: &'static str) -> SessionError {
    Rc::new(ExecutorSessionLostError::new(outcome, message))
}

fn serialize(frame: impl Serialize) -> Result<String, SessionError> {
    garcon_js::json::to_string(&frame).map_err(|error| Rc::new(error) as SessionError)
}

fn positive_sequence(value: &Value) -> Option<u64> {
    as_number(value)
        .filter(|seq| *seq >= 1.0 && is_safe_integer(*seq))
        .map(|seq| seq as u64)
}

fn undeliverable_reply(id: &str) -> Result<String, SessionError> {
    let error = AgentCallError::new(
        AgentDeliveryOutcome::Unknown,
        "The executor's reply could not be delivered, so the outcome is unknown.",
    );
    serialize(ReplyFrame::Error {
        id,
        error: encode_failure(&error),
    })
}

struct OutgoingCall {
    id: String,
    integration_id: String,
    method: String,
    request: Opaque,
    raw_request: Option<Box<RawValue>>,
    journaled: bool,
    options: RpcCallOptions,
    parked: Weak<ParkedRpcCalls>,
    rpc: RefCell<Option<Weak<ExecutorRpc>>>,
    location: RefCell<Option<(String, u64)>>,
    result: RefCell<Option<oneshot::Sender<RpcResult>>>,
    admission: RefCell<Option<RpcAdmissionLease>>,
    timer: RefCell<Option<JoinHandle<()>>>,
    expiry: RefCell<Option<JoinHandle<()>>>,
}

#[derive(Serialize)]
#[serde(untagged)]
enum OutgoingRequestBody<'a> {
    Parsed(&'a Opaque),
    Raw(&'a RawValue),
}

#[derive(Serialize)]
#[serde(rename = "request", rename_all = "camelCase", tag = "type")]
struct OutgoingRequestFrame<'a> {
    id: &'a str,
    seq: u64,
    integration_id: &'a str,
    method: &'a str,
    request: OutgoingRequestBody<'a>,
}

async fn await_reply(started: Result<oneshot::Receiver<RpcResult>, SessionError>) -> RpcResult {
    match started {
        Ok(receiver) => receiver.await.unwrap_or_else(|_| {
            Err(lost(
                AgentDeliveryOutcome::Unknown,
                "The connection to the executor dropped before it replied.",
            ))
        }),
        Err(error) => Err(error),
    }
}

impl OutgoingCall {
    fn disarm_expiry(&self) {
        if let Some(expiry) = self.expiry.borrow_mut().take() {
            expiry.abort();
        }
    }

    fn finish(&self, result: RpcResult) {
        self.cleanup();
        self.settle(result);
    }

    fn cleanup(&self) {
        if let Some(timer) = self.timer.borrow_mut().take() {
            timer.abort();
        }
        self.disarm_expiry();
        if let Some(lease) = self.admission.borrow_mut().take() {
            lease.release();
        }
    }

    fn settle(&self, result: RpcResult) {
        if let Some(sender) = self.result.borrow_mut().take() {
            let _ = sender.send(result);
        }
    }

    fn arm(self: &Rc<Self>, timeout: Option<u64>) {
        let deadline = timeout.map(|timeout| Instant::now() + Duration::from_millis(timeout));
        let signal = self.options.signal.clone();
        if deadline.is_none() && signal.is_none() {
            return;
        }
        let call = Rc::downgrade(self);
        *self.timer.borrow_mut() = Some(spawn_local(async move {
            let message = tokio::select! {
                biased;
                _ = async {
                    match deadline {
                        Some(deadline) => sleep_until(deadline).await,
                        None => std::future::pending().await,
                    }
                } => "The executor did not reply in time.",
                _ = async {
                    match signal {
                        Some(signal) => signal.cancelled().await,
                        None => std::future::pending().await,
                    }
                } => CANCELLED_AFTER_SEND,
            };
            if let Some(call) = call.upgrade() {
                call.cancel(message);
            }
        }));
    }

    fn expire(self: &Rc<Self>) {
        self.cancel("The executor did not reconnect in time, so the outcome is unknown.");
    }

    fn cancel(self: &Rc<Self>, message: &'static str) {
        let holder = self.rpc.borrow().as_ref().and_then(Weak::upgrade);
        if let Some(holder) = &holder {
            if !holder.remove_pending(self) {
                return;
            }
            if let Some(receive) = &self.options.on_late_result {
                holder.state.borrow_mut().late_results.insert(
                    self.id.clone(),
                    LateResult {
                        admission: self.admission.borrow_mut().take(),
                        receive: Rc::clone(receive),
                        lost: self.options.on_late_result_lost.clone(),
                    },
                );
            }
        } else if !self
            .parked
            .upgrade()
            .is_some_and(|parked| parked.release(self))
        {
            return;
        }
        self.finish(Err(call_error(AgentDeliveryOutcome::Unknown, message)));
        if let Some(holder) = holder.filter(|holder| !holder.retired()) {
            let _ = holder
                .transport
                .send(json!({"type": "cancel", "id": self.id}).to_string());
        }
    }
}

#[derive(Default)]
pub struct ParkedRpcCalls {
    pub admission: RpcAdmission,
    calls: RefCell<IndexMap<String, Rc<OutgoingCall>>>,
    closed: Cell<bool>,
}

impl ParkedRpcCalls {
    pub fn size(&self) -> usize {
        self.calls.borrow().len()
    }

    fn park(&self, call: Rc<OutgoingCall>) {
        *call.rpc.borrow_mut() = None;
        self.calls
            .borrow_mut()
            .insert(call.id.clone(), Rc::clone(&call));
        let mut expiry = call.expiry.borrow_mut();
        if let Some(deadline) = call.options.dispatch_deadline
            && expiry.is_none()
        {
            let call = Rc::downgrade(&call);
            *expiry = Some(spawn_local(async move {
                sleep_until(deadline).await;
                if let Some(call) = call.upgrade() {
                    call.expire();
                }
            }));
        }
        drop(expiry);
        if self.closed.get() {
            self.reject_all();
        }
    }

    fn release(&self, call: &OutgoingCall) -> bool {
        call.disarm_expiry();
        self.calls.borrow_mut().shift_remove(&call.id).is_some()
    }

    fn take(&self) -> impl Iterator<Item = Rc<OutgoingCall>> + use<> {
        std::mem::take(&mut *self.calls.borrow_mut()).into_values()
    }

    pub fn close(&self) {
        self.closed.set(true);
        self.reject_all();
    }

    pub fn reject_all(&self) {
        for call in self.take() {
            call.finish(Err(call_error(
                AgentDeliveryOutcome::Unknown,
                "The connection to the executor dropped before it replied.",
            )));
        }
    }
}

struct LateResult {
    admission: Option<RpcAdmissionLease>,
    receive: LateResultHandler,
    lost: Option<Rc<dyn Fn()>>,
}

impl LateResult {
    fn release(&self) {
        if let Some(lease) = &self.admission {
            lease.release();
        }
    }
}

struct IncomingCall {
    signal: CancellationToken,
    continuity: RpcContinuity,
}

struct State {
    pending: IndexMap<String, Rc<OutgoingCall>>,
    late_results: IndexMap<String, LateResult>,
    incoming: IndexMap<String, Rc<IncomingCall>>,
    sent: u64,
    received: u64,
    reply_acks: Vec<String>,
    reply_ack_timer: Option<JoinHandle<()>>,
    handler: Option<RpcHandler>,
    producer: Option<ProducerHandler>,
    producer_ack: Option<ProducerAckHandler>,
    terminal: Option<TerminalHandler>,
    terminal_detach: Option<TerminalDetachHandler>,
    retired: bool,
    incoming_open: bool,
    outgoing_open: bool,
    reconciled: bool,
    sent_reconcile: bool,
    installing: bool,
    incoming_installation: HashSet<(String, String)>,
    outgoing_installation: HashSet<(String, String)>,
    recovery_resends: HashSet<String>,
    bulk_control: Option<BulkControlHandler>,
    reconciliation_complete: Option<Rc<dyn Fn()>>,
}

impl State {
    fn new(recovering: bool) -> Self {
        Self {
            pending: IndexMap::new(),
            late_results: IndexMap::new(),
            incoming: IndexMap::new(),
            sent: 0,
            received: 0,
            reply_acks: Vec::new(),
            reply_ack_timer: None,
            handler: None,
            producer: None,
            producer_ack: None,
            terminal: None,
            terminal_detach: None,
            retired: false,
            incoming_open: !recovering,
            outgoing_open: !recovering,
            reconciled: false,
            sent_reconcile: false,
            installing: true,
            incoming_installation: HashSet::new(),
            outgoing_installation: HashSet::new(),
            recovery_resends: HashSet::new(),
            bulk_control: None,
            reconciliation_complete: None,
        }
    }
}

struct JournalOwner {
    rpc: Weak<ExecutorRpc>,
    lane: RpcLane,
    session: String,
}

impl RpcJournalOwner for JournalOwner {
    fn lane(&self) -> RpcLane {
        self.lane
    }

    fn session(&self) -> &str {
        &self.session
    }

    fn offer(&self, payload: &str) -> bool {
        self.rpc.upgrade().is_some_and(|rpc| {
            !rpc.retired()
                && rpc.transport.channel.can_admit(payload)
                && rpc.transport.send(payload.to_owned()).is_ok()
        })
    }
}

#[cfg(feature = "test-support")]
type TestBeforeCall = Rc<dyn Fn(&str, &RpcCallOptions)>;

pub struct ExecutorRpc {
    pub transport: Rc<SessionTransport>,
    parked: Option<Rc<ParkedRpcCalls>>,
    journal: Option<Rc<RpcReplyJournal>>,
    journal_owner: Rc<dyn RpcJournalOwner>,
    outgoing_admission: RpcAdmission,
    incoming_admission: RpcAdmission,
    new_id: Rc<dyn Fn() -> String>,
    activity: Option<Rc<ActivityTracker>>,
    log: ScopedLogger,
    #[cfg(test)]
    test_logger: RefCell<Option<Rc<dyn Logger>>>,
    message_subscription: RefCell<Option<Subscription>>,
    owned_subscriptions: RefCell<Vec<Subscription>>,
    state: RefCell<State>,
    #[cfg(feature = "test-support")]
    test_before_call: RefCell<Option<TestBeforeCall>>,
}

impl ExecutorRpc {
    pub fn new(transport: Rc<SessionTransport>, continuity: ExecutorRpcContinuity) -> Rc<Self> {
        let outgoing_admission = continuity
            .admission
            .as_ref()
            .map(|budgets| budgets.outgoing.clone())
            .or_else(|| {
                continuity
                    .parked
                    .as_ref()
                    .map(|parked| parked.admission.clone())
            })
            .unwrap_or_default();
        let incoming_admission = continuity
            .admission
            .as_ref()
            .map(|budgets| budgets.incoming.clone())
            .or_else(|| {
                continuity
                    .journal
                    .as_ref()
                    .map(|journal| journal.admission.clone())
            })
            .unwrap_or_default();
        let rpc = Rc::new_cyclic(|rpc| Self {
            journal_owner: Rc::new(JournalOwner {
                rpc: Weak::clone(rpc),
                lane: transport.lane,
                session: transport.id.clone(),
            }),
            transport,
            parked: continuity.parked,
            journal: continuity.journal,
            outgoing_admission,
            incoming_admission,
            new_id: continuity
                .new_id
                .unwrap_or_else(|| Rc::new(|| uuid::Uuid::new_v4().to_string())),
            activity: continuity.activity,
            log: create_logger("executor-rpc"),
            #[cfg(test)]
            test_logger: RefCell::default(),
            message_subscription: RefCell::default(),
            owned_subscriptions: RefCell::default(),
            state: RefCell::new(State::new(continuity.recovering)),
            #[cfg(feature = "test-support")]
            test_before_call: RefCell::default(),
        });
        let weak = Rc::downgrade(&rpc);
        let unsubscribe = rpc
            .transport
            .on_message(Rc::new(move |body| match weak.upgrade() {
                Some(rpc) => rpc.receive(body),
                None => Ok(()),
            }));
        rpc.message_subscription.replace(Some(unsubscribe));
        let weak = Rc::downgrade(&rpc);
        let failure = rpc.transport.on_failure(Rc::new(move |_| {
            if let Some(rpc) = weak.upgrade() {
                rpc.retire_unknown();
            }
        }));
        rpc.retain_subscription(failure);
        rpc
    }

    pub fn retain_subscription(&self, subscription: Subscription) {
        self.owned_subscriptions.borrow_mut().push(subscription);
    }

    fn retired(&self) -> bool {
        self.state.borrow().retired
    }

    pub fn retire_unknown(&self) {
        let (pending, incoming, late) = {
            let mut state = self.state.borrow_mut();
            if state.retired {
                return;
            }
            state.retired = true;
            state.bulk_control = None;
            state.reconciliation_complete = None;
            state.recovery_resends.clear();
            state.handler = None;
            state.producer = None;
            state.producer_ack = None;
            state.terminal = None;
            state.terminal_detach = None;
            if let Some(timer) = state.reply_ack_timer.take() {
                timer.abort();
            }
            state.reply_acks.clear();
            (
                std::mem::take(&mut state.pending),
                std::mem::take(&mut state.incoming),
                std::mem::take(&mut state.late_results),
            )
        };
        drop(self.message_subscription.take());
        for call in pending.into_values() {
            if call.journaled
                && let Some(parked) = &self.parked
            {
                parked.park(call);
                continue;
            }
            call.finish(Err(lost(
                AgentDeliveryOutcome::Unknown,
                "The connection to the executor dropped before it replied.",
            )));
        }
        for call in incoming.into_values() {
            if call.continuity == RpcContinuity::Session {
                call.signal.cancel();
            }
        }
        if let Some(journal) = &self.journal {
            journal.owner_lost(&self.journal_owner);
        }
        for late in late.into_values() {
            late.release();
            if let Some(lost) = late.lost {
                lost();
            }
        }
    }

    pub fn handle(&self, handler: RpcHandler) {
        self.state.borrow_mut().handler = Some(handler);
    }

    pub fn reconciled(&self) -> bool {
        self.state.borrow().reconciled
    }

    pub fn active(&self) -> bool {
        let state = self.state.borrow();
        !state.retired && state.outgoing_open && self.transport.connected()
    }

    pub fn set_bulk_control_handler(&self, handler: BulkControlHandler) {
        self.state.borrow_mut().bulk_control = Some(handler);
    }

    pub fn set_reconciled_handler(&self, handler: Rc<dyn Fn()>) {
        self.state.borrow_mut().reconciliation_complete = Some(handler);
    }

    pub fn activate_incoming(&self) {
        let mut state = self.state.borrow_mut();
        state.incoming_open = true;
        state.recovery_resends.clear();
    }

    pub fn activate(&self) {
        self.activate_incoming();
        let mut state = self.state.borrow_mut();
        state.outgoing_open = true;
        state.installing = false;
    }

    pub fn set_producer_handler(&self, handler: ProducerHandler) {
        self.state.borrow_mut().producer = Some(handler);
    }

    pub fn set_terminal_handler(&self, handler: TerminalHandler) {
        self.state.borrow_mut().terminal = Some(handler);
    }

    pub fn publish_terminal(&self, frame: &TerminalNotification) -> bool {
        !self.retired() && serialize(frame).is_ok_and(|wire| self.transport.channel.try_send(wire))
    }

    pub fn publish_terminal_control(&self, frame: &TerminalNotification) {
        if !self.retired()
            && self.transport.connected()
            && let Ok(wire) = serialize(frame)
        {
            let _ = self.transport.send(wire);
        }
    }

    pub fn set_terminal_detach_handler(&self, handler: TerminalDetachHandler) {
        self.state.borrow_mut().terminal_detach = Some(handler);
    }

    pub fn detach_terminal(&self, request: Opaque) -> Result<(), SessionError> {
        if !self.retired() && self.transport.connected() {
            #[derive(Serialize)]
            #[serde(tag = "type", rename = "terminal-detach")]
            struct Detach {
                request: Opaque,
            }
            self.transport.send(serialize(Detach { request })?)?;
        }
        Ok(())
    }

    pub fn offer_producer(&self, payload: String) -> bool {
        !self.retired() && self.transport.channel.offer(payload)
    }

    pub fn set_producer_ack_handler(&self, handler: ProducerAckHandler) {
        self.state.borrow_mut().producer_ack = Some(handler);
    }

    pub fn acknowledge_producers(&self, acknowledgements: Vec<ProducerAcknowledgement>) {
        if !self.retired()
            && self.transport.connected()
            && !acknowledgements.is_empty()
            && let Ok(wire) = serialize(ProducerAckFrame { acknowledgements })
        {
            let _ = self.transport.send(wire);
        }
    }

    pub fn call(
        self: &Rc<Self>,
        integration_id: &str,
        method: &str,
        request: Opaque,
        options: RpcCallOptions,
    ) -> impl Future<Output = RpcResult> + use<> {
        await_reply(self.start_call(integration_id, method, request, None, options))
    }

    /// Sends a launch without normalizing escapes in its prompt.
    pub fn call_launch(
        self: &Rc<Self>,
        integration_id: &str,
        method: &str,
        request: Opaque,
        raw: Option<Box<RawValue>>,
        options: RpcCallOptions,
    ) -> impl Future<Output = RpcResult> + use<> {
        let started = if raw.is_some() && !matches!(method, "execution.start" | "execution.resume")
        {
            Err(protocol_error(
                "Only execution start and resume preserve raw prompts",
            ))
        } else {
            self.start_call(integration_id, method, request, raw, options)
        };
        await_reply(started)
    }

    #[cfg(feature = "test-support")]
    pub fn set_test_before_call(&self, hook: TestBeforeCall) {
        self.test_before_call.replace(Some(hook));
    }

    #[cfg(feature = "test-support")]
    pub fn wrap_test_handler(&self, wrap: impl FnOnce(RpcHandler) -> RpcHandler) {
        let handler = self
            .state
            .borrow_mut()
            .handler
            .take()
            .expect("installed RPC handler");
        self.handle(wrap(handler));
    }

    /// Sends a reverse CLI request without normalizing away its body escapes.
    pub fn call_controller_cli_raw(
        self: &Rc<Self>,
        raw_request: Box<RawValue>,
        options: RpcCallOptions,
    ) -> impl Future<Output = RpcResult> + use<> {
        let request = garcon_js::json::from_str_in_transcript_envelope(raw_request.get())
            .map_err(|_| Rc::new(crate::cli_protocol::invalid()) as SessionError);
        await_reply(request.and_then(|request| {
            self.start_call(
                "",
                "controllerCli.request",
                request,
                Some(raw_request),
                options,
            )
        }))
    }

    fn start_call(
        self: &Rc<Self>,
        integration_id: &str,
        method: &str,
        request: Opaque,
        raw_request: Option<Box<RawValue>>,
        options: RpcCallOptions,
    ) -> Result<oneshot::Receiver<RpcResult>, SessionError> {
        use AgentDeliveryOutcome::NotDispatched;
        #[cfg(feature = "test-support")]
        {
            let hook = self.test_before_call.borrow().clone();
            if let Some(hook) = hook {
                hook(method, &options);
            }
        }
        let timeout = match options.timeout {
            RpcTimeout::Default => Some(DEFAULT_RPC_TIMEOUT_MS),
            RpcTimeout::None => None,
            RpcTimeout::Milliseconds(timeout) if (1..=i32::MAX as u64).contains(&timeout) => {
                Some(timeout)
            }
            RpcTimeout::Milliseconds(_) => {
                return Err(call_error(NotDispatched, "Invalid executor deadline"));
            }
        };
        if options
            .signal
            .as_ref()
            .is_some_and(CancellationToken::is_cancelled)
        {
            return Err(call_error(NotDispatched, "Executor is unavailable"));
        }
        if self.retired() || !self.transport.connected() {
            return Err(lost(NotDispatched, "Executor is unavailable"));
        }
        assert_rpc_lane(method, &request, self.transport.lane).map_err(SessionError::from)?;
        {
            let mut state = self.state.borrow_mut();
            if !state.outgoing_open && method != "calls.reconcile" {
                return Err(call_error(
                    NotDispatched,
                    "Executor bulk connection is recovering",
                ));
            }
            if method == "calls.reconcile" {
                if state.sent_reconcile {
                    return Err(call_error(
                        NotDispatched,
                        "Session reconciliation already started",
                    ));
                }
                state.sent_reconcile = true;
            }
        }
        let admission = self.admit_call(Direction::Outgoing, method, integration_id)?;
        let (sender, receiver) = oneshot::channel();
        let call = Rc::new(OutgoingCall {
            id: (self.new_id)(),
            integration_id: integration_id.to_owned(),
            method: method.to_owned(),
            request,
            raw_request,
            journaled: self.parked.is_some() && rpc_continuity(method) == RpcContinuity::Journaled,
            options,
            parked: self.parked.as_ref().map_or_else(Weak::new, Rc::downgrade),
            rpc: RefCell::default(),
            location: RefCell::default(),
            result: RefCell::new(Some(sender)),
            admission: RefCell::new(admission),
            timer: RefCell::default(),
            expiry: RefCell::default(),
        });
        call.arm(timeout);
        if let Err(error) = self.dispatch(&call) {
            call.finish(Err(Rc::clone(&error)));
            return Err(error);
        }
        Ok(receiver)
    }

    pub async fn reconcile_parked(self: &Rc<Self>) -> Result<(), SessionError> {
        let calls: Vec<_> = self
            .parked
            .as_ref()
            .map(|parked| parked.take().collect())
            .unwrap_or_default();
        let outstanding: Vec<_> = calls
            .iter()
            .filter_map(|call| {
                call.location
                    .borrow()
                    .as_ref()
                    .map(|(session, seq)| OutstandingCall {
                        id: call.id.clone(),
                        session: session.clone(),
                        seq: *seq,
                    })
            })
            .collect();
        let reconciling = self.call(
            "",
            "calls.reconcile",
            Opaque::from_value(json!({ "calls": outstanding })),
            RpcCallOptions::default(),
        );
        for call in &calls {
            if self.retired() {
                if let Some(parked) = &self.parked {
                    parked.park(Rc::clone(call));
                }
            } else {
                self.adopt(call);
            }
        }
        let reply = reconciling.await?;
        let states = reconciled_states(reply.as_ref().and_then(|reply| reply.get("states")))?;
        for call in calls {
            if !self.is_pending(&call) {
                continue;
            }
            let overdue = call
                .options
                .dispatch_deadline
                .is_some_and(|deadline| Instant::now() >= deadline);
            match states.get(&call.id) {
                Some(OutstandingCallStatus::Pending) if overdue => call.expire(),
                Some(OutstandingCallStatus::Pending) => call.disarm_expiry(),
                Some(OutstandingCallStatus::NotReceived) if overdue => {
                    self.remove_pending(&call);
                    call.finish(Err(Rc::new(reconnect_timed_out())));
                }
                Some(OutstandingCallStatus::NotReceived) => {
                    call.disarm_expiry();
                    if let Err(error) = self.dispatch(&call)
                        && self.remove_pending(&call)
                    {
                        call.finish(Err(error));
                    }
                }
                _ => {
                    self.remove_pending(&call);
                    call.finish(Err(lost(
                        AgentDeliveryOutcome::Unknown,
                        "The executor no longer holds the reply to this request.",
                    )));
                }
            }
        }
        Ok(())
    }

    fn adopt(self: &Rc<Self>, call: &Rc<OutgoingCall>) {
        *call.rpc.borrow_mut() = Some(Rc::downgrade(self));
        self.state
            .borrow_mut()
            .pending
            .insert(call.id.clone(), Rc::clone(call));
    }

    fn is_pending(&self, call: &Rc<OutgoingCall>) -> bool {
        self.state
            .borrow()
            .pending
            .get(&call.id)
            .is_some_and(|current| Rc::ptr_eq(current, call))
    }

    fn remove_pending(&self, call: &Rc<OutgoingCall>) -> bool {
        if !self.is_pending(call) {
            return false;
        }
        self.state.borrow_mut().pending.shift_remove(&call.id);
        true
    }

    fn dispatch(self: &Rc<Self>, call: &Rc<OutgoingCall>) -> Result<(), SessionError> {
        let seq = self.state.borrow().sent + 1;
        let payload = serialize(OutgoingRequestFrame {
            id: &call.id,
            seq,
            integration_id: &call.integration_id,
            method: &call.method,
            request: call.raw_request.as_deref().map_or(
                OutgoingRequestBody::Parsed(&call.request),
                OutgoingRequestBody::Raw,
            ),
        })?;
        assert_rpc_request_size(&call.method, self.transport.lane, payload.len())
            .map_err(SessionError::from)?;
        if !self.transport.channel.fits_frame(&payload) {
            return Err(call_error(
                AgentDeliveryOutcome::NotDispatched,
                "The request is too large to send to the executor.",
            ));
        }
        if !self.transport.channel.can_admit(&payload) {
            return Err(Rc::new(AgentCallError::with_code(
                AgentDeliveryOutcome::NotDispatched,
                "The connection to the executor is backed up. Try again shortly.",
                AgentIntegrationErrorCode::EXECUTOR_BUSY,
            )));
        }
        self.state.borrow_mut().sent = seq;
        *call.location.borrow_mut() = Some((self.transport.id.clone(), seq));
        self.adopt(call);
        if self.transport.send(payload).is_err() && self.remove_pending(call) {
            call.finish(Err(lost(
                AgentDeliveryOutcome::Unknown,
                "The connection to the executor dropped while the request was being sent.",
            )));
        }
        Ok(())
    }

    fn admit_call(
        &self,
        direction: Direction,
        method: &str,
        integration_id: &str,
    ) -> Result<Option<RpcAdmissionLease>, SessionError> {
        if method == "calls.reconcile" {
            return Ok(None);
        }
        let mut state = self.state.borrow_mut();
        if state.installing
            && self.transport.lane == RpcLane::Primary
            && SESSION_INSTALLATION_METHODS.contains(&method)
        {
            let seen = match direction {
                Direction::Incoming => &mut state.incoming_installation,
                Direction::Outgoing => &mut state.outgoing_installation,
            };
            if seen.len() < RPC_INSTALLATION_CALL_LIMIT
                && seen.insert((method.to_owned(), integration_id.to_owned()))
            {
                return Ok(None);
            }
        }
        let admission = match direction {
            Direction::Incoming => &self.incoming_admission,
            Direction::Outgoing => &self.outgoing_admission,
        };
        admission
            .acquire(self.transport.lane)
            .map(Some)
            .map_err(|error| Rc::new(*error) as SessionError)
    }

    fn receive(self: &Rc<Self>, payload: &str) -> Result<(), SessionError> {
        if self.retired() {
            return Ok(());
        }
        if let Some(result) = self.receive_producer(payload) {
            return result;
        }
        let frame: Opaque = garcon_js::json::from_str_in_transcript_envelope(payload)
            .map_err(|_| protocol_error("Malformed executor RPC frame"))?;
        let kind = frame
            .get("type")
            .and_then(Value::as_str)
            .ok_or_else(|| protocol_error("Invalid executor RPC frame"))?;
        if kind.starts_with("bulk-") {
            let handler = self.state.borrow().bulk_control.clone();
            let handler = handler
                .filter(|_| {
                    self.transport.lane == RpcLane::Primary && payload.len() <= BULK_CONTROL_BYTES
                })
                .ok_or_else(|| protocol_error("Unexpected bulk connection control"))?;
            let control =
                parse_bulk_control(&frame).map_err(|error| Rc::new(error) as SessionError)?;
            return handler(control);
        }
        if self.transport.lane == RpcLane::Bulk
            && matches!(
                kind,
                "terminal" | "terminal-detach" | "producer" | "producer-ack"
            )
        {
            return Err(protocol_error("Primary notification on the bulk lane"));
        }
        match kind {
            "terminal" => {
                let handler = self.state.borrow().terminal.clone();
                if let Some(handler) = handler {
                    let notification = parse_terminal_notification(&frame)
                        .map_err(|error| Rc::new(error) as SessionError)?;
                    handler(notification)?;
                }
                return Ok(());
            }
            "terminal-detach" => {
                let handler = self.state.borrow().terminal_detach.clone();
                let rpc = Rc::clone(self);
                spawn_local(async move {
                    if !rpc.retired()
                        && let Some(handler) = handler
                    {
                        let _ = handler(opaque_field(&frame, "request")).await;
                    }
                });
                return Ok(());
            }
            "producer-ack" => {
                let acknowledgements = parse_producer_ack(&frame)
                    .ok_or_else(|| protocol_error("Invalid producer acknowledgement"))?;
                let handler = self.state.borrow().producer_ack.clone();
                return match handler {
                    Some(handler) => handler(acknowledgements),
                    None => Ok(()),
                };
            }
            "reply-ack" => {
                let invalid = || protocol_error("Invalid reply acknowledgement");
                let ids: Vec<_> = frame
                    .get("ids")
                    .and_then(Value::as_array)
                    .ok_or_else(invalid)?
                    .iter()
                    .map(|id| id.as_str().map(str::to_owned).ok_or_else(invalid))
                    .collect::<Result<_, _>>()?;
                if let Some(journal) = &self.journal {
                    journal.acknowledge(&self.journal_owner, &ids);
                }
                return Ok(());
            }
            _ => {}
        }
        let id = frame
            .get("id")
            .and_then(Value::as_str)
            .ok_or_else(|| protocol_error("RPC request ID is required"))?;
        match kind {
            "result" | "error" => self.receive_reply(id, kind, &frame, payload.len()),
            "cancel" => {
                let incoming = self.state.borrow().incoming.get(id).cloned();
                if let Some(incoming) = incoming {
                    incoming.signal.cancel();
                } else if let Some(journal) = &self.journal {
                    journal.cancel(&self.journal_owner, id);
                }
                Ok(())
            }
            "request" => {
                let invalid = || protocol_error("Invalid executor RPC request");
                let integration_id = frame
                    .get("integrationId")
                    .and_then(Value::as_str)
                    .ok_or_else(invalid)?;
                let method = frame
                    .get("method")
                    .and_then(Value::as_str)
                    .ok_or_else(invalid)?;
                let seq = frame
                    .get("seq")
                    .and_then(positive_sequence)
                    .ok_or_else(|| protocol_error("Invalid RPC request sequence"))?;
                self.receive_request(
                    ExecutorRpcRequest {
                        id: id.to_owned(),
                        seq,
                        integration_id: integration_id.to_owned(),
                        method: method.to_owned(),
                        request: opaque_field(&frame, "request"),
                        prompt_had_unpaired_surrogate: prompt_had_unpaired_surrogate(
                            method, payload, &frame,
                        ),
                        controller_cli_raw_body: None,
                    },
                    payload,
                )
            }
            _ => Err(protocol_error("Invalid executor RPC request")),
        }
    }

    fn receive_producer(&self, payload: &str) -> Option<Result<(), SessionError>> {
        let read = garcon_js::json::with_raw_transcript_envelope(payload, |normalized| {
            let fields = raw_object(normalized)?;
            if raw_string(fields.get("type").copied())?.as_deref() != Some("producer") {
                return Ok(None);
            }
            garcon_js::json::validate_transcript_envelope(normalized)?;
            let seq = fields
                .get("seq")
                .filter(|value| matches!(value.get().as_bytes().first(), Some(b'-' | b'0'..=b'9')))
                .map(|value| {
                    garcon_js::json::from_raw_str_in_transcript_envelope::<Value>(value.get())
                })
                .transpose()?
                .as_ref()
                .and_then(positive_sequence);
            let notification = fields.get("notification").map(|value| value.get());
            let fields = notification
                .map(raw_object)
                .transpose()?
                .unwrap_or_default();
            let binding = fields
                .get("binding")
                .map(|value| garcon_js::json::from_str_in_transcript_envelope(value.get()))
                .transpose()?
                .unwrap_or_default();
            let event = fields.get("event").map(|value| value.get());
            let fields = event.map(raw_object).transpose()?.unwrap_or_default();
            let commits_transcript = matches!(
                raw_string(fields.get("type").copied())?.as_deref(),
                Some("rows" | "run-ended")
            );
            let original = |token: &str| {
                let start = token.as_ptr() as usize - normalized.as_ptr() as usize;
                &payload[start..start + token.len()]
            };
            Ok(Some((
                seq,
                binding,
                notification.map(original),
                event.map(original),
                commits_transcript,
            )))
        });
        match read {
            Err(_) => Some(Err(protocol_error("Malformed executor RPC frame"))),
            Ok(None) => None,
            Ok(Some((seq, binding, notification, event, commits_transcript))) => Some((|| {
                if self.transport.lane == RpcLane::Bulk {
                    return Err(protocol_error("Primary notification on the bulk lane"));
                }
                let handler = self
                    .state
                    .borrow()
                    .producer
                    .clone()
                    .ok_or_else(|| protocol_error("Producer receiver is not installed"))?;
                let seq = seq.ok_or_else(|| protocol_error("Invalid producer sequence"))?;
                handler(RawProducerFrame {
                    seq,
                    binding,
                    notification,
                    event,
                    wire_bytes: payload.len(),
                })?;
                if commits_transcript {
                    self.transport.defer_after_producer_message();
                }
                Ok(())
            })(
            )),
        }
    }

    fn receive_reply(
        self: &Rc<Self>,
        id: &str,
        kind: &str,
        frame: &Value,
        bytes: usize,
    ) -> Result<(), SessionError> {
        let call = self.state.borrow().pending.get(id).cloned();
        // The original's abort listener settles a call as its signal aborts, so a reply that was
        // already waiting on the socket never wins over a cancellation that came first.
        let call = match call {
            Some(call)
                if call
                    .options
                    .signal
                    .as_ref()
                    .is_some_and(CancellationToken::is_cancelled) =>
            {
                call.cancel(CANCELLED_AFTER_SEND);
                None
            }
            call => call,
        };
        let Some(call) = call else {
            self.receive_late_reply(id, kind, frame);
            return Ok(());
        };
        let failure = if kind == "error" {
            Some(decode_failure(&frame["error"])?)
        } else {
            None
        };
        let failure =
            assert_rpc_reply_size(&call.method, &call.request, self.transport.lane, bytes)
                .err()
                .map(SessionError::from)
                .or(failure);
        self.remove_pending(&call);
        call.cleanup();
        if rpc_continuity(&call.method) == RpcContinuity::Journaled {
            self.acknowledge_reply(id.to_owned());
        }
        match failure {
            Some(error) => call.settle(Err(error)),
            None => call.settle(Ok(frame.get("value").map(Opaque::from_ref))),
        }
        Ok(())
    }

    /// Hands a reply that no longer has a waiting call to its retained late-result handler.
    fn receive_late_reply(self: &Rc<Self>, id: &str, kind: &str, frame: &Value) {
        let late = self.state.borrow_mut().late_results.shift_remove(id);
        if let Some(late) = late {
            late.release();
            if kind == "result" {
                let result = frame.get("value").map(Opaque::from_ref);
                let rpc = Rc::clone(self);
                spawn_local(async move {
                    if rpc.retired() {
                        if let Some(lost) = late.lost {
                            lost();
                        }
                    } else if let Err(error) = (late.receive)(result).await {
                        rpc.log.warn(&format!(
                            "Failed to clean up a cancelled executor call: {}",
                            failure_reason(ReportFailure::Error(error.as_ref()))
                        ));
                    }
                });
            }
        }
    }

    fn receive_request(
        self: &Rc<Self>,
        mut frame: ExecutorRpcRequest,
        raw: &str,
    ) -> Result<(), SessionError> {
        let received = {
            let mut state = self.state.borrow_mut();
            state.received = state.received.max(frame.seq);
            state.received
        };
        if let Some(journal) = &self.journal {
            journal
                .received(self.journal_owner.as_ref(), received)
                .map_err(|error| Rc::new(error) as SessionError)?;
        }
        if self.state.borrow().incoming.contains_key(&frame.id)
            || self
                .journal
                .as_ref()
                .is_some_and(|journal| journal.has(&frame.id))
        {
            return Err(protocol_error("Duplicate RPC request ID"));
        }
        if let Err(error) = assert_rpc_lane(&frame.method, &frame.request, self.transport.lane)
            .and_then(|()| assert_rpc_request_size(&frame.method, self.transport.lane, raw.len()))
        {
            return self.reject_request(&frame.id, error.as_ref());
        }
        if frame.method == "calls.reconcile" {
            return self.reconcile(&frame);
        }
        let continuity = rpc_continuity(&frame.method);
        let allowed = {
            let mut state = self.state.borrow_mut();
            state.incoming_open
                || (state.recovery_resends.remove(&frame.id)
                    && continuity == RpcContinuity::Journaled)
        };
        if !allowed {
            return self.reject_request(
                &frame.id,
                &AgentCallError::new(
                    AgentDeliveryOutcome::NotDispatched,
                    "Executor bulk connection is recovering",
                ),
            );
        }
        let admission =
            match self.admit_call(Direction::Incoming, &frame.method, &frame.integration_id) {
                Ok(admission) => admission,
                Err(error) => return self.reject_request(&frame.id, error.as_ref()),
            };
        if frame.method == "controllerCli.request"
            && frame.request["http"]["body"].is_object()
            && contains_unpaired_surrogate_escape(raw.as_bytes())
        {
            let Some(body) = controller_cli_body_token(raw) else {
                return self.reject_request(&frame.id, &crate::cli_protocol::invalid());
            };
            if contains_unpaired_surrogate_escape(body.as_bytes()) {
                frame.controller_cli_raw_body = Some(body.into());
            }
        }
        let frame = Rc::new(frame);
        if continuity == RpcContinuity::Journaled
            && let Some(journal) = &self.journal
        {
            let call = journal.begin(Rc::clone(&self.journal_owner), frame.id.clone());
            self.run_journaled(frame, call, Rc::clone(journal), admission);
            return Ok(());
        }
        self.run_incoming(frame, continuity, admission);
        Ok(())
    }

    fn reject_request(&self, id: &str, error: &(dyn Error + 'static)) -> Result<(), SessionError> {
        self.reply(
            ReplyFrame::Error {
                id,
                error: encode_failure(error),
            },
            None,
            None,
        )
        .map(|_| ())
    }

    fn run_incoming(
        self: &Rc<Self>,
        frame: Rc<ExecutorRpcRequest>,
        continuity: RpcContinuity,
        admission: Option<RpcAdmissionLease>,
    ) {
        let call = Rc::new(IncomingCall {
            signal: CancellationToken::new(),
            continuity,
        });
        let handler = {
            let mut state = self.state.borrow_mut();
            state.incoming.insert(frame.id.clone(), Rc::clone(&call));
            state.handler.clone()
        };
        let rpc = Rc::clone(self);
        let replied = Rc::new(Cell::new(false));
        let cleanup = defer({
            let (rpc, frame, call, replied) = (
                Rc::clone(&rpc),
                Rc::clone(&frame),
                Rc::clone(&call),
                Rc::clone(&replied),
            );
            move || {
                if !rpc.is_current(&frame.id, &call) {
                    return;
                }
                // A task that ends without replying, by a panic after its handler or by being
                // dropped, settles the call as unknown.
                if !replied.get() {
                    let reply = frame_reply(&frame.id, Err(unconfirmed_handler()));
                    let _ = contain_sync("rpc.incoming_reply", || {
                        rpc.reply(reply, Some(&frame), None)
                    });
                }
                rpc.state.borrow_mut().incoming.shift_remove(&frame.id);
            }
        });
        spawn_local(async move {
            let guard: GuardSlot = Rc::default();
            let undelivered: ObserveSlot = Rc::default();
            let current = || rpc.is_current(&frame.id, &call);
            let result = if current() {
                rpc.run_handler(
                    Rc::clone(&frame),
                    call.signal.clone(),
                    handler,
                    &guard,
                    Some(&undelivered),
                )
                .await
            } else {
                Err(call_error(
                    AgentDeliveryOutcome::NotDispatched,
                    "RPC request cancelled before dispatch",
                ))
            };
            if let Err(error) = &result {
                rpc.log_failure(&frame, error.as_ref());
            }
            test_fault::maybe_panic("rpc.settle");
            if current() {
                let guard = result.is_ok().then(|| guard.borrow().clone()).flatten();
                let reply = frame_reply(&frame.id, result);
                let sent = rpc.reply(reply, Some(&frame), guard.as_ref());
                replied.set(true);
                if sent.is_ok_and(|delivered| !delivered) {
                    let observer = undelivered.borrow().clone();
                    if let Some(observer) = observer {
                        observer();
                    }
                }
            }
            drop(cleanup);
            drop(admission);
        });
    }

    fn is_current(&self, id: &str, call: &Rc<IncomingCall>) -> bool {
        // Retirement empties the incoming map in the borrow that sets `retired`, and nothing is
        // added afterwards, so an entry found here belongs to a live session.
        self.state
            .borrow()
            .incoming
            .get(id)
            .is_some_and(|current| Rc::ptr_eq(current, call))
    }

    fn run_journaled(
        self: &Rc<Self>,
        frame: Rc<ExecutorRpcRequest>,
        call: Rc<JournaledCall>,
        journal: Rc<RpcReplyJournal>,
        admission: Option<RpcAdmissionLease>,
    ) {
        let handler = self.state.borrow().handler.clone();
        let rpc = Rc::clone(self);
        // INFALLIBLE: a reply and its fallback contain only JSON data.
        let placeholder =
            undeliverable_reply(&frame.id).expect("the unknown-outcome reply serializes");
        // A task that ends before its reply is journaled, by a panic or by being dropped before
        // its first poll, leaves the call's outcome explicitly unknown.
        let settle = defer({
            let (journal, call, placeholder) =
                (Rc::clone(&journal), Rc::clone(&call), placeholder.clone());
            move || {
                let _ = contain_sync("rpc.journal_settle", || {
                    journal.complete(&call, placeholder.clone(), placeholder)
                });
            }
        });
        spawn_local(async move {
            let guard: GuardSlot = Rc::default();
            let result = rpc
                .run_handler(
                    Rc::clone(&frame),
                    call.signal.clone(),
                    handler,
                    &guard,
                    None,
                )
                .await;
            if let Err(error) = &result {
                rpc.log_failure(&frame, error.as_ref());
            }
            test_fault::maybe_panic("rpc.settle");
            let guard = result.is_ok().then(|| guard.borrow().clone()).flatten();
            let encode =
                rpc.encode_reply(frame_reply(&frame.id, result), Some(&frame), guard.as_ref());
            let reply = match encode {
                Ok(encoded) => Ok(encoded),
                Err(error) => serialize(ReplyFrame::Error {
                    id: &frame.id,
                    error: encode_failure(error.as_ref()),
                })
                .map(Some),
            };
            let reply = reply.ok().flatten().unwrap_or_else(|| placeholder.clone());
            settle.disarm();
            journal.complete(&call, reply, placeholder);
            drop(admission);
        });
    }

    async fn run_handler(
        &self,
        frame: Rc<ExecutorRpcRequest>,
        signal: CancellationToken,
        handler: Option<RpcHandler>,
        guard: &GuardSlot,
        undelivered: Option<&ObserveSlot>,
    ) -> RpcResult {
        let handler = handler.ok_or_else(|| {
            call_error(
                AgentDeliveryOutcome::NotDispatched,
                "RPC receiver is not installed",
            )
        });
        if signal.is_cancelled() {
            return Err(call_error(
                AgentDeliveryOutcome::NotDispatched,
                "RPC request cancelled before dispatch",
            ));
        }
        let handler = handler?;
        let register_guard: GuardRpcReply = Rc::new({
            let guard = Rc::clone(guard);
            move |new| *guard.borrow_mut() = Some(new)
        });
        let observe: ObserveUndeliveredReply = Rc::new({
            let slot = undelivered.cloned();
            move |listener| {
                if let Some(slot) = &slot {
                    *slot.borrow_mut() = Some(listener);
                }
            }
        });
        let request = Rc::clone(&frame);
        let work = async {
            if let Some(activity) = &self.activity {
                let label = rpc_activity(&frame.method);
                activity
                    .with_activity(&label, async move {
                        handler(frame, signal, register_guard, observe).await
                    })
                    .await
            } else {
                handler(frame, signal, register_guard, observe).await
            }
        };
        match contain_future("rpc.incoming", work).await {
            Ok(result) => result,
            Err(report) => {
                report.log_with(
                    &self.log,
                    "Executor RPC handler failed",
                    &[("method", json!(request.method)), ("id", json!(request.id))],
                );
                Err(unconfirmed_handler())
            }
        }
    }

    fn reconcile(&self, frame: &ExecutorRpcRequest) -> Result<(), SessionError> {
        let calls = parse_outstanding(frame.request.get("calls"));
        let Some(calls) = calls.filter(|_| !self.reconciled()) else {
            return self.reject_request(
                &frame.id,
                &AgentCallError::new(
                    AgentDeliveryOutcome::Rejected,
                    "Invalid call reconciliation request",
                ),
            );
        };
        let states = match &self.journal {
            Some(journal) => journal
                .reconcile(&self.journal_owner, &calls)
                .map_err(|error| Rc::new(error) as SessionError)?,
            None => calls
                .into_iter()
                .map(|call| OutstandingCallState {
                    id: call.id,
                    state: OutstandingCallStatus::Unknown,
                })
                .collect(),
        };
        {
            let mut state = self.state.borrow_mut();
            if !state.incoming_open {
                state.recovery_resends.extend(
                    states
                        .iter()
                        .filter(|entry| entry.state == OutstandingCallStatus::NotReceived)
                        .map(|entry| entry.id.clone()),
                );
            }
        }
        self.reply(
            ReplyFrame::Result {
                id: &frame.id,
                value: Some(Opaque::from_value(json!({ "states": states }))),
            },
            None,
            None,
        )?;
        let complete = {
            let mut state = self.state.borrow_mut();
            state.reconciled = true;
            state.reconciliation_complete.clone()
        };
        if let Some(complete) = complete {
            complete();
        }
        if let Some(journal) = &self.journal {
            journal.deliver();
        }
        Ok(())
    }

    fn acknowledge_reply(self: &Rc<Self>, id: String) {
        let mut state = self.state.borrow_mut();
        state.reply_acks.push(id);
        if state.reply_acks.len() >= REPLY_ACK_BATCH {
            drop(state);
            self.flush_reply_acks();
        } else if state.reply_ack_timer.is_none() {
            let weak = Rc::downgrade(self);
            let deadline = Instant::now() + Duration::from_millis(REPLY_ACK_DELAY_MS);
            state.reply_ack_timer = Some(spawn_local(async move {
                sleep_until(deadline).await;
                if let Some(rpc) = weak.upgrade() {
                    rpc.flush_reply_acks();
                }
            }));
        }
    }

    fn flush_reply_acks(&self) {
        let ids = {
            let mut state = self.state.borrow_mut();
            if let Some(timer) = state.reply_ack_timer.take() {
                timer.abort();
            }
            std::mem::take(&mut state.reply_acks)
        };
        if !self.retired()
            && self.transport.connected()
            && !ids.is_empty()
            && let Ok(wire) = serialize(ReplyAckFrame { ids })
        {
            let _ = self.transport.send(wire);
        }
    }

    fn encode_reply(
        &self,
        frame: ReplyFrame<'_>,
        call: Option<&ExecutorRpcRequest>,
        guard: Option<&RpcReplyGuard>,
    ) -> Result<Option<String>, SessionError> {
        let id = frame.id();
        let mut payload = serialize(frame)?;
        let check = || {
            if let Some(guard) = guard {
                guard(payload.len())?;
            }
            if let Some(call) = call {
                assert_rpc_reply_size(
                    &call.method,
                    &call.request,
                    self.transport.lane,
                    payload.len(),
                )
                .map_err(SessionError::from)?;
            }
            Ok::<_, SessionError>(())
        };
        if let Err(error) = check() {
            payload = serialize(ReplyFrame::Error {
                id,
                error: encode_failure(error.as_ref()),
            })?;
        }
        Ok(self
            .transport
            .channel
            .fits_frame(&payload)
            .then_some(payload))
    }

    fn reply(
        &self,
        frame: ReplyFrame<'_>,
        call: Option<&ExecutorRpcRequest>,
        guard: Option<&RpcReplyGuard>,
    ) -> Result<bool, SessionError> {
        let id = frame.id();
        if let Some(payload) = self
            .encode_reply(frame, call, guard)?
            .filter(|payload| self.transport.channel.can_admit(payload))
        {
            self.transport.send(payload)?;
            Ok(true)
        } else {
            self.transport.send(undeliverable_reply(id)?)?;
            Ok(false)
        }
    }

    fn log_failure(&self, frame: &ExecutorRpcRequest, error: &(dyn Error + 'static)) {
        if is_parse_error(error) {
            let logger: &dyn Logger = &self.log;
            #[cfg(test)]
            let test_logger = self.test_logger.borrow().clone();
            #[cfg(test)]
            let logger = test_logger.as_deref().unwrap_or(logger);
            logger.warn(&format!(
                "Executor call failed on malformed data: {}",
                json!({
                    "callId": frame.id, "integrationId": frame.integration_id, "method": frame.method,
                    "reason": failure_reason(ReportFailure::Error(error)),
                }),
            ));
        }
    }
}

type GuardSlot = Rc<RefCell<Option<RpcReplyGuard>>>;
type ObserveSlot = Rc<RefCell<Option<Rc<dyn Fn()>>>>;

fn frame_reply(id: &str, result: RpcResult) -> ReplyFrame<'_> {
    match result {
        Ok(value) => ReplyFrame::Result { id, value },
        Err(error) => ReplyFrame::Error {
            id,
            error: encode_failure(error.as_ref()),
        },
    }
}

fn controller_cli_body_token(mut raw: &str) -> Option<&str> {
    for key in ["request", "http", "body"] {
        let fields: HashMap<String, &RawValue> =
            garcon_js::json::from_raw_str_in_transcript_envelope(raw).ok()?;
        raw = fields.get(key)?.get();
    }
    Some(raw)
}

fn raw_object(raw: &str) -> Result<HashMap<String, &RawValue>, serde_json::Error> {
    if raw.trim_start().starts_with('{') {
        garcon_js::json::from_raw_str_in_transcript_envelope(raw)
    } else {
        Ok(HashMap::new())
    }
}

fn raw_string(raw: Option<&RawValue>) -> Result<Option<String>, serde_json::Error> {
    raw.filter(|value| value.get().starts_with('"'))
        .map(|value| garcon_js::json::from_raw_str_in_transcript_envelope(value.get()))
        .transpose()
}

fn prompt_had_unpaired_surrogate(method: &str, raw: &str, frame: &Value) -> bool {
    matches!(method, "execution.start" | "execution.resume")
        && frame["request"]["prompt"]
            .as_str()
            .is_some_and(|prompt| prompt.contains('\u{fffd}'))
        && contains_unpaired_surrogate_escape(raw.as_bytes())
        && parse_transcript_envelope_replacing_unpaired_surrogate_values(raw, false)
            .is_ok_and(|marked| marked["request"]["prompt"] == Value::Bool(false))
}

fn opaque_field(value: &Value, key: &str) -> Opaque {
    value
        .get(key)
        .map_or_else(Opaque::default, Opaque::from_ref)
}

fn parse_producer_ack(frame: &Value) -> Option<Vec<ProducerAcknowledgement>> {
    frame
        .get("acknowledgements")?
        .as_array()?
        .iter()
        .map(|ack| {
            let binding_id = ack.get("bindingId")?.as_str()?.to_owned();
            let seq = ack
                .get("seq")
                .and_then(as_number)
                .filter(|seq| *seq >= 0.0 && is_safe_integer(*seq))? as u64;
            Some(ProducerAcknowledgement { binding_id, seq })
        })
        .collect()
}

fn parse_outstanding(calls: Option<&Value>) -> Option<Vec<OutstandingCall>> {
    calls?
        .as_array()
        .filter(|calls| calls.len() <= RPC_CALL_LIMIT)?
        .iter()
        .map(|call| {
            Some(OutstandingCall {
                id: call.get("id")?.as_str()?.to_owned(),
                session: call.get("session")?.as_str()?.to_owned(),
                seq: positive_sequence(call.get("seq")?)?,
            })
        })
        .collect()
}

fn rpc_activity(method: &str) -> String {
    let valid = method.len() <= 64
        && method
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphabetic)
        && method
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'.');
    format!("rpc {}", if valid { method } else { "unknown" })
}

enum Direction {
    Incoming,
    Outgoing,
}

fn reconciled_states(
    value: Option<&Value>,
) -> Result<IndexMap<String, OutstandingCallStatus>, SessionError> {
    let invalid = || protocol_error("Invalid call reconciliation reply");
    let values = value.and_then(Value::as_array).ok_or_else(invalid)?;
    values
        .iter()
        .map(|state| {
            let id = state
                .get("id")
                .and_then(Value::as_str)
                .ok_or_else(invalid)?;
            let status = match state.get("state").and_then(Value::as_str) {
                Some("pending") => OutstandingCallStatus::Pending,
                Some("not-received") => OutstandingCallStatus::NotReceived,
                Some("unknown") => OutstandingCallStatus::Unknown,
                _ => return Err(invalid()),
            };
            Ok((id.to_owned(), status))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use garcon_js::json::parse;

    use std::cell::RefCell;

    use crate::message_session::{MessageSessionAttachment, SessionSocket};
    use crate::rpc_journal::RpcReplyJournalOptions;
    use crate::session_transport::SessionTransportOptions;

    use super::*;

    #[derive(Default)]
    struct Peer {
        outgoing: RefCell<Option<Rc<MessageSessionAttachment>>>,
    }

    impl SessionSocket for Peer {
        fn send(&self, payload: String) -> Result<(), SessionError> {
            let outgoing = self.outgoing.borrow().clone();
            if let Some(outgoing) = outgoing {
                spawn_local(async move { outgoing.receive(payload) });
            }
            Ok(())
        }

        fn close(&self) {
            self.outgoing.borrow_mut().take();
        }
    }

    fn pair(
        session: &str,
        lane: RpcLane,
        controller: ExecutorRpcContinuity,
        worker: ExecutorRpcContinuity,
    ) -> (Rc<ExecutorRpc>, Rc<ExecutorRpc>) {
        let transport = || {
            SessionTransport::new(
                session.to_owned(),
                "peer".to_owned(),
                Rc::new(|_| {}),
                SessionTransportOptions {
                    lane,
                    ..SessionTransportOptions::default()
                },
            )
            .unwrap()
        };
        let controller = ExecutorRpc::new(transport(), controller);
        let worker = ExecutorRpc::new(transport(), worker);
        let to_worker = Rc::new(Peer::default());
        let to_controller = Rc::new(Peer::default());
        let controller_endpoint = controller.transport.attach(to_worker.clone()).unwrap();
        let worker_endpoint = worker.transport.attach(to_controller.clone()).unwrap();
        *to_worker.outgoing.borrow_mut() = Some(Rc::new(worker_endpoint));
        *to_controller.outgoing.borrow_mut() = Some(Rc::new(controller_endpoint));
        (controller, worker)
    }

    #[derive(Default)]
    struct Warnings(RefCell<Vec<String>>);

    impl Logger for Warnings {
        fn debug(&self, _: &str) {}
        fn info(&self, _: &str) {}
        fn warn(&self, line: &str) {
            self.0.borrow_mut().push(line.to_owned());
        }
        fn error(&self, _: &str) {}
    }

    #[tokio::test]
    async fn rpc_is_active_only_while_activated_connected_and_not_retired() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let (controller, worker) = pair(
                    "rpc-activation",
                    RpcLane::Primary,
                    ExecutorRpcContinuity {
                        recovering: true,
                        ..Default::default()
                    },
                    ExecutorRpcContinuity::default(),
                );
                assert!(controller.transport.connected());
                assert!(
                    !controller.active(),
                    "recovery does not admit outgoing calls"
                );
                controller.activate();
                assert!(controller.active());
                assert!(worker.active());

                controller.retire_unknown();
                assert!(controller.transport.connected());
                assert!(!controller.active(), "retirement fences a live socket");
                worker.transport.close(None);
                assert!(!worker.active(), "closing the socket ends admission");
                controller.transport.close(None);
            })
            .await;
    }

    #[tokio::test]
    async fn provider_parse_failures_are_sanitized_and_logged_only_at_the_throwing_rpc() {
        tokio::task::LocalSet::new()
            .run_until(async {
                for method in ["singleQuery.run", "execution.start"] {
                    let journal = RpcReplyJournal::new(RpcReplyJournalOptions::default());
                    let (controller, worker) = pair(
                        "synthetic",
                        RpcLane::Primary,
                        ExecutorRpcContinuity {
                            parked: Some(Rc::default()),
                            new_id: Some(Rc::new(|| "synthetic-call".into())),
                            ..Default::default()
                        },
                        ExecutorRpcContinuity {
                            journal: Some(journal.clone()),
                            ..Default::default()
                        },
                    );
                    let controller_log = Rc::new(Warnings::default());
                    let worker_log = Rc::new(Warnings::default());
                    controller.test_logger.replace(Some(controller_log.clone()));
                    worker.test_logger.replace(Some(worker_log.clone()));
                    worker.handle(Rc::new(|_, _, _, _| {
                        Box::pin(async {
                            let error = parse(r#"{"value": SYNTHETIC_SENTINEL}"#).unwrap_err();
                            Err(Rc::new(error) as SessionError)
                        })
                    }));
                    let call = controller.call(
                        "synthetic-agent",
                        method,
                        Opaque::from_value(Value::Null),
                        RpcCallOptions {
                            timeout: RpcTimeout::Milliseconds(2000),
                            ..RpcCallOptions::default()
                        },
                    );
                    let error = tokio::time::timeout(Duration::from_secs(2), call)
                        .await
                        .expect("the call settles")
                        .unwrap_err();
                    let failure = error.downcast_ref::<AgentIntegrationError>().unwrap();
                    assert_eq!(failure.code, AgentIntegrationErrorCode::PROVIDER_FAILURE);
                    assert_eq!(failure.message, "Malformed data");
                    assert!(controller_log.0.borrow().is_empty());
                    let log = worker_log.0.borrow();
                    let [message] = log.as_slice() else {
                        panic!("expected one redacted RPC warning: {log:?}");
                    };
                    let detail = parse(
                        message
                            .strip_prefix("Executor call failed on malformed data: ")
                            .unwrap(),
                    )
                    .unwrap();
                    assert_eq!(
                        detail,
                        json!({
                            "callId": "synthetic-call", "integrationId": "synthetic-agent",
                            "method": method, "reason": "Malformed data"
                        })
                    );
                    assert!(!message.contains("SYNTHETIC_SENTINEL"));
                    assert!(controller.transport.connected());
                    controller.transport.close(None);
                    worker.transport.close(None);
                    journal.dispose();
                }
            })
            .await;
    }

    #[tokio::test(start_paused = true)]
    async fn producer_raw_ingress_preserves_revision_73_json_acceptance() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let (controller, worker) = pair(
                    "raw-producer",
                    RpcLane::Primary,
                    ExecutorRpcContinuity::default(),
                    ExecutorRpcContinuity::default(),
                );
                let delivered = Rc::new(RefCell::new(Vec::<(u64, String)>::new()));
                controller.set_producer_handler(Rc::new({
                    let delivered = delivered.clone();
                    move |frame| {
                        delivered.borrow_mut().push((frame.seq, frame.event.unwrap().to_owned()));
                        Ok(())
                    }
                }));
                let event = r#"{"type":"rows","rows":["\ud800"]}"#;
                let canonical = format!(r#"{{"type":"producer","seq":1,"notification":{{"event":{event}}}}}"#);
                let alternate = format!(
                    r#"  {{ "notification": {{"event":false,"event":{event}}}, "type":"ignored","typ\u0065":"produc\u0065r","seq":2.0 }}"#,
                );
                let depth = garcon_js::json::MAX_TRANSCRIPT_ENVELOPE_DEPTH - 2;
                let deep = |depth: usize| format!(
                    r#"{{"type":"producer","seq":3,"notification":{{"event":{}0{}}}}}"#,
                    "[".repeat(depth),
                    "]".repeat(depth),
                );
                for (payload, expected) in [
                    (canonical, true),
                    (alternate, true),
                    (deep(depth), true),
                    (deep(depth + 1), false),
                    (
                        r#"{"type":"producer","seq":4,"notification":{"event":{"value":1e400}}}"#.into(),
                        false,
                    ),
                ] {
                    assert_eq!(
                        garcon_js::json::from_str_in_transcript_envelope::<Opaque>(&payload).is_ok(),
                        expected,
                        "old parser acceptance",
                    );
                    assert_eq!(controller.receive(&payload).is_ok(), expected, "raw ingress acceptance");
                }
                let delivered = delivered.borrow();
                assert_eq!(delivered.iter().map(|(seq, _)| *seq).collect::<Vec<_>>(), [1, 2, 3]);
                assert_eq!(delivered[0].1, event);
                assert_eq!(delivered[1].1, event);
                let normalized: Opaque = garcon_js::json::from_str_in_transcript_envelope(&delivered[0].1).unwrap();
                assert_eq!(normalized["rows"][0], "\u{fffd}");
                controller.transport.close(None);
                worker.transport.close(None);
            })
            .await;
    }

    #[tokio::test(start_paused = true)]
    async fn live_primary_delivers_terminal_and_producer_frames_but_retired_rpc_cannot_publish() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let (controller, worker) = pair(
                    "primary-notifications",
                    RpcLane::Primary,
                    ExecutorRpcContinuity::default(),
                    ExecutorRpcContinuity::default(),
                );
                let (notify, mut heard) = tokio::sync::mpsc::unbounded_channel();
                let terminal = |attachment| {
                    parse_terminal_notification(&json!({
                        "attachmentId": attachment,
                        "message": {
                            "type":"terminal-error","code":"terminal-not-found","message":"Fixture",
                        }
                    }))
                    .unwrap()
                };
                worker.set_terminal_handler(Rc::new({
                    let notify = notify.clone();
                    move |frame| {
                        notify.send(frame.attachment_id).unwrap();
                        Ok(())
                    }
                }));
                worker.set_terminal_detach_handler(Rc::new({
                    let notify = notify.clone();
                    move |request| {
                        let notify = notify.clone();
                        Box::pin(async move {
                            assert_eq!(request.as_value(), "fixture-detach");
                            notify.send("detach".to_owned()).unwrap();
                            Ok(())
                        })
                    }
                }));
                worker.set_producer_handler(Rc::new(move |frame| {
                    assert_eq!(frame.seq, 3);
                    assert_eq!(frame.notification, Some(r#""fixture-producer""#));
                    notify.send("producer".to_owned()).unwrap();
                    Ok(())
                }));
                let detach = Opaque::from_value(json!("fixture-detach"));
                let producer = r#"{"type":"producer","seq":3,"notification":"fixture-producer"}"#;

                assert!(controller.publish_terminal(&terminal("terminal")));
                assert_eq!(next_notification(&mut heard).await, "terminal");
                controller.publish_terminal_control(&terminal("control"));
                assert_eq!(next_notification(&mut heard).await, "control");
                controller.detach_terminal(detach.clone()).unwrap();
                assert_eq!(next_notification(&mut heard).await, "detach");
                assert!(controller.offer_producer(producer.to_owned()));
                assert_eq!(next_notification(&mut heard).await, "producer");

                controller.retire_unknown();
                assert!(!controller.publish_terminal(&terminal("terminal")));
                controller.publish_terminal_control(&terminal("control"));
                controller.detach_terminal(detach).unwrap();
                assert!(!controller.offer_producer(producer.to_owned()));
                tokio::task::yield_now().await;
                assert!(heard.try_recv().is_err());
                controller.transport.close(None);
                worker.transport.close(None);
            })
            .await;
    }

    async fn next_notification(heard: &mut tokio::sync::mpsc::UnboundedReceiver<String>) -> String {
        tokio::time::timeout(Duration::from_secs(1), heard.recv())
            .await
            .expect("a live primary should deliver the notification")
            .unwrap()
    }

    #[tokio::test(start_paused = true)]
    async fn a_live_rpc_acknowledges_and_releases_a_delivered_journal_reply() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let journal = RpcReplyJournal::new(RpcReplyJournalOptions::default());
                let (controller, worker) = pair(
                    "reply-ack",
                    RpcLane::Primary,
                    ExecutorRpcContinuity {
                        parked: Some(Rc::default()),
                        new_id: Some(Rc::new(|| "call".into())),
                        ..Default::default()
                    },
                    ExecutorRpcContinuity {
                        journal: Some(journal.clone()),
                        ..Default::default()
                    },
                );
                worker.handle(Rc::new(|_, _, _, _| {
                    Box::pin(async { Ok(Some(Opaque::from_value(json!("reply")))) })
                }));
                let received = controller
                    .call(
                        "fixture",
                        "execution.runningSessions",
                        Opaque::default(),
                        Default::default(),
                    )
                    .await
                    .unwrap();
                assert_eq!(received.unwrap().as_value(), "reply");
                assert!(journal.has("call"));
                tokio::time::sleep(Duration::from_millis(REPLY_ACK_DELAY_MS + 1)).await;
                assert!(!journal.has("call"));
                controller.transport.close(None);
                worker.transport.close(None);
                journal.dispose();
            })
            .await;
    }

    #[tokio::test(start_paused = true)]
    async fn rpc_handler_panic_sends_error_reply_completes_journal_and_releases_admission() {
        use garcon_base::panic_containment::test_fault;

        const LIMIT: usize = 2;
        const SITE: &str = "rpc.test_handler";
        tokio::task::LocalSet::new()
            .run_until(async {
                let journal = RpcReplyJournal::new(RpcReplyJournalOptions::default());
                let ids = Cell::new(0);
                let (controller, worker) = pair(
                    "panic",
                    RpcLane::Primary,
                    ExecutorRpcContinuity {
                        new_id: Some(Rc::new(move || {
                            ids.set(ids.get() + 1);
                            ids.get().to_string()
                        })),
                        ..Default::default()
                    },
                    ExecutorRpcContinuity {
                        admission: Some(Rc::new(RpcAdmissionBudgets {
                            incoming: RpcAdmission::new(LIMIT, LIMIT),
                            outgoing: RpcAdmission::default(),
                        })),
                        journal: Some(Rc::clone(&journal)),
                        ..Default::default()
                    },
                );
                worker.handle(Rc::new(|frame, _, _, _| {
                    if frame.request.as_value() == "prefix" {
                        test_fault::maybe_panic(SITE);
                    }
                    Box::pin(async move {
                        if frame.request.as_value() == "continuation" {
                            tokio::task::yield_now().await;
                            test_fault::maybe_panic(SITE);
                        }
                        Ok(Some(Opaque::from_value(json!("healthy"))))
                    })
                }));
                let mut seq = 0;
                for method in ["terminals.list", "execution.runningSessions"] {
                    let _fault = test_fault::arm_times(SITE, LIMIT + 2);
                    for index in 0..LIMIT + 2 {
                        seq += 1;
                        let position = if index % 2 == 0 {
                            "prefix"
                        } else {
                            "continuation"
                        };
                        let error = tokio::time::timeout(
                            Duration::from_secs(1),
                            controller.call(
                                "fixture",
                                method,
                                Opaque::from_value(json!(position)),
                                Default::default(),
                            ),
                        )
                        .await
                        .expect("a contained panic should promptly send a reply")
                        .unwrap_err();
                        let error = error.downcast_ref::<AgentCallError>().unwrap();
                        assert_eq!(error.code, AgentIntegrationErrorCode::OUTCOME_UNKNOWN);
                        assert_eq!(error.outcome, AgentDeliveryOutcome::Unknown);
                        assert!(!error.to_string().contains(SITE));
                        assert_eq!(worker.incoming_admission.size(), 0);
                        assert!(worker.state.borrow().incoming.is_empty());
                        assert_eq!(journal.running(), 0);
                        assert_eq!(
                            journal.has(&seq.to_string()),
                            method == "execution.runningSessions"
                        );
                    }
                    let result = controller
                        .call("fixture", method, Opaque::default(), Default::default())
                        .await
                        .unwrap();
                    assert_eq!(result.unwrap().as_value(), "healthy");
                    seq += 1;
                }
                controller.transport.close(None);
                worker.transport.close(None);
                journal.dispose();
            })
            .await;
    }

    #[tokio::test(start_paused = true)]
    async fn rpc_panic_after_the_handler_still_settles_the_call_journal_and_admission() {
        use garcon_base::panic_containment::test_fault;

        const LIMIT: usize = 2;
        tokio::task::LocalSet::new()
            .run_until(async {
                let journal = RpcReplyJournal::new(RpcReplyJournalOptions::default());
                let ids = Cell::new(0);
                let (controller, worker) = pair(
                    "settle",
                    RpcLane::Primary,
                    ExecutorRpcContinuity {
                        new_id: Some(Rc::new(move || {
                            ids.set(ids.get() + 1);
                            ids.get().to_string()
                        })),
                        ..Default::default()
                    },
                    ExecutorRpcContinuity {
                        admission: Some(Rc::new(RpcAdmissionBudgets {
                            incoming: RpcAdmission::new(LIMIT, LIMIT),
                            outgoing: RpcAdmission::default(),
                        })),
                        journal: Some(Rc::clone(&journal)),
                        ..Default::default()
                    },
                );
                worker.handle(Rc::new(|_, _, _, _| {
                    Box::pin(async { Ok(Some(Opaque::from_value(json!("healthy")))) })
                }));
                let mut seq = 0;
                for method in ["terminals.list", "execution.runningSessions"] {
                    let _fault = test_fault::arm_times("rpc.settle", LIMIT + 2);
                    for _ in 0..LIMIT + 2 {
                        seq += 1;
                        let error = tokio::time::timeout(
                            Duration::from_secs(1),
                            controller.call(
                                "fixture",
                                method,
                                Opaque::default(),
                                Default::default(),
                            ),
                        )
                        .await
                        .expect("a panic after the handler should still settle the call")
                        .unwrap_err();
                        let error = error.downcast_ref::<AgentCallError>().unwrap();
                        assert_eq!(error.code, AgentIntegrationErrorCode::OUTCOME_UNKNOWN);
                        assert_eq!(error.outcome, AgentDeliveryOutcome::Unknown);
                        assert_eq!(worker.incoming_admission.size(), 0);
                        assert!(worker.state.borrow().incoming.is_empty());
                        assert_eq!(journal.running(), 0);
                        assert_eq!(
                            journal.has(&seq.to_string()),
                            method == "execution.runningSessions"
                        );
                    }
                    let result = controller
                        .call("fixture", method, Opaque::default(), Default::default())
                        .await
                        .unwrap();
                    assert_eq!(result.unwrap().as_value(), "healthy");
                    seq += 1;
                }
                controller.transport.close(None);
                worker.transport.close(None);
                journal.dispose();
            })
            .await;
    }

    #[tokio::test]
    async fn handler_tasks_dropped_before_their_first_poll_release_admission_and_settle_the_journal()
     {
        #[derive(Default)]
        struct Capture(RefCell<Vec<String>>);

        impl SessionSocket for Capture {
            fn send(&self, payload: String) -> Result<(), SessionError> {
                self.0.borrow_mut().push(payload);
                Ok(())
            }

            fn close(&self) {}
        }

        let journal = RpcReplyJournal::new(RpcReplyJournalOptions::default());
        let sent = Rc::new(Capture::default());
        let local = tokio::task::LocalSet::new();
        let (_attached, worker) = local
            .run_until(async {
                let transport = SessionTransport::new(
                    "unpolled".to_owned(),
                    "peer".to_owned(),
                    Rc::new(|_| {}),
                    SessionTransportOptions::default(),
                )
                .unwrap();
                let attached = transport.attach(sent.clone()).unwrap();
                let worker = ExecutorRpc::new(
                    transport,
                    ExecutorRpcContinuity {
                        admission: Some(Rc::new(RpcAdmissionBudgets {
                            incoming: RpcAdmission::new(2, 2),
                            outgoing: RpcAdmission::default(),
                        })),
                        journal: Some(Rc::clone(&journal)),
                        ..Default::default()
                    },
                );
                worker.handle(Rc::new(|_, _, _, _| Box::pin(async { Ok(None) })));
                for (seq, method) in [(1, "terminals.list"), (2, "execution.runningSessions")] {
                    worker
                        .receive(&format!(
                            r#"{{"type":"request","id":"call-{seq}","seq":{seq},"integrationId":"","method":"{method}","request":{{}}}}"#
                        ))
                        .unwrap();
                }
                // Both handler tasks are spawned but not yet polled.
                assert_eq!(worker.incoming_admission.size(), 2);
                assert_eq!(worker.state.borrow().incoming.len(), 1);
                assert_eq!(journal.running(), 1);
                sent.0.borrow_mut().clear();
                (attached, worker)
            })
            .await;
        drop(local);
        assert_eq!(worker.incoming_admission.size(), 0);
        assert!(worker.state.borrow().incoming.is_empty());
        assert_eq!(journal.running(), 0);
        assert!(journal.has("call-2"));
        // The session call was answered as unknown rather than left without a reply.
        assert!(
            sent.0
                .borrow()
                .iter()
                .any(|frame| frame.contains("call-1") && frame.contains("OUTCOME_UNKNOWN")),
            "{:?}",
            sent.0.borrow()
        );
    }

    #[tokio::test]
    async fn installation_bypasses_normal_admission_only_on_primary_up_to_its_limit() {
        tokio::task::LocalSet::new()
            .run_until(async {
                for lane in [RpcLane::Primary, RpcLane::Bulk] {
                    let (controller, worker) = pair(
                        "installation",
                        lane,
                        ExecutorRpcContinuity {
                            recovering: true,
                            ..Default::default()
                        },
                        ExecutorRpcContinuity::default(),
                    );
                    for incoming in [false, true] {
                        let admit = |id: &str| {
                            controller.admit_call(
                                if incoming {
                                    Direction::Incoming
                                } else {
                                    Direction::Outgoing
                                },
                                "lifecycle.start",
                                id,
                            )
                        };
                        for i in 0..RPC_INSTALLATION_CALL_LIMIT {
                            assert_eq!(
                                admit(&format!("fixture-{i}")).unwrap().is_none(),
                                lane == RpcLane::Primary
                            );
                        }
                        assert!(admit("beyond-installation-limit").unwrap().is_some());
                    }
                    controller.transport.close(None);
                    worker.transport.close(None);
                }
            })
            .await;
    }

    #[test]
    fn producer_acknowledgements_require_a_nonnegative_safe_integer() {
        for seq in [
            json!(-1),
            json!(1.5),
            json!(9_007_199_254_740_992u64),
            json!("0"),
        ] {
            assert!(
                parse_producer_ack(
                    &json!({"acknowledgements":[{"bindingId":"fixture","seq":seq}]})
                )
                .is_none(),
                "{seq}"
            );
        }
        for seq in [0, 1, 9_007_199_254_740_991u64] {
            let parsed = parse_producer_ack(
                &json!({"acknowledgements":[{"bindingId":"fixture","seq":seq}]}),
            )
            .unwrap();
            assert_eq!(parsed[0].seq, seq);
        }
    }

    #[test]
    fn invalid_rpc_methods_never_enter_activity_labels() {
        assert_eq!(
            rpc_activity("execution.runningSessions"),
            "rpc execution.runningSessions"
        );
        for method in ["", "9start", "has-a-dash", "line\nbreak", &"a".repeat(65)] {
            assert_eq!(rpc_activity(method), "rpc unknown");
        }
    }

    #[tokio::test]
    async fn setting_a_session_handler_releases_the_replaced_handler() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let (controller, _worker) = pair(
                    "replace-handler",
                    RpcLane::Primary,
                    ExecutorRpcContinuity::default(),
                    ExecutorRpcContinuity::default(),
                );
                let captured = Rc::new(());
                let weak = Rc::downgrade(&captured);
                controller.set_reconciled_handler(Rc::new(move || {
                    let _keep = &captured;
                }));
                assert!(weak.upgrade().is_some());
                controller.set_reconciled_handler(Rc::new(|| {}));
                assert!(weak.upgrade().is_none());
            })
            .await;
    }

    #[tokio::test]
    async fn launch_prompt_surrogate_metadata_comes_only_from_the_raw_prompt() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let (_controller, worker) = pair(
                    "surrogate-scope",
                    RpcLane::Primary,
                    ExecutorRpcContinuity::default(),
                    ExecutorRpcContinuity::default(),
                );
                let (send, mut requests) = tokio::sync::mpsc::unbounded_channel();
                worker.handle(Rc::new(move |request, _, _, _| {
                    send.send(request).unwrap();
                    Box::pin(async { Ok(None) })
                }));
                for (index, (method, prompt, other, expected)) in [
                    ("execution.start", r#""\ud800""#, r#""plain""#, true),
                    ("execution.resume", r#""\udfff""#, r#""plain""#, true),
                    ("execution.start", r#""\ufffd""#, r#""plain""#, false),
                    ("execution.resume", r#""\ufffd""#, r#""\ud800""#, false),
                ]
                .into_iter()
                .enumerate()
                {
                    let seq = index + 1;
                    let raw = format!(
                        r#"{{"type":"request","id":"call-{seq}","seq":{seq},"integrationId":"shell","method":"{method}","request":{{"prompt":{prompt},"other":{other}}}}}"#
                    );
                    worker.receive(&raw).unwrap();
                    let request = tokio::time::timeout(Duration::from_secs(2), requests.recv())
                        .await
                        .unwrap()
                        .unwrap();
                    assert_eq!(request.request["prompt"], "\u{fffd}");
                    assert_eq!(request.prompt_had_unpaired_surrogate, expected);
                    assert!(!serialize(request.as_ref()).unwrap().contains("promptHadUnpairedSurrogate"));
                }
            })
            .await;
    }

    #[tokio::test]
    async fn reverse_cli_retains_only_the_body_token_with_an_unpaired_surrogate() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let (_worker, controller) = pair(
                    "cli-body-scope",
                    RpcLane::Bulk,
                    ExecutorRpcContinuity::default(),
                    ExecutorRpcContinuity::default(),
                );
                let (send, mut requests) = tokio::sync::mpsc::unbounded_channel();
                controller.handle(Rc::new(move |request, _, _, _| {
                    send.send(request).unwrap();
                    Box::pin(async { Ok(None) })
                }));
                for (index, (route, body, prior, retained)) in [
                    (
                        "tickets/mutate",
                        r#"{ "payload": {"title":"ticket\uD800"} }"#,
                        "",
                        true,
                    ),
                    (
                        "chats/rows",
                        r#"{"rows":[{"text":"row\udfff"}]}"#,
                        "",
                        true,
                    ),
                    ("chats/rows", r#"{"rows":[{"text":"\ufffd"}]}"#, "", false),
                    (
                        "tickets/mutate",
                        r#"{"payload":{"title":"clean"}}"#,
                        r#""body":{"payload":{"title":"discarded\ud800"}},"#,
                        false,
                    ),
                ]
                .into_iter()
                .enumerate()
                {
                    let seq = index + 1;
                    let raw = format!(
                        r#"{{"type":"request","id":"cli-{seq}","seq":{seq},"integrationId":"","method":"controllerCli.request","request":{{"expectedServerInstanceId":"controller","http":{{"operation":"POST /api/v1/{route}","query":[],{prior}"body":{body}}}}}}}"#
                    );
                    controller.receive(&raw).unwrap();
                    let request = tokio::time::timeout(Duration::from_secs(2), requests.recv())
                        .await
                        .unwrap()
                        .unwrap();
                    assert_eq!(request.controller_cli_raw_body.as_deref(), retained.then_some(body));
                    let wire = serialize(request.as_ref()).unwrap();
                    assert!(!contains_unpaired_surrogate_escape(wire.as_bytes()));
                    assert!(!wire.contains("controllerCliRawBody"));
                }
            })
            .await;
    }

    #[tokio::test]
    async fn journaled_call_reconciles_on_a_replacement_session_without_running_twice() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let parked = Rc::new(ParkedRpcCalls::default());
                let journal = RpcReplyJournal::new(RpcReplyJournalOptions::default());
                let (first, worker) = pair(
                    "first",
                    RpcLane::Primary,
                    ExecutorRpcContinuity {
                        parked: Some(Rc::clone(&parked)),
                        ..ExecutorRpcContinuity::default()
                    },
                    ExecutorRpcContinuity {
                        journal: Some(Rc::clone(&journal)),
                        ..ExecutorRpcContinuity::default()
                    },
                );
                let (entered, running) = oneshot::channel();
                let (release, done) = oneshot::channel();
                let input = Rc::new(RefCell::new(Some((entered, done))));
                worker.handle(Rc::new(move |request, _, _, _| {
                    let (entered, done) = input.borrow_mut().take().expect("only one call runs");
                    Box::pin(async move {
                        entered.send(()).unwrap();
                        done.await.unwrap();
                        Ok(Some(request.request.clone()))
                    })
                }));
                let request = Opaque::from_value(json!({ "value": "synthetic" }));
                let reply = first.call(
                    "",
                    "projects.inspect",
                    request.clone(),
                    RpcCallOptions::default(),
                );
                tokio::time::timeout(Duration::from_secs(2), running)
                    .await
                    .unwrap()
                    .unwrap();
                first.transport.close(None);
                worker.transport.close(None);
                assert_eq!(parked.size(), 1);
                let (second, replacement) = pair(
                    "second",
                    RpcLane::Primary,
                    ExecutorRpcContinuity {
                        parked: Some(Rc::clone(&parked)),
                        ..ExecutorRpcContinuity::default()
                    },
                    ExecutorRpcContinuity {
                        journal: Some(Rc::clone(&journal)),
                        ..ExecutorRpcContinuity::default()
                    },
                );
                replacement.handle(Rc::new(|_, _, _, _| {
                    panic!("the replacement must not execute the call")
                }));
                tokio::time::timeout(Duration::from_secs(2), second.reconcile_parked())
                    .await
                    .unwrap()
                    .unwrap();
                release.send(()).unwrap();
                assert_eq!(
                    tokio::time::timeout(Duration::from_secs(2), reply)
                        .await
                        .unwrap()
                        .unwrap(),
                    Some(request)
                );
                second.transport.close(None);
                replacement.transport.close(None);
                journal.dispose();
            })
            .await;
    }

    #[tokio::test]
    async fn wrong_lane_calls_fail_before_dispatch_and_leave_the_transport_healthy() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let (controller, worker) = pair(
                    "bulk",
                    RpcLane::Bulk,
                    ExecutorRpcContinuity::default(),
                    ExecutorRpcContinuity::default(),
                );
                worker.handle(Rc::new(|_, _, _, _| {
                    panic!("a wrong-lane call did not dispatch")
                }));
                let error = controller
                    .call(
                        "",
                        "projects.inspect",
                        Opaque::from_value(Value::Null),
                        RpcCallOptions::default(),
                    )
                    .await
                    .unwrap_err();
                assert_eq!(
                    error.downcast_ref::<AgentCallError>().unwrap().outcome,
                    AgentDeliveryOutcome::NotDispatched
                );
                assert!(controller.transport.connected());
                controller.transport.close(None);
                worker.transport.close(None);
            })
            .await;
    }

    #[tokio::test(start_paused = true)]
    async fn no_deadline_remains_cancellable_and_releases_budget_before_late_cleanup() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let admission = Rc::new(RpcAdmissionBudgets::default());
                let (controller, worker) = pair(
                    "session",
                    RpcLane::Primary,
                    ExecutorRpcContinuity {
                        admission: Some(Rc::clone(&admission)),
                        ..ExecutorRpcContinuity::default()
                    },
                    ExecutorRpcContinuity::default(),
                );
                let (entered, running) = oneshot::channel();
                let (release, response) = oneshot::channel();
                let held = RefCell::new(Some((entered, response)));
                worker.handle(Rc::new(move |_, _, _, _| {
                    let (entered, response) = held.borrow_mut().take().unwrap();
                    Box::pin(async move {
                        entered.send(()).unwrap();
                        response.await.unwrap();
                        Ok(Some(Opaque::from_value(json!("late-resource"))))
                    })
                }));
                let (cleaned, cleanup) = oneshot::channel();
                let cleaned = RefCell::new(Some(cleaned));
                let signal = CancellationToken::new();
                let result = controller.call(
                    "",
                    "forking.fork",
                    Opaque::from_value(Value::Null),
                    RpcCallOptions {
                        timeout: RpcTimeout::None,
                        signal: Some(signal.clone()),
                        on_late_result: Some(Rc::new({
                            let admission = Rc::clone(&admission);
                            move |value| {
                                assert_eq!(admission.outgoing.size(), 0);
                                assert_eq!(value.unwrap().as_value(), "late-resource");
                                let cleaned = cleaned.borrow_mut().take().unwrap();
                                Box::pin(async move {
                                    cleaned.send(()).unwrap();
                                    Ok(())
                                })
                            }
                        })),
                        ..RpcCallOptions::default()
                    },
                );
                // A call that never reaches its handler must fail here, not hang.
                tokio::time::timeout(Duration::from_secs(2), running)
                    .await
                    .expect("the call reaches its handler")
                    .unwrap();
                tokio::time::advance(Duration::from_millis(DEFAULT_RPC_TIMEOUT_MS + 1000)).await;
                assert_eq!(admission.outgoing.size(), 1);
                signal.cancel();
                let error = tokio::time::timeout(Duration::from_secs(2), result)
                    .await
                    .expect("a cancelled call settles without a deadline")
                    .unwrap_err();
                assert_eq!(
                    error.to_string(),
                    "The request was cancelled after it was sent to the executor."
                );
                assert_eq!(admission.outgoing.size(), 1);
                release.send(()).unwrap();
                tokio::time::timeout(Duration::from_secs(2), cleanup)
                    .await
                    .unwrap()
                    .unwrap();
                assert!(controller.transport.connected());
                controller.transport.close(None);
                worker.transport.close(None);
            })
            .await;
    }

    #[tokio::test(start_paused = true)]
    async fn parked_calls_stop_waiting_at_the_dispatch_deadline() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let parked = Rc::new(ParkedRpcCalls::default());
                let (controller, worker) = pair(
                    "session",
                    RpcLane::Primary,
                    ExecutorRpcContinuity {
                        parked: Some(Rc::clone(&parked)),
                        ..ExecutorRpcContinuity::default()
                    },
                    ExecutorRpcContinuity::default(),
                );
                let reply = controller.call(
                    "",
                    "projects.inspect",
                    Opaque::from_value(Value::Null),
                    RpcCallOptions {
                        dispatch_deadline: Some(Instant::now() + Duration::from_millis(50)),
                        ..RpcCallOptions::default()
                    },
                );
                controller.transport.close(None);
                worker.transport.close(None);
                assert_eq!(parked.size(), 1);
                tokio::time::advance(Duration::from_millis(51)).await;
                let reply = tokio::time::timeout(Duration::from_secs(1), reply)
                    .await
                    .expect("a parked call stops waiting at its dispatch deadline");
                assert_eq!(
                    reply.unwrap_err().to_string(),
                    "The executor did not reconnect in time, so the outcome is unknown."
                );
                assert_eq!(parked.size(), 0);
                assert_eq!(parked.admission.size(), 0);
            })
            .await;
    }

    #[test]
    fn rpc_error_statuses_are_integral_client_or_server_errors() {
        for status in [json!(200), json!(399), json!(400.5), json!(600)] {
            assert!(
                decode_failure(&json!({
                    "domain":"executor","code":"CLI_OUTCOME_UNKNOWN","status":status,
                    "message":"fixture","retryable":false,
                }))
                .is_err(),
                "{status}"
            );
        }
        for status in [400, 599] {
            let error = decode_failure(&json!({
                "domain":"executor","code":"CLI_OUTCOME_UNKNOWN","status":status,
                "message":"fixture","retryable":false,
            }))
            .unwrap();
            assert_eq!(error.downcast_ref::<DomainError>().unwrap().status, status);
        }
    }

    #[test]
    fn terminal_rpc_errors_keep_their_code_and_status() {
        let error = decode_failure(&json!({
            "domain":"terminal","code":"terminal-not-found","status":404,
            "message":"fixture","retryable":false,
        }))
        .unwrap();
        let terminal = error.downcast_ref::<TerminalError>().unwrap();
        assert_eq!(terminal.code.as_str(), "terminal-not-found");
        assert_eq!(terminal.status, 404);
        assert_eq!(terminal.message, "fixture");
    }

    #[test]
    fn failure_frames_keep_domain_errors_and_hide_parse_payloads() {
        let parse_error = parse("SYNTHETIC_SECRET").unwrap_err();
        let failure = encode_failure(&parse_error);
        assert_eq!(failure.message, MALFORMED_DATA);
        let error = decode_failure(&json!({
            "domain": "executor", "code": "CLI_OUTCOME_UNKNOWN", "status": 503,
            "message": "synthetic", "retryable": false,
        }))
        .unwrap();
        assert!(error.downcast_ref::<DomainError>().is_some());
        assert!(
            decode_failure(&json!({
                "domain": "executor", "code": "UNKNOWN_CODE", "status": 503,
                "message": "synthetic", "retryable": false,
            }))
            .is_err()
        );
    }
}
