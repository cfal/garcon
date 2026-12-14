use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use async_trait::async_trait;
use garcon_base::log::create_logger;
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

use super::{BrowserHub, FRAME_ACK_TIMEOUT};
use crate::ws::primary_delivery::testing;

#[derive(Default)]
struct FakeBrowser {
    inventory: RefCell<Vec<garcon_contract::browser::BrowserTab>>,
    hold_input: RefCell<Option<oneshot::Receiver<()>>>,
    busy: Cell<bool>,
    inputs: RefCell<Vec<String>>,
    hold_subscription: RefCell<Option<oneshot::Receiver<()>>>,
    opened_by: RefCell<Option<garcon_contract::browser::BrowserActor>>,
    unsupported: Cell<bool>,
    sink: RefCell<Option<Rc<dyn BrowserEventSink>>>,
    frames: RefCell<Option<Rc<dyn BrowserFrameSink>>>,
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
            runtime_id: "runtime".into(),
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
        if let Some(held) = held {
            let _ = held.await;
        }
        self.frames.replace(Some(frames));
        self.watches
            .borrow_mut()
            .push((request.target.tab_id, request.watching));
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
    async fn resize(&self, _: BrowserResizeRequest) -> ExecutorResult<()> {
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
    fn on_availability_changed(&self, _: Rc<dyn Fn(ExecutorAvailability)>) -> Box<dyn Fn()> {
        Box::new(|| {})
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
    let executors = ExecutorManager::start_with_test_local(
        ExecutorManagerOptions {
            config,
            remote_factory: Rc::new(RemoteExecutorClientFactory),
            logger: Rc::new(create_logger("browser-hub-test")),
            resolve_credential: Rc::new(|_, _, _| Box::pin(async { Ok(None) })),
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
        executor_id: LOCAL_EXECUTOR_ID.into(),
        runtime_id: None,
        tab_id: tab_id.into(),
    }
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
            entry.service.take();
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
            assert_eq!(entry.watched.borrow().get("t1").map(|d| d.viewers), Some(1));
            let replacement = start();
            tokio::task::yield_now().await;
            release.send(()).expect("resume");
            pending.await.expect("first attempt");
            replacement.await.expect("replacement");
            assert_eq!(entry.watched.borrow()["t1"].viewers, 2);
            stop().await;
            assert_eq!(entry.watched.borrow()["t1"].viewers, 1);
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
        .filter_map(|bytes| garcon_js::json::from_slice::<Value>(bytes).ok())
        .filter(|message| message["type"] == "browser-frame")
        .filter_map(|message| message["seq"].as_u64())
        .collect()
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
                HttpRouteContext::delegated(
                    "11111111-1111-4111-8111-111111111111".into(),
                    ([127, 0, 0, 1], 0).into(),
                    || Ok(()),
                ),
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
            assert_eq!(frame_seqs(&wire.deliveries.borrow()), vec![1]);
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
            assert!(hub.entry(LOCAL_EXECUTOR_ID).service.borrow().is_some());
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

async fn held_input_burst(initial: Option<super::BrowserHolder>) {
    use garcon_contract::browser::{
        BrowserEvent, BrowserHolder, BrowserInputEvent, BrowserMouseAction, BrowserMouseButton,
        BrowserOpener, BrowserTab, BrowserViewport,
    };
    let (_root, hub, browser) = hub().await;
    let mut tab = BrowserTab {
        tab_id: "t1".into(),
        holder: initial.unwrap_or(BrowserHolder::None),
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
    };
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
            entry.service.replace(Some(second.clone()));
            entry.sink.replace(Some(Rc::new(super::HubSink {
                hub: Rc::downgrade(&hub),
                executor_id: remote.into(),
                generation: entry.generation.get(),
            })));
            hub.message(
                &peer,
                Some(BrowserStreamClientMessage::BrowserWatch {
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
            assert!(entry.watched.borrow().is_empty());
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
            hub.entry(LOCAL_EXECUTOR_ID).service.take();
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
            hub.entry(LOCAL_EXECUTOR_ID).service.take();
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
            tokio::time::sleep(Duration::from_secs(6)).await;
            sink.offer_frame(&frame(2));
            assert_eq!(frame_seqs(&wire.deliveries.borrow()), vec![1]);
            assert_eq!(browser.watches.borrow().last(), Some(&("t1".into(), false)));
        })
        .await;
}

#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn frames_wait_for_acks_and_a_lost_ack_stops_blocking_after_the_timeout() {
    LocalSet::new()
        .run_until(async {
            let (_root, hub, browser) = hub().await;
            let (peer, wire) = testing::peer(1024 * 1024);
            hub.message(&peer, Some(watch("t1"))).await;
            let sink = browser.frames.borrow().clone().expect("watched");
            sink.offer_frame(&frame(1));
            sink.offer_frame(&frame(2));
            let viewer = hub.viewer(&peer);
            let refs = Rc::weak_count(&viewer);
            for _ in 0..100 {
                hub.drained(&peer);
            }
            assert_eq!(Rc::weak_count(&viewer), refs);
            assert_eq!(frame_seqs(&wire.deliveries.borrow()), vec![1]);
            hub.message(
                &peer,
                Some(BrowserStreamClientMessage::BrowserFrameAck {
                    executor_id: LOCAL_EXECUTOR_ID.into(),
                    tab_id: "t1".into(),
                    seq: 1,
                }),
            )
            .await;
            assert_eq!(frame_seqs(&wire.deliveries.borrow()), vec![1, 2]);
            sink.offer_frame(&frame(3));
            assert_eq!(frame_seqs(&wire.deliveries.borrow()), vec![1, 2]);
            tokio::time::sleep(FRAME_ACK_TIMEOUT + Duration::from_millis(10)).await;
            assert_eq!(frame_seqs(&wire.deliveries.borrow()), vec![1, 2, 3]);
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
                    .is_none_or(|entry| entry.watched.borrow().is_empty())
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
                ([127, 0, 0, 1], 0).into(),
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
    let crate::http_route_types::ForwardedDispatch::Shared(reply) =
        routes[url.path()][&method].handle_forwarded(call, context)
    else {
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
