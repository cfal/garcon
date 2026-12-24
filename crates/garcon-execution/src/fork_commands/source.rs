use garcon_contract::{
    chat_command_contracts::ForkSourceExpectation, chat_modes::PermissionMode,
    execution_defaults::is_permission_mode_supported,
};

use super::*;
use crate::fork_chat::ForkChildBinding;

pub(super) fn stale() -> DomainError {
    DomainError::new(
        ErrorCode::STALE_TRANSCRIPT_VIEW,
        "The fork source changed. Refresh the chat and review its settings before retrying.",
        409,
        false,
    )
}

pub(super) fn check_permission(
    agent: &str,
    mode: PermissionMode,
    supported: &[PermissionMode],
) -> Result<(), DomainError> {
    if !is_permission_mode_supported(mode, supported) {
        return Err(DomainError::new(
            ErrorCode::VALIDATION_FAILED,
            format!(
                "Permission mode {} is not supported by {agent}",
                mode.as_str()
            ),
            422,
            false,
        ));
    }
    Ok(())
}

pub(super) fn check_request(
    input: &ForkRunCommandRequest,
    origin: ForkRunOrigin,
) -> Result<(), DomainError> {
    if origin == ForkRunOrigin::Browser && input.expected_source.is_none() {
        return Err(DomainError::new(
            ErrorCode::VALIDATION_FAILED,
            "Browser fork runs require expectedSource",
            400,
            false,
        ));
    }
    if input.expected_source.is_some()
        && (input.permission_mode.is_some()
            || input.thinking_mode.is_some()
            || input.agent_settings.is_some()
            || input.model.is_some()
            || !input.routing.api_provider_id.is_absent()
            || !input.routing.model_endpoint_id.is_absent()
            || !input.routing.model_protocol.is_absent())
    {
        return Err(DomainError::new(
            ErrorCode::VALIDATION_FAILED,
            "expectedSource cannot be combined with execution overrides",
            400,
            false,
        ));
    }
    Ok(())
}

pub(super) fn check_settings(
    expected: &ForkSourceExpectation,
    source: &ChatRegistryEntry,
) -> Result<(), DomainError> {
    if expected.agent_ownership_epoch != source.agent_ownership_epoch {
        return Err(stale());
    }
    check_execution_settings(expected, source)
}

fn check_execution_settings(
    expected: &ForkSourceExpectation,
    source: &ChatRegistryEntry,
) -> Result<(), DomainError> {
    if expected.agent_id != source.agent_id
        || expected.executor_id != effective_executor_id(source.executor_id.as_deref())
        || expected.project_path != source.project_path
        || expected.permission_mode != source.permission_mode
        || expected.model != source.model
        || expected.api_provider_id.as_deref() != source.api_provider_id.as_deref()
        || expected.model_endpoint_id.as_deref() != source.model_endpoint_id.as_deref()
        || expected.model_protocol != source.model_protocol
    {
        return Err(stale());
    }
    Ok(())
}

pub(super) fn check_route(
    session: &SessionCommands,
    expected: &ForkSourceExpectation,
    source: &ChatRegistryEntry,
) -> Result<(), DomainError> {
    check_settings(expected, source)?;
    check_provider(&session.endpoints, expected, source)
}

fn check_provider(
    endpoints: &garcon_stores::api_providers::endpoint_resolver::ApiProviderEndpointResolver,
    expected: &ForkSourceExpectation,
    source: &ChatRegistryEntry,
) -> Result<(), DomainError> {
    let route = endpoints
        .resolve_selection(RunAgentTurnOptions::default().model_selection(source))
        .map_err(|_| stale())?;
    let revision = route
        .endpoint
        .as_ref()
        .and_then(|value| value.credential.as_ref())
        .map(|value| value.revision);
    if route.api_provider_id != expected.api_provider_id
        || route.endpoint_id != expected.model_endpoint_id
        || route.protocol != expected.model_protocol
        || revision != expected.provider_revision
        || revision.is_some() != expected.api_provider_id.is_some()
    {
        return Err(stale());
    }
    Ok(())
}

pub(super) fn check_view(expected: &ForkSourceExpectation, view: &str) -> Result<(), DomainError> {
    if expected.transcript_view_id != view {
        return Err(stale());
    }
    Ok(())
}

fn stale_project() -> DomainError {
    DomainError::new(
        ErrorCode::STALE_CHAT_OWNERSHIP,
        "The fork project changed. Refresh before continuing.",
        409,
        false,
    )
}

impl ForkCommands {
    pub(super) async fn guard_source(
        &self,
        expected: ForkSourceExpectation,
        selection: &ForkSelection,
        authority: Option<AssertAuthority>,
    ) -> ExecutionOperationResult<AssertAuthority> {
        let session = self.session.clone();
        let id = selection.source_chat_id.clone();
        let key = session.transcripts.capture_chat_key(&id)?;
        let pin = session
            .transcripts
            .probe_existing_pinned(&key)
            .await?
            .ok_or_else(stale)?;
        let ownership = self.fork.ownership.clone();
        let snapshot = selection.source.clone();
        let check: AssertAuthority = Rc::new(move || {
            if let Some(check) = &authority {
                check()?;
            }
            let current = session.support.chats.get_chat(&id).ok_or_else(stale)?;
            let view = session
                .transcripts
                .current_view_for_pin(&key, &pin)
                .map_err(|_| stale())?
                .ok_or_else(stale)?;
            check_view(&expected, view.view_id.as_str())?;
            check_route(&session, &expected, &current)?;
            let integration = session
                .directory
                .get(&current.agent_id, current.executor_id.as_deref())
                .ok_or_else(stale)?;
            check_permission(
                &current.agent_id,
                current.permission_mode,
                &integration.descriptor.supported_permission_modes,
            )?;
            if ownership.has_pending(&id)
                || current.agent_session_id != snapshot.agent_session_id
                || current.agent_settings_by_id != snapshot.agent_settings_by_id
                || current.script_permissions != snapshot.script_permissions
                || current.chat_script_permissions != snapshot.chat_script_permissions
                || normalize_supported_thinking_mode(
                    &json!(current.thinking_mode),
                    &integration.descriptor.supported_thinking_modes,
                ) != snapshot.thinking_mode
            {
                return Err(stale());
            }
            Ok(())
        });
        check()?;
        Ok(check)
    }
}

#[derive(Clone)]
pub struct ForkDispatchFence {
    project_path: String,
    binding: Rc<std::cell::OnceCell<ForkChildBinding>>,
    validate: Rc<ValidateChild>,
}

type ValidateChild = dyn Fn(&ForkChildBinding) -> Result<(), DomainError>;

impl std::fmt::Debug for ForkDispatchFence {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ForkDispatchFence")
            .finish_non_exhaustive()
    }
}

impl PartialEq for ForkDispatchFence {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.binding, &other.binding)
    }
}

impl ForkDispatchFence {
    pub(super) fn new(
        commands: &ForkCommands,
        selection: &ForkSelection,
        expected: ForkSourceExpectation,
    ) -> Self {
        let endpoints = commands.session.endpoints.clone();
        let directory = commands.session.directory.clone();
        Self::for_child(
            &commands.fork,
            selection.source_chat_id.clone(),
            selection.target_chat_id.clone(),
            selection.source.clone(),
            expected,
            move |expected, child| {
                check_provider(&endpoints, expected, child)?;
                let integration = directory
                    .get(&child.agent_id, child.executor_id.as_deref())
                    .ok_or_else(stale)?;
                check_permission(
                    &child.agent_id,
                    child.permission_mode,
                    &integration.descriptor.supported_permission_modes,
                )
            },
        )
    }

    pub(crate) fn for_child(
        fork: &ForkChatService,
        source_id: ChatId,
        target: ChatId,
        snapshot: ChatRegistryEntry,
        expected: ForkSourceExpectation,
        validate_route: impl Fn(&ForkSourceExpectation, &ChatRegistryEntry) -> Result<(), DomainError>
        + 'static,
    ) -> Self {
        let registry = fork.registry.clone();
        let ownership = fork.ownership.clone();
        Self {
            project_path: expected.project_path.clone(),
            binding: Rc::default(),
            validate: Rc::new(move |binding| {
                let child = registry.get_chat(&target).ok_or_else(stale)?;
                if ownership.has_pending(&target) {
                    return Err(stale());
                }
                check_child(binding, &source_id, &snapshot, &expected, &child)?;
                validate_route(&expected, &child)
            }),
        }
    }

    pub(super) fn expected_project_path(&self) -> &str {
        &self.project_path
    }

    pub(crate) fn check_project(&self, project: &str) -> Result<(), DomainError> {
        if project != self.project_path {
            return Err(stale_project());
        }
        self.check()
    }

    pub(crate) fn bind(&self, binding: ForkChildBinding) -> Result<(), DomainError> {
        self.binding.set(binding).map_err(|_| stale())
    }

    pub(crate) fn check(&self) -> Result<(), DomainError> {
        (self.validate)(self.binding.get().ok_or_else(stale)?)
    }
}

pub(super) fn check_registered_child(
    prepared: &ForkPreparationState,
    source_id: &ChatId,
    expected: &ForkSourceExpectation,
    child: &ChatRegistryEntry,
) -> Result<(), DomainError> {
    if prepared.phase != ForkPreparationPhase::Created
        || prepared.source_chat_id != source_id.as_str()
        || prepared.child_ownership_epoch.as_deref() != Some(child.agent_ownership_epoch.as_str())
        || prepared.native_cleanup.is_absent()
    {
        return Err(stale());
    }
    let session = prepared
        .native_cleanup
        .as_option()
        .map(|cleanup| &cleanup.session);
    if session.map(|session| session.agent_session_id.as_str()) != child.agent_session_id.as_deref()
        || session.and_then(|session| session.native_session.as_ref())
            != child.native_session.as_ref()
    {
        return Err(stale());
    }
    check_lineage(source_id, expected, child)?;
    check_execution_settings(expected, child)
}

fn check_lineage(
    source_id: &ChatId,
    expected: &ForkSourceExpectation,
    child: &ChatRegistryEntry,
) -> Result<(), DomainError> {
    if child.lineage.as_ref().is_none_or(|lineage| {
        &lineage.source_chat_id != source_id
            || lineage.transcript_view_id != expected.transcript_view_id
            || lineage.kind != garcon_contract::chat_parentage::ChatLineageKind::Fork
    }) {
        return Err(stale());
    }
    Ok(())
}

fn check_child(
    binding: &ForkChildBinding,
    source_id: &ChatId,
    snapshot: &ChatRegistryEntry,
    expected: &ForkSourceExpectation,
    child: &ChatRegistryEntry,
) -> Result<(), DomainError> {
    check_execution_settings(expected, child)?;
    check_lineage(source_id, expected, child)?;
    if !binding.matches(child)
        || child.thinking_mode != snapshot.thinking_mode
        || child.agent_settings_by_id != snapshot.agent_settings_by_id
        || child.script_permissions != snapshot.script_permissions
        || child.chat_script_permissions != snapshot.chat_script_permissions
    {
        return Err(stale());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn child_fence_rejects_a_changed_chat_script_choice() {
        let source_id = ChatId::parse_str("1783725900000000").unwrap();
        let mut snapshot = garcon_chats::store::NewChatRegistryEntry::new(
            ChatId::parse_str("1783725900000001").unwrap(),
            "synthetic".into(),
            "synthetic-model".into(),
            "/project".into(),
            garcon_contract::preambles::ChatPreambleSelection {
                revision: 0,
                ordered_preamble_ids: vec![],
            },
        )
        .entry;
        snapshot.lineage = Some(garcon_contract::chat_parentage::ChatLineage {
            source_chat_id: source_id.clone(),
            kind: garcon_contract::chat_parentage::ChatLineageKind::Fork,
            transcript_view_id: "source-view".into(),
            ordinal: 1,
        });
        let expected = ForkSourceExpectation {
            agent_id: snapshot.agent_id.clone(),
            agent_ownership_epoch: snapshot.agent_ownership_epoch.clone(),
            transcript_view_id: "source-view".into(),
            executor_id: "local".into(),
            project_path: snapshot.project_path.clone(),
            permission_mode: snapshot.permission_mode,
            model: snapshot.model.clone(),
            api_provider_id: None,
            model_endpoint_id: None,
            model_protocol: None,
            provider_revision: None,
        };
        let child = snapshot.clone();
        let binding = ForkChildBinding::capture(&child);
        check_child(&binding, &source_id, &snapshot, &expected, &child).unwrap();
        let mut restricted = child;
        restricted.chat_script_permissions =
            garcon_contract::script_permissions::ScriptPermissions::OFF;
        assert_eq!(
            check_child(&binding, &source_id, &snapshot, &expected, &restricted)
                .unwrap_err()
                .code,
            ErrorCode::STALE_TRANSCRIPT_VIEW
        );
    }
}
