//! Controller ownership of executor-qualified terminal attachments.

use std::{
    cell::{Cell, RefCell},
    rc::{Rc, Weak},
};

use garcon_base::executor_disconnect::as_agent_call_error;
use garcon_contract::{
    executors::effective_executor_id,
    terminal::{
        TerminalCreateRequest, TerminalCreateResponse, TerminalErrorCode as Code,
        TerminalListResponse, TerminalRenameRequest, TerminalRenameResponse,
        TerminalStreamServerMessage, TerminalStreamServerPayload, TerminalTerminateRequest,
        TerminalTerminateResponse,
    },
    terminal_error::TerminalError,
    terminal_identity::parse_terminal_reference,
};
use garcon_interface::{
    errors::{AgentDeliveryOutcome, AgentIntegrationErrorCode},
    terminals::{ExecutionTerminalService, TerminalAttachRequest, TerminalAuthority, TerminalPeer},
};
use garcon_js::Number;
use garcon_remote_client::executor_manager::ExecutorManager;
use indexmap::{IndexMap, IndexSet};
use uuid::Uuid;

use crate::http_route_types::ServerPrincipal;

const MAX_SUBSCRIPTIONS: usize = 256;

pub struct TerminalController {
    executors: Rc<ExecutorManager>,
    attachments: RefCell<IndexMap<String, IndexMap<String, Rc<Attachment>>>>,
}

struct Attachment {
    id: String,
    terminal_id: String,
    authority: TerminalAuthority,
    service: RefCell<Option<Rc<dyn ExecutionTerminalService>>>,
    retired: Cell<bool>,
    connection_id: String,
    terminal_ids: RefCell<IndexSet<String>>,
    controller: Weak<TerminalController>,
    browser: Weak<dyn TerminalPeer>,
}

impl TerminalController {
    pub fn new(executors: Rc<ExecutorManager>) -> Rc<Self> {
        Rc::new(Self {
            executors,
            attachments: RefCell::default(),
        })
    }

    pub(crate) async fn list(
        &self,
        authority: TerminalAuthority,
        executor_id: &str,
    ) -> Result<TerminalListResponse, TerminalError> {
        self.service(executor_id)
            .await?
            .list(authority, None)
            .await
            .map_err(operation_error)
    }

    pub(crate) async fn create(
        &self,
        authority: TerminalAuthority,
        request: TerminalCreateRequest,
    ) -> Result<TerminalCreateResponse, TerminalError> {
        self.service(&effective_executor_id(request.executor_id.as_deref()))
            .await?
            .create(authority, request, None)
            .await
            .map_err(operation_error)
    }

    pub(crate) async fn rename(
        &self,
        authority: TerminalAuthority,
        request: TerminalRenameRequest,
    ) -> Result<TerminalRenameResponse, TerminalError> {
        self.service(&executor_id(&request.terminal_id)?)
            .await?
            .rename(authority, request.terminal_id, request.title, None)
            .await
            .map_err(operation_error)
    }

    pub(crate) async fn terminate(
        &self,
        authority: TerminalAuthority,
        request: TerminalTerminateRequest,
    ) -> Result<TerminalTerminateResponse, TerminalError> {
        self.service(&executor_id(&request.terminal_id)?)
            .await?
            .terminate(authority, request.terminal_id, request.request_id, None)
            .await
            .map_err(operation_error)
    }

    pub(crate) async fn attach(
        self: &Rc<Self>,
        authority: TerminalAuthority,
        browser: Rc<dyn TerminalPeer>,
        request: TerminalAttachRequest,
    ) -> Result<(), TerminalError> {
        let id = request
            .attachment_id
            .clone()
            .filter(|id| !id.is_empty())
            .ok_or_else(|| {
                TerminalError::new(
                    Code::TERMINAL_VALIDATION,
                    "Terminal attachment identity is required.",
                )
            })?;
        let executor_id = executor_id(&request.terminal_id)?;
        self.detach(&authority, browser.as_ref(), &request.terminal_id, None);
        let attachment = Rc::new(Attachment {
            id,
            terminal_id: request.terminal_id.clone(),
            authority: authority.clone(),
            service: RefCell::default(),
            retired: Cell::new(false),
            connection_id: Uuid::new_v4().to_string(),
            terminal_ids: RefCell::default(),
            controller: Rc::downgrade(self),
            browser: Rc::downgrade(&browser),
        });
        {
            let mut all = self.attachments.borrow_mut();
            let entries = all.entry(browser.connection_id().into()).or_default();
            if entries.len() >= MAX_SUBSCRIPTIONS {
                return Err(TerminalError::with_status(
                    Code::TERMINAL_BACKPRESSURE,
                    "Too many terminal subscriptions.",
                    429,
                ));
            }
            entries.insert(request.terminal_id.clone(), attachment.clone());
        }
        let result = async {
            let service = self.service(&executor_id).await?;
            if attachment.retired.get() {
                return Ok(());
            }
            attachment.service.replace(Some(service.clone()));
            service
                .attach(authority.clone(), attachment.clone(), request)
                .await
                .map_err(operation_error)
        }
        .await;
        if !attachment.retired.get()
            && result
                .as_ref()
                .is_err_and(|error| error.code != Code::TERMINAL_TAKEOVER_REQUIRED)
        {
            self.detach(
                &authority,
                browser.as_ref(),
                &attachment.terminal_id,
                Some(&attachment.id),
            );
        }
        result
    }

    pub(crate) async fn input(
        &self,
        authority: TerminalAuthority,
        browser: &dyn TerminalPeer,
        terminal_id: String,
        id: Option<&str>,
        data: String,
    ) -> Result<(), TerminalError> {
        let (attachment, service) =
            self.require_attachment(&authority, browser, &terminal_id, id)?;
        service
            .input(authority, attachment, terminal_id, data)
            .await
            .map_err(operation_error)
    }

    pub(crate) async fn resize(
        &self,
        authority: TerminalAuthority,
        browser: &dyn TerminalPeer,
        terminal_id: String,
        id: Option<&str>,
        cols: Number,
        rows: Number,
    ) -> Result<(), TerminalError> {
        let (attachment, service) =
            self.require_attachment(&authority, browser, &terminal_id, id)?;
        service
            .resize(authority, attachment, terminal_id, cols, rows)
            .await
            .map_err(operation_error)
    }

    pub(crate) fn detach(
        &self,
        authority: &TerminalAuthority,
        browser: &dyn TerminalPeer,
        terminal_id: &str,
        id: Option<&str>,
    ) {
        let attachment = {
            let mut all = self.attachments.borrow_mut();
            let Some(entries) = all.get_mut(browser.connection_id()) else {
                return;
            };
            let Some(attachment) = entries.get(terminal_id) else {
                return;
            };
            if id.is_some_and(|id| id != attachment.id) || authority.key != attachment.authority.key
            {
                return;
            }
            let attachment = entries.shift_remove(terminal_id);
            if entries.is_empty() {
                all.shift_remove(browser.connection_id());
            }
            attachment
        };
        if let Some(attachment) = attachment {
            attachment.retired.set(true);
            browser
                .owned_terminal_ids()
                .borrow_mut()
                .shift_remove(terminal_id);
            let service = attachment.service.borrow().clone();
            if let Some(service) = service {
                service.detach_peer(authority.clone(), attachment);
            }
        }
    }

    pub(crate) fn detach_peer(&self, authority: &TerminalAuthority, browser: &dyn TerminalPeer) {
        let ids: Vec<_> = self
            .attachments
            .borrow()
            .get(browser.connection_id())
            .into_iter()
            .flat_map(|entries| entries.keys().cloned())
            .collect();
        for id in ids {
            self.detach(authority, browser, &id, None);
        }
    }

    fn require_attachment(
        &self,
        authority: &TerminalAuthority,
        browser: &dyn TerminalPeer,
        terminal_id: &str,
        id: Option<&str>,
    ) -> Result<(Rc<Attachment>, Rc<dyn ExecutionTerminalService>), TerminalError> {
        let attachment = self
            .attachments
            .borrow()
            .get(browser.connection_id())
            .and_then(|entries| entries.get(terminal_id))
            .filter(|attachment| {
                Some(attachment.id.as_str()) == id && attachment.authority.key == authority.key
            })
            .cloned();
        attachment
            .and_then(|attachment| {
                let service = attachment.service.borrow().clone()?;
                Some((attachment, service))
            })
            .ok_or_else(|| {
                TerminalError::with_status(
                    Code::TERMINAL_NOT_ATTACHED,
                    "Terminal attachment is unavailable.",
                    409,
                )
            })
    }

    async fn service(
        &self,
        executor_id: &str,
    ) -> Result<Rc<dyn ExecutionTerminalService>, TerminalError> {
        let executor = self
            .executors
            .require_executor(executor_id)
            .map_err(|_| unavailable())?;
        executor.get_terminal_service(None).await.map_err(|error| {
            if as_agent_call_error(error.as_ref())
                .is_some_and(|error| error.code == AgentIntegrationErrorCode::OPERATION_UNSUPPORTED)
            {
                TerminalError::with_status(
                    Code::TERMINAL_UNSUPPORTED,
                    "This executor does not support terminals.",
                    501,
                )
            } else {
                unavailable()
            }
        })
    }
}

impl TerminalPeer for Attachment {
    fn connection_id(&self) -> &str {
        &self.connection_id
    }
    fn owned_terminal_ids(&self) -> &RefCell<IndexSet<String>> {
        &self.terminal_ids
    }

    fn send_terminal_message(&self, mut message: TerminalStreamServerMessage) {
        if self.retired.get() {
            return;
        }
        let Some(browser) = self.browser.upgrade() else {
            return;
        };
        use TerminalStreamServerPayload::*;
        match &message.payload {
            TerminalAttached { .. } => {
                browser
                    .owned_terminal_ids()
                    .borrow_mut()
                    .insert(self.terminal_id.clone());
            }
            TerminalTakenOver { .. } | TerminalTerminated { .. } => {
                browser
                    .owned_terminal_ids()
                    .borrow_mut()
                    .shift_remove(&self.terminal_id);
            }
            _ => {}
        }
        let retire = match &message.payload {
            TerminalTerminated { .. } => true,
            TerminalError { code, .. } => matches!(
                *code,
                Code::TERMINAL_UNAVAILABLE
                    | Code::TERMINAL_BACKPRESSURE
                    | Code::TERMINAL_AUTH_EXPIRED
            ),
            _ => false,
        };
        message.attachment_id = Some(self.id.clone());
        browser.send_terminal_message(message);
        if retire
            && !self.retired.get()
            && let Some(controller) = self.controller.upgrade()
        {
            controller.detach(
                &self.authority,
                browser.as_ref(),
                &self.terminal_id,
                Some(&self.id),
            );
        }
    }
}

pub(crate) fn delegated_authority(principal: &ServerPrincipal) -> TerminalAuthority {
    match principal {
        ServerPrincipal::Local => terminal_authority("local", "local", None),
        ServerPrincipal::Authenticated {
            owner_key,
            expires_at_ms,
            ..
        } => terminal_authority("authenticated", owner_key, Some(*expires_at_ms)),
        ServerPrincipal::Executor { key, .. } => terminal_authority("executor", key, None),
    }
}

pub(crate) fn terminal_authority(
    mode: &str,
    key: &str,
    expires_at_ms: Option<u64>,
) -> TerminalAuthority {
    TerminalAuthority {
        key: garcon_js::json::stringify(&serde_json::json!([mode, key])),
        expires_at_ms,
    }
}

fn executor_id(terminal_id: &str) -> Result<String, TerminalError> {
    parse_terminal_reference(&serde_json::Value::String(terminal_id.to_owned()))
        .map(|reference| reference.executor_id)
        .ok_or_else(|| TerminalError::new(Code::TERMINAL_VALIDATION, "Invalid terminal reference."))
}

fn unavailable() -> TerminalError {
    TerminalError::with_status(
        Code::TERMINAL_UNAVAILABLE,
        "Terminal executor is unavailable.",
        503,
    )
}

fn operation_error(error: Box<dyn std::error::Error>) -> TerminalError {
    if let Some(error) = error.downcast_ref::<TerminalError>() {
        return error.clone();
    }
    if let Some(error) = as_agent_call_error(error.as_ref()) {
        return if error.outcome == AgentDeliveryOutcome::Unknown {
            TerminalError::with_status(
                Code::TERMINAL_OUTCOME_UNKNOWN,
                "Terminal operation may have completed. Reconcile the terminal list before retrying.",
                503,
            )
        } else {
            unavailable()
        };
    }
    TerminalError::with_status(Code::TERMINAL_INTERNAL, "Terminal operation failed.", 500)
}

#[cfg(test)]
pub(crate) mod tests {
    use std::cell::{Cell, RefCell};

    use async_trait::async_trait;
    use garcon_base::log::create_logger;
    use garcon_contract::{
        api_providers::ApiProviderModelDiscoveryResponse,
        executors::LOCAL_EXECUTOR_ID,
        terminal::{
            TerminalAttachIntent, TerminalMetadata, TerminalProcessStatus,
            TerminalServerAttachmentStatus,
        },
    };
    use garcon_interface::{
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

    /// One executor's terminals. A terminal belongs to the principal that
    /// created it and to the attachment that attached to it last.
    pub(crate) struct Terminals {
        runtime_id: String,
        entries: RefCell<IndexMap<String, (String, String)>>,
        attaches: Cell<usize>,
        pub(crate) control_calls: RefCell<Vec<serde_json::Value>>,
        create_limit: Cell<bool>,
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
                return Err(TerminalError::with_status(
                    Code::TERMINAL_LIMIT,
                    "Limit reached.",
                    409,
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

    /// The Local executor with the fixture's terminals. A held resolution
    /// answers only once it is released.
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
                    network_proxy: false,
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

        async fn get_network_proxy_service(
            &self,
            _: Option<ExecutorCallOptions>,
        ) -> ExecutorResult<Rc<dyn garcon_interface::network_proxy::ExecutionNetworkProxyService>>
        {
            Err("No fixture network proxy service".into())
        }

        fn on_availability_changed(&self, _: Rc<dyn Fn(ExecutorAvailability)>) -> Box<dyn Fn()> {
            Box::new(|| {})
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
            fail_detach: Cell::new(false),
        })
    }

    async fn controller(runtime: Rc<Runtime>) -> (tempfile::TempDir, Rc<TerminalController>) {
        let root = tempfile::tempdir().unwrap();
        let config = ExecutorConfigStore::open(root.path().to_str().unwrap())
            .await
            .unwrap();
        let executors = ExecutorManager::start(ExecutorManagerOptions {
            local: Some(runtime),
            config,
            remote_factory: Rc::new(RemoteExecutorClientFactory),
            logger: Rc::new(create_logger("terminal-controller-test")),
            resolve_credential: Rc::new(|_, _, _| Box::pin(async { Ok(None) })),
        })
        .await
        .unwrap();
        (root, TerminalController::new(executors))
    }

    pub(crate) async fn stream_fixture()
    -> (tempfile::TempDir, Rc<TerminalController>, Rc<Terminals>) {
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

                // The same key in another principal mode owns nothing.
                let other = terminal_authority("authenticated", "local", None);
                assert!(
                    controller
                        .list(other, LOCAL_EXECUTOR_ID)
                        .await
                        .unwrap()
                        .terminals
                        .is_empty()
                );
                // An unknown executor is reported, never replaced by Local.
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
}
