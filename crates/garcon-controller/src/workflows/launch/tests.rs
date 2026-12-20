use garcon_contract::{
    chat_modes::PermissionMode,
    workflows::workflow_data_digest,
    workflows::{WorkflowAction, WorkflowFieldType, WorkflowSchema, WorkflowSettings},
};
use garcon_workflows::SEMANTICS_VERSION;
use serde_json::json;

use super::*;
use crate::workflows::test_support::FakeLaunchContext as FakeContext;

#[test]
fn executor_lookup_uses_positive_whole_milliseconds_without_extending_the_plan_budget() {
    for (remaining, expected) in [
        (PROJECT_LOOKUP_BUDGET - Duration::from_nanos(1), 9_999.0),
        (Duration::from_micros(1_500), 1.0),
        (Duration::from_millis(1), 1.0),
    ] {
        let options = project_lookup_options(remaining).unwrap();
        assert_eq!(options.timeout_ms, Some(expected));
    }
    for remaining in [Duration::ZERO, Duration::from_micros(999)] {
        assert_eq!(
            project_lookup_options(remaining).unwrap_err(),
            "the folder lookup deadline passed"
        );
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
        signals: BTreeMap::new(),
        source: None,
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
            semantics: WorkflowSemanticsVersion::Monty,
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
async fn controller_only_plans_bind_dynamic_workspace_access_to_the_preview() {
    let mut program = program();
    program.actions.clear();
    let values = inputs(json!({"topic":"synthetic","count":2}));
    let target = target();
    let budget = WorkflowBudget { max_launches: 1 };
    let digest = workflow_data_digest(&values);
    let mut planned = plan_launch(
        &FakeContext::new(),
        &LaunchRequest {
            program: &program,
            semantics: WorkflowSemanticsVersion::Monty,
            bundle_digest: "sha256:bundle",
            inputs_digest: &digest,
            target: &target,
            inputs: &values,
            budget: &budget,
        },
    )
    .await
    .unwrap();
    let response = planned.response(planned.preview_digest(&budget), "sha256:bundle", &budget);
    assert!(response.actions.is_empty());
    assert!(!response.preview_digest.is_empty());
    assert_eq!(
        json!(response)["controllerActions"],
        json!({
            "scope": "workspace",
            "capabilities": ["listChats", "captureCheckpoint", "searchTranscripts", "readChat",
                "sendMessage", "resumeAgent", "stopAgent", "ticketRead", "ticketWrite", "schedulePrompt"]
        })
    );
    let trigger = planned
        .trigger_preview_digest("example", 1, "sha256:bundle", &target, &budget)
        .unwrap();
    planned.preview.controller_actions.capabilities.pop();
    let altered = launch_identity_digest(
        WorkflowSemanticsVersion::Monty,
        "sha256:bundle",
        Some(&digest),
        &target,
        &planned.preview,
    )
    .unwrap();
    assert_ne!(planned.launch_identity, altered);
    assert_ne!(
        trigger,
        planned
            .trigger_preview_digest("example", 1, "sha256:bundle", &target, &budget)
            .unwrap()
    );
}

#[tokio::test]
async fn unavailable_scripts_block_subscribed_producers_but_allow_ordinary_agents() {
    let context = FakeContext::new();
    context.scripts_unavailable.replace(Some("local".into()));
    let values = inputs(json!({"topic":"synthetic","count":2}));
    assert!(plan(&context, &target(), &values, 4).await.is_launchable());
    let mut subscribed = program();
    subscribed.actions[0]
        .signals
        .insert("finding".into(), WorkflowSchema::new());
    let blocked = plan_launch(
        &context,
        &LaunchRequest {
            program: &subscribed,
            semantics: WorkflowSemanticsVersion::Monty,
            bundle_digest: "sha256:bundle",
            inputs_digest: &workflow_data_digest(&values),
            target: &target(),
            inputs: &values,
            budget: &WorkflowBudget { max_launches: 4 },
        },
    )
    .await
    .unwrap();
    assert!(!blocked.is_launchable());
    assert!(
        blocked
            .preview
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code == "workflow-script-unavailable")
    );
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
            .filter(|diagnostic| diagnostic.severity == WorkflowSeverity::Error)
            .map(|diagnostic| diagnostic.message.as_str())
            .collect::<Vec<_>>(),
        [
            "Input count is missing or is not of the declared type.",
            "Input topic is missing or is not of the declared type.",
            "Input extra is not declared.",
        ]
    );
}

async fn plan_inputs(schema: WorkflowSchema, values: Value) -> (bool, Vec<String>) {
    let context = FakeContext::new();
    let mut declared = program();
    declared.inputs = schema;
    let values = inputs(values);
    let planned = plan_launch(
        &context,
        &LaunchRequest {
            program: &declared,
            semantics: WorkflowSemanticsVersion::Monty,
            bundle_digest: "sha256:bundle",
            inputs_digest: &workflow_data_digest(&values),
            target: &target(),
            inputs: &values,
            budget: &WorkflowBudget { max_launches: 4 },
        },
    )
    .await
    .unwrap();
    (
        planned.is_launchable(),
        planned
            .preview
            .diagnostics
            .into_iter()
            .filter(|diagnostic| diagnostic.severity == WorkflowSeverity::Error)
            .map(|diagnostic| diagnostic.message)
            .collect(),
    )
}

fn json_input() -> WorkflowSchema {
    WorkflowSchema::from([("data".to_owned(), WorkflowFieldType::Json)])
}

fn nested(levels: usize) -> Value {
    (0..levels).fold(json!("leaf"), |inner, _| json!({ "next": inner }))
}

#[tokio::test]
async fn refuses_null_input_values_that_the_evaluator_would_reject() {
    for value in [json!(null), json!([1, null]), json!({"a": {"b": null}})] {
        assert_eq!(
            plan_inputs(json_input(), json!({ "data": value })).await,
            (
                false,
                vec!["Input data contains null, which workflow data does not support.".to_owned()]
            ),
            "{value}"
        );
    }
    assert_eq!(
        plan_inputs(
            WorkflowSchema::from([("topic".to_owned(), WorkflowFieldType::Text)]),
            json!({"topic": null})
        )
        .await,
        (
            false,
            vec!["Input topic is missing or is not of the declared type.".to_owned()]
        )
    );
}

#[tokio::test]
async fn refuses_input_values_nested_past_the_data_depth_limit() {
    assert_eq!(
        plan_inputs(
            json_input(),
            json!({ "data": nested(WORKFLOW_DATA_MAX_DEPTH) })
        )
        .await,
        (true, Vec::new())
    );
    assert_eq!(
        plan_inputs(
            json_input(),
            json!({ "data": nested(WORKFLOW_DATA_MAX_DEPTH + 1) })
        )
        .await,
        (
            false,
            vec!["Input data is nested deeper than 32 levels.".to_owned()]
        )
    );
}

#[tokio::test]
async fn accepts_false_zero_and_empty_input_values() {
    let schema = WorkflowSchema::from([
        ("done".to_owned(), WorkflowFieldType::Boolean),
        ("count".to_owned(), WorkflowFieldType::Number),
        ("topic".to_owned(), WorkflowFieldType::Text),
        ("list".to_owned(), WorkflowFieldType::Json),
        ("map".to_owned(), WorkflowFieldType::Json),
        ("flag".to_owned(), WorkflowFieldType::Json),
    ]);
    assert_eq!(
        plan_inputs(
            schema,
            json!({"done": false, "count": 0, "topic": "", "list": [], "map": {}, "flag": 0})
        )
        .await,
        (true, Vec::new())
    );
    assert_eq!(
        plan_inputs(WorkflowSchema::new(), json!({})).await,
        (true, Vec::new())
    );
}

#[tokio::test]
async fn lists_a_bounded_number_of_input_problems() {
    let undeclared = |count: usize| {
        Value::Object(
            (0..count)
                .map(|index| (format!("extra-{index:03}"), json!(index)))
                .collect(),
        )
    };
    let (launchable, messages) = plan_inputs(WorkflowSchema::new(), undeclared(64)).await;
    assert!(!launchable);
    assert_eq!(messages.len(), 64);
    assert_eq!(messages[63], "Input extra-063 is not declared.");
    let (launchable, messages) = plan_inputs(WorkflowSchema::new(), undeclared(500)).await;
    assert!(!launchable);
    assert_eq!(messages.len(), 65);
    assert_eq!(messages[63], "Input extra-063 is not declared.");
    assert_eq!(messages[64], "Only the first 64 input problems are listed.");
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
        ticket_store_id: None,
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
            confirmed_username: None,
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
    let admitted = LaunchBatch::new(&snapshot(target(), consented.clone(), values.clone()))
        .admitted_target(&context, "write")
        .await
        .unwrap();
    assert_eq!(admitted.agent.unwrap().agent_id, "agent-a");
    let literal_target = WorkflowTarget {
        agent_id: "literal-a".into(),
        ..target()
    };
    let refused = LaunchBatch::new(&snapshot(literal_target, consented, values))
        .admitted_target(&context, "write")
        .await
        .unwrap_err();
    assert_eq!(refused.code, ErrorCode::WORKFLOW_PREVIEW_CHANGED);
}

fn at_folder(project_path: &str) -> WorkflowTarget {
    WorkflowTarget {
        project_path: project_path.into(),
        ..target()
    }
}

#[tokio::test]
async fn binds_canonical_folders_while_keeping_the_accepted_selector() {
    let context = FakeContext::new();
    context.folders.borrow_mut().insert(
        ("local".into(), "/link/synthetic".into()),
        Ok("/projects/synthetic".into()),
    );
    let values = inputs(json!({"topic": "synthetic", "count": 2}));
    let four = WorkflowBudget { max_launches: 4 };
    let canonical = plan(&context, &at_folder("/projects/synthetic"), &values, 4).await;
    let digest = canonical.preview_digest(&four);
    for spelling in ["/projects/synthetic/", "/link/synthetic"] {
        let aliased = plan(&context, &at_folder(spelling), &values, 4).await;
        assert!(aliased.is_launchable(), "{:?}", aliased.preview.diagnostics);
        assert_eq!(aliased.preview_digest(&four), digest, "{spelling}");
        assert_eq!(
            aliased.preview.actions[0].settings.project_path.as_deref(),
            Some("/projects/synthetic")
        );
    }
    let accepted = snapshot(at_folder("/link/synthetic"), digest.clone(), values.clone());
    let admitted = LaunchBatch::new(&accepted)
        .admitted_target(&context, "write")
        .await
        .unwrap();
    assert_eq!(admitted.project_path, "/projects/synthetic");
    assert_eq!(admitted.requested_project_path, "/link/synthetic");
    context.folders.borrow_mut().insert(
        ("local".into(), "/link/synthetic".into()),
        Ok("/projects/replaced".into()),
    );
    let refused = LaunchBatch::new(&accepted)
        .admitted_target(&context, "write")
        .await
        .unwrap_err();
    assert_eq!(refused.code, ErrorCode::WORKFLOW_PREVIEW_CHANGED);
}

#[tokio::test]
async fn resolves_folders_only_on_their_own_executor_and_within_bounds() {
    let context = FakeContext::new();
    let values = inputs(json!({"topic": "synthetic", "count": 2}));
    let remote = WorkflowTarget {
        executor_id: "remote-b".into(),
        ..target()
    };
    let unavailable = plan(&context, &remote, &values, 4).await;
    assert!(!unavailable.is_launchable());
    assert_eq!(
        unavailable.preview.diagnostics[0].code,
        "workflow-project-unavailable"
    );
    assert_eq!(
        unavailable.preview.diagnostics[0].message,
        "Action write: folder /projects/synthetic on executor remote-b is unavailable: executor unavailable."
    );
    assert!(
        context
            .folder_lookups
            .borrow()
            .iter()
            .all(|(executor_id, _)| executor_id == "remote-b")
    );
    context.folder_lookups.borrow_mut().clear();
    let decisions_only = WorkflowProgram {
        actions: vec![action("review", WorkflowActionKind::UserDecision)],
        ..program()
    };
    plan_launch(
        &context,
        &LaunchRequest {
            program: &decisions_only,
            semantics: WorkflowSemanticsVersion::Monty,
            bundle_digest: "sha256:bundle",
            inputs_digest: &workflow_data_digest(&values),
            target: &target(),
            inputs: &values,
            budget: &WorkflowBudget { max_launches: 4 },
        },
    )
    .await
    .unwrap();
    assert!(context.folder_lookups.borrow().is_empty());
    let wide = WorkflowProgram {
        actions: (0..=MAX_PROJECT_LOOKUPS)
            .map(|index| {
                let mut declared = action(&format!("a{index}"), WorkflowActionKind::Agent);
                declared.settings.project_path = Some(format!("/projects/{index}"));
                declared
            })
            .collect(),
        ..program()
    };
    let bounded = plan_launch(
        &context,
        &LaunchRequest {
            program: &wide,
            semantics: WorkflowSemanticsVersion::Monty,
            bundle_digest: "sha256:bundle",
            inputs_digest: &workflow_data_digest(&values),
            target: &target(),
            inputs: &values,
            budget: &WorkflowBudget { max_launches: 4 },
        },
    )
    .await
    .unwrap();
    assert!(context.folder_lookups.borrow().is_empty());
    assert!(!bounded.is_launchable());
    assert!(
        bounded
            .preview
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.message
                == "The workflow uses 65 executor folders; at most 64 can be resolved.")
    );
}
