use std::rc::Rc;

use garcon_chats::{registry_contracts::ChatRegistryEntry, store::NewChatRegistryEntry};
use garcon_contract::{
    agent_settings::create_empty_agent_settings,
    agents::DIRECT_OPENAI_CHAT_COMPLETIONS_COMPATIBLE_AGENT_ID as CHAT_COMPLETIONS,
    api_providers::ApiProtocol,
    chat_id::ChatId,
    chat_modes::{PERMISSION_MODE_VALUES, PermissionMode, ThinkingMode},
    executors::AgentExecutionTarget,
    preambles::ChatPreambleSelection,
    start_selection::{ResolvedModelSelection, ResolvedStartSelection},
    trimmed_string::NonEmptyTrimmedString,
};
use garcon_execution::agent_start_selection_service::{
    DelegatedAuthority, delegated_script_provider_mode_allowed,
};
use garcon_interface::{
    integration::AgentIntegration, resources::ExecutorResult, services::AgentLiteralExecution,
};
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
        integration.descriptor.supported_permission_modes = PERMISSION_MODE_VALUES.to_vec();
        integration.descriptor.supported_endpoint_protocols = vec![ApiProtocol::AnthropicMessages];
        if id == "literal" {
            integration.literal_execution = Some(AgentLiteralExecution {
                selection_label: "Synthetic".into(),
                input_format_by_model: serde_json::json!({}).into(),
                command_models: vec![],
            });
        }
        if id == "default_only" {
            integration.descriptor.supported_permission_modes = vec![PermissionMode::Default];
        }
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

fn parent(agent_id: &str, executor: Option<&str>, mode: PermissionMode) -> ChatRegistryEntry {
    let mut entry = NewChatRegistryEntry::new(
        ChatId::parse_str(PARENT).unwrap(),
        agent_id.into(),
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

fn target(agent_id: &str, mode: PermissionMode) -> ResolvedStartSelection {
    ResolvedStartSelection {
        model_selection: ResolvedModelSelection {
            model: "native".into(),
            api_provider_id: None,
            model_endpoint_id: None,
            model_protocol: None,
        },
        permission_mode: mode,
        thinking_mode: ThinkingMode::None,
        agent_settings: create_empty_agent_settings(agent_id),
    }
}

#[test]
fn unrestricted_parent_rechecks_executor_routes_modes_and_integration_capabilities() {
    use PermissionMode::{BypassPermissions, Default};
    let directory = AgentDirectory::new(Rc::new(Directory(
        [
            "parent",
            "child",
            CHAT_COMPLETIONS,
            "literal",
            "default_only",
        ]
        .map(Directory::integration)
        .to_vec(),
    )));
    let allowed = |source: &ChatRegistryEntry,
                   agent_id: &str,
                   executor: &str,
                   selection: &ResolvedStartSelection| {
        delegated_script_provider_mode_allowed(
            &directory,
            source,
            agent_id,
            executor,
            selection,
            DelegatedAuthority::UnrestrictedParent,
        )
    };
    let local = parent("parent", None, BypassPermissions);
    let remote = parent("parent", Some(REMOTE), BypassPermissions);
    assert!(allowed(
        &local,
        "child",
        "local",
        &target("child", BypassPermissions)
    ));
    assert!(allowed(
        &remote,
        "child",
        REMOTE,
        &target("child", BypassPermissions)
    ));
    assert!(!allowed(
        &local,
        "child",
        REMOTE,
        &target("child", BypassPermissions)
    ));
    assert!(!allowed(
        &remote,
        "child",
        "local",
        &target("child", BypassPermissions)
    ));
    for &from in PERMISSION_MODE_VALUES {
        for &to in PERMISSION_MODE_VALUES {
            assert_eq!(
                allowed(
                    &parent("parent", None, from),
                    "child",
                    "local",
                    &target("child", to)
                ),
                from == BypassPermissions,
                "{from:?} -> {to:?}"
            );
        }
    }
    assert!(!allowed(
        &local,
        "parent",
        "local",
        &target("parent", BypassPermissions)
    ));
    assert!(!allowed(
        &parent(CHAT_COMPLETIONS, None, BypassPermissions),
        "child",
        "local",
        &target("child", BypassPermissions)
    ));
    assert!(!allowed(
        &parent("literal", None, BypassPermissions),
        "child",
        "local",
        &target("child", BypassPermissions)
    ));
    assert!(!allowed(
        &local,
        "literal",
        "local",
        &target("literal", BypassPermissions)
    ));
    assert!(!allowed(
        &local,
        "default_only",
        "local",
        &target("default_only", BypassPermissions)
    ));
    assert!(allowed(
        &local,
        "default_only",
        "local",
        &target("default_only", Default)
    ));
    assert!(!allowed(
        &parent("default_only", None, BypassPermissions),
        "child",
        "local",
        &target("child", BypassPermissions)
    ));
    let mut routed_parent = local.clone();
    routed_parent.api_provider_id = NonEmptyTrimmedString::new("synthetic-provider");
    routed_parent.model_endpoint_id = NonEmptyTrimmedString::new("synthetic-endpoint");
    routed_parent.model_protocol = Some(ApiProtocol::AnthropicMessages);
    let mut routed_child = target("child", BypassPermissions);
    routed_child.model_selection.api_provider_id = Some("synthetic-provider".into());
    routed_child.model_selection.model_endpoint_id = Some("synthetic-endpoint".into());
    routed_child.model_selection.model_protocol = Some(ApiProtocol::AnthropicMessages);
    assert!(allowed(&routed_parent, "child", "local", &routed_child));
    let mut empty_parent_model = local.clone();
    empty_parent_model.model = String::new();
    assert!(!allowed(
        &empty_parent_model,
        "child",
        "local",
        &target("child", BypassPermissions)
    ));
    let mut empty_child_model = target("child", BypassPermissions);
    empty_child_model.model_selection.model = String::new();
    assert!(!allowed(&local, "child", "local", &empty_child_model));
}
