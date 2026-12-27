use std::cell::{Cell, RefCell};

use async_trait::async_trait;
use garcon_base::log::create_logger;
use garcon_base::subscription::Subscription;
use garcon_contract::{
    api_providers::ApiProviderModelDiscoveryResponse,
    executors::LOCAL_EXECUTOR_ID,
    terminal::{
        TerminalAttachIntent, TerminalMetadata, TerminalProcessStatus,
        TerminalServerAttachmentStatus,
    },
};
use garcon_interface::{
    errors::{AgentCallError, executor_disconnect::ExecutorSessionLostError},
    execution_runtime::{
        ApiProviderDiscoveryRequest, ExecutionProjectService, ExecutionRuntimeApi,
        ExecutorAvailability, ExecutorInfo, ExecutorServices,
    },
    files::ExecutionFilesService,
    git::{ExecutionGhService, ExecutionGitService},
    integration::AgentIntegration,
    resources::{ExecutorCallOptions, ExecutorResult},
    terminals::TerminalAttachKind,
};
use garcon_js::Number;
use garcon_remote_client::{
    executor_manager::{ExecutorManager, ExecutorManagerOptions},
    remote_client::RemoteExecutorClientFactory,
};
use garcon_stores::executors::config_store::ExecutorConfigStore;
use tokio::{sync::oneshot, task::LocalSet};

use super::*;

mod http;

#[derive(Default)]
struct Browser {
    owned: RefCell<IndexSet<String>>,
    messages: RefCell<Vec<TerminalStreamServerMessage>>,
}

impl TerminalPeer for Browser {
    fn connection_id(&self) -> &str {
        "browser"
    }
    fn owned_terminal_ids(&self) -> &RefCell<IndexSet<String>> {
        &self.owned
    }
    fn send_terminal_message(&self, message: TerminalStreamServerMessage) {
        self.messages.borrow_mut().push(message);
    }
}

pub(crate) struct Terminals {
    runtime_id: String,
    entries: RefCell<IndexMap<String, (String, String)>>,
    attaches: Cell<usize>,
    pub(crate) control_calls: RefCell<Vec<serde_json::Value>>,
    create_limit: Cell<bool>,
    lose_create: Cell<bool>,
    pub(crate) fail_detach: Cell<bool>,
}

fn metadata(id: &str, attachment: &str) -> TerminalMetadata {
    TerminalMetadata {
        terminal_id: id.into(),
        display_sequence: Number(0.0),
        title: None,
        initial_working_directory: "/fixture".into(),
        process_status: TerminalProcessStatus::Running,
        attachment_status: if attachment.is_empty() {
            TerminalServerAttachmentStatus::Detached
        } else {
            TerminalServerAttachmentStatus::Attached
        },
        created_at: "2026-01-01T00:00:00.000Z".into(),
        exit_code: None,
        latest_output_sequence: Number(0.0),
    }
}

#[async_trait(?Send)]
impl ExecutionTerminalService for Terminals {
    async fn list(
        &self,
        authority: TerminalAuthority,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<TerminalListResponse> {
        self.control_calls
            .borrow_mut()
            .push(serde_json::json!(["list", authority]));
        let terminals = self
            .entries
            .borrow()
            .iter()
            .filter(|(_, (owner, _))| *owner == authority.key)
            .map(|(id, (_, attachment))| metadata(id, attachment))
            .collect();
        Ok(TerminalListResponse {
            success: true,
            terminals,
            terminal_runtime_id: Some(self.runtime_id.clone()),
            attachment_epoch: Some("epoch".into()),
        })
    }

    async fn create(
        &self,
        authority: TerminalAuthority,
        request: TerminalCreateRequest,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<TerminalCreateResponse> {
        self.control_calls
            .borrow_mut()
            .push(serde_json::json!(["create", authority, request]));
        if self.create_limit.get() {
            return Err(
                TerminalError::with_status(Code::TERMINAL_LIMIT, "Limit reached.", 409).into(),
            );
        }
        if self.lose_create.get() {
            return Err(ExecutorSessionLostError::new(
                AgentDeliveryOutcome::Unknown,
                "synthetic session lost during terminal create",
            )
            .into());
        }
        let id = format!("{LOCAL_EXECUTOR_ID}/{}/{}", self.runtime_id, Uuid::new_v4());
        self.entries
            .borrow_mut()
            .insert(id.clone(), (authority.key, String::new()));
        Ok(TerminalCreateResponse {
            success: true,
            terminal: metadata(&id, ""),
        })
    }

    async fn rename(
        &self,
        authority: TerminalAuthority,
        id: String,
        title: Option<String>,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<TerminalRenameResponse> {
        self.control_calls
            .borrow_mut()
            .push(serde_json::json!(["rename", authority, id, title]));
        self.require_owner(&authority, &id)?;
        Ok(TerminalRenameResponse {
            success: true,
            terminal_id: id,
            title,
        })
    }

    async fn terminate(
        &self,
        authority: TerminalAuthority,
        id: String,
        request_id: String,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<TerminalTerminateResponse> {
        self.control_calls.borrow_mut().push(serde_json::json!([
            "terminate",
            authority,
            id,
            request_id
        ]));
        self.require_owner(&authority, &id)?;
        self.entries.borrow_mut().shift_remove(&id);
        Ok(TerminalTerminateResponse {
            success: true,
            terminal: Some(metadata(&id, "")),
            terminal_id: id,
        })
    }

    async fn attach(
        &self,
        authority: TerminalAuthority,
        peer: Rc<dyn TerminalPeer>,
        request: TerminalAttachRequest,
    ) -> ExecutorResult<()> {
        self.require_owner(&authority, &request.terminal_id)?;
        self.control_calls.borrow_mut().push(serde_json::json!([
            "attach",
            authority,
            peer.connection_id(),
            request.terminal_id,
        ]));
        self.attaches.set(self.attaches.get() + 1);
        self.entries
            .borrow_mut()
            .get_mut(&request.terminal_id)
            .unwrap()
            .1 = peer.connection_id().to_owned();
        let terminal = metadata(&request.terminal_id, peer.connection_id());
        peer.send_terminal_message(TerminalStreamServerMessage {
            payload: TerminalStreamServerPayload::TerminalAttached {
                terminal,
                replay: Vec::new(),
            },
            attachment_id: None,
        });
        Ok(())
    }

    async fn input(
        &self,
        authority: TerminalAuthority,
        peer: Rc<dyn TerminalPeer>,
        terminal_id: String,
        data: String,
    ) -> ExecutorResult<()> {
        self.require_owner(&authority, &terminal_id)?;
        self.control_calls.borrow_mut().push(serde_json::json!([
            "input",
            authority,
            peer.connection_id(),
            terminal_id,
            data,
        ]));
        peer.send_terminal_message(TerminalStreamServerMessage {
            payload: TerminalStreamServerPayload::TerminalOutput {
                terminal_id,
                sequence: Number(1.0),
                data,
            },
            attachment_id: None,
        });
        Ok(())
    }

    async fn resize(
        &self,
        authority: TerminalAuthority,
        peer: Rc<dyn TerminalPeer>,
        terminal_id: String,
        cols: Number,
        rows: Number,
    ) -> ExecutorResult<()> {
        self.require_owner(&authority, &terminal_id)?;
        self.control_calls.borrow_mut().push(serde_json::json!([
            "resize",
            authority,
            peer.connection_id(),
            terminal_id,
            cols,
            rows,
        ]));
        Ok(())
    }

    fn detach_peer(&self, authority: TerminalAuthority, peer: Rc<dyn TerminalPeer>) {
        if self.fail_detach.get() {
            panic!("terminal cleanup failed");
        }
        self.control_calls.borrow_mut().push(serde_json::json!([
            "detach",
            authority,
            peer.connection_id(),
        ]));
        for (_, attachment) in self.entries.borrow_mut().values_mut() {
            if *attachment == peer.connection_id() {
                attachment.clear();
            }
        }
    }

    fn disconnect(&self) {}
}

impl Terminals {
    fn require_owner(&self, authority: &TerminalAuthority, id: &str) -> ExecutorResult<()> {
        if !self
            .entries
            .borrow()
            .get(id)
            .is_some_and(|(owner, _)| *owner == authority.key)
        {
            return Err(TerminalError::with_status(
                Code::TERMINAL_NOT_FOUND,
                "Terminal not found.",
                404,
            )
            .into());
        }
        Ok(())
    }
}

struct Runtime {
    service: Rc<Terminals>,
    held: RefCell<Option<oneshot::Receiver<()>>>,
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
                terminals: true,
                directory_creation: false,
                browser: false,
                script_evaluation: false,
            },
        })
    }

    async fn get_agent_integration(
        &self,
        _: &str,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Rc<AgentIntegration>> {
        unreachable!("the controller titles do not run agents")
    }

    async fn get_project_service(
        &self,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Rc<dyn ExecutionProjectService>> {
        unreachable!("the controller titles do not resolve projects")
    }

    async fn discover_api_provider_models(
        &self,
        _: ApiProviderDiscoveryRequest,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<ApiProviderModelDiscoveryResponse> {
        unreachable!("the controller titles do not discover models")
    }

    async fn get_files_service(
        &self,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Rc<dyn ExecutionFilesService>> {
        unreachable!("the controller titles do not read files")
    }

    async fn get_git_service(
        &self,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Rc<dyn ExecutionGitService>> {
        unreachable!("the controller titles do not run Git")
    }

    async fn get_gh_service(
        &self,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Rc<dyn ExecutionGhService>> {
        unreachable!("the controller titles do not run GitHub")
    }

    async fn get_browser_service(
        &self,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Rc<dyn garcon_interface::browser::ExecutionBrowserService>> {
        Err("unexpected browser service request".into())
    }

    async fn get_terminal_service(
        &self,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Rc<dyn ExecutionTerminalService>> {
        let released = self.held.borrow_mut().take();
        if let Some(released) = released {
            released.await.unwrap();
        }
        Ok(self.service.clone())
    }

    fn on_availability_changed(&self, _: Rc<dyn Fn(ExecutorAvailability)>) -> Subscription {
        Subscription::new(|| {})
    }

    async fn dispose(&self) -> ExecutorResult<()> {
        Ok(())
    }
}

fn terminals() -> Rc<Terminals> {
    Rc::new(Terminals {
        runtime_id: Uuid::new_v4().to_string(),
        entries: RefCell::default(),
        attaches: Cell::new(0),
        control_calls: RefCell::default(),
        create_limit: Cell::new(false),
        lose_create: Cell::new(false),
        fail_detach: Cell::new(false),
    })
}

async fn controller(runtime: Rc<Runtime>) -> (tempfile::TempDir, Rc<TerminalController>) {
    let root = tempfile::tempdir().unwrap();
    let config = ExecutorConfigStore::open(root.path().to_str().unwrap())
        .await
        .unwrap();
    let executors = ExecutorManager::start_with_test_local(
        ExecutorManagerOptions {
            config,
            remote_factory: Rc::new(RemoteExecutorClientFactory),
            logger: Rc::new(create_logger("terminal-controller-test")),
            credentials: Rc::new(garcon_remote_client::executor_manager::DeniedExecutorCredentials),
        },
        runtime,
    )
    .await
    .unwrap();
    (root, TerminalController::new(executors))
}

pub(crate) async fn stream_fixture() -> (tempfile::TempDir, Rc<TerminalController>, Rc<Terminals>) {
    let service = terminals();
    let (root, controller) = controller(Rc::new(Runtime {
        service: service.clone(),
        held: RefCell::default(),
    }))
    .await;
    (root, controller, service)
}

fn local() -> TerminalAuthority {
    terminal_authority("local", "local", None)
}

fn attach_request(terminal_id: &str, attachment: &str) -> TerminalAttachRequest {
    TerminalAttachRequest {
        r#type: TerminalAttachKind::TerminalAttach,
        terminal_id: terminal_id.into(),
        attachment_epoch: Some("epoch".into()),
        client_id: "browser".into(),
        after_sequence: Number(0.0),
        intent: TerminalAttachIntent::Restore,
        attachment_id: Some(attachment.into()),
    }
}

#[test]
fn an_operation_failure_keeps_a_terminal_error_and_reads_any_other_by_its_delivery_outcome() {
    let outcome_unknown = TerminalError::with_status(
        Code::TERMINAL_OUTCOME_UNKNOWN,
        "Terminal operation may have completed. Reconcile the terminal list before retrying.",
        503,
    );
    let unavailable = TerminalError::with_status(
        Code::TERMINAL_UNAVAILABLE,
        "Terminal executor is unavailable.",
        503,
    );
    let limit = TerminalError::with_status(Code::TERMINAL_LIMIT, "Synthetic limit", 409);
    let cases: [(Box<dyn std::error::Error>, TerminalError); 6] = [
        (Box::new(limit.clone()), limit),
        (
            Box::new(AgentCallError::new(
                AgentDeliveryOutcome::Unknown,
                "Synthetic reply lost",
            )),
            outcome_unknown.clone(),
        ),
        (
            Box::new(ExecutorSessionLostError::new(
                AgentDeliveryOutcome::Unknown,
                "Synthetic session lost",
            )),
            outcome_unknown,
        ),
        (
            Box::new(AgentCallError::new(
                AgentDeliveryOutcome::NotDispatched,
                "Synthetic executor offline",
            )),
            unavailable.clone(),
        ),
        (
            Box::new(AgentCallError::new(
                AgentDeliveryOutcome::Rejected,
                "Synthetic rejection",
            )),
            unavailable,
        ),
        (
            "Synthetic unexpected failure".into(),
            TerminalError::with_status(Code::TERMINAL_INTERNAL, "Terminal operation failed.", 500),
        ),
    ];
    for (error, expected) in cases {
        let description = error.to_string();
        assert_eq!(operation_error(error), expected, "{description}");
    }
}

#[tokio::test]
async fn controller_captures_executor_principal_mode_and_exact_attachment_for_controls_and_cleanup()
{
    LocalSet::new()
        .run_until(async {
            let service = terminals();
            let runtime = Rc::new(Runtime {
                service: service.clone(),
                held: RefCell::default(),
            });
            let (_root, controller) = controller(runtime).await;
            let principal = local();
            let inventory = controller
                .list(principal.clone(), LOCAL_EXECUTOR_ID)
                .await
                .unwrap();
            let created = controller
                .create(
                    principal.clone(),
                    TerminalCreateRequest {
                        request_id: Uuid::new_v4().to_string(),
                        executor_id: None,
                        expected_terminal_runtime_id: inventory.terminal_runtime_id,
                        requested_initial_working_directory: None,
                    },
                )
                .await
                .unwrap();
            let id = created.terminal.terminal_id;
            assert_eq!(executor_id(&id).unwrap(), LOCAL_EXECUTOR_ID);

            let other = terminal_authority("authenticated", "local", None);
            assert!(
                controller
                    .list(other, LOCAL_EXECUTOR_ID)
                    .await
                    .unwrap()
                    .terminals
                    .is_empty()
            );
            let error = controller
                .list(principal.clone(), "123e4567-e89b-42d3-a456-426614174000")
                .await
                .unwrap_err();
            assert_eq!(error.code, Code::TERMINAL_UNAVAILABLE);

            let browser = Rc::new(Browser::default());
            controller
                .attach(
                    principal.clone(),
                    browser.clone(),
                    attach_request(&id, "old"),
                )
                .await
                .unwrap();
            controller
                .attach(
                    principal.clone(),
                    browser.clone(),
                    attach_request(&id, "new"),
                )
                .await
                .unwrap();
            controller.detach(&principal, browser.as_ref(), &id, Some("old"));
            let status = |principal: &TerminalAuthority| {
                let controller = controller.clone();
                let principal = principal.clone();
                let id = id.clone();
                async move {
                    controller
                        .list(principal, LOCAL_EXECUTOR_ID)
                        .await
                        .unwrap()
                        .terminals
                        .into_iter()
                        .find(|terminal| terminal.terminal_id == id)
                        .unwrap()
                        .attachment_status
                }
            };
            assert_eq!(
                status(&principal).await,
                TerminalServerAttachmentStatus::Attached
            );
            let error = controller
                .input(
                    principal.clone(),
                    browser.as_ref(),
                    id.clone(),
                    Some("old"),
                    "stale".into(),
                )
                .await
                .unwrap_err();
            assert_eq!(error.code, Code::TERMINAL_NOT_ATTACHED);
            assert!(error.message.contains("unavailable"));
            controller
                .input(
                    principal.clone(),
                    browser.as_ref(),
                    id.clone(),
                    Some("new"),
                    "current".into(),
                )
                .await
                .unwrap();
            assert_eq!(
                browser
                    .messages
                    .borrow()
                    .last()
                    .unwrap()
                    .attachment_id
                    .as_deref(),
                Some("new")
            );
            controller.detach_peer(&principal, browser.as_ref());
            assert_eq!(
                status(&principal).await,
                TerminalServerAttachmentStatus::Detached
            );
            assert!(browser.owned.borrow().is_empty());
        })
        .await;
}

#[tokio::test]
async fn browser_close_while_resolving_a_service_cannot_admit_a_late_attachment() {
    LocalSet::new()
        .run_until(async {
            let service = terminals();
            let (release, held) = oneshot::channel();
            let runtime = Rc::new(Runtime {
                service: service.clone(),
                held: RefCell::new(Some(held)),
            });
            let (_root, controller) = controller(runtime).await;
            let principal = local();
            let browser = Rc::new(Browser::default());
            let id = format!("{LOCAL_EXECUTOR_ID}/{}/{}", Uuid::new_v4(), Uuid::new_v4());
            let attaching = controller.attach(
                principal.clone(),
                browser.clone(),
                attach_request(&id, "closing"),
            );
            tokio::pin!(attaching);
            assert!(futures::poll!(attaching.as_mut()).is_pending());

            controller.detach_peer(&principal, browser.as_ref());
            release.send(()).unwrap();
            attaching.await.unwrap();

            assert_eq!(service.attaches.get(), 0);
            assert!(browser.owned.borrow().is_empty());
        })
        .await;
}
