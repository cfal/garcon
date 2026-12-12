use garcon_contract::{
    chat_modes::ThinkingMode,
    settings::default_execution_defaults,
    workflows::{WorkflowChoice, WorkflowSchema},
};
use serde_json::json;

use super::*;

fn catalog(agent_id: &str, fork: bool, fork_at_message: bool) -> Value {
    json!({"catalog": {
        "agents": [{
            "id": agent_id, "executionPolicy": "conversation", "selectionLabel": "Model",
            "inputFormatByModel": {},
            "models": [
                {"value": "native-a", "label": "Native A", "rawModel": "native-a"},
                {"value": "native-b", "label": "Native B", "rawModel": "native-b"}
            ],
            "defaultModel": "native-a",
            "supportedPermissionModes": ["default", "acceptEdits", "bypassPermissions", "plan"],
            "supportedThinkingModes": ["none", "high"],
            "supportedProtocols": [], "acceptsApiProviderEndpoints": false,
            "requiresStrictModelDiscovery": false,
            "supportsFork": fork, "supportsForkAtMessage": fork_at_message,
            "defaultSettings": {"ownerId": agent_id, "schemaVersion": 1, "values": {}}
        }],
        "apiProviders": []
    }})
}

fn defaults(permission_mode: PermissionMode) -> RemoteExecutionDefaults {
    let mut global = default_execution_defaults();
    global.permission_mode = permission_mode;
    RemoteExecutionDefaults {
        global,
        by_agent: Default::default(),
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
        source: None,
    }
}

fn program(actions: Vec<WorkflowAction>) -> WorkflowProgram {
    WorkflowProgram {
        name: "Synthetic".into(),
        inputs: WorkflowSchema::new(),
        actions,
    }
}

fn target() -> WorkflowTarget {
    WorkflowTarget {
        executor_id: "local".into(),
        project_path: "/projects/synthetic".into(),
        agent_id: "agent-a".into(),
    }
}

fn preview(
    program: &WorkflowProgram,
    defaults: &RemoteExecutionDefaults,
    catalogs: &BTreeMap<(String, String), Value>,
) -> LaunchPreview {
    preview_for(program, &target(), defaults, catalogs)
}

fn preview_for(
    program: &WorkflowProgram,
    target: &WorkflowTarget,
    defaults: &RemoteExecutionDefaults,
    catalogs: &BTreeMap<(String, String), Value>,
) -> LaunchPreview {
    resolve_launch_preview(&PreviewContext {
        program,
        semantics: WorkflowSemanticsVersion::V1,
        target,
        defaults,
        catalogs,
        project_keys: &identity_project_keys(program, target),
        literals: &literals(),
        literal_commands: &BTreeMap::from([(
            ("local".to_owned(), "literal-a".to_owned()),
            vec!["bash".to_owned(), "zsh".to_owned()],
        )]),
        budget: &WorkflowBudget { max_launches: 6 },
    })
}

fn identity_project_keys(program: &WorkflowProgram, target: &WorkflowTarget) -> ProjectKeys {
    program
        .actions
        .iter()
        .filter(|action| action.kind != WorkflowActionKind::UserDecision)
        .map(|action| {
            let executor_id = action
                .settings
                .executor_id
                .clone()
                .unwrap_or_else(|| target.executor_id.clone());
            let requested = action
                .settings
                .project_path
                .clone()
                .unwrap_or_else(|| target.project_path.clone());
            let key = requested.trim_end_matches('/').to_owned();
            ((executor_id, requested), Ok(key))
        })
        .collect()
}

fn literals() -> BTreeMap<String, Result<LiteralAgent, String>> {
    BTreeMap::from([
        (
            "local".to_owned(),
            Ok(LiteralAgent {
                agent_id: "literal-a".into(),
                command_models: vec!["bash".into(), "zsh".into()],
            }),
        ),
        (
            "remote-b".to_owned(),
            Err("Executor remote-b has no literal Shell integration.".into()),
        ),
    ])
}

fn literal_catalog(models: &[&str], default_model: &str) -> Value {
    json!({"catalog": {
        "agents": [{
            "id": "literal-a", "executionPolicy": "literal", "selectionLabel": "Mode",
            "inputFormatByModel": {},
            "models": models
                .iter()
                .map(|model| json!({"value": model, "label": model}))
                .collect::<Vec<_>>(),
            "defaultModel": default_model,
            "supportedPermissionModes": [], "supportedThinkingModes": [],
            "supportedProtocols": [], "acceptsApiProviderEndpoints": false,
            "requiresStrictModelDiscovery": false,
            "supportsFork": false, "supportsForkAtMessage": false,
            "defaultSettings": {"ownerId": "literal-a", "schemaVersion": 1, "values": {}}
        }],
        "apiProviders": []
    }})
}

fn catalogs(entries: &[(&str, bool, bool)]) -> BTreeMap<(String, String), Value> {
    entries
        .iter()
        .map(|(id, fork, at_message)| {
            (
                ("local".to_owned(), (*id).to_owned()),
                catalog(id, *fork, *at_message),
            )
        })
        .collect()
}

#[test]
fn shows_every_inherited_setting_of_an_agent_action() {
    let program = program(vec![action("write", WorkflowActionKind::Agent)]);
    let preview = preview(
        &program,
        &defaults(PermissionMode::Default),
        &catalogs(&[("agent-a", true, true)]),
    );
    assert!(preview.is_launchable(), "{:?}", preview.diagnostics);
    assert!(!preview.requires_bypass_confirmation);
    let [shown] = preview.actions.as_slice() else {
        panic!("one action");
    };
    assert_eq!(
        shown.settings,
        WorkflowSettings {
            script_permissions: None,
            executor_id: Some("local".into()),
            project_path: Some("/projects/synthetic".into()),
            agent_id: Some("agent-a".into()),
            model: Some("native-a".into()),
            permission_mode: Some(PermissionMode::Default),
            thinking_mode: Some(ThinkingMode::None),
            api_provider_id: None,
            model_endpoint_id: None,
        }
    );
    assert_eq!(
        shown.inherited,
        [
            "executorId",
            "projectPath",
            "agentId",
            "model",
            "thinkingMode",
            "permissionMode"
        ]
    );
    assert_eq!(shown.max_activations, 6);
}

#[test]
fn an_inherited_bypass_default_requires_confirmation_instead_of_failing() {
    let mut explicit = action("explicit", WorkflowActionKind::Agent);
    explicit.settings.permission_mode = Some(PermissionMode::Plan);
    explicit.settings.model = Some("native-b".into());
    let program = program(vec![action("write", WorkflowActionKind::Agent), explicit]);
    let preview = preview(
        &program,
        &defaults(PermissionMode::BypassPermissions),
        &catalogs(&[("agent-a", true, true)]),
    );
    assert!(preview.is_launchable(), "{:?}", preview.diagnostics);
    assert!(preview.requires_bypass_confirmation);
    assert_eq!(
        preview.actions[0].settings.permission_mode,
        Some(PermissionMode::BypassPermissions)
    );
    assert!(
        preview.actions[0]
            .inherited
            .contains(&"permissionMode".to_owned())
    );
    assert_eq!(
        preview.actions[1].settings.permission_mode,
        Some(PermissionMode::Plan)
    );
    assert_eq!(
        preview.actions[1].settings.model.as_deref(),
        Some("native-b")
    );
    assert!(
        !preview.actions[1]
            .inherited
            .iter()
            .any(|field| field == "permissionMode" || field == "model")
    );
}

#[test]
fn binds_declared_targets_and_refuses_agents_missing_from_their_executor() {
    let mut elsewhere = action("elsewhere", WorkflowActionKind::Agent);
    elsewhere.settings.executor_id = Some("remote-b".into());
    elsewhere.settings.project_path = Some("/srv/other".into());
    let mut same = action("same", WorkflowActionKind::Agent);
    same.settings.project_path = Some("/projects/synthetic".into());
    let mut missing = action("missing", WorkflowActionKind::Agent);
    missing.settings.agent_id = Some("agent-missing".into());
    let mut fork = action("fork", WorkflowActionKind::Agent);
    fork.fork_sources = vec!["elsewhere".into()];
    let program = program(vec![elsewhere, same, missing, fork]);
    let mut available = catalogs(&[("agent-a", true, true)]);
    let without_remote = preview(&program, &defaults(PermissionMode::Default), &available);
    assert!(!without_remote.is_launchable());
    assert_eq!(
        without_remote
            .diagnostics
            .iter()
            .map(|diagnostic| diagnostic.message.as_str())
            .collect::<Vec<_>>(),
        [
            "Agent agent-a is not available on executor remote-b.",
            "Agent agent-missing is not available on executor local."
        ]
    );
    available.insert(
        ("remote-b".into(), "agent-a".into()),
        catalog("agent-a", true, true),
    );
    let with_remote = preview(&program, &defaults(PermissionMode::Default), &available);
    let shown = |id: &str| {
        with_remote
            .actions
            .iter()
            .find(|action| action.action_id == id)
            .unwrap()
    };
    assert_eq!(
        shown("elsewhere").settings.executor_id.as_deref(),
        Some("remote-b")
    );
    assert_eq!(
        shown("elsewhere").settings.project_path.as_deref(),
        Some("/srv/other")
    );
    assert!(
        !shown("elsewhere")
            .inherited
            .iter()
            .any(|field| field == "executorId" || field == "projectPath")
    );
    assert!(!shown("same").inherited.contains(&"projectPath".to_owned()));
    assert!(shown("same").inherited.contains(&"executorId".to_owned()));
    assert_eq!(
        with_remote.fork_pairs,
        [WorkflowForkPair {
            source_action_id: "elsewhere".into(),
            target_action_id: "fork".into(),
            status: WorkflowForkSupport::Refused,
            reason: Some("A fork must run on the executor of its source.".into()),
        }]
    );
}

#[test]
fn resolves_shell_to_an_offered_command_mode_and_charges_only_effects() {
    let mut shell = action("check", WorkflowActionKind::Shell);
    shell.script = Some("printf synthetic".into());
    let mut review = action("review", WorkflowActionKind::UserDecision);
    review.choices = vec![WorkflowChoice {
        id: "approved".into(),
        fields: WorkflowSchema::new(),
    }];
    let shell_program = program(vec![shell, review]);
    let mut catalogs = BTreeMap::new();
    catalogs.insert(
        ("local".to_owned(), "literal-a".to_owned()),
        literal_catalog(&["notes", "fish", "zsh", "bash"], "notes"),
    );
    let resolved = preview(
        &shell_program,
        &defaults(PermissionMode::Default),
        &catalogs,
    );
    assert!(resolved.is_launchable(), "{:?}", resolved.diagnostics);
    let [shell, review] = resolved.actions.as_slice() else {
        panic!("two actions");
    };
    assert_eq!(shell.script.as_deref(), Some("printf synthetic"));
    assert_eq!(shell.settings.executor_id.as_deref(), Some("local"));
    assert_eq!(shell.settings.agent_id.as_deref(), Some("literal-a"));
    assert_eq!(shell.settings.model.as_deref(), Some("zsh"));
    assert_eq!(shell.max_activations, 6);
    assert_eq!(review.settings, WorkflowSettings::default());
    assert!(review.inherited.is_empty());
    assert_eq!(review.max_activations, 0);
    catalogs.insert(
        ("local".to_owned(), "literal-a".to_owned()),
        literal_catalog(&["notes", "bash"], "bash"),
    );
    let chosen = preview(
        &shell_program,
        &defaults(PermissionMode::Default),
        &catalogs,
    );
    assert_eq!(chosen.actions[0].settings.model.as_deref(), Some("bash"));
    catalogs.insert(
        ("local".to_owned(), "literal-a".to_owned()),
        literal_catalog(&["notes", "notes-markdown"], "notes"),
    );
    let refused = preview(
        &shell_program,
        &defaults(PermissionMode::Default),
        &catalogs,
    );
    assert!(!refused.is_launchable());
    assert_eq!(
        refused.diagnostics[0].message,
        "Action check: executor local offers no Shell command mode."
    );
    let mut elsewhere = action("elsewhere", WorkflowActionKind::Shell);
    elsewhere.settings.executor_id = Some("remote-b".into());
    let missing = preview(
        &program(vec![elsewhere]),
        &defaults(PermissionMode::Default),
        &catalogs,
    );
    assert_eq!(
        missing.diagnostics[0].message,
        "Executor remote-b has no literal Shell integration."
    );
}

#[test]
fn classifies_each_declared_fork_pair_before_launch() {
    let write = action("write", WorkflowActionKind::Agent);
    let mut fix = action("fix", WorkflowActionKind::Agent);
    fix.fork_sources = vec!["write".into(), "fix".into(), "review".into()];
    let mut other = action("other", WorkflowActionKind::Agent);
    other.settings.agent_id = Some("agent-b".into());
    other.fork_sources = vec!["write".into()];
    let mut wider = action("wider", WorkflowActionKind::Agent);
    wider.settings.permission_mode = Some(PermissionMode::BypassPermissions);
    wider.fork_sources = vec!["write".into()];
    let mut moved = action("moved", WorkflowActionKind::Agent);
    moved.settings.project_path = Some("/projects/other".into());
    moved.fork_sources = vec!["write".into()];
    let review = action("review", WorkflowActionKind::UserDecision);
    let program = program(vec![write, fix, other, wider, moved, review]);
    let statuses = |catalogs: &BTreeMap<(String, String), Value>| {
        preview(&program, &defaults(PermissionMode::Default), catalogs)
            .fork_pairs
            .into_iter()
            .map(|pair| {
                (
                    format!("{}->{}", pair.source_action_id, pair.target_action_id),
                    pair.status,
                )
            })
            .collect::<Vec<_>>()
    };
    use WorkflowForkSupport::*;
    assert_eq!(
        statuses(&catalogs(&[
            ("agent-a", true, true),
            ("agent-b", true, true)
        ])),
        [
            ("write->fix".to_owned(), Supported),
            ("fix->fix".to_owned(), Supported),
            ("review->fix".to_owned(), Refused),
            ("write->other".to_owned(), Refused),
            ("write->wider".to_owned(), Refused),
            ("write->moved".to_owned(), Refused),
        ]
    );
    assert_eq!(
        statuses(&catalogs(&[
            ("agent-a", true, false),
            ("agent-b", true, false)
        ]))[0],
        ("write->fix".to_owned(), Refused)
    );
    assert_eq!(
        statuses(&catalogs(&[
            ("agent-a", false, false),
            ("agent-b", false, false)
        ]))[0],
        ("write->fix".to_owned(), Refused)
    );
}

fn codes(preview: &LaunchPreview) -> Vec<&str> {
    preview
        .diagnostics
        .iter()
        .map(|diagnostic| diagnostic.code.as_str())
        .collect()
}

#[test]
fn refuses_agent_actions_that_resolve_to_a_literal_integration() {
    let mut catalogs = catalogs(&[("agent-a", true, true)]);
    catalogs.insert(
        ("local".to_owned(), "literal-a".to_owned()),
        literal_catalog(&["notes", "bash"], "bash"),
    );
    let mut explicit = action("explicit", WorkflowActionKind::Agent);
    explicit.settings.agent_id = Some("literal-a".into());
    explicit.settings.model = Some("bash".into());
    let explicit_preview = preview(
        &program(vec![explicit]),
        &defaults(PermissionMode::Default),
        &catalogs,
    );
    assert!(!explicit_preview.is_launchable());
    assert_eq!(codes(&explicit_preview), ["workflow-agent-command-mode"]);
    assert_eq!(
        explicit_preview.diagnostics[0].message,
        "Action explicit: agent literal-a in mode bash on executor local runs literal Shell commands; declare a Shell action for commands or use a conversational agent."
    );
    let inherited_target = WorkflowTarget {
        agent_id: "literal-a".into(),
        ..target()
    };
    let mut fork = action("fork", WorkflowActionKind::Agent);
    fork.fork_sources = vec!["inherited".into()];
    let inherited_preview = preview_for(
        &program(vec![action("inherited", WorkflowActionKind::Agent), fork]),
        &inherited_target,
        &defaults(PermissionMode::Default),
        &catalogs,
    );
    assert!(!inherited_preview.is_launchable());
    assert_eq!(
        codes(&inherited_preview),
        ["workflow-agent-command-mode", "workflow-agent-command-mode"]
    );
    assert!(inherited_preview.resolved.is_empty());
    assert_eq!(
        inherited_preview.fork_pairs[0].status,
        WorkflowForkSupport::Refused
    );
    let mut notes = action("notes", WorkflowActionKind::Agent);
    notes.settings.agent_id = Some("literal-a".into());
    notes.settings.model = Some("notes".into());
    let notes_preview = preview(
        &program(vec![notes]),
        &defaults(PermissionMode::Default),
        &catalogs,
    );
    assert_eq!(codes(&notes_preview), ["workflow-agent-literal"]);
    assert!(
        !notes_preview.diagnostics[0]
            .message
            .contains("runs literal Shell commands")
    );
    assert!(
        notes_preview.diagnostics[0]
            .message
            .contains("is a literal integration, not a conversational agent")
    );
}

fn dense_program(actions: usize, id_bytes: usize) -> WorkflowProgram {
    let ids = (0..actions)
        .map(|index| format!("{index:0>width$}", width = id_bytes))
        .collect::<Vec<_>>();
    program(
        ids.iter()
            .map(|id| {
                let mut declared = action(id, WorkflowActionKind::Agent);
                declared.fork_sources = ids.clone();
                declared
            })
            .collect(),
    )
}

#[test]
fn expands_dense_fork_pairs_up_to_the_ceiling_and_refuses_beyond_it() {
    let available = catalogs(&[("agent-a", true, true)]);
    let at_limit = preview(
        &dense_program(32, 3),
        &defaults(PermissionMode::Default),
        &available,
    );
    assert!(at_limit.is_launchable(), "{:?}", at_limit.diagnostics);
    assert_eq!(at_limit.fork_pairs.len(), MAX_FORK_PAIRS);
    assert!(
        at_limit
            .fork_pairs
            .iter()
            .all(|pair| pair.status == WorkflowForkSupport::Supported && pair.reason.is_none())
    );
    let mut over = dense_program(32, 3);
    over.actions[0].fork_sources.push("000".into());
    let over_limit = preview(&over, &defaults(PermissionMode::Default), &available);
    assert!(!over_limit.is_launchable());
    assert!(over_limit.fork_pairs.is_empty());
    assert_eq!(codes(&over_limit), ["workflow-fork-pairs-limit"]);
    assert_eq!(
        over_limit.diagnostics[0].message,
        "The workflow declares 1025 fork sources; at most 1024 can be previewed."
    );
    let wide = preview(
        &dense_program(23, 200),
        &defaults(PermissionMode::Default),
        &available,
    );
    assert!(wide.fork_pairs.is_empty());
    assert_eq!(
        wide.diagnostics[0].message,
        "The workflow's fork pairs need 279312 bytes of detail; at most 262144 can be previewed."
    );
}

#[test]
fn collapses_repeated_fork_sources_and_keeps_refusal_feedback() {
    let write = action("write", WorkflowActionKind::Agent);
    let mut fix = action("fix", WorkflowActionKind::Agent);
    fix.fork_sources = vec!["write".into(), "write".into(), "missing".into()];
    let resolved = preview(
        &program(vec![write, fix]),
        &defaults(PermissionMode::Default),
        &catalogs(&[("agent-a", true, true)]),
    );
    assert_eq!(
        resolved
            .fork_pairs
            .iter()
            .map(|pair| (
                pair.source_action_id.as_str(),
                pair.status,
                pair.reason.as_deref()
            ))
            .collect::<Vec<_>>(),
        [
            ("write", WorkflowForkSupport::Supported, None),
            (
                "missing",
                WorkflowForkSupport::Refused,
                Some("The fork source or target could not be resolved.")
            ),
        ]
    );
    assert_eq!(
        resolved.fork_capabilities,
        BTreeMap::from([(("local".to_owned(), "agent-a".to_owned()), true)])
    );
}
