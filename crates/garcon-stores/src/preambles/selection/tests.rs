use garcon_cases::{CaseError, markers::undefined, replay};
use garcon_contract::template_tokens::TemplateExpansionError;
use garcon_interface::domain_error::as_domain_error;
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};

use super::*;

const A: &str = "3502b645-222b-49d2-ac39-1c91f9fb1174";
const B: &str = "80becfa6-c9c7-4b31-9190-fd23c0bedf9c";
const C: &str = "fd16ec93-5395-4edc-9a57-7808203f73c7";
const MISSING: &str = "936903ad-8b98-43eb-a7d4-c17ce0dc18d8";
const CHAT: &str = "1783725900000200";

fn preamble(id: &str, title: &str, content: &str, patch: Value) -> Preamble {
    let mut raw = json!({
        "id":id,"enabled":true,"title":title,"content":content,"scope":{"type":"global"},
        "agentIds":[],"tagFilter":{"mode":"any","tags":[]},
        "createdAt":"2026-09-03T10:00:00.000Z","updatedAt":"2026-09-03T10:00:00.000Z",
    });
    if let Value::Object(patch) = patch {
        raw.as_object_mut().unwrap().extend(patch);
    }
    serde_json::from_value(raw).unwrap()
}

fn for_chat<'a>(agent_id: &'a str, tags: &'a [String]) -> NewChatPreambleContext<'a> {
    NewChatPreambleContext {
        executor_id: None,
        canonical_project_path: "/repo",
        agent_id,
        tags,
    }
}

fn snapshot(entries: impl Into<Vec<Preamble>>) -> PreamblesSnapshot {
    PreamblesSnapshot {
        restorable_preambles: Default::default(),
        revision: 2,
        preambles: entries.into(),
    }
}

fn selection(ids: &[&str]) -> ChatPreambleSelection {
    ChatPreambleSelection {
        revision: 1,
        ordered_preamble_ids: ids.iter().map(|id| (*id).to_owned()).collect(),
    }
}

#[test]
fn iterates_saved_order_rather_than_catalog_order() {
    let catalog = snapshot([
        preamble(A, "First", "first body", Value::Null),
        preamble(B, "Second", "second body", Value::Null),
    ]);
    let resolved = resolve_preamble_selection(&selection(&[B, A]), &catalog);
    assert_eq!(
        resolved
            .eligible
            .iter()
            .map(|entry| entry.definition.title.as_str())
            .collect::<Vec<_>>(),
        ["Second", "First"]
    );
    assert!(resolved.unavailable.is_empty());
}

#[test]
fn applies_explicitly_selected_disabled_entries_while_retaining_missing_ids() {
    let catalog = snapshot([
        preamble(A, "Eligible", "eligible body", Value::Null),
        preamble(B, "Disabled", "disabled body", json!({"enabled":false})),
    ]);
    let resolved = resolve_preamble_selection(&selection(&[MISSING, A, B]), &catalog);
    assert_eq!(
        resolved
            .eligible
            .iter()
            .map(|entry| entry.id.as_str())
            .collect::<Vec<_>>(),
        [A, B]
    );
    assert_eq!(
        json!(resolved.unavailable),
        json!([{"id":MISSING,"reason":"missing"}])
    );
}

#[test]
fn script_marker_requires_explicit_selection_and_renders_only_current_guidance() {
    let marker = bundled::script_definition();
    let mut original = preamble(
        &marker.id,
        &marker.definition.title,
        &marker.definition.content,
        Value::Null,
    );
    let legacy = preamble(A, "Legacy", "Legacy instructions", Value::Null);
    let catalog = snapshot([original.clone(), legacy.clone()]);
    assert_eq!(
        default_ordered_preamble_ids(&catalog, &for_chat("synthetic", &[])),
        [A]
    );
    let saved = selection(&[&marker.id, A]);
    let resolved = resolve_preamble_selection(&saved, &catalog).eligible;
    assert_eq!(
        render_selected_script_preamble(resolved.clone(), || None),
        std::slice::from_ref(&legacy)
    );
    let rendered =
        render_selected_script_preamble(resolved, || Some("Current script guidance".into()));
    assert_eq!(rendered[0].definition.content, "Current script guidance");
    assert_eq!(rendered[0].id, marker.id);
    assert_eq!(rendered[1], legacy);
    let unchanged = catalog.preambles[0].clone();
    assert_eq!(unchanged, original);
    original.definition.content = "Custom edited instructions".into();
    assert_eq!(
        render_selected_script_preamble(vec![original.clone()], || {
            panic!("do not overwrite edited instructions")
        }),
        [original]
    );
}

#[test]
fn manual_selection_ignores_automatic_project_rules() {
    let catalog = snapshot([preamble(
        A,
        "Scoped",
        "scoped body",
        json!({"enabled":false,"scope":{"type":"project-paths","rules":[{"projectPath":"/other","includeNested":true}]}}),
    )]);
    let resolved = resolve_preamble_selection(&selection(&[A]), &catalog);
    assert_eq!(resolved.eligible, catalog.preambles);
    assert!(resolved.unavailable.is_empty());
}

#[test]
fn projects_eligible_titles_and_unavailable_reasons_for_the_ui() {
    let catalog = PreamblesSnapshot {
        restorable_preambles: Default::default(),
        revision: 2,
        preambles: vec![preamble(A, "Eligible", "eligible body", Value::Null)],
    };
    let selection = ChatPreambleSelection {
        revision: 1,
        ordered_preamble_ids: vec![A.into(), MISSING.into()],
    };
    let projection = project_preamble_selection(&selection, &catalog);
    assert_eq!(
        json!(projection),
        json!({
            "catalogRevision":2,"eligiblePreambles":[{"id":A,"title":"Eligible"}],
            "unavailable":[{"id":MISSING,"reason":"missing"}],
        })
    );
}

#[test]
fn includes_a_disabled_preamble_in_an_explicit_new_chat_selection() {
    let catalog = snapshot([preamble(
        B,
        "Manual only",
        "manual body",
        json!({"enabled":false}),
    )]);
    let choice = [B.into()];
    let selected = resolve_chat_preamble_selection(
        &catalog,
        &for_chat("claude", &[]),
        CHAT,
        Some(&choice),
        &[],
    )
    .unwrap();
    assert_eq!(selected.ordered_preamble_ids, [B]);
    assert_eq!(
        json!(project_preamble_selection(&selected, &catalog)),
        json!({
            "catalogRevision":2,"eligiblePreambles":[{"id":B,"title":"Manual only"}],"unavailable":[],
        })
    );
}

#[test]
fn defaults_new_chats_to_enabled_matching_entries_in_catalog_order() {
    let catalog = PreamblesSnapshot {
        restorable_preambles: Default::default(),
        revision: 4,
        preambles: vec![
            preamble(C, "First", "first", Value::Null),
            preamble(B, "Disabled", "second", json!({"enabled":false})),
            preamble(
                A,
                "Scoped",
                "third",
                json!({"scope":{"type":"project-paths","rules":[{"projectPath":"/repo","includeNested":true}]}}),
            ),
            preamble(
                MISSING,
                "Outside",
                "fourth",
                json!({"scope":{"type":"project-paths","rules":[{"projectPath":"/other","includeNested":true}]}}),
            ),
        ],
    };
    assert_eq!(
        default_ordered_preamble_ids(&catalog, &for_chat("claude", &[])),
        [C, A]
    );
}

#[test]
fn uses_agent_and_any_all_tag_filters_only_for_automatic_new_chat_defaults() {
    let catalog = PreamblesSnapshot {
        restorable_preambles: Default::default(),
        revision: 4,
        preambles: vec![
            preamble(A, "All agents", "first", Value::Null),
            preamble(
                B,
                "Codex backend",
                "second",
                json!({"agentIds":["codex"],
                "tagFilter":{"mode":"any","tags":["backend","frontend"]}}),
            ),
            preamble(
                C,
                "Claude reviewed backend",
                "third",
                json!({"agentIds":["claude"],
                "tagFilter":{"mode":"all","tags":["backend","reviewed"]}}),
            ),
        ],
    };
    for (agent, tags, expected) in [
        ("codex", vec!["backend".into()], vec![A, B]),
        (
            "claude",
            vec!["backend".into(), "reviewed".into()],
            vec![A, C],
        ),
        ("claude", vec!["backend".into()], vec![A]),
        ("claude", Vec::new(), vec![A]),
    ] {
        assert_eq!(
            default_ordered_preamble_ids(&catalog, &for_chat(agent, &tags)),
            expected
        );
    }
    let selected = resolve_chat_preamble_selection(
        &catalog,
        &for_chat("claude", &[]),
        CHAT,
        Some(&[B.into()]),
        &[],
    )
    .unwrap();
    assert_eq!(selected.ordered_preamble_ids, [B]);
    let resolved = resolve_preamble_selection(&selected, &catalog);
    assert_eq!(
        resolved
            .eligible
            .iter()
            .map(|entry| entry.id.as_str())
            .collect::<Vec<_>>(),
        [B]
    );
}

#[test]
fn rejects_oversized_compositions_made_entirely_of_manual_only_preambles() {
    let ids = [A.to_string(), B.to_string(), C.to_string()];
    let long_body = "x".repeat(24_000);
    let catalog = PreamblesSnapshot {
        restorable_preambles: Default::default(),
        revision: 4,
        preambles: ids
            .iter()
            .map(|id| preamble(id, "Manual only", &long_body, json!({"enabled":false})))
            .collect(),
    };
    assert!(default_ordered_preamble_ids(&catalog, &for_chat("claude", &[])).is_empty());
    let error: Box<dyn std::error::Error> =
        resolve_chat_preamble_selection(&catalog, &for_chat("claude", &[]), CHAT, Some(&ids), &[])
            .unwrap_err()
            .into();
    assert_eq!(
        as_domain_error(error.as_ref()).unwrap().code,
        ErrorCode::PREAMBLE_SELECTION_COMPOSITION_INVALID,
    );
}

#[test]
fn rejects_an_unsafe_explicit_creation_composition_before_persistence() {
    let catalog = PreamblesSnapshot {
        restorable_preambles: Default::default(),
        revision: 3,
        preambles: vec![
            preamble(
                A,
                "Tail",
                "\nReferenced file contents from @file mentions:",
                Value::Null,
            ),
            preamble(B, "Head", "Synthetic content\n\n", Value::Null),
        ],
    };
    let error: Box<dyn std::error::Error> = resolve_chat_preamble_selection(
        &catalog,
        &for_chat("claude", &[]),
        CHAT,
        Some(&[A.into(), B.into()]),
        &[],
    )
    .unwrap_err()
    .into();
    let domain = as_domain_error(error.as_ref()).unwrap();
    assert_eq!(
        domain.code,
        ErrorCode::PREAMBLE_SELECTION_COMPOSITION_INVALID
    );
    assert_eq!(
        domain.message,
        PREAMBLE_SELECTION_COMPOSITION_INVALID_MESSAGE
    );
}

#[test]
fn resolves_an_omitted_creation_selection_to_defaults_and_stores_explicit_lists_exactly() {
    let catalog = snapshot([preamble(A, "First", "first", Value::Null)]);
    for (choice, expected) in [
        (None, vec![A.to_owned()]),
        (Some(vec![MISSING.to_owned()]), vec![MISSING.to_owned()]),
        (Some(Vec::new()), Vec::new()),
    ] {
        let selection = resolve_chat_preamble_selection(
            &catalog,
            &for_chat("claude", &[]),
            CHAT,
            choice.as_deref(),
            &[],
        )
        .unwrap();
        assert_eq!(selection.revision, 0);
        assert_eq!(selection.ordered_preamble_ids, expected);
    }
}

#[test]
fn accepts_empty_and_safe_compositions_and_expands_chat_ids_exactly() {
    assert_preamble_selection_composition(CHAT, &[]).unwrap();
    assert_preamble_selection_composition(
        CHAT,
        &[preamble(A, "One", "Target {{chat_id}}", Value::Null)],
    )
    .unwrap();
}

#[test]
fn rejects_a_reordered_pair_that_reconstructs_the_reserved_separator() {
    let entries = [
        preamble(A, "Head", "Synthetic content\n\n", Value::Null),
        preamble(
            B,
            "Tail",
            "\nReferenced file contents from @file mentions:",
            Value::Null,
        ),
    ];
    assert_preamble_selection_composition(CHAT, &entries).unwrap();
    let [a, b] = entries;
    let error: Box<dyn std::error::Error> = assert_preamble_selection_composition(CHAT, &[b, a])
        .unwrap_err()
        .into();
    assert_eq!(
        as_domain_error(error.as_ref()).unwrap().code,
        ErrorCode::PREAMBLE_SELECTION_COMPOSITION_INVALID
    );
}

fn recorded_catalog(value: &Value) -> PreamblesSnapshot {
    PreamblesSnapshot {
        restorable_preambles: Vec::new(),
        revision: garcon_contract::strict_json::decode::<garcon_contract::js_safe_u64::JsSafeU64>(
            &value["revision"],
        )
        .unwrap()
        .get(),
        preambles: value["preambles"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| garcon_contract::preambles::normalize_stored_preamble(row).unwrap())
            .collect(),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct NewChatInput {
    catalog: Value,
    canonical_project_path: String,
    executor_id: Option<String>,
    agent_id: String,
    tags: Vec<String>,
    chat_id: String,
    ordered_preamble_ids: Option<Vec<PreambleId>>,
}

#[test]
fn matches_the_recorded_preamble_selection_cases() {
    replay(
        concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/cases/preamble-selection"
        ),
        |function, args| match function {
            "resolvePreambleSelection" => {
                let selection = argument(args, 0)?;
                let catalog = recorded_catalog(&args[1]);
                serde_json::to_value(resolve_preamble_selection(&selection, &catalog))
                    .map_err(|error| CaseError::undeliverable(error.to_string()))
            }
            "assertPreambleSelectionComposition" => {
                let chat_id: String = argument(args, 0)?;
                let eligible: Vec<Preamble> = argument(args, 1)?;
                assert_preamble_selection_composition(&chat_id, &eligible)
                    .map(|()| undefined())
                    .map_err(case_error)
            }
            "resolveNewChatPreambleSelection" => {
                let input: NewChatInput = argument(args, 0)?;
                let selection = resolve_chat_preamble_selection(
                    &recorded_catalog(&input.catalog),
                    &NewChatPreambleContext {
                        executor_id: input.executor_id.as_deref(),
                        canonical_project_path: &input.canonical_project_path,
                        agent_id: &input.agent_id,
                        tags: &input.tags,
                    },
                    &input.chat_id,
                    input.ordered_preamble_ids.as_deref(),
                    &[],
                )
                .map_err(case_error)?;
                serde_json::to_value(selection)
                    .map_err(|error| CaseError::undeliverable(error.to_string()))
            }
            _ => Err(CaseError::unhandled(function)),
        },
    );
}

fn argument<T: DeserializeOwned>(args: &[Value], index: usize) -> Result<T, CaseError> {
    let value = args
        .get(index)
        .ok_or_else(|| CaseError::undeliverable(format!("missing argument {index}")))?;
    serde_json::from_value(value.clone())
        .map_err(|error| CaseError::undeliverable(error.to_string()))
}

fn case_error(error: impl Into<Box<dyn std::error::Error>>) -> CaseError {
    let error: Box<dyn std::error::Error> = error.into();
    if let Some(domain) = as_domain_error(error.as_ref()) {
        return CaseError::new(domain.kind.name(), &domain.message)
            .with_property("code", domain.code.as_str())
            .with_property("status", domain.status)
            .with_property("retryable", domain.retryable);
    }
    if let Some(TemplateExpansionError::TooLong(limit)) = error.downcast_ref() {
        return CaseError::new("TemplateExpansionTooLongError", error.to_string())
            .with_property("maxLength", limit.max_length);
    }
    CaseError::new("Error", error.to_string())
}

#[test]
fn selection_budget_counts_framing_expanded_tokens_and_utf16_units() {
    let mut eligible = Vec::new();
    for index in 0..2 {
        let preamble: Preamble = serde_json::from_value(serde_json::json!({
            "id": format!("00000000-0000-4000-8000-{index:012}"),
            "enabled": false,
            "title": "Fixture",
            "scope": {"type":"global"},
            "agentIds": [],
            "tagFilter": {"mode":"any","tags":[]},
            "createdAt": "2026-11-28T00:00:00.000Z",
            "updatedAt": "2026-11-28T00:00:00.000Z",
            "content": "",
        }))
        .unwrap();
        eligible.push(preamble);
    }
    let chat_id = "1783725900000200";
    let framing = utf16::len(&render_preamble_prefix(&["", ""]));
    let budget = PREAMBLE_COMBINED_MAX_LENGTH - framing - chat_id.len();
    eligible[0].definition.content = "\u{1f642}".repeat(15_000);
    eligible[1].definition.content = format!("{{{{chat_id}}}}{}", "x".repeat(budget - 30_000));
    assert_preamble_selection_composition(chat_id, &eligible).unwrap();
    eligible[1].definition.content.push('x');
    let error: Box<dyn std::error::Error> =
        assert_preamble_selection_composition(chat_id, &eligible)
            .unwrap_err()
            .into();
    assert_eq!(
        as_domain_error(error.as_ref()).unwrap().code,
        ErrorCode::PREAMBLE_SELECTION_COMPOSITION_INVALID,
    );
}

const ROLES: &str = r#"def send_note(body):
    return body
preamble(name="Notes", groups={
    "default": {"guidance": "Owner only"},
    "member": {"guidance": "Member {{chat_id}}", "exports": [send_note]},
})
"#;

#[test]
fn named_group_projects_qualified_id_and_renders_only_permitted_guidance() {
    let catalog = snapshot([preamble(A, "Notes", "", json!({"script":ROLES}))]);
    let named = format!("{A}:member");
    let saved = resolve_chat_preamble_selection(
        &catalog,
        &for_chat("synthetic", &[]),
        CHAT,
        Some(std::slice::from_ref(&named)),
        &[],
    )
    .unwrap();
    let projection = project_preamble_selection(&saved, &catalog);
    assert_eq!(projection.eligible_preambles[0].id, named);
    let resolved = resolve_preamble_selection(&saved, &catalog);
    assert!(render_selected_script_preamble(resolved.eligible.clone(), || None).is_empty());
    let permitted = render_selected_script_preamble(resolved.eligible, || Some("Allowed".into()));
    assert_eq!(permitted[0].id, A);
    let content = &permitted[0].definition.content;
    assert!(content.contains("Member {{chat_id}}"));
    assert!(content.contains("send_note(body)"));
    assert!(content.contains("<garcon-script>"));
    assert!(!content.contains("Owner only") && !content.contains("return body"));
    assert!(catalog.preambles[0].definition.content.is_empty());
    let libraries = script_libraries_for_entries(&saved, &catalog.preambles).unwrap();
    assert_eq!(libraries[0].group, "member");
    assert_eq!(libraries[0].exports, ["send_note"]);
    assert!(!libraries[0].source.contains("preamble("));
    let defaults =
        resolve_chat_preamble_selection(&catalog, &for_chat("synthetic", &[]), CHAT, None, &[])
            .unwrap();
    assert_eq!(
        resolve_preamble_selection(&defaults, &catalog).eligible[0]
            .definition
            .content,
        "Owner only"
    );
}

#[test]
fn rejects_bad_groups_and_collisions_but_allows_scripts_from_other_projects() {
    let catalog = snapshot([
        preamble(A, "First", "", json!({"script":ROLES})),
        preamble(B, "Second", "", json!({"script":ROLES})),
        preamble(C, "Text", "ordinary", Value::Null),
    ]);
    let named = format!("{A}:member");
    for ids in [
        vec![named.clone(), A.to_owned()],
        vec![named.clone(), format!("{B}:member")],
        vec![format!("{A}:other")],
        vec![format!("{C}:member")],
        vec![format!("{MISSING}:member")],
    ] {
        assert!(
            resolve_chat_preamble_selection(
                &catalog,
                &for_chat("synthetic", &[]),
                CHAT,
                Some(&ids),
                &[]
            )
            .is_err()
        );
    }
    let stale = selection(&[MISSING]);
    assert!(
        script_libraries_for_entries(&stale, &catalog.preambles)
            .unwrap()
            .is_empty()
    );
    assert!(script_requirements(&stale, &catalog).is_err());
    let scoped = snapshot([preamble(
        A,
        "Scoped",
        "",
        json!({"script":ROLES,"scope":{"type":"project-paths","rules":[{"projectPath":"/other","includeNested":true}]}}),
    )]);
    assert!(validate_selection_update(&selection(&[A]), &[], &scoped).is_ok());
}

#[test]
fn bounds_selected_source_independently_of_guidance() {
    let catalog=snapshot([A,B,C].map(|id|{
        let name=format!("note_{}",&id[..4]);
        let source=format!("def {name}():\n    return '{}'\npreamble(name='Notes', groups={{'default': {{'exports': [{name}]}}}})\n","x".repeat(180_000));
        preamble(id,"Notes","",json!({"script":source}))
    }));
    assert!(validate_selection_update(&selection(&[A, B]), &[], &catalog).is_ok());
    let error: Box<dyn std::error::Error> =
        validate_selection_update(&selection(&[A, B, C]), &[], &catalog)
            .unwrap_err()
            .into();
    assert_eq!(
        as_domain_error(error.as_ref()).unwrap().message,
        "Selected script preambles exceed 512 KiB"
    );
}

#[test]
fn strict_requirements_include_guidance_only_roles_and_only_selected_persistence() {
    let source = r#"def remember(body):
    chat_data["note"] = body

preamble(name="Notes", groups={
    "default": {"exports": [remember]},
    "reader": {"guidance": "Read notes"},
})"#;
    let catalog = snapshot([
        preamble(A, "Notes", "", json!({"script":source})),
        preamble(B, "Other", "", json!({"script":ROLES})),
        preamble(C, "Text", "ordinary", Value::Null),
    ]);
    let requirements = |ids: &[&str]| script_requirements(&selection(ids), &catalog);
    assert_eq!(requirements(&[]).unwrap(), None);
    assert_eq!(requirements(&[C]).unwrap(), None);
    assert_eq!(
        requirements(&[&format!("{A}:reader"), C]).unwrap(),
        Some(ScriptRequirements {
            requires_chat_data: false
        })
    );
    assert_eq!(
        requirements(&[A, B]).unwrap(),
        Some(ScriptRequirements {
            requires_chat_data: true
        })
    );
    assert!(requirements(&[A, MISSING]).is_err());
    assert!(requirements(&[&format!("{A}:missing")]).is_err());
    assert!(requirements(&[A, &format!("{A}:reader")]).is_err());
}

#[test]
fn strict_requirements_reject_export_collisions_but_allow_text_from_other_projects() {
    let catalog = snapshot([
        preamble(A, "Notes", "", json!({"script":ROLES})),
        preamble(B, "Other", "", json!({"script":ROLES})),
        preamble(
            C,
            "Text",
            "ordinary",
            json!({"scope":{"type":"project-paths","rules":[{"projectPath":"/other","includeNested":true}]}}),
        ),
    ]);
    let saved = selection(&[&format!("{A}:member"), &format!("{B}:member")]);
    assert!(script_requirements(&saved, &catalog).is_err());
    assert!(script_requirements(&selection(&[C]), &catalog).is_ok());
    assert!(
        script_libraries_for_entries(&selection(&[C]), &catalog.preambles)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn strict_selection_reports_the_first_invalid_entry() {
    let catalog = snapshot([preamble(A, "Text", "ordinary", Value::Null)]);
    for (ids, expected) in [
        ([A, A, MISSING], "Select each prompt or script only once"),
        ([MISSING, A, A], "Requested prompt or script is missing"),
    ] {
        let error: Box<dyn std::error::Error> = script_requirements(&selection(&ids), &catalog)
            .unwrap_err()
            .into();
        assert_eq!(as_domain_error(error.as_ref()).unwrap().message, expected);
    }
}

#[test]
fn validation_and_pinning_apply_the_same_expanded_source_limit() {
    let source = format!(
        "def choose():\n{}preamble(name='Size', groups={{'default': {{'exports': [choose]}}}})",
        "    value = 'self:default'\n".repeat(6000)
    );
    let catalog = snapshot([preamble(A, "Size", "", json!({"script":source}))]);
    let saved = selection(&[A]);
    for error in [
        script_requirements(&saved, &catalog).unwrap_err(),
        validate_selection_update(&saved, &[], &catalog).unwrap_err(),
        script_libraries_for_entries(&saved, &catalog.preambles).unwrap_err(),
    ] {
        let error: Box<dyn std::error::Error> = error.into();
        assert_eq!(
            as_domain_error(error.as_ref()).unwrap().message,
            "Selected preamble exceeds 256 KiB"
        );
    }
}

#[test]
fn projection_keeps_the_first_group_when_saved_ids_share_a_base() {
    let catalog = snapshot([preamble(A, "Notes", "", json!({"script":ROLES}))]);
    let named = format!("{A}:member");
    for [first, duplicate] in [[named.as_str(), A], [A, named.as_str()]] {
        let saved = selection(&[first, duplicate]);
        let projection = project_preamble_selection(&saved, &catalog);
        assert_eq!(
            json!(projection.eligible_preambles),
            json!([{"id": first, "title": "Notes"}])
        );
        assert_eq!(
            json!(projection.unavailable),
            json!([{"id": duplicate, "reason": "missing"}])
        );
        let resolved = resolve_preamble_selection(&saved, &catalog);
        assert_eq!(resolved.eligible[0].id, A);
        assert_eq!(resolved.unavailable, projection.unavailable);
    }
}

#[test]
fn unavailable_text_can_stay_selected_but_cannot_be_added() {
    let mut catalog = snapshot([preamble(A, "Broken", "", Value::Null)]);
    catalog.preambles[0].definition.content = "Preserved for editing".into();
    catalog.preambles[0].definition.text_error = Some("Combined limit".into());
    assert!(default_ordered_preamble_ids(&catalog, &for_chat("example", &[])).is_empty());
    let saved = selection(&[A]);
    let resolved = resolve_preamble_selection(&saved, &catalog);
    assert!(resolved.eligible.is_empty());
    assert_eq!(
        resolved.unavailable[0].reason,
        PreambleSelectionUnavailableReason::Missing
    );
    assert_eq!(resolved.unavailable.len(), 1);
    assert!(validate_selection_update(&saved, &[], &catalog).is_err());
    assert!(validate_selection_update(&saved, &saved.ordered_preamble_ids, &catalog).is_ok());
    assert!(
        script_libraries_for_entries(&saved, &catalog.preambles)
            .unwrap()
            .is_empty()
    );
    assert!(
        resolve_chat_preamble_selection(
            &catalog,
            &for_chat("example", &[]),
            CHAT,
            Some(&saved.ordered_preamble_ids),
            &[]
        )
        .is_err()
    );
}

#[tokio::test]
async fn interrupted_cleanup_repeats_without_changing_kept_selections() {
    let root = tempfile::tempdir().unwrap();
    let chats = root.path().join("chats.json");
    let schedules = root.path().join("scheduled-prompts.json");
    let entries = [
        preamble(
            A,
            "Role",
            "",
            json!({"script":ROLES,"scope":{"type":"project-paths","rules":[
                {"projectPath":"/repo","includeNested":true}
            ]}}),
        ),
        preamble(B, "Notes", "Text", Value::Null),
    ];
    let role = format!("{A}:member");
    let saved = selection(&[B, &role, MISSING]);
    let file = json!({"sessions":{
        "one":{"projectPath":"/repo","executorId":"remote","preambleSelection":saved},
        "two":{"projectPath":"/repo/sub","preambleSelection":saved},
        "three":{"preambleSelection":saved}
    }});
    tokio::fs::write(&chats, file.to_string()).await.unwrap();
    tokio::fs::write(&schedules, "{").await.unwrap();
    assert!(
        remove_skipped_selections(root.path(), &entries)
            .await
            .is_err()
    );
    let read =
        |file| garcon_js::json::from_strict_slice::<Value>(&std::fs::read(file).unwrap()).unwrap();
    let sessions = read(&chats);
    assert_eq!(
        sessions["sessions"]["one"]["preambleSelection"],
        json!(selection(&[B, MISSING]))
    );
    assert_eq!(sessions["sessions"]["two"], file["sessions"]["two"]);
    assert_eq!(
        sessions["sessions"]["three"]["preambleSelection"],
        json!(selection(&[B, MISSING]))
    );
    let prompts = json!({"prompts":[
        {"target":{"type":"new-chat","projectPath":"/other","preambleChoice":{"mode":"explicit","orderedPreambleIds":[role]}}},
        {"target":{"type":"new-chat","projectPath":"/other","preambleChoice":{"mode":"defaults"}}}
    ]});
    tokio::fs::write(&schedules, prompts.to_string())
        .await
        .unwrap();
    remove_skipped_selections(root.path(), &entries)
        .await
        .unwrap();
    assert_eq!(read(&chats), sessions);
    let after = read(&schedules);
    assert_eq!(
        after["prompts"][0]["target"]["preambleChoice"],
        json!({"mode":"explicit","orderedPreambleIds":[]})
    );
    assert_eq!(after["prompts"][1], prompts["prompts"][1]);
}

#[test]
fn defaults_count_toward_the_budget_and_project_paths_are_checked_at_selection() {
    let row = preamble(
        A,
        "Large",
        "{{arguments}}{{arguments}}",
        json!({"defaultArguments":"a".repeat(32_000)}),
    );
    assert!(
        crate::preambles::catalog_budget::composition_violation(&[row])
            .unwrap()
            .is_some()
    );
    let manual = preamble(A, "Path", "{{project_path}}", json!({"enabled":false}));
    let path = "x".repeat(64_001);
    let mut context = for_chat("codex", &[]);
    context.canonical_project_path = &path;
    assert!(
        resolve_chat_preamble_selection(
            &snapshot([manual]),
            &context,
            CHAT,
            Some(&[A.into()]),
            &[]
        )
        .is_err()
    );
}

#[test]
fn budget_checks_each_automatic_path_even_with_the_same_selection() {
    let row = preamble(
        A,
        "Path",
        &"{{project_path}}".repeat(1000),
        json!({
            "scope":{"type":"project-paths","rules":[
                {"projectPath":"/short","includeNested":false},
                {"projectPath":format!("/{}", "x".repeat(64)),"includeNested":false}
            ]}
        }),
    );
    assert!(
        crate::preambles::catalog_budget::composition_violation(&[row])
            .unwrap()
            .is_some()
    );
}

#[tokio::test]
async fn cleanup_matches_resolved_scheduled_projects_in_executor_format() {
    let root = tempfile::tempdir().unwrap();
    let workspace = garcon_base::path_boundary::realpath(root.path())
        .await
        .unwrap();
    let real = workspace.join("real");
    std::fs::create_dir(&real).unwrap();
    let stored = real.to_str().unwrap().replace('\\', "/");
    #[cfg(unix)]
    let link = {
        let link = workspace.join("link");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        link
    };
    #[cfg(not(unix))]
    let link = real;
    let rules = [(stored.as_str(), None), ("C:/repo", Some("remote"))].map(
        |(path, executor)| json!({"projectPath":path,"includeNested":false,"executorId":executor}),
    );
    let entries = [preamble(
        A,
        "Notes",
        "Text",
        json!({"scope":{"type":"project-paths","rules":rules}}),
    )];
    let target = |path: &str, executor: Value| {
        json!({"target":{"type":"new-chat","projectPath":path,"executorId":executor,
            "preambleChoice":{"mode":"explicit","orderedPreambleIds":[A]}}})
    };
    let link = link.to_str().unwrap().replace('\\', "/");
    let prompts = json!({"prompts":[
        target(&link, Value::Null),
        target(&format!("{link}/"), json!("local")),
        target("C:/repo/", json!("remote")),
        target("/other", Value::Null),
    ]});
    let file = workspace.join("scheduled-prompts.json");
    std::fs::write(&file, prompts.to_string()).unwrap();
    remove_skipped_selections(&workspace, &entries)
        .await
        .unwrap();
    let after: Value = garcon_js::json::from_strict_slice(&std::fs::read(&file).unwrap()).unwrap();
    let kept: Vec<_> = after["prompts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|prompt| &prompt["target"]["preambleChoice"]["orderedPreambleIds"])
        .collect();
    assert_eq!(kept, [&json!([A]), &json!([A]), &json!([A]), &json!([])]);
}
