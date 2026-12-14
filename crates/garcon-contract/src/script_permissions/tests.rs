use serde_json::{from_value, json, to_value};

use super::*;
use ScriptPermissionKey as Key;
use ScriptPermissionValue::{Allow, Ask, Deny};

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
