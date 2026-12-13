use std::cell::RefCell;
use std::rc::{Rc, Weak};

use async_trait::async_trait;
use garcon_base::domain_error::{DomainError, as_domain_error};
use garcon_contract::browser::{
    BrowserActor, BrowserAgentPolicy, BrowserAutomationRequest, BrowserAutomationResponse,
    BrowserCloseRequest, BrowserCloseResponse, BrowserControlRequest, BrowserDialogRequest,
    BrowserEvent, BrowserInputRequest, BrowserList, BrowserNavigateRequest, BrowserOpenRequest,
    BrowserResizeRequest, BrowserTabResponse, BrowserTabTarget, BrowserWatchRequest,
};
use garcon_contract::error_codes::ErrorCode;
use garcon_interface::browser::{
    BrowserCall, BrowserEventSink, BrowserFrameSink, ExecutionBrowserService,
};
use garcon_interface::resources::{ExecutorCallOptions, ExecutorResult};
use garcon_link::browser_protocol::{BrowserFrameNotification, BrowserNotification};
use garcon_link::rpc::ExecutorRpc;
use garcon_link::rpc_lane::RpcLane;
use garcon_link::rpc_protocol::RpcMethod;
use indexmap::IndexMap;
use serde::{Serialize, de::DeserializeOwned};

use super::sessions::{HeldCallOptions, RemoteSessions};
use super::wire::{decode, encode, own_rpc_error};

const AUTOMATION_TIMEOUT_MS: f64 = 120_000.0;

struct Subscription {
    sink: Rc<dyn BrowserEventSink>,
    rpc: Rc<ExecutorRpc>,
}

struct Watch {
    generation: Rc<()>,
    target: BrowserTabTarget,
    frames: Rc<dyn BrowserFrameSink>,
    bulk: Option<Weak<ExecutorRpc>>,
}

impl Watch {
    fn confirmed_on(&self, rpc: &Rc<ExecutorRpc>) -> bool {
        self.bulk
            .as_ref()
            .and_then(Weak::upgrade)
            .is_some_and(|bulk| Rc::ptr_eq(&bulk, rpc))
    }
}

pub(super) struct RemoteBrowserService {
    sessions: Rc<RemoteSessions>,
    subscription: RefCell<Option<Subscription>>,
    watches: RefCell<IndexMap<String, Watch>>,
    stopping: RefCell<IndexMap<String, Rc<()>>>,
}

impl RemoteBrowserService {
    pub(super) fn new(sessions: Rc<RemoteSessions>) -> Self {
        Self {
            sessions,
            subscription: RefCell::default(),
            watches: RefCell::default(),
            stopping: RefCell::default(),
        }
    }

    pub(super) fn receive(&self, notification: BrowserNotification, rpc: &Rc<ExecutorRpc>) {
        let sink = self
            .subscription
            .borrow()
            .as_ref()
            .filter(|subscription| Rc::ptr_eq(&subscription.rpc, rpc))
            .map(|subscription| Rc::clone(&subscription.sink));
        if let Some(sink) = sink {
            if let BrowserEvent::TabClosed {
                runtime_id, tab_id, ..
            } = &notification.event
            {
                self.stopping.borrow_mut().shift_remove(tab_id);
                let mut watches = self.watches.borrow_mut();
                if watches.get(tab_id).is_some_and(|watch| {
                    watch
                        .target
                        .runtime_id
                        .as_ref()
                        .is_none_or(|id| id == runtime_id)
                }) {
                    watches.shift_remove(tab_id);
                }
            }
            sink.send_event(&notification.event);
        }
    }

    pub(super) fn receive_frame(&self, notification: BrowserFrameNotification) {
        let frames = self
            .watches
            .borrow()
            .get(&notification.frame.tab_id)
            .map(|watch| Rc::clone(&watch.frames));
        if let Some(frames) = frames {
            frames.offer_frame(&notification.frame);
        }
    }

    pub(super) fn bulk_ready(self: &Rc<Self>, bulk: Rc<ExecutorRpc>) {
        let stale: Vec<String> = self
            .watches
            .borrow()
            .iter()
            .filter(|(_, watch)| !watch.confirmed_on(&bulk))
            .map(|(tab_id, _)| tab_id.clone())
            .collect();
        if stale.is_empty() {
            return;
        }
        let service = Rc::clone(self);
        tokio::task::spawn_local(async move {
            for tab_id in stale {
                if !service.current_bulk(&bulk) {
                    break;
                }
                service.rewatch(&bulk, &tab_id).await;
            }
        });
    }

    fn current_bulk(&self, bulk: &Rc<ExecutorRpc>) -> bool {
        bulk.active()
            && self
                .sessions
                .current(RpcLane::Bulk)
                .borrow()
                .as_ref()
                .is_some_and(|lane| Rc::ptr_eq(&lane.rpc, bulk))
    }

    async fn rewatch(&self, bulk: &Rc<ExecutorRpc>, tab_id: &str) {
        let Some((target, generation)) = self
            .watches
            .borrow_mut()
            .get_mut(tab_id)
            .filter(|watch| !watch.confirmed_on(bulk))
            .map(|watch| {
                watch.generation = Rc::new(());
                (watch.target.clone(), Rc::clone(&watch.generation))
            })
        else {
            return;
        };
        let request = BrowserWatchRequest {
            target: target.clone(),
            watching: true,
        };
        match self.send_watch(bulk, &request, &generation).await {
            Ok(()) => {
                if !self.confirm(tab_id, &generation, bulk)
                    && !self.watches.borrow().contains_key(tab_id)
                {
                    let request = BrowserWatchRequest {
                        target,
                        watching: false,
                    };
                    let _ = self.stop_watch(bulk, &request).await;
                }
            }
            Err(error)
                if as_domain_error(error.as_ref()).is_some_and(|error| {
                    error.code == ErrorCode::BROWSER_TAB_NOT_FOUND
                        || error.code == ErrorCode::BROWSER_RUNTIME_CHANGED
                }) =>
            {
                self.forget(tab_id, &generation);
            }
            Err(_) => {}
        }
    }

    fn confirm(&self, tab_id: &str, generation: &Rc<()>, bulk: &Rc<ExecutorRpc>) -> bool {
        match self.watches.borrow_mut().get_mut(tab_id) {
            Some(watch) if Rc::ptr_eq(&watch.generation, generation) => {
                watch.bulk = Some(Rc::downgrade(bulk));
                true
            }
            _ => false,
        }
    }

    fn forget(&self, tab_id: &str, generation: &Rc<()>) {
        let mut watches = self.watches.borrow_mut();
        if watches
            .get(tab_id)
            .is_some_and(|watch| Rc::ptr_eq(&watch.generation, generation))
        {
            watches.shift_remove(tab_id);
        }
    }

    async fn stop_watch(
        &self,
        bulk: &Rc<ExecutorRpc>,
        request: &BrowserWatchRequest,
    ) -> ExecutorResult<()> {
        let id = &request.target.tab_id;
        let generation = Rc::new(());
        self.stopping
            .borrow_mut()
            .insert(id.clone(), generation.clone());
        let result = self.send_watch(bulk, request, &generation).await;
        let mut stopping = self.stopping.borrow_mut();
        if stopping
            .get(id)
            .is_some_and(|current| Rc::ptr_eq(current, &generation))
        {
            stopping.shift_remove(id);
        }
        result
    }

    async fn send_watch(
        &self,
        bulk: &Rc<ExecutorRpc>,
        request: &BrowserWatchRequest,
        generation: &Rc<()>,
    ) -> ExecutorResult<()> {
        use garcon_interface::errors::AgentDeliveryOutcome;
        use garcon_interface::errors::executor_disconnect::as_agent_call_error;
        use std::time::Duration;
        let mut delay = Duration::from_millis(50);
        let id = &request.target.tab_id;
        loop {
            let current = if request.watching {
                self.watches
                    .borrow()
                    .get(id)
                    .is_some_and(|watch| Rc::ptr_eq(&watch.generation, generation))
            } else {
                self.stopping
                    .borrow()
                    .get(id)
                    .is_some_and(|token| Rc::ptr_eq(token, generation))
            };
            if !current {
                return Ok(());
            }
            if !self.current_bulk(bulk) {
                return Err(DomainError::new(
                    ErrorCode::BROWSER_UNAVAILABLE,
                    "Browser bulk session retired.",
                    503,
                    true,
                )
                .into());
            }
            match self.try_watch(bulk, request).await {
                Err(error)
                    if as_domain_error(error.as_ref())
                        .is_some_and(|domain| domain.code == ErrorCode::EXECUTOR_BUSY)
                        || as_agent_call_error(error.as_ref()).is_some_and(|call| {
                            call.outcome == AgentDeliveryOutcome::NotDispatched
                        }) =>
                {
                    tokio::time::sleep(delay).await;
                    delay = (delay * 2).min(Duration::from_secs(2));
                }
                result => return result,
            }
        }
    }

    async fn try_watch(
        &self,
        bulk: &Rc<ExecutorRpc>,
        request: &BrowserWatchRequest,
    ) -> ExecutorResult<()> {
        let options = HeldCallOptions::from(None);
        let held = self.sessions.acquire(RpcLane::Bulk, &options).await?;
        if !Rc::ptr_eq(&held.backing.rpc, bulk) {
            return Err(DomainError::new(
                ErrorCode::BROWSER_UNAVAILABLE,
                "The executor's bulk connection was replaced.",
                503,
                true,
            )
            .into());
        }
        let reply = bulk
            .call(
                "",
                RpcMethod::BrowserWatch,
                encode(request)?,
                held.rpc_options(&options),
            )
            .await
            .map_err(own_rpc_error)?;
        let _: Option<()> = decode(reply.as_ref())?;
        Ok(())
    }

    pub(super) fn disconnect(&self) {
        self.stopping.borrow_mut().clear();
        self.subscription.borrow_mut().take();
        self.watches.borrow_mut().clear();
    }

    async fn viewer_call(&self, method: RpcMethod, request: impl Serialize) -> ExecutorResult<()> {
        let primary = self
            .sessions
            .current(RpcLane::Primary)
            .borrow()
            .clone()
            .filter(|session| session.rpc.active())
            .ok_or_else(|| {
                super::sessions::not_dispatched("The browser primary session is unavailable.")
            })?;
        let reply = primary
            .rpc
            .call("", method, encode(request)?, Default::default())
            .await
            .map_err(own_rpc_error)?;
        let _: Option<()> = decode(reply.as_ref())?;
        Ok(())
    }

    async fn call<T: DeserializeOwned, R: Serialize>(
        &self,
        method: RpcMethod,
        mut request: R,
        call: Option<BrowserCall<'_>>,
        refresh: impl Fn(&mut R, BrowserAgentPolicy),
    ) -> ExecutorResult<T> {
        let (options, authority) = match call {
            Some(BrowserCall::Controller(check)) => (None, Some(check)),
            Some(BrowserCall::Executor(options)) => (Some(options), None),
            None => (None, None),
        };
        let options = match method {
            RpcMethod::BrowserOpen | RpcMethod::BrowserNavigate | RpcMethod::BrowserAutomate => {
                automation_options(options)
            }
            _ => options.into(),
        };
        let lane =
            garcon_link::rpc_routing::rpc_lane(method, &serde_json::Value::Null, RpcLane::Primary)?;
        let reply = self
            .sessions
            .send(lane, options.clone(), |session| {
                let payload = (|| {
                    if let Some(check) = authority {
                        refresh(&mut request, check()?);
                    }
                    encode(&request)
                })();
                let rpc_options = session.rpc_options(&options);
                async move {
                    session
                        .backing
                        .rpc
                        .call("", method, payload?, rpc_options)
                        .await
                        .map_err(own_rpc_error)
                }
            })
            .await?;
        decode(reply.as_ref())
    }
}

#[async_trait(?Send)]
impl ExecutionBrowserService for RemoteBrowserService {
    async fn subscribe(
        &self,
        sink: Rc<dyn BrowserEventSink>,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<BrowserList> {
        let options = HeldCallOptions::from(options);
        let held = self.sessions.acquire(RpcLane::Primary, &options).await?;
        let rpc = Rc::clone(&held.backing.rpc);
        self.subscription.replace(Some(Subscription {
            sink,
            rpc: Rc::clone(&rpc),
        }));
        let reply = rpc
            .call(
                "",
                RpcMethod::BrowserSubscribe,
                encode(serde_json::json!({}))?,
                held.rpc_options(&options),
            )
            .await
            .map_err(own_rpc_error);
        match reply {
            Ok(reply) => decode(reply.as_ref()),
            Err(error) => {
                let mut subscription = self.subscription.borrow_mut();
                if subscription
                    .as_ref()
                    .is_some_and(|current| Rc::ptr_eq(&current.rpc, &rpc))
                {
                    subscription.take();
                }
                Err(error)
            }
        }
    }

    fn unsubscribe(&self, connection_id: &str) {
        let mut subscription = self.subscription.borrow_mut();
        if subscription
            .as_ref()
            .is_some_and(|current| current.sink.connection_id() == connection_id)
        {
            subscription.take();
        }
    }

    async fn list(&self, options: Option<BrowserCall<'_>>) -> ExecutorResult<BrowserList> {
        self.call(
            RpcMethod::BrowserList,
            serde_json::json!({}),
            options,
            |_, _| {},
        )
        .await
    }

    async fn open(
        &self,
        request: BrowserOpenRequest,
        options: Option<BrowserCall<'_>>,
    ) -> ExecutorResult<BrowserTabResponse> {
        self.call(
            RpcMethod::BrowserOpen,
            request,
            options,
            |request, policy| refresh_actor(&mut request.actor, policy),
        )
        .await
    }

    async fn close(
        &self,
        request: BrowserCloseRequest,
        options: Option<BrowserCall<'_>>,
    ) -> ExecutorResult<BrowserCloseResponse> {
        self.call(
            RpcMethod::BrowserClose,
            request,
            options,
            |request, policy| refresh_actor(&mut request.actor, policy),
        )
        .await
    }

    async fn navigate(
        &self,
        request: BrowserNavigateRequest,
        options: Option<BrowserCall<'_>>,
    ) -> ExecutorResult<BrowserTabResponse> {
        self.call(
            RpcMethod::BrowserNavigate,
            request,
            options,
            |request, policy| refresh_actor(&mut request.actor, policy),
        )
        .await
    }

    async fn control(
        &self,
        request: BrowserControlRequest,
        options: Option<BrowserCall<'_>>,
    ) -> ExecutorResult<BrowserTabResponse> {
        self.call(
            RpcMethod::BrowserControl,
            request,
            options,
            |request, policy| refresh_actor(&mut request.actor, policy),
        )
        .await
    }

    async fn dialog(
        &self,
        request: BrowserDialogRequest,
        options: Option<BrowserCall<'_>>,
    ) -> ExecutorResult<BrowserTabResponse> {
        self.call(
            RpcMethod::BrowserDialog,
            request,
            options,
            |request, policy| refresh_actor(&mut request.actor, policy),
        )
        .await
    }

    async fn watch(
        &self,
        request: BrowserWatchRequest,
        frames: Rc<dyn BrowserFrameSink>,
    ) -> ExecutorResult<()> {
        let tab_id = request.target.tab_id.clone();
        if let Some(runtime) = request.target.runtime_id.as_ref()
            && self
                .watches
                .borrow()
                .get(&tab_id)
                .and_then(|watch| watch.target.runtime_id.as_ref())
                .is_some_and(|id| id != runtime)
        {
            return Err(DomainError::new(
                ErrorCode::BROWSER_RUNTIME_CHANGED,
                "The browser runtime changed. List tabs again.",
                409,
                false,
            )
            .into());
        }
        if !request.watching {
            self.watches.borrow_mut().shift_remove(&tab_id);
            let options = HeldCallOptions::from(None);
            let held = self.sessions.acquire(RpcLane::Bulk, &options).await?;
            if self.watches.borrow().contains_key(&tab_id) {
                return Ok(());
            }
            return self
                .stop_watch(&Rc::clone(&held.backing.rpc), &request)
                .await;
        }
        let generation = Rc::new(());
        self.stopping.borrow_mut().shift_remove(&tab_id);
        self.watches.borrow_mut().insert(
            tab_id.clone(),
            Watch {
                generation: generation.clone(),
                target: request.target.clone(),
                frames,
                bulk: None,
            },
        );
        let options = HeldCallOptions::from(None);
        let sent = async {
            let held = self.sessions.acquire(RpcLane::Bulk, &options).await?;
            let bulk = Rc::clone(&held.backing.rpc);
            self.send_watch(&bulk, &request, &generation)
                .await
                .map(|()| bulk)
        }
        .await;
        match sent {
            Ok(bulk) => {
                self.confirm(&tab_id, &generation, &bulk);
                Ok(())
            }
            Err(error) => {
                if as_domain_error(error.as_ref()).is_some_and(|error| {
                    error.code == ErrorCode::BROWSER_TAB_NOT_FOUND
                        || error.code == ErrorCode::BROWSER_RUNTIME_CHANGED
                }) {
                    self.forget(&tab_id, &generation);
                }
                Err(error)
            }
        }
    }

    fn end_frames(&self, route_id: &str) {
        self.watches
            .borrow_mut()
            .retain(|_, watch| watch.frames.route_id() != route_id);
    }

    async fn input(&self, request: BrowserInputRequest) -> ExecutorResult<()> {
        self.viewer_call(RpcMethod::BrowserInput, request).await
    }

    async fn resize(&self, request: BrowserResizeRequest) -> ExecutorResult<()> {
        self.viewer_call(RpcMethod::BrowserResize, request).await
    }

    async fn automate(
        &self,
        request: BrowserAutomationRequest,
        options: Option<BrowserCall<'_>>,
    ) -> ExecutorResult<BrowserAutomationResponse> {
        self.call(
            RpcMethod::BrowserAutomate,
            request,
            options,
            |request, policy| request.policy = policy,
        )
        .await
    }
}

fn refresh_actor(actor: &mut BrowserActor, policy: BrowserAgentPolicy) {
    if actor.is_agent() {
        *actor = BrowserActor::Agent { policy };
    }
}

fn automation_options(options: Option<ExecutorCallOptions>) -> HeldCallOptions {
    let mut options = options.unwrap_or_default();
    options.timeout_ms.get_or_insert(AUTOMATION_TIMEOUT_MS);
    Some(options).into()
}

#[cfg(test)]
mod tests {
    use super::super::remote_client_worker_fixture::{Worker, reply};
    use super::*;

    struct Frames;
    impl BrowserEventSink for Frames {
        fn connection_id(&self) -> &str {
            "events"
        }
        fn send_event(&self, _: &garcon_contract::browser::BrowserEvent) {}
    }
    impl BrowserFrameSink for Frames {
        fn route_id(&self) -> &str {
            "sink"
        }
        fn offer_frame(&self, _: &garcon_contract::browser::BrowserFrame) -> bool {
            true
        }
    }

    #[tokio::test(start_paused = true)]
    async fn closed_tabs_are_not_rewatched_on_bulk_recovery() {
        use garcon_contract::browser::BrowserCloseReason;
        tokio::task::LocalSet::new()
            .run_until(async {
                let worker = Worker::new(reply(serde_json::Value::Null));
                let service = Rc::new(RemoteBrowserService::new(worker.sessions.clone()));
                let primary = worker
                    .sessions
                    .current(RpcLane::Primary)
                    .borrow()
                    .clone()
                    .expect("primary");
                service.subscription.replace(Some(Subscription {
                    sink: Rc::new(Frames),
                    rpc: primary.rpc.clone(),
                }));
                let bulk = worker.sessions.current(RpcLane::Bulk).take().expect("bulk");
                service
                    .watch(
                        BrowserWatchRequest {
                            target: BrowserTabTarget {
                                runtime_id: Some("runtime".into()),
                                tab_id: "tab".into(),
                            },
                            watching: true,
                        },
                        Rc::new(Frames),
                    )
                    .await
                    .expect_err("bulk timeout");
                let closed = |runtime: &str| BrowserNotification {
                    event: BrowserEvent::TabClosed {
                        runtime_id: runtime.into(),
                        tab_id: "tab".into(),
                        reason: BrowserCloseReason::Closed,
                    },
                };
                service.receive(closed("old"), &primary.rpc);
                assert!(service.watches.borrow().contains_key("tab"));
                service.receive(closed("runtime"), &primary.rpc);
                worker
                    .sessions
                    .set_backing(RpcLane::Bulk, Some(bulk.clone()));
                service.bulk_ready(bulk.rpc.clone());
                tokio::time::sleep(std::time::Duration::from_secs(1)).await;
                assert!(worker.calls.borrow().is_empty());
            })
            .await;
    }

    #[tokio::test(start_paused = true)]
    async fn revoked_authority_stops_automation_waiting_for_bulk() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let worker = Worker::new(reply(serde_json::Value::Null));
                let service = RemoteBrowserService::new(worker.sessions.clone());
                let bulk = worker.sessions.current(RpcLane::Bulk).take().expect("bulk");
                let revoked = std::cell::Cell::new(false);
                let authority = || {
                    if revoked.get() {
                        Err("revoked".into())
                    } else {
                        Ok(BrowserAgentPolicy::default())
                    }
                };
                let mut pending = service.automate(
                    BrowserAutomationRequest {
                        target: BrowserTabTarget {
                            runtime_id: None,
                            tab_id: "tab".into(),
                        },
                        action: garcon_contract::browser::BrowserAutomationAction::Snapshot,
                        policy: BrowserAgentPolicy::default(),
                    },
                    Some(BrowserCall::Controller(&authority)),
                );
                tokio::select! {
                    biased;
                    _ = &mut pending => panic!("bulk unavailable"),
                    _ = tokio::task::yield_now() => {}
                }
                revoked.set(true);
                worker.sessions.set_backing(RpcLane::Bulk, Some(bulk));
                assert_eq!(pending.await.expect_err("authority").to_string(), "revoked");
                assert!(worker.calls.borrow().is_empty());
            })
            .await;
    }

    #[tokio::test(start_paused = true)]
    async fn unsent_viewer_input_never_reaches_replacement_primary() {
        use garcon_contract::browser::BrowserInputEvent;
        tokio::task::LocalSet::new()
            .run_until(async {
                let worker = Worker::new(reply(serde_json::Value::Null));
                let next = Worker::new(reply(serde_json::Value::Null));
                let service = RemoteBrowserService::new(worker.sessions.clone());
                let primary = worker.sessions.latest().expect("primary");
                primary.rpc.transport.close(None);
                let mut input = service.input(BrowserInputRequest {
                    target: BrowserTabTarget {
                        runtime_id: None,
                        tab_id: "tab".into(),
                    },
                    event: BrowserInputEvent::Text {
                        text: "stale".into(),
                    },
                });
                let result = futures::poll!(&mut input);
                worker.sessions.set_backing(
                    RpcLane::Primary,
                    Some(next.sessions.latest().expect("replacement")),
                );
                let result = match result {
                    std::task::Poll::Ready(result) => result,
                    std::task::Poll::Pending => input.await,
                };
                assert!(next.calls.borrow().is_empty());
                assert!(result.is_err());
            })
            .await;
    }

    #[tokio::test(start_paused = true)]
    async fn retired_bulk_cannot_supersede_second_tab_retry() {
        use std::time::Duration;
        tokio::task::LocalSet::new()
            .run_until(async {
                let busy_once = |tab: &'static str| {
                    let busy = std::cell::Cell::new(true);
                    Worker::new(Rc::new(move |_, request, _| {
                        let reject = request["target"]["tabId"] == tab && busy.replace(false);
                        Box::pin(async move {
                            if reject {
                                return Err(Rc::new(DomainError::new(
                                    ErrorCode::EXECUTOR_BUSY,
                                    "busy",
                                    503,
                                    true,
                                ))
                                    as garcon_link::message_session::SessionError);
                            }
                            Ok(None)
                        })
                    }))
                };
                let worker = busy_once("a");
                let next = busy_once("b");
                let service = Rc::new(RemoteBrowserService::new(worker.sessions.clone()));
                for id in ["a", "b"] {
                    service.watches.borrow_mut().insert(
                        id.into(),
                        Watch {
                            target: BrowserTabTarget {
                                runtime_id: None,
                                tab_id: id.into(),
                            },
                            generation: Rc::new(()),
                            frames: Rc::new(Frames),
                            bulk: None,
                        },
                    );
                }
                let old = worker
                    .sessions
                    .current(RpcLane::Bulk)
                    .borrow()
                    .clone()
                    .expect("bulk");
                service.bulk_ready(old.rpc.clone());
                tokio::time::sleep(Duration::from_millis(10)).await;
                assert_eq!(worker.calls.borrow().len(), 1);
                let replacement = next
                    .sessions
                    .current(RpcLane::Bulk)
                    .take()
                    .expect("replacement");
                worker
                    .sessions
                    .set_backing(RpcLane::Bulk, Some(replacement.clone()));
                service.bulk_ready(replacement.rpc.clone());
                tokio::time::sleep(Duration::from_millis(10)).await;
                assert_eq!(next.calls.borrow().len(), 2);
                tokio::time::sleep(Duration::from_millis(100)).await;
                assert!(service.watches.borrow()["b"].confirmed_on(&replacement.rpc));
                assert_eq!(next.calls.borrow().len(), 3);
            })
            .await;
    }

    #[tokio::test(start_paused = true)]
    async fn watch_and_unwatch_retry_busy_on_same_bulk() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let attempts = std::cell::Cell::new(0);
                let worker = Worker::new(Rc::new(move |_, _, _| {
                    let attempt = attempts.get();
                    attempts.set(attempt + 1);
                    Box::pin(async move {
                        if attempt == 0 || attempt == 2 {
                            return Err(Rc::new(DomainError::new(
                                ErrorCode::EXECUTOR_BUSY,
                                "busy",
                                503,
                                true,
                            ))
                                as garcon_link::message_session::SessionError);
                        }
                        Ok(None)
                    })
                }));
                let service = RemoteBrowserService::new(worker.sessions.clone());
                for watching in [true, false] {
                    let request = BrowserWatchRequest {
                        target: BrowserTabTarget {
                            runtime_id: Some("runtime".into()),
                            tab_id: "tab".into(),
                        },
                        watching,
                    };
                    service
                        .watch(request, Rc::new(Frames))
                        .await
                        .expect("admission recovers");
                }
                assert_eq!(worker.calls.borrow().len(), 4);
                assert!(service.watches.borrow().is_empty());
            })
            .await;
    }

    #[tokio::test(start_paused = true)]
    async fn late_bulk_restores_an_unconfirmed_browser_watch() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let worker = Worker::new(reply(serde_json::Value::Null));
                let service = Rc::new(RemoteBrowserService::new(worker.sessions.clone()));
                let bulk = worker.sessions.current(RpcLane::Bulk).take().expect("bulk");
                let request = BrowserWatchRequest {
                    target: BrowserTabTarget {
                        runtime_id: Some("runtime".into()),
                        tab_id: "tab".into(),
                    },
                    watching: true,
                };
                service
                    .watch(request, Rc::new(Frames))
                    .await
                    .expect_err("bulk timeout");
                worker
                    .sessions
                    .set_backing(RpcLane::Bulk, Some(bulk.clone()));
                service.bulk_ready(bulk.rpc.clone());
                tokio::time::sleep(std::time::Duration::from_secs(1)).await;
                assert_eq!(worker.calls.borrow().len(), 1);
                assert!(service.watches.borrow()["tab"].confirmed_on(&bulk.rpc));
            })
            .await;
    }
}
