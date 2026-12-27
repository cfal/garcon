use garcon_contract::browser::BrowserPreviewHeader;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use async_trait::async_trait;
use garcon_base::log::create_logger;
use garcon_base::subscription::Subscription;
use garcon_contract::api_providers::ApiProviderModelDiscoveryResponse;
use garcon_contract::browser::{
    BrowserAutomationRequest, BrowserAutomationResponse, BrowserCloseRequest, BrowserCloseResponse,
    BrowserControlRequest, BrowserDialogRequest, BrowserFrame, BrowserInputRequest, BrowserList,
    BrowserNavigateRequest, BrowserOpenRequest, BrowserResizeRequest, BrowserStreamClientMessage,
    BrowserTabResponse, BrowserWatchRequest,
};
use garcon_contract::executors::LOCAL_EXECUTOR_ID;
use garcon_interface::browser::{
    BrowserCall, BrowserEventSink, BrowserFrameSink, ExecutionBrowserService,
};
use garcon_interface::execution_runtime::{
    ApiProviderDiscoveryRequest, ExecutionProjectService, ExecutionRuntimeApi,
    ExecutorAvailability, ExecutorInfo, ExecutorServices,
};
use garcon_interface::files::ExecutionFilesService;
use garcon_interface::git::{ExecutionGhService, ExecutionGitService};
use garcon_interface::integration::AgentIntegration;
use garcon_interface::resources::{ExecutorCallOptions, ExecutorResult};
use garcon_interface::terminals::ExecutionTerminalService;
use garcon_remote_client::executor_manager::{ExecutorManager, ExecutorManagerOptions};
use garcon_remote_client::remote_client::RemoteExecutorClientFactory;
use garcon_stores::executors::config_store::ExecutorConfigStore;
use serde_json::Value;
use tokio::sync::oneshot;
use tokio::task::LocalSet;

use super::BrowserHub;
use crate::ws::primary_delivery::testing;
use garcon_contract::browser::BrowserPreviewClientMessage;

#[derive(Default)]
struct FakeBrowser {
    _retirement: Option<garcon_base::subscription::Subscription>,
    hold_resize: RefCell<Option<oneshot::Receiver<()>>>,
    widths: RefCell<Vec<u32>>,
    fail_watch: Cell<bool>,
    retry_watch: Cell<bool>,
    replaced: Cell<bool>,
    resizes: Cell<usize>,
    inventory: RefCell<Vec<garcon_contract::browser::BrowserTab>>,
    hold_input: RefCell<Option<oneshot::Receiver<()>>>,
    busy: Cell<bool>,
    inputs: RefCell<Vec<String>>,
    hold_subscription: RefCell<Option<oneshot::Receiver<()>>>,
    opened_by: RefCell<Option<garcon_contract::browser::BrowserActor>>,
    unsupported: Cell<bool>,
    sink: RefCell<Option<Rc<dyn BrowserEventSink>>>,
    frames: RefCell<Option<Rc<dyn BrowserFrameSink>>>,
    last_frame: RefCell<Option<BrowserFrame>>,
    watches: RefCell<Vec<(String, bool)>>,
    hold_watch: RefCell<Option<oneshot::Receiver<()>>>,
    subscriptions: Cell<usize>,
}

#[async_trait(?Send)]
impl ExecutionBrowserService for FakeBrowser {
    async fn subscribe(
        &self,
        sink: Rc<dyn BrowserEventSink>,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<BrowserList> {
        self.subscriptions.set(self.subscriptions.get() + 1);
        if self.busy.replace(false) {
            return Err(garcon_interface::domain_error::DomainError::new(
                garcon_contract::error_codes::ErrorCode::EXECUTOR_BUSY,
                "busy",
                503,
                true,
            )
            .into());
        }
        let held = self.hold_subscription.take();
        if let Some(held) = held {
            let _ = held.await;
        }
        self.sink.replace(Some(sink));
        self.list(None).await
    }
    fn unsubscribe(&self, _: &str) {}
    async fn list(&self, _: Option<BrowserCall<'_>>) -> ExecutorResult<BrowserList> {
        Ok(BrowserList {
            runtime_id: if self.replaced.get() {
                "replacement"
            } else {
                "runtime"
            }
            .into(),
            available: true,
            unavailable_reason: None,
            max_tabs: 8,
            tabs: self.inventory.borrow().clone(),
        })
    }
    async fn open(
        &self,
        request: BrowserOpenRequest,
        _: Option<BrowserCall<'_>>,
    ) -> ExecutorResult<BrowserTabResponse> {
        self.opened_by.replace(Some(request.actor));
        Err("not used".into())
    }
    async fn close(
        &self,
        _: BrowserCloseRequest,
        _: Option<BrowserCall<'_>>,
    ) -> ExecutorResult<BrowserCloseResponse> {
        Err("not used".into())
    }
    async fn navigate(
        &self,
        _: BrowserNavigateRequest,
        _: Option<BrowserCall<'_>>,
    ) -> ExecutorResult<BrowserTabResponse> {
        Err("not used".into())
    }
    async fn control(
        &self,
        _: BrowserControlRequest,
        _: Option<BrowserCall<'_>>,
    ) -> ExecutorResult<BrowserTabResponse> {
        Err("not used".into())
    }
    async fn dialog(
        &self,
        _: BrowserDialogRequest,
        _: Option<BrowserCall<'_>>,
    ) -> ExecutorResult<BrowserTabResponse> {
        Err("not used".into())
    }
    async fn watch(
        &self,
        request: BrowserWatchRequest,
        frames: Rc<dyn BrowserFrameSink>,
    ) -> ExecutorResult<()> {
        let held = self.hold_watch.borrow_mut().take();
        let fail = request.watching && self.fail_watch.replace(false);
        if let Some(held) = held {
            let _ = held.await;
        }
        self.watches
            .borrow_mut()
            .push((request.target.tab_id, request.watching));
        if request.watching && self.retry_watch.replace(false) {
            self.frames.replace(Some(frames));
            return Err(garcon_interface::domain_error::DomainError::new(
                garcon_contract::error_codes::ErrorCode::EXECUTOR_BUSY,
                "Executor did not reconnect in time.",
                503,
                true,
            )
            .into());
        }
        if fail {
            return Err(garcon_interface::domain_error::DomainError::new_validation(
                "watch failed",
            )
            .into());
        }
        if request.watching
            && let Some(frame) = self.last_frame.borrow().as_ref()
            && self
                .frames
                .borrow()
                .as_ref()
                .is_none_or(|old| !Rc::ptr_eq(old, &frames))
        {
            frames.offer_frame(frame);
        }
        self.frames.replace(Some(frames));
        Ok(())
    }
    fn end_frames(&self, _: &str) {}
    async fn input(&self, request: BrowserInputRequest) -> ExecutorResult<()> {
        use garcon_contract::browser::BrowserInputEvent;
        self.inputs.borrow_mut().push(match request.event {
            BrowserInputEvent::Text { text } => text,
            BrowserInputEvent::Mouse { action, x, .. } => format!("{action:?}:{x}"),
            _ => "other".into(),
        });
        let held = self.hold_input.take();
        if let Some(held) = held {
            let _ = held.await;
        }
        Ok(())
    }
    async fn resize(&self, request: BrowserResizeRequest) -> ExecutorResult<()> {
        self.resizes.set(self.resizes.get() + 1);
        self.widths.borrow_mut().push(request.viewport.width);
        let held = self.hold_resize.take();
        if let Some(held) = held {
            let _ = held.await;
        }
        Ok(())
    }
    async fn automate(
        &self,
        _: BrowserAutomationRequest,
        _: Option<BrowserCall<'_>>,
    ) -> ExecutorResult<BrowserAutomationResponse> {
        Err("not used".into())
    }
}

struct Runtime {
    browser: Rc<FakeBrowser>,
}

#[async_trait(?Send)]
impl ExecutionRuntimeApi for Runtime {
    fn id(&self) -> &str {
        LOCAL_EXECUTOR_ID
    }
    fn availability(&self) -> ExecutorAvailability {
        ExecutorAvailability::Ready
    }
    async fn get_info(&self, _: Option<ExecutorCallOptions>) -> ExecutorResult<ExecutorInfo> {
        Ok(ExecutorInfo {
            executor_id: LOCAL_EXECUTOR_ID.into(),
            instance_id: "fixture-local".into(),
            project_base_path: "/fixture".into(),
            integration_ids: Vec::new(),
            services: ExecutorServices {
                files: false,
                git: false,
                gh: false,
                terminals: false,
                directory_creation: false,
                browser: true,
                script_evaluation: false,
            },
        })
    }
    async fn get_agent_integration(
        &self,
        _: &str,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Rc<AgentIntegration>> {
        Err("not used".into())
    }
    async fn get_project_service(
        &self,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Rc<dyn ExecutionProjectService>> {
        Err("not used".into())
    }
    async fn discover_api_provider_models(
        &self,
        _: ApiProviderDiscoveryRequest,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<ApiProviderModelDiscoveryResponse> {
        Err("not used".into())
    }
    async fn get_files_service(
        &self,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Rc<dyn ExecutionFilesService>> {
        Err("not used".into())
    }
    async fn get_git_service(
        &self,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Rc<dyn ExecutionGitService>> {
        Err("not used".into())
    }
    async fn get_gh_service(
        &self,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Rc<dyn ExecutionGhService>> {
        Err("not used".into())
    }
    async fn get_terminal_service(
        &self,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Rc<dyn ExecutionTerminalService>> {
        Err("not used".into())
    }
    async fn get_browser_service(
        &self,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Rc<dyn ExecutionBrowserService>> {
        if self.browser.unsupported.get() {
            let error = garcon_remote_client::executor_manager_fixture::browser_unsupported();
            let call = error
                .cause
                .as_deref()
                .and_then(garcon_interface::errors::executor_disconnect::as_agent_call_error)
                .expect("delivery");
            assert_eq!(
                call.outcome,
                garcon_interface::errors::AgentDeliveryOutcome::NotDispatched
            );
            return Err(error.into());
        }
        Ok(self.browser.clone())
    }
    fn on_availability_changed(&self, _: Rc<dyn Fn(ExecutorAvailability)>) -> Subscription {
        Subscription::new(|| {})
    }
    async fn dispose(&self) -> ExecutorResult<()> {
        Ok(())
    }
}

async fn hub() -> (tempfile::TempDir, Rc<BrowserHub>, Rc<FakeBrowser>) {
    let root = tempfile::tempdir().expect("temp dir");
    let config = ExecutorConfigStore::open(root.path().to_str().expect("utf-8 path"))
        .await
        .expect("config");
    let browser = Rc::new(FakeBrowser::default());
    browser
        .inventory
        .replace(vec![fixture_tab("t1"), fixture_tab("t2")]);
    let executors = ExecutorManager::start_with_test_local(
        ExecutorManagerOptions {
            config,
            remote_factory: Rc::new(RemoteExecutorClientFactory),
            logger: Rc::new(create_logger("browser-hub-test")),
            credentials: Rc::new(garcon_remote_client::executor_manager::DeniedExecutorCredentials),
        },
        Rc::new(Runtime {
            browser: browser.clone(),
        }),
    )
    .await
    .expect("executors");
    (root, BrowserHub::new(executors), browser)
}

fn watch(tab_id: &str) -> BrowserStreamClientMessage {
    BrowserStreamClientMessage::BrowserWatch {
        watch_id: "watch".into(),
        executor_id: LOCAL_EXECUTOR_ID.into(),
        runtime_id: None,
        tab_id: tab_id.into(),
    }
}

#[tokio::test]
async fn definite_failure_stops_registration_but_not_a_replacement() {
    LocalSet::new()
        .run_until(async {
            for replace in [false, true] {
                let (_root, hub, browser) = hub().await;
                let (peer, _) = testing::peer(4096);
                browser.fail_watch.set(true);
                hub.message(&peer, Some(watch("t1"))).await;
                if replace {
                    hub.message(&peer, Some(watch("t1"))).await;
                }
                tokio::task::yield_now().await;
                assert_eq!(
                    *browser.watches.borrow(),
                    [("t1".to_string(), true), ("t1".to_string(), replace)]
                );
            }
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn retryable_watch_recovers_without_reconnect_and_cannot_revive_retired_demand() {
    LocalSet::new()
        .run_until(async {
            for retire in [true, false] {
                let (_root, hub, browser) = hub().await;
                let (peer, wire) = testing::peer(4096);
                browser.retry_watch.set(true);
                hub.message(&peer, Some(watch("t1"))).await;
                let initial = browser.frames.borrow().clone().unwrap();
                let error: Value =
                    garcon_js::json::from_slice(&wire.deliveries.borrow()[0]).unwrap();
                assert_eq!(error["type"], "browser-error");
                assert_eq!(error["executorId"], LOCAL_EXECUTOR_ID);
                assert_eq!(error["tabId"], "t1");
                assert_eq!(error["message"], "Executor did not reconnect in time.");
                tokio::task::yield_now().await;
                assert_eq!(browser.watches.borrow().len(), 1);
                if retire {
                    hub.closed(&peer);
                }
                tokio::time::sleep(Duration::from_millis(200)).await;
                assert_eq!(wire.deliveries.borrow().len(), 1);
                assert_eq!(
                    *browser.watches.borrow(),
                    [("t1".to_string(), true), ("t1".to_string(), !retire)]
                );
                if !retire {
                    let retry = browser.frames.borrow().clone().unwrap();
                    assert!(Rc::ptr_eq(&initial, &retry));
                    retry.offer_frame(&frame(1));
                    let browser_preview = testing::RecordingWire::default();
                    peer.browser_preview.drain(&browser_preview).unwrap();
                    assert_eq!(frame_seqs(&browser_preview.deliveries.borrow()), [1]);
                }
            }
        })
        .await;
}

#[tokio::test]
async fn shared_watch_failure_releases_joiners_unless_demand_was_replaced() {
    LocalSet::new()
        .run_until(async {
            for (detach, replace) in [(false, false), (true, false), (true, true)] {
                let (_root, hub, browser) = hub().await;
                let (first, first_wire) = testing::peer(4096);
                let (joined, joined_wire) = testing::peer(4096);
                let (release, held) = oneshot::channel();
                browser.hold_watch.replace(Some(held));
                browser.fail_watch.set(true);
                let pending = {
                    let hub = hub.clone();
                    let first = first.clone();
                    tokio::task::spawn_local(
                        async move { hub.message(&first, Some(watch("t1"))).await },
                    )
                };
                while browser.hold_watch.borrow().is_some() {
                    tokio::task::yield_now().await;
                }
                hub.message(&joined, Some(watch("t1"))).await;
                if detach {
                    hub.closed(&first);
                }
                if replace {
                    hub.closed(&joined);
                    hub.message(&joined, Some(watch("t1"))).await;
                }
                release.send(()).unwrap();
                pending.await.unwrap();
                assert_eq!(first_wire.deliveries.borrow().is_empty(), detach);
                assert_eq!(joined_wire.deliveries.borrow().is_empty(), replace);
                assert_eq!(
                    hub.viewer(&joined).tabs.borrow().len(),
                    usize::from(replace)
                );
                assert_eq!(
                    hub.entry(LOCAL_EXECUTOR_ID).state.borrow().watched.len(),
                    usize::from(replace)
                );
                hub.message(&joined, Some(watch("t1"))).await;
                assert_eq!(
                    hub.entry(LOCAL_EXECUTOR_ID).state.borrow().watched["t1"].viewers,
                    1
                );
            }
        })
        .await;
}

#[tokio::test]
async fn reconnect_keeps_credit_and_static_latest_until_runtime_or_tab_replacement() {
    LocalSet::new()
        .run_until(async {
            for replaced in [false, true] {
                let (_root, hub, browser) = hub().await;
                let (peer, _) = testing::peer(4096);
                hub.message(&peer, Some(watch("t1"))).await;
                let sink = browser.frames.borrow().clone().unwrap();
                let browser_preview = Rc::new(testing::RecordingWire::default());
                peer.browser_preview.attach(browser_preview.clone());
                sink.offer_frame(&frame(1));
                let deadline = peer
                    .browser_preview
                    .drain(browser_preview.as_ref())
                    .unwrap()
                    .unwrap();
                sink.offer_frame(&frame(2));
                hub.availability_changed(LOCAL_EXECUTOR_ID, ExecutorAvailability::Reconnecting);
                sink.offer_frame(&frame(3));
                browser_preview.buffered.set(0);
                assert_eq!(
                    peer.browser_preview
                        .drain(browser_preview.as_ref())
                        .unwrap(),
                    Some(deadline)
                );
                assert_eq!(frame_seqs(&browser_preview.deliveries.borrow()), [1]);
                hub.service(LOCAL_EXECUTOR_ID).await.unwrap();
                let new = Rc::new(testing::RecordingWire::default());
                peer.browser_preview.attach(new.clone());
                peer.browser_preview.drain(new.as_ref()).unwrap();
                assert_eq!(frame_seqs(&new.deliveries.borrow()), [2]);
                hub.availability_changed(LOCAL_EXECUTOR_ID, ExecutorAvailability::Offline);
                if replaced {
                    browser.replaced.set(true);
                } else {
                    browser.inventory.borrow_mut().clear();
                }
                hub.service(LOCAL_EXECUTOR_ID).await.unwrap();
                assert!(hub.viewer(&peer).tabs.borrow().is_empty());
                assert!(peer.browser_preview.drain(new.as_ref()).unwrap().is_none());
            }
        })
        .await;
}

fn resize(width: u32, tab: &str) -> BrowserStreamClientMessage {
    use garcon_contract::browser::BrowserViewport;
    BrowserStreamClientMessage::BrowserResize {
        executor_id: LOCAL_EXECUTOR_ID.into(),
        runtime_id: Some("runtime".into()),
        tab_id: tab.into(),
        resize_id: width.to_string(),
        viewport: BrowserViewport {
            width,
            ..BrowserViewport::DEFAULT
        },
    }
}

#[tokio::test]
async fn queued_resize_survives_watch_refresh_until_unwatch_or_tab_loss() {
    LocalSet::new()
        .run_until(async {
            for (unwatch_id, closed) in [("watch", false), ("replacement", false), ("watch", true)]
            {
                let (_root, hub, browser) = hub().await;
                let (peer, wire) = testing::peer(1024 * 1024);
                hub.message(&peer, Some(watch("t1"))).await;
                let preview = testing::RecordingWire::default();
                browser
                    .frames
                    .borrow()
                    .as_ref()
                    .unwrap()
                    .offer_frame(&frame(1));
                peer.browser_preview.drain(&preview).unwrap();
                preview.buffered.set(0);
                let (release, held) = oneshot::channel();
                browser.hold_resize.replace(Some(held));
                let active = hub.message(&peer, Some(resize(800, "t1")));
                tokio::pin!(active);
                assert!(futures::poll!(&mut active).is_pending());
                hub.message(&peer, Some(resize(810, "t1"))).await;
                hub.message(&peer, Some(replacement_watch())).await;
                peer.browser_preview.drain(&preview).unwrap();
                assert_eq!(frame_seqs(&preview.deliveries.borrow()), [1, 1]);
                let BrowserPreviewHeader::BrowserFrame { watch_id, .. } =
                    BrowserPreviewHeader::decode(&preview.deliveries.borrow()[1])
                        .unwrap()
                        .0;
                assert_eq!(watch_id, "replacement");
                assert_eq!(browser.watches.borrow().len(), 1);
                hub.message(
                    &peer,
                    Some(BrowserStreamClientMessage::BrowserUnwatch {
                        executor_id: LOCAL_EXECUTOR_ID.into(),
                        tab_id: "t1".into(),
                        watch_id: unwatch_id.into(),
                    }),
                )
                .await;
                if closed {
                    hub.forget_tab(LOCAL_EXECUTOR_ID, "t1");
                }
                assert_eq!(*browser.widths.borrow(), [800]);
                release.send(()).unwrap();
                active.await;
                let live = unwatch_id == "watch" && !closed;
                let expected: &[u32] = if live { &[800, 810] } else { &[800] };
                assert_eq!(browser.widths.borrow().as_slice(), expected);
                let replies = wire.deliveries.borrow();
                assert_eq!(replies.len(), 2);
                for (payload, id) in replies.iter().zip(["800", "810"]) {
                    let result: Value = garcon_js::json::from_slice(payload).unwrap();
                    assert_eq!(result["resizeId"], id);
                    assert_eq!(result["ok"], id == "800" || live);
                    assert_eq!(result["retryable"], false);
                }
            }
        })
        .await;
}

fn replacement_watch() -> BrowserStreamClientMessage {
    BrowserStreamClientMessage::BrowserWatch {
        executor_id: LOCAL_EXECUTOR_ID.into(),
        runtime_id: Some("runtime".into()),
        tab_id: "t1".into(),
        watch_id: "replacement".into(),
    }
}

#[tokio::test]
async fn pending_watch_refresh_preserves_resize_but_cancels_old_registration() {
    LocalSet::new()
        .run_until(async {
            let (_root, hub, browser) = hub().await;
            let (peer, _wire) = testing::peer(4096);
            let (release_resize, held) = oneshot::channel();
            browser.hold_resize.replace(Some(held));
            let active = hub.message(&peer, Some(resize(800, "t1")));
            tokio::pin!(active);
            assert!(futures::poll!(&mut active).is_pending());
            let entry = hub.entry(LOCAL_EXECUTOR_ID);
            entry.disconnect();
            let (release_subscription, held) = oneshot::channel();
            browser.hold_subscription.replace(Some(held));
            let original = hub.message(&peer, Some(watch("t1")));
            tokio::pin!(original);
            assert!(futures::poll!(&mut original).is_pending());
            hub.message(&peer, Some(resize(810, "t1"))).await;
            let replacement = hub.message(&peer, Some(replacement_watch()));
            tokio::pin!(replacement);
            assert!(futures::poll!(&mut replacement).is_pending());
            release_subscription.send(()).unwrap();
            original.await;
            assert!(entry.state.borrow().watched.is_empty());
            replacement.await;
            assert_eq!(entry.state.borrow().watched["t1"].viewers, 1);
            release_resize.send(()).unwrap();
            active.await;
            assert_eq!(*browser.widths.borrow(), [800, 810]);
        })
        .await;
}

#[tokio::test]
async fn replacement_watches_share_the_in_flight_resize_slot() {
    LocalSet::new()
        .run_until(async {
            let (_root, hub, browser) = hub().await;
            let (peer, wire) = testing::peer(1024 * 1024);
            let preview = |id: &str| BrowserStreamClientMessage::BrowserWatch {
                executor_id: LOCAL_EXECUTOR_ID.into(),
                runtime_id: Some("runtime".into()),
                tab_id: "t1".into(),
                watch_id: id.into(),
            };
            hub.message(&peer, Some(preview("a"))).await;
            let (release, held) = oneshot::channel();
            browser.hold_resize.replace(Some(held));
            let active = hub.message(&peer, Some(resize(800, "t1")));
            tokio::pin!(active);
            assert!(futures::poll!(&mut active).is_pending());
            for (id, width) in [("b", 810), ("c", 820)] {
                hub.message(&peer, Some(preview(id))).await;
                hub.message(&peer, Some(resize(width, "t1"))).await;
                assert_eq!(*browser.widths.borrow(), [800]);
            }
            release.send(()).unwrap();
            active.await;
            assert_eq!(*browser.widths.borrow(), [800, 820]);
            let replies = wire.deliveries.borrow();
            assert_eq!(replies.len(), 3);
            for payload in replies.iter() {
                let result: Value = garcon_js::json::from_slice(payload).unwrap();
                assert_eq!(result["ok"], result["resizeId"] != "810");
            }
        })
        .await;
}

#[tokio::test]
async fn stale_unwatch_and_duplicate_watch_preserve_queued_resize() {
    LocalSet::new()
        .run_until(async {
            let (_root, hub, browser) = hub().await;
            let (peer, _wire) = testing::peer(1024 * 1024);
            hub.message(&peer, Some(watch("t1"))).await;
            let (release, held) = oneshot::channel();
            browser.hold_resize.replace(Some(held));
            let active = hub.message(&peer, Some(resize(800, "t1")));
            tokio::pin!(active);
            assert!(futures::poll!(&mut active).is_pending());
            hub.message(&peer, Some(resize(810, "t1"))).await;
            hub.message(&peer, Some(watch("t1"))).await;
            hub.message(
                &peer,
                Some(BrowserStreamClientMessage::BrowserUnwatch {
                    executor_id: LOCAL_EXECUTOR_ID.into(),
                    tab_id: "t1".into(),
                    watch_id: "stale".into(),
                }),
            )
            .await;
            release.send(()).unwrap();
            active.await;
            assert_eq!(*browser.widths.borrow(), [800, 810]);
        })
        .await;
}

#[tokio::test]
async fn queued_resize_cannot_cross_primary_replacement_with_the_same_runtime() {
    LocalSet::new()
        .run_until(async {
            for overlap in [false, true] {
                let (_root, hub, browser) = hub().await;
                let (peer, wire) = testing::peer(1024 * 1024);
                let (release, held) = oneshot::channel();
                browser.hold_resize.replace(Some(held));
                let active = hub.message(&peer, Some(resize(800, "t1")));
                tokio::pin!(active);
                assert!(futures::poll!(&mut active).is_pending());
                hub.message(&peer, Some(resize(810, "t1"))).await;
                assert_eq!(*browser.widths.borrow(), [800]);
                hub.availability_changed(LOCAL_EXECUTOR_ID, ExecutorAvailability::Reconnecting);
                hub.availability_changed(LOCAL_EXECUTOR_ID, ExecutorAvailability::Ready);
                hub.service(LOCAL_EXECUTOR_ID).await.unwrap();
                if overlap {
                    hub.message(&peer, Some(resize(820, "t1"))).await;
                }
                release.send(()).unwrap();
                active.await;
                if !overlap {
                    hub.message(&peer, Some(resize(820, "t1"))).await;
                }
                assert_eq!(*browser.widths.borrow(), [800, 820]);
                let mut replies = std::collections::HashSet::new();
                for payload in wire.deliveries.borrow().iter() {
                    let result: Value = garcon_js::json::from_slice(payload).unwrap();
                    assert_eq!(result["type"], "browser-resize-result");
                    assert_eq!(result["executorId"], LOCAL_EXECUTOR_ID);
                    assert_eq!(result["runtimeId"], "runtime");
                    assert_eq!(result["tabId"], "t1");
                    let id = result["resizeId"].as_str().unwrap().parse::<u32>().unwrap();
                    assert!(replies.insert(id));
                    assert_eq!(result["ok"], id == 820);
                    assert_eq!(result["retryable"], id != 820);
                }
                assert_eq!(replies, [800, 810, 820].into());
            }
        })
        .await;
}

#[tokio::test]
async fn held_resize_burst_converges_with_one_reply_per_request() {
    LocalSet::new()
        .run_until(async {
            let (_root, hub, browser) = hub().await;
            let (peer, wire) = testing::peer(1024 * 1024);
            let (release, held) = oneshot::channel();
            browser.hold_resize.replace(Some(held));
            let pending = {
                let hub = hub.clone();
                let peer = peer.clone();
                tokio::task::spawn_local(async move {
                    hub.message(&peer, Some(resize(800, "t1"))).await
                })
            };
            while browser.hold_resize.borrow().is_some() {
                tokio::task::yield_now().await;
            }
            for width in 801..=900 {
                hub.message(&peer, Some(resize(width, "t1"))).await;
            }
            assert_eq!(*browser.widths.borrow(), [800]);
            let mut stale = resize(901, "t1");
            if let BrowserStreamClientMessage::BrowserResize { runtime_id, .. } = &mut stale {
                *runtime_id = Some("stale".into());
            }
            hub.message(&peer, Some(stale)).await;
            assert_eq!(wire.deliveries.borrow().len(), 100);
            release.send(()).unwrap();
            pending.await.unwrap();
            assert_eq!(*browser.widths.borrow(), [800, 900]);
            let mut replies = std::collections::HashSet::new();
            for payload in wire.deliveries.borrow().iter() {
                let result: Value = garcon_js::json::from_slice(payload).unwrap();
                let id = result["resizeId"].as_str().unwrap().parse::<u32>().unwrap();
                assert!(replies.insert(id));
                assert_eq!(result["ok"], matches!(id, 800 | 900));
            }
            assert_eq!(replies.len(), 102);
        })
        .await;
}

#[tokio::test]
async fn malformed_resize_target_returns_parseable_anonymous_error() {
    LocalSet::new()
        .run_until(async {
            let (_root, hub, browser) = hub().await;
            let (peer, wire) = testing::peer(4096);
            for id in ["", &"x".repeat(129)] {
                hub.message(&peer, Some(resize(800, id))).await;
            }
            assert_eq!(browser.resizes.get(), 0);
            assert_eq!(wire.deliveries.borrow().len(), 2);
            for bytes in wire.deliveries.borrow().iter() {
                let reply: Value = garcon_js::json::from_slice(bytes).unwrap();
                assert_eq!(reply["type"], "browser-error");
                assert!(reply["executorId"].is_null() && reply["tabId"].is_null());
                assert!(
                    garcon_contract::ws_protocol::parse_primary_ws_server_message(&reply)
                        .unwrap()
                        .is_some()
                );
            }
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn pending_watch_cannot_release_another_viewer_or_count_a_replacement() {
    LocalSet::new()
        .run_until(async {
            let (_root, hub, browser) = hub().await;
            let (first, _first_wire) = testing::peer(1024 * 1024);
            let (second, _second_wire) = testing::peer(1024 * 1024);
            hub.message(&first, Some(watch("t1"))).await;
            tokio::task::yield_now().await;
            let entry = hub.entry(LOCAL_EXECUTOR_ID);
            entry.disconnect();
            let (release, held) = oneshot::channel();
            browser.hold_subscription.replace(Some(held));
            let start = || {
                let hub = hub.clone();
                let peer = second.clone();
                tokio::task::spawn_local(async move { hub.message(&peer, Some(watch("t1"))).await })
            };
            let stop = || {
                hub.message(
                    &second,
                    Some(BrowserStreamClientMessage::BrowserUnwatch {
                        watch_id: "watch".into(),
                        executor_id: LOCAL_EXECUTOR_ID.into(),
                        tab_id: "t1".into(),
                    }),
                )
            };
            let pending = start();
            while browser.hold_subscription.borrow().is_some() {
                tokio::task::yield_now().await;
            }
            stop().await;
            assert_eq!(
                entry.state.borrow().watched.get("t1").map(|d| d.viewers),
                Some(1)
            );
            let replacement = start();
            tokio::task::yield_now().await;
            release.send(()).expect("resume");
            pending.await.expect("first attempt");
            replacement.await.expect("replacement");
            assert_eq!(entry.state.borrow().watched["t1"].viewers, 2);
            stop().await;
            assert_eq!(entry.state.borrow().watched["t1"].viewers, 1);
        })
        .await;
}

#[tokio::test]
async fn resize_reports_executor_outcome_and_fences_superseded_requests() {
    LocalSet::new()
        .run_until(async {
            let (_root, hub, browser) = hub().await;
            let (peer, wire) = testing::peer(1024 * 1024);
            hub.service(LOCAL_EXECUTOR_ID).await.unwrap();
            hub.entry(LOCAL_EXECUTOR_ID).disconnect();
            let (release, held) = oneshot::channel();
            browser.hold_subscription.replace(Some(held));
            let submit = |id: &str, runtime: &str| {
                let request = BrowserStreamClientMessage::BrowserResize {
                    executor_id: LOCAL_EXECUTOR_ID.into(),
                    runtime_id: Some(runtime.into()),
                    tab_id: "t1".into(),
                    resize_id: id.into(),
                    viewport: garcon_contract::browser::BrowserViewport::DEFAULT,
                };
                let hub = hub.clone();
                let peer = peer.clone();
                tokio::task::spawn_local(async move { hub.message(&peer, Some(request)).await })
            };
            let first = submit("first", "runtime");
            while browser.hold_subscription.borrow().is_some() {
                tokio::task::yield_now().await;
            }
            let latest = submit("latest", "runtime");
            tokio::task::yield_now().await;
            assert!(wire.deliveries.borrow().is_empty());
            release.send(()).unwrap();
            first.await.unwrap();
            latest.await.unwrap();
            submit("wrong", "other").await.unwrap();
            assert_eq!(browser.resizes.get(), 1);
            let results: Vec<Value> = wire
                .deliveries
                .borrow()
                .iter()
                .map(|payload| garcon_js::json::from_slice(payload).unwrap())
                .collect();
            assert_eq!(results.len(), 3);
            for result in results {
                assert_eq!(result["type"], "browser-resize-result");
                assert_eq!(result["ok"], result["resizeId"] == "latest");
                assert_eq!(result["retryable"], false);
            }
        })
        .await;
}

fn frame(seq: u64) -> BrowserFrame {
    BrowserFrame {
        runtime_id: "runtime".into(),
        tab_id: "t1".into(),
        seq,
        data_base64: "AA==".into(),
        width: 10,
        height: 10,
        viewport_width: 10.0,
        viewport_height: 10.0,
    }
}

fn frame_seqs(deliveries: &[bytes::Bytes]) -> Vec<u64> {
    deliveries
        .iter()
        .filter_map(|bytes| BrowserPreviewHeader::decode(bytes))
        .map(|(BrowserPreviewHeader::BrowserFrame { seq, .. }, _)| seq)
        .collect()
}

#[tokio::test]
async fn watches_are_bounded_fair_and_ignore_stale_unwatch_and_oversize_frames() {
    LocalSet::new()
        .run_until(async {
            let (_root, hub, browser) = hub().await;
            let (peer, primary) = testing::peer(4096);
            for index in 1..=9 {
                hub.message(&peer, Some(watch(&format!("t{index}")))).await;
            }
            assert_eq!(hub.viewer(&peer).tabs.borrow().len(), 8);
            assert_eq!(primary.deliveries.borrow().len(), 1);
            let mut next = watch("t1");
            if let BrowserStreamClientMessage::BrowserWatch { watch_id, .. } = &mut next {
                *watch_id = "next".into();
            }
            hub.message(&peer, Some(next)).await;
            hub.message(
                &peer,
                Some(BrowserStreamClientMessage::BrowserUnwatch {
                    executor_id: LOCAL_EXECUTOR_ID.into(),
                    tab_id: "t1".into(),
                    watch_id: "watch".into(),
                }),
            )
            .await;
            assert_eq!(browser.watches.borrow().len(), 8);
            let sink = browser.frames.borrow().clone().unwrap();
            let browser_preview = testing::RecordingWire::default();
            let mut first = frame(1);
            first.data_base64 =
                "A".repeat(garcon_contract::browser::BROWSER_MAX_FRAME_BASE64_BYTES + 4);
            sink.offer_frame(&first);
            assert!(
                peer.browser_preview
                    .drain(&browser_preview)
                    .unwrap()
                    .is_none()
            );
            first
                .data_base64
                .truncate(garcon_contract::browser::BROWSER_MAX_FRAME_BASE64_BYTES);
            sink.offer_frame(&first);
            peer.browser_preview.drain(&browser_preview).unwrap();
            let BrowserPreviewHeader::BrowserFrame { watch_id, .. } =
                BrowserPreviewHeader::decode(&browser_preview.deliveries.borrow()[0])
                    .unwrap()
                    .0;
            assert_eq!(watch_id, "next");
            sink.offer_frame(&frame(2));
            let mut other = frame(3);
            other.tab_id = "t2".into();
            sink.offer_frame(&other);
            peer.browser_preview
                .ack(BrowserPreviewClientMessage::BrowserFrameAck {
                    executor_id: LOCAL_EXECUTOR_ID.into(),
                    runtime_id: "runtime".into(),
                    tab_id: "t1".into(),
                    watch_id: "next".into(),
                    seq: 1,
                });
            for _ in 0..2 {
                browser_preview.buffered.set(0);
                peer.browser_preview.drain(&browser_preview).unwrap();
            }
            assert_eq!(
                frame_seqs(&browser_preview.deliveries.borrow()),
                vec![1, 3, 2]
            );
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn open_reads_policy_after_service_resolution() {
    use crate::http_route_types::HttpRouteContext;
    use garcon_contract::browser::{BrowserActor, BrowserPermission};
    LocalSet::new()
        .run_until(async {
            let (root, hub, browser) = hub().await;
            let (release, held) = oneshot::channel();
            browser.hold_subscription.replace(Some(held));
            let policy = Rc::new(
                garcon_stores::browser_policy_store::BrowserPolicyStore::open(
                    root.path().to_str().expect("root"),
                )
                .await
                .expect("policy"),
            );
            let routes = crate::routes::browser::create_browser_routes(hub, policy.clone());
            let url =
                url::Url::parse("http://controller.invalid/api/v1/browser/tabs").expect("url");
            let request = http::Request::builder()
                .method(http::Method::POST)
                .uri(url.as_str())
                .header("content-type", "application/json")
                .body(crate::listener::RequestBody::new(
                    http_body_util::Full::new(bytes::Bytes::from_static(
                        br#"{"executorId":"local"}"#,
                    )),
                    Default::default(),
                ))
                .expect("request");
            let pending = tokio::task::spawn_local(async move {
                let _ = crate::http_route::invoke_raw_route(
                    &routes["/api/v1/browser/tabs"][&http::Method::POST],
                    request,
                    url,
                    HttpRouteContext::private_cli(None),
                )
                .await;
            });
            tokio::task::yield_now().await;
            assert_eq!(browser.subscriptions.get(), 1);
            assert!(browser.hold_subscription.borrow().is_none());
            assert!(!pending.is_finished());
            let mut tightened = policy.policy();
            tightened.defaults.access = BrowserPermission::Deny;
            policy.replace(tightened.clone()).await.expect("save");
            release.send(()).expect("release");
            pending.await.expect("route");
            assert_eq!(
                browser.opened_by.take(),
                Some(BrowserActor::Agent { policy: tightened })
            );
        })
        .await;
}

#[tokio::test]
async fn missing_browser_service_is_definitive_for_private_and_forwarded_cli() {
    use crate::http_route_types::{HttpRouteContext, RouteBody};
    LocalSet::new()
        .run_until(async {
            let (root, hub, browser) = hub().await;
            browser.unsupported.set(true);
            let policy = garcon_stores::browser_policy_store::BrowserPolicyStore::open(
                root.path().to_str().expect("root"),
            )
            .await
            .expect("policy");
            let routes = crate::routes::browser::create_browser_routes(hub, Rc::new(policy));
            for context in [
                HttpRouteContext::private_cli(None),
                HttpRouteContext::delegated("11111111-1111-4111-8111-111111111111".into(), || {
                    Ok(())
                }),
            ] {
                let url = url::Url::parse(
                    "http://controller.invalid/api/v1/browser/tabs?executorId=local",
                )
                .expect("url");
                let request = http::Request::builder()
                    .uri(url.as_str())
                    .body(crate::listener::RequestBody::new(
                        http_body_util::Full::new(Default::default()),
                        Default::default(),
                    ))
                    .expect("request");
                let response = crate::http_route::invoke_raw_route(
                    &routes["/api/v1/browser/tabs"][&http::Method::GET],
                    request,
                    url,
                    context,
                )
                .await
                .expect("response");
                assert_eq!(response.status(), 501);
                let RouteBody::Buffered(Some(bytes)) = response.body() else {
                    panic!("JSON")
                };
                assert_eq!(
                    garcon_js::json::from_slice::<Value>(bytes).expect("body")["errorCode"],
                    "BROWSER_UNSUPPORTED"
                );
            }
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn malformed_and_unknown_executors_never_enter_the_hub() {
    LocalSet::new()
        .run_until(async {
            let (_root, hub, _) = hub().await;
            let (peer, wire) = testing::peer(1024 * 1024);
            for executor_id in ["not-an-executor", "22222222-2222-4222-8222-222222222222"] {
                for _ in 0..3 {
                    hub.message(
                        &peer,
                        Some(BrowserStreamClientMessage::BrowserWatch {
                            watch_id: "watch".into(),
                            executor_id: executor_id.into(),
                            runtime_id: None,
                            tab_id: "t1".into(),
                        }),
                    )
                    .await;
                    assert!(hub.service(executor_id).await.is_err());
                }
            }
            for index in 1..=8 {
                hub.message(
                    &peer,
                    Some(BrowserStreamClientMessage::BrowserInput {
                        executor_id: format!("22222222-2222-4222-8222-{index:012}"),
                        runtime_id: None,
                        tab_id: "t1".into(),
                        event: super::BrowserInputEvent::Text { text: "a".into() },
                    }),
                )
                .await;
            }
            let known: Vec<String> = hub.entries.borrow().keys().cloned().collect();
            assert!(known.iter().all(|id| id == LOCAL_EXECUTOR_ID), "{known:?}");
            let errors: Vec<Value> = wire
                .deliveries
                .borrow()
                .iter()
                .filter_map(|bytes| garcon_js::json::from_slice::<Value>(bytes).ok())
                .collect();
            assert!(errors.iter().all(|error| error["type"] == "browser-error"));
            assert!(
                errors
                    .iter()
                    .filter(|error| error["code"] == "VALIDATION_FAILED")
                    .all(|error| error["executorId"].is_null())
            );
        })
        .await;
}

#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn first_watch_survives_busy_subscription() {
    LocalSet::new()
        .run_until(async {
            let (_root, hub, browser) = hub().await;
            let (peer, wire) = testing::peer(1024 * 1024);
            browser.busy.set(true);
            hub.message(&peer, Some(watch("t1"))).await;
            tokio::time::sleep(Duration::from_secs(1)).await;
            assert_eq!(browser.subscriptions.get(), 2);
            let sink = browser.frames.borrow().clone().expect("watch restored");
            sink.offer_frame(&frame(1));
            assert!(frame_seqs(&wire.deliveries.borrow()).is_empty());
            let browser_preview = testing::RecordingWire::default();
            peer.browser_preview.drain(&browser_preview).unwrap();
            assert_eq!(frame_seqs(&browser_preview.deliveries.borrow()), vec![1]);
        })
        .await;
}

#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn passive_subscription_recovers_after_busy() {
    LocalSet::new()
        .run_until(async {
            let (_root, hub, browser) = hub().await;
            hub.service(LOCAL_EXECUTOR_ID).await.expect("initial");
            tokio::task::yield_now().await;
            hub.availability_changed(LOCAL_EXECUTOR_ID, ExecutorAvailability::Reconnecting);
            browser.busy.set(true);
            hub.availability_changed(LOCAL_EXECUTOR_ID, ExecutorAvailability::Ready);
            tokio::time::sleep(Duration::from_secs(3)).await;
            assert!(hub.entry(LOCAL_EXECUTOR_ID).service().is_some());
        })
        .await;
}

#[test]
fn wheel_backlog_combines_deltas_and_bounds_discrete_input() {
    use super::{InputQueue, MAX_PENDING_INPUTS, PendingInput};
    use garcon_contract::browser::{BrowserInputEvent, BrowserTabTarget};
    let queue = InputQueue::default();
    let enqueue = |event| {
        queue.enqueue(PendingInput {
            epoch: queue.epoch.get(),
            socket: Default::default(),
            request: BrowserInputRequest {
                target: BrowserTabTarget {
                    runtime_id: None,
                    tab_id: "t1".into(),
                },
                event,
            },
        })
    };
    let wheel = |delta_y| BrowserInputEvent::Wheel {
        x: 0.,
        y: 0.,
        delta_x: 0.,
        delta_y,
        modifiers: 0,
    };
    assert!(enqueue(wheel(5.)));
    assert!(enqueue(wheel(7.)));
    assert_eq!(queue.pending.borrow()[0].request.event, wheel(12.));
    let text = BrowserInputEvent::Text { text: "a".into() };
    for _ in 1..MAX_PENDING_INPUTS {
        assert!(enqueue(text.clone()));
    }
    assert!(!enqueue(text));
    assert_eq!(queue.pending.borrow().len(), MAX_PENDING_INPUTS);
}

fn fixture_tab(id: &str) -> garcon_contract::browser::BrowserTab {
    use garcon_contract::browser::{BrowserHolder, BrowserOpener, BrowserTab, BrowserViewport};
    BrowserTab {
        tab_id: id.into(),
        holder: BrowserHolder::None,
        url: String::new(),
        title: String::new(),
        loading: false,
        can_go_back: false,
        can_go_forward: false,
        opened_by: BrowserOpener::User,
        viewport: BrowserViewport::DEFAULT,
        dialog: None,
        downloads: vec![],
        created_at_ms: 0,
    }
}

async fn held_input_burst(initial: Option<super::BrowserHolder>) {
    use garcon_contract::browser::{
        BrowserEvent, BrowserHolder, BrowserInputEvent, BrowserMouseAction, BrowserMouseButton,
    };
    let (_root, hub, browser) = hub().await;
    let mut tab = fixture_tab("t1");
    tab.holder = initial.unwrap_or(BrowserHolder::None);
    browser.inventory.replace(vec![tab.clone()]);
    let (peer, _wire) = testing::peer(1024 * 1024);
    let (release, held) = oneshot::channel();
    browser.hold_input.replace(Some(held));
    let send = |action, x| {
        let peer = peer.clone();
        let hub = hub.clone();
        tokio::task::spawn_local(async move {
            hub.message(
                &peer,
                Some(BrowserStreamClientMessage::BrowserInput {
                    executor_id: LOCAL_EXECUTOR_ID.into(),
                    runtime_id: Some("runtime".into()),
                    tab_id: "t1".into(),
                    event: BrowserInputEvent::Mouse {
                        action,
                        x,
                        y: 0.,
                        button: BrowserMouseButton::Left,
                        buttons: 1,
                        click_count: 1,
                        modifiers: 0,
                    },
                }),
            )
            .await
        })
    };
    let first = send(BrowserMouseAction::Move, 0.);
    while browser.hold_input.borrow().is_some() {
        tokio::task::yield_now().await;
    }
    let mut pending = Vec::new();
    if initial.is_none() {
        for index in 1..=100 {
            pending.push(send(BrowserMouseAction::Move, f64::from(index)));
            tokio::task::yield_now().await;
        }
    }
    pending.push(send(BrowserMouseAction::Down, 101.));
    tokio::task::yield_now().await;
    if initial.is_some() {
        tab.holder = BrowserHolder::None;
        tab.title = "loaded".into();
        hub.route_event(
            LOCAL_EXECUTOR_ID,
            &BrowserEvent::TabUpdated {
                runtime_id: "runtime".into(),
                tab,
            },
        );
    }
    release.send(()).expect("resume");
    first.await.expect("first");
    for task in pending {
        task.await.expect("input");
    }
    if initial == Some(BrowserHolder::None) {
        assert_eq!(*browser.inputs.borrow(), ["Move:0", "Down:101"]);
    } else if initial.is_some() {
        assert_eq!(*browser.inputs.borrow(), ["Move:0"]);
    } else {
        assert_eq!(*browser.inputs.borrow(), ["Move:0", "Move:100", "Down:101"]);
    }
}

#[tokio::test(flavor = "current_thread")]
async fn moves_coalesce_before_click() {
    LocalSet::new().run_until(held_input_burst(None)).await;
}

#[tokio::test(flavor = "current_thread")]
async fn release_discards_waiting_input() {
    LocalSet::new()
        .run_until(held_input_burst(Some(super::BrowserHolder::User)))
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn metadata_on_released_tab_preserves_waiting_input() {
    LocalSet::new()
        .run_until(held_input_burst(Some(super::BrowserHolder::None)))
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn closing_socket_unwatches_hosts_independently() {
    LocalSet::new()
        .run_until(async {
            let (_root, hub, first) = hub().await;
            let (peer, _wire) = testing::peer(1024 * 1024);
            hub.message(&peer, Some(watch("t1"))).await;
            let second = Rc::new(FakeBrowser::default());
            let remote = "22222222-2222-4222-8222-222222222222";
            let entry = hub.entry(remote);
            let generation = entry.state.borrow().generation;
            entry.state.borrow_mut().subscription = super::BrowserSubscription::Active {
                service: second.clone(),
                sink: Rc::new(super::HubSink {
                    hub: Rc::downgrade(&hub),
                    executor_id: remote.into(),
                    generation,
                }),
            };
            hub.message(
                &peer,
                Some(BrowserStreamClientMessage::BrowserWatch {
                    watch_id: "watch".into(),
                    executor_id: remote.into(),
                    runtime_id: None,
                    tab_id: "t2".into(),
                }),
            )
            .await;
            assert_eq!(second.watches.borrow().len(), 1);
            let (release, held) = oneshot::channel();
            first.hold_watch.replace(Some(held));
            hub.closed(&peer);
            tokio::task::yield_now().await;
            assert!(first.hold_watch.borrow().is_none());
            assert!(entry.state.borrow().watched.is_empty());
            assert_eq!(second.watches.borrow().last(), Some(&("t2".into(), false)));
            release.send(()).expect("release");
        })
        .await;
}

#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn input_keeps_order_during_held_rewatch() {
    LocalSet::new()
        .run_until(async {
            let (_root, hub, browser) = hub().await;
            let (peer, _wire) = testing::peer(1024 * 1024);
            hub.message(&peer, Some(watch("t1"))).await;
            tokio::task::yield_now().await;
            hub.entry(LOCAL_EXECUTOR_ID).disconnect();
            let (release, held) = oneshot::channel();
            browser.hold_watch.replace(Some(held));
            let send = |text: &'static str| {
                let hub = hub.clone();
                let peer = peer.clone();
                tokio::task::spawn_local(async move {
                    hub.message(
                        &peer,
                        Some(BrowserStreamClientMessage::BrowserInput {
                            executor_id: LOCAL_EXECUTOR_ID.into(),
                            runtime_id: None,
                            tab_id: "t1".into(),
                            event: garcon_contract::browser::BrowserInputEvent::Text {
                                text: text.into(),
                            },
                        }),
                    )
                    .await
                })
            };
            let first = send("down");
            while browser.hold_watch.borrow().is_some() {
                tokio::task::yield_now().await;
            }
            let second = send("up");
            tokio::task::yield_now().await;
            assert_eq!(*browser.inputs.borrow(), ["down", "up"]);
            release.send(()).expect("release");
            first.await.expect("down");
            second.await.expect("up");
        })
        .await;
}

#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn reconnect_skips_demand_removed_while_another_watch_waits() {
    LocalSet::new()
        .run_until(async {
            let (_root, hub, browser) = hub().await;
            let (peer, _wire) = testing::peer(1024 * 1024);
            for id in ["t1", "t2"] {
                hub.message(&peer, Some(watch(id))).await;
            }
            tokio::task::yield_now().await;
            hub.entry(LOCAL_EXECUTOR_ID).disconnect();
            let (release, held) = oneshot::channel();
            browser.hold_watch.replace(Some(held));
            let recovering = hub.clone();
            let task = tokio::task::spawn_local(async move {
                recovering
                    .service(LOCAL_EXECUTOR_ID)
                    .await
                    .expect("recover");
            });
            while browser.hold_watch.borrow().is_some() {
                tokio::task::yield_now().await;
            }
            hub.message(
                &peer,
                Some(BrowserStreamClientMessage::BrowserUnwatch {
                    watch_id: "watch".into(),
                    executor_id: LOCAL_EXECUTOR_ID.into(),
                    tab_id: "t2".into(),
                }),
            )
            .await;
            release.send(()).expect("resume");
            task.await.expect("join");
            assert_eq!(
                browser
                    .watches
                    .borrow()
                    .iter()
                    .rev()
                    .find(|(id, _)| id == "t2")
                    .map(|(_, active)| *active),
                Some(false)
            );
        })
        .await;
}

#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn passive_viewer_loses_demand_at_claim_expiry() {
    LocalSet::new()
        .run_until(async {
            let (_root, hub, browser) = hub().await;
            let claims = garcon_stores::auth::token::VerifiedAuthClaims {
                identity: garcon_contract::auth::AuthTokenIdentity {
                    owner_key: "owner".into(),
                    credential_revision: 1,
                    session_id: "session".into(),
                },
                username: "owner".into(),
                expires_at_ms: std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .expect("clock")
                    .as_millis() as u64
                    + 5000,
            };
            let (peer, wire) = testing::peer_with_principal(
                1024 * 1024,
                crate::websocket_auth::BrowserPrincipal::Authenticated(claims),
            );
            hub.message(&peer, Some(watch("t1"))).await;
            let sink = browser.frames.borrow().clone().expect("watch");
            sink.offer_frame(&frame(1));
            let browser_preview = testing::RecordingWire::default();
            peer.browser_preview.drain(&browser_preview).unwrap();
            tokio::time::sleep(Duration::from_secs(6)).await;
            sink.offer_frame(&frame(2));
            assert!(frame_seqs(&wire.deliveries.borrow()).is_empty());
            browser_preview.buffered.set(0);
            peer.browser_preview.drain(&browser_preview).unwrap();
            assert_eq!(frame_seqs(&browser_preview.deliveries.borrow()), vec![1]);
            assert_eq!(browser.watches.borrow().last(), Some(&("t1".into(), false)));
        })
        .await;
}

#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn fresh_demand_before_deferred_unwatch_gets_the_static_frame() {
    LocalSet::new()
        .run_until(async {
            let (_root, hub, browser) = hub().await;
            let (first, _first_wire) = testing::peer(1024 * 1024);
            let (second, _second_wire) = testing::peer(1024 * 1024);
            let first_browser_preview = Rc::new(testing::RecordingWire::default());
            let second_browser_preview = Rc::new(testing::RecordingWire::default());
            first.browser_preview.attach(first_browser_preview.clone());
            second
                .browser_preview
                .attach(second_browser_preview.clone());
            hub.message(&first, Some(watch("t1"))).await;
            browser.last_frame.replace(Some(frame(1)));
            browser
                .frames
                .borrow()
                .as_ref()
                .unwrap()
                .offer_frame(&frame(1));
            first
                .browser_preview
                .drain(first_browser_preview.as_ref())
                .unwrap();
            assert_eq!(
                frame_seqs(&first_browser_preview.deliveries.borrow()),
                vec![1]
            );
            hub.closed(&first);
            hub.message(&second, Some(watch("t1"))).await;
            tokio::task::yield_now().await;
            second
                .browser_preview
                .drain(second_browser_preview.as_ref())
                .unwrap();
            assert_eq!(
                frame_seqs(&second_browser_preview.deliveries.borrow()),
                vec![1]
            );
            assert_eq!(
                browser.watches.borrow().as_slice(),
                &[("t1".into(), true), ("t1".into(), true)]
            );
        })
        .await;
}

#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn only_exact_browser_preview_acks_release_credit_and_reattach_reoffers_latest() {
    LocalSet::new()
        .run_until(async {
            let (_root, hub, browser) = hub().await;
            let (peer, wire) = testing::peer(1024 * 1024);
            hub.message(&peer, Some(watch("t1"))).await;
            let sink = browser.frames.borrow().clone().expect("watched");
            sink.offer_frame(&frame(1));
            sink.offer_frame(&frame(2));
            let browser_preview = Rc::new(testing::RecordingWire::default());
            peer.browser_preview.attach(browser_preview.clone());
            peer.browser_preview
                .drain(browser_preview.as_ref())
                .unwrap();
            assert_eq!(frame_seqs(&browser_preview.deliveries.borrow()), vec![2]);
            sink.offer_frame(&frame(3));
            sink.offer_frame(&frame(4));
            for data in ["", "AB==", "AAAA!"] {
                let mut invalid = frame(5);
                invalid.data_base64 = data.into();
                sink.offer_frame(&invalid);
            }
            for value in [-1., f64::INFINITY, f64::NAN] {
                let mut invalid = frame(5);
                invalid.viewport_width = value;
                sink.offer_frame(&invalid);
                invalid.viewport_width = 1.;
                invalid.viewport_height = value;
                sink.offer_frame(&invalid);
            }
            sink.offer_frame(&frame(1));
            let ack = |seq, id: &str| BrowserPreviewClientMessage::BrowserFrameAck {
                executor_id: LOCAL_EXECUTOR_ID.into(),
                runtime_id: "runtime".into(),
                tab_id: "t1".into(),
                watch_id: id.into(),
                seq,
            };
            browser_preview.buffered.set(0);
            for stale in [ack(3, "watch"), ack(2, "old"), ack(1, "watch")] {
                peer.browser_preview.ack(stale);
                peer.browser_preview
                    .drain(browser_preview.as_ref())
                    .unwrap();
            }
            assert_eq!(frame_seqs(&browser_preview.deliveries.borrow()), vec![2]);
            peer.browser_preview.ack(ack(2, "watch"));
            peer.browser_preview
                .drain(browser_preview.as_ref())
                .unwrap();
            assert_eq!(frame_seqs(&browser_preview.deliveries.borrow()), vec![2, 4]);
            tokio::time::sleep(Duration::from_secs(15)).await;
            assert_eq!(
                peer.browser_preview
                    .drain(browser_preview.as_ref())
                    .unwrap_err()
                    .code,
                1013
            );
            assert!(peer.is_open());
            assert!(wire.deliveries.borrow().is_empty());
            let replacement = Rc::new(testing::RecordingWire::default());
            peer.browser_preview.attach(replacement.clone());
            peer.browser_preview.drain(replacement.as_ref()).unwrap();
            assert_eq!(frame_seqs(&replacement.deliveries.borrow()), vec![4]);
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn an_unwatch_during_a_pending_watch_leaves_the_executor_unwatched() {
    LocalSet::new()
        .run_until(async {
            let (_root, hub, browser) = hub().await;
            hub.service(LOCAL_EXECUTOR_ID).await.expect("subscribed");
            let (peer, _wire) = testing::peer(1024 * 1024);
            let (release, held) = oneshot::channel();
            browser.hold_watch.replace(Some(held));
            let watching = {
                let hub = hub.clone();
                let peer = peer.clone();
                tokio::task::spawn_local(async move { hub.message(&peer, Some(watch("t1"))).await })
            };
            tokio::task::yield_now().await;
            hub.message(
                &peer,
                Some(BrowserStreamClientMessage::BrowserUnwatch {
                    watch_id: "watch".into(),
                    executor_id: LOCAL_EXECUTOR_ID.into(),
                    tab_id: "t1".into(),
                }),
            )
            .await;
            let _ = release.send(());
            watching.await.expect("joined");
            let last = browser.watches.borrow().last().cloned();
            assert_eq!(last, Some(("t1".into(), false)));
            assert!(
                hub.entries
                    .borrow()
                    .get(LOCAL_EXECUTOR_ID)
                    .is_none_or(|entry| entry.state.borrow().watched.is_empty())
            );
        })
        .await;
}

const ABSENT_REMOTE: &str = "33333333-3333-4333-8333-333333333333";
const UNEXPECTED_CLOSE: &str = "[http:error] Unhandled route error: not used";
const JSON_ONLY: [&str; 1] = ["content-type: application/json;charset=utf-8"];

type BrowserReply = (u16, Vec<String>, String);

async fn browser_reply(
    routes: &crate::compose_routes::RouteMap<crate::http_route_types::Route>,
    method: http::Method,
    uri: &str,
    body: &'static [u8],
    context: crate::http_route_types::HttpRouteContext,
) -> BrowserReply {
    let url = url::Url::parse(&format!("http://controller.invalid{uri}")).expect("url");
    let path = url.path().to_owned();
    let request = http::Request::builder()
        .method(method.clone())
        .uri(url.as_str())
        .header("content-type", "application/json")
        .body(crate::listener::RequestBody::new(
            http_body_util::Full::new(bytes::Bytes::from_static(body)),
            Default::default(),
        ))
        .expect("request");
    let response =
        crate::http_route::invoke_raw_route(&routes[path.as_str()][&method], request, url, context)
            .await
            .expect("response");
    let mut headers: Vec<String> = response
        .headers()
        .iter()
        .map(|(name, value)| format!("{name}: {}", value.to_str().expect("header")))
        .collect();
    headers.sort();
    let crate::http_route_types::RouteBody::Buffered(Some(bytes)) = response.body() else {
        panic!("JSON")
    };
    (
        response.status().as_u16(),
        headers,
        String::from_utf8(bytes.to_vec()).expect("utf-8"),
    )
}

type BrowserRoutes = (
    tempfile::TempDir,
    crate::compose_routes::RouteMap<crate::http_route_types::Route>,
);

async fn browser_routes_over(root: tempfile::TempDir, hub: Rc<BrowserHub>) -> BrowserRoutes {
    let policy = garcon_stores::browser_policy_store::BrowserPolicyStore::open(
        root.path().to_str().expect("root"),
    )
    .await
    .expect("policy");
    let routes = crate::routes::browser::create_browser_routes(hub, Rc::new(policy));
    (root, routes)
}

async fn subscribed_browser_routes() -> BrowserRoutes {
    let (root, hub, _) = hub().await;
    hub.service(LOCAL_EXECUTOR_ID).await.expect("local browser");
    browser_routes_over(root, hub).await
}

async fn unsupported_browser_routes() -> BrowserRoutes {
    let (root, hub, browser) = hub().await;
    browser.unsupported.set(true);
    browser_routes_over(root, hub).await
}

fn authenticated_contexts() -> [fn() -> crate::http_route_types::HttpRouteContext; 2] {
    [
        || crate::http_route_types::HttpRouteContext::private_cli(None),
        || {
            crate::http_route_types::HttpRouteContext::delegated(
                "11111111-1111-4111-8111-111111111111".into(),
                || Ok(()),
            )
        },
    ]
}

async fn browser_failures(
    context: fn() -> crate::http_route_types::HttpRouteContext,
) -> Vec<BrowserReply> {
    let (_root, routes) = subscribed_browser_routes().await;
    let (_unsupported_root, unsupported) = unsupported_browser_routes().await;
    let absent = format!("/api/v1/browser/tabs?executorId={ABSENT_REMOTE}");
    let local = "/api/v1/browser/tabs?executorId=local";
    let close = br#"{"executorId":"local","tabId":"t1"}"#;
    vec![
        browser_reply(&routes, http::Method::GET, &absent, b"", context()).await,
        browser_reply(&unsupported, http::Method::GET, local, b"", context()).await,
        browser_reply(
            &routes,
            http::Method::DELETE,
            "/api/v1/browser/tabs",
            close,
            context(),
        )
        .await,
    ]
}

#[tokio::test(flavor = "current_thread")]
async fn browser_failures_keep_their_reply_bytes_status_headers_and_executor() {
    LocalSet::new()
        .run_until(async {
            let expected = [
                (
                    503,
                    r#"{"success":false,"error":"Executor is unavailable","errorCode":"EXECUTOR_UNAVAILABLE","retryable":true}"#,
                ),
                (
                    501,
                    r#"{"success":false,"error":"Executor browser service is unavailable","errorCode":"BROWSER_UNSUPPORTED","retryable":false}"#,
                ),
                (
                    500,
                    r#"{"success":false,"error":"Internal server error","errorCode":"INTERNAL_ERROR","retryable":true}"#,
                ),
            ];
            for context in authenticated_contexts() {
                let replies = browser_failures(context).await;
                assert_eq!(replies.len(), expected.len());
                for ((status, headers, body), (expected_status, expected_body)) in
                    replies.into_iter().zip(expected)
                {
                    assert_eq!(status, expected_status, "{body}");
                    assert_eq!(headers, JSON_ONLY, "{body}");
                    assert_eq!(body, expected_body);
                }
            }
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn an_anonymous_browser_request_is_refused_before_its_executor_is_resolved() {
    LocalSet::new()
        .run_until(async {
            let (_root, routes) = unsupported_browser_routes().await;
            let anonymous = crate::http_route_types::HttpRouteContext::new(
                None,
                ([127, 0, 0, 1], 0).into(),
            );
            let local = "/api/v1/browser/tabs?executorId=local";
            assert_eq!(
                browser_reply(&routes, http::Method::GET, local, b"", anonymous).await,
                (
                    401,
                    vec![JSON_ONLY[0].to_owned()],
                    r#"{"success":false,"error":"Authentication required.","errorCode":"AUTH_SESSION_INVALID","retryable":false}"#.to_owned(),
                )
            );
        })
        .await;
}

#[test]
fn browser_failures_report_only_the_unexpected_close() {
    if let Some(stderr) = crate::listener::panic_child::stderr_of(
        "browser_hub::tests::browser_failures_report_only_the_unexpected_close",
    ) {
        assert_eq!(stderr.matches(UNEXPECTED_CLOSE).count(), 2, "{stderr}");
        assert_eq!(
            stderr.matches("Unhandled route error").count(),
            2,
            "{stderr}"
        );
        return;
    }
    crate::listener::panic_child::run_local(async {
        for context in authenticated_contexts() {
            assert_eq!(browser_failures(context).await.len(), 3);
        }
    });
}

fn reply_headers(headers: &http::HeaderMap) -> Vec<String> {
    let mut headers: Vec<String> = headers
        .iter()
        .map(|(name, value)| format!("{name}: {}", value.to_str().expect("header")))
        .collect();
    headers.sort();
    headers
}

async fn synthetic_browser_reply(
    routes: &crate::compose_routes::RouteMap<crate::http_route_types::Route>,
    method: http::Method,
    uri: &str,
    body: &garcon_js::json::Opaque,
    context: crate::http_route_types::HttpRouteContext,
) -> BrowserReply {
    let url = url::Url::parse(&format!("http://controller.invalid{uri}")).expect("url");
    let path = url.path().to_owned();
    let bytes = if body.is_null() {
        Vec::new()
    } else {
        garcon_js::json::to_vec(body).expect("body")
    };
    let request = http::Request::builder()
        .method(method.clone())
        .uri(url.as_str())
        .header("accept", "application/json")
        .header("content-type", "application/json")
        .body(crate::listener::RequestBody::new(
            http_body_util::Full::new(bytes::Bytes::from(bytes)),
            Default::default(),
        ))
        .expect("request");
    let response =
        crate::http_route::invoke_raw_route(&routes[path.as_str()][&method], request, url, context)
            .await
            .expect("response");
    let crate::http_route_types::RouteBody::Buffered(Some(bytes)) = response.body() else {
        panic!("JSON")
    };
    (
        response.status().as_u16(),
        reply_headers(response.headers()),
        String::from_utf8(bytes.to_vec()).expect("utf-8"),
    )
}

async fn forwarded_browser_reply(
    routes: &crate::compose_routes::RouteMap<crate::http_route_types::Route>,
    method: http::Method,
    uri: &str,
    body: garcon_js::json::Opaque,
    context: crate::http_route_types::HttpRouteContext,
) -> BrowserReply {
    let url = url::Url::parse(&format!("http://controller.invalid{uri}")).expect("url");
    let call = crate::route_request::ForwardedCall {
        path: url.path().to_owned(),
        query: url
            .query_pairs()
            .map(|(name, value)| [name.into_owned(), value.into_owned()])
            .collect(),
        body,
        signal: Default::default(),
    };
    let Some(reply) = routes[url.path()][&method].handle_forwarded(call, context) else {
        panic!("browser routes must be shared routes")
    };
    let response = crate::http_route::invoke_shared_route(reply)
        .await
        .expect("response");
    let body = response.body().as_deref().expect("JSON");
    (
        response.status().as_u16(),
        reply_headers(response.headers()),
        String::from_utf8(body.to_vec()).expect("utf-8"),
    )
}

#[tokio::test(flavor = "current_thread")]
async fn forwarded_browser_requests_answer_like_the_synthetic_requests_they_replace() {
    LocalSet::new()
        .run_until(async {
            let (_root, routes) = subscribed_browser_routes().await;
            let (_unsupported_root, unsupported) = unsupported_browser_routes().await;
            let absent = format!("/api/v1/browser/tabs?executorId={ABSENT_REMOTE}");
            let local = "/api/v1/browser/tabs?executorId=local";
            let local_only = serde_json::json!({ "executorId": "local" });
            let cases = [
                (&routes, http::Method::GET, local, Value::Null, 200),
                (
                    &routes,
                    http::Method::GET,
                    absent.as_str(),
                    Value::Null,
                    503,
                ),
                (&unsupported, http::Method::GET, local, Value::Null, 501),
                (
                    &routes,
                    http::Method::GET,
                    "/api/v1/browser/tabs?executorId=not-an-id",
                    Value::Null,
                    400,
                ),
                (
                    &routes,
                    http::Method::GET,
                    "/api/v1/browser/tabs",
                    Value::Null,
                    400,
                ),
                (
                    &routes,
                    http::Method::POST,
                    "/api/v1/browser/tabs",
                    Value::Null,
                    400,
                ),
                (
                    &routes,
                    http::Method::POST,
                    "/api/v1/browser/tabs",
                    serde_json::json!([]),
                    400,
                ),
                (
                    &routes,
                    http::Method::DELETE,
                    "/api/v1/browser/tabs",
                    serde_json::json!({ "executorId": "local", "tabId": "t1" }),
                    500,
                ),
                (
                    &routes,
                    http::Method::POST,
                    "/api/v1/browser/tabs/navigate",
                    local_only.clone(),
                    400,
                ),
                (
                    &routes,
                    http::Method::POST,
                    "/api/v1/browser/tabs/control",
                    local_only.clone(),
                    400,
                ),
                (
                    &routes,
                    http::Method::POST,
                    "/api/v1/browser/tabs/dialog",
                    local_only.clone(),
                    400,
                ),
                (
                    &routes,
                    http::Method::POST,
                    "/api/v1/browser/tabs/automate",
                    local_only,
                    400,
                ),
                (
                    &routes,
                    http::Method::GET,
                    "/api/v1/browser/policy",
                    Value::Null,
                    403,
                ),
            ];
            for context in authenticated_contexts() {
                for (routes, method, uri, body, status) in &cases {
                    let body = garcon_js::json::Opaque::from_value(body.clone());
                    let expected =
                        synthetic_browser_reply(routes, method.clone(), uri, &body, context())
                            .await;
                    assert_eq!(expected.0, *status, "{method} {uri} {}", expected.2);
                    assert_eq!(
                        forwarded_browser_reply(routes, method.clone(), uri, body, context()).await,
                        expected,
                        "{method} {uri}"
                    );
                }
            }
        })
        .await;
}

#[tokio::test]
async fn disconnect_releases_the_service_after_invalidating_its_generation() {
    LocalSet::new()
        .run_until(async {
            let (_root, hub, _) = hub().await;
            let entry = hub.entry(LOCAL_EXECUTOR_ID);
            let weak = Rc::downgrade(&entry);
            let observed = Rc::new(Cell::new(false));
            let called = observed.clone();
            let generation = entry.state.borrow().generation;
            let retirement = garcon_base::subscription::Subscription::new(move || {
                let entry = weak.upgrade().unwrap();
                assert!(
                    entry.state.try_borrow_mut().is_ok(),
                    "browser retirement retained the entry borrow"
                );
                assert!(entry.service().is_none());
                assert!(entry.sink().is_none());
                assert_ne!(entry.state.borrow().generation, generation);
                called.set(true);
            });
            entry.state.borrow_mut().subscription = super::BrowserSubscription::Active {
                service: Rc::new(FakeBrowser {
                    _retirement: Some(retirement),
                    ..Default::default()
                }),
                sink: Rc::new(super::HubSink {
                    hub: Rc::downgrade(&hub),
                    executor_id: LOCAL_EXECUTOR_ID.into(),
                    generation,
                }),
            };
            hub.availability_changed(LOCAL_EXECUTOR_ID, super::ExecutorAvailability::Offline);
            assert!(observed.get());
        })
        .await;
}
