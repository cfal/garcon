use std::cell::{Cell, RefCell};
use std::error::Error;
use std::rc::Rc;

use garcon_base::panic_containment::{contain_future, contain_sync, defer, test_fault};
use garcon_interface::errors::{AgentCallError, AgentDeliveryOutcome};
use garcon_js::json::{Opaque, contains_unpaired_surrogate_escape};
use serde_json::json;
use tokio::task::spawn_local;
use tokio_util::sync::CancellationToken;

use crate::failure_reason::{Failure as ReportFailure, failure_reason, is_parse_error};
use crate::message_session::SessionError;
use crate::rpc_admission::RpcAdmissionLease;
use crate::rpc_journal::{JournaledCall, RpcReplyJournal};
use crate::rpc_protocol::{
    ExecutorRpcRequest, OutstandingCallState, OutstandingCallStatus, RpcContinuity, rpc_continuity,
};
use crate::rpc_routing::{assert_rpc_lane, assert_rpc_reply_size, assert_rpc_request_size};

use super::codec::{
    ReplyFrame, call_error, controller_cli_body_token, encode_failure, frame_reply,
    parse_outstanding, protocol_error, serialize, unconfirmed_handler, undeliverable_reply,
};
use super::{
    Direction, ExecutorRpc, GuardRpcReply, ObserveUndeliveredReply, RpcHandler, RpcReplyGuard,
    RpcResult, rpc_activity,
};

pub(super) struct IncomingCall {
    pub(super) signal: CancellationToken,
    pub(super) continuity: RpcContinuity,
}

type GuardSlot = Rc<RefCell<Option<RpcReplyGuard>>>;
type ObserveSlot = Rc<RefCell<Option<Rc<dyn Fn()>>>>;

impl ExecutorRpc {
    pub(super) fn receive_request(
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
                if !matches!(sent, Ok(true)) {
                    let observer = undelivered.borrow_mut().take();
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
                    self.log.as_ref(),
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
            self.log.warn(&format!(
                "Executor call failed on malformed data: {}",
                json!({
                    "callId": frame.id, "integrationId": frame.integration_id, "method": frame.method,
                    "reason": failure_reason(ReportFailure::Error(error)),
                }),
            ));
        }
    }
}
