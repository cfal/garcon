use std::cell::RefCell;

use garcon_contract::{
    chat_modes::PermissionMode,
    settings::default_execution_defaults,
    workflows::{WorkflowAction, WorkflowSchema, WorkflowSettings},
};
use serde_json::json;

use super::*;

struct FakeContext {
    permission_mode: RefCell<PermissionMode>,
    provider_revision: RefCell<i64>,
}

impl FakeContext {
    fn new() -> Self {
        Self {
            permission_mode: RefCell::new(PermissionMode::Default),
            provider_revision: RefCell::new(1),
        }
    }
}

#[async_trait(?Send)]
impl LaunchContext for FakeContext {
    fn execution_defaults(&self) -> RemoteExecutionDefaults {
        let mut global = default_execution_defaults();
        global.permission_mode = *self.permission_mode.borrow();
        RemoteExecutionDefaults {
            global,
            by_agent: Default::default(),
        }
    }

    fn executor_ready(&self, executor_id: &str) -> bool {
        executor_id == "local"
    }

    async fn catalog(&self, executor_id: &str, agent_id: &str) -> Option<Value> {
        (executor_id == "local").then(|| {
            json!({"catalog": {
                "agents": [{
                    "id": agent_id, "executionPolicy": "conversation", "selectionLabel": "Model",
                    "inputFormatByModel": {},
                    "models": [
                        {"value": "native-a", "label": "Native A", "rawModel": "native-a"},
                        {"value": "routed:remote-a", "label": "Routed", "rawModel": "remote-a",
                         "apiProviderId": "provider-a", "endpointId": "endpoint-a",
                         "protocol": "openai-compatible"}
                    ],
                    "defaultModel": "native-a",
                    "supportedPermissionModes": ["default", "bypassPermissions", "plan"],
                    "supportedThinkingModes": ["none"],
                    "supportedProtocols": ["openai-compatible"], "acceptsApiProviderEndpoints": true,
                    "requiresStrictModelDiscovery": false,
                    "supportsFork": true, "supportsForkAtMessage": true,
                    "defaultSettings": {"ownerId": agent_id, "schemaVersion": 1, "values": {}}
                }],
                "apiProviders": [{
                    "id": "provider-a", "revision": *self.provider_revision.borrow(),
                    "label": "Provider A",
                    "endpoints": [{"id": "endpoint-a", "protocol": "openai-compatible"}]
                }]
            }})
        })
    }
}

fn action(id: &str, kind: WorkflowActionKind) -> WorkflowAction {
    WorkflowAction {
        id: id.into(),
        kind,
        prompt: None,
        script: None,
        settings: WorkflowSettings::default(),
        choices: Vec::new(),
        fork_sources: Vec::new(),
        signals: BTreeMap::new(),
    }
}

fn program() -> WorkflowProgram {
    let mut routed = action("routed", WorkflowActionKind::Agent);
    routed.settings.model = Some("routed:remote-a".into());
    routed.settings.api_provider_id = Some("provider-a".into());
    WorkflowProgram {
        name: "Synthetic".into(),
        inputs: WorkflowSchema::from([
            ("topic".to_owned(), WorkflowFieldType::Text),
            ("count".to_owned(), WorkflowFieldType::Number),
        ]),
        actions: vec![
            action("write", WorkflowActionKind::Agent),
            routed,
            action("check", WorkflowActionKind::Shell),
            action("review", WorkflowActionKind::UserDecision),
        ],
    }
}

fn target() -> WorkflowTarget {
    WorkflowTarget {
        executor_id: "local".into(),
        project_path: "/projects/synthetic".into(),
        agent_id: "agent-a".into(),
    }
}

fn inputs(value: Value) -> WorkflowData {
    serde_json::from_value(value).unwrap()
}

async fn plan(
    context: &FakeContext,
    target: &WorkflowTarget,
    inputs: &WorkflowData,
    budget: u32,
) -> LaunchPlan {
    plan_launch(
        context,
        &LaunchRequest {
            program: &program(),
            bundle_digest: "sha256:bundle",
            target,
            inputs,
            budget: &WorkflowBudget {
                max_launches: budget,
            },
        },
    )
    .await
}

#[tokio::test]
async fn pins_every_effective_setting_and_the_budget_in_the_preview_digest() {
    let context = FakeContext::new();
    let four = WorkflowBudget { max_launches: 4 };
    let values = inputs(json!({"topic": "synthetic", "count": 2}));
    let base = plan(&context, &target(), &values, 4).await;
    assert!(base.is_launchable(), "{:?}", base.preview.diagnostics);
    let digest = base.preview_digest(&four);
    let reordered = inputs(json!({"count": 2, "topic": "synthetic"}));
    assert_eq!(
        plan(&context, &target(), &reordered, 9)
            .await
            .preview_digest(&four),
        digest
    );
    assert_ne!(
        base.preview_digest(&WorkflowBudget { max_launches: 5 }),
        digest
    );
    let mut moved = target();
    moved.project_path = "/projects/other".into();
    assert_ne!(
        plan(&context, &moved, &values, 4)
            .await
            .preview_digest(&four),
        digest
    );
    *context.provider_revision.borrow_mut() = 2;
    assert_ne!(
        plan(&context, &target(), &values, 4)
            .await
            .preview_digest(&four),
        digest
    );
    *context.provider_revision.borrow_mut() = 1;
    *context.permission_mode.borrow_mut() = PermissionMode::BypassPermissions;
    let bypass = plan(&context, &target(), &values, 4).await;
    assert_ne!(bypass.preview_digest(&four), digest);
    assert!(bypass.preview.requires_bypass_confirmation);
    let response = bypass.response(bypass.preview_digest(&four), "sha256:bundle", &four);
    assert_eq!(response.preview_digest, bypass.preview_digest(&four));
    assert_eq!(response.semantics_version, SEMANTICS_VERSION);
}

#[tokio::test]
async fn binds_an_extension_to_its_run_version_and_new_total() {
    let context = FakeContext::new();
    let values = inputs(json!({"topic": "synthetic", "count": 2}));
    let planned = plan(&context, &target(), &values, 4).await;
    let eight = WorkflowBudget { max_launches: 8 };
    let digest = planned.extension_digest("run-a", 3, &eight);
    assert_ne!(digest, planned.preview_digest(&eight));
    for other in [
        planned.extension_digest("run-b", 3, &eight),
        planned.extension_digest("run-a", 4, &eight),
        planned.extension_digest("run-a", 3, &WorkflowBudget { max_launches: 9 }),
    ] {
        assert_ne!(other, digest);
    }
    assert_eq!(
        plan(&context, &target(), &values, 4)
            .await
            .extension_digest("run-a", 3, &eight),
        digest
    );
}

#[tokio::test]
async fn reports_inputs_that_do_not_match_the_declared_schema() {
    let context = FakeContext::new();
    let planned = plan(
        &context,
        &target(),
        &inputs(json!({"topic": 3, "extra": true})),
        4,
    )
    .await;
    assert!(!planned.is_launchable());
    assert_eq!(
        planned
            .preview
            .diagnostics
            .iter()
            .map(|diagnostic| diagnostic.message.as_str())
            .collect::<Vec<_>>(),
        [
            "Input count is missing or is not of the declared type.",
            "Input topic is missing or is not of the declared type.",
            "Input extra is not declared.",
        ]
    );
}

#[tokio::test]
async fn names_each_effectful_executor_and_provider_as_a_run_target() {
    let context = FakeContext::new();
    let planned = plan(
        &context,
        &target(),
        &inputs(json!({"topic": "synthetic", "count": 1})),
        4,
    )
    .await;
    let targets = planned.targets();
    assert_eq!(targets.executors.iter().collect::<Vec<_>>(), ["local"]);
    assert_eq!(
        targets.api_providers.iter().collect::<Vec<_>>(),
        ["provider-a"]
    );
    let check = &planned.action("check").unwrap().target;
    assert_eq!(check.executor_id, "local");
    assert!(check.agent.is_none());
    let routed = &planned.action("routed").unwrap().target;
    assert_eq!(routed.agent.as_ref().unwrap().provider_revision, Some(1));
}
