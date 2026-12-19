use garcon_js::json::parse_well_formed;
use serde_json::{Value, from_value, json, to_value};

use crate::script_permissions::*;
use crate::strict_json;
use ScriptPermissionKey as Key;
use ScriptPermissionValue::{Allow, Ask, Deny};

const PROFILE_ID: &str = "6f9619ff-8b86-4d01-b42d-00cf4fc964ff";
const OTHER_PROFILE_ID: &str = "123e4567-e89b-42d3-a456-426614174000";

fn key_name(key: Key) -> String {
    to_value(key).unwrap().as_str().unwrap().to_owned()
}

fn value_name(value: ScriptPermissionValue) -> &'static str {
    match value {
        Deny => "deny",
        Ask => "ask",
        Allow => "allow",
    }
}

fn rules_json(overrides: &[(Key, &str)]) -> Value {
    let mut map = serde_json::Map::new();
    for key in Key::ALL {
        map.insert(
            key_name(key),
            Value::String(value_name(key.default_value()).to_owned()),
        );
    }
    for (key, value) in overrides {
        map.insert(key_name(*key), Value::String((*value).to_owned()));
    }
    Value::Object(map)
}

fn profile_json(id: &str, name: &str, rules: Value) -> Value {
    json!({"id": id, "name": name, "rules": rules})
}

fn complete_rules() -> ScriptProfileRules {
    from_value(rules_json(&[])).unwrap()
}

fn profile(id: &str, name: &str) -> ScriptPermissionProfile {
    from_value(profile_json(id, name, rules_json(&[]))).unwrap()
}

fn constructed_profile(id: &str, name: &str) -> ScriptPermissionProfile {
    ScriptPermissionProfile {
        id: id.to_owned(),
        name: name.to_owned(),
        rules: complete_rules(),
    }
}

fn custom_id(index: usize) -> String {
    format!("{index:08x}-0000-4000-8000-000000000000")
}

fn snapshot(script_defaults: ScriptDefaults) -> WorkspaceScriptPolicySnapshot {
    WorkspaceScriptPolicySnapshot {
        master_enabled: true,
        script_policy_configured: true,
        scripts_enabled: true,
        script_defaults,
        local_script_limits: ExecutorScriptLimits {
            allow_workspace_reads: true,
        },
        cli_defaults: CliDefaults::default(),
        policy_revision: "rev-1".to_owned(),
    }
}

fn request(
    change: Value,
) -> Result<SetScriptPermissionProfileRequest, strict_json::StrictJsonError> {
    strict_json::decode(&json!({"policyRevision": "rev-1", "change": change}))
}

#[test]
fn built_in_profiles_match_the_canonical_policy_table() {
    let expected: [(Key, [ScriptPermissionValue; 4]); 29] = [
        (Key::ChatId, [Allow, Allow, Allow, Allow]),
        (Key::Persist, [Deny, Allow, Allow, Allow]),
        (Key::AddRow, [Deny, Allow, Allow, Allow]),
        (Key::ListChildren, [Allow, Allow, Allow, Allow]),
        (Key::StartChat, [Deny, Ask, Allow, Allow]),
        (Key::ResumeChat, [Deny, Ask, Allow, Allow]),
        (Key::StopChat, [Deny, Ask, Allow, Allow]),
        (Key::ReplyParent, [Deny, Allow, Allow, Allow]),
        (Key::WatchTurns, [Deny, Ask, Allow, Allow]),
        (Key::RetireChild, [Deny, Deny, Ask, Allow]),
        (Key::CopyHistory, [Deny, Deny, Ask, Allow]),
        (Key::ChangeTarget, [Deny, Deny, Ask, Allow]),
        (Key::DeleteChat, [Deny, Deny, Ask, Allow]),
        (Key::SendMessage, [Deny, Allow, Allow, Allow]),
        (Key::Schedule, [Deny, Ask, Ask, Allow]),
        (Key::ReadTickets, [Allow, Allow, Allow, Allow]),
        (Key::WriteTickets, [Deny, Ask, Ask, Allow]),
        (Key::ListChats, [Ask, Ask, Ask, Allow]),
        (Key::SearchTranscripts, [Ask, Ask, Ask, Allow]),
        (Key::ReadChat, [Ask, Ask, Ask, Allow]),
        (Key::ReadChatDetails, [Deny, Ask, Ask, Allow]),
        (Key::AddRowOther, [Deny, Deny, Ask, Allow]),
        (Key::ChatStatus, [Ask, Ask, Ask, Allow]),
        (Key::DiscoverAgents, [Ask, Ask, Ask, Allow]),
        (Key::ManageChats, [Deny, Deny, Ask, Allow]),
        (Key::ReadSchedules, [Ask, Ask, Ask, Allow]),
        (Key::ManageSchedules, [Deny, Deny, Ask, Allow]),
        (Key::ExportChat, [Deny, Deny, Ask, Allow]),
        (Key::ForkChat, [Deny, Deny, Ask, Allow]),
    ];
    let profiles = built_in_profiles();
    assert_eq!(profiles.len(), 4);
    assert_eq!(
        profiles
            .iter()
            .map(|profile| profile.id.as_str())
            .collect::<Vec<_>>(),
        ["read-only", "user", "delegator", "admin"]
    );
    assert_eq!(
        profiles
            .iter()
            .map(|profile| profile.name.as_str())
            .collect::<Vec<_>>(),
        ["Read-only", "User", "Delegator", "Admin"]
    );
    let mut cells = 0;
    for (key, values) in expected {
        for (profile, expected_value) in profiles.iter().zip(values) {
            assert_eq!(
                profile.rules.get(key),
                expected_value,
                "{} {}",
                profile.id,
                key_name(key)
            );
            cells += 1;
        }
    }
    assert_eq!(cells, 116);
    for profile in &profiles {
        let ordered = profile.rules.rules().keys().copied().collect::<Vec<Key>>();
        assert_eq!(ordered, Key::ALL.to_vec());
        for key in [Key::ChatId, Key::Persist, Key::ListChildren] {
            assert_ne!(profile.rules.get(key), Ask);
        }
        let value = to_value(profile).unwrap();
        let object = value.as_object().unwrap();
        assert_eq!(object.len(), 3);
        assert_eq!(object["id"], profile.id);
        assert_eq!(object["name"], profile.name);
        assert_eq!(object["rules"].as_object().unwrap().len(), Key::ALL.len());
    }
    let mut first = built_in_profiles();
    first[0].name = "Changed".to_owned();
    assert_eq!(built_in_profiles()[0].name, "Read-only");
}

#[test]
fn built_in_profile_ids_and_names_are_reserved() {
    let built_ins = built_in_profiles();
    for profile in &built_ins {
        assert!(is_built_in_profile_id(&profile.id));
        assert!(is_reserved_profile_name(&profile.name));
        assert_eq!(profile.name.to_lowercase(), profile.id);
    }
    assert!(!is_built_in_profile_id(PROFILE_ID));
    assert!(!is_built_in_profile_id("Read-only"));
    for name in [
        "Read-only",
        " read-only ",
        "USER",
        "Delegator",
        " admin ",
        "\u{feff}Read-Only\u{3000}",
    ] {
        assert!(is_reserved_profile_name(name), "{name}");
    }
    for name in ["Support", "Read only", "Administrator", "", "  "] {
        assert!(!is_reserved_profile_name(name), "{name}");
    }
    assert!(!validate_script_profiles(&built_ins));
    assert!(!validate_script_profiles(&[built_ins[0].clone()]));
}

#[test]
fn script_profile_rules_require_exactly_every_rule() {
    let rules: ScriptProfileRules = strict_json::decode(&rules_json(&[])).unwrap();
    for key in Key::ALL {
        assert_eq!(rules.get(key), key.default_value());
    }
    let value = to_value(&rules).unwrap();
    let object = value.as_object().unwrap();
    assert_eq!(object.len(), Key::ALL.len());
    assert_eq!(
        object.keys().cloned().collect::<Vec<_>>(),
        Key::ALL
            .iter()
            .map(|key| key_name(*key))
            .collect::<Vec<_>>()
    );
    let round_trip: ScriptProfileRules = from_value(value).unwrap();
    assert_eq!(round_trip, rules);
    for key in Key::ALL {
        let mut missing = rules_json(&[]);
        assert!(
            missing
                .as_object_mut()
                .unwrap()
                .remove(&key_name(key))
                .is_some()
        );
        assert!(from_value::<ScriptProfileRules>(missing.clone()).is_err());
        assert!(strict_json::decode::<ScriptProfileRules>(&missing).is_err());
    }
    for overrides in [
        vec![(Key::SendMessage, "global")],
        vec![(Key::SendMessage, "inherit")],
        vec![(Key::SendMessage, "bypass")],
        vec![(Key::SendMessage, "Allow")],
        vec![(Key::ChatId, "ask")],
        vec![(Key::Persist, "ask")],
        vec![(Key::ListChildren, "ask")],
    ] {
        let value = rules_json(&overrides);
        assert!(from_value::<ScriptProfileRules>(value.clone()).is_err());
        assert!(strict_json::decode::<ScriptProfileRules>(&value).is_err());
    }
    let mut unknown = rules_json(&[]);
    assert!(
        unknown
            .as_object_mut()
            .unwrap()
            .insert("unknown_rule".to_owned(), json!("allow"))
            .is_none()
    );
    assert!(strict_json::decode::<ScriptProfileRules>(&unknown).is_err());
    for non_object in [
        json!(null),
        json!([]),
        json!("allow"),
        json!(42),
        json!(true),
    ] {
        assert!(strict_json::decode::<ScriptProfileRules>(&non_object).is_err());
    }
    for value in [json!(null), json!(true), json!(42), json!(["allow"])] {
        let mut mutated = rules_json(&[]);
        assert!(
            mutated
                .as_object_mut()
                .unwrap()
                .insert("send_message".to_owned(), value)
                .is_some()
        );
        assert!(strict_json::decode::<ScriptProfileRules>(&mutated).is_err());
    }
    let ask: ScriptProfileRules =
        strict_json::decode(&rules_json(&[(Key::StartChat, "ask")])).unwrap();
    assert_eq!(ask.get(Key::StartChat), Ask);
    let mut duplicate = rules_json(&[]);
    assert_eq!(
        duplicate
            .as_object_mut()
            .unwrap()
            .insert("send_message".to_owned(), json!("deny")),
        Some(json!("allow"))
    );
    let duplicate_text = serde_json::to_string(&duplicate).unwrap();
    let duplicate_text = duplicate_text.replace(
        "\"send_message\":\"deny\"",
        "\"send_message\":\"deny\",\"send_message\":\"allow\"",
    );
    let parsed = parse_well_formed(&duplicate_text).unwrap();
    let last_wins: ScriptProfileRules = strict_json::decode(&parsed).unwrap();
    assert_eq!(last_wins.get(Key::SendMessage), Allow);
    let unknown_error = strict_json::decode::<ScriptProfileRules>(&unknown).unwrap_err();
    assert!(!unknown_error.to_string().contains("unknown_rule"));
    let value_error = strict_json::decode::<ScriptProfileRules>(&rules_json(&[(
        Key::SendMessage,
        "secret-value",
    )]))
    .unwrap_err();
    assert!(!value_error.to_string().contains("secret-value"));
}

#[test]
fn profile_deserialization_trims_and_validates_custom_profiles() {
    let parsed: ScriptPermissionProfile =
        strict_json::decode(&profile_json(PROFILE_ID, "  Support  ", rules_json(&[]))).unwrap();
    assert_eq!(parsed.id, PROFILE_ID);
    assert_eq!(parsed.name, "Support");
    assert_eq!(parsed.rules, complete_rules());
    assert_eq!(
        to_value(&parsed).unwrap(),
        profile_json(PROFILE_ID, "Support", rules_json(&[]))
    );
    let spaced: ScriptPermissionProfile = strict_json::decode(&profile_json(
        PROFILE_ID,
        "\u{feff}Support\u{3000}",
        rules_json(&[]),
    ))
    .unwrap();
    assert_eq!(spaced.name, "Support");
    let long_name = "a".repeat(64);
    let padded_name = format!("  {long_name}  ");
    let boundary_names = ["x".to_owned(), long_name, "é".repeat(32), padded_name];
    for name in &boundary_names {
        let value = profile_json(PROFILE_ID, name, rules_json(&[]));
        let decoded: ScriptPermissionProfile = strict_json::decode(&value).unwrap();
        assert_eq!(decoded.name.trim(), decoded.name);
        assert!(decoded.name.len() <= 64);
    }
    let uppercase_id = PROFILE_ID.to_uppercase();
    for id in [
        "read-only",
        "user",
        "delegator",
        "admin",
        uppercase_id.as_str(),
        "6f9619ff8b864d01b42d00cf4fc964ff",
        "6f9619ff-8b86-4d01-b42d-00cf4fc964f",
        "6f9619ff-8b86-4d01-b42d-00cf4fc964ff0",
        "6f9619ff-8b86-4d01-b42d-00cf4fc964fg",
        " 6f9619ff-8b86-4d01-b42d-00cf4fc964ff",
        "",
    ] {
        let value = profile_json(id, "Support", rules_json(&[]));
        assert!(strict_json::decode::<ScriptPermissionProfile>(&value).is_err());
        assert!(from_value::<ScriptPermissionProfile>(value).is_err());
    }
    for name in [
        "".to_owned(),
        "   ".to_owned(),
        "\u{feff}\u{3000}".to_owned(),
        "a".repeat(65),
        "é".repeat(33),
        "Sup\u{0}port".to_owned(),
        "Sup\nport".to_owned(),
        "Sup\tport".to_owned(),
        "Sup\u{7f}port".to_owned(),
        "Sup\u{85}port".to_owned(),
        "Read-only".to_owned(),
        " read-only ".to_owned(),
        "USER".to_owned(),
        "Delegator".to_owned(),
        " admin ".to_owned(),
    ] {
        let value = profile_json(PROFILE_ID, &name, rules_json(&[]));
        assert!(
            strict_json::decode::<ScriptPermissionProfile>(&value).is_err(),
            "{name:?}"
        );
        assert!(from_value::<ScriptPermissionProfile>(value).is_err());
    }
    for (field, value) in [
        ("id", json!(null)),
        ("id", json!(42)),
        ("name", json!(null)),
        ("name", json!(42)),
        ("rules", json!(null)),
        ("rules", json!([])),
    ] {
        let mut profile = profile_json(PROFILE_ID, "Support", rules_json(&[]));
        assert!(
            profile
                .as_object_mut()
                .unwrap()
                .insert(field.to_owned(), value)
                .is_some()
        );
        assert!(strict_json::decode::<ScriptPermissionProfile>(&profile).is_err());
    }
    for field in ["id", "name", "rules"] {
        let mut profile = profile_json(PROFILE_ID, "Support", rules_json(&[]));
        assert!(profile.as_object_mut().unwrap().remove(field).is_some());
        assert!(strict_json::decode::<ScriptPermissionProfile>(&profile).is_err());
    }
    let mut extra = profile_json(PROFILE_ID, "Support", rules_json(&[]));
    assert!(
        extra
            .as_object_mut()
            .unwrap()
            .insert("description".to_owned(), json!("extra"))
            .is_none()
    );
    assert!(strict_json::decode::<ScriptPermissionProfile>(&extra).is_err());
    for overrides in [
        vec![(Key::ChatId, "ask")],
        vec![(Key::SendMessage, "global")],
    ] {
        let value = profile_json(PROFILE_ID, "Support", rules_json(&overrides));
        assert!(strict_json::decode::<ScriptPermissionProfile>(&value).is_err());
    }
    let mut missing_rule = rules_json(&[]);
    assert!(
        missing_rule
            .as_object_mut()
            .unwrap()
            .remove("fork_chat")
            .is_some()
    );
    let value = profile_json(PROFILE_ID, "Support", missing_rule);
    assert!(strict_json::decode::<ScriptPermissionProfile>(&value).is_err());
    let id_error = strict_json::decode::<ScriptPermissionProfile>(&profile_json(
        "SecretProfileId",
        "Support",
        rules_json(&[]),
    ))
    .unwrap_err();
    assert!(!id_error.to_string().contains("SecretProfileId"));
    let name_error = strict_json::decode::<ScriptPermissionProfile>(&profile_json(
        PROFILE_ID,
        "Secret\u{0}Name",
        rules_json(&[]),
    ))
    .unwrap_err();
    assert!(!name_error.to_string().contains("Secret"));
}

#[test]
fn validate_script_profiles_enforces_custom_bounds_and_uniqueness() {
    assert!(validate_script_profiles(&[]));
    assert!(validate_script_profiles(&[profile(PROFILE_ID, "Support")]));
    let at_limit = (0..MAX_SCRIPT_PERMISSION_PROFILES)
        .map(|index| constructed_profile(&custom_id(index), &format!("Profile {index}")))
        .collect::<Vec<_>>();
    assert!(validate_script_profiles(&at_limit));
    let mut over_limit = at_limit;
    over_limit.push(constructed_profile(
        &custom_id(MAX_SCRIPT_PERMISSION_PROFILES),
        "Profile 32",
    ));
    assert!(!validate_script_profiles(&over_limit));
    assert!(!validate_script_profiles(&[
        constructed_profile(PROFILE_ID, "Support"),
        constructed_profile(PROFILE_ID, "Other"),
    ]));
    assert!(!validate_script_profiles(&[
        constructed_profile(PROFILE_ID, "Support"),
        constructed_profile(OTHER_PROFILE_ID, "sUpPoRt"),
    ]));
    assert!(!validate_script_profiles(&[
        constructed_profile(PROFILE_ID, "Ä"),
        constructed_profile(OTHER_PROFILE_ID, "ä"),
    ]));
    for invalid in [
        constructed_profile(PROFILE_ID, " Support "),
        constructed_profile(PROFILE_ID, ""),
        constructed_profile(PROFILE_ID, "   "),
        constructed_profile(PROFILE_ID, &"a".repeat(65)),
        constructed_profile(PROFILE_ID, "Sup\u{0}port"),
        constructed_profile(PROFILE_ID, "Read-only"),
        constructed_profile(PROFILE_ID, "USER"),
        constructed_profile("read-only", "Support"),
        constructed_profile("not-a-uuid", "Support"),
        constructed_profile(&PROFILE_ID.to_uppercase(), "Support"),
    ] {
        assert!(!validate_script_profiles(&[invalid]));
    }
}

#[test]
fn workspace_policy_editor_resolves_defaults_and_flattens_snapshot() {
    let sparse = from_value::<ScriptDefaults>(json!({
        "read_chat": "ask",
        "persist": "deny",
        "fork_chat": "allow",
    }))
    .unwrap();
    let policy = snapshot(sparse);
    let profiles = vec![profile(PROFILE_ID, "Support")];
    let editor = WorkspaceScriptPolicyEditor::new(policy.clone(), profiles.clone());
    assert_eq!(editor.policy, policy);
    assert_eq!(editor.built_in_profiles, built_in_profiles());
    assert_eq!(editor.profiles, profiles);
    assert_eq!(
        editor.resolved_script_defaults.rules().len(),
        Key::ALL.len()
    );
    for key in Key::ALL {
        assert_eq!(
            editor.resolved_script_defaults.get(key),
            policy.script_defaults.get(key)
        );
    }
    assert_eq!(editor.resolved_script_defaults.get(Key::ReadChat), Ask);
    assert_eq!(editor.resolved_script_defaults.get(Key::Persist), Deny);
    assert_eq!(editor.resolved_script_defaults.get(Key::ForkChat), Allow);
    assert_eq!(editor.resolved_script_defaults.get(Key::ChatId), Allow);
    assert_eq!(editor.resolved_script_defaults.get(Key::ChangeTarget), Ask);
    assert_eq!(
        editor.resolved_script_defaults.get(Key::ReadChatDetails),
        Deny
    );
    let value = to_value(&editor).unwrap();
    let object = value.as_object().unwrap();
    assert_eq!(object.len(), 10);
    assert!(!object.contains_key("policy"));
    for field in [
        "masterEnabled",
        "scriptPolicyConfigured",
        "scriptsEnabled",
        "scriptDefaults",
        "localScriptLimits",
        "cliDefaults",
        "policyRevision",
        "builtInProfiles",
        "profiles",
        "resolvedScriptDefaults",
    ] {
        assert!(object.contains_key(field), "{field}");
    }
    assert_eq!(value["masterEnabled"], json!(true));
    assert_eq!(value["scriptPolicyConfigured"], json!(true));
    assert_eq!(value["scriptsEnabled"], json!(true));
    assert_eq!(value["policyRevision"], "rev-1");
    assert_eq!(
        value["scriptDefaults"],
        json!({
            "read_chat": "ask",
            "persist": "deny",
            "fork_chat": "allow",
        })
    );
    assert_eq!(
        value["builtInProfiles"],
        to_value(built_in_profiles()).unwrap()
    );
    assert_eq!(value["profiles"], to_value(&profiles).unwrap());
    assert_eq!(
        value["resolvedScriptDefaults"],
        to_value(&editor.resolved_script_defaults).unwrap()
    );
    assert_eq!(
        value["resolvedScriptDefaults"].as_object().unwrap().len(),
        Key::ALL.len()
    );
    let text = serde_json::to_string(&editor).unwrap();
    assert!(!text.contains("\"policy\":"));
    assert!(text.starts_with("{\"masterEnabled\":"));
    assert!(text.find("\"masterEnabled\"") < text.find("\"builtInProfiles\""));
    let empty = WorkspaceScriptPolicyEditor::new(snapshot(ScriptDefaults::default()), Vec::new());
    for key in Key::ALL {
        assert_eq!(empty.resolved_script_defaults.get(key), key.default_value());
    }
    assert!(empty.profiles.is_empty());
    assert_eq!(empty.built_in_profiles, built_in_profiles());
    let legacy = WorkspaceScriptPolicySnapshot {
        script_policy_configured: false,
        scripts_enabled: false,
        ..policy
    };
    assert!(legacy.uses_legacy_categories());
    assert!(legacy.uses_legacy_categories_for(ScriptPermissionMode::Global));
    assert!(!legacy.uses_legacy_categories_for(ScriptPermissionMode::Custom));
    let enabled = WorkspaceScriptPolicySnapshot {
        scripts_enabled: true,
        ..legacy
    };
    assert!(!enabled.uses_legacy_categories());
}

#[test]
fn profile_change_request_enforces_union_and_strict_nulls() {
    let created = request(json!({
        "kind": "create",
        "profile": profile_json(PROFILE_ID, " Support ", rules_json(&[])),
    }))
    .unwrap();
    assert_eq!(created.policy_revision, "rev-1");
    let expected_profile = profile(PROFILE_ID, "Support");
    assert_eq!(
        created.change,
        ScriptPermissionProfileChange::Create(expected_profile.clone())
    );
    let created_value = to_value(&created).unwrap();
    assert_eq!(
        created_value,
        json!({
            "policyRevision": "rev-1",
            "change": {"kind": "create", "profile": expected_profile},
        })
    );
    let created_text = serde_json::to_string(&created).unwrap();
    assert!(created_text.find("\"policyRevision\"") < created_text.find("\"change\""));
    assert!(created_text.find("\"kind\"") < created_text.find("\"profile\""));
    let updated = request(json!({
        "kind": "update",
        "profile": profile_json(OTHER_PROFILE_ID, "Support", rules_json(&[])),
    }))
    .unwrap();
    assert_eq!(
        updated.change,
        ScriptPermissionProfileChange::Update(profile(OTHER_PROFILE_ID, "Support"))
    );
    let deleted = request(json!({"kind": "delete", "id": OTHER_PROFILE_ID})).unwrap();
    assert_eq!(
        deleted.change,
        ScriptPermissionProfileChange::Delete(OTHER_PROFILE_ID.to_owned())
    );
    let deleted_value = to_value(&deleted).unwrap();
    assert_eq!(
        deleted_value,
        json!({
            "policyRevision": "rev-1",
            "change": {"kind": "delete", "id": OTHER_PROFILE_ID},
        })
    );
    assert!(
        !serde_json::to_string(&deleted)
            .unwrap()
            .contains("\"profile\"")
    );
    for change in [
        json!({"kind": "create", "profile": profile_json("read-only", "Support", rules_json(&[]))}),
        json!({"kind": "create", "profile": profile_json("user", "Support", rules_json(&[]))}),
        json!({"kind": "create", "profile": profile_json("delegator", "Support", rules_json(&[]))}),
        json!({"kind": "create", "profile": profile_json("admin", "Support", rules_json(&[]))}),
        json!({"kind": "update", "profile": profile_json("read-only", "Support", rules_json(&[]))}),
        json!({"kind": "update", "profile": profile_json(PROFILE_ID, "Read-only", rules_json(&[]))}),
        json!({"kind": "create", "profile": profile_json(PROFILE_ID, "USER", rules_json(&[]))}),
        json!({"kind": "create", "profile": profile_json(PROFILE_ID, "Support", rules_json(&[(Key::ChatId, "ask")]))}),
        json!({"kind": "create", "profile": profile_json(PROFILE_ID, &"a".repeat(65), rules_json(&[]))}),
    ] {
        assert!(request(change).is_err());
    }
    for change in [
        json!({"kind": "create"}),
        json!({"kind": "create", "profile": null}),
        json!({"kind": "create", "id": null}),
        json!({"kind": "create", "id": OTHER_PROFILE_ID}),
        json!({"kind": "create", "profile": profile_json(PROFILE_ID, "Support", rules_json(&[])), "id": OTHER_PROFILE_ID}),
        json!({"kind": "create", "profile": profile_json(PROFILE_ID, "Support", rules_json(&[])), "id": null}),
        json!({"kind": "update"}),
        json!({"kind": "update", "profile": null}),
        json!({"kind": "update", "id": OTHER_PROFILE_ID}),
        json!({"kind": "update", "profile": profile_json(PROFILE_ID, "Support", rules_json(&[])), "id": OTHER_PROFILE_ID}),
        json!({"kind": "delete"}),
        json!({"kind": "delete", "id": null}),
        json!({"kind": "delete", "profile": null}),
        json!({"kind": "delete", "profile": profile_json(PROFILE_ID, "Support", rules_json(&[]))}),
        json!({"kind": "delete", "id": OTHER_PROFILE_ID, "profile": profile_json(PROFILE_ID, "Support", rules_json(&[]))}),
        json!({"kind": "delete", "id": "read-only"}),
        json!({"kind": "delete", "id": "not-a-uuid"}),
        json!({"kind": "delete", "id": &OTHER_PROFILE_ID.to_uppercase()}),
        json!({}),
        json!({"kind": null, "id": OTHER_PROFILE_ID}),
        json!({"kind": "remove", "id": OTHER_PROFILE_ID}),
        json!({"kind": "Create", "profile": profile_json(PROFILE_ID, "Support", rules_json(&[]))}),
        json!({"kind": 1, "id": OTHER_PROFILE_ID}),
        json!({"kind": "delete", "id": OTHER_PROFILE_ID, "extra": true}),
        json!(null),
        json!([]),
        json!("delete"),
    ] {
        assert!(request(change).is_err());
    }
    for value in [
        json!({"change": {"kind": "delete", "id": OTHER_PROFILE_ID}}),
        json!({"policyRevision": "rev-1"}),
        json!({"policyRevision": null, "change": {"kind": "delete", "id": OTHER_PROFILE_ID}}),
        json!({"policyRevision": 1, "change": {"kind": "delete", "id": OTHER_PROFILE_ID}}),
        json!({"policyRevision": "rev-1", "change": {"kind": "delete", "id": OTHER_PROFILE_ID}, "extra": true}),
    ] {
        assert!(strict_json::decode::<SetScriptPermissionProfileRequest>(&value).is_err());
    }
    let id_error = request(json!({
        "kind": "create",
        "profile": profile_json("SecretProfileId", "Support", rules_json(&[])),
    }))
    .unwrap_err();
    assert!(!id_error.to_string().contains("SecretProfileId"));
    let name_error = request(json!({
        "kind": "create",
        "profile": profile_json(PROFILE_ID, "Secret\u{0}Name", rules_json(&[])),
    }))
    .unwrap_err();
    assert!(!name_error.to_string().contains("Secret"));
    let kind_error = request(json!({"kind": "remove", "id": OTHER_PROFILE_ID})).unwrap_err();
    assert_eq!(kind_error.path(), Some("change.kind"));
    let rules_error = request(json!({
        "kind": "create",
        "profile": profile_json(PROFILE_ID, "Support", rules_json(&[(Key::Persist, "ask")])),
    }))
    .unwrap_err();
    assert_eq!(rules_error.path(), Some("change.profile.rules"));
    let rules = serde_json::to_string(&rules_json(&[])).unwrap();
    let duplicate_kind = format!(
        r#"{{"policyRevision":"rev-1","change":{{"kind":"create","kind":"delete","id":"{OTHER_PROFILE_ID}"}}}}"#
    );
    let parsed = parse_well_formed(&duplicate_kind).unwrap();
    let decoded: SetScriptPermissionProfileRequest = strict_json::decode(&parsed).unwrap();
    assert_eq!(
        decoded.change,
        ScriptPermissionProfileChange::Delete(OTHER_PROFILE_ID.to_owned())
    );
    let duplicate_name = format!(
        r#"{{"policyRevision":"rev-1","change":{{"kind":"create","profile":{{"id":"{PROFILE_ID}","name":"Old","name":"New","rules":{rules}}}}}}}"#
    );
    let parsed = parse_well_formed(&duplicate_name).unwrap();
    let decoded: SetScriptPermissionProfileRequest = strict_json::decode(&parsed).unwrap();
    assert_eq!(
        decoded.change,
        ScriptPermissionProfileChange::Create(profile(PROFILE_ID, "New"))
    );
}
