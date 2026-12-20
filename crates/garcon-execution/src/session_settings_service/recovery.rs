use std::{
    cell::RefCell,
    collections::HashMap,
    error::Error,
    rc::{Rc, Weak},
};

use garcon_chats::{
    registry_contracts::ChatRegistryEntry,
    store::{ChatIncarnationToken, ChatMutationDurability, ChatRegistry},
};
use garcon_contract::{
    chat_modes::PermissionMode, error_codes::ErrorCode, executors::effective_executor_id,
    permission_review::PermissionDestination,
};
use garcon_interface::{
    domain_error::DomainError,
    execution::{AgentSessionConfiguration, AgentSessionConfigurationUpdates},
    resources::AgentResourceScope,
};

use super::{SettingsChatRegistry, SettingsIntegration};
use crate::{permission_review::from_chat, types::ExecutionOperationResult};

#[derive(Default)]
pub struct SessionSettingsRecovery {
    pending: RefCell<HashMap<String, Rc<PendingSettings>>>,
}

struct ProviderBinding {
    scope: AgentResourceScope,
    facet: Weak<dyn AgentSessionConfigurationUpdates>,
}

pub(super) struct PendingSettings {
    incarnation: Option<ChatIncarnationToken>,
    epoch: String,
    session: Option<String>,
    pub source: PermissionDestination,
    pub previous: Option<AgentSessionConfiguration>,
    provider: Option<ProviderBinding>,
    attempted: Option<AgentSessionConfiguration>,
}

impl PendingSettings {
    pub(super) fn previous_for(
        &self,
        configuration: &AgentSessionConfiguration,
    ) -> Option<AgentSessionConfiguration> {
        let mut prior = self.previous.clone()?;
        if let Some(attempted) = &self.attempted {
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
        if provider.scope.executor_id != current.scope.executor_id
            || provider.scope.integration_id != current.scope.integration_id
            || current.scope.instance_id.is_empty()
        {
            return Err(refresh_required());
        }
        if provider.scope.instance_id != current.scope.instance_id {
            return Ok(true);
        }
        if !current
            .session_configuration
            .as_ref()
            .is_some_and(|facet| provider.facet.ptr_eq(&Rc::downgrade(facet)))
        {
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
    DomainError::new(ErrorCode::SESSION_BUSY, "Provider settings may differ from saved settings. Confirm the permission mode before continuing.", 409, false).into()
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
        source: PermissionDestination,
        live: Option<(&SettingsIntegration, &AgentSessionConfiguration)>,
        attempted: Option<AgentSessionConfiguration>,
    ) {
        self.pending.borrow_mut().insert(
            chat_id.into(),
            Rc::new(PendingSettings {
                incarnation,
                epoch: entry.agent_ownership_epoch.clone(),
                session: entry.agent_session_id.clone(),
                source,
                provider: live.and_then(|(integration, _)| {
                    integration
                        .session_configuration
                        .as_ref()
                        .map(|provider| ProviderBinding {
                            scope: integration.scope.clone(),
                            facet: Rc::downgrade(provider),
                        })
                }),
                previous: live.map(|(_, configuration)| configuration.clone()),
                attempted,
            }),
        );
    }
}
