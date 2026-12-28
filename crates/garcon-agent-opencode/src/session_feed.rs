use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    rc::Rc,
};

use garcon_interface::{abort_signal::AbortSignal, resources::ExecutorResult};
use indexmap::IndexSet;
use serde_json::{Value, json};
use tokio::sync::{Notify, oneshot};
use tokio_util::sync::{CancellationToken, DropGuard};

use crate::{errors::error, sdk_result::OpenCodeSdkResult};

mod background;
use background::{Background, Job};

#[cfg(test)]
mod tests;

#[derive(Default)]
pub(super) struct SessionFeed(RefCell<HashMap<String, Execution>>);

pub(super) struct Submission {
    feed: Rc<SessionFeed>,
    session: String,
    input: String,
    pub settlement: Rc<Notify>,
    terminal: oneshot::Receiver<ExecutorResult<Value>>,
}

impl Drop for Submission {
    fn drop(&mut self) {
        let mut turns = self.feed.0.borrow_mut();
        if turns
            .get(&self.session)
            .is_some_and(|turn| turn.input == self.input)
            && let Some(turn) = turns.remove(&self.session)
        {
            if turn.terminal.is_some() {
                turn.lost.cancel();
            }
            turn.finished.cancel();
        }
    }
}

impl Submission {
    pub(super) async fn wait(mut self, signal: &AbortSignal) -> ExecutorResult<OpenCodeSdkResult> {
        let data = tokio::select! {
            biased;
            ()=signal.token().cancelled()=>return Err(signal.abort_reason().into()),
            result=&mut self.terminal=>result??,
        };
        Ok(OpenCodeSdkResult::success(data, 200))
    }
}

pub(super) struct Interrupt {
    feed: Rc<SessionFeed>,
    session: String,
    mutation_started: bool,
    stopping: Rc<Cell<bool>>,
    pub input: String,
    pub steers: Vec<String>,
    parent_attempt: Option<CancellationToken>,
    cancelled_jobs: HashSet<String>,
    requested_inputs: HashSet<(String, String)>,
    pub failed_children: HashSet<String>,
    pub failed: bool,
    pub waiting: usize,
    lost: CancellationToken,
    pub finished: CancellationToken,
}

pub(super) struct InputCancellation {
    pub session: String,
    pub id: String,
    pub dispatch: Option<CancellationToken>,
    pub changed: CancellationToken,
    pub sent: Cell<bool>,
}

pub(super) enum StopAction {
    Interrupt(CancellationToken),
    CancelJob(Job),
    CheckActivity,
    AwaitDelivery,
    AwaitInputs,
    CancelInput(Rc<InputCancellation>),
    InterruptChild(String, CancellationToken),
    Done,
}

impl Drop for Interrupt {
    fn drop(&mut self) {
        self.stopping.set(false);
        if let Some(turn) = self.feed.0.borrow_mut().get_mut(&self.session)
            && Rc::ptr_eq(&turn.stopping, &self.stopping)
        {
            if self.mutation_started || !turn.pending.is_empty() {
                turn.fail(error(
                    "Error",
                    "OpenCode Stop did not finish. Some native work may still be running.",
                ));
            } else {
                turn.resolve_result();
            }
        }
    }
}

impl Interrupt {
    fn completion(&self) -> ExecutorResult<StopAction> {
        if self.lost.is_cancelled() || self.failed {
            return Err(error("Error", "Could not confirm that OpenCode stopped."));
        }
        Ok(StopAction::Done)
    }

    pub(super) fn owns_child(&self, child: &str) -> bool {
        self.feed.0.borrow().get(&self.session).is_some_and(|turn| {
            Rc::ptr_eq(&turn.stopping, &self.stopping)
                && turn.owns_child(child)
                && turn.background.can_interrupt(child)
        })
    }
}

struct Execution {
    dispatched: bool,
    stopping: Rc<Cell<bool>>,
    in_flight: HashMap<String, CancellationToken>,
    finished: CancellationToken,
    lost: CancellationToken,
    input: String,
    part: String,
    manual: bool,
    fork_notice: Option<String>,
    started: bool,
    delivered: bool,
    interrupt_waiter: Option<oneshot::Sender<String>>,
    pending: HashMap<String, String>,
    settlement: Rc<Notify>,
    input_changes: HashMap<(String, String), Rc<InputCancellation>>,
    cancelled_steers: Vec<String>,
    held_result: Option<Value>,
    uncertain: HashSet<String>,
    enqueued: HashSet<String>,
    delivered_steers: Vec<String>,
    parent: String,
    assistants: IndexSet<String>,
    retry_pending: bool,
    tools: HashMap<String, Value>,
    texts: Vec<Value>,
    background: Background,
    execution_ended: CancellationToken,
    compaction: Option<String>,
    idle_compaction: Vec<Value>,
    manual_compaction_completed: bool,
    compaction_failed: bool,
    seq: Option<u64>,
    terminal: Option<oneshot::Sender<ExecutorResult<Value>>>,
}

pub(super) fn unknown_delivery() -> Box<dyn std::error::Error> {
    error(
        "Error",
        "OpenCode steering delivery is unknown. Native work may continue.",
    )
}

fn invalid() -> Box<dyn std::error::Error> {
    error(
        "Error",
        "OpenCode execution ownership could not be verified. Reload the session after native work settles.",
    )
}

fn sequence(value: &Value) -> ExecutorResult<u64> {
    garcon_js::json::as_number(value)
        .filter(|n| n.fract() == 0.0 && (0.0..=9_007_199_254_740_991.0).contains(n))
        .map(|n| n as u64)
        .ok_or_else(invalid)
}

fn required(value: &Value) -> ExecutorResult<&str> {
    value.as_str().filter(|s| !s.is_empty()).ok_or_else(invalid)
}

fn envelope(id: &str, kind: &str, data: Value) -> Value {
    json!({"payload":{"id":id,"type":kind,"properties":data}})
}

impl SessionFeed {
    pub(super) fn register(
        self: &Rc<Self>,
        session: &str,
        input: &str,
        part: &str,
        manual: bool,
        fork_notice: Option<String>,
    ) -> ExecutorResult<Submission> {
        let mut turns = self.0.borrow_mut();
        if turns.contains_key(session) {
            return Err(invalid());
        }
        let (tx, terminal) = oneshot::channel();
        let settlement = Rc::new(Notify::new());
        turns.insert(
            session.into(),
            Execution {
                dispatched: false,
                stopping: Rc::default(),
                in_flight: HashMap::new(),
                finished: CancellationToken::new(),
                lost: CancellationToken::new(),
                input: input.into(),
                part: part.into(),
                manual,
                fork_notice,
                started: false,
                delivered: false,
                interrupt_waiter: None,
                pending: HashMap::from([(input.into(), part.into())]),
                settlement: settlement.clone(),
                input_changes: HashMap::new(),
                cancelled_steers: Vec::new(),
                held_result: None,
                uncertain: HashSet::new(),
                enqueued: HashSet::new(),
                delivered_steers: Vec::new(),
                parent: input.into(),
                assistants: IndexSet::new(),
                retry_pending: false,
                tools: HashMap::new(),
                texts: Vec::new(),
                background: Background::default(),
                execution_ended: CancellationToken::new(),
                compaction: None,
                idle_compaction: vec![],
                manual_compaction_completed: false,
                compaction_failed: false,
                seq: None,
                terminal: Some(tx),
            },
        );
        Ok(Submission {
            feed: self.clone(),
            session: session.into(),
            input: input.into(),
            settlement,
            terminal,
        })
    }

    pub(super) fn set_fork_notice(
        &self,
        session: &str,
        input: &str,
        notice: Option<String>,
    ) -> ExecutorResult<()> {
        let mut turns = self.0.borrow_mut();
        let turn = turns
            .get_mut(session)
            .filter(|turn| turn.input == input && turn.terminal.is_some())
            .ok_or_else(invalid)?;
        turn.fork_notice = notice;
        Ok(())
    }

    pub(super) fn cancel_preparation(&self, session: &str, part: &str) -> bool {
        let mut turns = self.0.borrow_mut();
        if turns
            .get(session)
            .is_some_and(|turn| turn.part == part && !turn.dispatched && turn.terminal.is_some())
        {
            turns.remove(session);
            return true;
        }
        false
    }

    pub(super) fn check_dispatch(&self, session: &str, id: &str) -> ExecutorResult<()> {
        let mut turns = self.0.borrow_mut();
        let turn = turns
            .get_mut(session)
            .filter(|turn| {
                turn.terminal.is_some() && !turn.stopping.get() && turn.pending.contains_key(id)
            })
            .ok_or_else(invalid)?;
        if id == turn.input {
            if turn.started || turn.dispatched {
                return Err(invalid());
            }
            turn.dispatched = true;
        } else if !turn.owns_interval() {
            return Err(invalid());
        }
        Ok(())
    }

    pub(super) fn steer(
        &self,
        session: &str,
        input: &str,
        part: &str,
    ) -> ExecutorResult<DropGuard> {
        let mut turns = self.0.borrow_mut();
        let turn = turns
            .get_mut(session)
            .filter(|t| t.owns_interval() && !t.stopping.get() && t.terminal.is_some())
            .ok_or_else(invalid)?;
        let token = CancellationToken::new();
        turn.in_flight.retain(|_, t| !t.is_cancelled());
        turn.in_flight.insert(input.into(), token.clone());
        turn.pending.insert(input.into(), part.into());
        Ok(token.drop_guard())
    }

    pub(super) fn reject_steer(&self, session: &str, input: &str, part: &str) {
        if let Some(turn) = self.0.borrow_mut().get_mut(session)
            && turn.input != input
            && turn.pending.get(input).is_some_and(|owner| owner == part)
        {
            turn.pending.remove(input);
            turn.settled_input(session, input);
            turn.resolve_result();
        }
    }

    pub(super) fn accepted_steer(&self, session: &str, input: &str, part: &str) {
        if let Some(turn) = self.0.borrow_mut().get_mut(session)
            && turn.pending.get(input).is_some_and(|owner| owner == part)
        {
            turn.enqueued.insert(input.into());
            turn.resolve_result();
        }
    }

    pub(super) fn uncertain_steer(&self, session: &str, input: &str, part: &str) {
        if let Some(turn) = self.0.borrow_mut().get_mut(session)
            && turn.pending.get(input).is_some_and(|owner| owner == part)
            && !turn.enqueued.contains(input)
        {
            turn.uncertain.insert(input.into());
            turn.resolve_result();
        }
    }

    pub(super) fn settlement_input(
        &self,
        session: &str,
        input: &str,
    ) -> Option<Rc<InputCancellation>> {
        let mut turns = self.0.borrow_mut();
        let turn = turns.get_mut(session)?;
        if turn.input != input || turn.stopping.get() || turn.terminal.is_none() {
            return None;
        }
        let id = turn.unresolved_steer()?.to_owned();
        Some(turn.cancel_input(session.into(), id))
    }

    pub(super) fn has_submission(&self, session: &str) -> bool {
        self.0
            .borrow()
            .get(session)
            .is_some_and(|turn| turn.terminal.is_some())
    }

    pub(super) async fn interrupt_target(
        &self,
        session: &str,
        part: &str,
        signal: &AbortSignal,
    ) -> ExecutorResult<String> {
        let delivery = {
            let mut turns = self.0.borrow_mut();
            let turn = turns
                .get_mut(session)
                .filter(|t| t.part == part && t.terminal.is_some())
                .ok_or_else(invalid)?;
            if turn.owns_interval() {
                return Ok(turn.input.clone());
            }
            if turn.pending.is_empty() && turn.background.is_empty() {
                return Err(invalid());
            }
            turn.next_delivery()
        };
        tokio::select! {
            biased;
            () = signal.token().cancelled() => Err(signal.abort_reason().into()),
            result = delivery => result.map_err(|_| invalid()),
        }
    }

    pub(super) fn begin_interrupt(
        self: &Rc<Self>,
        session: &str,
        input: String,
    ) -> ExecutorResult<Interrupt> {
        let turns = self.0.borrow();
        let turn = turns
            .get(session)
            .filter(|t| {
                t.input == input && t.owns_interval() && t.terminal.is_some() && !t.stopping.get()
            })
            .ok_or_else(invalid)?;
        turn.stopping.set(true);
        Ok(Interrupt {
            feed: self.clone(),
            session: session.into(),
            mutation_started: false,
            input,
            stopping: turn.stopping.clone(),
            finished: turn.finished.clone(),
            steers: turn.pending.keys().cloned().collect(),
            parent_attempt: None,
            cancelled_jobs: HashSet::new(),
            requested_inputs: HashSet::new(),
            failed_children: HashSet::new(),
            failed: false,
            waiting: 0,
            lost: turn.lost.clone(),
        })
    }

    pub(super) async fn await_parent_delivery(
        &self,
        session: &str,
        stop: &Interrupt,
        signal: &AbortSignal,
    ) -> ExecutorResult<()> {
        let delivery = {
            let mut turns = self.0.borrow_mut();
            let turn = turns
                .get_mut(session)
                .filter(|turn| turn.input == stop.input && turn.terminal.is_some())
                .ok_or_else(invalid)?;
            if turn.delivered {
                return Ok(());
            }
            turn.next_delivery()
        };
        tokio::select! {
            biased;
            () = signal.token().cancelled() => Err(signal.abort_reason().into()),
            result = delivery => result.map(|_| ()).map_err(|_| invalid()),
        }
    }

    pub(super) fn stop_action(
        &self,
        session: &str,
        stop: &mut Interrupt,
        active: Option<bool>,
    ) -> ExecutorResult<StopAction> {
        if stop.lost.is_cancelled() || stop.finished.is_cancelled() {
            return stop.completion();
        }
        let mut turns = self.0.borrow_mut();
        let turn = turns
            .get_mut(session)
            .filter(|t| t.input == stop.input)
            .ok_or_else(invalid)?;
        if turn.terminal.is_none() {
            return stop.completion();
        }
        if turn.delivered
            && stop
                .parent_attempt
                .as_ref()
                .is_none_or(CancellationToken::is_cancelled)
        {
            stop.mutation_started = true;
            stop.parent_attempt = Some(turn.execution_ended.clone());
            return Ok(StopAction::Interrupt(turn.execution_ended.clone()));
        }
        let next = stop
            .steers
            .iter()
            .filter(|id| turn.pending.contains_key(*id))
            .map(|id| (session.to_owned(), id.clone()))
            .chain(turn.background.pending_inputs())
            .find(|key| stop.requested_inputs.insert(key.clone()));
        if let Some((owner, id)) = next {
            stop.mutation_started = true;
            return Ok(StopAction::CancelInput(turn.cancel_input(owner, id)));
        }
        if let Some(job) = turn.background.jobs.values().rev().find(|job| {
            !stop.cancelled_jobs.contains(&job.id)
                && (!job.is_child() || turn.background.can_interrupt(&job.id))
        }) {
            stop.mutation_started = true;
            stop.cancelled_jobs.insert(job.id.clone());
            return Ok(StopAction::CancelJob(job.clone()));
        }
        if let Some((child, ended)) = turn.background.running_children().find(|(id, _)| {
            !stop.failed_children.contains(*id) && turn.background.can_interrupt(id)
        }) {
            stop.mutation_started = true;
            return Ok(StopAction::InterruptChild(child.into(), ended.clone()));
        }
        if stop.waiting > 0 {
            return Ok(StopAction::AwaitInputs);
        }
        if stop.failed
            || !stop.failed_children.is_empty()
            || turn.background.running_children().next().is_some()
        {
            let message = "Could not confirm that OpenCode stopped. Native work may continue.";
            turn.fail(error("Error", message));
            return Err(error("Error", message));
        }
        if active.is_none() {
            return Ok(StopAction::CheckActivity);
        }
        if active == Some(true) || turn.started {
            return Ok(StopAction::AwaitDelivery);
        }
        turn.complete_interruption(json!(garcon_js::Clock::now_ms(&garcon_js::SystemClock)));
        Ok(StopAction::Done)
    }

    pub(super) fn project(&self, wire: Value) -> ExecutorResult<Vec<Value>> {
        let mut projected = Vec::new();
        if let Some(event) = self.project_one(&wire, &mut projected)? {
            projected.push(event);
        }
        Ok(projected)
    }

    fn project_one(
        &self,
        wire: &Value,
        projected: &mut Vec<Value>,
    ) -> ExecutorResult<Option<Value>> {
        let kind = required(&wire["type"])?;
        let data = &wire["data"];
        if kind == "server.heartbeat" {
            return Ok(Some(envelope("", kind, json!({}))));
        }
        let event = required(&wire["id"])?;
        if !data.is_object() {
            return Err(invalid());
        }
        if kind == "server.connected" {
            required(&data["stream"])?;
            return Ok(Some(envelope(event, kind, data.clone())));
        }
        let mut turns = self.0.borrow_mut();
        let Some(session) = data["sessionID"]
            .as_str()
            .or_else(|| data["form"]["sessionID"].as_str())
        else {
            return Ok(None);
        };
        if kind == "session.created"
            && let Some(parent) = data["parentID"].as_str()
        {
            if let Some(turn) = turns.get_mut(parent).filter(|turn| {
                turn.terminal.is_some() && (turn.delivered || turn.background.has_script(parent))
            }) {
                turn.background.record_child(parent, session, data);
            } else if let Some(turn) = turns.values_mut().find(|turn| {
                turn.owns_child(parent)
                    && (turn.background.can_interrupt(parent) || turn.background.has_script(parent))
            }) {
                turn.background.record_child(parent, session, data);
                return Ok(Some(envelope(
                    event,
                    kind,
                    json!({"sessionID":session,"info":{"id":session,"parentID":parent}}),
                )));
            }
            return Ok(None);
        }
        let Some(turn) = turns.get_mut(session) else {
            if let Some((root, turn)) = turns.iter_mut().find(|(_, turn)| turn.owns_child(session))
            {
                if let Err(failure) =
                    turn.background
                        .observe_child(session, kind, data, turn.stopping.get())
                {
                    turn.fail(failure);
                    return Ok(None);
                }
                turn.observe_input(session, kind, data);
                if matches!(kind, "form.created" | "permission.asked")
                    && !turn
                        .background
                        .controls(session, decision_tool(kind, data)["messageID"].as_str())
                {
                    return Ok(None);
                }
                let mut projected = decision(event, kind, data, session);
                if let Some(envelope) = &mut projected
                    && matches!(kind, "form.created" | "permission.asked")
                {
                    envelope["payload"]["properties"]["taskOwner"] =
                        json!({"sessionID":root,"partID":turn.part});
                }
                return Ok(projected);
            }
            return Ok(None);
        };
        if turn.terminal.is_none() {
            return Ok(None);
        }
        match turn.observe(wire, session, event, kind, data) {
            Ok(Some(event))
                if !turn.delivered
                    && matches!(
                        kind,
                        "session.compaction.started" | "session.compaction.ended"
                    ) =>
            {
                turn.idle_compaction.push(event);
                Ok(None)
            }
            Ok(event) => {
                if turn.delivered && !turn.idle_compaction.is_empty() {
                    if let Some(event) = event {
                        projected.push(event);
                    }
                    projected.append(&mut turn.idle_compaction);
                    return Ok(None);
                }
                Ok(event)
            }
            Err(failure) => {
                turn.fail(failure);
                Ok(None)
            }
        }
    }
}

impl Execution {
    fn next_delivery(&mut self) -> oneshot::Receiver<String> {
        let (send, receive) = oneshot::channel();
        self.interrupt_waiter = Some(send);
        receive
    }

    fn cancel_input(&mut self, session: String, id: String) -> Rc<InputCancellation> {
        self.input_changes
            .entry((session.clone(), id.clone()))
            .or_insert_with(|| {
                Rc::new(InputCancellation {
                    dispatch: self.in_flight.get(&id).cloned(),
                    session,
                    id,
                    changed: CancellationToken::new(),
                    sent: Cell::new(false),
                })
            })
            .clone()
    }

    fn observe_input(&mut self, session: &str, kind: &str, data: &Value) -> bool {
        if matches!(kind, "session.inbox.cancelled" | "session.inbox.delivered")
            && let Some(id) = data["inboxID"].as_str()
        {
            return self.settled_input(session, id);
        }
        false
    }

    fn settled_input(&mut self, session: &str, id: &str) -> bool {
        if let Some(input) = self.input_changes.remove(&(session.into(), id.into())) {
            input.changed.cancel();
            return input.sent.get();
        }
        false
    }

    fn unresolved_steer(&self) -> Option<&str> {
        let result = self.held_result.as_ref()?;
        let interrupted = result["info"]["error"]["name"] == "MessageAbortedError";
        self.pending
            .keys()
            .find(|id| (interrupted && self.enqueued.contains(*id)) || self.uncertain.contains(*id))
            .map(String::as_str)
    }

    fn resolve_result(&mut self) {
        if self.stopping.get() {
            return;
        }
        if self.unresolved_steer().is_some() {
            self.settlement.notify_one();
        } else if self.pending.is_empty()
            && let Some(result) = self.held_result.take()
        {
            self.finish(result);
        }
    }

    fn owns_interval(&self) -> bool {
        self.delivered
            || (!self.started
                && (!self.background.is_empty()
                    || self.background.running_children().next().is_some()
                    || self.held_result.is_some()))
    }

    fn current_assistant(&self) -> Option<&str> {
        self.assistants.last().map(String::as_str)
    }

    fn owns_background_decision(&self, kind: &str, data: &Value) -> bool {
        !self.background.is_empty()
            && decision_tool(kind, data)["messageID"]
                .as_str()
                .is_some_and(|id| self.assistants.contains(id))
    }

    fn complete_interruption(&mut self, completed: Value) {
        let id = self.assistants.last().unwrap_or(&self.input);
        self.finish(json!({
            "info":{"id":id,"parentID":self.parent,"role":"assistant","finish":"stop",
                "time":{"completed":completed},"error":{"name":"MessageAbortedError"}},
            "parts":self.texts
        }));
    }

    fn finish(&mut self, mut result: Value) {
        if !self.pending.is_empty() && !self.stopping.get() {
            self.held_result = Some(result);
            self.resolve_result();
        } else if let Some(tx) = self.terminal.take() {
            if !self.cancelled_steers.is_empty() {
                result["info"]["cancelledSteers"] = json!(self.cancelled_steers);
            }
            let _ = tx.send(Ok(result));
        }
    }

    fn owns_child(&self, id: &str) -> bool {
        self.terminal.is_some() && self.background.owns_child(id)
    }

    fn fail(&mut self, failure: Box<dyn std::error::Error>) {
        if self.terminal.is_none() {
            return;
        }
        self.lost.cancel();
        self.execution_ended.cancel();
        for (_, input) in self.input_changes.drain() {
            input.changed.cancel();
        }
        self.interrupt_waiter = None;
        if let Some(tx) = self.terminal.take() {
            let _ = tx.send(Err(failure));
        }
    }

    fn observe(
        &mut self,
        wire: &Value,
        session: &str,
        event: &str,
        kind: &str,
        data: &Value,
    ) -> ExecutorResult<Option<Value>> {
        if let Some(durable) = wire.get("durable") {
            let seq = sequence(&durable["seq"])?;
            if durable["aggregateID"] != session {
                return Err(invalid());
            }
            if self.seq.is_some_and(|last| seq <= last) {
                return Ok(None);
            }
            self.seq = Some(seq);
        }
        let part = |value: Value| {
            Some(envelope(
                event,
                "message.part.updated",
                json!({"sessionID":session,"part":value}),
            ))
        };
        let message = |info: Value| {
            Some(envelope(
                event,
                "message.updated",
                json!({"sessionID":session,"info":info}),
            ))
        };
        let cancellation_sent = self.observe_input(session, kind, data);
        let inbox = || required(&data["inboxID"]);
        match kind {
            "session.deleted" => {
                return Err(error(
                    "Error",
                    "The OpenCode session was deleted before the turn finished.",
                ));
            }
            "session.inbox.enqueued" => {
                let id = inbox()?;
                let item = &data["item"];
                if let Some(identity) = self.pending.get(id) {
                    if item["type"] != if self.manual { "compaction" } else { "user" } {
                        return Err(invalid());
                    }
                    if id != self.input {
                        self.enqueued.insert(id.into());
                        self.uncertain.remove(id);
                        let identity = identity.clone();
                        self.resolve_result();
                        return Ok(part(json!({"id":identity,"messageID":id,"type":"text"})));
                    }
                } else {
                    self.background
                        .enqueue(session, id, item, self.stopping.get())?;
                }
            }
            "session.execution.started" => {
                if self.started {
                    return Err(invalid());
                }
                self.held_result = None;
                self.started = true;
                self.execution_ended = CancellationToken::new();
            }
            "session.inbox.delivered" => {
                let id = inbox()?;
                if self.fork_notice.as_deref() == Some(id) {
                    self.fork_notice = None;
                    return Ok(None);
                }
                self.uncertain.remove(id);
                self.enqueued.remove(id);
                let user_input = self.pending.remove(id).is_some();
                if !user_input && !self.background.consume(session, id) {
                    return Err(invalid());
                }
                if !self.started || (!self.delivered && self.compaction.is_some()) {
                    return Err(invalid());
                }
                self.delivered = true;
                if let Some(waiter) = self.interrupt_waiter.take() {
                    let _ = waiter.send(self.input.clone());
                }
                if id == self.input {
                    if !self.manual {
                        return Ok(part(json!({"id":self.part,"messageID":id,"type":"text"})));
                    }
                } else if user_input {
                    self.parent = id.into();
                    self.delivered_steers.push(id.into());
                }
            }
            "session.inbox.cancelled" => {
                let id = inbox()?;
                if self.pending.remove(id).is_some() {
                    if id != self.input && (self.stopping.get() || self.held_result.is_some()) {
                        self.cancelled_steers.push(id.into());
                        self.resolve_result();
                        return Ok(None);
                    }
                    if cancellation_sent && self.started && !self.delivered {
                        return Err(unknown_delivery());
                    }
                    return Err(error(
                        "Error",
                        "OpenCode cancelled a pending input before delivery.",
                    ));
                }
                self.background
                    .cancel_input(session, id, self.stopping.get())?;
            }
            "session.execution.succeeded"
            | "session.execution.failed"
            | "session.execution.interrupted" => {
                self.retry_pending = false;
                self.background.clear_search(session, None);
                if !self.started {
                    return Err(invalid());
                }
                if !self.delivered {
                    if !self.stopping.get() || kind != "session.execution.succeeded" {
                        return Err(invalid());
                    }
                    self.started = false;
                    self.execution_ended.cancel();
                    self.idle_compaction.clear();
                    if let Some(waiter) = self.interrupt_waiter.take() {
                        let _ = waiter.send(self.input.clone());
                    }
                    return Ok(None);
                }
                self.execution_ended.cancel();
                self.started = false;
                self.delivered = false;
                if self.stopping.get()
                    && (!self.background.is_empty()
                        || !self.pending.is_empty()
                        || self.background.pending_inputs().next().is_some()
                        || self.background.running_children().next().is_some())
                {
                    return Ok(None);
                }
                if kind == "session.execution.interrupted" {
                    self.complete_interruption(wire["created"].clone());
                    return Ok(None);
                }
                if self.compaction_failed && self.manual {
                    return Err(error("Error", "OpenCode compaction failed"));
                }
                if kind == "session.execution.succeeded"
                    && !self.background.is_empty()
                    && !self.compaction_failed
                {
                    return Ok(None);
                }
                if self.compaction.is_some() || self.manual && !self.manual_compaction_completed {
                    return Err(error("Error", "OpenCode compaction did not complete"));
                }
                let id = self.assistants.last().unwrap_or(&self.input);
                let mut info = json!({"id":id,"parentID":self.parent,"role":"assistant","finish":"stop","time":{"completed":wire["created"]}});
                if self.compaction_failed {
                    info["finish"] = json!("error");
                    info["error"] = json!({"name":"ProviderError","data":{"message":"OpenCode compaction failed"}});
                } else if kind == "session.execution.failed" {
                    info["error"] = provider_error(&data["error"]);
                }
                self.finish(json!({"info":info,"parts":self.texts}));
            }
            "session.step.started" => {
                if self.manual || !self.delivered || self.compaction.is_some() {
                    return Err(invalid());
                }
                let id = required(&data["assistantMessageID"])?;
                let retry =
                    std::mem::take(&mut self.retry_pending) && self.current_assistant() == Some(id);
                if !retry && !self.assistants.insert(id.into()) {
                    return Err(invalid());
                }
                self.texts.clear();
                self.tools.clear();
                self.background.clear_search(session, None);
                return Ok(message(
                    json!({"id":id,"parentID":self.parent,"role":"assistant","deliveredSteers":std::mem::take(&mut self.delivered_steers)}),
                ));
            }
            "session.compaction.started" => {
                self.retry_pending = false;
                if self.compaction.is_some()
                    || (!self.delivered
                        && (!self.started || self.manual || !self.idle_compaction.is_empty()))
                {
                    return Err(invalid());
                }
                let id =
                    if self.manual && data["reason"] == "manual" && data["inputID"] == self.input {
                        self.input.clone()
                    } else if !self.manual && data["reason"] == "auto" {
                        format!("msg_{}", event.strip_prefix("evt_").ok_or_else(invalid)?)
                    } else {
                        return Err(invalid());
                    };
                self.compaction = Some(id.clone());
                return Ok(part(
                    json!({"id":id,"messageID":id,"type":"compaction","auto":!self.manual}),
                ));
            }
            "session.compaction.ended" => {
                let id = self.compaction.take().ok_or_else(invalid)?;
                if data["reason"] != if self.manual { "manual" } else { "auto" } {
                    return Err(invalid());
                }
                self.manual_compaction_completed = self.manual;
                return Ok(message(
                    json!({"id":id,"parentID":id,"role":"assistant","summary":true,"time":{"completed":wire["created"]},"finish":"stop"}),
                ));
            }
            "session.compaction.failed"
                if !self.delivered
                    && self.compaction.is_none()
                    && data["error"]["type"] == "compaction.interrupted" => {}
            "session.compaction.failed" => {
                self.compaction.take().ok_or_else(invalid)?;
                if !self.delivered {
                    self.idle_compaction.clear();
                    return Ok(None);
                }
                self.compaction_failed =
                    self.manual || data["error"]["type"] != "compaction.interrupted";
            }
            "form.created"
                if self.delivered
                    && data["form"]["metadata"]["kind"] == "websearch.provider"
                    && data["form"]["metadata"]["tool"].is_null() =>
            {
                return Ok(data["form"]["id"]
                    .as_str()
                    .filter(|id| !id.is_empty())
                    .and_then(|id| self.background.search_form(session, event, id)));
            }
            "form.created" | "permission.asked"
                if self.delivered || self.owns_background_decision(kind, data) =>
            {
                return Ok(decision(event, kind, data, session));
            }
            "form.replied" | "form.cancelled" | "permission.replied"
                if self.delivered || !self.assistants.is_empty() =>
            {
                if kind != "permission.replied"
                    && let Some(id) = data["id"].as_str()
                {
                    self.background.clear_search(session, Some(id));
                }
                return Ok(decision(event, kind, data, session));
            }
            _ if !self.delivered => {}
            _ if data["assistantMessageID"].is_string() => {
                let assistant = required(&data["assistantMessageID"])?;
                if self.current_assistant() != Some(assistant) {
                    return Err(invalid());
                }
                self.background.observe_tool(session, kind, data)?;
                match kind {
                    "session.text.ended" | "session.reasoning.ended" => {
                        let category = if kind == "session.text.ended" {
                            "text"
                        } else {
                            "reasoning"
                        };
                        let ordinal = sequence(&data["ordinal"])?;
                        let value = text_part(assistant, ordinal, category, &data["text"]);
                        if category == "text" {
                            self.texts.push(value.clone());
                        }
                        return Ok(part(value));
                    }
                    "session.tool.input.started" => {
                        let id = required(&data["id"])?;
                        self.tools.insert(
                            id.into(),
                            json!({"type":"tool","name":data["name"],"id":id,"state":{}}),
                        );
                    }
                    "session.tool.called" => {
                        let tool = self
                            .tools
                            .get_mut(required(&data["id"])?)
                            .ok_or_else(invalid)?;
                        tool["state"]["input"] = data["input"].clone();
                    }
                    "session.tool.progress" => return Ok(self.background.ready_search(session)),
                    "session.tool.success" | "session.tool.failed" => {
                        let mut tool = self
                            .tools
                            .remove(required(&data["id"])?)
                            .ok_or_else(invalid)?;
                        let state = &mut tool["state"];
                        state["status"] = json!(if kind == "session.tool.success" {
                            "completed"
                        } else {
                            "error"
                        });
                        for key in ["content", "metadata", "error"] {
                            state[key] = data[key].clone();
                        }
                        let value = tool_part(assistant, &tool)?;
                        return Ok(part(value));
                    }
                    "session.retry.scheduled" => {
                        self.retry_pending = true;
                        return Ok(Some(envelope(
                            event,
                            "session.status",
                            json!({"sessionID":session,"status":{"type":"retry","message":reason(&data["error"]),"attempt":data["attempt"],"next":data["at"]}}),
                        )));
                    }
                    _ => {}
                }
            }
            _ => {}
        }
        Ok(None)
    }
}

fn decision_tool<'a>(kind: &str, data: &'a Value) -> &'a Value {
    match kind {
        "permission.asked" => &data["source"],
        "form.created" => &data["form"]["metadata"]["tool"],
        _ => &Value::Null,
    }
}

fn unsupported_form(event: &str, session: &str, id: &str, assistant: Option<&str>) -> Value {
    envelope(
        event,
        "question.asked",
        json!({
            "id":id, "sessionID":session, "tool":{"messageID":assistant}
        }),
    )
}

fn decision(event: &str, kind: &str, data: &Value, session: &str) -> Option<Value> {
    let tool = decision_tool(kind, data);
    match kind {
        "permission.asked" => Some(envelope(
            event,
            kind,
            json!({
                "id":data["id"],"sessionID":session,"permission":data["action"],"patterns":data["resources"],
                "always":data["save"],"metadata":data["metadata"],
                "tool":{"messageID":tool["messageID"],"callID":tool["id"]}
            }),
        )),
        "permission.replied" => Some(envelope(event, kind, data.clone())),
        "form.replied" | "form.cancelled" => Some(envelope(
            event,
            kind,
            json!({"id":data["id"],"sessionID":session}),
        )),
        "form.created" if data["form"]["metadata"]["kind"] != "question" => {
            let id = data["form"]["id"].as_str().filter(|id| !id.is_empty())?;
            Some(unsupported_form(
                event,
                session,
                id,
                tool["messageID"].as_str(),
            ))
        }
        "form.created" => {
            let form = &data["form"];
            let questions=form["fields"].as_array().and_then(|fields|fields.iter().enumerate().map(|(index,field)|{
                if field["key"]!=format!("q{index}") || !matches!(field["type"].as_str(),Some("string"|"multiselect")) ||
                    !field["options"].as_array()?.iter().all(|option|option["label"].is_string()&&option["value"]==option["label"]){
                    return None;
                }
                Some(json!({"question":field["description"],"header":field["title"],"multiple":field["type"]=="multiselect","options":field["options"]}))
            }).collect::<Option<Vec<_>>>());
            Some(envelope(
                event,
                "question.asked",
                json!({"id":form["id"],"sessionID":session,
                "tool":{"messageID":tool["messageID"],"callID":tool["id"]},"questions":questions}),
            ))
        }
        _ => None,
    }
}

fn reason(failure: &Value) -> &str {
    failure["message"]
        .as_str()
        .filter(|message| !message.is_empty())
        .unwrap_or("OpenCode session failed")
}

fn provider_error(failure: &Value) -> Value {
    if failure["type"] == "aborted" || failure["type"] == "compaction.interrupted" {
        return json!({"name":"MessageAbortedError"});
    }
    json!({"name":"ProviderError","data":{"message":reason(failure)}})
}

fn text_part(id: &str, ordinal: u64, kind: &str, text: &Value) -> Value {
    json!({"id":format!("{id}/{kind}/{ordinal}"),"messageID":id,"type":kind,"text":text})
}

fn tool_part(id: &str, tool: &Value) -> ExecutorResult<Value> {
    let call = required(&tool["id"])?;
    let mut state = tool["state"].clone();
    if state["status"] == "completed" {
        let output = state["content"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|item| item["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n");
        state["output"] = json!(output);
    } else if state["status"] == "error" {
        state["error"] = json!(reason(&state["error"]));
    }
    Ok(
        json!({"id":format!("{id}/tool/{call}"),"messageID":id,"type":"tool","tool":required(&tool["name"])?,"callID":call,"state":state}),
    )
}

pub(super) fn stored_message(message: &Value) -> ExecutorResult<Value> {
    let id = required(&message["id"])?;
    let created = &message["time"]["created"];
    let mut info = json!({"id":id,"time":message["time"],"role":"assistant"});
    let mut parts = vec![];
    match required(&message["type"])? {
        "user" => {
            info["role"] = json!("user");
            parts.push(text_part(id, 0, "text", &message["text"]));
            for file in message["files"].as_array().into_iter().flatten() {
                let mime = required(&file["mime"])?;
                let data = file["data"].as_str().ok_or_else(invalid)?;
                parts.push(json!({"type":"file","filename":file["name"],"mime":mime,"url":format!("data:{mime};base64,{data}")}));
            }
        }
        "assistant" => {
            info["finish"] = message["finish"].clone();
            if !message["error"].is_null() {
                info["error"] = provider_error(&message["error"]);
            }
            let mut text = 0;
            let mut reasoning = 0;
            for item in message["content"].as_array().ok_or_else(invalid)? {
                match required(&item["type"])? {
                    "tool" => parts.push(tool_part(id, item)?),
                    kind @ ("text" | "reasoning") => {
                        let ordinal = if kind == "text" {
                            &mut text
                        } else {
                            &mut reasoning
                        };
                        parts.push(text_part(id, *ordinal, kind, &item["text"]));
                        *ordinal += 1;
                    }
                    _ => return Err(invalid()),
                }
            }
        }
        "compaction" => {
            info["summary"] = json!(true);
            info["compactionReason"] = message["reason"].clone();
            if message["status"] == "completed" {
                info["finish"] = json!("stop");
                info["time"]["completed"] = created.clone();
            } else if message["status"] == "failed" {
                info["error"] = provider_error(&message["error"]);
            }
        }
        "idle" | "synthetic" | "skill" | "system" | "agent-switched" | "model-switched"
        | "location-switched" | "shell" => {
            info["hidden"] = json!(true);
        }
        _ => return Err(invalid()),
    }
    Ok(json!({"info":info,"parts":parts}))
}
