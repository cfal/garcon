use garcon_contract::agent_execution::{AgentAttachment, AgentAttachmentKind};
use garcon_contract::chat_command_contracts::{
    PermissionDecisionPayload, PermissionDecisionResponse,
};
use garcon_contract::chat_types::{
    AssistantMessage, AssistantProgressMessage, ChatMessage, ErrorMessage, ThinkingMessage,
    UserMessage, parse_chat_message,
};
use garcon_contract::cli_presentation::{CliBodyDisclosure, CliRowFormat};
use garcon_contract::preamble_prefix::{PreamblePrefixFormat, PreamblePrefixReceipt};
use garcon_contract::preambles::PendingPreambleBoundary;
use garcon_contract::transcript_seed::{NativeSeedFormat, NativeSeedPlacement, NativeSeedReceipt};
use garcon_interface::producer::{
    AgentEstablishedSession, AgentPermissionOption, AgentRunFailureDetail,
};
use garcon_interface::transcript::AgentNativeSessionRef;
use garcon_js::Number;
use garcon_js::json::{self, Opaque};
use proptest::prelude::*;
use serde_json::{Map, Value, json};

use crate::blocks::{
    BLOCK_MAX_PAYLOAD_BYTES, BLOCK_MAX_ROWS, BlockDecoder, BlockEncoder, BlockRowRef,
};
use crate::codec::{
    EncodedLedgerDraft, StoredLedgerRow, decode_cloned_stored_rows, decode_ledger_row,
    encode_draft_for_staging, encode_ledger_draft, materialize_staged_row,
};
use crate::contracts::{
    LedgerAgentSwitchDetail, LedgerCliRowNoticeDetail, LedgerNoticeDetail,
    LedgerPermissionLifecycle, LedgerPermissionTool, LedgerPreambleSelectionChangedNoticeDetail,
    LedgerRowData, LedgerRowDraft, LedgerUserInputDetail, RunOrigin, RunOutcome,
    transcript_view_id,
};

const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;
const PREAMBLE_PREFIX_MAX_CODE_UNITS: usize = 64_000;
const VIEW_ID: &str = "synthetic-view";

fn text() -> impl Strategy<Value = String> {
    prop_oneof![
        "[a-z][a-z0-9 -]{0,8}",
        prop::collection::vec(any::<char>(), 1..6).prop_map(String::from_iter),
    ]
}

fn identifier() -> impl Strategy<Value = String> {
    "[a-z0-9][a-z0-9-]{0,15}"
}

fn single_line_title() -> impl Strategy<Value = String> {
    prop_oneof![
        3 => "[a-zA-Z0-9]([a-zA-Z0-9 ]{0,6}[a-zA-Z0-9])?",
        1 => Just("\u{1f600}".repeat(120)),
    ]
}

fn correlation_id() -> impl Strategy<Value = String> {
    prop_oneof![
        2 => identifier(),
        1 => "[a-z0-9]{256}",
        1 => prop::collection::vec(prop::char::range('\u{10000}', '\u{10ffff}'), 64)
            .prop_map(String::from_iter),
    ]
}

fn uuid() -> impl Strategy<Value = String> {
    "[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}"
}

fn sha256_hex() -> impl Strategy<Value = String> {
    "[0-9a-f]{64}"
}

fn hex_color() -> impl Strategy<Value = String> {
    "#[0-9a-f]{6}"
}

fn timestamp() -> impl Strategy<Value = String> {
    (0..=4_102_444_800_000_i64).prop_map(|epoch_ms| garcon_js::to_iso_string(epoch_ms).unwrap())
}

fn executor_id() -> impl Strategy<Value = String> {
    prop_oneof![Just("local".to_owned()), uuid()]
}

fn safe_integer(least: u64) -> impl Strategy<Value = u64> {
    prop_oneof![
        least..=MAX_SAFE_INTEGER,
        prop::sample::select(vec![
            least,
            least + 1,
            MAX_SAFE_INTEGER - 1,
            MAX_SAFE_INTEGER
        ]),
    ]
}

fn key() -> impl Strategy<Value = String> {
    prop_oneof![
        3 => text(),
        1 => (0..12_u32).prop_map(|index| index.to_string()),
        1 => prop::sample::select(vec!["", "01", "-1", "4294967294", "4294967295"])
            .prop_map(str::to_owned),
    ]
}

fn json_value() -> BoxedStrategy<Value> {
    let leaf = prop_oneof![
        Just(Value::Null),
        any::<bool>().prop_map(Value::Bool),
        any::<f64>()
            .prop_filter("finite", |number| number.is_finite())
            .prop_map(Value::from),
        any::<i64>().prop_map(Value::from),
        prop::sample::select(vec![
            -0.0,
            1e21,
            1e-7,
            9_007_199_254_740_992.0,
            f64::from_bits(1),
            f64::MAX
        ])
        .prop_map(Value::from),
        text().prop_map(Value::String),
    ];
    leaf.prop_recursive(3, 24, 4, |inner| {
        prop_oneof![
            prop::collection::vec(inner.clone(), 0..4).prop_map(Value::Array),
            prop::collection::vec((key(), inner), 0..4)
                .prop_map(|entries| Value::Object(entries.into_iter().collect())),
        ]
    })
    .boxed()
}

fn json_object() -> BoxedStrategy<Opaque> {
    prop::collection::vec((key(), json_value()), 0..4)
        .prop_map(|entries| Opaque::from_value(Value::Object(entries.into_iter().collect())))
        .boxed()
}

fn parsed_message(message: Value) -> ChatMessage {
    match parse_chat_message(&message) {
        Ok(Some(parsed)) => parsed,
        other => panic!("{message} did not parse as a chat message: {other:?}"),
    }
}

fn user_presentation() -> BoxedStrategy<Value> {
    let style = prop_oneof![
        prop::sample::select(vec!["info", "notice", "error"]).prop_map(|style| json!(style)),
        Just(json!("custom")),
    ];
    let styled = (
        style,
        hex_color(),
        hex_color(),
        prop::option::of(single_line_title()),
        prop::option::of(prop::sample::select(vec!["expanded", "collapsed"])),
    )
        .prop_map(|(style, light, dark, title, disclosure)| {
            let mut presentation = json!({ "origin": "cli", "style": style });
            if style == "custom" {
                presentation["customStyle"] = json!({ "lightAccent": light, "darkAccent": dark });
            }
            if let Some(title) = title {
                presentation["title"] = json!(title);
            }
            if let Some(disclosure) = disclosure {
                presentation["disclosure"] = json!(disclosure);
            }
            presentation
        });
    prop_oneof![
        3 => styled,
        1 => Just(json!({ "origin": "cli", "disclosure": "collapsed" })),
    ]
    .boxed()
}

fn user_metadata() -> BoxedStrategy<Value> {
    (
        any::<bool>(),
        prop::option::of(prop::sample::select(vec!["plain", "markdown"])),
        prop::collection::vec(
            (
                prop::sample::select(vec![
                    "clientRequestId",
                    "clientMessageId",
                    "upstreamRequestId",
                    "turnId",
                ]),
                identifier(),
            ),
            0..4,
        ),
    )
        .prop_map(|(literal, format, identifiers)| {
            let mut metadata = Map::new();
            if literal {
                metadata.insert("contentMode".into(), json!("literal"));
            }
            if let Some(format) = format {
                metadata.insert("contentFormat".into(), json!(format));
            }
            for (key, identifier) in identifiers {
                metadata.insert(key.into(), json!(identifier));
            }
            Value::Object(metadata)
        })
        .boxed()
}

fn user_message() -> BoxedStrategy<UserMessage> {
    let image = (text(), text(), prop::option::of(text())).prop_map(|(data, name, mime_type)| {
        let mut image = json!({ "data": data, "name": name });
        if let Some(mime_type) = mime_type {
            image["mimeType"] = json!(mime_type);
        }
        image
    });
    (
        timestamp(),
        prop_oneof![Just(String::new()), text()],
        prop::option::of(prop::collection::vec(image, 0..3)),
        prop::option::of(user_metadata()),
        prop::option::of(user_presentation()),
    )
        .prop_map(|(timestamp, content, images, metadata, presentation)| {
            let mut message =
                json!({ "type": "user-message", "timestamp": timestamp, "content": content });
            if let Some(images) = images {
                message["images"] = json!(images);
            }
            if let Some(metadata) = metadata {
                message["metadata"] = metadata;
            }
            if let Some(presentation) = presentation {
                message["presentation"] = presentation;
            }
            match parsed_message(message) {
                ChatMessage::User(message) => message,
                other => panic!("expected a user message, got {other:?}"),
            }
        })
        .boxed()
}

fn preamble_boundary() -> BoxedStrategy<PendingPreambleBoundary> {
    (identifier(), 0..5_u8, safe_integer(0))
        .prop_map(|(ownership_epoch, kind, revision)| match kind {
            0 => PendingPreambleBoundary::NewChat { ownership_epoch },
            1 => PendingPreambleBoundary::Fork { ownership_epoch },
            2 => PendingPreambleBoundary::Continuation { ownership_epoch },
            3 => PendingPreambleBoundary::AgentSwitch { ownership_epoch },
            _ => PendingPreambleBoundary::SelectionChange {
                ownership_epoch,
                selection_revision: revision,
            },
        })
        .boxed()
}

fn preamble_prefix_receipt() -> BoxedStrategy<PreamblePrefixReceipt> {
    let code_unit_length = prop_oneof![
        1..=PREAMBLE_PREFIX_MAX_CODE_UNITS,
        prop::sample::select(vec![1, PREAMBLE_PREFIX_MAX_CODE_UNITS]),
    ];
    (code_unit_length, sha256_hex())
        .prop_map(|(code_unit_length, sha256)| PreamblePrefixReceipt {
            format: PreamblePrefixFormat::PreambleV1,
            code_unit_length,
            sha256,
        })
        .boxed()
}

fn user_input_detail() -> BoxedStrategy<LedgerUserInputDetail> {
    let attachment =
        (text(), prop::option::of(text()), text()).prop_map(|(data, name, mime_type)| {
            AgentAttachment {
                kind: AgentAttachmentKind::Image,
                data,
                name,
                mime_type,
            }
        });
    (
        prop::option::of(identifier()),
        user_message(),
        prop::collection::vec(attachment, 0..3),
        any::<bool>(),
        prop::option::of(preamble_boundary()),
        prop::option::of(preamble_prefix_receipt()),
    )
        .prop_map(
            |(client_message_id, message, attachments, steer, boundary, receipt)| {
                LedgerUserInputDetail {
                    client_message_id,
                    message,
                    attachments,
                    steer,
                    preamble_prefix_receipt: receipt.filter(|_| boundary.is_some()),
                    preamble_boundary: boundary,
                }
            },
        )
        .boxed()
}

fn user_input() -> BoxedStrategy<LedgerRowData> {
    user_input_detail()
        .prop_map(|detail| LedgerRowData::UserInput { detail })
        .boxed()
}

fn image_attachments(message: &UserMessage) -> Vec<AgentAttachment> {
    message
        .images
        .iter()
        .flatten()
        .map(|image| AgentAttachment {
            kind: AgentAttachmentKind::Image,
            data: image.data.clone(),
            name: (!image.name.is_empty()).then(|| image.name.clone()),
            mime_type: image
                .mime_type
                .clone()
                .unwrap_or_else(|| "application/octet-stream".into()),
        })
        .collect()
}

fn image_attachment_input() -> BoxedStrategy<LedgerRowData> {
    (user_input_detail(), 0..6_u8)
        .prop_map(|(mut detail, variation)| {
            let mut attachments = image_attachments(&detail.message);
            match variation {
                1 => drop(attachments.pop()),
                2 => attachments.reverse(),
                3 => {
                    if let Some(first) = attachments.first_mut() {
                        first.name = Some("renamed attachment".into());
                    }
                }
                4 => {
                    if let Some(first) = attachments.first_mut() {
                        first.mime_type.push_str("+other");
                    }
                }
                5 => attachments.append(&mut detail.attachments),
                _ => {}
            }
            detail.attachments = attachments;
            LedgerRowData::UserInput { detail }
        })
        .boxed()
}

fn inline_attachment_encoding(draft: &LedgerRowDraft) -> String {
    let LedgerRowData::UserInput { detail } = &draft.data else {
        panic!("expected a user-input draft");
    };
    let provider_meta = draft
        .provider_meta
        .as_ref()
        .map_or(Value::Null, |meta| json::clone_value(meta.as_value()));
    json::stable_stringify(&json!({
        "providerMeta": provider_meta,
        "value": serde_json::to_value(detail).unwrap(),
    }))
}

fn bash_tool_use(timestamp: String, tool_id: String, command: String) -> ChatMessage {
    parsed_message(json!({
        "type": "bash-tool-use",
        "timestamp": timestamp,
        "toolId": tool_id,
        "command": command,
    }))
}

fn tool_result(timestamp: String, tool_id: String, content: Value, is_error: bool) -> ChatMessage {
    let content = if content.is_null() {
        json!("")
    } else {
        content
    };
    parsed_message(json!({
        "type": "tool-result",
        "timestamp": timestamp,
        "toolId": tool_id,
        "content": content,
        "isError": is_error,
    }))
}

fn provider_row() -> BoxedStrategy<LedgerRowData> {
    let message = prop_oneof![
        (timestamp(), text()).prop_map(|(timestamp, content)| {
            ChatMessage::Assistant(AssistantMessage {
                timestamp,
                content,
                questions: None,
            })
        }),
        (timestamp(), text()).prop_map(|(timestamp, content)| ChatMessage::Thinking(
            ThinkingMessage { timestamp, content }
        )),
        (timestamp(), text()).prop_map(|(timestamp, content)| {
            ChatMessage::AssistantProgress(AssistantProgressMessage { timestamp, content })
        }),
        (timestamp(), text()).prop_map(|(timestamp, content)| ChatMessage::Error(ErrorMessage {
            timestamp,
            content
        })),
        user_message().prop_map(ChatMessage::User),
        (timestamp(), identifier(), text())
            .prop_map(|(timestamp, tool_id, command)| bash_tool_use(timestamp, tool_id, command)),
        (timestamp(), identifier(), json_value(), any::<bool>()).prop_map(
            |(timestamp, tool_id, content, is_error)| {
                tool_result(timestamp, tool_id, content, is_error)
            }
        ),
    ];
    message
        .prop_map(|message| LedgerRowData::ProviderRow { message })
        .boxed()
}

fn cli_row_notice() -> BoxedStrategy<LedgerNoticeDetail> {
    let presentation = prop_oneof![
        prop::sample::select(vec!["info", "notice", "error"])
            .prop_map(|style| json!({ "style": style })),
        (hex_color(), hex_color()).prop_map(|(light, dark)| {
            json!({
                "style": "custom",
                "customStyle": { "lightAccent": light, "darkAccent": dark },
            })
        }),
    ];
    (
        identifier(),
        presentation,
        any::<bool>(),
        any::<bool>(),
        prop::option::of(text()),
    )
        .prop_map(
            |(client_message_id, presentation, markdown, collapsed, title)| {
                LedgerNoticeDetail::CliRow(LedgerCliRowNoticeDetail {
                    client_message_id,
                    presentation: Opaque::from_value(presentation),
                    format: if markdown {
                        CliRowFormat::Markdown
                    } else {
                        CliRowFormat::Plain
                    },
                    disclosure: if collapsed {
                        CliBodyDisclosure::Collapsed
                    } else {
                        CliBodyDisclosure::Expanded
                    },
                    title,
                })
            },
        )
        .boxed()
}

fn preamble_entries() -> BoxedStrategy<Vec<Opaque>> {
    let count = prop_oneof![0..4_usize, Just(100_usize)];
    count
        .prop_flat_map(|count| {
            (
                prop::collection::btree_set(uuid(), count),
                prop::collection::vec(prop::option::of(single_line_title()), count),
            )
        })
        .prop_map(|(ids, titles)| {
            ids.into_iter()
                .zip(titles)
                .map(|(id, title)| Opaque::from_value(json!({ "id": id, "title": title })))
                .collect()
        })
        .boxed()
}

fn preamble_selection_notice() -> BoxedStrategy<LedgerPreambleSelectionChangedNoticeDetail> {
    (
        correlation_id(),
        identifier(),
        safe_integer(0),
        preamble_entries(),
    )
        .prop_map(
            |(client_message_id, request_fingerprint, selection_revision, preambles)| {
                LedgerPreambleSelectionChangedNoticeDetail {
                    client_message_id,
                    request_fingerprint,
                    selection_revision,
                    preambles,
                }
            },
        )
        .boxed()
}

fn notice() -> BoxedStrategy<LedgerRowData> {
    let other = json_object()
        .prop_filter("an untyped notice detail", |detail| {
            !matches!(
                detail.get("type").and_then(Value::as_str),
                Some("cli-row" | "preamble-selection-change")
            )
        })
        .prop_map(LedgerNoticeDetail::Other);
    let preamble_selection =
        preamble_selection_notice().prop_map(LedgerNoticeDetail::PreambleSelectionChanged);
    (
        text(),
        prop_oneof![other, cli_row_notice(), preamble_selection],
    )
        .prop_map(|(message, detail)| LedgerRowData::Notice { message, detail })
        .boxed()
}

fn agent_switch() -> BoxedStrategy<LedgerRowData> {
    (
        prop::option::of(executor_id()),
        prop::option::of(executor_id()),
        identifier(),
        identifier(),
        prop::option::of(text()),
        prop::option::of(text()),
    )
        .prop_map(
            |(
                from_executor_id,
                to_executor_id,
                from_agent_id,
                to_agent_id,
                from_model,
                to_model,
            )| {
                LedgerRowData::AgentSwitch {
                    detail: LedgerAgentSwitchDetail {
                        from_executor_id,
                        to_executor_id,
                        from_agent_id,
                        to_agent_id,
                        from_model,
                        to_model,
                    },
                }
            },
        )
        .boxed()
}

fn native_seed_receipt()
-> impl Strategy<Value = (NativeSeedPlacement, NativeSeedFormat, u64, String)> {
    (
        prop::sample::select(vec![
            NativeSeedPlacement::UserPrefix,
            NativeSeedPlacement::ProviderContext,
        ]),
        prop::sample::select(vec![
            NativeSeedFormat::V3Xml,
            NativeSeedFormat::V2Xml,
            NativeSeedFormat::V1Marker,
            NativeSeedFormat::LegacyV0,
        ]),
        safe_integer(0),
        sha256_hex(),
    )
}

fn established_session() -> BoxedStrategy<AgentEstablishedSession> {
    let native_session = (identifier(), safe_integer(1), json_object()).prop_map(
        |(owner_id, schema_version, value)| AgentNativeSessionRef {
            owner_id,
            schema_version,
            value,
        },
    );
    (
        text(),
        prop::option::of(native_session),
        prop::option::of(native_seed_receipt()),
    )
        .prop_map(|(agent_session_id, native_session, receipt)| {
            let native_seed_receipt = receipt.map(
                |(placement, format, code_unit_length, sha256)| NativeSeedReceipt {
                    agent_session_id: agent_session_id.clone(),
                    placement,
                    format,
                    code_unit_length,
                    sha256,
                },
            );
            AgentEstablishedSession {
                agent_session_id,
                native_session,
                native_seed_receipt,
            }
        })
        .boxed()
}

fn session() -> BoxedStrategy<LedgerRowData> {
    established_session()
        .prop_map(|detail| LedgerRowData::Session { detail })
        .boxed()
}

fn run_ended() -> BoxedStrategy<LedgerRowData> {
    let error = (identifier(), prop::option::of(text()))
        .prop_map(|(code, message)| AgentRunFailureDetail { code, message });
    (
        prop::sample::select(vec![
            RunOutcome::Finished,
            RunOutcome::Failed,
            RunOutcome::Interrupted,
        ]),
        prop::sample::select(vec![RunOrigin::Provider, RunOrigin::Core]),
        prop::option::of(error),
    )
        .prop_map(|(outcome, origin, error)| LedgerRowData::RunEnded {
            outcome,
            origin,
            error,
        })
        .boxed()
}

fn permission() -> BoxedStrategy<LedgerRowData> {
    let tool = prop_oneof![
        (timestamp(), identifier(), text()).prop_map(|(timestamp, tool_id, command)| {
            match bash_tool_use(timestamp, tool_id, command) {
                ChatMessage::ToolUse(tool) => LedgerPermissionTool::ToolUse(Box::new(tool)),
                other => panic!("expected a tool use, got {other:?}"),
            }
        }),
        (timestamp(), identifier(), json_value(), any::<bool>()).prop_map(
            |(timestamp, tool_id, content, is_error)| {
                match tool_result(timestamp, tool_id, content, is_error) {
                    ChatMessage::ToolResult(result) => LedgerPermissionTool::ToolResult(result),
                    other => panic!("expected a tool result, got {other:?}"),
                }
            }
        ),
    ];
    let option = (json_object(), identifier(), text()).prop_map(|(extra, id, label)| {
        let mut option = extra.into_value();
        option["id"] = Value::String(id);
        option["label"] = Value::String(label);
        AgentPermissionOption::try_from(Opaque::from_value(option)).unwrap()
    });
    let requested = (
        identifier(),
        tool,
        prop::collection::vec(option, 0..3),
        prop::option::of(text()),
    )
        .prop_map(
            |(permission_occurrence_id, requested_tool, options, reason)| {
                LedgerRowData::PermissionRequested {
                    lifecycle: LedgerPermissionLifecycle::Requested {
                        permission_occurrence_id,
                        requested_tool,
                        options,
                        reason,
                    },
                }
            },
        );
    let resolved = (
        identifier(),
        any::<bool>(),
        prop::option::of(any::<bool>()),
        prop::option::of(json_object()),
    )
        .prop_map(
            |(permission_occurrence_id, allow, always_allow, response)| {
                LedgerRowData::PermissionResolved {
                    lifecycle: LedgerPermissionLifecycle::Resolved {
                        permission_occurrence_id,
                        decision: PermissionDecisionPayload {
                            allow,
                            always_allow,
                            response: response.map(PermissionDecisionResponse::Provider),
                        },
                    },
                }
            },
        );
    let cancelled =
        (identifier(), prop::option::of(text())).prop_map(|(permission_occurrence_id, reason)| {
            LedgerRowData::PermissionCancelled {
                lifecycle: LedgerPermissionLifecycle::Cancelled {
                    permission_occurrence_id,
                    reason,
                },
            }
        });
    let expired =
        identifier().prop_map(
            |permission_occurrence_id| LedgerRowData::PermissionExpired {
                lifecycle: LedgerPermissionLifecycle::Expired {
                    permission_occurrence_id,
                },
            },
        );
    prop_oneof![requested, resolved, cancelled, expired].boxed()
}

fn is_keyed_notice(data: &LedgerRowData) -> bool {
    matches!(
        data,
        LedgerRowData::Notice {
            detail: LedgerNoticeDetail::CliRow(_) | LedgerNoticeDetail::PreambleSelectionChanged(_),
            ..
        }
    )
}

fn draft_of(data: impl Strategy<Value = LedgerRowData> + 'static) -> BoxedStrategy<LedgerRowDraft> {
    (timestamp(), prop::option::of(json_object()), data)
        .prop_map(|(at, provider_meta, data)| LedgerRowDraft {
            at,
            provider_meta: provider_meta.filter(|_| !is_keyed_notice(&data)),
            data,
        })
        .boxed()
}

fn any_draft() -> BoxedStrategy<LedgerRowDraft> {
    draft_of(prop_oneof![
        user_input(),
        provider_row(),
        notice(),
        agent_switch(),
        session(),
        run_ended(),
        permission(),
    ])
    .boxed()
}

fn expected_client_message_id(data: &LedgerRowData) -> Option<String> {
    match data {
        LedgerRowData::UserInput { detail } => detail.client_message_id.clone(),
        LedgerRowData::Notice {
            detail: LedgerNoticeDetail::CliRow(detail),
            ..
        } => Some(detail.client_message_id.clone()),
        LedgerRowData::Notice {
            detail: LedgerNoticeDetail::PreambleSelectionChanged(detail),
            ..
        } => Some(detail.client_message_id.clone()),
        _ => None,
    }
}

fn reversed_keys(value: &Value) -> Value {
    match value {
        Value::Object(map) => Value::Object(
            map.iter()
                .rev()
                .map(|(key, item)| (key.clone(), reversed_keys(item)))
                .collect(),
        ),
        Value::Array(items) => Value::Array(items.iter().map(reversed_keys).collect()),
        leaf => leaf.clone(),
    }
}

fn reversed_opaque(value: &Opaque) -> Opaque {
    Opaque::from_value(reversed_keys(value.as_value()))
}

fn with_reversed_keys(draft: &LedgerRowDraft) -> LedgerRowDraft {
    let mut data = draft.data.clone();
    match &mut data {
        LedgerRowData::Notice {
            detail: LedgerNoticeDetail::Other(detail),
            ..
        } => *detail = reversed_opaque(detail),
        LedgerRowData::Session { detail } => {
            if let Some(native_session) = &mut detail.native_session {
                native_session.value = reversed_opaque(&native_session.value);
            }
        }
        LedgerRowData::PermissionResolved {
            lifecycle:
                LedgerPermissionLifecycle::Resolved {
                    decision:
                        PermissionDecisionPayload {
                            response: Some(PermissionDecisionResponse::Provider(response)),
                            ..
                        },
                    ..
                },
        } => *response = reversed_opaque(response),
        _ => {}
    }
    LedgerRowDraft {
        at: draft.at.clone(),
        provider_meta: draft.provider_meta.as_ref().map(reversed_opaque),
        data,
    }
}

fn stored_row(
    draft: &LedgerRowDraft,
    encoded: &EncodedLedgerDraft,
    ordinal: f64,
) -> StoredLedgerRow {
    StoredLedgerRow {
        view_id: VIEW_ID.into(),
        ordinal: Number(ordinal),
        kind: draft.data.kind().into(),
        at: draft.at.clone(),
        client_message_id: encoded.client_message_id.clone(),
        payload_json: encoded.payload_json.clone(),
    }
}

fn round_trips(draft: &LedgerRowDraft, ordinal: u64) -> Result<(), TestCaseError> {
    let encoded = encode_ledger_draft(draft).unwrap();
    prop_assert_eq!(
        &encoded.client_message_id,
        &expected_client_message_id(&draft.data)
    );
    let payload = json::parse(&encoded.payload_json).unwrap();
    prop_assert_eq!(
        json::stable_stringify(&payload),
        encoded.payload_json.clone()
    );
    let reordered = encode_ledger_draft(&with_reversed_keys(draft)).unwrap();
    prop_assert_eq!(&reordered, &encoded);

    let stored = stored_row(draft, &encoded, ordinal as f64);
    let row = decode_ledger_row(&stored)
        .map_err(|error| TestCaseError::fail(format!("{error}: {}", encoded.payload_json)))?;
    prop_assert_eq!(row.view_id.as_str(), VIEW_ID);
    prop_assert_eq!(row.ordinal, ordinal);
    prop_assert_eq!(&row.at, &draft.at);
    prop_assert_eq!(&row.provider_meta, &draft.provider_meta);
    prop_assert_eq!(&row.data, &draft.data);

    let rewritten = encode_ledger_draft(&LedgerRowDraft {
        at: row.at.clone(),
        provider_meta: row.provider_meta.clone(),
        data: row.data.clone(),
    })
    .unwrap();
    prop_assert_eq!(&rewritten, &encoded);

    let cloned = json::parse(&json::to_string(&stored).unwrap()).unwrap();
    let decoded = decode_cloned_stored_rows(&[cloned]).unwrap();
    prop_assert_eq!(&decoded, &vec![row.clone()]);

    let (staged, user_input) = encode_draft_for_staging(draft).unwrap();
    prop_assert_eq!(&staged, &encoded);
    let view_id = transcript_view_id(VIEW_ID).unwrap();
    let materialized =
        materialize_staged_row(&view_id, ordinal, draft, &staged, user_input.as_ref()).unwrap();
    prop_assert_eq!(materialized, row);
    Ok(())
}

fn sealed_rows_round_trip(drafts: &[LedgerRowDraft], start: u64) -> Result<(), TestCaseError> {
    let stored: Vec<_> = drafts
        .iter()
        .enumerate()
        .map(|(index, draft)| {
            let encoded = encode_ledger_draft(draft).unwrap();
            stored_row(draft, &encoded, (start + index as u64) as f64)
        })
        .collect();
    let rows: Vec<_> = stored
        .iter()
        .map(|row| BlockRowRef {
            kind: &row.kind,
            at: &row.at,
            client_message_id: row.client_message_id.as_deref(),
            payload_json: &row.payload_json,
        })
        .collect();
    let payload_bytes: usize = rows.iter().map(|row| row.payload_json.len()).sum();
    prop_assume!(rows.len() == 1 || payload_bytes <= BLOCK_MAX_PAYLOAD_BYTES);
    let block = BlockEncoder::new().unwrap().seal(start, &rows).unwrap();
    let reopened = BlockDecoder::default()
        .open(block.extent, &block.payload_zstd)
        .unwrap();
    prop_assert_eq!(reopened.len(), stored.len());
    for (index, (row, original)) in reopened.into_iter().zip(&stored).enumerate() {
        let rebuilt = StoredLedgerRow {
            view_id: VIEW_ID.into(),
            ordinal: Number((start + index as u64) as f64),
            kind: row.kind,
            at: row.at,
            client_message_id: row.client_message_id,
            payload_json: row.payload_json,
        };
        prop_assert_eq!(&rebuilt, original);
        prop_assert_eq!(
            decode_ledger_row(&rebuilt).unwrap(),
            decode_ledger_row(original).unwrap()
        );
    }
    Ok(())
}

fn refused_draft() -> BoxedStrategy<LedgerRowDraft> {
    let unsafe_revision =
        (text(), preamble_selection_notice()).prop_map(|(message, mut detail)| {
            detail.selection_revision = MAX_SAFE_INTEGER + 1;
            LedgerRowData::Notice {
                message,
                detail: LedgerNoticeDetail::PreambleSelectionChanged(detail),
            }
        });
    let long_correlation = (
        (text(), preamble_selection_notice()),
        prop_oneof![
            "[a-z0-9]{257}",
            prop::collection::vec(prop::char::range('\u{10000}', '\u{10ffff}'), 65)
                .prop_map(String::from_iter),
        ],
    )
        .prop_map(|((message, mut detail), client_message_id)| {
            detail.client_message_id = client_message_id;
            LedgerRowData::Notice {
                message,
                detail: LedgerNoticeDetail::PreambleSelectionChanged(detail),
            }
        });
    let schema_version = (
        established_session(),
        identifier(),
        json_object(),
        prop::sample::select(vec![0, MAX_SAFE_INTEGER + 1]),
    )
        .prop_map(|(mut detail, owner_id, value, schema_version)| {
            detail.native_session = Some(AgentNativeSessionRef {
                owner_id,
                schema_version,
                value,
            });
            LedgerRowData::Session { detail }
        });
    let foreign_seed = (established_session(), native_seed_receipt(), text()).prop_map(
        |(mut detail, (placement, format, code_unit_length, sha256), other)| {
            detail.native_seed_receipt = Some(NativeSeedReceipt {
                agent_session_id: format!("{}{other}", detail.agent_session_id),
                placement,
                format,
                code_unit_length,
                sha256,
            });
            LedgerRowData::Session { detail }
        },
    );
    let receipt_without_boundary =
        (user_input_detail(), preamble_prefix_receipt()).prop_map(|(mut detail, receipt)| {
            detail.preamble_boundary = None;
            detail.preamble_prefix_receipt = Some(receipt);
            LedgerRowData::UserInput { detail }
        });
    let receipt_length = (
        user_input_detail(),
        preamble_boundary(),
        preamble_prefix_receipt(),
        prop::sample::select(vec![0, PREAMBLE_PREFIX_MAX_CODE_UNITS + 1]),
    )
        .prop_map(|(mut detail, boundary, mut receipt, code_unit_length)| {
            receipt.code_unit_length = code_unit_length;
            detail.preamble_boundary = Some(boundary);
            detail.preamble_prefix_receipt = Some(receipt);
            LedgerRowData::UserInput { detail }
        });
    let keyed_notice_with_metadata =
        (text(), cli_row_notice(), json_object()).prop_map(|(message, detail, provider_meta)| {
            (LedgerRowData::Notice { message, detail }, provider_meta)
        });
    prop_oneof![
        draft_of(prop_oneof![
            unsafe_revision,
            long_correlation,
            schema_version,
            foreign_seed,
            receipt_without_boundary,
            receipt_length,
        ]),
        (timestamp(), keyed_notice_with_metadata).prop_map(|(at, (data, provider_meta))| {
            LedgerRowDraft {
                at,
                provider_meta: Some(provider_meta),
                data,
            }
        }),
    ]
    .boxed()
}

fn refuses(draft: &LedgerRowDraft, stored: &StoredLedgerRow) -> Result<(), TestCaseError> {
    prop_assert!(
        decode_ledger_row(stored).is_err(),
        "decoded {}",
        stored.payload_json
    );
    let cloned = json::parse(&json::to_string(stored).unwrap()).unwrap();
    prop_assert!(decode_cloned_stored_rows(&[cloned]).is_err());
    if stored.kind == draft.data.kind()
        && stored.client_message_id == expected_client_message_id(&draft.data)
        && let Ok((staged, user_input)) = encode_draft_for_staging(draft)
    {
        let view_id = transcript_view_id(VIEW_ID).unwrap();
        let ordinal = stored.ordinal.0 as u64;
        prop_assert!(
            materialize_staged_row(&view_id, ordinal, draft, &staged, user_input.as_ref()).is_err()
        );
    }
    Ok(())
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    #[test]
    fn user_input_rows_round_trip(draft in draft_of(user_input()), ordinal in safe_integer(1)) {
        round_trips(&draft, ordinal)?;
    }

    #[test]
    fn image_attachments_are_stored_once_and_decode_as_their_inline_encoding(
        draft in draft_of(image_attachment_input()),
        ordinal in safe_integer(1),
    ) {
        let LedgerRowData::UserInput { detail } = &draft.data else {
            panic!("expected a user-input draft");
        };
        let restated = !detail.attachments.is_empty()
            && detail.attachments == image_attachments(&detail.message);
        let encoded = encode_ledger_draft(&draft).unwrap();
        let payload = json::parse(&encoded.payload_json).unwrap();
        prop_assert_eq!(payload["value"].get("attachments").is_none(), restated);
        let stored = stored_row(&draft, &encoded, ordinal as f64);
        let inline = StoredLedgerRow {
            payload_json: inline_attachment_encoding(&draft),
            ..stored.clone()
        };
        prop_assert_eq!(
            decode_ledger_row(&stored).map_err(|error| error.to_string()),
            decode_ledger_row(&inline).map_err(|error| error.to_string())
        );
        round_trips(&draft, ordinal)?;
    }

    #[test]
    fn provider_rows_round_trip(draft in draft_of(provider_row()), ordinal in safe_integer(1)) {
        round_trips(&draft, ordinal)?;
    }

    #[test]
    fn notices_round_trip(draft in draft_of(notice()), ordinal in safe_integer(1)) {
        round_trips(&draft, ordinal)?;
    }

    #[test]
    fn agent_switches_round_trip(draft in draft_of(agent_switch()), ordinal in safe_integer(1)) {
        round_trips(&draft, ordinal)?;
    }

    #[test]
    fn sessions_round_trip(draft in draft_of(session()), ordinal in safe_integer(1)) {
        round_trips(&draft, ordinal)?;
    }

    #[test]
    fn run_endings_round_trip(draft in draft_of(run_ended()), ordinal in safe_integer(1)) {
        round_trips(&draft, ordinal)?;
    }

    #[test]
    fn permission_lifecycles_round_trip(
        draft in draft_of(permission()),
        ordinal in safe_integer(1),
    ) {
        round_trips(&draft, ordinal)?;
    }

    #[test]
    fn rows_of_every_kind_round_trip_through_a_sealed_block(
        drafts in prop::collection::vec(any_draft(), 1..=BLOCK_MAX_ROWS),
        start in 1..=4_000_000_000_u64,
    ) {
        sealed_rows_round_trip(&drafts, start)?;
    }

    #[test]
    fn a_draft_outside_the_stored_bounds_does_not_decode(
        draft in refused_draft(),
        ordinal in safe_integer(1),
    ) {
        let encoded = encode_ledger_draft(&draft).unwrap();
        refuses(&draft, &stored_row(&draft, &encoded, ordinal as f64))?;
    }

    #[test]
    fn an_ordinal_outside_the_safe_positive_integers_does_not_decode(
        draft in any_draft(),
        ordinal in prop::sample::select(vec![
            0.0,
            -1.0,
            1.5,
            (MAX_SAFE_INTEGER + 1) as f64,
            f64::MAX,
        ]),
    ) {
        let encoded = encode_ledger_draft(&draft).unwrap();
        let stored = stored_row(&draft, &encoded, ordinal);
        prop_assert!(decode_ledger_row(&stored).is_err(), "ordinal {}", ordinal);
        let cloned = json::parse(&json::to_string(&stored).unwrap()).unwrap();
        prop_assert!(decode_cloned_stored_rows(&[cloned]).is_err());
    }

    #[test]
    fn a_stored_identity_that_disagrees_with_the_payload_does_not_decode(
        draft in draft_of(prop_oneof![user_input(), notice()]),
        other in prop::option::of(identifier()),
        ordinal in safe_integer(1),
    ) {
        let encoded = encode_ledger_draft(&draft).unwrap();
        prop_assume!(other != encoded.client_message_id);
        let mut stored = stored_row(&draft, &encoded, ordinal as f64);
        stored.client_message_id = other;
        refuses(&draft, &stored)?;
    }

    #[test]
    fn a_permission_row_stored_under_another_kind_does_not_decode(
        draft in draft_of(permission()),
        kind in prop::sample::select(vec![
            "permission-requested",
            "permission-resolved",
            "permission-cancelled",
            "permission-expired",
        ]),
        ordinal in safe_integer(1),
    ) {
        prop_assume!(kind != draft.data.kind());
        let encoded = encode_ledger_draft(&draft).unwrap();
        let mut stored = stored_row(&draft, &encoded, ordinal as f64);
        stored.kind = kind.into();
        refuses(&draft, &stored)?;
    }
}
