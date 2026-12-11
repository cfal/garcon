use garcon_contract::{
    chat_modes::PermissionMode,
    workflows::workflow_data_digest,
    workflows::{WorkflowAction, WorkflowSchema, WorkflowSettings},
};
use serde_json::json;

use super::*;
use crate::workflows::test_support::FakeLaunchContext as FakeContext;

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
            inputs_digest: &workflow_data_digest(inputs),
            target,
            inputs,
            budget: &WorkflowBudget {
                max_launches: budget,
            },
        },
    )
    .await
    .unwrap()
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
    let review = &planned.action("review").unwrap().target;
    assert_eq!(review.executor_id, "local");
    assert!(review.agent.is_none());
    let routed = &planned.action("routed").unwrap().target;
    assert_eq!(routed.agent.as_ref().unwrap().provider_revision, Some(1));
}

fn snapshot(target: WorkflowTarget, preview_digest: String, inputs: WorkflowData) -> RunSnapshot {
    RunSnapshot {
        snapshot_version: 1,
        evaluator_version: SEMANTICS_VERSION.to_owned(),
        bundle_digest: "sha256:bundle".into(),
        target,
        name: "Synthetic".into(),
        inputs_digest: workflow_data_digest(&inputs),
        inputs,
        program: program(),
        consent: garcon_stores::workflows::records::RunConsent {
            preview_digest,
            bypass_confirmed: false,
            confirmed_by: "browser:local".into(),
            confirmed_at: "2026-01-01T00:00:00.000Z".into(),
        },
        targets: RunTargets::default(),
        budget: garcon_stores::workflows::records::RunBudget {
            launches: 4,
            per_action: Default::default(),
        },
    }
}

#[tokio::test]
async fn admission_closes_for_an_agent_inheriting_a_literal_integration() {
    let context = FakeContext::new();
    let values = inputs(json!({"topic": "synthetic", "count": 2}));
    let consented = plan(&context, &target(), &values, 4)
        .await
        .preview_digest(&WorkflowBudget { max_launches: 4 });
    let admitted = admitted_target(
        &context,
        &snapshot(target(), consented.clone(), values.clone()),
        "write",
    )
    .await
    .unwrap();
    assert_eq!(admitted.agent.unwrap().agent_id, "agent-a");
    let literal_target = WorkflowTarget {
        agent_id: "literal-a".into(),
        ..target()
    };
    let refused = admitted_target(
        &context,
        &snapshot(literal_target, consented, values),
        "write",
    )
    .await
    .unwrap_err();
    assert_eq!(refused.code, ErrorCode::WORKFLOW_PREVIEW_CHANGED);
}
