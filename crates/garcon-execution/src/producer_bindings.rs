//! Routes executor producer notifications to the transcript lease captured at bind time.
//! The ledger owns the lease; reconnect does not reopen it or retarget it to another worker.

use std::{
    cell::Cell,
    cell::RefCell,
    collections::{HashMap, hash_map::Entry},
    error::Error,
    rc::{Rc, Weak},
    task::{Context, Poll, Waker},
    time::Duration,
};

use garcon_base::subscription::Subscription;

use futures::future::pending;
use garcon_base::{
    executor_disconnect::{ExecutorSessionLostError, reconnect_timed_out},
    keyed_lock::LockAborted,
    log::create_logger,
    panic_containment::{PanicReport, contain_future, contain_sync, spawn_contained},
};
use garcon_interface::{
    errors::{AgentCallError, AgentIntegrationError},
    producer::{
        AgentLaunchOutcome, AgentProducerBindRequest, AgentProducerControlEvent,
        AgentProducerEvent, AgentProducerNotification, AgentProducerNotificationEvent,
        AgentProducerSink, AgentProducers, AgentRunFailureDetail, RemoteProducerConsumer,
        RemoteProducerDisposition, RemoteProducerFrame, RemoteProducerOfferRefusal,
        RemoteProducerReceipt, RemoteProducerSettlement,
    },
    resources::{
        AgentProducerBinding, AgentProducerBindingKind, AgentResourceScope, ExecutorCallOptions,
        ExecutorResult, create_agent_resource_ref,
    },
};
use garcon_js::performance_now_ms;
use garcon_ledger::producer_lease::{ProducerLease, ProducerWrite};
use tokio::sync::watch;

use crate::{
    session_loss_retry::{SessionLossRetrySignal, retry_after_session_loss},
    turn_terminal_settlement::ProducerLeaseState,
    types::LocalExecutionFuture,
};
use garcon_remote_client::{
    remote_client::{decode_remote_event, finished_launch},
    remote_producer_budget::RemoteProducerBudget,
};

pub trait TranscriptProducerLease: ProducerLeaseState + AgentProducerSink {
    fn on_closed(self: Rc<Self>, listener: Box<dyn FnOnce()>);
    fn close(&self) -> ExecutorResult<()>;
    fn publish_with_disposition(
        &self,
        event: AgentProducerEvent,
        settled: &mut dyn FnMut(ProducerWrite),
    ) -> ExecutorResult<()> {
        self.publish(event)?;
        settled(ProducerWrite::Registered);
        Ok(())
    }
}

impl ProducerLeaseState for ProducerLease {
    fn closed(&self) -> bool {
        ProducerLease::closed(self)
    }
}

impl TranscriptProducerLease for ProducerLease {
    fn on_closed(self: Rc<Self>, listener: Box<dyn FnOnce()>) {
        let listener = RefCell::new(Some(listener));
        // INFALLIBLE: only this one-shot callback runs here and it returns Ok.
        let subscription = ProducerLease::on_closed(
            &self,
            Rc::new(move || {
                if let Some(listener) = listener.take() {
                    listener();
                }
                Ok(())
            }),
        )
        .expect("infallible binding close listener");
        self.retain_close_subscription(subscription);
    }

    fn close(&self) -> ExecutorResult<()> {
        ProducerLease::close(self)
    }

    fn publish_with_disposition(
        &self,
        event: AgentProducerEvent,
        settled: &mut dyn FnMut(ProducerWrite),
    ) -> ExecutorResult<()> {
        ProducerLease::publish_with_disposition(self, event, settled)
    }
}

/// Scope is read on every registration attempt and can fail on an offline executor.
pub struct ProducerBindingTarget {
    pub agent_id: String,
    pub producers: Rc<dyn AgentProducers>,
    pub read_scope: Rc<dyn Fn() -> ExecutorResult<AgentResourceScope>>,
}

#[derive(Default)]
pub struct ProducerBindingOptions {
    pub call: ExecutorCallOptions,
    pub abort_reason: Option<Rc<dyn Fn() -> Box<dyn Error>>>,
}

impl ProducerBindingOptions {
    fn abort_reason(&self) -> Box<dyn Error> {
        self.abort_reason.as_ref().map_or_else(
            || Box::new(LockAborted) as Box<dyn Error>,
            |reason| reason(),
        )
    }
}

pub struct LaunchSettledEvent {
    pub run_id: String,
    pub outcome: AgentLaunchOutcome,
}

pub trait ProducerBindingEvents {
    fn on_error(&self, error: &(dyn Error + 'static));
    fn on_publication_failed(
        &self,
        chat_id: &str,
        lease: &Rc<dyn TranscriptProducerLease>,
        error: &AgentRunFailureDetail,
    ) -> ExecutorResult<()>;
    fn on_binding_lost(
        &self,
        chat_id: &str,
        lease: &Rc<dyn TranscriptProducerLease>,
        error: &AgentRunFailureDetail,
    ) -> ExecutorResult<()> {
        self.on_publication_failed(chat_id, lease, error)
    }
    fn on_publication_gap(
        &self,
        chat_id: &str,
        lease: &Rc<dyn TranscriptProducerLease>,
    ) -> ExecutorResult<bool>;
    fn on_launch_settled(
        &self,
        chat_id: &str,
        lease: &Rc<dyn TranscriptProducerLease>,
        agent_id: &str,
        event: LaunchSettledEvent,
    ) -> ExecutorResult<()>;
    fn on_steerable(
        &self,
        chat_id: &str,
        lease: &Rc<dyn TranscriptProducerLease>,
        run_id: &str,
    ) -> ExecutorResult<()>;
}

#[derive(Debug, thiserror::Error)]
#[error("Producer closed during binding")]
struct ProducerClosedDuringBinding;

#[derive(Debug, Clone)]
struct SharedRegistrationError(Rc<Box<dyn Error>>);

impl std::fmt::Display for SharedRegistrationError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Display::fmt(&self.0, formatter)
    }
}

impl Error for SharedRegistrationError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        Some(self.0.as_ref().as_ref())
    }
}

impl SharedRegistrationError {
    fn into_boxed(self) -> Box<dyn Error> {
        // Joiners must see the same concrete executor errors as the first caller.
        let error = self.0.as_ref().as_ref();
        if let Some(error) = error.downcast_ref::<ExecutorSessionLostError>() {
            Box::new(error.clone())
        } else if let Some(error) = error.downcast_ref::<AgentCallError>() {
            Box::new(error.clone())
        } else if let Some(error) = error.downcast_ref::<AgentIntegrationError>() {
            Box::new(error.clone())
        } else {
            Rc::try_unwrap(self.0).unwrap_or_else(|error| Box::new(Self(error)))
        }
    }
}

type Registration = watch::Receiver<Option<Result<AgentProducerBinding, SharedRegistrationError>>>;

struct Route {
    chat_id: String,
    lease: Rc<dyn TranscriptProducerLease>,
    binding: AgentProducerBinding,
    gap_reported: Cell<bool>,
}

enum RunProgress {
    Waiting(Box<dyn FnOnce() -> Option<LocalExecutionFuture<'static>>>),
    Started,
}

type ProducerSubscriptions = Vec<(Weak<dyn AgentProducers>, Subscription)>;

pub struct ProducerBindings {
    leases: RefCell<HashMap<*const (), Registration>>,
    routes: RefCell<HashMap<String, Rc<Route>>>,
    subscriptions: RefCell<ProducerSubscriptions>,
    progress: RefCell<HashMap<String, RunProgress>>,
    events: Rc<dyn ProducerBindingEvents>,
    new_id: Box<dyn Fn() -> String>,
    remote_budget: Rc<RemoteProducerBudget>,
}

impl ProducerBindings {
    pub fn new(
        events: Rc<dyn ProducerBindingEvents>,
        new_id: impl Fn() -> String + 'static,
    ) -> Self {
        Self {
            leases: RefCell::default(),
            routes: RefCell::default(),
            subscriptions: RefCell::default(),
            progress: RefCell::default(),
            events,
            new_id: Box::new(new_id),
            remote_budget: Rc::default(),
        }
    }

    pub async fn bind(
        self: &Rc<Self>,
        integration: ProducerBindingTarget,
        chat_id: &str,
        lease: Rc<dyn TranscriptProducerLease>,
        options: ProducerBindingOptions,
    ) -> ExecutorResult<AgentProducerBinding> {
        if lease.closed() {
            return Err(ProducerClosedDuringBinding.into());
        }
        let key = Rc::as_ptr(&lease).cast::<()>();
        let existing = self.leases.borrow().get(&key).cloned();
        let binding = if let Some(existing) = existing {
            join_within(existing, &options).await?
        } else {
            self.subscribe(&integration);
            let registration =
                self.start_registration(integration, chat_id.into(), lease.clone(), options);
            wait_for_registration(registration).await?
        };
        if lease.closed() {
            return Err(ProducerClosedDuringBinding.into());
        }
        Ok(binding)
    }

    pub fn on_started(
        &self,
        run_id: String,
        callback: impl FnOnce() -> Option<LocalExecutionFuture<'static>> + 'static,
    ) {
        self.progress
            .borrow_mut()
            .insert(run_id, RunProgress::Waiting(Box::new(callback)));
    }

    pub fn has_started(&self, run_id: &str) -> bool {
        matches!(
            self.progress.borrow().get(run_id),
            Some(RunProgress::Started)
        )
    }

    pub fn forget_run(&self, run_id: &str) {
        self.progress.borrow_mut().remove(run_id);
    }

    fn start_registration(
        self: &Rc<Self>,
        integration: ProducerBindingTarget,
        chat_id: String,
        lease: Rc<dyn TranscriptProducerLease>,
        options: ProducerBindingOptions,
    ) -> Registration {
        let key = Rc::as_ptr(&lease).cast::<()>();
        let (resolved, registration) = watch::channel(None);
        self.leases.borrow_mut().insert(key, registration.clone());
        let owner = Rc::downgrade(self);
        let closing = registration.clone();
        let producers = integration.producers.clone();
        let events = self.events.clone();
        lease.clone().on_closed(Box::new(move || {
            if let Some(owner) = owner.upgrade() {
                owner.leases.borrow_mut().remove(&key);
            }
            tokio::task::spawn_local(async move {
                let result = match wait_for_registration(closing).await {
                    Ok(binding) => {
                        if let Some(owner) = owner.upgrade() {
                            owner.routes.borrow_mut().remove(&binding.id);
                        }
                        producers.close(binding, None).await
                    }
                    Err(error) => Err(error),
                };
                if let Err(error) = result {
                    events.on_error(error.as_ref());
                }
            });
        }));
        let owner = self.clone();
        let mut work = Box::pin(async move {
            let reason = || options.abort_reason();
            let signal = options
                .call
                .signal
                .as_ref()
                .map(|token| SessionLossRetrySignal {
                    token,
                    reason: &reason,
                });
            retry_after_session_loss(
                || owner.register(&integration, &chat_id, &lease, &options.call),
                signal,
            )
            .await
        });
        // Registration begins inline and survives every requester dropping its wait.
        let first = work.as_mut().poll(&mut Context::from_waker(Waker::noop()));
        let owner = self.clone();
        let current = registration.clone();
        tokio::task::spawn_local(async move {
            let result = match first {
                Poll::Ready(result) => result,
                Poll::Pending => work.await,
            };
            if result.is_err() {
                let mut leases = owner.leases.borrow_mut();
                if let Entry::Occupied(entry) = leases.entry(key)
                    && entry.get().same_channel(&current)
                {
                    entry.remove();
                }
            }
            resolved.send_replace(Some(
                result.map_err(|error| SharedRegistrationError(Rc::new(error))),
            ));
        });
        registration
    }

    async fn register(
        &self,
        integration: &ProducerBindingTarget,
        chat_id: &str,
        lease: &Rc<dyn TranscriptProducerLease>,
        options: &ExecutorCallOptions,
    ) -> ExecutorResult<AgentProducerBinding> {
        let binding = create_agent_resource_ref(
            (integration.read_scope)()?,
            AgentProducerBindingKind::Producer,
            self.new_id.as_ref(),
        );
        self.routes.borrow_mut().insert(
            binding.id.clone(),
            Rc::new(Route {
                chat_id: chat_id.into(),
                lease: lease.clone(),
                binding: binding.clone(),
                gap_reported: Cell::new(false),
            }),
        );
        let captured = binding.clone();
        let producers = Rc::downgrade(&integration.producers);
        lease.clone().on_closed(Box::new(move || {
            if let Some(producers) = producers.upgrade() {
                producers.fence_remote(captured);
            }
        }));
        if let Err(error) = integration
            .producers
            .bind(
                AgentProducerBindRequest {
                    binding: binding.clone(),
                    chat_id: chat_id.into(),
                },
                Some(options.clone()),
            )
            .await
        {
            self.routes.borrow_mut().remove(&binding.id);
            return Err(error);
        }
        Ok(binding)
    }

    fn subscribe(self: &Rc<Self>, integration: &ProducerBindingTarget) {
        let weak_producers = Rc::downgrade(&integration.producers);
        {
            let mut subscriptions = self.subscriptions.borrow_mut();
            subscriptions.retain(|(producers, _)| producers.strong_count() > 0);
            if subscriptions
                .iter()
                .any(|(producers, _)| producers.ptr_eq(&weak_producers))
            {
                return;
            }
        }
        let owner = Rc::downgrade(self);
        let agent_id = integration.agent_id.clone();
        if let Some(unsubscribe) =
            integration
                .producers
                .install_remote_consumer(Rc::new(BindingConsumer {
                    owner: owner.clone(),
                    agent_id: agent_id.clone(),
                }))
        {
            self.subscriptions
                .borrow_mut()
                .push((weak_producers, Subscription::new(unsubscribe)));
        } else {
            let unsubscribe = integration
                .producers
                .subscribe(Rc::new(move |notification| {
                    if let Some(owner) = owner.upgrade() {
                        owner.on_notification(&agent_id, notification);
                    }
                    Ok(())
                }));
            self.subscriptions
                .borrow_mut()
                .push((weak_producers, Subscription::new(unsubscribe)));
        }
    }

    fn on_notification(&self, agent_id: &str, notification: AgentProducerNotification) {
        if let Some(route) = self.route(&notification.binding)
            && let Err(error) = self.apply(agent_id, &route, notification.event, &mut |_| {})
        {
            self.events.on_error(error.as_ref());
        }
    }

    fn route(&self, binding: &AgentProducerBinding) -> Option<Rc<Route>> {
        self.routes
            .borrow()
            .get(&binding.id)
            .filter(|route| {
                !route.lease.closed()
                    && &route.binding == binding
                    && [
                        &binding.id,
                        &binding.scope.executor_id,
                        &binding.scope.instance_id,
                        &binding.scope.integration_id,
                    ]
                    .into_iter()
                    .all(|id| !id.is_empty())
            })
            .cloned()
    }

    fn apply(
        &self,
        agent_id: &str,
        route: &Route,
        event: AgentProducerNotificationEvent,
        settled: &mut dyn FnMut(ProducerWrite),
    ) -> ExecutorResult<()> {
        let Route { chat_id, lease, .. } = route;
        use AgentProducerNotificationEvent::{Control, Provider};
        match event {
            Control(AgentProducerControlEvent::PublicationFailed { error }) => {
                if let Err(error) = self.events.on_publication_failed(chat_id, lease, &error) {
                    self.events.on_error(error.as_ref());
                }
                lease.close()?;
            }
            Control(AgentProducerControlEvent::PublicationGap) => {
                self.events.on_publication_gap(chat_id, lease)?;
            }
            Control(AgentProducerControlEvent::LaunchSettled { run_id, outcome }) => {
                self.events.on_launch_settled(
                    chat_id,
                    lease,
                    agent_id,
                    LaunchSettledEvent { run_id, outcome },
                )?;
            }
            Control(AgentProducerControlEvent::Steerable { run_id }) => {
                self.events.on_steerable(chat_id, lease, &run_id)?;
            }
            Control(AgentProducerControlEvent::Started { run_id }) => {
                self.started(run_id);
            }
            Provider(event) => {
                if let AgentProducerEvent::RunEnded { run_id, .. } = &event {
                    self.forget_run(run_id);
                }
                return lease.publish_with_disposition(event, settled);
            }
        }
        settled(ProducerWrite::NoOp);
        Ok(())
    }

    fn started(&self, run_id: String) {
        let callback = match self.progress.borrow_mut().entry(run_id) {
            Entry::Occupied(mut entry) => match entry.insert(RunProgress::Started) {
                RunProgress::Waiting(callback) => callback,
                RunProgress::Started => return,
            },
            Entry::Vacant(_) => return,
        };
        let work = contain_sync("execution.producer.started.callback", callback);
        let work = match work {
            Ok(work) => work,
            Err(report) => {
                log_contained_panic(&report);
                return;
            }
        };
        if let Some(work) = work {
            let mut work = Box::pin(contain_future("execution.producer.started", work));
            let first = work.as_mut().poll(&mut Context::from_waker(Waker::noop()));
            let events = self.events.clone();
            let logger = Rc::new(create_logger("producer-bindings"));
            spawn_contained("execution.producer.started.settle", logger, async move {
                let result = match first {
                    Poll::Ready(result) => result,
                    Poll::Pending => work.await,
                };
                match result {
                    Ok(Ok(())) => {}
                    Ok(Err(error)) => events.on_error(error.as_ref()),
                    Err(report) => log_contained_panic(&report),
                }
            });
        }
    }
}

struct BindingConsumer {
    owner: Weak<ProducerBindings>,
    agent_id: String,
}

impl RemoteProducerConsumer for BindingConsumer {
    fn try_offer(
        &self,
        frame: RemoteProducerFrame<'_>,
        receipt: RemoteProducerReceipt,
    ) -> Result<(), (RemoteProducerOfferRefusal, RemoteProducerReceipt)> {
        if !receipt.can_settle() {
            return Err((RemoteProducerOfferRefusal::Closed, receipt));
        }
        let Some(owner) = self.owner.upgrade() else {
            return Err((RemoteProducerOfferRefusal::Closed, receipt));
        };
        let Some(route) = owner.route(&frame.binding) else {
            return Err((RemoteProducerOfferRefusal::Closed, receipt));
        };
        let Some(credit) = owner
            .remote_budget
            .reserve(&route.chat_id, frame.wire_bytes)
        else {
            return Err((RemoteProducerOfferRefusal::Overloaded, receipt));
        };
        let mut credit = Some(credit);
        let mut settlement = RemoteProducerSettlement {
            disposition: RemoteProducerDisposition::Failed,
            preceding_gap_registered: false,
            finished_launch: None,
            failure: None,
        };
        let work = contain_sync(
            "execution.producer.remote.settle",
            || -> ExecutorResult<()> {
                use AgentProducerControlEvent::{PublicationFailed, PublicationGap};
                use AgentProducerNotificationEvent::Control;
                if frame.missing_before.is_some() {
                    owner.register_gap(&route)?;
                    settlement.preceding_gap_registered = true;
                }
                let event = decode_remote_event(&frame, &create_logger("producer-bindings"));
                drop(frame);
                match event {
                    Control(PublicationFailed { error }) => {
                        settlement.failure = Some(error);
                    }
                    Control(PublicationGap) => {
                        owner.register_gap(&route)?;
                        settlement.disposition = RemoteProducerDisposition::Gap;
                    }
                    event => {
                        route.gap_reported.set(false);
                        let mut launch = finished_launch(&event);
                        owner.apply(&self.agent_id, &route, event, &mut |result| {
                            settlement.finished_launch = launch.take();
                            settlement.disposition = match result {
                                ProducerWrite::Registered => RemoteProducerDisposition::Registered,
                                ProducerWrite::NoOp => RemoteProducerDisposition::NoOp,
                            };
                            drop(credit.take());
                        })?;
                    }
                }
                Ok(())
            },
        );
        drop(credit);
        // Launch reconciliation must not overtake this frame's inline effects.
        receipt.settle(settlement);
        match work {
            Ok(Err(error)) => owner.events.on_error(error.as_ref()),
            Err(panic) => log_contained_panic(&panic),
            Ok(Ok(())) => {}
        }
        Ok(())
    }

    fn binding_failed(&self, binding: AgentProducerBinding, error: AgentRunFailureDetail) {
        self.notify(AgentProducerNotification {
            binding,
            event: AgentProducerNotificationEvent::Control(
                AgentProducerControlEvent::PublicationFailed { error },
            ),
        });
    }

    fn binding_lost(&self, binding: AgentProducerBinding, error: AgentRunFailureDetail) {
        if let Some(owner) = self.owner.upgrade()
            && let Some(route) = owner.route(&binding)
        {
            if let Err(error) = owner
                .events
                .on_binding_lost(&route.chat_id, &route.lease, &error)
            {
                owner.events.on_error(error.as_ref());
            }
            if let Err(error) = route.lease.close() {
                owner.events.on_error(error.as_ref());
            }
        }
    }

    fn notify(&self, notification: AgentProducerNotification) {
        if let Some(owner) = self.owner.upgrade() {
            owner.on_notification(&self.agent_id, notification);
        }
    }
}

impl ProducerBindings {
    fn register_gap(&self, route: &Route) -> ExecutorResult<()> {
        if !route.gap_reported.get() {
            if !self
                .events
                .on_publication_gap(&route.chat_id, &route.lease)?
            {
                return Err("Remote producer gap could not be registered".into());
            }
            route.gap_reported.set(true);
        }
        Ok(())
    }
}

async fn wait_for_registration(
    mut registration: Registration,
) -> ExecutorResult<AgentProducerBinding> {
    let value = registration.wait_for(Option::is_some).await?;
    // INFALLIBLE: wait_for returns only after the result has been published.
    value
        .as_ref()
        .expect("registration resolved")
        .clone()
        .map_err(SharedRegistrationError::into_boxed)
}

async fn join_within(
    registration: Registration,
    options: &ProducerBindingOptions,
) -> ExecutorResult<AgentProducerBinding> {
    let duration = options.call.dispatch_deadline.map(|deadline| {
        Duration::try_from_secs_f64(((deadline - performance_now_ms()) / 1000.0).max(0.0))
            .unwrap_or_default()
    });
    let expiry = async {
        match duration {
            Some(duration) => tokio::time::sleep(duration).await,
            None => pending().await,
        }
    };
    let cancelled = async {
        match &options.call.signal {
            Some(signal) => signal.cancelled().await,
            None => pending().await,
        }
    };
    tokio::select! {
        biased;
        () = cancelled => Err(options.abort_reason()),
        result = wait_for_registration(registration) => result,
        () = expiry => Err(reconnect_timed_out().into()),
    }
}

fn log_contained_panic(report: &PanicReport) {
    report.log(
        &create_logger("producer-bindings"),
        "Producer binding failed",
    );
}
