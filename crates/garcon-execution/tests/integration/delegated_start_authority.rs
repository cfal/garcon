use std::rc::Rc;

use garcon_chats::{registry_contracts::ChatRegistryEntry, store::NewChatRegistryEntry};
use garcon_contract::{
    agent_settings::create_empty_agent_settings,
    chat_id::ChatId,
    chat_modes::{PermissionMode, ThinkingMode},
    executors::AgentExecutionTarget,
    preambles::ChatPreambleSelection,
    start_selection::{ResolvedModelSelection, ResolvedStartSelection},
};
use garcon_execution::agent_start_selection_service::{
    DelegatedAuthority, delegated_script_provider_mode_allowed,
};
use garcon_interface::{integration::AgentIntegration, resources::ExecutorResult};
use garcon_js::OptionalNullable;
use garcon_remote_client::directory::{AgentDirectory, ExecutionIntegrationDirectory};

use crate::adoption_adapters::fixture_integration;

const PARENT: &str = "1000000000000001";
const REMOTE: &str = "22222222-2222-4222-8222-222222222222";

struct Directory(Vec<Rc<AgentIntegration>>);

impl Directory {
    fn integration(id: &str) -> Rc<AgentIntegration> {
        let mut integration = Rc::into_inner(fixture_integration(None, None)).unwrap();
        integration.descriptor.id = id.into();
        integration.descriptor.supported_permission_modes =
            vec![PermissionMode::Default, PermissionMode::BypassPermissions];
        Rc::new(integration)
    }
}

impl ExecutionIntegrationDirectory for Directory {
    fn require_integration(
        &self,
        target: &AgentExecutionTarget,
    ) -> ExecutorResult<Rc<AgentIntegration>> {
        self.known_integration(target)
            .ok_or_else(|| format!("No synthetic integration for {}", target.agent_id).into())
    }
    fn known_integration(&self, target: &AgentExecutionTarget) -> Option<Rc<AgentIntegration>> {
        self.0
            .iter()
            .find(|integration| integration.descriptor.id == target.agent_id)
            .cloned()
    }
    fn integrations_for(&self, _: &str) -> ExecutorResult<Vec<Rc<AgentIntegration>>> {
        Ok(self.0.clone())
    }
    fn is_ready(&self, _: &str) -> bool {
        true
    }
}

fn parent(executor: Option<&str>, mode: PermissionMode) -> ChatRegistryEntry {
    let mut entry = NewChatRegistryEntry::new(
        ChatId::parse_str(PARENT).unwrap(),
        "parent".into(),
        "native".into(),
        "/synthetic/project".into(),
        ChatPreambleSelection {
            revision: 0,
            ordered_preamble_ids: vec![],
        },
    )
    .entry;
    entry.executor_id = executor.map_or(OptionalNullable::ABSENT, |id| {
        OptionalNullable::some(id.into())
    });
    entry.permission_mode = mode;
    entry
}

fn child(mode: PermissionMode) -> ResolvedStartSelection {
    ResolvedStartSelection {
        model_selection: ResolvedModelSelection {
            model: "native".into(),
            api_provider_id: None,
            model_endpoint_id: None,
            model_protocol: None,
        },
        permission_mode: mode,
        thinking_mode: ThinkingMode::None,
        agent_settings: create_empty_agent_settings("child"),
    }
}

#[test]
fn an_unrestricted_parent_is_rechecked_against_the_live_entry_and_its_own_executor() {
    let directory = AgentDirectory::new(Rc::new(Directory(vec![
        Directory::integration("parent"),
        Directory::integration("child"),
    ])));
    let allowed = |parent: &ChatRegistryEntry, executor: &str| {
        delegated_script_provider_mode_allowed(
            &directory,
            parent,
            "child",
            executor,
            &child(PermissionMode::BypassPermissions),
            DelegatedAuthority::UnrestrictedParent,
        )
    };
    let local = parent(None, PermissionMode::BypassPermissions);
    let remote = parent(Some(REMOTE), PermissionMode::BypassPermissions);
    assert!(allowed(&local, "local"));
    assert!(allowed(&remote, REMOTE));
    assert!(!allowed(&local, REMOTE));
    assert!(!allowed(&remote, "local"));
    for mode in [
        PermissionMode::Plan,
        PermissionMode::Default,
        PermissionMode::AcceptEdits,
        PermissionMode::ManualBypass,
    ] {
        assert!(!allowed(&parent(None, mode), "local"));
    }
}
