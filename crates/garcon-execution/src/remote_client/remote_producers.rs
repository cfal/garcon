//! Client-side publication, resumption, and launch settlement for the worker relay.

#[cfg(any(test, feature = "test-support"))]
use garcon_base::{listener_set::ListenerSet, subscription::Subscription};

use std::{
    cell::{Cell, RefCell},
    error::Error,
    rc::{Rc, Weak},
    time::Duration,
};

use async_trait::async_trait;
use futures::future::LocalBoxFuture;
use garcon_base::{
    event_loop::{microtask_hop, spawn_started},
    executor_disconnect::{
        EXECUTOR_DISCONNECTED_BEFORE_START, EXECUTOR_DISCONNECTED_MID_TURN, as_agent_call_error,
    },
    log::Logger,
};
use garcon_interface::{
    errors::{
        AgentCallError, AgentDeliveryOutcome, AgentIntegrationError, AgentIntegrationErrorCode,
    },
    execution_v5::AgentExecutionHandle,
    producer::{
        AgentLaunchOutcome, AgentProducedRow, AgentProducerBindRequest, AgentProducerControlEvent,
        AgentProducerEvent, AgentProducerNotification, AgentProducerNotificationEvent,
        AgentProducers, AgentRunFailureDetail, RemoteProducerConsumer, RemoteProducerDisposition,
        RemoteProducerFrame, RemoteProducerOfferRefusal, RemoteProducerReceipt,
        RemoteProducerSettlement,
    },
    resources::{
        AgentProducerBinding, AgentResourceScope, ExecutorCallOptions, ExecutorResult,
        is_agent_resource_ref,
    },
};
use garcon_js::{
    is_safe_integer,
    json::{Opaque, as_number},
};
use garcon_link::rpc_protocol::method;
use garcon_link::{
    failure_reason::{Failure, failure_reason},
    message_session::SessionError,
    rpc::{RawProducerFrame, RpcCallOptions},
    rpc_lane::RpcLane,
    rpc_protocol::{ProducerAcknowledgement, ProducerResumeLaunch, ProducerResumeState},
};
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_json::{Value, value::RawValue};
use tokio::time::sleep;
use tokio_util::sync::CancellationToken;

use super::{
    producer_frontier::Frontier,
    sessions::{HeldCallOptions, HeldSession, RemoteSessionBacking, RemoteSessions},
    wire::{decode, decode_rows, encode, own_rpc_error, unknown_outcome},
};

const ACK_DELAY: Duration = Duration::from_millis(250);
const UNREADABLE_EVENT: &str = "An event from the executor could not be read, so this turn's outcome is unknown. Native history may contain additional output.";

#[cfg(test)]
mod tests;

type ProducerListener = dyn Fn(AgentProducerNotification) -> ExecutorResult<()>;
type LaunchSend =
    dyn Fn(HeldSession) -> LocalBoxFuture<'static, ExecutorResult<AgentExecutionHandle>>;

struct UnsettledLaunch {
    send: RefCell<Option<Rc<LaunchSend>>>,
    settled: CancellationToken,
}

struct ResumeReport {
    state: ProducerResumeState<AgentExecutionHandle>,
    run_ids: Vec<String>,
}

enum BindingFailure {
    Overloaded,
    Publication(AgentRunFailureDetail),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BindingIngress {
    Open,
    Draining,
    Failed,
}

struct Binding {
    reference: AgentProducerBinding,
    backing: RefCell<Rc<RemoteSessionBacking>>,
    frontier: RefCell<Frontier>,
    lifetime: CancellationToken,
    ingress: Cell<BindingIngress>,
    close_requested: Cell<bool>,
    acknowledged: Cell<u64>,
    unsettled: RefCell<IndexMap<String, Rc<UnsettledLaunch>>>,
    resume: RefCell<Option<ResumeReport>>,
    #[cfg(any(test, feature = "test-support"))]
    test_gap_reported: Cell<bool>,
}

impl Binding {
    fn fence(&self) {
        self.lifetime.cancel();
        self.retire_ingress(BindingIngress::Draining);
    }

    fn retire_ingress(&self, ingress: BindingIngress) -> bool {
        if self.ingress.get() != BindingIngress::Open {
            return false;
        }
        self.ingress.set(ingress);
        self.forget_launches();
        self.resume.take();
        true
    }

    fn can_acknowledge(&self) -> bool {
        // A sealed owner can still settle its admitted prefix before lease close.
        self.ingress.get() != BindingIngress::Failed && !self.lifetime.is_cancelled()
    }

    fn forget_launch(&self, run_id: &str) {
        if let Some(launch) = self.unsettled.borrow_mut().shift_remove(run_id) {
            launch.settled.cancel();
        }
    }

    fn forget_launches(&self) {
        for (_, launch) in self.unsettled.take() {
            launch.settled.cancel();
        }
    }
}

pub(super) struct RemoteProducers {
    weak: Weak<Self>,
    integration_id: String,
    sessions: Rc<RemoteSessions>,
    logger: Rc<dyn Logger>,
    bindings: RefCell<IndexMap<String, Rc<Binding>>>,
    consumer: RefCell<Option<Rc<dyn RemoteProducerConsumer>>>,
    #[cfg(any(test, feature = "test-support"))]
    test_listeners: ListenerSet<ProducerListener>,
    ack: RefCell<Option<CancellationToken>>,
}

impl RemoteProducers {
    pub fn new(
        integration_id: String,
        sessions: Rc<RemoteSessions>,
        logger: Rc<dyn Logger>,
    ) -> Rc<Self> {
        Rc::new_cyclic(|weak| Self {
            weak: weak.clone(),
            integration_id,
            sessions,
            logger,
            bindings: RefCell::default(),
            consumer: RefCell::default(),
            #[cfg(any(test, feature = "test-support"))]
            test_listeners: ListenerSet::default(),
            ack: RefCell::default(),
        })
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn subscribe_for_test(&self, listener: Rc<ProducerListener>) -> Subscription {
        self.test_listeners.subscribe_unique(listener)
    }

    pub fn retire(&self) {
        for (_, binding) in self.bindings.take() {
            binding.fence();
        }
        if let Some(stop) = self.ack.take() {
            stop.cancel();
        }
    }

    fn remove(&self, binding: &AgentProducerBinding) -> Option<Rc<Binding>> {
        let mut bindings = self.bindings.borrow_mut();
        if !bindings
            .get(&binding.id)
            .is_some_and(|state| state.reference == *binding)
        {
            return None;
        }
        let removed = bindings.shift_remove(&binding.id);
        drop(bindings);
        if let Some(state) = &removed {
            state.fence();
        }
        removed
    }

    fn fence(&self, binding: &AgentProducerBinding) {
        let state = self.bindings.borrow().get(&binding.id).cloned();
        if let Some(state) = state.filter(|state| state.reference == *binding) {
            state.fence();
        }
    }

    pub async fn bind(
        &self,
        request: AgentProducerBindRequest,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<()> {
        let options = HeldCallOptions::from(options);
        let held = self.sessions.acquire(RpcLane::Primary, &options).await?;
        if request.binding.scope != held.backing.scope(&self.integration_id)
            || request.binding.id.is_empty()
        {
            return Err(AgentCallError::with_code(
                AgentDeliveryOutcome::Rejected,
                "Producer scope mismatch",
                AgentIntegrationErrorCode::STALE_RESOURCE,
            )
            .into());
        }
        let payload = encode(&request)?;
        let binding = Rc::new(Binding {
            reference: request.binding,
            backing: RefCell::new(held.backing.clone()),
            frontier: RefCell::default(),
            lifetime: CancellationToken::new(),
            ingress: Cell::new(BindingIngress::Open),
            close_requested: Cell::new(false),
            acknowledged: Cell::new(0),
            unsettled: RefCell::default(),
            resume: RefCell::default(),
            #[cfg(any(test, feature = "test-support"))]
            test_gap_reported: Cell::new(false),
        });
        let displaced = self
            .bindings
            .borrow_mut()
            .insert(binding.reference.id.clone(), binding.clone());
        if let Some(displaced) = displaced {
            displaced.fence();
        }
        let result = held
            .backing
            .rpc
            .call(
                &self.integration_id,
                method::PRODUCERS_BIND,
                payload,
                held.rpc_options(&options),
            )
            .await
            .map_err(own_rpc_error);
        if result.is_err() && self.is_current(&binding) {
            drop(self.remove(&binding.reference));
        }
        result.map(|_| ())
    }

    pub async fn close(
        &self,
        reference: AgentProducerBinding,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<()> {
        let state = self.remove(&reference);
        if state
            .as_ref()
            .is_some_and(|state| state.close_requested.get())
        {
            return Ok(());
        }
        let holder = state.map(|state| state.backing.borrow().clone());
        self.close_at(reference, holder, options).await
    }

    async fn close_at(
        &self,
        reference: AgentProducerBinding,
        holder: Option<Rc<RemoteSessionBacking>>,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<()> {
        let mut closing = launch_options(options);
        closing.instance_id = Some(reference.scope.instance_id.clone());
        let payload = encode(&reference)?;
        if let Some(backing) = holder.filter(|holder| holder.rpc.transport.connected()) {
            let held = HeldSession {
                backing,
                timeout_ms: closing.timeout_ms,
            };
            held.backing
                .rpc
                .call(
                    &self.integration_id,
                    method::PRODUCERS_CLOSE,
                    payload,
                    held.rpc_options(&closing),
                )
                .await
                .map_err(own_rpc_error)?;
        } else {
            self.sessions
                .call(
                    &self.integration_id,
                    method::PRODUCERS_CLOSE,
                    payload,
                    closing,
                )
                .await?;
        }
        Ok(())
    }

    pub async fn launch(
        &self,
        method: &'static str,
        binding_ref: &AgentProducerBinding,
        run_id: &str,
        input: Opaque,
        raw: Option<Box<RawValue>>,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<AgentExecutionHandle> {
        let state = self.bindings.borrow().get(&binding_ref.id).cloned();
        let launch = launch_options(options);
        let send: Rc<LaunchSend> = Rc::new({
            let launch = launch.clone();
            let producers = self.weak.clone();
            let state = state.as_ref().map(Rc::downgrade);
            let id = self.integration_id.clone();
            let run_id = run_id.to_owned();
            move |held| {
                let mut call = held.rpc_options(&launch);
                call.on_late_result = Some(Rc::new({
                    let rpc = Rc::downgrade(&held.backing.rpc);
                    let id = id.clone();
                    move |handle| {
                        let rpc = rpc.upgrade();
                        let id = id.clone();
                        Box::pin(async move {
                            if let Some((rpc, handle)) = rpc.zip(handle) {
                                rpc.call(
                                    &id,
                                    method::EXECUTION_ABORT,
                                    handle,
                                    RpcCallOptions::default(),
                                )
                                .await?;
                            }
                            Ok(())
                        })
                    }
                }));
                call.on_late_result_lost = Some(Rc::new({
                    let producers = producers.clone();
                    let state = state.clone();
                    let run_id = run_id.clone();
                    move || {
                        if let Some((producers, state)) = producers
                            .upgrade()
                            .zip(state.as_ref().and_then(Weak::upgrade))
                            && producers.ingress_open(&state)
                            && !state.unsettled.borrow().contains_key(&run_id)
                        {
                            state.unsettled.borrow_mut().insert(
                                run_id.clone(),
                                Rc::new(UnsettledLaunch {
                                    send: RefCell::new(None),
                                    settled: CancellationToken::new(),
                                }),
                            );
                            producers.cancel_launch(&state, &run_id);
                        }
                    }
                }));
                let result =
                    held.backing
                        .rpc
                        .call_launch(&id, method, input.clone(), raw.clone(), call);
                Box::pin(async move {
                    let result = result.await.map_err(own_rpc_error)?;
                    decode(result.as_ref())
                })
            }
        });
        let result = self
            .sessions
            .send(RpcLane::Primary, launch.clone(), |held| send(held))
            .await;
        if let (Err(error), Some(state)) = (&result, state)
            && self.ingress_open(&state)
            && unknown_outcome(error.as_ref())
            && !launch
                .signal
                .as_ref()
                .is_some_and(CancellationToken::is_cancelled)
        {
            let lost = Rc::new(UnsettledLaunch {
                send: RefCell::new(Some(send)),
                settled: CancellationToken::new(),
            });
            state
                .unsettled
                .borrow_mut()
                .insert(run_id.to_owned(), lost.clone());
            if let Some(signal) = launch.signal {
                self.watch_launch_cancel(signal, &state, run_id, &lost);
            }
        }
        result
    }

    fn watch_launch_cancel(
        &self,
        signal: CancellationToken,
        state: &Rc<Binding>,
        run_id: &str,
        lost: &Rc<UnsettledLaunch>,
    ) {
        let producers = self.weak.clone();
        let state = Rc::downgrade(state);
        let run_id = run_id.to_owned();
        let settled = lost.settled.clone();
        let lost = Rc::downgrade(lost);
        tokio::task::spawn_local(async move {
            tokio::select! {
                biased;
                () = settled.cancelled() => {},
                () = signal.cancelled() => {
                    if let Some(((producers, state), lost)) = producers.upgrade().zip(state.upgrade()).zip(lost.upgrade())
                        && is_unsettled(&state, &run_id, &lost)
                    {
                        producers.cancel_launch(&state, &run_id);
                    }
                }
            }
        });
    }

    fn cancel_launch(&self, state: &Binding, run_id: &str) {
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct Cancel<'a> {
            binding: &'a AgentProducerBinding,
            run_id: &'a str,
        }
        let Ok(request) = encode(Cancel {
            binding: &state.reference,
            run_id,
        }) else {
            return;
        };
        let options = HeldCallOptions {
            timeout_ms: None,
            instance_id: Some(state.backing.borrow().info.instance_id.clone()),
            ..Default::default()
        };
        let id = self.integration_id.clone();
        let sessions = self.sessions.clone();
        // A Stop belongs to the worker that could have admitted this launch.
        spawn_started(async move {
            let _ = sessions
                .send(RpcLane::Primary, options.clone(), |session| {
                    let rpc_options = session.rpc_options(&options);
                    let id = &id;
                    let request = request.clone();
                    async move {
                        // The original acquires inline but awaits the acquired session before sending.
                        microtask_hop().await;
                        session
                            .backing
                            .rpc
                            .call(id, method::PRODUCERS_CANCEL_LAUNCH, request, rpc_options)
                            .await
                            .map_err(own_rpc_error)
                    }
                })
                .await;
        });
    }

    pub async fn resume(&self, backing: &Rc<RemoteSessionBacking>) -> Result<(), SessionError> {
        let suspended: Vec<_> = self
            .bindings
            .borrow()
            .values()
            .filter(|state| {
                self.ingress_open(state)
                    && state.reference.scope.instance_id == backing.info.instance_id
                    && !Rc::ptr_eq(backing, &state.backing.borrow())
            })
            .cloned()
            .collect();
        if suspended.is_empty() {
            return Ok(());
        }
        let lost_run_ids: Vec<_> = suspended
            .iter()
            .map(|state| state.unsettled.borrow().keys().cloned().collect::<Vec<_>>())
            .collect();
        for state in &suspended {
            state.backing.replace(backing.clone());
            state.resume.take();
        }
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct ResumeBinding<'a> {
            binding: &'a AgentProducerBinding,
            acknowledged_seq: u64,
        }
        #[derive(Serialize)]
        struct Resume<'a> {
            bindings: Vec<ResumeBinding<'a>>,
        }
        let request = encode(Resume {
            bindings: suspended
                .iter()
                .map(|state| ResumeBinding {
                    binding: &state.reference,
                    acknowledged_seq: state.frontier.borrow().settled(),
                })
                .collect(),
        })
        .map_err(Rc::from)?;
        let reply = backing
            .rpc
            .call(
                &self.integration_id,
                method::PRODUCERS_RESUME,
                request,
                RpcCallOptions::default(),
            )
            .await?;
        let raw = reply
            .as_ref()
            .and_then(|reply| reply["resumed"].as_array())
            .ok_or_else(|| session_error("Invalid producer resume reply"))?;
        let scope = backing.scope(&self.integration_id);
        let mut reports = IndexMap::new();
        let mut unreadable = Vec::new();
        for value in raw {
            if let Some(report) = resume_state(value, &scope) {
                reports.insert(report.binding_id.clone(), report);
            } else {
                let binding = value["bindingId"]
                    .as_str()
                    .filter(|id| suspended.iter().any(|state| state.reference.id == *id));
                if let Some(binding) = binding {
                    unreadable.push(binding);
                }
                self.logger.warn(&format!(
                    "Executor producer resume report could not be read ({}, binding={binding:?})",
                    self.integration_id
                ));
            }
        }
        for (state, run_ids) in suspended.into_iter().zip(lost_run_ids) {
            if !self.ingress_open(&state) || !Rc::ptr_eq(backing, &state.backing.borrow()) {
                continue;
            }
            if let Some(report) = reports.shift_remove(&state.reference.id) {
                state.resume.replace(Some(ResumeReport {
                    state: report,
                    run_ids,
                }));
                self.settle_lost_launches(&state);
            } else {
                let message = if unreadable.contains(&state.reference.id.as_str()) {
                    UNREADABLE_EVENT
                } else {
                    EXECUTOR_DISCONNECTED_MID_TURN
                };
                self.retire_failed(
                    &state,
                    BindingFailure::Publication(unknown_failure(message)),
                );
            }
        }
        self.schedule_acknowledgement();
        Ok(())
    }

    pub fn receive(
        &self,
        frame: RawProducerFrame<'_>,
        backing: &Rc<RemoteSessionBacking>,
    ) -> Result<(), SessionError> {
        let seq = frame.seq;
        let scope = backing.scope(&self.integration_id);
        let raw_binding = &frame.binding;
        if !is_agent_resource_ref(raw_binding, "producer", Some(&scope)) {
            return Err(session_error("Producer event scope mismatch"));
        }
        let binding = raw_binding["id"]
            .as_str()
            .and_then(|id| self.bindings.borrow().get(id).cloned());
        let Some(state) = binding else {
            return Ok(());
        };
        if state.ingress.get() != BindingIngress::Open
            || !Rc::ptr_eq(&state.backing.borrow(), backing)
        {
            return Ok(());
        }
        let consumer = self.consumer.borrow().clone();
        let Some(consumer) = consumer else {
            state.retire_ingress(BindingIngress::Draining);
            return Ok(());
        };
        let missing = state.frontier.borrow_mut().admit(seq);
        let Some(missing_before) = missing else {
            return Ok(());
        };
        let producer = self.weak.clone();
        let weak_state = Rc::downgrade(&state);
        #[cfg(any(test, feature = "test-support"))]
        let observed = self
            .test_listeners
            .iter_live()
            .next()
            .map(|_| (frame.event.map(str::to_owned), missing_before.is_some()));
        let receipt = RemoteProducerReceipt::new(state.lifetime.clone(), move |settlement| {
            if let Some((producer, state)) = producer.upgrade().zip(weak_state.upgrade()) {
                producer.complete(
                    &state,
                    seq,
                    settlement,
                    #[cfg(any(test, feature = "test-support"))]
                    observed,
                );
            }
        });
        let frame = RemoteProducerFrame {
            binding: state.reference.clone(),
            connection_id: backing.rpc.transport.id.clone(),
            seq,
            missing_before,
            raw_event: frame.event.map(Into::into),
            wire_bytes: frame.wire_bytes,
        };
        if let Err((refusal, _receipt)) = consumer.try_offer(frame, receipt) {
            state.frontier.borrow_mut().refuse(seq);
            match refusal {
                RemoteProducerOfferRefusal::Overloaded => {
                    self.retire_failed(&state, BindingFailure::Overloaded);
                }
                RemoteProducerOfferRefusal::Closed => {
                    state.retire_ingress(BindingIngress::Draining);
                }
            }
        }
        Ok(())
    }

    fn is_current(&self, state: &Rc<Binding>) -> bool {
        self.bindings
            .borrow()
            .get(&state.reference.id)
            .is_some_and(|current| Rc::ptr_eq(current, state))
    }

    fn ingress_open(&self, state: &Rc<Binding>) -> bool {
        state.ingress.get() == BindingIngress::Open && self.is_current(state)
    }

    fn complete(
        &self,
        state: &Rc<Binding>,
        seq: u64,
        result: RemoteProducerSettlement,
        #[cfg(any(test, feature = "test-support"))] observed: Option<(Option<String>, bool)>,
    ) {
        if !self.is_current(state) {
            return;
        }
        let advanced = state.frontier.borrow_mut().complete(
            seq,
            result.preceding_gap_registered,
            result.disposition,
        );
        if let Some(run) = &result.finished_launch {
            state.forget_launch(run);
        }
        #[cfg(any(test, feature = "test-support"))]
        if let Some((raw, had_gap)) = observed {
            self.observe_settlement(state, raw.as_deref(), had_gap, &result);
        }
        if result.disposition == RemoteProducerDisposition::Failed {
            self.retire_failed(
                state,
                BindingFailure::Publication(
                    result
                        .failure
                        .unwrap_or_else(|| unknown_failure(EXECUTOR_DISCONNECTED_MID_TURN)),
                ),
            );
        } else if advanced && state.can_acknowledge() {
            self.schedule_acknowledgement();
            if self.ingress_open(state) {
                self.settle_lost_launches(state);
            }
        }
    }

    fn retire_failed(&self, state: &Rc<Binding>, failure: BindingFailure) {
        if !state.retire_ingress(BindingIngress::Failed) {
            return;
        }
        let overloaded = matches!(failure, BindingFailure::Overloaded);
        let error = match failure {
            BindingFailure::Overloaded => {
                self.logger.warn(&format!(
                    "Remote producer intake limit exceeded ({}, binding={})",
                    self.integration_id, state.reference.id,
                ));
                self.request_close(state);
                unknown_failure(EXECUTOR_DISCONNECTED_MID_TURN)
            }
            BindingFailure::Publication(error) => error,
        };
        #[cfg(any(test, feature = "test-support"))]
        let observed = error.clone();
        let consumer = self.consumer.borrow().clone();
        if let Some(consumer) = consumer {
            if overloaded {
                consumer.binding_lost(state.reference.clone(), error);
            } else {
                consumer.binding_failed(state.reference.clone(), error);
            }
        }
        #[cfg(any(test, feature = "test-support"))]
        self.observe_event(
            state,
            AgentProducerNotificationEvent::Control(AgentProducerControlEvent::PublicationFailed {
                error: observed,
            }),
        );
    }

    fn request_close(&self, state: &Binding) {
        state.close_requested.set(true);
        let backing = state.backing.borrow().clone();
        let reference = state.reference.clone();
        if let Some(producer) = self.weak.upgrade() {
            tokio::task::spawn_local(async move {
                if let Err(error) = producer.close_at(reference, Some(backing), None).await {
                    let reason = failure_reason(Failure::Error(error.as_ref()));
                    producer
                        .logger
                        .warn(&format!("Failed to close executor producer: {reason}"));
                }
            });
        }
    }

    fn settle_lost_launches(&self, state: &Rc<Binding>) {
        if state.resume.borrow().as_ref().is_none_or(|report| {
            state.frontier.borrow().settled() < report.state.replay_through_seq
        }) {
            return;
        }
        let Some(report) = state.resume.take() else {
            return;
        };
        for run_id in report.run_ids {
            let lost = state.unsettled.borrow().get(&run_id).cloned();
            let Some(lost) = lost else {
                continue;
            };
            let launch = report
                .state
                .launch
                .as_ref()
                .filter(|launch| launch.run_id == run_id);
            if launch.is_some_and(|launch| launch.handle.is_none()) {
                continue;
            }
            if launch.is_none()
                && !report.state.received_run_ids.contains(&run_id)
                && let Some(send) = lost.send.take()
            {
                self.relaunch(state, run_id, &lost, send.as_ref());
                continue;
            }
            state.forget_launch(&run_id);
            let outcome = launch.and_then(|launch| launch.handle.clone()).map_or_else(
                || {
                    let failure = EXECUTOR_DISCONNECTED_BEFORE_START;
                    AgentLaunchOutcome::Failed {
                        error: AgentRunFailureDetail {
                            code: failure.code.into(),
                            message: Some(failure.message.into()),
                        },
                    }
                },
                |handle| AgentLaunchOutcome::Started { handle },
            );
            self.emit(state, launch_settled(run_id, outcome));
        }
    }

    fn relaunch(
        &self,
        state: &Rc<Binding>,
        run_id: String,
        lost: &Rc<UnsettledLaunch>,
        send: &LaunchSend,
    ) {
        let replacement = HeldSession {
            backing: state.backing.borrow().clone(),
            timeout_ms: None,
        };
        let result = send(replacement);
        let (producers, state, lost) =
            (self.weak.clone(), Rc::downgrade(state), Rc::downgrade(lost));
        tokio::task::spawn_local(async move {
            let outcome = match result.await {
                Ok(handle) => AgentLaunchOutcome::Started { handle },
                Err(error) if unknown_outcome(error.as_ref()) => return,
                Err(error) => AgentLaunchOutcome::Failed {
                    error: failure_detail(error.as_ref()),
                },
            };
            if let Some(((producers, state), lost)) =
                producers.upgrade().zip(state.upgrade()).zip(lost.upgrade())
                && is_unsettled(&state, &run_id, &lost)
            {
                state.forget_launch(&run_id);
                producers.emit(&state, launch_settled(run_id, outcome));
            }
        });
    }

    fn emit(&self, state: &Binding, event: AgentProducerNotificationEvent) {
        let notification = AgentProducerNotification {
            binding: state.reference.clone(),
            event,
        };
        let consumer = self.consumer.borrow().clone();
        #[cfg(not(any(test, feature = "test-support")))]
        if let Some(consumer) = consumer {
            consumer.notify(notification);
        }
        #[cfg(any(test, feature = "test-support"))]
        {
            if let Some(consumer) = consumer {
                consumer.notify(notification.clone());
            }
            self.notify_test_listeners(state, notification);
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    fn notify_test_listeners(&self, state: &Binding, notification: AgentProducerNotification) {
        self.test_listeners.iter_live().for_each(|listener| {
            if let Err(error) = listener(notification.clone()) {
                let reason = failure_reason(Failure::Error(error.as_ref()));
                self.logger.error(&format!(
                    "Executor producer listener failed ({}, binding={}): {reason}",
                    self.integration_id, state.reference.id
                ));
            }
        });
    }

    #[cfg(any(test, feature = "test-support"))]
    fn observe_settlement(
        &self,
        state: &Binding,
        raw: Option<&str>,
        had_gap: bool,
        settlement: &RemoteProducerSettlement,
    ) {
        use AgentProducerNotificationEvent::Control;
        use RemoteProducerDisposition::{Failed, Gap};
        if (had_gap && settlement.preceding_gap_registered || settlement.disposition == Gap)
            && !state.test_gap_reported.replace(true)
        {
            self.observe_event(state, Control(AgentProducerControlEvent::PublicationGap));
        }
        if !matches!(settlement.disposition, Failed | Gap)
            && let Ok(event) =
                garcon_js::json::from_str_in_transcript_envelope::<Opaque>(raw.unwrap_or("null"))
            && let Ok(event) = decode_event(&event, &state.reference.scope)
        {
            state.test_gap_reported.set(false);
            self.observe_event(state, event);
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    fn observe_event(&self, state: &Binding, event: AgentProducerNotificationEvent) {
        self.notify_test_listeners(
            state,
            AgentProducerNotification {
                binding: state.reference.clone(),
                event,
            },
        );
    }

    fn schedule_acknowledgement(&self) {
        if self.ack.borrow().is_some() {
            return;
        }
        let stop = CancellationToken::new();
        self.ack.replace(Some(stop.clone()));
        let producers = self.weak.clone();
        tokio::task::spawn_local(async move {
            tokio::select! {
                biased;
                () = stop.cancelled() => {},
                () = sleep(ACK_DELAY) => {
                    if let Some(producers) = producers.upgrade() { producers.acknowledge(); }
                }
            }
        });
    }

    fn acknowledge(&self) {
        self.ack.take();
        let mut pending: IndexMap<
            String,
            (Rc<RemoteSessionBacking>, Vec<ProducerAcknowledgement>),
        > = IndexMap::new();
        for state in self.bindings.borrow().values() {
            if !state.can_acknowledge() {
                continue;
            }
            let seq = state.frontier.borrow().settled();
            let backing = state.backing.borrow();
            if seq <= state.acknowledged.get() || !backing.rpc.transport.connected() {
                continue;
            }
            state.acknowledged.set(seq);
            let (_, acks) = pending
                .entry(backing.rpc.transport.id.clone())
                .or_insert_with(|| (backing.clone(), Vec::new()));
            acks.push(ProducerAcknowledgement {
                binding_id: state.reference.id.clone(),
                seq,
            });
        }
        for (_, (backing, acks)) in pending {
            backing.rpc.acknowledge_producers(acks);
        }
    }
}

#[async_trait(?Send)]
impl AgentProducers for RemoteProducers {
    fn scope(&self) -> ExecutorResult<AgentResourceScope> {
        self.sessions.scope(&self.integration_id)
    }

    async fn bind(
        &self,
        request: AgentProducerBindRequest,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<()> {
        Self::bind(self, request, options).await
    }

    async fn close(
        &self,
        reference: AgentProducerBinding,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<()> {
        Self::close(self, reference, options).await
    }

    fn detach(&self, reference: AgentProducerBinding) {
        drop(self.remove(&reference));
    }

    fn fence_remote(&self, reference: AgentProducerBinding) {
        self.fence(&reference);
    }

    #[cfg(feature = "test-support")]
    fn install_fixture_consumer(&self) {
        let mut installed = self.consumer.borrow_mut();
        if installed.is_none() {
            *installed = Some(Rc::new(FixtureConsumer(self.logger.clone())));
        }
    }

    fn install_remote_consumer(
        &self,
        consumer: Rc<dyn RemoteProducerConsumer>,
    ) -> Option<Box<dyn Fn()>> {
        let mut installed = self.consumer.borrow_mut();
        assert!(
            installed.is_none(),
            "executor integration has two producer consumers"
        );
        let current = Rc::downgrade(&consumer);
        *installed = Some(consumer);
        let producers = self.weak.clone();
        Some(Box::new(move || {
            if let Some(producers) = producers.upgrade() {
                let mut installed = producers.consumer.borrow_mut();
                if installed
                    .as_ref()
                    .is_some_and(|consumer| Rc::downgrade(consumer).ptr_eq(&current))
                {
                    installed.take();
                }
            }
        }))
    }

    fn subscribe(&self, listener: Rc<ProducerListener>) -> Box<dyn Fn()> {
        #[cfg(any(test, feature = "test-support"))]
        return self.subscribe_for_test(listener).into_unsubscribe();
        #[cfg(not(any(test, feature = "test-support")))]
        {
            let _ = listener;
            unreachable!("remote producers require a settlement consumer")
        }
    }
}

#[cfg(any(test, feature = "test-support"))]
pub(super) struct FixtureConsumer(pub(super) Rc<dyn Logger>);

#[cfg(any(test, feature = "test-support"))]
impl RemoteProducerConsumer for FixtureConsumer {
    fn try_offer(
        &self,
        frame: RemoteProducerFrame<'_>,
        receipt: RemoteProducerReceipt,
    ) -> Result<(), (RemoteProducerOfferRefusal, RemoteProducerReceipt)> {
        let event = decode_remote_event(&frame, self.0.as_ref());
        let (disposition, failure) = match &event {
            AgentProducerNotificationEvent::Control(AgentProducerControlEvent::PublicationGap) => {
                (RemoteProducerDisposition::Gap, None)
            }
            AgentProducerNotificationEvent::Control(
                AgentProducerControlEvent::PublicationFailed { error },
            ) => (RemoteProducerDisposition::Failed, Some(error.clone())),
            _ => (RemoteProducerDisposition::NoOp, None),
        };
        receipt.settle(RemoteProducerSettlement {
            disposition,
            preceding_gap_registered: frame.missing_before.is_some(),
            finished_launch: finished_launch(&event),
            failure,
        });
        Ok(())
    }

    fn binding_failed(&self, _: AgentProducerBinding, _: AgentRunFailureDetail) {}

    fn notify(&self, _: AgentProducerNotification) {}
}

fn launch_options(options: Option<ExecutorCallOptions>) -> HeldCallOptions {
    let options = options.unwrap_or_default();
    HeldCallOptions {
        signal: options.signal,
        timeout_ms: options.timeout_ms,
        dispatch_deadline: options.dispatch_deadline,
        instance_id: None,
    }
}

fn is_unsettled(state: &Binding, run_id: &str, expected: &Rc<UnsettledLaunch>) -> bool {
    state
        .unsettled
        .borrow()
        .get(run_id)
        .is_some_and(|lost| Rc::ptr_eq(lost, expected))
}

fn resume_state(
    value: &Value,
    scope: &AgentResourceScope,
) -> Option<ProducerResumeState<AgentExecutionHandle>> {
    let binding_id = value["bindingId"].as_str()?.to_owned();
    let seq =
        as_number(&value["replayThroughSeq"]).filter(|seq| *seq >= 0.0 && is_safe_integer(*seq))?;
    let launch = match value.get("launch")? {
        Value::Null => None,
        launch => {
            let run_id = launch["runId"].as_str()?.to_owned();
            let handle = match launch.get("handle")? {
                Value::Null => None,
                handle if is_agent_resource_ref(handle, "execution", Some(scope)) => {
                    Some(AgentExecutionHandle::deserialize(handle).ok()?)
                }
                _ => return None,
            };
            Some(ProducerResumeLaunch { run_id, handle })
        }
    };
    let received_run_ids = value["receivedRunIds"]
        .as_array()?
        .iter()
        .map(|id| id.as_str().map(str::to_owned))
        .collect::<Option<_>>()?;
    Some(ProducerResumeState {
        binding_id,
        replay_through_seq: seq as u64,
        launch,
        received_run_ids,
    })
}

fn decode_event(
    value: &Value,
    scope: &AgentResourceScope,
) -> ExecutorResult<AgentProducerNotificationEvent> {
    if value["type"] == "rows" {
        let rows = decode_rows(&value["rows"])?
            .into_iter()
            .map(|row| AgentProducedRow {
                message: row.message,
                provider_meta: row.provider_meta,
            })
            .collect();
        return Ok(AgentProducerNotificationEvent::Provider(
            AgentProducerEvent::Rows { rows },
        ));
    }
    if value["type"] == "publication-failed" && !is_failure_detail(&value["error"]) {
        return Err("Invalid producer publication failure".into());
    }
    if value["type"] == "launch-settled" {
        let valid = if value["handle"].is_null() {
            is_failure_detail(&value["error"])
        } else {
            is_agent_resource_ref(&value["handle"], "execution", Some(scope))
        };
        if !value["runId"].is_string() || !valid {
            return Err("Invalid launch outcome".into());
        }
    }
    decode(Some(&Opaque::from_ref(value)))
}

fn is_failure_detail(value: &Value) -> bool {
    value["code"].is_string() && value.get("message").is_none_or(Value::is_string)
}

fn failure_detail(error: &(dyn Error + 'static)) -> AgentRunFailureDetail {
    let integration = as_agent_call_error(error)
        .map(|error| &**error)
        .or_else(|| error.downcast_ref::<AgentIntegrationError>());
    let (code, message) = integration.map_or_else(
        || ("PROVIDER_FAILURE", error.to_string()),
        |error| (error.code.as_str(), error.message.clone()),
    );
    AgentRunFailureDetail {
        code: code.into(),
        message: (!message.is_empty()).then_some(message),
    }
}

fn unknown_failure(message: &str) -> AgentRunFailureDetail {
    AgentRunFailureDetail {
        code: "OUTCOME_UNKNOWN".into(),
        message: Some(message.into()),
    }
}

pub(crate) fn decode_remote_event(
    frame: &RemoteProducerFrame<'_>,
    logger: &dyn Logger,
) -> AgentProducerNotificationEvent {
    use AgentProducerControlEvent::{PublicationFailed, PublicationGap};
    let event = garcon_js::json::from_str_in_transcript_envelope::<Opaque>(
        frame.raw_event.as_deref().unwrap_or("null"),
    );
    let kind = event
        .as_ref()
        .ok()
        .and_then(|event| event["type"].as_str())
        .unwrap_or("unknown");
    let decoded = match &event {
        Ok(event) => decode_event(event, &frame.binding.scope),
        Err(_) => Err("Malformed data".into()),
    };
    decoded.unwrap_or_else(|error| {
        let reason = failure_reason(Failure::Error(error.as_ref()));
        logger.warn(&format!(
            "Executor producer event could not be decoded ({}, binding={}, seq={}, type={kind}): {reason}",
            frame.binding.scope.integration_id, frame.binding.id, frame.seq
        ));
        AgentProducerNotificationEvent::Control(if kind == "rows" {
            PublicationGap
        } else {
            PublicationFailed { error: unknown_failure(UNREADABLE_EVENT) }
        })
    })
}

pub(crate) fn finished_launch(event: &AgentProducerNotificationEvent) -> Option<String> {
    match event {
        AgentProducerNotificationEvent::Control(AgentProducerControlEvent::LaunchSettled {
            run_id,
            ..
        })
        | AgentProducerNotificationEvent::Provider(AgentProducerEvent::RunEnded {
            run_id, ..
        }) => Some(run_id.clone()),
        _ => None,
    }
}

fn launch_settled(run_id: String, outcome: AgentLaunchOutcome) -> AgentProducerNotificationEvent {
    AgentProducerNotificationEvent::Control(AgentProducerControlEvent::LaunchSettled {
        run_id,
        outcome,
    })
}

fn session_error(message: &'static str) -> SessionError {
    Rc::from(Box::<dyn Error>::from(message))
}
