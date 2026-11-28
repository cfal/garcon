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
use garcon_execution::executor_manager::ExecutorManager;
use garcon_interface::{
    errors::{AgentDeliveryOutcome, AgentIntegrationErrorCode},
    terminals::{ExecutionTerminalService, TerminalAttachRequest, TerminalAuthority, TerminalPeer},
};
use garcon_js::Number;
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
