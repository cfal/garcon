use serde_json::{from_value, json, to_value};

use super::*;
use ScriptPermissionKey as Key;
use ScriptPermissionValue::{Allow, Ask, Deny};

#[test]
fn restriction_coverage_matches_normalized_intersection() {
    let custom = |rules| ScriptPermissions {
        mode: ScriptPermissionMode::Custom,
        rules: Some(rules),
    };
    let policies = [
        ScriptPermissions::OFF,
        ScriptPermissions::default(),
        custom(BTreeMap::new()),
        custom(BTreeMap::from([(Key::WriteTickets, Allow)])),
        custom(BTreeMap::from([(Key::WriteTickets, Ask)])),
        custom(BTreeMap::from([(Key::WriteTickets, Deny)])),
        custom(BTreeMap::from([
            (Key::WriteTickets, Ask),
            (Key::ReadChat, Deny),
        ])),
        custom(Key::ALL.into_iter().map(|key| (key, Allow)).collect()),
        custom(Key::ALL.into_iter().map(|key| (key, Deny)).collect()),
    ];
    for request in &policies {
        let normalized = request.intersect(request);
        for limit in &policies {
            assert_eq!(
                limit.covers(request),
                limit.intersect(&normalized) == normalized,
                "limit {limit:?}, request {request:?}"
            );
        }
    }
}

#[test]
fn executor_rules_require_complete_supported_choices() {
    let mut data = to_value(ExecutorScriptRules::standard()).unwrap();
    assert_eq!(
        from_value::<ExecutorScriptRules>(data.clone()).unwrap(),
        ExecutorScriptRules::standard()
    );
    data["rules"]["chat_id"] = json!("ask");
    assert!(from_value::<ExecutorScriptRules>(data.clone()).is_err());
    data["rules"].as_object_mut().unwrap().remove("chat_id");
    assert!(from_value::<ExecutorScriptRules>(data).is_err());
}

#[test]
fn a_saved_change_target_entry_is_ignored_and_other_unknown_rules_fail() {
    let restriction = json!({"mode":"custom","rules":{"read_chat":"deny","start_chat":"allow"}});
    let plain: ScriptPermissions = from_value(restriction.clone()).unwrap();
    for entry in ["allow", "ask", "deny"] {
        let mut stored = restriction.clone();
        stored["rules"]["change_target"] = json!(entry);
        let read: ScriptPermissions = from_value(stored).unwrap();
        assert_eq!(read, plain);
        assert_eq!(json!(read), restriction);
    }
    let standard = to_value(ExecutorScriptRules::standard()).unwrap();
    for entry in ["allow", "deny"] {
        let mut stored = standard.clone();
        stored["rules"]["change_target"] = json!(entry);
        assert_eq!(
            from_value::<ExecutorScriptRules>(stored).unwrap(),
            ExecutorScriptRules::standard()
        );
    }
    for unknown in [
        json!({"mode":"custom","rules":{"retired_rule":"allow"}}),
        json!({"mode":"custom","rules":{"change_target":"allow","retired_rule":"deny"}}),
    ] {
        assert!(from_value::<ScriptPermissions>(unknown).is_err());
    }
    let mut stored = to_value(ExecutorScriptRules::standard()).unwrap();
    stored["rules"]["retired_rule"] = json!("deny");
    assert!(from_value::<ExecutorScriptRules>(stored).is_err());
}

#[test]
fn privileged_default_allows_every_rule_on_the_originating_executor() {
    let privileged = ExecutorScriptRules::default();
    assert_eq!(privileged, ExecutorScriptRules::privileged());
    assert_eq!(privileged.scope, ExecutorScope::ThisExecutor);
    assert_eq!(privileged.rules.len(), Key::ALL.len());
    for key in Key::ALL {
        assert_eq!(privileged.rules[&key], Allow);
    }
    assert_ne!(privileged, ExecutorScriptRules::standard());
    assert_ne!(privileged, ExecutorScriptRules::read_only());
}

#[test]
fn standard_keeps_reads_and_launches_only_narrow() {
    let read = ExecutorScriptRules::read_only();
    let standard = ExecutorScriptRules::standard();
    for key in Key::ALL {
        assert!(standard.rules[&key] >= read.rules[&key]);
    }
    assert_eq!(read.rules[&Key::ReadChat], Allow);
    assert_eq!(standard.rules[&Key::StartChat], Ask);
    for mode in ["global", "bypass"] {
        assert!(from_value::<ScriptPermissions>(json!({"mode":mode})).is_err());
    }
    let presets: serde_json::Value = garcon_js::json::from_str(include_str!(
        "../../../../contract/__tests__/script-presets.json"
    ))
    .unwrap();
    assert_eq!(json!(read.rules), presets["readOnly"]);
    assert_eq!(json!(standard.rules), presets["standard"]);
    let cap = from_value::<ScriptPermissions>(
        json!({"mode":"custom","rules":{"read_chat":"deny","delete_chat":"allow"}}),
    )
    .unwrap();
    let policy = resolve_script_policy(
        &standard,
        &cap.intersect(&ScriptPermissions::default()),
        ScriptTurnProfile::Interactive,
    );
    assert_eq!(policy[&Key::StartChat].value, Ask);
    assert_eq!(policy[&Key::DeleteChat].value, Deny);
    assert_eq!(policy[&Key::ReadChat].value, Deny);
    assert_eq!(
        required_script_permission(&policy, &[Key::ReadChat, Key::ReadChatDetails]),
        Deny
    );
    assert_eq!(
        script_policy_denial_cause(&policy, &[Key::ReadChat]),
        Some(DenialCause::Rule)
    );
    assert!(!ExecutorScope::ThisExecutor.allows("a", "b"));
    assert!(ExecutorScope::Direct.allows("a", "b"));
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
fn cli_scope_never_grants_an_action() {
    for scope in ["this-executor", "all-executors"] {
        let defaults: CliDefaults =
            from_value(json!({"rules":{"chat_metadata":"allow"},"scope":scope})).unwrap();
        let custom = CliPermissions::from_defaults(&defaults);
        assert!(custom.is_complete());
        let effective = custom.resolve(&CliDefaults::default(), false);
        assert!(effective.allows(CliPermissionKey::ChatMetadata));
        assert!(!effective.allows(CliPermissionKey::Execution));
        assert!(!effective.allows(CliPermissionKey::WorkspaceRead));
        assert_eq!(effective.scope.allows("a", "b"), scope == "all-executors");
    }
    assert!(from_value::<CliPermissions>(json!({"mode":"global"})).is_err());
}

#[test]
fn shared_scope_by_itself_does_not_activate_cli() {
    let initial: CliDefaults =
        from_value(json!({"scope":"all-executors","rules":{"workspace_read":"allow"}})).unwrap();
    let effective = CliPermissions::from_defaults(&initial).resolve(&CliDefaults::default(), true);
    assert!(!effective.has_actions());
    assert!(!effective.allows_management);
}
