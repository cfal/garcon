use serde_json::{from_value, json, to_value};

use super::*;
use ScriptPermissionKey as Key;
use ScriptPermissionValue::{Allow, Ask, Deny};

fn custom(rules: &[(Key, ScriptPermissionValue)]) -> ScriptPermissions {
    ScriptPermissions::Custom(ScriptRules {
        rules: rules.iter().copied().collect(),
    })
}

fn limit(preset: ScriptPreset) -> ExecutorScriptRules {
    ExecutorScriptRules::preset(preset)
}

#[test]
fn presets_match_the_shared_table() {
    let presets: serde_json::Value = garcon_js::json::from_str(include_str!(
        "../../../../contract/__tests__/script-presets.json"
    ))
    .unwrap();
    for (preset, name) in [
        (ScriptPreset::ReadOnly, "readOnly"),
        (ScriptPreset::Standard, "standard"),
        (ScriptPreset::Privileged, "privileged"),
    ] {
        let table: BTreeMap<_, _> = Key::ALL
            .into_iter()
            .map(|key| (key, preset.value(key)))
            .collect();
        assert_eq!(json!(table), presets[name], "{preset:?}");
    }
    for key in Key::ALL {
        assert!(ScriptPreset::Standard.value(key) >= ScriptPreset::ReadOnly.value(key));
        assert_eq!(ScriptPreset::Off.value(key), Deny);
    }
    assert_eq!(ScriptPreset::Standard.value(Key::RunChildChats), Ask);
    assert_eq!(ScriptPreset::Standard.value(Key::ArchiveChildChat), Allow);
}

#[test]
fn a_limit_is_a_preset_name_or_custom_rules_with_deny_for_a_missing_rule() {
    let read_only: ScriptLimit = from_value(json!("read-only")).unwrap();
    assert_eq!(read_only, ScriptLimit::Preset(ScriptPreset::ReadOnly));
    assert_eq!(to_value(&read_only).unwrap(), json!("read-only"));
    let custom: ScriptLimit =
        from_value(json!({"rules": {"send_message": "ask", "reply_parent": "allow"}})).unwrap();
    assert_eq!(custom.value(Key::SendMessage), Ask);
    assert_eq!(custom.value(Key::ReplyParent), Allow);
    assert_eq!(custom.value(Key::ReadChats), Deny);
    assert_eq!(custom.value(Key::Workflows), Deny);
    assert_eq!(
        to_value(&custom).unwrap(),
        json!({"rules": {"send_message": "ask", "reply_parent": "allow"}})
    );
    assert!(ScriptLimit::Preset(ScriptPreset::Off).is_off());
    assert!(
        !from_value::<ScriptLimit>(json!({"rules": {}}))
            .unwrap()
            .is_off()
    );
    for unknown in [
        json!("admin"),
        json!({"mode": "custom", "rules": {"send_message": "allow"}}),
        json!({"rules": {"send_message": "allow"}, "scope": "direct"}),
        json!({"rules": {"retired_rule": "allow"}}),
        json!({"rules": {"send_message": "global"}}),
        json!({"send_message": "allow"}),
        json!({}),
        json!(["send_message"]),
        json!(null),
    ] {
        assert!(
            from_value::<ScriptLimit>(unknown.clone()).is_err(),
            "{unknown}"
        );
    }
}

#[test]
fn a_chat_setting_can_follow_its_executor_and_off_turns_script_off() {
    let executor: ScriptPermissions = from_value(json!("executor")).unwrap();
    assert_eq!(executor, ScriptPermissions::default());
    assert_eq!(to_value(&executor).unwrap(), json!("executor"));
    assert_eq!(to_value(&ScriptPermissions::OFF).unwrap(), json!("off"));
    assert!(ScriptPermissions::OFF.is_off());
    assert!(!custom(&[]).is_off());
    for old in [
        json!({"mode": "executor"}),
        json!({"mode": "off"}),
        json!({"mode": "custom"}),
        json!({"mode": "custom", "rules": {"send_message": "allow"}}),
        json!("global"),
    ] {
        assert!(
            from_value::<ScriptPermissions>(old.clone()).is_err(),
            "{old}"
        );
    }
}

#[test]
fn requested_permissions_take_a_preset_or_a_plain_dictionary_of_rules() {
    let preset: RequestedScriptPermissions = from_value(json!("standard")).unwrap();
    assert_eq!(preset.0, ScriptLimit::Preset(ScriptPreset::Standard));
    assert_eq!(to_value(&preset).unwrap(), json!("standard"));
    let rules = json!({"read_chats": "allow", "reply_parent": "allow"});
    let custom: RequestedScriptPermissions = from_value(rules.clone()).unwrap();
    assert_eq!(custom.0.value(Key::ReadChats), Allow);
    assert_eq!(custom.0.value(Key::RunChildChats), Deny);
    assert_eq!(to_value(&custom).unwrap(), rules);
    assert_eq!(
        from_value::<RequestedScriptPermissions>(json!({}))
            .unwrap()
            .0
            .value(Key::ReadChats),
        Deny
    );
    for unknown in [
        json!({"mode": "executor"}),
        json!({"mode": "custom", "rules": {"read_chats": "allow"}}),
        json!({"rules": {"read_chats": "allow"}}),
        json!("executor"),
        json!("admin"),
        json!({"retired_rule": "allow"}),
        json!({"read_chats": "allow", "retired_rule": "deny"}),
        json!({"read_chats": "bypass"}),
        json!({"read_chats": null}),
        json!(null),
    ] {
        assert!(
            from_value::<RequestedScriptPermissions>(unknown.clone()).is_err(),
            "{unknown}"
        );
    }
}

#[test]
fn an_executor_stores_its_scope_and_limit() {
    let rules = ExecutorScriptRules {
        scope: ExecutorScope::Direct,
        limit: from_value(json!({"rules": {"read_chats": "allow"}})).unwrap(),
    };
    assert_eq!(
        from_value::<ExecutorScriptRules>(to_value(rules.clone()).unwrap()).unwrap(),
        rules
    );
    for old in [
        json!({"scope": "direct", "rules": {"read_chats": "allow"}}),
        json!({"scope": "direct", "rules": {"read_chats": "allow", "change_target": "allow"}}),
        json!({"scope": "direct"}),
        json!({"scope": "direct", "limit": "off", "rules": {}}),
        json!({"scope": "everywhere", "limit": "off"}),
        json!({"limit": "off"}),
    ] {
        assert!(
            from_value::<ExecutorScriptRules>(old.clone()).is_err(),
            "{old}"
        );
    }
    assert!(from_value::<ExecutorScriptRules>(json!({"scope": "direct", "limit": "off"})).is_ok());
}

#[test]
fn privileged_default_is_scoped_to_the_originating_executor() {
    let privileged = ExecutorScriptRules::default();
    assert_eq!(privileged, limit(ScriptPreset::Privileged));
    assert_eq!(privileged.scope, ExecutorScope::ThisExecutor);
    assert_ne!(privileged, limit(ScriptPreset::Standard));
    assert_ne!(privileged, limit(ScriptPreset::ReadOnly));
    assert!(!ExecutorScope::ThisExecutor.allows("a", "b"));
    assert!(ExecutorScope::Direct.allows("a", "b"));
}

#[test]
fn a_limit_covers_only_narrower_requests() {
    let standard = limit(ScriptPreset::Standard).limit;
    assert!(
        !ScriptLimit::Preset(ScriptPreset::Off).covers(&from_value(json!({"rules": {}})).unwrap())
    );
    assert!(standard.covers(&standard));
    assert!(standard.covers(&ScriptLimit::Preset(ScriptPreset::ReadOnly)));
    assert!(standard.covers(&ScriptLimit::Preset(ScriptPreset::Off)));
    assert!(!standard.covers(&ScriptLimit::Preset(ScriptPreset::Privileged)));
    assert!(!standard.covers(&from_value(json!({"rules": {"run_child_chats": "allow"}})).unwrap()));
    assert!(standard.covers(&from_value(json!({"rules": {}})).unwrap()));
}

#[test]
fn intersect_keeps_the_stricter_value_and_preserves_custom_limits() {
    let standard = ScriptPermissions::from(ScriptPreset::Standard);
    let read_only = ScriptPermissions::from(ScriptPreset::ReadOnly);
    assert_eq!(standard.intersect(&ScriptPermissions::default()), standard);
    assert_eq!(ScriptPermissions::default().intersect(&standard), standard);
    assert_eq!(
        standard.intersect(&read_only),
        read_only,
        "Deny wins over Ask, then Allow"
    );
    assert_eq!(
        read_only.intersect(&ScriptPermissions::OFF),
        ScriptPermissions::OFF
    );
    let messages = custom(&[(Key::SendMessage, Ask)]);
    let narrowed = standard.intersect(&messages);
    assert_eq!(narrowed.narrowing(Key::SendMessage), Ask);
    assert_eq!(
        narrowed.narrowing(Key::ReplyParent),
        Deny,
        "a missing rule is denied"
    );
    assert_eq!(narrowed.narrowing(Key::ReadChats), Deny);
    let chats = custom(&[(Key::ReadChats, Allow), (Key::ReadTickets, Allow)]);
    for limit in [
        read_only.intersect(&chats),
        chats.intersect(&read_only),
        chats.intersect(&chats),
    ] {
        assert!(matches!(limit, ScriptPermissions::Custom(_)));
        for key in Key::ALL {
            assert_eq!(limit.narrowing(key), read_only.narrowing(key));
        }
    }
    let mut replies = custom(&[(Key::ReplyParent, Allow)]);
    if let ScriptPermissions::Custom(rules) = &mut replies {
        rules.rules.insert(Key::RunChildChats, Allow);
        rules.rules.insert(Key::ArchiveChildChat, Allow);
    }
    let narrowed = standard.intersect(&replies);
    assert_eq!(narrowed.narrowing(Key::RunChildChats), Ask);
    assert_eq!(narrowed.narrowing(Key::ReplyParent), Allow);
    assert_eq!(
        narrowed.narrowing(Key::DeleteChildChat),
        Deny,
        "a rule the custom setting leaves out is denied"
    );
}

#[test]
fn off_refuses_everything_and_custom_keeps_script_on_with_ruleless_calls() {
    let off = resolve_script_policy(
        &limit(ScriptPreset::Privileged),
        &ScriptPermissions::OFF,
        ScriptTurnProfile::Interactive,
    );
    assert!(!off.enabled);
    assert_eq!(script_policy_permission(&off, &[]), Err(DenialCause::Rule));
    assert_eq!(
        script_policy_permission(&off, &[Key::ReadChats]),
        Err(DenialCause::Rule)
    );
    let executor_off = resolve_script_policy(
        &limit(ScriptPreset::Off),
        &ScriptPermissions::default(),
        ScriptTurnProfile::Interactive,
    );
    assert!(!executor_off.enabled);
    assert_eq!(json!(executor_off.enabled), json!(false));

    let empty = custom(&[]);
    let policy = resolve_script_policy(
        &limit(ScriptPreset::Privileged),
        &empty,
        ScriptTurnProfile::Unattended,
    );
    assert!(policy.enabled);
    assert_eq!(script_policy_permission(&policy, &[]), Ok(Allow));
    for key in Key::ALL {
        assert_eq!(
            script_policy_permission(&policy, &[key]),
            Err(DenialCause::Rule),
            "{key:?}"
        );
    }
    assert_eq!(
        json!(policy.rules[&Key::ReadChats]),
        json!({"value": "deny"})
    );
}

#[test]
fn allow_ask_and_deny_mean_the_same_in_every_turn() {
    let settings = custom(&[
        (Key::RunChildChats, Ask),
        (Key::ArchiveChat, Allow),
        (Key::Schedules, Ask),
        (Key::Workflows, Ask),
        (Key::ManageChats, Allow),
        (Key::ForkChat, Ask),
        (Key::ReadChats, Allow),
    ]);
    for (profile, ask, constraint) in [
        (ScriptTurnProfile::Interactive, Ask, None),
        (
            ScriptTurnProfile::Unattended,
            Deny,
            Some(ScriptRuleConstraint::TurnProfile),
        ),
    ] {
        let policy = resolve_script_policy(&limit(ScriptPreset::Privileged), &settings, profile);
        assert_eq!(policy.rules[&Key::RunChildChats].value, ask);
        assert_eq!(policy.rules[&Key::RunChildChats].constraint, constraint);
        assert_eq!(
            policy.rules[&Key::ArchiveChat],
            EffectiveScriptRule {
                value: Allow,
                constraint: None
            }
        );
        assert_eq!(
            script_policy_permission(&policy, &[Key::RunChildChats]),
            constraint.map_or(Ok(Ask), |_| Err(DenialCause::TurnProfile))
        );
        assert_eq!(
            script_policy_permission(&policy, &[Key::ArchiveChat]),
            Ok(Allow)
        );
        assert_eq!(
            script_policy_permission(&policy, &[Key::Schedules, Key::ArchiveChat]),
            constraint.map_or(Ok(Ask), |_| Err(DenialCause::TurnProfile)),
            "one decision for the stricter rule"
        );
    }
    let emit_only = resolve_script_policy(
        &limit(ScriptPreset::Privileged),
        &settings,
        ScriptTurnProfile::EmitOnly,
    );
    assert!(emit_only.enabled);
    assert_eq!(
        emit_only.rules[&Key::ArchiveChat],
        EffectiveScriptRule {
            value: Deny,
            constraint: Some(ScriptRuleConstraint::TurnProfile)
        }
    );
    assert_eq!(
        script_policy_permission(&emit_only, &[Key::ArchiveChat]),
        Err(DenialCause::TurnProfile)
    );
}

#[test]
fn the_effective_policy_is_the_strictest_of_executor_and_chat() {
    let mut executor = limit(ScriptPreset::Standard);
    executor.scope = ExecutorScope::AllExecutors;
    let cap = custom(&[(Key::RunChildChats, Deny), (Key::DeleteChildChat, Allow)]);
    let policy = resolve_script_policy(
        &executor,
        &cap.intersect(&ScriptPermissions::default()),
        ScriptTurnProfile::Interactive,
    );
    assert!(policy.enabled);
    assert_eq!(policy.rules[&Key::RunChildChats].value, Deny);
    assert_eq!(
        policy.rules[&Key::DeleteChildChat].value,
        Ask,
        "the executor stays the upper limit"
    );
    assert_eq!(policy.rules[&Key::ReadChats].value, Deny);
    assert_eq!(policy.rules[&Key::ReplyParent].value, Deny);
    assert_eq!(policy.rules[&Key::ArchiveChildChat].value, Deny);
    assert_eq!(
        script_policy_permission(&policy, &[Key::ReadChats]),
        Err(DenialCause::Rule)
    );
    assert_eq!(
        json!(policy.rules[&Key::ArchiveChildChat]),
        json!({"value": "deny"})
    );
    assert_eq!(
        json!(policy.rules[&Key::DeleteChildChat]),
        json!({"value": "ask"})
    );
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
