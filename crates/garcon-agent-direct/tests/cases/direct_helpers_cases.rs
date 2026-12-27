use garcon_agent_direct::{
    errors::classify_direct_integration_error, reasoning_effort::resolve_direct_explicit_effort,
    response_media_type::is_json_response, router::direct_endpoint_fingerprint,
    runtime_types::DirectEndpointRuntime, single_query_options::direct_single_query_timeout_ms,
    strip_think_blocks::strip_think_blocks,
};
use garcon_agents_common::shared::attachments::{
    AttachmentInput, append_text_attachment_context, attachment_document_block,
    fits_inline_text_attachment, parse_attachment_data_url,
};
use garcon_cases::{CaseError, markers::undefined, replay, round_tripped, unknown};
use garcon_contract::{
    agent_execution::AgentEndpointSelection,
    chat_modes::{THINKING_MODE_VALUES, ThinkingMode},
};
use garcon_interface::errors::AgentIntegrationError;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};

fn typed<T: DeserializeOwned>(function: &str, value: Option<&Value>) -> Result<T, CaseError> {
    let value = round_tripped(function, value)?
        .ok_or_else(|| CaseError::undeliverable("expected the original typed argument"))?;
    serde_json::from_value(value.into_owned())
        .map_err(|error| CaseError::undeliverable(error.to_string()))
}

fn wire(value: impl Serialize) -> Result<Value, CaseError> {
    let bytes =
        serde_json::to_vec(&value).map_err(|error| CaseError::undeliverable(error.to_string()))?;
    garcon_js::json::from_slice(&bytes).map_err(|error| CaseError::undeliverable(error.to_string()))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Attachment {
    data: String,
    name: Option<String>,
    mime_type: Option<String>,
}

impl Attachment {
    fn input(&self) -> AttachmentInput<'_> {
        AttachmentInput {
            data: &self.data,
            name: self.name.as_deref(),
            mime_type: self.mime_type.as_deref(),
        }
    }
}

#[derive(Deserialize)]
struct Endpoint {
    selection: AgentEndpointSelection,
    credential: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct QueryOptions {
    timeout_ms: Option<f64>,
}

#[test]
fn recorded_direct_helpers_match() {
    let stats = replay(
        concat!(env!("CARGO_MANIFEST_DIR"), "/tests/cases/direct-helpers"),
        |function, args| {
            let first = args.first();
            match function {
                "stripReasoning" => Ok(json!(strip_think_blocks(&typed::<String>(
                    function, first
                )?))),
                "explicitEffort" => {
                    let effort = resolve_direct_explicit_effort(unknown(function, first)?.as_ref());
                    effort.map_or_else(|| Ok(undefined()), wire)
                }
                "queryTimeout" => {
                    let options: QueryOptions = typed(function, first)?;
                    Ok(json!(direct_single_query_timeout_ms(options.timeout_ms)))
                }
                "routeFingerprint" => {
                    let endpoint: Endpoint = typed(function, first)?;
                    Ok(json!(direct_endpoint_fingerprint(&DirectEndpointRuntime {
                        selection: endpoint.selection,
                        credential: endpoint.credential,
                        private_headers: Default::default(),
                    })))
                }
                "attachmentData" => wire(parse_attachment_data_url(Some(&typed::<String>(
                    function, first,
                )?))),
                "inlineAttachment" => Ok(json!(fits_inline_text_attachment(
                    typed::<Attachment>(function, first)?.input()
                ))),
                "attachmentDocument" => wire(attachment_document_block(
                    typed::<Attachment>(function, first)?.input(),
                )),
                "attachmentContext" => {
                    let attachments: Vec<Attachment> = typed(function, args.get(1))?;
                    Ok(json!(append_text_attachment_context(
                        &typed::<String>(function, first)?,
                        attachments.iter().map(Attachment::input)
                    )))
                }
                "jsonMediaType" => Ok(json!(is_json_response(
                    typed::<Option<String>>(function, first)?.as_deref()
                ))),
                "classifyFailure" => {
                    let error =
                        classify_direct_integration_error(typed::<String>(function, first)?.into());
                    let error = error
                        .downcast_ref::<AgentIntegrationError>()
                        .ok_or_else(|| {
                            CaseError::undeliverable("provider error was not classified")
                        })?;
                    Ok(
                        json!({"code": error.code.as_str(), "message": error.message, "retryable": error.retryable}),
                    )
                }
                _ => Err(CaseError::unhandled(function)),
            }
        },
    );
    assert_eq!(stats.with_wildcards, 0);
}

#[test]
fn omits_default_and_invalid_values() {
    for value in [Value::Null, json!("none"), json!("invalid")] {
        assert_eq!(resolve_direct_explicit_effort(&value), None, "{value}");
    }
}

#[test]
fn preserves_every_explicit_canonical_effort() {
    for &effort in THINKING_MODE_VALUES {
        if effort != ThinkingMode::None {
            assert_eq!(
                resolve_direct_explicit_effort(&json!(effort.as_str())),
                Some(effort)
            );
        }
    }
}

#[test]
fn normalizes_persisted_legacy_aliases() {
    for (legacy, effort) in [
        ("think", ThinkingMode::Low),
        ("think-hard", ThinkingMode::Medium),
        ("think-harder", ThinkingMode::High),
        ("ultrathink", ThinkingMode::Max),
    ] {
        assert_eq!(resolve_direct_explicit_effort(&json!(legacy)), Some(effort));
    }
}

#[test]
fn recognizes_json_and_structured_json_media_types() {
    assert!(is_json_response(Some("application/json")));
    assert!(is_json_response(Some(
        "application/problem+json; charset=utf-8"
    )));
}

#[test]
fn treats_sse_and_missing_content_types_as_streaming_responses() {
    assert!(!is_json_response(Some("text/event-stream; charset=utf-8")));
    assert!(!is_json_response(None));
}

#[test]
fn removes_multiline_and_repeated_think_blocks_before_trimming() {
    assert_eq!(
        strip_think_blocks(
            " \n<think>\nprivate reasoning\n</think>\nVisible\n<THINK mode=\"deep\">more</THINK>\n "
        ),
        "Visible"
    );
}

#[test]
fn removes_an_unterminated_think_block_through_the_end_of_the_response() {
    assert_eq!(strip_think_blocks("Visible\n<think>unfinished"), "Visible");
    assert_eq!(strip_think_blocks("<think>only reasoning"), "");
}

#[test]
fn treats_text_before_an_orphan_closing_tag_as_reasoning_with_a_lost_opening_tag() {
    assert_eq!(
        strip_think_blocks("leaked reasoning</think>\nVisible"),
        "Visible"
    );
    assert_eq!(
        strip_think_blocks("first</think>second</think>\nVisible"),
        "Visible"
    );
    assert_eq!(strip_think_blocks("reasoning only</think >"), "");
}

#[test]
fn removes_nested_think_blocks_without_leaking_the_outer_block() {
    assert_eq!(
        strip_think_blocks("<think>outer<think>inner</think>still outer</think>\nVisible"),
        "Visible"
    );
    assert_eq!(
        strip_think_blocks(
            "Subject line\n<think>outer<think>inner</think>still outer</think>\nBody"
        ),
        "Subject line\n\nBody"
    );
}

#[test]
fn preserves_visible_formatting_and_unrelated_markup() {
    assert_eq!(
        strip_think_blocks("  feat: subject\n\nBody line  "),
        "feat: subject\n\nBody line"
    );
    assert_eq!(
        strip_think_blocks("<thinkingly>visible</thinkingly>"),
        "<thinkingly>visible</thinkingly>"
    );
}

#[test]
fn keeps_the_30_second_default_and_bounds_explicit_timeouts() {
    for (input, timeout) in [
        (None, 30_000),
        (Some(110_000.0), 110_000),
        (Some(900_000.0), 900_000),
        (Some(10.0), 1_000),
        (Some(999_000.0), 900_000),
    ] {
        assert_eq!(direct_single_query_timeout_ms(input), timeout, "{input:?}");
    }
}
