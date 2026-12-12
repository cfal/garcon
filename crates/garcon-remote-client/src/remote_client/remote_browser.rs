use std::cell::RefCell;
use std::rc::{Rc, Weak};

use async_trait::async_trait;
use garcon_base::domain_error::{DomainError, as_domain_error};
use garcon_contract::browser::{
    BrowserAutomationRequest, BrowserAutomationResponse, BrowserCloseRequest, BrowserCloseResponse,
    BrowserControlRequest, BrowserDialogRequest, BrowserInputRequest, BrowserList,
    BrowserNavigateRequest, BrowserOpenRequest, BrowserResizeRequest, BrowserTabResponse,
    BrowserTabTarget, BrowserWatchRequest,
};
use garcon_contract::error_codes::ErrorCode;
use garcon_interface::browser::{BrowserEventSink, BrowserFrameSink, ExecutionBrowserService};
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
}

impl RemoteBrowserService {
    pub fn new(sessions: Rc<RemoteSessions>) -> Self {
        Self {
            sessions,
            subscription: RefCell::default(),
            watches: RefCell::default(),
        }
    }

    pub fn receive(&self, notification: BrowserNotification, rpc: &Rc<ExecutorRpc>) {
        let sink = self
            .subscription
            .borrow()
            .as_ref()
            .filter(|subscription| Rc::ptr_eq(&subscription.rpc, rpc))
            .map(|subscription| Rc::clone(&subscription.sink));
        if let Some(sink) = sink {
            sink.send_event(&notification.event);
        }
    }

    pub fn receive_frame(&self, notification: BrowserFrameNotification) {
        let frames = self
            .watches
            .borrow()
            .get(&notification.frame.tab_id)
            .map(|watch| Rc::clone(&watch.frames));
        if let Some(frames) = frames {
            frames.offer_frame(&notification.frame);
        }
    }

    pub fn bulk_ready(self: &Rc<Self>, bulk: Rc<ExecutorRpc>) {
        let stale: Vec<String> = self
            .watches
            .borrow()
            .iter()
            .filter(|(_, watch)| watch.bulk.is_some() && !watch.confirmed_on(&bulk))
            .map(|(tab_id, _)| tab_id.clone())
            .collect();
        if stale.is_empty() {
            return;
        }
        let service = Rc::clone(self);
        tokio::task::spawn_local(async move {
            for tab_id in stale {
                service.rewatch(&bulk, &tab_id).await;
            }
        });
    }

    async fn rewatch(&self, bulk: &Rc<ExecutorRpc>, tab_id: &str) {
        let Some((target, frames)) = self
            .watches
            .borrow()
            .get(tab_id)
            .filter(|watch| !watch.confirmed_on(bulk))
            .map(|watch| (watch.target.clone(), Rc::clone(&watch.frames)))
        else {
            return;
        };
        let request = BrowserWatchRequest {
            target: target.clone(),
            watching: true,
        };
        match self.send_watch(bulk, &request).await {
            Ok(()) => {
                if !self.confirm(tab_id, &frames, bulk) {
                    let request = BrowserWatchRequest {
                        target,
                        watching: false,
                    };
                    let _ = self.send_watch(bulk, &request).await;
                }
            }
            Err(error)
                if as_domain_error(error.as_ref()).is_some_and(|error| {
                    error.code == ErrorCode::BROWSER_TAB_NOT_FOUND
                        || error.code == ErrorCode::BROWSER_RUNTIME_CHANGED
                }) =>
            {
                self.forget(tab_id, &frames);
            }
            Err(_) => {}
        }
    }

    fn confirm(
        &self,
        tab_id: &str,
        frames: &Rc<dyn BrowserFrameSink>,
        bulk: &Rc<ExecutorRpc>,
    ) -> bool {
        match self.watches.borrow_mut().get_mut(tab_id) {
            Some(watch) if Rc::ptr_eq(&watch.frames, frames) => {
                watch.bulk = Some(Rc::downgrade(bulk));
                true
            }
            _ => false,
        }
    }

    fn forget(&self, tab_id: &str, frames: &Rc<dyn BrowserFrameSink>) {
        let mut watches = self.watches.borrow_mut();
        if watches
            .get(tab_id)
            .is_some_and(|watch| Rc::ptr_eq(&watch.frames, frames))
        {
            watches.shift_remove(tab_id);
        }
    }

    async fn send_watch(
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

    pub fn disconnect(&self) {
        self.subscription.borrow_mut().take();
        self.watches.borrow_mut().clear();
    }

    async fn call<T: DeserializeOwned>(
        &self,
        method: RpcMethod,
        request: impl Serialize,
        options: HeldCallOptions,
    ) -> ExecutorResult<T> {
        let reply = self
            .sessions
            .call("", method, encode(request)?, options)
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

    async fn list(&self, options: Option<ExecutorCallOptions>) -> ExecutorResult<BrowserList> {
        self.call(
            RpcMethod::BrowserList,
            serde_json::json!({}),
            options.into(),
        )
        .await
    }

    async fn open(
        &self,
        request: BrowserOpenRequest,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<BrowserTabResponse> {
        self.call(RpcMethod::BrowserOpen, request, automation_options(options))
            .await
    }

    async fn close(
        &self,
        request: BrowserCloseRequest,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<BrowserCloseResponse> {
        self.call(RpcMethod::BrowserClose, request, options.into())
            .await
    }

    async fn navigate(
        &self,
        request: BrowserNavigateRequest,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<BrowserTabResponse> {
        self.call(
            RpcMethod::BrowserNavigate,
            request,
            automation_options(options),
        )
        .await
    }

    async fn control(
        &self,
        request: BrowserControlRequest,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<BrowserTabResponse> {
        self.call(RpcMethod::BrowserControl, request, options.into())
            .await
    }

    async fn dialog(
        &self,
        request: BrowserDialogRequest,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<BrowserTabResponse> {
        self.call(RpcMethod::BrowserDialog, request, options.into())
            .await
    }

    async fn watch(
        &self,
        request: BrowserWatchRequest,
        frames: Rc<dyn BrowserFrameSink>,
    ) -> ExecutorResult<()> {
        let tab_id = request.target.tab_id.clone();
        if !request.watching {
            self.watches.borrow_mut().shift_remove(&tab_id);
            let options = HeldCallOptions::from(None);
            let held = self.sessions.acquire(RpcLane::Bulk, &options).await?;
            return self
                .send_watch(&Rc::clone(&held.backing.rpc), &request)
                .await;
        }
        self.watches.borrow_mut().insert(
            tab_id.clone(),
            Watch {
                target: request.target.clone(),
                frames: Rc::clone(&frames),
                bulk: None,
            },
        );
        let options = HeldCallOptions::from(None);
        let sent = async {
            let held = self.sessions.acquire(RpcLane::Bulk, &options).await?;
            let bulk = Rc::clone(&held.backing.rpc);
            self.send_watch(&bulk, &request).await.map(|()| bulk)
        }
        .await;
        match sent {
            Ok(bulk) => {
                self.confirm(&tab_id, &frames, &bulk);
                Ok(())
            }
            Err(error) => {
                self.forget(&tab_id, &frames);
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
        let _: Option<()> = self
            .call(
                RpcMethod::BrowserInput,
                request,
                HeldCallOptions::from(None),
            )
            .await?;
        Ok(())
    }

    async fn resize(&self, request: BrowserResizeRequest) -> ExecutorResult<()> {
        let _: Option<()> = self
            .call(
                RpcMethod::BrowserResize,
                request,
                HeldCallOptions::from(None),
            )
            .await?;
        Ok(())
    }

    async fn automate(
        &self,
        request: BrowserAutomationRequest,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<BrowserAutomationResponse> {
        self.call(
            RpcMethod::BrowserAutomate,
            request,
            automation_options(options),
        )
        .await
    }
}

fn automation_options(options: Option<ExecutorCallOptions>) -> HeldCallOptions {
    let mut options = options.unwrap_or_default();
    options.timeout_ms.get_or_insert(AUTOMATION_TIMEOUT_MS);
    Some(options).into()
}
