use std::{cell::OnceCell, rc::Rc};

use garcon_chats::registry_contracts::ChatRegistryEntry;
use garcon_contract::{
    chat_modes::PermissionMode,
    error_codes::ErrorCode,
    execution_defaults::is_permission_mode_supported,
    permission_review::{PermissionConfirmation, PermissionDestination},
};
use garcon_interface::domain_error::DomainError;
use garcon_stores::api_providers::endpoint_resolver::{
    ApiProviderEndpointResolver, ResolvedModelSelection,
};

use super::SessionCommands;
use crate::{
    session_settings_service::{SelectionChange, selection_confirmation},
    session_types::RunAgentTurnOptions,
    types::ExecutionOperationResult,
};

#[derive(Clone)]
pub struct RunDispatchFence(Rc<RunApproval>);

enum RunApproval {
    Reviewed(ReviewedRun),
    Continuation {
        expected: Continuation,
        check: Box<ContinuationCheck>,
    },
}

type ContinuationCheck = dyn Fn(&Continuation) -> Result<(), DomainError>;

#[derive(PartialEq)]
pub(crate) struct Continuation {
    pub(crate) chat_id: String,
    pub(crate) request_id: String,
    pub(crate) agent_ownership_epoch: String,
    pub(crate) source: PermissionDestination,
    pub(crate) target_api_provider_id: Option<String>,
    pub(crate) target_model_endpoint_id: Option<String>,
    pub(crate) target_provider_revision: Option<i64>,
    pub(crate) target_permission_mode: PermissionMode,
}

fn stored_revision(endpoints: &ApiProviderEndpointResolver, id: Option<&str>) -> Option<i64> {
    id.filter(|id| !id.is_empty())
        .and_then(|id| endpoints.stored_provider_revision(id))
}

fn provider_revision(selection: &ResolvedModelSelection) -> Option<i64> {
    selection
        .endpoint
        .as_ref()?
        .credential
        .as_ref()
        .map(|credential| credential.revision)
}

impl Continuation {
    fn capture(
        endpoints: &ApiProviderEndpointResolver,
        chat_id: &str,
        request: &str,
        chat: &ChatRegistryEntry,
        options: &RunAgentTurnOptions,
    ) -> Self {
        let selection = options.model_selection(chat);
        Self {
            chat_id: chat_id.into(),
            request_id: request.into(),
            agent_ownership_epoch: chat.agent_ownership_epoch.clone(),
            source: crate::permission_review::from_chat(
                chat,
                stored_revision(endpoints, chat.api_provider_id.as_deref()),
            ),
            target_api_provider_id: selection
                .api_provider_id
                .filter(|id| !id.is_empty())
                .map(str::to_owned),
            target_model_endpoint_id: selection
                .model_endpoint_id
                .filter(|id| !id.is_empty())
                .map(str::to_owned),
            target_provider_revision: stored_revision(endpoints, selection.api_provider_id),
            target_permission_mode: options.permission_mode.unwrap_or(chat.permission_mode),
        }
    }
}

struct ReviewedRun {
    epoch: OnceCell<String>,
    approved: PermissionConfirmation,
    current: Box<dyn Fn() -> ExecutionOperationResult<PermissionConfirmation>>,
}

impl std::fmt::Debug for RunDispatchFence {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("RunDispatchFence")
            .finish_non_exhaustive()
    }
}

impl PartialEq for RunDispatchFence {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
}

fn stale() -> DomainError {
    DomainError::new(
        ErrorCode::STALE_CHAT_OWNERSHIP,
        "Run permissions or destination changed. Refresh the chat before retrying.",
        409,
        false,
    )
}

pub(super) fn resolve_run(
    endpoints: &ApiProviderEndpointResolver,
    chat_id: &str,
    chat: &ChatRegistryEntry,
    options: &RunAgentTurnOptions,
    request: &str,
) -> ExecutionOperationResult<PermissionConfirmation> {
    let (previous, next) = crate::runtime_router::resolve_run_selection(endpoints, chat, options)?;
    Ok(selection_confirmation(
        chat_id,
        chat,
        &previous,
        &next,
        options.permission_mode.unwrap_or(chat.permission_mode),
        SelectionChange::Run(request),
    ))
}

impl RunDispatchFence {
    pub(crate) fn direct(
        approved: PermissionConfirmation,
        current: impl Fn() -> ExecutionOperationResult<PermissionConfirmation> + 'static,
    ) -> Self {
        let epoch = OnceCell::from(approved.agent_ownership_epoch.clone());
        Self(Rc::new(RunApproval::Reviewed(ReviewedRun {
            epoch,
            approved,
            current: Box::new(current),
        })))
    }

    pub(crate) fn handoff(
        mut approved: PermissionConfirmation,
        current: impl Fn() -> ExecutionOperationResult<PermissionConfirmation> + 'static,
    ) -> Self {
        approved.source = approved.target.clone();
        Self(Rc::new(RunApproval::Reviewed(ReviewedRun {
            epoch: OnceCell::new(),
            approved,
            current: Box::new(current),
        })))
    }

    pub(crate) fn continuation(
        expected: Continuation,
        check: impl Fn(&Continuation) -> Result<(), DomainError> + 'static,
    ) -> Self {
        Self(Rc::new(RunApproval::Continuation {
            expected,
            check: Box::new(check),
        }))
    }

    pub(crate) fn bind_epoch(&self, epoch: &str) {
        if let RunApproval::Reviewed(run) = self.0.as_ref() {
            run.epoch.get_or_init(|| epoch.to_owned());
        }
    }

    pub(crate) fn check_project(&self, project: &str) -> Result<(), DomainError> {
        let expected_path = match self.0.as_ref() {
            RunApproval::Reviewed(run) => &run.approved.target.project_path,
            RunApproval::Continuation { expected, .. } => &expected.source.project_path,
        };
        if project != expected_path {
            return Err(stale());
        }
        self.check()
    }

    pub(crate) fn check_mode(&self, mode: PermissionMode) -> Result<(), DomainError> {
        let expected_mode = match self.0.as_ref() {
            RunApproval::Reviewed(run) => run.approved.target.permission_mode,
            RunApproval::Continuation { expected, .. } => expected.target_permission_mode,
        };
        if mode != expected_mode {
            return Err(stale());
        }
        Ok(())
    }

    pub(crate) fn check(&self) -> Result<(), DomainError> {
        match self.0.as_ref() {
            RunApproval::Reviewed(run) => run.compare(&(run.current)().map_err(|_| stale())?),
            RunApproval::Continuation { expected, check } => check(expected),
        }
    }

    pub(crate) fn check_launch(
        &self,
        chat_id: &str,
        chat: &ChatRegistryEntry,
        options: &RunAgentTurnOptions,
        previous: &ResolvedModelSelection,
        next: &ResolvedModelSelection,
    ) -> Result<(), DomainError> {
        match self.0.as_ref() {
            RunApproval::Continuation { expected, .. } => {
                if options.client_request_id.as_deref() != Some(expected.request_id.as_str())
                    || chat_id != expected.chat_id
                    || chat.agent_ownership_epoch != expected.agent_ownership_epoch
                    || crate::permission_review::from_chat(chat, provider_revision(previous))
                        != expected.source
                    || next.api_provider_id != expected.target_api_provider_id
                    || next.endpoint_id != expected.target_model_endpoint_id
                    || provider_revision(next) != expected.target_provider_revision
                    || options.permission_mode.unwrap_or(chat.permission_mode)
                        != expected.target_permission_mode
                {
                    return Err(stale());
                }
                self.check()
            }
            RunApproval::Reviewed(run) => run.compare(&selection_confirmation(
                chat_id,
                chat,
                previous,
                next,
                options.permission_mode.unwrap_or(chat.permission_mode),
                SelectionChange::Run(options.client_request_id.as_deref().ok_or_else(stale)?),
            )),
        }
    }
}

impl ReviewedRun {
    fn compare(&self, actual: &PermissionConfirmation) -> Result<(), DomainError> {
        if self.epoch.get() != Some(&actual.agent_ownership_epoch)
            || self.approved.chat_id != actual.chat_id
            || self.approved.request_id != actual.request_id
            || self.approved.source != actual.source
            || self.approved.target != actual.target
        {
            return Err(stale());
        }
        Ok(())
    }
}

impl SessionCommands {
    pub(super) fn continuation_run_fence(
        &self,
        chat_id: &str,
        chat: &ChatRegistryEntry,
        request: &str,
        options: RunAgentTurnOptions,
    ) -> RunDispatchFence {
        let chats = self.support.chats.clone();
        let directory = self.directory.clone();
        let endpoints = self.endpoints.clone();
        let expected = Continuation::capture(&endpoints, chat_id, request, chat, &options);
        RunDispatchFence::continuation(expected, move |expected| {
            let current = chats.get_chat(&expected.chat_id).ok_or_else(stale)?;
            if Continuation::capture(
                &endpoints,
                &expected.chat_id,
                &expected.request_id,
                &current,
                &options,
            ) != *expected
            {
                return Err(stale());
            }
            if let Some(integration) =
                directory.get(&current.agent_id, current.executor_id.as_deref())
                && !is_permission_mode_supported(
                    expected.target_permission_mode,
                    &integration.descriptor.supported_permission_modes,
                )
            {
                return Err(stale());
            }
            Ok(())
        })
    }

    pub(crate) fn live_run_selection(
        &self,
        chat_id: String,
        request: String,
        options: RunAgentTurnOptions,
    ) -> impl Fn() -> ExecutionOperationResult<PermissionConfirmation> + use<> {
        let chats = self.support.chats.clone();
        let directory = self.directory.clone();
        let endpoints = self.endpoints.clone();
        move || {
            let chat = chats.get_chat(&chat_id).ok_or_else(stale)?;
            let integration = directory.require(&chat.agent_id, chat.executor_id.as_deref())?;
            let actual = resolve_run(&endpoints, &chat_id, &chat, &options, &request)?;
            if !is_permission_mode_supported(
                actual.target.permission_mode,
                &integration.descriptor.supported_permission_modes,
            ) {
                return Err(stale().into());
            }
            Ok(actual)
        }
    }
}
