use std::{cell::RefCell, collections::HashMap, error::Error, rc::Rc};

use garcon_chats::{
    registry_contracts::ChatRegistryEntry,
    store::{ChatIncarnationToken, ChatMutationDurability, ChatRegistry},
};
use garcon_contract::{
    chat_modes::PermissionMode, error_codes::ErrorCode, executors::effective_executor_id,
};
use garcon_interface::{
    domain_error::DomainError, execution::AgentSessionConfiguration, resources::AgentResourceScope,
};

use super::{SettingsChatRegistry, SettingsIntegration};
use crate::{
    selection_snapshot::{SelectionDestination, from_chat, widens},
    types::ExecutionOperationResult,
};

#[derive(Default)]
pub struct SessionSettingsRecovery {
    pending: RefCell<HashMap<String, Rc<PendingSettings>>>,
}

pub(super) struct PendingSettings {
    incarnation: Option<ChatIncarnationToken>,
    epoch: String,
    session: Option<String>,
    pub source: SelectionDestination,
    pub previous: Option<AgentSessionConfiguration>,
    provider: Option<AgentResourceScope>,
    attempted: Option<SettingsAttempt>,
}

pub(super) struct SettingsAttempt {
    pub configuration: AgentSessionConfiguration,
    pub destination: SelectionDestination,
}

impl PendingSettings {
    pub(super) fn prior_destination(&self) -> &SelectionDestination {
        self.attempted
            .as_ref()
            .map(|attempt| &attempt.destination)
            .filter(|destination| widens(destination, &self.source))
            .unwrap_or(&self.source)
    }

    pub(super) fn holds_only(&self, mode: PermissionMode) -> bool {
        self.source.permission_mode == mode
            && self
                .previous
                .as_ref()
                .is_none_or(|prior| prior.permission_mode == mode)
            && self
                .attempted
                .as_ref()
                .is_none_or(|attempt| attempt.configuration.permission_mode == mode)
    }

    pub(super) fn previous_for(
        &self,
        configuration: &AgentSessionConfiguration,
    ) -> Option<AgentSessionConfiguration> {
        let mut prior = self.previous.clone()?;
        if let Some(attempt) = &self.attempted {
            let attempted = &attempt.configuration;
            if prior.permission_mode == configuration.permission_mode {
                prior.permission_mode = attempted.permission_mode;
            }
            if prior.model == configuration.model
                && prior.thinking_mode == configuration.thinking_mode
            {
                prior.model.clone_from(&attempted.model);
                prior.thinking_mode = attempted.thinking_mode;
            }
            if prior.settings == configuration.settings {
                prior.settings.clone_from(&attempted.settings);
            }
            if prior.endpoint == configuration.endpoint {
                prior.endpoint.clone_from(&attempted.endpoint);
            }
        }
        Some(prior)
    }

    pub(super) fn provider_replaced(
        &self,
        current: &SettingsIntegration,
    ) -> ExecutionOperationResult<bool> {
        let Some(provider) = &self.provider else {
            return Ok(false);
        };
        if provider.executor_id != current.scope.executor_id
            || provider.integration_id != current.scope.integration_id
            || provider.instance_id.is_empty()
            || current.scope.instance_id.is_empty()
        {
            return Err(refresh_required());
        }
        if provider.instance_id != current.scope.instance_id {
            return Ok(true);
        }
        if current.session_configuration.is_none() {
            return Err(refresh_required());
        }
        Ok(false)
    }

    fn matches(&self, entry: &ChatRegistryEntry) -> bool {
        self.epoch == entry.agent_ownership_epoch
            && self.session == entry.agent_session_id
            && self.source.agent_id == entry.agent_id
            && self.source.executor_id == effective_executor_id(entry.executor_id.as_deref())
    }
}

pub(super) fn refresh_required() -> Box<dyn Error> {
    DomainError::new(ErrorCode::SESSION_BUSY, "Provider settings may differ from saved settings. Re-select the permission mode before continuing.", 409, false).into()
}

pub(super) fn mode_selection_required() -> Box<dyn Error> {
    DomainError::new(ErrorCode::SETTINGS_RECOVERY_REQUIRED, "Provider settings may differ from saved settings. Select a permission mode to apply the requested model.", 409, false).into()
}

impl SessionSettingsRecovery {
    pub fn clear(&self, chat_id: &str) {
        self.pending.borrow_mut().remove(chat_id);
    }

    pub fn assert_dispatch_current(
        &self,
        chat_id: &str,
        registry: &ChatRegistry,
    ) -> ExecutionOperationResult<()> {
        self.assert_registry_current(chat_id, registry)?;
        if registry.chat_mutation_durability(chat_id) == ChatMutationDurability::Unknown {
            return Err(DomainError::new(
                ErrorCode::SESSION_BUSY,
                "Chat changes are awaiting confirmation",
                409,
                true,
            )
            .into());
        }
        Ok(())
    }

    pub fn assert_registry_current(
        &self,
        chat_id: &str,
        registry: &ChatRegistry,
    ) -> ExecutionOperationResult<()> {
        if !self.pending.borrow().contains_key(chat_id) {
            return Ok(());
        }
        if let Some(entry) = registry.get_chat(chat_id)
            && self.get(chat_id, &entry, registry).is_some()
        {
            return Err(refresh_required());
        }
        self.clear(chat_id);
        Ok(())
    }

    pub(super) fn get(
        &self,
        chat_id: &str,
        entry: &ChatRegistryEntry,
        registry: &dyn SettingsChatRegistry,
    ) -> Option<Rc<PendingSettings>> {
        let record = self.pending.borrow().get(chat_id)?.clone();
        if record.matches(entry) && record.incarnation == registry.incarnation(chat_id) {
            return Some(record);
        }
        self.clear(chat_id);
        None
    }

    pub fn require_permission_refresh(
        &self,
        chat_id: &str,
        registry: &ChatRegistry,
        entry: &ChatRegistryEntry,
        previous: PermissionMode,
    ) {
        let mut source = from_chat(entry, None);
        source.permission_mode = previous;
        self.record(
            chat_id,
            registry.chat_incarnation(chat_id),
            entry,
            source,
            None,
            None,
        );
    }

    pub(super) fn record(
        &self,
        chat_id: &str,
        incarnation: Option<ChatIncarnationToken>,
        entry: &ChatRegistryEntry,
        source: SelectionDestination,
        live: Option<(&SettingsIntegration, &AgentSessionConfiguration)>,
        attempted: Option<SettingsAttempt>,
    ) {
        self.pending.borrow_mut().insert(
            chat_id.into(),
            Rc::new(PendingSettings {
                incarnation,
                epoch: entry.agent_ownership_epoch.clone(),
                session: entry.agent_session_id.clone(),
                source,
                provider: live.map(|(integration, _)| integration.scope.clone()),
                previous: live.map(|(_, configuration)| configuration.clone()),
                attempted,
            }),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::{PendingSettings, SettingsAttempt};
    use crate::selection_snapshot::SelectionDestination;
    use PermissionMode::{AcceptEdits, BypassPermissions, Default, ManualBypass, Plan};
    use garcon_contract::{
        agent_integration::AgentSettingsEnvelope,
        chat_modes::{PermissionMode, ThinkingMode},
    };
    use garcon_interface::execution::AgentSessionConfiguration;
    use garcon_js::json::Opaque;

    fn destination(mode: PermissionMode) -> SelectionDestination {
        SelectionDestination {
            agent_id: "agent".into(),
            executor_id: "local".into(),
            project_path: "/project".into(),
            model: "model".into(),
            api_provider_id: None,
            model_endpoint_id: None,
            model_protocol: None,
            provider_revision: None,
            permission_mode: mode,
        }
    }

    fn attempt(mode: PermissionMode) -> SettingsAttempt {
        SettingsAttempt {
            configuration: AgentSessionConfiguration {
                model: "model".into(),
                permission_mode: mode,
                thinking_mode: ThinkingMode::None,
                settings: AgentSettingsEnvelope {
                    owner_id: "agent".into(),
                    schema_version: 1,
                    values: Opaque::from_value(serde_json::json!({})),
                },
                endpoint: None,
            },
            destination: destination(mode),
        }
    }

    #[test]
    fn a_record_names_the_more_restrictive_destination_as_prior_in_each_direction() {
        let record =
            |source: SelectionDestination, attempted: Option<SettingsAttempt>| PendingSettings {
                incarnation: None,
                epoch: "owner".into(),
                session: Some("native".into()),
                source,
                previous: None,
                provider: None,
                attempted,
            };
        for (from, to, restrictive) in [
            (Default, Plan, Plan),
            (AcceptEdits, Plan, Plan),
            (AcceptEdits, Default, Default),
            (ManualBypass, Plan, Plan),
            (ManualBypass, Default, Default),
            (BypassPermissions, Plan, Plan),
            (BypassPermissions, AcceptEdits, AcceptEdits),
            (BypassPermissions, ManualBypass, ManualBypass),
            (Plan, Default, Plan),
            (Plan, ManualBypass, Plan),
            (Default, AcceptEdits, Default),
            (Default, ManualBypass, Default),
            (Default, BypassPermissions, Default),
            (AcceptEdits, BypassPermissions, AcceptEdits),
            (ManualBypass, BypassPermissions, ManualBypass),
            (Default, Default, Default),
            (ManualBypass, ManualBypass, ManualBypass),
            (BypassPermissions, BypassPermissions, BypassPermissions),
        ] {
            let pending = record(destination(from), Some(attempt(to)));
            assert_eq!(
                pending.prior_destination().permission_mode,
                restrictive,
                "{from:?} to {to:?}"
            );
            assert_eq!(
                record(destination(from), None)
                    .prior_destination()
                    .permission_mode,
                from
            );
        }
        for (source_route, attempted_route) in [("provider", "other"), ("other", "provider")] {
            let source = SelectionDestination {
                api_provider_id: Some(source_route.into()),
                ..destination(ManualBypass)
            };
            let pending = record(
                source,
                Some(SettingsAttempt {
                    configuration: attempt(ManualBypass).configuration,
                    destination: SelectionDestination {
                        api_provider_id: Some(attempted_route.into()),
                        ..destination(ManualBypass)
                    },
                }),
            );
            assert_eq!(
                pending.prior_destination().api_provider_id.as_deref(),
                Some(attempted_route)
            );
        }
    }

    #[test]
    fn a_record_holds_one_mode_only_when_every_known_provider_state_uses_it() {
        let record = |source: SelectionDestination,
                      previous: Option<PermissionMode>,
                      attempted: Option<PermissionMode>| PendingSettings {
            incarnation: None,
            epoch: "owner".into(),
            session: Some("native".into()),
            source,
            previous: previous.map(attempt).map(|attempt| attempt.configuration),
            provider: None,
            attempted: attempted.map(attempt),
        };
        for mode in [Plan, Default, ManualBypass] {
            assert!(record(destination(mode), None, None).holds_only(mode));
            assert!(record(destination(mode), Some(mode), Some(mode)).holds_only(mode));
        }
        assert!(!record(destination(Default), None, None).holds_only(ManualBypass));
        for (source, previous, attempted) in [
            (Default, ManualBypass, Default),
            (Default, Default, ManualBypass),
            (ManualBypass, ManualBypass, Default),
        ] {
            let pending = record(destination(source), Some(previous), Some(attempted));
            assert!(!pending.holds_only(Default));
            assert!(!pending.holds_only(ManualBypass));
        }
    }
}
