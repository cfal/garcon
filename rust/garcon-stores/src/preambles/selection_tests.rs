use garcon_base::domain_error::as_domain_error;
use garcon_cases::{CaseError, markers::undefined, replay};
use garcon_contract::template_tokens::TemplateExpansionError;
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::Value;

use super::*;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct NewChatInput {
    catalog: PreamblesSnapshot,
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
                let catalog = argument(args, 1)?;
                let path: String = argument(args, 2)?;
                let executor_id = args.get(3).and_then(Value::as_str);
                serde_json::to_value(resolve_preamble_selection(
                    &selection,
                    &catalog,
                    &path,
                    executor_id,
                ))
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
                let selection = resolve_new_chat_preamble_selection(
                    &input.catalog,
                    &NewChatPreambleContext {
                        executor_id: input.executor_id.as_deref(),
                        canonical_project_path: &input.canonical_project_path,
                        agent_id: &input.agent_id,
                        tags: &input.tags,
                    },
                    &input.chat_id,
                    input.ordered_preamble_ids.as_deref(),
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

fn case_error(error: Box<dyn std::error::Error>) -> CaseError {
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
    let error = assert_preamble_selection_composition(chat_id, &eligible).unwrap_err();
    assert_eq!(
        as_domain_error(error.as_ref()).unwrap().code,
        ErrorCode::PREAMBLE_SELECTION_COMPOSITION_INVALID,
    );
}
