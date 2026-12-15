use std::{
    cell::RefCell,
    error::Error,
    rc::{Rc, Weak},
    time::Duration,
};

use async_trait::async_trait;
use futures::future::LocalBoxFuture;
use garcon_base::{event_loop::spawn_started, log::Logger, subscription::Subscription};
use garcon_interface::errors::executor_disconnect::{
    EXECUTOR_DISCONNECTED_BEFORE_START, EXECUTOR_DISCONNECTED_MID_TURN, as_agent_call_error,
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
use garcon_link::rpc_protocol::RpcMethod;
use garcon_link::{
    failure_reason::{Failure, failure_reason},
    message_session::SessionError,
    rpc::{RawProducerFrame, RpcCallOptions},
    rpc_lane::RpcLane,
    rpc_protocol::{ProducerAcknowledgement, ProducerResumeLaunch, ProducerResumeState},
};
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_json::Value;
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
    CloseRequested,
}

struct Binding {
    reference: AgentProducerBinding,
    lifetime: CancellationToken,
    inner: RefCell<BindingState>,
}

struct BindingState {
    backing: Rc<RemoteSessionBacking>,
    frontier: Frontier,
    ingress: BindingIngress,
    acknowledged: u64,
    unsettled: IndexMap<String, Rc<UnsettledLaunch>>,
    resume: Option<ResumeReport>,
}

impl Binding {
    fn new(reference: AgentProducerBinding, backing: Rc<RemoteSessionBacking>) -> Self {
        Self {
            reference,
            lifetime: CancellationToken::new(),
            inner: RefCell::new(BindingState {
                backing,
                frontier: Frontier::default(),
                ingress: BindingIngress::Open,
                acknowledged: 0,
                unsettled: IndexMap::new(),
                resume: None,
            }),
        }
    }

    fn fence(&self) {
        self.lifetime.cancel();
        self.retire_ingress(BindingIngress::Draining);
    }

    fn retire_ingress(&self, ingress: BindingIngress) -> bool {
        let (launches, report) = {
            let mut state = self.inner.borrow_mut();
            if state.ingress != BindingIngress::Open {
                return false;
            }
            state.ingress = ingress;
            (std::mem::take(&mut state.unsettled), state.resume.take())
        };
        for (_, launch) in launches {
            launch.settled.cancel();
        }
        drop(report);
        true
    }

    fn can_acknowledge(&self) -> bool {
        matches!(
            self.inner.borrow().ingress,
            BindingIngress::Open | BindingIngress::Draining
        ) && !self.lifetime.is_cancelled()
    }

    fn forget_launch(&self, run_id: &str) {
        let removed = self.inner.borrow_mut().unsettled.shift_remove(run_id);
        if let Some(launch) = removed {
            launch.settled.cancel();
        }
    }
}

#[derive(Default)]
struct ConsumerSlot {
    installed: RefCell<Option<Rc<dyn RemoteProducerConsumer>>>,
    #[cfg(any(test, feature = "test-support"))]
    fixture: std::cell::OnceCell<Rc<fixture::FixtureObservation>>,
}

impl ConsumerSlot {
    fn current(&self) -> Option<Rc<dyn RemoteProducerConsumer>> {
        let consumer = self.installed.borrow().clone();
        #[cfg(any(test, feature = "test-support"))]
        if let Some(fixture) = self.fixture.get() {
            return fixture.select(consumer);
        }
        consumer
    }

    #[cfg(not(any(test, feature = "test-support")))]
    fn subscribe_fixture(_: &RemoteProducers, _: Rc<ProducerListener>) -> Subscription {
        unreachable!("remote producers require a settlement consumer")
    }
}

#[cfg(any(test, feature = "test-support"))]
pub(super) mod fixture;

pub(super) struct RemoteProducers {
    weak: Weak<Self>,
    integration_id: String,
    sessions: Rc<RemoteSessions>,
    logger: Rc<dyn Logger>,
    bindings: RefCell<IndexMap<String, Rc<Binding>>>,
    consumer: ConsumerSlot,
    ack: RefCell<Option<CancellationToken>>,
}

impl RemoteProducers {
    pub(crate) fn new(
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
            consumer: ConsumerSlot::default(),
            ack: RefCell::default(),
        })
    }

    pub(crate) fn retire(&self) {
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

    pub(crate) async fn bind(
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
        let binding = Rc::new(Binding::new(request.binding, held.backing.clone()));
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
                RpcMethod::ProducersBind,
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

    pub(crate) async fn close(
        &self,
        reference: AgentProducerBinding,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<()> {
        let state = self.remove(&reference);
        if state
            .as_ref()
            .is_some_and(|state| state.inner.borrow().ingress == BindingIngress::CloseRequested)
        {
            return Ok(());
        }
        let holder = state.map(|state| state.inner.borrow().backing.clone());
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
                    RpcMethod::ProducersClose,
                    payload,
                    held.rpc_options(&closing),
                )
                .await
                .map_err(own_rpc_error)?;
        } else {
            self.sessions
                .call(
                    &self.integration_id,
                    RpcMethod::ProducersClose,
                    payload,
                    closing,
                )
                .await?;
        }
        Ok(())
    }

    pub(crate) async fn launch(
        &self,
        method: RpcMethod,
        binding_ref: &AgentProducerBinding,
        run_id: &str,
        input: Opaque,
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
                                    RpcMethod::ExecutionAbort,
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
                            && !state.inner.borrow().unsettled.contains_key(&run_id)
                        {
                            state.inner.borrow_mut().unsettled.insert(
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
                let result = held.backing.rpc.call(&id, method, input.clone(), call);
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
            let previous = state
                .inner
                .borrow_mut()
                .unsettled
                .insert(run_id.to_owned(), lost.clone());
            drop(previous);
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
            instance_id: Some(state.inner.borrow().backing.info.instance_id.clone()),
            ..Default::default()
        };
        let id = self.integration_id.clone();
        let sessions = self.sessions.clone();
        spawn_started(async move {
            let _ = sessions
                .send(RpcLane::Primary, options.clone(), |session| {
                    let rpc_options = session.rpc_options(&options);
                    let id = &id;
                    let request = request.clone();
                    async move {
                        session
                            .backing
                            .rpc
                            .call(id, RpcMethod::ProducersCancelLaunch, request, rpc_options)
                            .await
                            .map_err(own_rpc_error)
                    }
                })
                .await;
        });
    }

    pub(crate) async fn resume(
        &self,
        backing: &Rc<RemoteSessionBacking>,
    ) -> Result<(), SessionError> {
        let suspended: Vec<_> = self
            .bindings
            .borrow()
            .values()
            .filter(|state| {
                self.ingress_open(state)
                    && state.reference.scope.instance_id == backing.info.instance_id
                    && !Rc::ptr_eq(backing, &state.inner.borrow().backing)
            })
            .cloned()
            .collect();
        if suspended.is_empty() {
            return Ok(());
        }
        let lost_run_ids: Vec<_> = suspended
            .iter()
            .map(|state| {
                state
                    .inner
                    .borrow()
                    .unsettled
                    .keys()
                    .cloned()
                    .collect::<Vec<_>>()
            })
            .collect();
        for state in &suspended {
            let displaced = {
                let mut current = state.inner.borrow_mut();
                (
                    std::mem::replace(&mut current.backing, backing.clone()),
                    current.resume.take(),
                )
            };
            drop(displaced);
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
                    acknowledged_seq: state.inner.borrow().frontier.settled(),
                })
                .collect(),
        })
        .map_err(Rc::from)?;
        let reply = backing
            .rpc
            .call(
                &self.integration_id,
                RpcMethod::ProducersResume,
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
            if !self.ingress_open(&state) || !Rc::ptr_eq(backing, &state.inner.borrow().backing) {
                continue;
            }
            if let Some(report) = reports.shift_remove(&state.reference.id) {
                let previous = state.inner.borrow_mut().resume.replace(ResumeReport {
                    state: report,
                    run_ids,
                });
                drop(previous);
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

    pub(crate) fn receive(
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
        if state.inner.borrow().ingress != BindingIngress::Open
            || !Rc::ptr_eq(&state.inner.borrow().backing, backing)
        {
            return Ok(());
        }
        let consumer = self.consumer.current();
        let Some(consumer) = consumer else {
            state.retire_ingress(BindingIngress::Draining);
            return Ok(());
        };
        let missing = state.inner.borrow_mut().frontier.admit(seq);
        let Some(missing_before) = missing else {
            return Ok(());
        };
        let producer = self.weak.clone();
        let weak_state = Rc::downgrade(&state);
        let receipt = RemoteProducerReceipt::new(state.lifetime.clone(), move |settlement| {
            if let Some((producer, state)) = producer.upgrade().zip(weak_state.upgrade()) {
                producer.complete(&state, seq, settlement);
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
            state.inner.borrow_mut().frontier.refuse(seq);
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
        state.inner.borrow().ingress == BindingIngress::Open && self.is_current(state)
    }

    fn complete(&self, state: &Rc<Binding>, seq: u64, result: RemoteProducerSettlement) {
        if !self.is_current(state) {
            return;
        }
        let advanced = state.inner.borrow_mut().frontier.complete(
            seq,
            result.preceding_gap_registered,
            result.disposition,
        );
        if let Some(run) = &result.finished_launch {
            state.forget_launch(run);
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
        let consumer = self.consumer.current();
        if let Some(consumer) = consumer {
            if overloaded {
                consumer.binding_lost(state.reference.clone(), error);
            } else {
                consumer.binding_failed(state.reference.clone(), error);
            }
        }
    }

    fn request_close(&self, state: &Binding) {
        let backing = {
            let mut current = state.inner.borrow_mut();
            current.ingress = BindingIngress::CloseRequested;
            current.backing.clone()
        };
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
        let report = {
            let mut current = state.inner.borrow_mut();
            let settled = current.frontier.settled();
            current
                .resume
                .take_if(|report| settled >= report.state.replay_through_seq)
        };
        let Some(report) = report else {
            return;
        };
        for run_id in report.run_ids {
            let lost = state.inner.borrow().unsettled.get(&run_id).cloned();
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
            backing: state.inner.borrow().backing.clone(),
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
        if let Some(consumer) = self.consumer.current() {
            consumer.notify(notification);
        }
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
            let (seq, backing) = {
                let current = state.inner.borrow();
                let seq = current.frontier.settled();
                if seq <= current.acknowledged {
                    continue;
                }
                (seq, current.backing.clone())
            };
            if !backing.rpc.transport.connected() {
                continue;
            }
            state.inner.borrow_mut().acknowledged = seq;
            let (_, acks) = pending
                .entry(backing.rpc.transport.id.clone())
                .or_insert_with(|| (backing, Vec::new()));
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
        self.consumer.install_fixture(self.logger.clone());
    }

    fn install_remote_consumer(
        &self,
        consumer: Rc<dyn RemoteProducerConsumer>,
    ) -> Option<Subscription> {
        let mut installed = self.consumer.installed.borrow_mut();
        assert!(
            installed.is_none(),
            "executor integration has two producer consumers"
        );
        *installed = Some(consumer);
        let producers = self.weak.clone();
        Some(Subscription::new(move || {
            if let Some(producers) = producers.upgrade() {
                producers.consumer.installed.borrow_mut().take();
            }
        }))
    }

    fn subscribe(&self, listener: Rc<ProducerListener>) -> Subscription {
        ConsumerSlot::subscribe_fixture(self, listener)
    }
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
        .inner
        .borrow()
        .unsettled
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

pub fn decode_remote_event(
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

pub fn finished_launch(event: &AgentProducerNotificationEvent) -> Option<String> {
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
