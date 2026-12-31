use super::super::catalog_budget::composition_violation;
use super::*;
use garcon_contract::preambles::normalize_preamble;
use serde_json::json;

const AT: &str = "2026-09-15T00:00:00.000Z";

#[test]
fn shipped_scripts_round_trip_and_fit_together() {
    let enabled: Vec<_> = definitions()
        .iter()
        .map(|entry| {
            let mut payload = serde_json::to_value(&entry.definition).unwrap();
            payload["id"] = json!(entry.id);
            payload["createdAt"] = json!(AT);
            payload["updatedAt"] = json!(AT);
            let mut parsed = normalize_preamble(&payload).unwrap();
            assert_eq!(parsed.definition, entry.definition);
            assert_eq!(parsed.id, entry.id);
            parsed.definition.enabled = true;
            parsed
        })
        .collect();
    assert!(composition_violation(&enabled).unwrap().is_none());
}

#[test]
fn only_an_available_legacy_script_marker_is_upgraded() {
    let bundle = script_definition();
    let mut entry = Preamble {
        id: bundle.id,
        definition: bundle.definition,
        built_in: false,
        created_at: AT.into(),
        updated_at: AT.into(),
    };
    entry.definition.snippet_short_name = Some("scripts".into());
    assert!(is_script_marker(&entry));
    assert!(!needs_builtin_upgrade(&entry));

    entry.definition.snippet_short_name = None;
    entry.definition.title = "Custom script title".into();
    assert!(!needs_builtin_upgrade(&entry));
    assert!(is_script_marker(&entry));

    entry.definition.title = "Garcon: Script (overlap)".into();
    assert!(needs_builtin_upgrade(&entry));
    entry.definition.text_error = Some("Combined limit exceeded".into());
    assert!(!needs_builtin_upgrade(&entry));
}
