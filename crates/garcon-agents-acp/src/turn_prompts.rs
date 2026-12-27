use std::cell::{Cell, RefCell};
use std::error::Error;
use std::future::Future;
use std::rc::Rc;
use std::time::Duration;

use futures::FutureExt;
use futures::future::{LocalBoxFuture, Shared};
use garcon_base::event_loop::spawn_started;
use garcon_interface::resources::ExecutorResult;
use garcon_interface::services::{AgentSteerFailureOutcome, AgentSteerResult};
use garcon_js::json::is_truthy;
use indexmap::{IndexMap, IndexSet};
use serde_json::{Map, Value};
use tokio::sync::oneshot;
use tokio::task::{JoinHandle, spawn_local};

use super::errors::{as_rpc_error, boxed, plain_error, shared_error};
use super::policy::{
    AcpPredecessorOutcome, AcpSteerDelivery, AcpSteerRefusal, AcpSteeringProtocol,
    AcpTerminalStatus, AcpTurnSteering,
};
use super::protocol::{AcpJsonRpcId, AcpSessionPromptResult};
use super::runtime_helpers::{await_microtask, humanize_error};
use super::timers::delay;
use super::transport::{AcpReply, ReplyCallback, RequestIdCallback, SentCallback};

const UNCONFIRMED: &str = "The prompt ended without confirming the steering input";
const DROPPED: &str = "The turn ended before the agent took the steering input";
const CONTRADICTORY: &str = "The agent gave conflicting evidence about the steering input";

type DrainResult = Result<(), Rc<dyn Error>>;
type Drained = Shared<LocalBoxFuture<'static, DrainResult>>;
type SteerSlot = Shared<LocalBoxFuture<'static, ()>>;
type BoundaryCallback = Rc<dyn Fn(AcpPromptBoundary<'_>) -> ExecutorResult<()>>;

pub enum AcpPromptBoundary<'a> {
    Terminal {
        failure: Option<&'a str>,
        succeeded: bool,
    },
    Provisional,
    Superseded,
    RefusedAfterPredecessor,
}

pub struct AcpTurnPromptEvents {
    pub steering: Option<Rc<dyn AcpSteeringProtocol>>,
    pub delivery: Option<Rc<dyn AcpTurnSteering>>,
    pub terminal_status: Option<Rc<dyn AcpTerminalStatus>>,
    pub take_failure: Rc<dyn Fn() -> ExecutorResult<Option<String>>>,
    pub on_boundary: BoundaryCallback,
    pub on_steerable: Rc<dyn Fn()>,
}

pub struct AcpSteerWrite {
    pub on_sent: SentCallback,
    pub on_reply: ReplyCallback,
    pub on_request_id: RequestIdCallback,
}

struct Decision {
    settle: RefCell<Option<oneshot::Sender<AgentSteerResult>>>,
    timer: Cell<Option<JoinHandle<()>>>,
}

impl Decision {
    fn resolve(&self, result: AgentSteerResult) {
        if let Some(settle) = self.settle.borrow_mut().take() {
            let _ = settle.send(result);
        }
        if let Some(timer) = self.timer.take() {
            timer.abort();
        }
    }

    fn resolved(&self) -> bool {
        self.settle.borrow().is_none()
    }
}

struct Overlap {
    predecessor: u64,
    written: Rc<Cell<bool>>,
    decision: Rc<Decision>,
    predecessor_ended: Cell<bool>,
    awaiting_late_reply: Cell<bool>,
}

impl Overlap {
    fn submitted(&self) -> bool {
        self.written.get() && self.predecessor_ended.get()
    }

    fn finish_predecessor(&self) {
        self.predecessor_ended.set(true);
        if self.written.get() {
            self.decision.resolve(AgentSteerResult::Submitted);
        }
    }
}

struct DeliverySteer {
    predecessor: Option<u64>,
    wire_id: RefCell<Option<AcpJsonRpcId>>,
    written: Cell<bool>,
    echoed: Cell<bool>,
    awaiting_late_reply: Cell<bool>,
    decision: Rc<Decision>,
}

#[derive(Clone)]
enum Steering {
    Prompt,
    Supersession(Rc<Overlap>),
    Delivery(Rc<DeliverySteer>),
}

#[derive(Default)]
struct TurnState {
    next_id: u64,
    open: IndexSet<u64>,
    closed: bool,
    failure: Option<String>,
    slot: Option<Rc<SteerSlot>>,
    unrepresented_steers: usize,
    overlap: Option<Rc<Overlap>>,
    steers: IndexMap<u64, Rc<DeliverySteer>>,
    wire_ids: Vec<AcpJsonRpcId>,
}

impl TurnState {
    fn completed_prompt(&self, reply: AcpReply<'_>) -> bool {
        self.open.is_empty()
            && self.unrepresented_steers == 0
            && self.failure.is_none()
            && matches!(reply, AcpReply::Result(result) if result["stopReason"] == "end_turn")
    }
}

struct Inner {
    events: AcpTurnPromptEvents,
    state: RefCell<TurnState>,
    drain: Cell<Option<oneshot::Sender<DrainResult>>>,
    drained: Drained,
}

#[derive(Clone)]
pub struct AcpTurnPrompts(Rc<Inner>);

#[derive(Clone, Copy)]
pub(super) struct SteerTimeout {
    duration: Duration,
    reported_ms: f64,
}

impl SteerTimeout {
    pub(super) fn new(ms: f64) -> Self {
        Self {
            duration: delay(ms),
            reported_ms: ms,
        }
    }
}

impl Default for SteerTimeout {
    fn default() -> Self {
        let duration = Duration::from_secs(15);
        Self {
            duration,
            reported_ms: duration.as_millis() as f64,
        }
    }
}

impl AcpTurnPrompts {
    pub fn new(events: AcpTurnPromptEvents) -> Self {
        let (drain, ready) = oneshot::channel();
        let drained: LocalBoxFuture<'static, DrainResult> = Box::pin(async move {
            ready
                .await
                .unwrap_or_else(|_| Err(shared_error("ACP turn prompts closed")))
        });
        Self(Rc::new(Inner {
            events,
            state: RefCell::new(TurnState::default()),
            drain: Cell::new(Some(drain)),
            drained: drained.shared(),
        }))
    }

    pub fn closed(&self) -> bool {
        let state = self.0.state.borrow();
        state.closed || state.failure.is_some()
    }

    pub fn awaiting_late_reply(&self) -> bool {
        let state = self.0.state.borrow();
        state
            .overlap
            .as_ref()
            .is_some_and(|overlap| overlap.awaiting_late_reply.get())
            || state
                .steers
                .values()
                .any(|steer| steer.awaiting_late_reply.get())
    }

    pub fn run<S, F>(&self, initial: S) -> impl Future<Output = ExecutorResult<()>> + use<S, F>
    where
        S: FnOnce(ReplyCallback) -> F,
        F: Future<Output = ExecutorResult<AcpSessionPromptResult>> + 'static,
    {
        self.track(|on_reply, _| initial(on_reply), None, Steering::Prompt);
        let drained = self.0.drained.clone();
        async move { drained.await.map_err(|error| boxed(&error)) }
    }

    pub fn with_steer_slot<D, F>(
        &self,
        deliver: D,
    ) -> impl Future<Output = ExecutorResult<AgentSteerResult>> + use<D, F>
    where
        D: FnOnce() -> F + 'static,
        F: Future<Output = ExecutorResult<AgentSteerResult>> + 'static,
    {
        let (release, released) = oneshot::channel();
        let slot: LocalBoxFuture<'static, ()> = Box::pin(async move {
            let _ = released.await;
        });
        let slot = Rc::new(slot.shared());
        let previous = {
            let mut state = self.0.state.borrow_mut();
            state.unrepresented_steers += 1;
            state.slot.replace(Rc::clone(&slot))
        };
        let guard = SteerSlotGuard {
            turn: self.clone(),
            slot,
            release: Some(release),
        };
        let delivered = match previous {
            None => deliver().boxed_local(),
            Some(previous) => async move {
                previous.as_ref().clone().await;
                deliver().await
            }
            .boxed_local(),
        };
        let (complete, completed) = oneshot::channel();
        spawn_started(async move {
            let result = await_microtask(delivered).await;
            drop(guard);
            let _ = complete.send(result);
        });
        async move {
            completed
                .await
                .unwrap_or_else(|_| Err(plain_error("ACP steering delivery closed")))
        }
    }

    pub fn steer<S, F>(
        &self,
        send: S,
        timeout_ms: f64,
    ) -> impl Future<Output = AgentSteerResult> + use<S, F>
    where
        S: FnOnce(AcpSteerWrite) -> F,
        F: Future<Output = ExecutorResult<AcpSessionPromptResult>> + 'static,
    {
        self.steer_with_timeout(send, SteerTimeout::new(timeout_ms))
    }

    pub(super) fn steer_with_timeout<S, F>(
        &self,
        send: S,
        timeout: SteerTimeout,
    ) -> impl Future<Output = AgentSteerResult> + use<S, F>
    where
        S: FnOnce(AcpSteerWrite) -> F,
        F: Future<Output = ExecutorResult<AcpSessionPromptResult>> + 'static,
    {
        {
            let mut state = self.0.state.borrow_mut();
            if state.slot.is_some() && state.unrepresented_steers > 0 {
                state.unrepresented_steers -= 1;
            }
        }
        let (settle, settled) = oneshot::channel();
        let decision = Rc::new(Decision {
            settle: RefCell::new(Some(settle)),
            timer: Cell::new(None),
        });
        let (steering, on_sent) = if self.0.events.delivery.is_some() {
            self.prepare_delivery(&decision)
        } else {
            self.prepare_supersession(&decision)
        };
        self.track(
            |on_reply, on_request_id| {
                send(AcpSteerWrite {
                    on_sent,
                    on_reply,
                    on_request_id,
                })
            },
            Some(Rc::clone(&decision)),
            steering.clone(),
        );
        if !decision.resolved() {
            let deadline = tokio::time::sleep(timeout.duration);
            let timer = spawn_local({
                let decision = Rc::clone(&decision);
                async move {
                    deadline.await;
                    match steering {
                        Steering::Prompt => {}
                        Steering::Supersession(overlap) => overlap.awaiting_late_reply.set(true),
                        Steering::Delivery(steer) => steer.awaiting_late_reply.set(true),
                    }
                    let timeout = garcon_js::number_to_string(timeout.reported_ms);
                    decision.resolve(unconfirmed(format!(
                        "The agent did not confirm the steering input within {timeout}ms"
                    )));
                }
            });
            decision.timer.set(Some(timer));
        }
        async move { settled.await.unwrap_or_else(|_| unconfirmed(UNCONFIRMED)) }
    }

    pub fn observe_delivery(&self, update: &Map<String, Value>) -> bool {
        let Some(delivery) = self.0.events.delivery.as_deref() else {
            return false;
        };
        let Some(wire_id) = delivery.echoed_request(update) else {
            return false;
        };
        let steer = {
            let state = self.0.state.borrow();
            let Some(steer) = state
                .steers
                .values()
                .find(|steer| steer.wire_id.borrow().as_ref() == Some(&wire_id))
            else {
                return state.wire_ids.contains(&wire_id);
            };
            Rc::clone(steer)
        };
        steer.echoed.set(true);
        steer.written.set(true);
        let awaited = steer.awaiting_late_reply.replace(false);
        steer.decision.resolve(AgentSteerResult::Accepted);
        if awaited && self.turn_prompt_open() {
            (self.0.events.on_steerable)();
        }
        true
    }

    fn prepare_supersession(&self, decision: &Rc<Decision>) -> (Steering, SentCallback) {
        let written = Rc::new(Cell::new(false));
        let overlap = {
            let mut state = self.0.state.borrow_mut();
            let overlap = state.open.first().map(|&predecessor| {
                Rc::new(Overlap {
                    predecessor,
                    written: Rc::clone(&written),
                    decision: Rc::clone(decision),
                    predecessor_ended: Cell::new(false),
                    awaiting_late_reply: Cell::new(false),
                })
            });
            state.overlap = overlap.clone();
            overlap
        };
        let on_sent: SentCallback = Rc::new({
            let overlap = overlap.clone();
            let decision = Rc::clone(decision);
            move || {
                written.set(true);
                if overlap
                    .as_ref()
                    .is_none_or(|overlap| overlap.predecessor_ended.get())
                {
                    decision.resolve(AgentSteerResult::Submitted);
                }
                Ok(())
            }
        });
        let steering = overlap.map_or(Steering::Prompt, Steering::Supersession);
        (steering, on_sent)
    }

    fn prepare_delivery(&self, decision: &Rc<Decision>) -> (Steering, SentCallback) {
        let steer = Rc::new(DeliverySteer {
            predecessor: self.0.state.borrow().open.first().copied(),
            wire_id: RefCell::new(None),
            written: Cell::new(false),
            echoed: Cell::new(false),
            awaiting_late_reply: Cell::new(false),
            decision: Rc::clone(decision),
        });
        let on_sent: SentCallback = Rc::new({
            let steer = Rc::clone(&steer);
            move || {
                steer.written.set(true);
                Ok(())
            }
        });
        (Steering::Delivery(steer), on_sent)
    }

    fn track<F>(
        &self,
        send: impl FnOnce(ReplyCallback, RequestIdCallback) -> F,
        decision: Option<Rc<Decision>>,
        steering: Steering,
    ) where
        F: Future<Output = ExecutorResult<AcpSessionPromptResult>> + 'static,
    {
        let id = {
            let mut state = self.0.state.borrow_mut();
            state.next_id += 1;
            let id = state.next_id;
            state.open.insert(id);
            if let Steering::Delivery(steer) = &steering {
                state.steers.insert(id, Rc::clone(steer));
            }
            id
        };
        let turn = self.clone();
        let on_reply: ReplyCallback = Rc::new(move |reply| {
            turn.reply(id, reply, decision.as_deref(), &steering);
            Ok(())
        });
        let turn = self.clone();
        let on_request_id: RequestIdCallback = Rc::new(move |wire_id| turn.on_wire_id(id, wire_id));
        let pending = send(Rc::clone(&on_reply), on_request_id);
        spawn_local(async move {
            if let Err(error) = pending.await {
                let _ = on_reply(AcpReply::Error(error.as_ref()));
            }
        });
    }

    fn on_wire_id(&self, id: u64, wire_id: AcpJsonRpcId) {
        let mut state = self.0.state.borrow_mut();
        let Some(steer) = state.steers.get(&id) else {
            return;
        };
        *steer.wire_id.borrow_mut() = Some(wire_id.clone());
        state.wire_ids.push(wire_id);
    }

    fn reply(&self, id: u64, reply: AcpReply<'_>, decide: Option<&Decision>, steering: &Steering) {
        {
            let mut state = self.0.state.borrow_mut();
            if !state.open.shift_remove(&id) {
                return;
            }
            state.steers.shift_remove(&id);
        }
        match steering {
            Steering::Delivery(steer) => self.on_delivery_reply(reply, steer),
            Steering::Supersession(overlap) => self.on_reply(id, reply, decide, Some(overlap)),
            Steering::Prompt => self.on_reply(id, reply, decide, None),
        }
    }

    fn on_delivery_reply(&self, reply: AcpReply<'_>, steer: &DeliverySteer) {
        let outcome = self
            .settle_delivery(reply, steer)
            .unwrap_or_else(|error| self.failed_decision(error.as_ref()));
        if !matches!(outcome, AgentSteerResult::Accepted) {
            self.0.state.borrow_mut().unrepresented_steers += 1;
        }
        let awaited = steer.awaiting_late_reply.replace(false);
        steer.decision.resolve(outcome);
        self.close_if_drained();
        if awaited && self.turn_prompt_open() {
            (self.0.events.on_steerable)();
        }
    }

    fn failed_decision(&self, error: &(dyn Error + 'static)) -> AgentSteerResult {
        let message = humanize_error(error);
        self.0
            .state
            .borrow_mut()
            .failure
            .get_or_insert_with(|| message.clone());
        unconfirmed(message)
    }

    pub(super) fn any_prompt_open(&self) -> bool {
        !self.0.state.borrow().open.is_empty()
    }

    pub(super) fn turn_prompt_open(&self) -> bool {
        let state = self.0.state.borrow();
        state
            .open
            .iter()
            .any(|open| !state.steers.contains_key(open))
    }

    fn record_failure(&self, failure: String) -> ExecutorResult<()> {
        if self.0.state.borrow().failure.is_some() {
            return Ok(());
        }
        self.0.state.borrow_mut().failure = Some(failure.clone());
        (self.0.events.on_boundary)(AcpPromptBoundary::Terminal {
            failure: Some(&failure),
            succeeded: false,
        })
    }

    fn terminal_failure(&self, result: &AcpSessionPromptResult) -> Option<String> {
        self.0
            .events
            .terminal_status
            .as_deref()
            .and_then(|terminal| terminal.failure_reason(result))
    }

    fn settle_delivery(
        &self,
        reply: AcpReply<'_>,
        steer: &DeliverySteer,
    ) -> ExecutorResult<AgentSteerResult> {
        let delivery = self.0.events.delivery.as_deref();
        let running = steer
            .predecessor
            .is_some_and(|predecessor| self.0.state.borrow().open.contains(&predecessor));
        let echoed = steer.echoed.get();
        match reply {
            AcpReply::Error(error) => {
                let message = humanize_error(error);
                if echoed {
                    return Err(plain_error(message));
                }
                let rpc = as_rpc_error(error);
                let refusal =
                    rpc.and_then(|rpc| delivery.and_then(|delivery| delivery.refusal(rpc)));
                if let Some(refusal) = refusal {
                    return Ok(refused(refusal, message));
                }
                if rpc.is_none() && !steer.written.get() {
                    return Ok(not_delivered(message));
                }
                if !running {
                    self.record_failure(message.clone())?;
                }
                Ok(unconfirmed(message))
            }
            AcpReply::Result(result) => {
                steer.written.set(true);
                let delivered = delivery.and_then(|delivery| delivery.delivered(result));
                if echoed && delivered == Some(AcpSteerDelivery::Dropped) {
                    return Err(plain_error(CONTRADICTORY));
                }
                if echoed || delivered == Some(AcpSteerDelivery::Absorbed) {
                    return Ok(AgentSteerResult::Accepted);
                }
                if delivered == Some(AcpSteerDelivery::Dropped) {
                    return Ok(not_delivered(DROPPED));
                }
                if running {
                    return Ok(unconfirmed(CONTRADICTORY));
                }
                if result.get("stopReason").and_then(Value::as_str) == Some("cancelled") {
                    return Ok(unconfirmed(UNCONFIRMED));
                }
                if let Some(failure) = self.terminal_failure(result) {
                    self.record_failure(failure.clone())?;
                    return Ok(unconfirmed(failure));
                }
                if !result.get("stopReason").is_some_and(is_truthy) {
                    self.record_failure(UNCONFIRMED.to_owned())?;
                    return Ok(unconfirmed(UNCONFIRMED));
                }
                let succeeded = self.0.state.borrow().completed_prompt(reply);
                (self.0.events.on_boundary)(AcpPromptBoundary::Terminal {
                    failure: None,
                    succeeded,
                })?;
                Ok(AgentSteerResult::Accepted)
            }
        }
    }

    fn on_reply(
        &self,
        id: u64,
        reply: AcpReply<'_>,
        decide: Option<&Decision>,
        at_send: Option<&Overlap>,
    ) {
        let overlap = self.0.state.borrow().overlap.clone();
        let successor = overlap
            .as_deref()
            .filter(|overlap| overlap.predecessor == id);
        let outcome = self
            .settle_reply(reply, at_send, successor)
            .unwrap_or_else(|error| self.failed_decision(error.as_ref()));
        let rejected = matches!(outcome, AgentSteerResult::Rejected { .. });
        if let Some(decide) = decide {
            decide.resolve(outcome);
        }
        {
            let mut state = self.0.state.borrow_mut();
            if rejected {
                state.unrepresented_steers += 1;
            }
            if let Some(overlap) = overlap
                .as_ref()
                .filter(|overlap| !rejected && state.open.contains(&overlap.predecessor))
            {
                overlap.awaiting_late_reply.set(true);
            } else {
                state.overlap = None;
            }
        }
        self.close_if_drained();
        let became_steerable = {
            let state = self.0.state.borrow();
            !state.open.is_empty()
                && state.overlap.is_none()
                && overlap.is_some_and(|overlap| overlap.awaiting_late_reply.get())
        };
        if became_steerable {
            (self.0.events.on_steerable)();
        }
    }

    fn settle_reply(
        &self,
        reply: AcpReply<'_>,
        at_send: Option<&Overlap>,
        successor: Option<&Overlap>,
    ) -> ExecutorResult<AgentSteerResult> {
        let steering = self.0.events.steering.as_deref();
        if let AcpReply::Error(error) = reply
            && at_send.is_some_and(|overlap| !overlap.submitted())
            && let Some(rpc) = as_rpc_error(error)
            && let Some(reason) = steering.and_then(|steering| steering.rejection_reason(rpc))
        {
            if at_send.is_some_and(|overlap| overlap.predecessor_ended.get()) {
                (self.0.events.on_boundary)(AcpPromptBoundary::RefusedAfterPredecessor)?;
            }
            return Ok(AgentSteerResult::Rejected {
                reason,
                message: rpc.to_string(),
            });
        }

        let candidate = (self.0.events.take_failure)()?;
        let error = match reply {
            AcpReply::Error(error) => Some(humanize_error(error)),
            AcpReply::Result(result) => candidate.or_else(|| self.terminal_failure(result)),
        };
        let has_error = error.as_ref().is_some_and(|error| !error.is_empty());
        let predecessor = match (successor, steering, reply) {
            (Some(_), Some(protocol), AcpReply::Result(result)) if !has_error => {
                protocol.predecessor_outcome(result)
            }
            _ => AcpPredecessorOutcome::Inconclusive,
        };
        if predecessor == AcpPredecessorOutcome::Superseded {
            (self.0.events.on_boundary)(AcpPromptBoundary::Superseded)?;
        } else {
            let state = self.0.state.borrow();
            let publishes_boundary = successor.is_none() || !state.open.is_empty() || has_error;
            let boundary_error = if state.failure.is_none() {
                error.as_deref()
            } else {
                None
            };
            let succeeded = !has_error && state.completed_prompt(reply);
            drop(state);
            if publishes_boundary {
                let boundary =
                    if predecessor == AcpPredecessorOutcome::Completed && successor.is_some() {
                        AcpPromptBoundary::Provisional
                    } else {
                        AcpPromptBoundary::Terminal {
                            failure: boundary_error,
                            succeeded,
                        }
                    };
                (self.0.events.on_boundary)(boundary)?;
            }
        }
        let mut state = self.0.state.borrow_mut();
        if has_error && state.failure.is_none() {
            state.failure.clone_from(&error);
        }
        if let Some(successor) = successor
            && state.failure.is_none()
            && predecessor != AcpPredecessorOutcome::Inconclusive
        {
            successor.finish_predecessor();
        }
        if state.failure.is_none()
            && let AcpReply::Result(result) = reply
            && result
                .get("stopReason")
                .is_some_and(|reason| is_truthy(reason) && reason.as_str() != Some("cancelled"))
        {
            return Ok(AgentSteerResult::Accepted);
        }
        Ok(unconfirmed(error.unwrap_or_else(|| UNCONFIRMED.to_owned())))
    }

    fn close_if_drained(&self) {
        let result = {
            let mut state = self.0.state.borrow_mut();
            if state.closed || !state.open.is_empty() || state.slot.is_some() {
                return;
            }
            state.closed = true;
            state
                .failure
                .as_deref()
                .map_or(Ok(()), |reason| Err(shared_error(reason)))
        };
        if let Some(drain) = self.0.drain.take() {
            let _ = drain.send(result);
        }
    }
}

struct SteerSlotGuard {
    turn: AcpTurnPrompts,
    slot: Rc<SteerSlot>,
    release: Option<oneshot::Sender<()>>,
}

impl Drop for SteerSlotGuard {
    fn drop(&mut self) {
        let mut state = self.turn.0.state.borrow_mut();
        if state
            .slot
            .as_ref()
            .is_some_and(|slot| Rc::ptr_eq(slot, &self.slot))
        {
            state.slot = None;
        }
        drop(state);
        if let Some(release) = self.release.take() {
            let _ = release.send(());
        }
        self.turn.close_if_drained();
    }
}

fn unconfirmed(message: impl Into<String>) -> AgentSteerResult {
    AgentSteerResult::Failed {
        outcome: AgentSteerFailureOutcome::Unknown,
        message: message.into(),
    }
}

fn not_delivered(message: impl Into<String>) -> AgentSteerResult {
    AgentSteerResult::Failed {
        outcome: AgentSteerFailureOutcome::NotSent,
        message: message.into(),
    }
}

fn refused(refusal: AcpSteerRefusal, message: String) -> AgentSteerResult {
    match refusal {
        AcpSteerRefusal::Rejected(reason) => AgentSteerResult::Rejected { reason, message },
        AcpSteerRefusal::NotSent => not_delivered(message),
    }
}

#[cfg(test)]
mod tests;
