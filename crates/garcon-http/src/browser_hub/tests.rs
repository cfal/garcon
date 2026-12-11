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
use garcon_interface::browser::{BrowserEventSink, BrowserFrameSink, ExecutionBrowserService};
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
        self.sink.replace(Some(sink));
        self.list(None).await
    }
    fn unsubscribe(&self, _: &str) {}
    async fn list(&self, _: Option<ExecutorCallOptions>) -> ExecutorResult<BrowserList> {
        Ok(BrowserList {
            runtime_id: "runtime".into(),
            available: true,
            unavailable_reason: None,
            max_tabs: 8,
            tabs: Vec::new(),
        })
    }
    async fn open(
        &self,
        _: BrowserOpenRequest,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<BrowserTabResponse> {
        Err("not used".into())
    }
    async fn close(
        &self,
        _: BrowserCloseRequest,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<BrowserCloseResponse> {
        Err("not used".into())
    }
    async fn navigate(
        &self,
        _: BrowserNavigateRequest,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<BrowserTabResponse> {
        Err("not used".into())
    }
    async fn control(
        &self,
        _: BrowserControlRequest,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<BrowserTabResponse> {
        Err("not used".into())
    }
    async fn dialog(
        &self,
        _: BrowserDialogRequest,
        _: Option<ExecutorCallOptions>,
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
    async fn input(&self, _: BrowserInputRequest) -> ExecutorResult<()> {
        Ok(())
    }
    async fn resize(&self, _: BrowserResizeRequest) -> ExecutorResult<()> {
        Ok(())
    }
    async fn automate(
        &self,
        _: BrowserAutomationRequest,
        _: Option<ExecutorCallOptions>,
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
async fn frames_wait_for_acks_and_a_lost_ack_stops_blocking_after_the_timeout() {
    LocalSet::new()
        .run_until(async {
            let (_root, hub, browser) = hub().await;
            let (peer, wire) = testing::peer(1024 * 1024);
            hub.message(&peer, Some(watch("t1"))).await;
            let sink = browser.frames.borrow().clone().expect("watched");
            sink.offer_frame(&frame(1));
            sink.offer_frame(&frame(2));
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
