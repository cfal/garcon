use serde_json::{from_value, json, to_value};

use super::*;
use ScriptPermissionKey as Key;
use ScriptPermissionValue::{Allow, Ask, Deny};

mod profiles;

#[test]
fn interactive_extensions_require_explicit_permission_and_respect_executor_limits() {
    let keys = [
        Key::ReadChatDetails,
        Key::AddRow,
        Key::AddRowOther,
        Key::ChatStatus,
        Key::DiscoverAgents,
        Key::ManageChats,
        Key::ReadSchedules,
        Key::ManageSchedules,
        Key::ExportChat,
        Key::ForkChat,
    ];
    let legacy = from_value(json!({
        "mode": "custom",
        "rules": {
            "schedule": "allow",
            "read_chat": "allow",
            "send_message": "allow",
            "copy_history": "allow"
        }
    }))
    .unwrap();
    let bypass = from_value(json!({"mode":"bypass"})).unwrap();
    let ask = ScriptDefaults::try_from(BTreeMap::from(keys.map(|key| (key, Ask)))).unwrap();
    let allow =
        ScriptPermissions::custom(keys.map(|key| (key, ScriptRuleOverride::Allow)).into()).unwrap();
    let defaults = ScriptDefaults::default();
    let resolve = |global: &ScriptDefaults,
                   permissions: &ScriptPermissions,
                   allow_workspace_reads,
                   profile| {
        resolve_script_policy(
            true,
            global,
            permissions,
            ExecutorScriptLimits {
                allow_workspace_reads,
            },
            profile,
        )
    };
    let interactive = ScriptTurnProfile::Interactive;
    let inherited = resolve(&defaults, &legacy, true, interactive);
    let unchanged = resolve(&defaults, &bypass, true, interactive);
    let approval = resolve(&ask, &ScriptPermissions::default(), true, interactive);
    let bypassed = resolve(&ask, &bypass, true, interactive);
    let limited = resolve(&defaults, &allow, false, interactive);
    let unattended = resolve(&defaults, &allow, true, ScriptTurnProfile::Unattended);
    for key in keys {
        assert_eq!(inherited[&key].global_value, Deny);
        assert_eq!(inherited[&key].value, Deny);
        assert_eq!(unchanged[&key].value, Deny);
        assert_eq!(approval[&key].value, Ask);
        assert_eq!(bypassed[&key].value, Allow);
        assert_eq!(unattended[&key].value, Deny);
        assert_eq!(
            unattended[&key].constraint,
            Some(ScriptRuleConstraint::TurnProfile)
        );
        if key == Key::AddRow {
            assert_eq!(limited[&key].value, Allow);
            assert_eq!(limited[&key].constraint, None);
        } else {
            assert_eq!(limited[&key].value, Deny);
            assert_eq!(
                limited[&key].constraint,
                Some(ScriptRuleConstraint::ExecutorLimit)
            );
        }
    }
}

#[test]
fn chat_details_require_both_read_permissions() {
    let keys = [Key::ReadChat, Key::ReadChatDetails];
    for (read, details, expected) in [
        (Allow, Deny, Deny),
        (Deny, Allow, Deny),
        (Allow, Ask, Ask),
        (Ask, Allow, Ask),
        (Allow, Allow, Allow),
    ] {
        let defaults: ScriptDefaults = from_value(json!({
            "read_chat": read,
            "read_chat_details": details,
        }))
        .unwrap();
        let policy = resolve_script_policy(
            true,
            &defaults,
            &ScriptPermissions::default(),
            ExecutorScriptLimits {
                allow_workspace_reads: true,
            },
            ScriptTurnProfile::Interactive,
        );
        assert_eq!(required_script_permission(&policy, &keys), expected);
        assert_eq!(required_script_permission(&policy, &[Key::ReadChat]), read);
    }
}

#[test]
fn bypass_only_replaces_global_ask_and_cannot_override_a_ceiling() {
    let global = ScriptDefaults::default();
    let bypass = from_value(json!({"mode":"bypass"})).unwrap();
    let policy = resolve_script_policy(
        true,
        &global,
        &bypass,
        ExecutorScriptLimits::default(),
        ScriptTurnProfile::Interactive,
    );
    assert_eq!(policy[&Key::ChangeTarget].value, Allow);
    assert_eq!(policy[&Key::ChangeTarget].global_value, Ask);
    assert_eq!(policy[&Key::ReadChat].value, Deny);
    assert_eq!(
        policy[&Key::ReadChat].constraint,
        Some(ScriptRuleConstraint::ExecutorLimit)
    );
}

#[test]
fn custom_ask_can_opt_into_global_deny_but_only_when_the_origin_allows_it() {
    let limits = ExecutorScriptLimits {
        allow_workspace_reads: true,
    };
    let global = ScriptDefaults::default();
    let custom =
        from_value(json!({"mode":"custom","rules":{"read_chat":"ask","send_message":"deny"}}))
            .unwrap();
    let policy = |profile| resolve_script_policy(true, &global, &custom, limits, profile);
    let interactive = policy(ScriptTurnProfile::Interactive);
    assert_eq!(
        required_script_permission(&interactive, &[Key::ReadChat]),
        Ask
    );
    assert_eq!(
        required_script_permission(&interactive, &[Key::ReadChat, Key::SendMessage]),
        Deny
    );
    assert_eq!(required_script_permission(&interactive, &[]), Deny);
    assert_eq!(interactive[&Key::ReadChat].global_value, Deny);
    assert_eq!(
        policy(ScriptTurnProfile::Unattended)[&Key::ReadChat].value,
        Deny
    );
    assert_eq!(
        policy(ScriptTurnProfile::EmitOnly)[&Key::ChatId].value,
        Deny
    );
}

#[test]
fn delegation_compares_effective_rules_and_workflow_child_custom_omissions_deny() {
    let global = ScriptDefaults::default();
    let limits = ExecutorScriptLimits {
        allow_workspace_reads: true,
    };
    let parent = from_value(json!({"mode":"custom","rules":{"read_tickets":"deny"}})).unwrap();
    let child = ScriptPermissions::workflow_child(
        from_value(
            json!({"mode":"custom","rules":{"read_tickets":"allow","send_message":"global"}}),
        )
        .unwrap(),
    );
    let resolve = |permissions| {
        resolve_script_policy(
            true,
            &global,
            permissions,
            limits,
            ScriptTurnProfile::Interactive,
        )
    };
    let child = resolve(&child);
    assert_eq!(child[&Key::ReadTickets].value, Allow);
    assert_eq!(child[&Key::SendMessage].value, Allow);
    assert_eq!(child[&Key::WriteTickets].value, Deny);
    assert!(!is_script_policy_narrower(&resolve(&parent), &child));
    assert!(is_script_policy_narrower(
        &resolve(&parent),
        &resolve(&ScriptPermissions::OFF)
    ));
}

#[test]
fn invalid_policy_shapes_and_unsupported_asks_are_refused() {
    for value in [
        json!({"mode":"custom","rules":{"persist":"ask"}}),
        json!({"mode":"custom","rules":{"unknown_rule":"allow"}}),
        json!({"mode":"off","rules":{}}),
        json!({"mode":"off","rules":null}),
    ] {
        assert!(from_value::<ScriptPermissions>(value).is_err());
    }
    assert!(from_value::<ScriptDefaults>(json!({"chat_id":"ask"})).is_err());
    assert!(
        from_value::<CliPermissions>(json!({"mode":"custom","rules":{"execution":"ask"}})).is_err()
    );
    assert!(from_value::<CliPermissions>(json!({"mode":"full","scope":"this-executor"})).is_err());
}

#[test]
fn cli_migration_preserves_broad_grants_without_adding_management() {
    let global = CliDefaults::default();
    let off = CliPermissions::from_legacy(false);
    assert_eq!(to_value(&off).unwrap(), json!({"mode":"off"}));
    assert!(!off.resolve(&global, true).allows_management);
    let full = CliPermissions::from_legacy(true).resolve(&global, false);
    assert!(!full.allows_management);
    assert!(full.scope.allows("executor-a", "executor-b"));
    assert!(
        CliPermissionKey::ALL
            .into_iter()
            .all(|key| full.allows(key))
    );
}

#[test]
fn cli_custom_rules_are_independent_of_scope_and_global_is_default_deny() {
    let defaults =
        from_value(json!({"rules":{"chat_metadata":"allow"},"scope":"all-executors"})).unwrap();
    let custom: CliPermissions =
        from_value(json!({"mode":"custom","rules":{"transcripts":"allow"}})).unwrap();
    let effective = custom.resolve(&defaults, false);
    assert!(effective.allows(CliPermissionKey::ChatMetadata));
    assert!(effective.allows(CliPermissionKey::Transcripts));
    assert!(!effective.allows(CliPermissionKey::WorkspaceRead));
    assert!(effective.scope.allows("executor-a", "executor-a"));
    assert!(!effective.scope.allows("executor-a", "executor-b"));
    let inherited: CliPermissions = from_value(json!({"mode":"global"})).unwrap();
    assert!(
        inherited
            .resolve(&defaults, false)
            .scope
            .allows("executor-a", "executor-b")
    );
    assert!(
        !inherited
            .resolve(&CliDefaults::default(), false)
            .allows(CliPermissionKey::ChatMetadata)
    );
}

#[test]
fn chat_rules_reject_unknown_names_and_authorize_deletion_independently() {
    for key in [
        "start_agent",
        "resume_agent",
        "children",
        "stop_agent",
        "remove_agent",
    ] {
        let rules = json!({(key):"deny"});
        assert!(from_value::<ScriptDefaults>(rules.clone()).is_err());
        assert!(from_value::<ScriptPermissions>(json!({"mode":"custom","rules":rules})).is_err());
    }
    assert_eq!(Key::DeleteChat.default_value(), Ask);
    let rules = json!({"stop_chat":"deny","delete_chat":"allow"});
    let defaults: ScriptDefaults = from_value(rules).unwrap();
    assert_eq!(defaults.get(Key::StopChat), Deny);
    assert_eq!(defaults.get(Key::DeleteChat), Allow);
}

#[test]
fn direct_child_rules_are_independent_and_unattended_archive_requires_allow() {
    let resolve = |permissions: &ScriptPermissions, profile| {
        resolve_script_policy(
            true,
            &ScriptDefaults::default(),
            permissions,
            ExecutorScriptLimits {
                allow_workspace_reads: false,
            },
            profile,
        )
    };
    let archive = [Key::WatchTurns, Key::RetireChild];
    let global = ScriptPermissions::default();
    let interactive = resolve(&global, ScriptTurnProfile::Interactive);
    assert_eq!(required_script_permission(&interactive, &archive), Ask);
    let unattended = resolve(&global, ScriptTurnProfile::Unattended);
    assert_eq!(unattended[&Key::ReplyParent].value, Allow);
    assert_eq!(unattended[&Key::WatchTurns].value, Allow);
    assert_eq!(required_script_permission(&unattended, &archive), Deny);
    let custom =
        from_value(json!({"mode":"custom","rules":{"reply_parent":"ask","retire_child":"allow"}}))
            .unwrap();
    let allowed = resolve(&custom, ScriptTurnProfile::Unattended);
    assert_eq!(allowed[&Key::ReplyParent].value, Deny);
    assert_eq!(required_script_permission(&allowed, &archive), Allow);
    assert_eq!(allowed[&Key::DeleteChat].value, Deny);
}

#[test]
fn denial_cause_follows_precedence_and_canonical_key_order() {
    let resolve =
        |enabled: bool, limits: ExecutorScriptLimits, profile, rules: serde_json::Value| {
            let permissions: ScriptPermissions =
                from_value(json!({ "mode": "custom", "rules": rules })).unwrap();
            resolve_script_policy(
                enabled,
                &ScriptDefaults::default(),
                &permissions,
                limits,
                profile,
            )
        };
    let default_limits = ExecutorScriptLimits::default();
    let read_chat = [Key::ReadChat];
    assert_eq!(
        script_policy_denial_cause(
            &resolve(
                false,
                default_limits,
                ScriptTurnProfile::Interactive,
                json!({"read_chat":"allow"})
            ),
            &read_chat,
        ),
        Some(DenialCause::WorkspaceDisabled)
    );
    assert_eq!(
        script_policy_denial_cause(
            &resolve(
                true,
                default_limits,
                ScriptTurnProfile::Interactive,
                json!({"read_chat":"allow"})
            ),
            &read_chat,
        ),
        Some(DenialCause::ExecutorLimit)
    );
    assert_eq!(
        script_policy_denial_cause(
            &resolve(
                true,
                ExecutorScriptLimits {
                    allow_workspace_reads: true
                },
                ScriptTurnProfile::Interactive,
                json!({"read_chat":"allow"}),
            ),
            &read_chat,
        ),
        None
    );
    assert_eq!(
        script_policy_denial_cause(
            &resolve(
                true,
                ExecutorScriptLimits {
                    allow_workspace_reads: true
                },
                ScriptTurnProfile::Unattended,
                json!({"add_row":"allow"}),
            ),
            &[Key::AddRow],
        ),
        Some(DenialCause::TurnProfile)
    );
    assert_eq!(
        script_policy_denial_cause(
            &resolve(
                true,
                ExecutorScriptLimits {
                    allow_workspace_reads: true,
                },
                ScriptTurnProfile::Interactive,
                json!({"read_chat":"deny"}),
            ),
            &read_chat,
        ),
        Some(DenialCause::Rule)
    );
    let combined = resolve(
        true,
        ExecutorScriptLimits {
            allow_workspace_reads: true,
        },
        ScriptTurnProfile::Interactive,
        json!({"fork_chat":"deny","copy_history":"deny"}),
    );
    assert_eq!(
        script_policy_denial_cause(&combined, &[Key::ForkChat, Key::CopyHistory]),
        Some(DenialCause::Rule)
    );
    let mixed = resolve(
        true,
        ExecutorScriptLimits {
            allow_workspace_reads: true,
        },
        ScriptTurnProfile::Interactive,
        json!({"read_chat":"deny","read_chat_details":"allow"}),
    );
    assert_eq!(
        script_policy_denial_cause(&mixed, &[Key::ReadChatDetails, Key::ReadChat]),
        Some(DenialCause::Rule)
    );
    assert_eq!(
        script_policy_denial_cause(
            &resolve(
                true,
                default_limits,
                ScriptTurnProfile::Interactive,
                json!({"start_chat":"allow","copy_history":"deny"}),
            ),
            &[Key::StartChat, Key::CopyHistory],
        ),
        Some(DenialCause::Rule)
    );
    assert_eq!(
        script_policy_denial_cause(
            &resolve(
                true,
                default_limits,
                ScriptTurnProfile::Interactive,
                json!({"start_chat":"allow","copy_history":"ask"}),
            ),
            &[Key::StartChat, Key::CopyHistory],
        ),
        None
    );
}

#[test]
fn executor_cli_review_is_optional_on_the_wire_and_preserves_exact_defaults() {
    let mut body = json!({
        "policyRevision": "revision",
        "scriptLimits": ExecutorScriptLimits::default(),
        "cliPermissions": {"mode": "global"},
        "allowExecutorManagement": false
    });
    let request: SetExecutorScriptPermissionsRequest = from_value(body.clone()).unwrap();
    assert_eq!(request.reviewed_cli_defaults, None);
    assert_eq!(to_value(request).unwrap(), body);
    let defaults = CliDefaults {
        rules: [(CliPermissionKey::Control, CliPermissionValue::Deny)].into(),
        scope: CliTargetScope::AllExecutors,
    };
    body["reviewedCliDefaults"] = to_value(&defaults).unwrap();
    let request: SetExecutorScriptPermissionsRequest = from_value(body.clone()).unwrap();
    assert_eq!(request.reviewed_cli_defaults, Some(defaults));
    assert_eq!(to_value(request).unwrap(), body);
}

#[test]
fn custom_cli_inherits_only_missing_or_global_rules() {
    let mut rules: std::collections::BTreeMap<_, _> = CliPermissionKey::ALL
        .into_iter()
        .map(|key| (key, CliRuleOverride::Deny))
        .collect();
    let custom = |rules: &std::collections::BTreeMap<CliPermissionKey, CliRuleOverride>| {
        from_value::<CliPermissions>(json!({"mode":"custom","rules":rules})).unwrap()
    };
    assert!(!custom(&rules).inherits_defaults());
    rules.insert(CliPermissionKey::Execution, CliRuleOverride::Global);
    assert!(custom(&rules).inherits_defaults());
    rules.remove(&CliPermissionKey::Execution);
    assert!(custom(&rules).inherits_defaults());
}
