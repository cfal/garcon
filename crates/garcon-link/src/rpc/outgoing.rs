use std::cell::{Cell, RefCell};
use std::future::Future;
use std::rc::{Rc, Weak};
use std::time::Duration;

use futures::channel::oneshot;
use garcon_base::executor_disconnect::reconnect_timed_out;
use garcon_interface::errors::{AgentCallError, AgentDeliveryOutcome, AgentIntegrationErrorCode};
use garcon_js::json::Opaque;
use indexmap::IndexMap;
use serde::Serialize;
use serde_json::{Value, json, value::RawValue};
use tokio::task::{JoinHandle, spawn_local};
use tokio::time::{Instant, sleep_until};
use tokio_util::sync::CancellationToken;

use crate::failure_reason::{Failure as ReportFailure, failure_reason};
use crate::message_session::SessionError;
use crate::rpc_admission::{RpcAdmission, RpcAdmissionLease};
use crate::rpc_protocol::{
    OutstandingCall, OutstandingCallStatus, ReplyAckFrame, RpcContinuity, rpc_continuity,
};
use crate::rpc_routing::{assert_rpc_lane, assert_rpc_reply_size, assert_rpc_request_size};

use super::codec::{call_error, decode_failure, lost, protocol_error, serialize};
use super::{
    DEFAULT_RPC_TIMEOUT_MS, Direction, ExecutorRpc, LateResultHandler, RpcCallOptions, RpcResult,
    RpcTimeout,
};

pub(super) const REPLY_ACK_DELAY_MS: u64 = 250;
const REPLY_ACK_BATCH: usize = 1024;

const CANCELLED_AFTER_SEND: &str = "The request was cancelled after it was sent to the executor.";

pub(super) struct OutgoingCall {
    id: String,
    integration_id: String,
    method: String,
    request: Opaque,
    raw_request: Option<Box<RawValue>>,
    pub(super) journaled: bool,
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

    pub(super) fn finish(&self, result: RpcResult) {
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

    pub(super) fn park(&self, call: Rc<OutgoingCall>) {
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

pub(super) struct LateResult {
    admission: Option<RpcAdmissionLease>,
    receive: LateResultHandler,
    pub(super) lost: Option<Rc<dyn Fn()>>,
}

impl LateResult {
    pub(super) fn release(&self) {
        if let Some(lease) = &self.admission {
            lease.release();
        }
    }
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

impl ExecutorRpc {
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

    pub(super) fn receive_reply(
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
}
