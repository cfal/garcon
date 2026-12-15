use garcon_base::panic_containment::test_fault::{self, Reached};
use garcon_base::subscription::Subscription;
use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::{Rc, Weak};

use futures::future::LocalBoxFuture;
use garcon_base::event_loop_stalls::ActivityTracker;
use garcon_base::log::{Logger, create_logger};
use garcon_interface::errors::AgentDeliveryOutcome;
use garcon_js::json::Opaque;
use indexmap::IndexMap;
use serde::Serialize;
use serde_json::Value;
use tokio::task::{JoinHandle, spawn_local};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use crate::browser_protocol::{
    BrowserFrameNotification, BrowserNotification, parse_browser_frame_notification,
    parse_browser_notification,
};
use crate::fault_points;
use crate::limits::{BULK_CONTROL_BYTES, RPC_INSTALLATION_CALL_LIMIT};
use crate::message_session::SessionError;
use crate::rpc_admission::{RpcAdmission, RpcAdmissionBudgets, RpcAdmissionLease};
use crate::rpc_journal::{RpcJournalOwner, RpcReplyJournal};
use crate::rpc_lane::{BulkConnectionControl, RpcLane, parse_bulk_control};
use crate::rpc_protocol::{
    ExecutorRpcRequest, ProducerAckFrame, ProducerAcknowledgement, RpcContinuity, RpcMethod,
    SESSION_INSTALLATION_METHODS,
};
use crate::session_transport::SessionTransport;
use crate::terminal_protocol::{TerminalNotification, parse_terminal_notification};

mod codec;
mod incoming;
mod outgoing;

pub use codec::own_rpc_error;
use codec::{
    lost, opaque_field, parse_producer_ack, positive_sequence, protocol_error, raw_object,
    raw_string, serialize,
};
use incoming::IncomingCall;
pub use outgoing::ParkedRpcCalls;
use outgoing::{LateResult, OutgoingCall};

pub const DEFAULT_RPC_TIMEOUT_MS: u64 = 120_000;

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
pub(crate) type ProducerHandler = Rc<dyn Fn(RawProducerFrame<'_>) -> Result<(), SessionError>>;
pub(crate) type ProducerAckHandler =
    Rc<dyn Fn(Vec<ProducerAcknowledgement>) -> Result<(), SessionError>>;
pub(crate) type TerminalHandler = Rc<dyn Fn(TerminalNotification) -> Result<(), SessionError>>;
pub(crate) type BrowserHandler = Rc<dyn Fn(BrowserNotification) -> Result<(), SessionError>>;
pub(crate) type BrowserFrameHandler =
    Rc<dyn Fn(BrowserFrameNotification) -> Result<(), SessionError>>;
pub(crate) type TerminalDetachHandler =
    Rc<dyn Fn(Opaque) -> LocalBoxFuture<'static, Result<(), SessionError>>>;
pub(crate) type BulkControlHandler = Rc<dyn Fn(BulkConnectionControl) -> Result<(), SessionError>>;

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

#[derive(Default)]
pub struct ExecutorRpcContinuity {
    pub parked: Option<Rc<ParkedRpcCalls>>,
    pub journal: Option<Rc<RpcReplyJournal>>,
    pub admission: Option<Rc<RpcAdmissionBudgets>>,
    pub recovering: bool,
    pub activity: Option<Rc<ActivityTracker>>,
    pub new_id: Option<Rc<dyn Fn() -> String>>,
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
    browser: Option<BrowserHandler>,
    browser_frame: Option<BrowserFrameHandler>,
    retired: bool,
    incoming_open: bool,
    outgoing_open: bool,
    reconciled: bool,
    sent_reconcile: bool,
    installing: bool,
    incoming_installation: HashSet<(RpcMethod, String)>,
    outgoing_installation: HashSet<(RpcMethod, String)>,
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
            browser: None,
            browser_frame: None,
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
type TestBeforeCall = Rc<dyn Fn(RpcMethod, &RpcCallOptions)>;

pub struct ExecutorRpc {
    pub transport: Rc<SessionTransport>,
    parked: Option<Rc<ParkedRpcCalls>>,
    journal: Option<Rc<RpcReplyJournal>>,
    journal_owner: Rc<dyn RpcJournalOwner>,
    outgoing_admission: RpcAdmission,
    incoming_admission: RpcAdmission,
    new_id: Rc<dyn Fn() -> String>,
    activity: Option<Rc<ActivityTracker>>,
    log: Rc<dyn Logger>,
    message_subscription: RefCell<Option<Subscription>>,
    owned_subscriptions: RefCell<Vec<Subscription>>,
    state: RefCell<State>,
    #[cfg(feature = "test-support")]
    test_before_call: RefCell<Option<TestBeforeCall>>,
}

impl ExecutorRpc {
    pub fn new(transport: Rc<SessionTransport>, continuity: ExecutorRpcContinuity) -> Rc<Self> {
        Self::with_logger(transport, continuity, None)
    }

    fn with_logger(
        transport: Rc<SessionTransport>,
        continuity: ExecutorRpcContinuity,
        logger: Option<Rc<dyn Logger>>,
    ) -> Rc<Self> {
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
            log: logger.unwrap_or_else(|| Rc::new(create_logger("executor-rpc"))),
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
            state.browser = None;
            state.browser_frame = None;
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

    pub fn publish_terminal_batch(&self, frames: &[TerminalNotification]) -> bool {
        !self.retired()
            && frames
                .iter()
                .map(serialize)
                .collect::<Result<Vec<_>, _>>()
                .is_ok_and(|wires| self.transport.channel.try_send_batch(wires))
    }

    pub fn publish_terminal_control(&self, frame: &TerminalNotification) {
        if !self.retired()
            && self.transport.connected()
            && let Ok(wire) = serialize(frame)
        {
            let _ = self.transport.send(wire);
        }
    }

    pub fn set_browser_handler(&self, handler: BrowserHandler) {
        self.state.borrow_mut().browser = Some(handler);
    }

    pub fn set_browser_frame_handler(&self, handler: BrowserFrameHandler) {
        self.state.borrow_mut().browser_frame = Some(handler);
    }

    pub fn offer_browser_frame(&self, frame: &BrowserFrameNotification) -> bool {
        self.transport.lane == RpcLane::Bulk
            && !self.retired()
            && serialize(frame).is_ok_and(|wire| self.transport.channel.try_send(wire))
    }

    pub fn offer_browser_metadata(&self, frame: &BrowserNotification) -> bool {
        self.transport.lane == RpcLane::Primary
            && self.active()
            && serialize(frame).is_ok_and(|wire| self.transport.channel.try_send(wire))
    }

    pub fn publish_browser_event(&self, frame: &BrowserNotification) {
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
        !self.retired()
            && test_fault::reach_blocking(fault_points::PRODUCER_OFFER, &self.transport.id)
                == Reached::Proceed
            && self.transport.channel.offer(payload)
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

    fn admit_call(
        &self,
        direction: Direction,
        method: RpcMethod,
        integration_id: &str,
    ) -> Result<Option<RpcAdmissionLease>, SessionError> {
        if method == RpcMethod::CallsReconcile {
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
                && seen.insert((method, integration_id.to_owned()))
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
                "terminal" | "terminal-detach" | "producer" | "producer-ack" | "browser"
            )
        {
            return Err(protocol_error("Primary notification on the bulk lane"));
        }
        if self.transport.lane == RpcLane::Primary && kind == "browser-frame" {
            return Err(protocol_error("Bulk notification on the primary lane"));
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
            "browser" => {
                let handler = self.state.borrow().browser.clone();
                if let Some(handler) = handler {
                    let notification = parse_browser_notification(&frame)
                        .map_err(|error| Rc::new(error) as SessionError)?;
                    handler(notification)?;
                }
                return Ok(());
            }
            "browser-frame" => {
                let handler = self.state.borrow().browser_frame.clone();
                if let Some(handler) = handler {
                    let notification = parse_browser_frame_notification(&frame)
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
                let Some(method) = RpcMethod::parse(method) else {
                    return self.refuse_unknown_request(id, seq);
                };
                self.receive_request(
                    ExecutorRpcRequest {
                        id: id.to_owned(),
                        seq,
                        integration_id: integration_id.to_owned(),
                        method,
                        request: opaque_field(&frame, "request"),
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
}

fn rpc_activity(method: RpcMethod) -> String {
    format!("rpc {}", method.as_str())
}

enum Direction {
    Incoming,
    Outgoing,
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod coverage_tests {
    use garcon_test_doubles::{LogLevel, RecordingLogger};
    use std::time::Duration;

    use futures::channel::oneshot;
    use garcon_interface::errors::{
        AgentCallError, AgentIntegrationError, AgentIntegrationErrorCode,
    };
    use garcon_js::json::parse;
    use serde_json::json;

    use crate::rpc_journal::RpcReplyJournalOptions;

    use super::tests::{pair, pair_with_loggers};
    use super::*;

    #[tokio::test]
    async fn provider_parse_failures_are_sanitized_and_logged_only_at_the_throwing_rpc() {
        tokio::task::LocalSet::new()
            .run_until(async {
                for method in [RpcMethod::SingleQueryRun, RpcMethod::ExecutionStart] {
                    let journal = RpcReplyJournal::new(RpcReplyJournalOptions::default());
                    let controller_log = Rc::new(RecordingLogger::default());
                    let worker_log = Rc::new(RecordingLogger::default());
                    let (controller, worker) = pair_with_loggers(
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
                        Some(controller_log.clone()),
                        Some(worker_log.clone()),
                    );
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
                    assert!(controller_log.messages(LogLevel::Warn).is_empty());
                    let log = worker_log.messages(LogLevel::Warn);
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
                            "method": method.as_str(), "reason": "Malformed data"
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
                        RpcMethod::ProjectsInspect,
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
                    RpcMethod::ForkingFork,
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
}
