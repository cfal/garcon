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
        permission_mode: None,
        script_permissions: None,
        model_spec: None,
        project_spec: None,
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
                "resumeAgent", "stopAgent", "ticketRead", "ticketWrite", "schedulePrompt"]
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
        &planned.input_targets.selections,
        IdentityScope::Full,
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
    let mut chosen = target();
    chosen.model_spec = Some(
        serde_json::from_value(json!({
            "kind":"model","executorId":"local","agentId":"agent-a","model":"native-a",
            "apiProviderId":null,"modelEndpointId":null,"thinkingMode":null
        }))
        .unwrap(),
    );
    assert_ne!(
        plan(&context, &chosen, &values, 4)
            .await
            .preview_digest(&four),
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
async fn accepts_nested_null_but_rejects_null_fields() {
    for value in [json!([1, null]), json!({"a": {"b": null}})] {
        assert_eq!(
            plan_inputs(json_input(), json!({"data":value})).await,
            (true, vec![])
        );
    }
    {
        let value = Value::Null;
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
        chat_rights: None,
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
        agent_id: "shell".into(),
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

#[tokio::test]
async fn routed_launch_preview_matches_admission_and_rejects_a_missing_endpoint() {
    use garcon_contract::workflows::WorkflowValidateRequest;
    garcon_eval_client::install_host(&garcon_cases::evaluation_host()).unwrap();
    let context = FakeContext::new();
    let mut chosen = target();
    chosen.model_spec = Some(
        serde_json::from_value(json!({
            "kind":"model","executorId":"local","agentId":"agent-a","thinkingMode":null,"model":"remote-a","apiProviderId":"provider-a","modelEndpointId":"endpoint-a"
        }))
        .unwrap(),
    );
    let request: WorkflowValidateRequest = serde_json::from_value(json!({
        "draftRevision":1,"bundle":{
            "entry":"main.py","semanticsVersion":SEMANTICS_VERSION,
            "files":{"main.py":"async def run(wf, inputs):\n    return await wf.start_chat_blocking('Draft', name='write')\nworkflow(name='Example', run=run)\n"}
        }
    })).unwrap();
    let budget = WorkflowBudget { max_launches: 4 };
    for available in [true, false] {
        if !available {
            chosen.model_spec.as_mut().unwrap().model_endpoint_id = Some("missing".into());
        }
        let validated = garcon_workflows::validate_for_target(
            &request,
            Some(chosen.clone()),
            Some(&WorkflowData::new()),
            &garcon_workflows::Interrupt::new(),
        );
        let mut run = snapshot(chosen.clone(), String::new(), WorkflowData::new());
        run.bundle_digest = validated.bundle_digest;
        run.program = validated.program.unwrap();
        let plan = plan_launch(
            &context,
            &LaunchRequest {
                program: &run.program,
                semantics: WorkflowSemanticsVersion::Monty,
                bundle_digest: &run.bundle_digest,
                inputs_digest: &run.inputs_digest,
                target: &run.target,
                inputs: &run.inputs,
                budget: &budget,
            },
        )
        .await
        .unwrap();
        assert_eq!(
            plan.is_launchable(),
            available,
            "{:?}",
            plan.preview.diagnostics
        );
        if available {
            run.consent.preview_digest = plan.preview_digest(&budget);
            let admitted = LaunchBatch::new(&run)
                .admitted_target(&context, "write")
                .await
                .unwrap();
            let shown = &plan.preview.actions[0].settings;
            let agent = admitted.agent.unwrap();
            assert_eq!(shown.agent_id.as_ref(), Some(&agent.agent_id));
            let route = agent.selection.model_selection;
            assert_eq!(route.model, "remote-a");
            assert_eq!(shown.model.as_ref(), Some(&route.model));
            assert_eq!(shown.api_provider_id, route.api_provider_id);
            assert_eq!(shown.model_endpoint_id, route.model_endpoint_id);
            assert_eq!(shown.thinking_mode, Some(agent.selection.thinking_mode));
            assert_eq!(shown.permission_mode, Some(agent.selection.permission_mode));
            assert_eq!(shown.script_permissions, admitted.script_permissions);
        }
    }
}

#[tokio::test]
async fn conditional_roles_are_all_previewed_and_rechecked_before_dispatch() {
    garcon_eval_client::install_host(&garcon_cases::evaluation_host()).unwrap();
    let context = FakeContext::new();
    use crate::workflows::{evaluator::MontyWorkflowEvaluator, program::ProgramValidator};
    let validator = ProgramValidator::new(std::sync::Arc::new(MontyWorkflowEvaluator));
    let budget = WorkflowBudget { max_launches: 4 };
    for endpoint in ["missing", "endpoint-a"] {
        let bundle: garcon_contract::workflows::WorkflowBundle = serde_json::from_value(json!({
            "entry":"main.py","semanticsVersion":SEMANTICS_VERSION,
            "files":{"main.py":r#"async def run(wf, inputs):
    if inputs["ready"]:
        return await wf.start_chat_blocking("Review", name="primary", model=create_model_spec(executor_id="local", agent_id="agent-b", model="native-a"))
    return await wf.start_chat_blocking("Audit", name="backup", model=create_model_spec(executor_id="local", agent_id="agent-a", model="remote-a", provider_id="provider-a", endpoint_id="ENDPOINT"))
workflow(name="Example", inputs={"ready":"boolean"}, run=run)
"#.replace("ENDPOINT",endpoint)}
        })).unwrap();
        let values = inputs(json!({"ready":true}));
        let mut run = snapshot(target(), String::new(), values);
        let (validated, _, _) = validator
            .validate(
                bundle.clone(),
                Some((&run.target, &run.inputs)),
                &tokio_util::sync::CancellationToken::new(),
                false,
            )
            .await
            .unwrap();
        run.bundle_digest = validated.bundle_digest;
        run.program = validated
            .program
            .unwrap_or_else(|| panic!("{:?}", validated.diagnostics));
        let plan = plan_launch(
            &context,
            &LaunchRequest {
                program: &run.program,
                semantics: WorkflowSemanticsVersion::Monty,
                bundle_digest: &run.bundle_digest,
                inputs_digest: &run.inputs_digest,
                target: &run.target,
                inputs: &run.inputs,
                budget: &budget,
            },
        )
        .await
        .unwrap();
        if endpoint == "missing" {
            assert!(!plan.is_launchable());
            assert!(
                plan.preview
                    .diagnostics
                    .iter()
                    .any(|d| d.message.contains("missing"))
            );
            continue;
        }
        assert!(plan.is_launchable(), "{:?}", plan.preview.diagnostics);
        run.consent.preview_digest = plan.preview_digest(&budget);
        for (id, agent, model) in [
            ("primary", "agent-b", "native-a"),
            ("backup", "agent-a", "remote-a"),
        ] {
            let shown = &plan
                .preview
                .actions
                .iter()
                .find(|a| a.action_id == id)
                .unwrap()
                .settings;
            assert_eq!(shown.agent_id.as_deref(), Some(agent));
            assert_eq!(shown.model.as_deref(), Some(model));
            let admitted = LaunchBatch::new(&run)
                .admitted_target(&context, id)
                .await
                .unwrap()
                .agent
                .unwrap();
            assert_eq!(admitted.agent_id, agent);
            assert_eq!(admitted.selection.model_selection.model, model);
        }
        *context.provider_revision.borrow_mut() = 2;
        let refused = LaunchBatch::new(&run)
            .admitted_target(&context, "primary")
            .await
            .unwrap_err();
        assert_eq!(refused.code, ErrorCode::WORKFLOW_PREVIEW_CHANGED);
    }
    validator.close().await;
}

fn selection_schema() -> WorkflowSchema {
    WorkflowSchema::from([
        ("model".into(), WorkflowFieldType::Model),
        ("project".into(), WorkflowFieldType::ProjectAllowNew),
    ])
}

fn selected_route(executor: &str) -> WorkflowData {
    inputs(json!({
        "model":{"kind":"model","executorId":"local","agentId":"agent-a","model":"remote-a",
            "apiProviderId":"provider-a","modelEndpointId":"endpoint-a","thinkingMode":null},
        "project":{"kind":"project","executorId":executor,"projectPath":"/new"}
    }))
}

#[tokio::test]
async fn dynamic_signal_admission_defers_only_script_outages() {
    let context = Rc::new(FakeContext::new());
    let admission = WorkspaceLaunchAdmission {
        launch: context.clone(),
    };
    let mut producer = action("producer", WorkflowActionKind::Agent);
    producer.settings.dynamic_project = true;
    producer
        .signals
        .insert("finding".into(), WorkflowSchema::new());
    let sibling = action("writer", WorkflowActionKind::Agent);
    let mut run = snapshot(
        target(),
        String::new(),
        inputs(json!({
            "project":{"kind":"project","executorId":"local","projectPath":"/new"}
        })),
    );
    run.program.inputs = WorkflowSchema::from([("project".into(), WorkflowFieldType::Project)]);
    run.program.actions = vec![producer.clone(), sibling.clone()];
    let plan = snapshot_plan(&context, &run).await;
    assert!(plan.is_launchable());
    run.targets = plan.targets();
    run.consent.preview_digest = plan.preview_digest(&WorkflowBudget {
        max_launches: run.budget.launches,
    });
    let mut batch = LaunchBatch::new(&run);
    let check = LaunchCheck {
        run_id: "run",
        data: &run.inputs,
        origin: garcon_contract::workflows::WorkflowRunOriginKind::Manual,
        approved_scopes: &[],
        action: &producer,
        fork_source: None,
    };
    context.scripts_unavailable.replace(Some("local".into()));
    let error = admission.recheck(&mut batch, &check).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::WORKFLOW_EVALUATION_UNAVAILABLE);
    assert_eq!(error.status, 503);
    assert!(error.retryable);
    admission
        .recheck(
            &mut batch,
            &LaunchCheck {
                action: &sibling,
                ..check
            },
        )
        .await
        .unwrap();
    let folder = ("local".to_owned(), "/new".to_owned());
    context
        .folders
        .borrow_mut()
        .insert(folder.clone(), Err("permission-denied".into()));
    let error = admission.recheck(&mut batch, &check).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::VALIDATION_FAILED);
    assert!(!error.retryable);
    context.folders.borrow_mut().remove(&folder);
    context.scripts_unavailable.replace(None);
    let approved = admission.recheck(&mut batch, &check).await.unwrap();
    assert_eq!(approved.project_path, "/new");
    admission.confirm(&check, &approved).unwrap();
}

#[tokio::test]
async fn prospective_selection_never_authorizes_a_missing_working_directory() {
    let context = FakeContext::new();
    let key = ("local".to_owned(), "/new".to_owned());
    context
        .folders
        .borrow_mut()
        .insert(key.clone(), Err("not-found".into()));
    let values = selected_route("local");
    let schema = selection_schema();
    let bindings = validate_selections(&context, &schema, &values)
        .await
        .unwrap();
    let mut step = action("start", WorkflowActionKind::Agent);
    step.settings.dynamic_project = true;
    step.settings.dynamic_model = true;
    let mut run = snapshot(target(), String::new(), WorkflowData::new());
    run.targets.selections = bindings;
    let mut batch = LaunchBatch::new(&run);
    assert!(
        batch
            .resolve_invocation(&context, &step, &values)
            .await
            .is_err()
    );
    context
        .folders
        .borrow_mut()
        .insert(key.clone(), Err("permission-denied".into()));
    assert!(
        validate_selections(&context, &schema, &values)
            .await
            .is_err()
    );
    context
        .folders
        .borrow_mut()
        .insert(key.clone(), Ok("/canonical".into()));
    assert!(
        batch
            .resolve_invocation(&context, &step, &selected_route("remote"))
            .await
            .is_err()
    );
    let resolved = batch
        .resolve_invocation(&context, &step, &values)
        .await
        .unwrap();
    assert_eq!(resolved.project_path, "/canonical");
    assert_eq!(resolved.requested_project_path, "/new");
    assert_eq!(resolved.agent.unwrap().provider_revision, Some(1));
    run.targets.selections = validate_selections(&context, &schema, &values)
        .await
        .unwrap();
    let mut pinned = LaunchBatch::new(&run);
    pinned
        .resolve_invocation(&context, &step, &values)
        .await
        .unwrap();
    context
        .folders
        .borrow_mut()
        .insert(key, Ok("/redirect".into()));
    assert_eq!(
        pinned
            .resolve_invocation(&context, &step, &values)
            .await
            .unwrap_err()
            .code,
        ErrorCode::VALIDATION_FAILED
    );
}

#[test]
fn owned_bypass_accepts_sparse_custom_rules_only_within_the_original_scope() {
    let owned = WorkflowSettings {
        executor_id: Some("local".into()),
        project_path: Some("/project".into()),
        agent_id: Some("agent".into()),
        model: Some("model".into()),
        permission_mode: Some(PermissionMode::BypassPermissions),
        script_permissions: Some(
            serde_json::from_value(json!({"rules":{"read_tickets":"allow"}})).unwrap(),
        ),
        ..Default::default()
    };
    let narrower = WorkflowSettings {
        script_permissions: Some(
            serde_json::from_value(json!({"rules":{"write_tickets":"deny","read_tickets":"deny"}}))
                .unwrap(),
        ),
        ..owned.clone()
    };
    assert!(resume_bypass_allowed(false, Some(&owned), &owned));
    assert!(resume_bypass_allowed(false, Some(&owned), &narrower));
    assert!(!resume_bypass_allowed(false, Some(&narrower), &owned));
    for invalid in [
        WorkflowSettings {
            dynamic_project: true,
            ..owned.clone()
        },
        WorkflowSettings {
            dynamic_model: true,
            ..owned.clone()
        },
        WorkflowSettings {
            api_provider_id: Some("provider".into()),
            ..owned.clone()
        },
        WorkflowSettings {
            model: None,
            ..owned.clone()
        },
    ] {
        assert!(!resume_bypass_allowed(false, Some(&invalid), &invalid));
    }
}

#[tokio::test]
async fn dynamic_bypass_requires_a_concrete_manual_scope_and_checks_every_reuse() {
    let context = Rc::new(FakeContext::new());
    let admission = WorkspaceLaunchAdmission {
        launch: context.clone(),
    };
    let mut run = snapshot(target(), String::new(), WorkflowData::new());
    let mut step = action("start", WorkflowActionKind::Agent);
    step.settings.dynamic_model = true;
    step.settings.dynamic_project = true;
    step.settings.permission_mode = Some(PermissionMode::BypassPermissions);
    step.settings.script_permissions =
        Some(serde_json::from_value(json!({"rules":{"read_tickets":"allow"}})).unwrap());
    run.program.actions = vec![step.clone()];
    run.program.inputs.clear();
    let plan = plan_launch(
        context.as_ref(),
        &LaunchRequest {
            program: &run.program,
            semantics: WorkflowSemanticsVersion::Monty,
            bundle_digest: &run.bundle_digest,
            inputs_digest: &run.inputs_digest,
            target: &run.target,
            inputs: &run.inputs,
            budget: &WorkflowBudget { max_launches: 4 },
        },
    )
    .await
    .unwrap();
    assert!(plan.is_launchable());
    assert!(plan.preview.actions[0].settings.dynamic_project);
    assert!(plan.preview.resolved.is_empty());
    assert!(plan.targets().executors.is_empty());
    let data = selected_route("local");
    run.targets.selections = validate_selections(context.as_ref(), &selection_schema(), &data)
        .await
        .unwrap();
    let mut batch = LaunchBatch::new(&run);
    let mut check = LaunchCheck {
        run_id: "run",
        data: &data,
        origin: garcon_contract::workflows::WorkflowRunOriginKind::Manual,
        approved_scopes: &[],
        action: &step,
        fork_source: None,
    };
    assert!(admission.recheck(&mut batch, &check).await.is_err());
    let approved = batch.pending_bypass.take().unwrap();
    let mut restricted = approved.clone();
    restricted.script_permissions = Some(garcon_contract::script_permissions::ScriptLimit::Preset(
        garcon_contract::script_permissions::ScriptPreset::Off,
    ));
    assert!(resume_bypass_allowed(false, Some(&approved), &restricted));
    assert!(!resume_bypass_allowed(false, Some(&restricted), &approved));
    check.approved_scopes = std::slice::from_ref(&approved);
    for _ in 0..2 {
        let current = approved_settings(&admission.recheck(&mut batch, &check).await.unwrap());
        assert!(resume_bypass_allowed(false, Some(&approved), &current));
        assert!(!resume_bypass_allowed(false, None, &current));
        assert!(!resume_bypass_allowed(true, Some(&approved), &current));
    }
    use garcon_contract::workflows::WorkflowRunOriginKind;
    for origin in [WorkflowRunOriginKind::Schedule, WorkflowRunOriginKind::Chat] {
        check.origin = origin;
        assert!(admission.recheck(&mut batch, &check).await.is_err());
        assert!(batch.pending_bypass.is_none());
    }
    check.origin = WorkflowRunOriginKind::Manual;
    *context.provider_revision.borrow_mut() = 2;
    assert!(admission.recheck(&mut batch, &check).await.is_err());
    assert!(batch.pending_bypass.is_none());
    let mut changed = approved.clone();
    changed.provider_revision = Some(2);
    assert!(!resume_bypass_allowed(false, Some(&approved), &changed));
    *context.provider_revision.borrow_mut() = 1;
    context
        .folders
        .borrow_mut()
        .insert(("local".into(), "/new".into()), Ok("/moved".into()));
    assert!(admission.recheck(&mut batch, &check).await.is_err());
    assert!(batch.pending_bypass.is_none());
    let mut changed = approved.clone();
    changed.project_path = Some("/moved".into());
    assert!(!resume_bypass_allowed(false, Some(&approved), &changed));
}

#[tokio::test]
async fn selected_routes_are_validated_and_retained_before_dispatch() {
    let context = FakeContext::new();
    let schema = WorkflowSchema::from([
        ("project".into(), WorkflowFieldType::Project),
        ("model".into(), WorkflowFieldType::Model),
    ]);
    let mut data = selected_route("local");
    let targets = selections::selected_targets(
        &context,
        &schema,
        &data,
        &mut ProjectInspections::default(),
        PlanInputs::Live,
    )
    .await
    .unwrap();
    assert_eq!(targets.executors, BTreeSet::from(["local".into()]));
    assert_eq!(targets.api_providers, BTreeSet::from(["provider-a".into()]));
    data.get_mut("model").unwrap()["modelEndpointId"] = json!("missing");
    assert!(validate_selections(&context, &schema, &data).await.is_err());
    assert!(
        validate_selections(&context, &schema, &selected_route("unavailable"))
            .await
            .is_err()
    );
}

#[tokio::test]
async fn manual_preview_consent_covers_the_same_dynamic_route_only() {
    let context = Rc::new(FakeContext::new());
    let mut run = snapshot(target(), String::new(), WorkflowData::new());
    let mut step = action("later", WorkflowActionKind::Agent);
    step.settings.dynamic_model = true;
    step.settings.dynamic_project = true;
    step.settings.permission_mode = Some(PermissionMode::BypassPermissions);
    let values = selected_route("local");
    let mut known = selections::invocation(&step, &values).unwrap();
    known.id = "known".into();
    run.program.actions = vec![known, step.clone()];
    run.program.inputs.clear();
    let budget = WorkflowBudget { max_launches: 4 };
    let plan = plan_launch(
        context.as_ref(),
        &LaunchRequest {
            program: &run.program,
            semantics: WorkflowSemanticsVersion::Monty,
            bundle_digest: &run.bundle_digest,
            inputs_digest: &run.inputs_digest,
            target: &run.target,
            inputs: &run.inputs,
            budget: &budget,
        },
    )
    .await
    .unwrap();
    assert!(plan.preview.requires_bypass_confirmation);
    run.consent.preview_digest = plan.preview_digest(&budget);
    run.consent.bypass_confirmed = true;
    run.targets = plan.targets();
    let mut other = values.clone();
    other.get_mut("project").unwrap()["projectPath"] = json!("/different");
    run.targets.selections.extend(
        validate_selections(context.as_ref(), &selection_schema(), &other)
            .await
            .unwrap(),
    );
    let admission = WorkspaceLaunchAdmission {
        launch: context.clone(),
    };
    let mut batch = LaunchBatch::new(&run);
    let mut check = LaunchCheck {
        run_id: "run",
        data: &values,
        origin: garcon_contract::workflows::WorkflowRunOriginKind::Manual,
        approved_scopes: &[],
        action: &step,
        fork_source: None,
    };
    admission.recheck(&mut batch, &check).await.unwrap();
    assert!(batch.pending_bypass.is_none());
    context.folder_lookups.borrow_mut().clear();
    admission.recheck(&mut batch, &check).await.unwrap();
    let repeated = context.folder_lookups.take();
    assert_eq!(repeated, [("local".to_owned(), "/new".to_owned())]);
    admission
        .recheck(&mut LaunchBatch::new(&run), &check)
        .await
        .unwrap();
    assert!(context.folder_lookups.borrow().len() > repeated.len());
    check.data = &other;
    assert!(admission.recheck(&mut batch, &check).await.is_err());
    assert_eq!(
        batch.pending_bypass.unwrap().project_path.as_deref(),
        Some("/different")
    );
}

async fn snapshot_plan(context: &FakeContext, run: &RunSnapshot) -> LaunchPlan {
    plan_launch(
        context,
        &LaunchRequest {
            program: &run.program,
            semantics: WorkflowSemanticsVersion::Monty,
            bundle_digest: &run.bundle_digest,
            inputs_digest: &run.inputs_digest,
            target: &run.target,
            inputs: &run.inputs,
            budget: &WorkflowBudget {
                max_launches: run.budget.launches,
            },
        },
    )
    .await
    .unwrap()
}

#[tokio::test]
async fn typed_and_static_projects_share_inspections_only_within_one_plan() {
    let context = FakeContext::new();
    let values =
        inputs(json!({"project":{"kind":"project","executorId":"local","projectPath":"/new"}}));
    let mut run = snapshot(at_folder("/new"), String::new(), values);
    run.program.inputs = WorkflowSchema::from([("project".into(), WorkflowFieldType::Project)]);
    run.program.actions = vec![action("write", WorkflowActionKind::Agent)];
    let plan = snapshot_plan(&context, &run).await;
    assert!(plan.is_launchable());
    assert_eq!(context.folder_lookups.take().len(), 1);
    run.targets = plan.targets();
    run.consent.preview_digest = plan.preview_digest(&WorkflowBudget { max_launches: 4 });
    context
        .folders
        .borrow_mut()
        .insert(("local".into(), "/new".into()), Err("not-found".into()));
    let refusal = LaunchBatch::new(&run)
        .admitted_target(&context, "write")
        .await
        .unwrap_err();
    assert_eq!(refusal.code, ErrorCode::WORKFLOW_PREVIEW_CHANGED);
    assert_eq!(context.folder_lookups.take().len(), 1);
}

#[tokio::test]
async fn static_dispatch_ignores_unused_inputs_but_full_verification_requires_them() {
    let mut context = FakeContext::new();
    context.ready_remote = Some("remote".into());
    context
        .folders
        .borrow_mut()
        .insert(("remote".into(), "/new".into()), Ok("/approved".into()));
    let mut run = snapshot(target(), String::new(), selected_route("remote"));
    run.program.inputs = selection_schema();
    run.program.actions = vec![action("write", WorkflowActionKind::Agent)];
    let plan = snapshot_plan(&context, &run).await;
    assert!(plan.is_launchable());
    run.targets = plan.targets();
    run.consent.preview_digest = plan.preview_digest(&WorkflowBudget { max_launches: 4 });
    context.folders.borrow_mut().clear();
    assert!(
        matches!(verified_snapshot_plan(&context, &run).await, Err(error) if error.code == ErrorCode::EXECUTOR_UNAVAILABLE)
    );
    context.ready_remote = None;
    context.folder_lookups.take();
    let approved = LaunchBatch::new(&run)
        .admitted_target(&context, "write")
        .await
        .unwrap();
    assert_eq!(approved.executor_id, "local");
    assert_eq!(
        context.folder_lookups.take(),
        [("local".to_owned(), run.target.project_path.clone())]
    );
}

#[tokio::test]
async fn prospective_launch_keeps_static_admission_stable_after_canonical_binding() {
    for (requested, canonical) in [
        ("/tmp/new", "/private/tmp/new"),
        ("/link/new", "/real/new"),
        ("/new/", "/new"),
        ("/a/../new", "/new"),
    ] {
        let context = FakeContext::new();
        let key = ("local".to_owned(), requested.to_owned());
        let mut values = selected_route("local");
        values.get_mut("project").unwrap()["projectPath"] = json!(requested);
        let mut run = snapshot(target(), String::new(), values);
        run.program.inputs = selection_schema();
        run.program.actions = vec![action("write", WorkflowActionKind::Agent)];
        let budget = WorkflowBudget {
            max_launches: run.budget.launches,
        };
        context
            .folders
            .borrow_mut()
            .insert(key.clone(), Err("not-found".into()));
        let plan = snapshot_plan(&context, &run).await;
        assert!(plan.is_launchable());
        run.targets = plan.targets();
        run.consent.preview_digest = plan.preview_digest(&budget);
        verified_snapshot_plan(&context, &run).await.unwrap();
        context
            .folders
            .borrow_mut()
            .insert(key.clone(), Ok(canonical.into()));
        verified_snapshot_plan(&context, &run).await.unwrap();
        let created = snapshot_plan(&context, &run).await;
        assert_ne!(created.preview_digest(&budget), run.consent.preview_digest);
        run.targets.selections.extend(
            created
                .targets()
                .selections
                .into_iter()
                .filter(|binding| matches!(binding, SelectionBinding::Project { .. })),
        );
        LaunchBatch::new(&run)
            .admitted_target(&context, "write")
            .await
            .unwrap();
        context
            .folders
            .borrow_mut()
            .insert(key.clone(), Ok("/moved".into()));
        assert_ne!(
            snapshot_plan(&context, &run).await.preview_digest(&budget),
            created.preview_digest(&budget)
        );
        assert!(verified_snapshot_plan(&context, &run).await.is_err());
        context
            .folders
            .borrow_mut()
            .insert(key, Ok(canonical.into()));
        *context.provider_revision.borrow_mut() = 2;
        assert_ne!(
            snapshot_plan(&context, &run).await.preview_digest(&budget),
            created.preview_digest(&budget)
        );
        assert!(verified_snapshot_plan(&context, &run).await.is_err());
    }
}

#[tokio::test]
async fn partial_routes_pin_both_declared_and_late_choices_without_bypass() {
    let context = FakeContext::new();
    let data = selected_route("local");
    for later_model in [true, false] {
        let mut run = snapshot(target(), String::new(), WorkflowData::new());
        run.program.inputs.clear();
        let mut step = action("work", WorkflowActionKind::Agent);
        step.settings.dynamic_model = !later_model;
        step.settings.dynamic_project = later_model;
        let mut partial = selections::invocation(&step, &data).unwrap();
        partial.settings.dynamic_model = later_model;
        partial.settings.dynamic_project = !later_model;
        run.program.actions = vec![partial.clone()];
        let plan = snapshot_plan(&context, &run).await;
        assert!(plan.is_launchable());
        run.targets = plan.targets();
        assert_eq!(run.targets.selections.len(), 1);
        let mut batch = LaunchBatch::new(&run);
        assert_eq!(
            batch
                .resolve_invocation(&context, &partial, &data)
                .await
                .unwrap_err()
                .code,
            ErrorCode::VALIDATION_FAILED
        );
        let late = if later_model {
            ("model", WorkflowFieldType::Model)
        } else {
            ("project", WorkflowFieldType::Project)
        };
        run.targets.selections.extend(
            validate_selections(
                &context,
                &WorkflowSchema::from([(late.0.into(), late.1)]),
                &data,
            )
            .await
            .unwrap(),
        );
        let mut batch = LaunchBatch::new(&run);
        batch
            .resolve_invocation(&context, &partial, &data)
            .await
            .unwrap();
        *context.provider_revision.borrow_mut() = 2;
        assert_eq!(
            batch
                .resolve_invocation(&context, &partial, &data)
                .await
                .unwrap_err()
                .code,
            ErrorCode::VALIDATION_FAILED
        );
        *context.provider_revision.borrow_mut() = 1;
        context
            .folders
            .borrow_mut()
            .insert(("local".into(), "/new".into()), Ok("/moved".into()));
        assert_eq!(
            batch
                .resolve_invocation(&context, &partial, &data)
                .await
                .unwrap_err()
                .code,
            ErrorCode::VALIDATION_FAILED
        );
        context.folders.borrow_mut().clear();
    }
}

#[tokio::test]
async fn retry_matches_equivalent_defaults_and_preserves_typed_project_inputs() {
    let context = FakeContext::new();
    let budget = WorkflowBudget { max_launches: 4 };
    let mut run = snapshot(target(), String::new(), inputs(json!({"run_tests":false})));
    let mut shell = action("declared_command", WorkflowActionKind::Shell);
    shell.script = Some("printf synthetic".into());
    shell.settings.inherits_project = true;
    shell.settings.executor_id = Some("local".into());
    run.program.actions = vec![shell];
    run.program.inputs = WorkflowSchema::from([("run_tests".into(), WorkflowFieldType::Boolean)]);
    let mut original = None;
    for path in ["/checkout", "/checkout/", "/other"] {
        let spec = garcon_contract::workflows::WorkflowProjectSpec {
            executor_id: "local".into(),
            project_path: path.into(),
        };
        run.target.project_path = path.into();
        run.target.project_spec = Some(spec.clone());
        run.program.actions[0].settings.project_path = Some(path.into());
        let plan = snapshot_plan(&context, &run).await;
        assert!(plan.is_launchable(), "{:?}", plan.preview.diagnostics);
        let digest = plan.preview_digest(&budget);
        let expected = original.get_or_insert_with(|| digest.clone());
        assert_eq!(&digest == expected, path != "/other");
        run.targets = plan.targets();
        run.consent.preview_digest = digest;
        let canonical = path.trim_end_matches('/');
        assert_eq!(
            run.targets.selections,
            vec![SelectionBinding::Project {
                spec,
                canonical_path: Some(canonical.into())
            }]
        );
        let admitted = LaunchBatch::new(&run)
            .admitted_target(&context, "declared_command")
            .await
            .unwrap();
        assert_eq!(admitted.requested_project_path, path);
        assert_eq!(admitted.project_path, canonical);
    }
    run.program
        .inputs
        .insert("folder".into(), WorkflowFieldType::Project);
    let mut digests = Vec::new();
    for path in ["/checkout", "/checkout/"] {
        run.inputs.insert(
            "folder".into(),
            json!({"kind":"project","executorId":"local","projectPath":path}),
        );
        run.inputs_digest = workflow_data_digest(&run.inputs);
        let plan = snapshot_plan(&context, &run).await;
        assert!(plan.is_launchable());
        digests.push(plan.preview_digest(&budget));
    }
    assert_ne!(digests[0], digests[1]);
}

#[tokio::test]
async fn resume_rechecks_the_provider_revision_and_canonical_chat_folder() {
    use garcon_contract::{
        chat_id::ChatId, preambles::ChatPreambleSelection, trimmed_string::NonEmptyTrimmedString,
    };

    let context = Rc::new(FakeContext::new());
    let admission = WorkspaceLaunchAdmission {
        launch: context.clone(),
    };
    let mut chat = garcon_chats::store::NewChatRegistryEntry::new(
        ChatId::parse_str("1700000000000001").unwrap(),
        "agent-a".into(),
        "remote-a".into(),
        "/project".into(),
        ChatPreambleSelection {
            revision: 0,
            ordered_preamble_ids: vec![],
        },
    )
    .entry;
    chat.api_provider_id = NonEmptyTrimmedString::new("provider-a");
    chat.model_endpoint_id = NonEmptyTrimmedString::new("endpoint-a");
    chat.permission_mode = PermissionMode::BypassPermissions;
    let original = admission.resolve_resume(&chat).await.unwrap();
    assert_eq!(original.provider_revision, Some(1));
    assert!(resume_bypass_allowed(false, Some(&original), &original));
    assert!(!resume_bypass_allowed(true, Some(&original), &original));

    context.provider_revision.replace(2);
    let edited = admission.resolve_resume(&chat).await.unwrap();
    assert_eq!(edited.provider_revision, Some(2));
    assert!(!resume_bypass_allowed(false, Some(&original), &edited));

    for (resolution, code) in [
        (Ok("/moved".into()), ErrorCode::WORKFLOW_PREVIEW_CHANGED),
        (Err("missing".into()), ErrorCode::WORKFLOW_CONFLICT),
    ] {
        context
            .folders
            .borrow_mut()
            .insert(("local".into(), chat.project_path.clone()), resolution);
        assert_eq!(
            admission.resolve_resume(&chat).await.unwrap_err().code,
            code
        );
    }
}

#[tokio::test]
async fn unavailable_static_plan_is_inspected_once_per_batch() {
    let mut context = FakeContext::new();
    context.ready_remote = Some("remote".into());
    let mut run = snapshot(
        WorkflowTarget {
            executor_id: "remote".into(),
            ..target()
        },
        String::new(),
        WorkflowData::new(),
    );
    run.program.inputs.clear();
    run.program.actions = vec![
        action("a", WorkflowActionKind::Agent),
        action("b", WorkflowActionKind::Agent),
    ];
    let key = ("remote".to_owned(), run.target.project_path.clone());
    context
        .folders
        .borrow_mut()
        .insert(key.clone(), Ok(key.1.clone()));
    let plan = snapshot_plan(&context, &run).await;
    assert!(plan.is_launchable());
    run.targets = plan.targets();
    run.consent.preview_digest = plan.preview_digest(&WorkflowBudget { max_launches: 4 });
    context.folder_lookups.take();
    context.folders.borrow_mut().clear();
    let mut batch = LaunchBatch::new(&run);
    for id in ["a", "b"] {
        assert_eq!(
            batch.admitted_target(&context, id).await.unwrap_err().code,
            ErrorCode::EXECUTOR_UNAVAILABLE
        );
    }
    assert_eq!(
        context.folder_lookups.take().as_slice(),
        std::slice::from_ref(&key)
    );
    context.folders.borrow_mut().insert(key.clone(), Ok(key.1));
    LaunchBatch::new(&run)
        .admitted_target(&context, "b")
        .await
        .unwrap();
}

#[tokio::test]
async fn deferred_fixed_folder_is_rechecked_only_by_its_consumer_during_dispatch() {
    let mut context = FakeContext::new();
    context.ready_remote = Some("remote".into());
    let mut data = selected_route("remote");
    data.get_mut("model").unwrap()["executorId"] = json!("remote");
    data.remove("project");
    let mut run = snapshot(target(), String::new(), data);
    run.program.inputs = WorkflowSchema::from([("model".into(), WorkflowFieldType::Model)]);
    let mut remote = action("remote", WorkflowActionKind::Agent);
    remote.settings.dynamic_model = true;
    remote.settings.executor_id = Some("remote".into());
    remote.settings.project_path = Some("/chosen".into());
    run.program.actions = vec![remote.clone(), action("review", WorkflowActionKind::Agent)];
    let key = ("remote".to_owned(), "/chosen".to_owned());
    context
        .folders
        .borrow_mut()
        .insert(key.clone(), Ok("/approved".into()));
    let plan = snapshot_plan(&context, &run).await;
    assert!(plan.is_launchable(), "{:?}", plan.preview.diagnostics);
    run.targets = plan.targets();
    run.consent.preview_digest = plan.preview_digest(&WorkflowBudget { max_launches: 4 });
    context.folders.borrow_mut().clear();
    assert!(
        matches!(verified_snapshot_plan(&context, &run).await, Err(error) if error.code == ErrorCode::EXECUTOR_UNAVAILABLE)
    );
    context.folder_lookups.take();
    let mut batch = LaunchBatch::new(&run);
    batch.admitted_target(&context, "review").await.unwrap();
    assert_eq!(
        context.folder_lookups.take(),
        [("local".to_owned(), run.target.project_path.clone())]
    );
    assert_eq!(
        batch
            .resolve_invocation(&context, &remote, &run.inputs)
            .await
            .unwrap_err()
            .code,
        ErrorCode::EXECUTOR_UNAVAILABLE
    );
    let local = ("local".to_owned(), run.target.project_path.clone());
    context
        .folders
        .borrow_mut()
        .insert(local.clone(), Ok("/moved-local".into()));
    assert_eq!(
        LaunchBatch::new(&run)
            .admitted_target(&context, "review")
            .await
            .unwrap_err()
            .code,
        ErrorCode::WORKFLOW_PREVIEW_CHANGED
    );
    context.folders.borrow_mut().remove(&local);
    context
        .folders
        .borrow_mut()
        .insert(key, Ok("/changed".into()));
    assert_eq!(
        LaunchBatch::new(&run)
            .resolve_invocation(&context, &remote, &run.inputs)
            .await
            .unwrap_err()
            .code,
        ErrorCode::VALIDATION_FAILED
    );
    run.consent.preview_digest.push('0');
    assert_eq!(
        LaunchBatch::new(&run)
            .admitted_target(&context, "review")
            .await
            .unwrap_err()
            .code,
        ErrorCode::WORKFLOW_PREVIEW_CHANGED
    );
}
