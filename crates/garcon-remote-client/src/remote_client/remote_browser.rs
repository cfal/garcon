use std::cell::RefCell;
use std::rc::{Rc, Weak};
use std::time::Duration;

use async_trait::async_trait;
use garcon_contract::browser::{
    BrowserActor, BrowserAgentPolicy, BrowserAutomationRequest, BrowserAutomationResponse,
    BrowserCloseRequest, BrowserCloseResponse, BrowserControlRequest, BrowserDialogRequest,
    BrowserEvent, BrowserInputRequest, BrowserList, BrowserNavigateRequest, BrowserOpenRequest,
    BrowserResizeRequest, BrowserTabResponse, BrowserTabTarget, BrowserWatchRequest,
};
use garcon_contract::error_codes::ErrorCode;
use garcon_interface::resources::{ExecutorCallOptions, ExecutorResult};
use garcon_interface::{
    browser::{BrowserCall, BrowserEventSink, BrowserFrameSink, ExecutionBrowserService},
    domain_error::{DomainError, as_domain_error},
};
use garcon_link::browser_protocol::{BrowserFrameNotification, BrowserNotification};
use garcon_link::rpc::ExecutorRpc;
use garcon_link::rpc_lane::RpcLane;
use garcon_link::rpc_protocol::RpcMethod;
use indexmap::IndexMap;
use serde::{Serialize, de::DeserializeOwned};

use super::sessions::{HeldCallOptions, RemoteSessions};
use super::wire::{decode, encode, own_rpc_error};

const AUTOMATION_TIMEOUT: Duration = Duration::from_secs(120);
const MAX_STREAMS_PER_TAB: usize = 2;
const MAX_STREAMS_PER_BULK: usize =
    garcon_contract::browser::BROWSER_MAX_TABS * MAX_STREAMS_PER_TAB;

struct Subscription {
    sink: Rc<dyn BrowserEventSink>,
    rpc: Rc<ExecutorRpc>,
}

struct IssuedStream {
    stopping: bool,
    bulk: Weak<ExecutorRpc>,
    target: BrowserTabTarget,
}

impl IssuedStream {
    fn owns(&self, bulk: &Rc<ExecutorRpc>, tab_id: &str) -> bool {
        self.target.tab_id == tab_id && self.bulk.ptr_eq(&Rc::downgrade(bulk))
    }
}

struct Watch {
    generation: uuid::Uuid,
    target: BrowserTabTarget,
    frames: Rc<dyn BrowserFrameSink>,
    bulk: Weak<ExecutorRpc>,
}

impl Watch {
    fn confirmed_on(&self, rpc: &Rc<ExecutorRpc>) -> bool {
        self.bulk.ptr_eq(&Rc::downgrade(rpc))
    }
}

pub(super) struct RemoteBrowserService {
    sessions: Rc<RemoteSessions>,
    subscription: RefCell<Option<Subscription>>,
    watches: RefCell<IndexMap<String, Watch>>,
    streams: RefCell<IndexMap<uuid::Uuid, IssuedStream>>,
}

impl RemoteBrowserService {
    pub(super) fn new(sessions: Rc<RemoteSessions>) -> Self {
        Self {
            sessions,
            subscription: RefCell::default(),
            watches: RefCell::default(),
            streams: RefCell::default(),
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
                self.streams.borrow_mut().retain(|_, stop| {
                    stop.target.tab_id != *tab_id
                        || stop
                            .target
                            .runtime_id
                            .as_ref()
                            .is_some_and(|id| id != runtime_id)
                });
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

    pub(super) fn receive_frame(
        &self,
        notification: BrowserFrameNotification,
        source: &Rc<ExecutorRpc>,
    ) {
        if !self.current_bulk(source) {
            return;
        }
        let frames = self
            .watches
            .borrow()
            .get(&notification.frame.tab_id)
            .filter(|watch| {
                watch.generation.to_string() == notification.stream_id
                    && watch
                        .target
                        .runtime_id
                        .as_ref()
                        .is_none_or(|id| id == &notification.frame.runtime_id)
            })
            .map(|watch| Rc::clone(&watch.frames));
        if let Some(frames) = frames {
            frames.offer_frame(&notification.frame);
        }
    }

    pub(super) fn bulk_ready(self: &Rc<Self>, bulk: Rc<ExecutorRpc>) {
        if !self.current_bulk(&bulk) {
            return;
        }
        self.streams
            .borrow_mut()
            .retain(|_, stop| stop.bulk.ptr_eq(&Rc::downgrade(&bulk)));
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
                watch.generation = uuid::Uuid::new_v4();
                watch.bulk = Weak::new();
                (watch.target.clone(), watch.generation)
            })
        else {
            return;
        };
        let request = BrowserWatchRequest {
            target,
            watching: true,
        };
        let result = self.start_watch(bulk, &request, &generation).await;
        let _ = self.settle_watch(tab_id, &generation, result.map(|()| Rc::clone(bulk)));
    }

    fn settle_watch(
        &self,
        tab_id: &str,
        generation: &uuid::Uuid,
        result: ExecutorResult<Rc<ExecutorRpc>>,
    ) -> ExecutorResult<()> {
        match result {
            Ok(bulk) => {
                self.confirm(tab_id, generation, &bulk);
                Ok(())
            }
            Err(error) => {
                if as_domain_error(error.as_ref()).is_some_and(|error| {
                    matches!(
                        error.code,
                        ErrorCode::BROWSER_TAB_NOT_FOUND | ErrorCode::BROWSER_RUNTIME_CHANGED
                    )
                }) {
                    self.forget(tab_id, generation);
                }
                Err(error)
            }
        }
    }

    fn confirm(&self, tab_id: &str, generation: &uuid::Uuid, bulk: &Rc<ExecutorRpc>) {
        if let Some(watch) = self.watches.borrow_mut().get_mut(tab_id)
            && &watch.generation == generation
            && self.current_bulk(bulk)
        {
            watch.bulk = Rc::downgrade(bulk);
            self.streams
                .borrow_mut()
                .retain(|id, stream| id == generation || !stream.owns(bulk, tab_id));
        }
    }

    fn forget(&self, tab_id: &str, generation: &uuid::Uuid) {
        self.streams.borrow_mut().shift_remove(generation);
        let mut watches = self.watches.borrow_mut();
        if watches
            .get(tab_id)
            .is_some_and(|watch| &watch.generation == generation)
        {
            watches.shift_remove(tab_id);
        }
    }

    async fn stop_watch(&self, id: uuid::Uuid) -> ExecutorResult<()> {
        let (bulk, target) = {
            let mut streams = self.streams.borrow_mut();
            let Some(stream) = streams.get_mut(&id).filter(|stream| !stream.stopping) else {
                return Ok(());
            };
            stream.stopping = true;
            (stream.bulk.clone(), stream.target.clone())
        };
        let _cleanup = garcon_base::panic_containment::defer(|| {
            self.streams.borrow_mut().shift_remove(&id);
        });
        let Some(bulk) = bulk.upgrade() else {
            return Ok(());
        };
        let request = BrowserWatchRequest {
            target,
            watching: false,
        };
        self.send_watch(&bulk, &request, &id).await
    }

    async fn start_watch(
        &self,
        bulk: &Rc<ExecutorRpc>,
        request: &BrowserWatchRequest,
        generation: &uuid::Uuid,
    ) -> ExecutorResult<()> {
        let tab_id = &request.target.tab_id;
        if !self.current_watch(tab_id, generation) {
            return Ok(());
        }
        if !self.has_stream_capacity(bulk, tab_id, generation) {
            let displaced = self
                .streams
                .borrow()
                .iter()
                .filter(|(_, stream)| stream.owns(bulk, tab_id) && !stream.stopping)
                .nth(MAX_STREAMS_PER_TAB - 1)
                .map(|(id, _)| *id);
            if let Some(id) = displaced {
                self.stop_watch(id).await?;
            }
        }
        self.send_watch(bulk, request, generation).await
    }

    async fn send_watch(
        &self,
        bulk: &Rc<ExecutorRpc>,
        request: &BrowserWatchRequest,
        generation: &uuid::Uuid,
    ) -> ExecutorResult<()> {
        use garcon_interface::errors::AgentDeliveryOutcome;
        use garcon_interface::errors::executor_disconnect::as_agent_call_error;
        let mut delay = Duration::from_millis(50);
        let id = &request.target.tab_id;
        loop {
            let current = if request.watching {
                self.current_watch(id, generation)
            } else {
                self.streams
                    .borrow()
                    .get(generation)
                    .is_some_and(|stream| stream.stopping && stream.owns(bulk, id))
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
            if !request.watching || self.has_stream_capacity(bulk, id, generation) {
                match self.try_watch(bulk, request, generation).await {
                    Err(error)
                        if as_agent_call_error(error.as_ref()).is_some_and(|call| {
                            call.outcome == AgentDeliveryOutcome::NotDispatched
                        }) =>
                    {
                        if request.watching {
                            self.streams.borrow_mut().shift_remove(generation);
                        }
                    }
                    Err(error)
                        if as_domain_error(error.as_ref())
                            .is_some_and(|domain| domain.code == ErrorCode::EXECUTOR_BUSY) => {}
                    result => return result,
                }
            }
            tokio::time::sleep(delay).await;
            delay = (delay * 2).min(Duration::from_secs(2));
        }
    }

    fn current_watch(&self, tab_id: &str, generation: &uuid::Uuid) -> bool {
        self.watches
            .borrow()
            .get(tab_id)
            .is_some_and(|watch| &watch.generation == generation)
    }

    fn has_stream_capacity(
        &self,
        bulk: &Rc<ExecutorRpc>,
        tab_id: &str,
        generation: &uuid::Uuid,
    ) -> bool {
        let streams = self.streams.borrow();
        streams.contains_key(generation)
            || (streams.len() < MAX_STREAMS_PER_BULK
                && streams
                    .values()
                    .filter(|stream| stream.owns(bulk, tab_id))
                    .count()
                    < MAX_STREAMS_PER_TAB)
    }

    async fn try_watch(
        &self,
        bulk: &Rc<ExecutorRpc>,
        request: &BrowserWatchRequest,
        generation: &uuid::Uuid,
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
        if request.watching {
            if !self.current_watch(&request.target.tab_id, generation) {
                return Ok(());
            }
            self.streams
                .borrow_mut()
                .entry(*generation)
                .or_insert_with(|| IssuedStream {
                    target: request.target.clone(),
                    bulk: Rc::downgrade(bulk),
                    stopping: false,
                });
        }
        let reply = bulk
            .call(
                "",
                RpcMethod::BrowserWatch,
                encode(garcon_link::browser_protocol::BrowserWatch {
                    stream_id: generation.to_string(),
                    request: request.clone(),
                })?,
                held.rpc_options(&options),
            )
            .await
            .map_err(own_rpc_error)?;
        let _: Option<()> = decode(reply.as_ref())?;
        Ok(())
    }

    pub(super) fn disconnect(&self) {
        self.streams.borrow_mut().clear();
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
            Some(BrowserCall::CancellableController { check, signal }) => (
                Some(ExecutorCallOptions {
                    signal: Some(signal),
                    ..Default::default()
                }),
                Some(check),
            ),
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
        use garcon_link::browser_protocol::BrowserInventory;
        self.call(
            RpcMethod::BrowserList,
            BrowserInventory::Viewer,
            options,
            |request, policy| *request = BrowserInventory::Agent { policy },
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
            let ids: Vec<_> = self
                .streams
                .borrow()
                .iter()
                .filter(|(_, stream)| stream.target.tab_id == tab_id && !stream.stopping)
                .map(|(id, _)| *id)
                .collect();
            let results =
                futures::future::join_all(ids.into_iter().map(|id| self.stop_watch(id))).await;
            return results.into_iter().collect();
        }
        if let Some(watch) = self.watches.borrow().get(&tab_id)
            && watch.target == request.target
            && Rc::ptr_eq(&watch.frames, &frames)
            && watch
                .bulk
                .upgrade()
                .is_some_and(|bulk| self.current_bulk(&bulk))
        {
            return Ok(());
        }
        let generation = uuid::Uuid::new_v4();
        self.watches.borrow_mut().insert(
            tab_id.clone(),
            Watch {
                generation,
                target: request.target.clone(),
                frames,
                bulk: Weak::new(),
            },
        );
        let options = HeldCallOptions::from(None);
        let sent = async {
            let held = self.sessions.acquire(RpcLane::Bulk, &options).await?;
            let bulk = Rc::clone(&held.backing.rpc);
            self.start_watch(&bulk, &request, &generation)
                .await
                .map(|()| bulk)
        }
        .await;
        self.settle_watch(&tab_id, &generation, sent)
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
    HeldCallOptions::with_default_timeout(options, AUTOMATION_TIMEOUT)
}

#[cfg(test)]
mod tests {
    use super::super::remote_client_worker_fixture::{Worker, reply};
    use super::*;

    #[test]
    fn automation_timeout_defaults_only_when_omitted() {
        assert_eq!(automation_options(None).timeout_ms, Some(120_000.0));
        for timeout_ms in [0.0, 1.25, 180_000.0] {
            let options = automation_options(Some(ExecutorCallOptions {
                timeout_ms: Some(timeout_ms),
                dispatch_deadline: Some(5.5),
                ..Default::default()
            }));
            assert_eq!(options.timeout_ms, Some(timeout_ms));
            assert_eq!(options.dispatch_deadline, Some(5.5));
        }
    }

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
    async fn agent_inventory_sends_policy_and_viewer_inventory_does_not() {
        tokio::task::LocalSet::new().run_until(async {
            let worker = Worker::new(reply(serde_json::json!({"runtimeId":"runtime","available":true,"unavailableReason":null,"maxTabs":8,"tabs":[]})));
            let service = RemoteBrowserService::new(worker.sessions.clone());
            service.list(None).await.unwrap();
            service.list(Some(BrowserCall::Controller(&||Ok(BrowserAgentPolicy::default())))).await.unwrap();
            let calls=worker.calls.borrow();
            assert_eq!(calls[0].request,serde_json::json!({"audience":"viewer"}));
            assert_eq!(calls[1].request,serde_json::json!({"audience":"agent","policy":BrowserAgentPolicy::default()}));
        }).await;
    }

    #[derive(Default)]
    struct Counter(std::cell::Cell<usize>);
    impl BrowserFrameSink for Counter {
        fn route_id(&self) -> &str {
            "viewer"
        }
        fn offer_frame(&self, _: &garcon_contract::browser::BrowserFrame) -> bool {
            self.0.set(self.0.get() + 1);
            true
        }
    }
    fn frame(stream_id: String) -> BrowserFrameNotification {
        BrowserFrameNotification {
            stream_id,
            frame: garcon_contract::browser::BrowserFrame {
                runtime_id: "runtime".into(),
                tab_id: "tab".into(),
                seq: 1,
                data_base64: "AA==".into(),
                width: 1,
                height: 1,
                viewport_width: 1.,
                viewport_height: 1.,
            },
        }
    }

    #[tokio::test(start_paused = true)]
    async fn rewatch_rejects_old_stream_on_the_same_bulk() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let worker = Worker::new(reply(serde_json::Value::Null));
                let service = RemoteBrowserService::new(worker.sessions.clone());
                let bulk = worker
                    .sessions
                    .current(RpcLane::Bulk)
                    .borrow()
                    .as_ref()
                    .unwrap()
                    .rpc
                    .clone();
                let sink = Rc::new(Counter::default());
                for watching in [true, false, true] {
                    service
                        .watch(
                            BrowserWatchRequest {
                                target: BrowserTabTarget {
                                    runtime_id: Some("runtime".into()),
                                    tab_id: "tab".into(),
                                },
                                watching,
                            },
                            sink.clone(),
                        )
                        .await
                        .unwrap();
                }
                let calls = worker.calls.borrow();
                assert_eq!(calls[0].request["streamId"], calls[1].request["streamId"]);
                assert_ne!(calls[0].request["streamId"], calls[2].request["streamId"]);
                for call in calls.iter() {
                    service.receive_frame(
                        frame(call.request["streamId"].as_str().unwrap().into()),
                        &bulk,
                    );
                }
                assert_eq!(sink.0.get(), 1);
            })
            .await;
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
    async fn disconnected_take_cancels_worker_after_controller_waiter_drops() {
        use garcon_contract::browser::BrowserControlAction;
        use std::cell::Cell;
        use std::time::Duration;
        use tokio_util::sync::CancellationToken;

        tokio::task::LocalSet::new()
            .run_until(async {
                let (started, received) = tokio::sync::oneshot::channel();
                let started = Cell::new(Some(started));
                let worker = Worker::new(Rc::new(move |_, _, signal| {
                    started.take().unwrap().send(signal).unwrap();
                    Box::pin(std::future::pending())
                }));
                let service = RemoteBrowserService::new(worker.sessions.clone());
                let checked = Cell::new(false);
                let authority = || {
                    checked.set(true);
                    Ok(BrowserAgentPolicy::default())
                };
                let signal = CancellationToken::new();
                let take = service.control(
                    BrowserControlRequest {
                        target: BrowserTabTarget {
                            runtime_id: None,
                            tab_id: "tab".into(),
                        },
                        actor: BrowserActor::User,
                        action: BrowserControlAction::Take,
                    },
                    Some(BrowserCall::CancellableController {
                        check: &authority,
                        signal: signal.clone(),
                    }),
                );
                let worker_signal = tokio::select! {
                    result = take => panic!("Take settled before disconnect: {result:?}"),
                    started = received => started.unwrap(),
                };
                assert!(checked.get());
                assert!(!worker_signal.is_cancelled());
                signal.cancel();
                tokio::time::timeout(Duration::from_secs(1), worker_signal.cancelled())
                    .await
                    .expect("Take must cancel before the RPC timeout");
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
                        let reject =
                            request["request"]["target"]["tabId"] == tab && busy.replace(false);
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
                            generation: uuid::Uuid::new_v4(),
                            frames: Rc::new(Frames),
                            bulk: Weak::new(),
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

    fn tab_watch(watching: bool) -> BrowserWatchRequest {
        BrowserWatchRequest {
            target: BrowserTabTarget {
                runtime_id: Some("runtime".into()),
                tab_id: "tab".into(),
            },
            watching,
        }
    }

    fn stream_worker(busy: &'static [usize]) -> (Worker, Rc<RefCell<Option<String>>>) {
        let installed = Rc::new(RefCell::new(None));
        let stream = installed.clone();
        let attempts = std::cell::Cell::new(0);
        let worker = Worker::new(Rc::new(move |_, request, _| {
            let attempt = attempts.get();
            attempts.set(attempt + 1);
            if busy.contains(&attempt) {
                return Box::pin(async {
                    Err(Rc::new(DomainError::new(
                        ErrorCode::EXECUTOR_BUSY,
                        "busy",
                        503,
                        true,
                    ))
                        as garcon_link::message_session::SessionError)
                });
            }
            let id = request["streamId"].as_str().unwrap();
            if request["request"]["watching"] == true {
                stream.replace(Some(id.to_owned()));
            } else if stream.borrow().as_deref() == Some(id) {
                stream.take();
            }
            Box::pin(async { Ok(None) })
        }));
        (worker, installed)
    }

    #[tokio::test(start_paused = true)]
    async fn fresh_demand_before_deferred_unwatch_rotates_the_stream() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let (worker, installed) = stream_worker(&[]);
                let service = RemoteBrowserService::new(worker.sessions.clone());
                let bulk = worker
                    .sessions
                    .current(RpcLane::Bulk)
                    .borrow()
                    .as_ref()
                    .unwrap()
                    .rpc
                    .clone();
                let first = Rc::new(Counter::default());
                let second = Rc::new(Counter::default());
                service.watch(tab_watch(true), first.clone()).await.unwrap();
                let old = installed.borrow().clone().unwrap();
                service.receive_frame(frame(old.clone()), &bulk);
                service
                    .watch(tab_watch(true), second.clone())
                    .await
                    .unwrap();
                let current = installed.borrow().clone().unwrap();
                assert_ne!(old, current);
                service.receive_frame(frame(old), &bulk);
                assert_eq!(second.0.get(), 0);
                service.receive_frame(frame(current), &bulk);
                assert_eq!(first.0.get(), 1);
                assert_eq!(second.0.get(), 1);
                service.watch(tab_watch(false), second).await.unwrap();
                assert!(installed.borrow().is_none());
            })
            .await;
    }

    #[tokio::test(start_paused = true)]
    async fn duplicate_start_after_bulk_recovery_preserves_frame_delivery_while_busy() {
        use tokio::time::{Duration, timeout};
        tokio::task::LocalSet::new()
            .run_until(async {
                let (worker, installed) = stream_worker(&[1]);
                let service = Rc::new(RemoteBrowserService::new(worker.sessions.clone()));
                let bulk = worker.sessions.current(RpcLane::Bulk).take().unwrap();
                let sink = Rc::new(Counter::default());
                let watch = |watching| service.watch(tab_watch(watching), sink.clone());
                watch(true).await.expect_err("bulk timeout");
                worker
                    .sessions
                    .set_backing(RpcLane::Bulk, Some(bulk.clone()));
                service.bulk_ready(bulk.rpc.clone());
                tokio::time::sleep(Duration::from_millis(10)).await;
                assert!(service.watches.borrow()["tab"].confirmed_on(&bulk.rpc));
                let id = installed.borrow().clone().unwrap();
                let mut retry = watch(true);
                let result = timeout(Duration::from_millis(10), &mut retry).await;
                service.receive_frame(frame(id), &bulk.rpc);
                assert_eq!(sink.0.get(), 1);
                result
                    .expect("confirmed demand does not wait for admission")
                    .unwrap();
                assert_eq!(worker.calls.borrow().len(), 1);
                watch(false).await.unwrap();
                assert!(installed.borrow().is_none());
                assert!(service.streams.borrow().is_empty());
                assert!(service.watches.borrow().is_empty());
            })
            .await;
    }

    #[tokio::test(start_paused = true)]
    async fn distinct_tab_churn_backpressures_starts_without_blocking_cleanup() {
        use tokio::time::{Duration, timeout};
        tokio::task::LocalSet::new()
            .run_until(async {
                let blocked = Rc::new(std::cell::Cell::new(true));
                let busy = blocked.clone();
                let worker = Worker::new(Rc::new(move |_, request, _| {
                    let reject = busy.get() && request["request"]["watching"] == false;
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
                }));
                let service = RemoteBrowserService::new(worker.sessions.clone());
                let watch = |id: usize, watching| {
                    let mut request = tab_watch(watching);
                    request.target.tab_id = format!("tab-{id}");
                    service.watch(request, Rc::new(Frames))
                };
                let mut stops = Vec::new();
                for id in 0..MAX_STREAMS_PER_BULK {
                    watch(id, true).await.unwrap();
                    let mut stop = watch(id, false);
                    assert!(timeout(Duration::from_millis(1), &mut stop).await.is_err());
                    stops.push(stop);
                }
                let mut waiting = watch(MAX_STREAMS_PER_BULK, true);
                assert!(
                    timeout(Duration::from_millis(1), &mut waiting)
                        .await
                        .is_err()
                );
                assert_eq!(worker.calls.borrow().len(), MAX_STREAMS_PER_BULK * 2);
                assert_eq!(service.streams.borrow().len(), MAX_STREAMS_PER_BULK);
                blocked.set(false);
                stops.pop().unwrap().await.unwrap();
                timeout(Duration::from_secs(1), waiting)
                    .await
                    .unwrap()
                    .unwrap();
                assert_eq!(service.streams.borrow().len(), MAX_STREAMS_PER_BULK);
                futures::future::try_join_all(stops).await.unwrap();
                watch(MAX_STREAMS_PER_BULK, false).await.unwrap();
                assert!(service.streams.borrow().is_empty());
            })
            .await;
    }

    #[tokio::test(start_paused = true)]
    async fn undispatched_start_does_not_reserve_cleanup_capacity() {
        use tokio::time::{Duration, timeout};
        tokio::task::LocalSet::new()
            .run_until(async {
                let worker = Worker::new(Rc::new(|_, _, _| {
                    Box::pin(async {
                        Err(Rc::new(super::super::sessions::not_dispatched("busy"))
                            as garcon_link::message_session::SessionError)
                    })
                }));
                let service = RemoteBrowserService::new(worker.sessions.clone());
                let mut start = service.watch(tab_watch(true), Rc::new(Frames));
                assert!(
                    timeout(Duration::from_millis(10), &mut start)
                        .await
                        .is_err()
                );
                assert!(service.streams.borrow().is_empty());
                service
                    .watch(tab_watch(false), Rc::new(Frames))
                    .await
                    .unwrap();
                start.await.unwrap();
                assert_eq!(worker.calls.borrow().len(), 1);
            })
            .await;
    }

    #[tokio::test(start_paused = true)]
    async fn unconfirmed_rotation_reclaims_capacity_and_confirms_only_the_latest() {
        use tokio::time::{Duration, timeout};
        tokio::task::LocalSet::new()
            .run_until(async {
                let (worker, installed) = stream_worker(&[0, 1]);
                let service = RemoteBrowserService::new(worker.sessions.clone());
                let bulk = worker
                    .sessions
                    .current(RpcLane::Bulk)
                    .borrow()
                    .clone()
                    .unwrap();
                let watch = |watching| service.watch(tab_watch(watching), Rc::new(Frames));
                let mut first = watch(true);
                let mut retry = watch(true);
                for attempt in [&mut first, &mut retry] {
                    assert!(timeout(Duration::from_millis(10), attempt).await.is_err());
                }
                assert_eq!(service.streams.borrow().len(), MAX_STREAMS_PER_TAB);
                timeout(Duration::from_secs(1), service.rewatch(&bulk.rpc, "tab"))
                    .await
                    .unwrap();
                tokio::try_join!(first, retry).unwrap();
                assert_eq!(service.streams.borrow().len(), 1);
                let current = service.watches.borrow()["tab"].generation.to_string();
                assert_eq!(installed.borrow().as_ref(), Some(&current));
                watch(false).await.unwrap();
                assert!(installed.borrow().is_none());
                assert!(service.streams.borrow().is_empty());
            })
            .await;
    }

    #[tokio::test(start_paused = true)]
    async fn busy_rewatch_does_not_cancel_the_installed_stream_stop() {
        use tokio::time::{Duration, timeout};
        tokio::task::LocalSet::new()
            .run_until(async {
                let (worker, installed) = stream_worker(&[1, 2]);
                let service = RemoteBrowserService::new(worker.sessions.clone());
                let watch = |watching| service.watch(tab_watch(watching), Rc::new(Frames));
                watch(true).await.unwrap();
                let mut stop = watch(false);
                let mut replacement = watch(true);
                let before_retry = Duration::from_millis(10);
                assert!(timeout(before_retry, &mut stop).await.is_err());
                assert!(timeout(before_retry, &mut replacement).await.is_err());
                assert_eq!(worker.calls.borrow().len(), 3);
                assert!(installed.borrow().is_some());
                watch(false).await.unwrap();
                tokio::try_join!(stop, replacement).unwrap();
                assert!(installed.borrow().is_none());
                assert!(service.streams.borrow().is_empty());
                assert!(service.watches.borrow().is_empty());
            })
            .await;
    }

    #[tokio::test(start_paused = true)]
    async fn busy_stream_cleanup_bounds_churn_until_stops_are_admitted() {
        use tokio::time::{Duration, timeout};
        tokio::task::LocalSet::new()
            .run_until(async {
                let blocked = Rc::new(std::cell::Cell::new(false));
                let busy = blocked.clone();
                let worker = Worker::new(Rc::new(move |_, _, _| {
                    let reject = busy.get();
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
                }));
                let service = RemoteBrowserService::new(worker.sessions.clone());
                let watch = |watching| service.watch(tab_watch(watching), Rc::new(Frames));
                let before_retry = Duration::from_millis(1);
                watch(true).await.unwrap();
                blocked.set(true);
                let mut first_stop = watch(false);
                assert!(timeout(before_retry, &mut first_stop).await.is_err());
                let mut replacement = watch(true);
                assert!(timeout(before_retry, &mut replacement).await.is_err());
                let mut second_stop = watch(false);
                assert!(timeout(before_retry, &mut second_stop).await.is_err());
                for _ in 0..10 {
                    let mut pending = watch(true);
                    assert!(timeout(before_retry, &mut pending).await.is_err());
                    watch(false).await.unwrap();
                    pending.await.unwrap();
                }
                assert_eq!(worker.calls.borrow().len(), 4);
                assert_eq!(service.streams.borrow().len(), 2);
                blocked.set(false);
                tokio::try_join!(first_stop, second_stop, replacement).unwrap();
                assert!(service.streams.borrow().is_empty());
                let calls = worker.calls.borrow();
                assert_eq!(calls.len(), 6);
                for start in [0, 2] {
                    assert!(
                        calls[4..]
                            .iter()
                            .any(|stop| stop.request["request"]["watching"] == false
                                && stop.request["streamId"] == calls[start].request["streamId"])
                    );
                }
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
