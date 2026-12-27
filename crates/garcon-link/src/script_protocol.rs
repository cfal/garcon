use garcon_contract::{
    garcon_workflow_signal::{
        WORKFLOW_SIGNAL_PAYLOAD_MAX_BYTES, WORKFLOW_SIGNALS_PER_MESSAGE_MAX, is_item_key,
        is_signal_name,
    },
    script::{
        SCRIPT_MAX_CALLS, SCRIPT_MAX_EMITTED_BYTES, SCRIPT_MAX_STEP_BYTES, SCRIPT_MAX_VALUE_BYTES,
        ScriptFailureDetail, ScriptProfile, ScriptReturn, ScriptStepReply, ScriptStepRequest,
        ScriptValue, object_depth_is_valid, script_encode_json, script_fits_encoded,
    },
};
use garcon_interface::errors::{AgentCallError, AgentDeliveryOutcome, AgentIntegrationErrorCode};
use garcon_js::json::Opaque;
use serde::{Serialize, de::DeserializeOwned};
use serde_json::Value;

const MAX_SCRIPT_ERROR_BYTES: usize = 1024;

pub fn evaluator_unavailable(error: &(dyn std::error::Error + 'static)) -> bool {
    error.downcast_ref::<AgentCallError>().is_some_and(|error| {
        error.code == AgentIntegrationErrorCode::UNAVAILABLE
            && error.outcome == AgentDeliveryOutcome::Rejected
    })
}

#[derive(Debug, thiserror::Error)]
#[error("Invalid script step payload")]
pub struct InvalidScriptStep;

fn encode(value: &impl Serialize) -> Result<Opaque, InvalidScriptStep> {
    let json = script_encode_json(value, SCRIPT_MAX_STEP_BYTES).ok_or(InvalidScriptStep)?;
    Ok(Opaque::from_value(Value::String(json)))
}

fn json_text(payload: &Opaque) -> Result<&str, InvalidScriptStep> {
    payload
        .as_str()
        .filter(|json| json.len() <= SCRIPT_MAX_STEP_BYTES)
        .ok_or(InvalidScriptStep)
}

fn decode<T: DeserializeOwned>(payload: &Opaque) -> Result<T, InvalidScriptStep> {
    let json = json_text(payload)?;
    garcon_js::json::from_strict_slice(json.as_bytes()).map_err(|_| InvalidScriptStep)
}

pub fn encode_request(request: &ScriptStepRequest) -> Result<Opaque, InvalidScriptStep> {
    request.validate_fields().map_err(|_| InvalidScriptStep)?;
    encode(request)
}

pub fn decode_request(payload: &Opaque) -> Result<ScriptStepRequest, InvalidScriptStep> {
    let request: ScriptStepRequest = decode(payload)?;
    request.validate_fields().map_err(|_| InvalidScriptStep)?;
    Ok(request)
}

pub fn encode_reply(reply: &ScriptStepReply) -> Result<Opaque, InvalidScriptStep> {
    encode(reply)
}

#[derive(Clone, Copy)]
pub struct ScriptReplyShape<'a> {
    answered: usize,
    request: &'a ScriptStepRequest,
    profile: ReplyProfile,
}

#[derive(Clone, Copy)]
enum ReplyProfile {
    Interactive { chat_data: bool },
    EmitOnly,
}

impl<'a> ScriptReplyShape<'a> {
    pub fn for_request(request: &'a ScriptStepRequest) -> Self {
        Self {
            answered: request.answers.len(),
            request,
            profile: match &request.profile {
                ScriptProfile::Interactive { chat_data, .. } => ReplyProfile::Interactive {
                    chat_data: chat_data.is_some(),
                },
                ScriptProfile::EmitOnly => ReplyProfile::EmitOnly,
            },
        }
    }

    pub fn decode(self, payload: &Opaque) -> Result<ScriptStepReply, InvalidScriptStep> {
        let reply = decode(payload)?;
        if !self.accepts(&reply) {
            return Err(InvalidScriptStep);
        }
        Ok(reply)
    }

    fn accepts(self, reply: &ScriptStepReply) -> bool {
        match (self.profile, reply) {
            (
                _,
                ScriptStepReply::Failed {
                    library_id,
                    line,
                    message,
                    detail,
                    ..
                },
            ) => {
                self.request
                    .accepts_diagnostic_location(library_id.as_deref(), *line)
                    && !message.is_empty()
                    && message.len() <= MAX_SCRIPT_ERROR_BYTES
                    && detail.as_ref().is_none_or(ScriptFailureDetail::is_valid)
            }
            (
                ReplyProfile::Interactive {
                    chat_data: expected,
                },
                ScriptStepReply::Need {
                    index,
                    call,
                    chat_data,
                },
            ) => {
                (expected && call.changes_state()) == chat_data.is_some()
                    && chat_data.as_ref().is_none_or(|data| {
                        object_depth_is_valid(data)
                            && script_fits_encoded(data, SCRIPT_MAX_VALUE_BYTES)
                    })
                    && self.answered < SCRIPT_MAX_CALLS
                    && *index as usize == self.answered
                    && call.is_valid()
            }
            (
                ReplyProfile::Interactive {
                    chat_data: expected,
                },
                ScriptStepReply::Done { result, chat_data },
            ) => {
                expected == chat_data.is_some()
                    && chat_data.as_ref().is_none_or(|data| {
                        object_depth_is_valid(data)
                            && script_fits_encoded(data, SCRIPT_MAX_VALUE_BYTES)
                    })
                    && match result {
                        ScriptReturn::Value(value) => {
                            !matches!(value, ScriptValue::Null)
                                && value.depth_is_valid(0)
                                && script_fits_encoded(result, SCRIPT_MAX_VALUE_BYTES)
                        }
                        ScriptReturn::Silent | ScriptReturn::Null => true,
                    }
            }
            (ReplyProfile::EmitOnly, ScriptStepReply::Emitted { items }) => {
                items.len() <= WORKFLOW_SIGNALS_PER_MESSAGE_MAX
                    && script_fits_encoded(items, SCRIPT_MAX_EMITTED_BYTES)
                    && items.iter().all(|item| {
                        is_signal_name(&item.name)
                            && is_item_key(&item.key)
                            && object_depth_is_valid(&item.data)
                            && script_fits_encoded(&item.data, WORKFLOW_SIGNAL_PAYLOAD_MAX_BYTES)
                    })
            }
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use garcon_contract::script::{
        SCRIPT_MAX_SOURCE_BYTES, SCRIPT_VERSION, ScriptAnswer, ScriptCall, ScriptObject,
        ScriptOutcome, ScriptValue, script_encoded_len,
    };
    use serde_json::json;

    fn interactive() -> ScriptStepRequest {
        ScriptStepRequest {
            libraries: vec![],
            version: SCRIPT_VERSION,
            source: "return 42".into(),
            profile: ScriptProfile::Interactive {
                chat_data: None,
                args: Some(ScriptObject::from([(
                    "integer".into(),
                    ScriptValue::Number(i64::MAX.into()),
                )])),
            },
            answers: Vec::new(),
        }
    }

    #[test]
    fn script_dtos_keep_integer_precision_through_opaque_rpc_payloads() {
        let from_wire = |payload: Opaque| {
            Opaque::parse(&garcon_js::json::to_string(&payload).unwrap()).unwrap()
        };
        let request = interactive();
        let payload = from_wire(encode_request(&request).unwrap());
        assert_eq!(decode_request(&payload).unwrap(), request);
        let malformed = payload
            .as_str()
            .unwrap()
            .replace(&request.source, r"\ud800");
        assert!(decode_request(&Opaque::from_value(Value::String(malformed))).is_err());
        let reply = ScriptStepReply::Done {
            result: ScriptReturn::Value(ScriptValue::Number(i64::MAX.into())),
            chat_data: None,
        };
        let payload = from_wire(encode_reply(&reply).unwrap());
        assert_eq!(
            ScriptReplyShape::for_request(&request)
                .decode(&payload)
                .unwrap(),
            reply
        );
    }

    #[test]
    fn script_payload_limit_counts_opaque_json_bytes_including_utf8_and_escapes() {
        let mut request = interactive();
        request.source = "return \"sample\"\n".into();
        let padding = SCRIPT_MAX_STEP_BYTES - serde_json::to_string(&request).unwrap().len();
        request.source.push_str(&"\u{e9}".repeat(padding / 2));
        if !padding.is_multiple_of(2) {
            request.source.push('a');
        }
        let expected = serde_json::to_string(&request).unwrap();
        assert_eq!(expected.len(), 2432 << 10);
        let encoded = encode(&request).unwrap();
        assert_eq!(encoded.as_str(), Some(expected.as_str()));
        assert_eq!(decode::<ScriptStepRequest>(&encoded).unwrap(), request);

        request.source.push('a');
        let over = serde_json::to_string(&request).unwrap();
        assert_eq!(over.len(), SCRIPT_MAX_STEP_BYTES + 1);
        assert!(encode(&request).is_err());
        assert!(decode::<ScriptStepRequest>(&Opaque::from_value(Value::String(over))).is_err());
    }

    #[test]
    fn valid_fields_still_require_a_bounded_request_frame() {
        use garcon_contract::{
            script::ScriptErrorCode,
            script_library::{MAX_LIBRARY_BYTES, ScriptLibrary},
        };

        let mut request = interactive();
        request.answers = full_answers();
        request.libraries = vec![ScriptLibrary {
            data_unavailable: false,
            data: None,
            id: "pad".into(),
            group: "default".into(),
            source: "\0".repeat(MAX_LIBRARY_BYTES),
            exports: vec![],
        }];
        assert_eq!(request.validate_fields(), Ok(()));
        assert_eq!(
            request.validate(),
            Err((
                ScriptErrorCode::InvalidArgument,
                "Script request exceeds the encoded size limit."
            ))
        );
        assert!(encode_request(&request).is_err());
        let payload = Opaque::from_value(Value::String(serde_json::to_string(&request).unwrap()));
        assert!(decode_request(&payload).is_err());
    }

    fn full_answers() -> Vec<ScriptAnswer> {
        use garcon_contract::script::SCRIPT_MAX_PREFIX_BYTES;
        let mut answers: Vec<ScriptAnswer> = (0..SCRIPT_MAX_CALLS)
            .map(|index| ScriptAnswer {
                index: index as u32,
                call_digest: "a".repeat(64),
                outcome: ScriptOutcome::Refused {
                    message: String::new(),
                },
            })
            .collect();
        let extra =
            SCRIPT_MAX_PREFIX_BYTES - script_encoded_len(&answers, SCRIPT_MAX_STEP_BYTES).unwrap();
        for (position, answer) in answers.iter_mut().enumerate() {
            let added = extra / SCRIPT_MAX_CALLS + usize::from(position < extra % SCRIPT_MAX_CALLS);
            answer.outcome = ScriptOutcome::Refused {
                message: "x".repeat(added),
            };
        }
        assert_eq!(
            script_encoded_len(&answers, SCRIPT_MAX_PREFIX_BYTES),
            Some(SCRIPT_MAX_PREFIX_BYTES)
        );
        answers
    }

    fn full_chat_data() -> ScriptObject {
        let mut chat_data = ScriptObject::new();
        chat_data.insert("state".into(), ScriptValue::String(String::new()));
        let state_chars = SCRIPT_MAX_VALUE_BYTES
            - script_encoded_len(&chat_data, SCRIPT_MAX_VALUE_BYTES).unwrap();
        chat_data.insert("state".into(), ScriptValue::String("x".repeat(state_chars)));
        assert_eq!(
            script_encoded_len(&chat_data, SCRIPT_MAX_VALUE_BYTES),
            Some(SCRIPT_MAX_VALUE_BYTES)
        );
        chat_data
    }

    #[test]
    fn worst_case_escaped_step_fits_within_step_limit() {
        use garcon_contract::script_library::{MAX_LIBRARY_BYTES, ScriptLibrary};

        let libraries = vec![
            ScriptLibrary {
                data_unavailable: false,
                data: None,
                id: "lib_a".into(),
                group: "default".into(),
                source: "\n".repeat(MAX_LIBRARY_BYTES),
                exports: vec!["value_a".into()],
            },
            ScriptLibrary {
                data_unavailable: false,
                data: None,
                id: "lib_b".into(),
                group: "default".into(),
                source: "\n".repeat(MAX_LIBRARY_BYTES),
                exports: vec!["value_b".into()],
            },
        ];
        let source = "\n".repeat(SCRIPT_MAX_SOURCE_BYTES);
        let answers = full_answers();
        let chat_data = full_chat_data();
        let request = ScriptStepRequest {
            libraries,
            version: SCRIPT_VERSION,
            source,
            profile: ScriptProfile::Interactive {
                args: None,
                chat_data: Some(chat_data),
            },
            answers,
        };
        assert_eq!(request.validate(), Ok(()));
        let encoded_len = script_encoded_len(&request, SCRIPT_MAX_STEP_BYTES).unwrap();
        assert!(encoded_len > (2240 << 10), "{encoded_len}");

        let payload = encode_request(&request).unwrap();
        let crossed = Opaque::parse(&garcon_js::json::to_string(&payload).unwrap()).unwrap();
        assert_eq!(decode_request(&crossed).unwrap(), request);
    }

    #[test]
    fn both_directions_reject_invalid_script_requests() {
        let reject = |request: &ScriptStepRequest| {
            assert!(encode_request(request).is_err());
            assert!(decode_request(&encode(request).unwrap()).is_err());
        };
        let mut request = interactive();
        request.version = 1;
        reject(&request);
        let mut request = interactive();
        request.source = "x".repeat(SCRIPT_MAX_SOURCE_BYTES + 1);
        reject(&request);
        let mut request = interactive();
        request.answers.push(ScriptAnswer {
            index: 0,
            call_digest: "a".repeat(64),
            outcome: ScriptOutcome::Refused {
                message: "synthetic".into(),
            },
        });
        assert_eq!(
            decode_request(&encode_request(&request).unwrap()).unwrap(),
            request
        );
        request.profile = ScriptProfile::EmitOnly;
        reject(&request);
        request.profile = interactive().profile;
        request.answers[0].index = 1;
        reject(&request);
        request.answers[0].index = 0;
        request.answers[0].call_digest.clear();
        reject(&request);
        request.answers[0].call_digest = "a".repeat(64);
        request.answers[0].outcome = ScriptOutcome::Refused {
            message: "x".repeat(SCRIPT_MAX_VALUE_BYTES - 64),
        };
        request.answers = (0..16)
            .map(|index| ScriptAnswer {
                index,
                ..request.answers[0].clone()
            })
            .collect();
        reject(&request);
    }

    #[test]
    fn script_replies_reject_malformed_indexes_profiles_and_limits() {
        let request = interactive();
        let shape = ScriptReplyShape::for_request(&request);
        let need = |index| {
            encode_reply(&ScriptStepReply::Need {
                chat_data: None,
                index,
                call: ScriptCall::ChatId,
            })
            .unwrap()
        };
        assert!(shape.decode(&need(0)).is_ok());
        assert!(shape.decode(&need(1)).is_err());
        let emit_request = ScriptStepRequest {
            profile: ScriptProfile::EmitOnly,
            ..interactive()
        };
        let emit = ScriptReplyShape::for_request(&emit_request);
        assert!(emit.decode(&need(0)).is_err());
        assert!(
            shape
                .decode(&encode_reply(&ScriptStepReply::Emitted { items: vec![] }).unwrap())
                .is_err()
        );
        for (case, value) in [
            json!({"kind": "need", "index": 0, "call": {"kind": "chat_id"}}),
            json!(r#"{"kind":"need","index":0,"call":{"kind":"chat_id","origin":"forged"}}"#),
            json!(r#"{"kind":"need","index":-1,"call":{"kind":"chat_id"}}"#),
            json!(r#"{"kind":"done","result":{"kind":"silent"},"chat_data":{}}"#),
            json!(" ".repeat(SCRIPT_MAX_STEP_BYTES + 1)),
        ]
        .into_iter()
        .enumerate()
        {
            assert!(
                shape.decode(&Opaque::from_value(value)).is_err(),
                "accepted malformed case {case}"
            );
        }
        let large_result = ScriptStepReply::Done {
            result: ScriptReturn::Value(ScriptValue::String("x".repeat(SCRIPT_MAX_VALUE_BYTES))),
            chat_data: None,
        };
        assert!(shape.decode(&encode_reply(&large_result).unwrap()).is_err());
    }

    #[test]
    fn start_child_chat_preserves_independent_provider_and_script_modes() {
        let request = interactive();
        let shape = ScriptReplyShape::for_request(&request);
        let mut reply = json!({"kind":"need","index":0,"call":{
            "kind":"start_child_chat","prompt":"Example","permission_mode":"bypassPermissions"
        }});
        let decode = |value: &Value| shape.decode(&Opaque::from_value(json!(value.to_string())));
        for limit in [
            json!("off"),
            json!("read-only"),
            json!({"reply_parent":"allow"}),
        ] {
            reply["call"]["script_permissions"] = limit.clone();
            let encoded = encode_reply(&decode(&reply).unwrap()).unwrap();
            let wire: Value = super::decode(&encoded).unwrap();
            assert_eq!(wire["call"]["permission_mode"], "bypassPermissions");
            assert_eq!(wire["call"]["script_permissions"], limit);
        }
        for invalid in [
            json!("bypassPermissions"),
            json!("executor"),
            json!({"mode":"off"}),
        ] {
            reply["call"]["script_permissions"] = invalid;
            assert!(decode(&reply).is_err());
        }
        reply["call"]["script_permissions"] = json!("off");
        reply["call"]["permission_mode"] = json!("off");
        assert!(decode(&reply).is_err());
    }

    #[test]
    fn need_checks_each_call_before_host_lookup() {
        use garcon_contract::{
            garcon_commands::{GARCON_MESSAGE_BODY_MAX_BYTES, MAX_GARCON_MESSAGE_RECIPIENTS},
            garcon_start_agent::GARCON_START_PROMPT_MAX_BYTES,
            scheduled_prompts::SCHEDULED_PROMPT_MAX_LENGTH,
        };

        let request = interactive();
        let shape = ScriptReplyShape::for_request(&request);
        let chat = "1700000000000001";
        let recipients = (0..=MAX_GARCON_MESSAGE_RECIPIENTS)
            .map(|index| (1_700_000_000_000_001_u64 + index as u64).to_string())
            .collect::<Vec<_>>();
        let schedule = json!({
            "first_run":{"type":"after","minutes":1},
            "busy":"queue", "body":"Sample"
        });
        let cases = [
            (json!({"kind":"chat_id"}), vec![("origin", json!("forged"))]),
            (
                json!({"kind":"start_child_chat", "prompt":"Example", "title":"Sample", "model":"sample", "ref":"start-1"}),
                vec![
                    ("title", json!("bad\nline")),
                    ("title", json!(" padded ")),
                    ("executor_id", json!("not-an-executor")),
                    ("agent_id", json!("\t")),
                    ("provider_id", json!("x".repeat(257))),
                    ("reasoning_effort", json!("\ninvalid")),
                    ("ref", json!("not a ref")),
                    ("notify", json!(true)),
                    ("fork", json!(true)),
                    (
                        "prompt",
                        json!("x".repeat(GARCON_START_PROMPT_MAX_BYTES + 1)),
                    ),
                ],
            ),
            (
                json!({"kind":"resume_child_chat", "chat_id":chat, "prompt":"Example"}),
                vec![
                    ("prompt", json!("  ")),
                    ("ref", json!("not a ref")),
                    ("notify", json!(false)),
                ],
            ),
            (
                json!({"kind":"stop_child_chat", "chat_id":chat}),
                vec![
                    ("chat_id", json!("not-a-chat")),
                    ("origin", json!(chat)),
                    ("remove", json!(true)),
                ],
            ),
            (
                json!({"kind":"delete_child_chat", "chat_id":chat}),
                vec![
                    ("chat_id", json!("not-a-chat")),
                    ("origin", json!(chat)),
                    ("remove", json!(false)),
                ],
            ),
            (
                json!({"kind":"archive_child_chat", "chat_id":chat}),
                vec![("chat_id", json!("not-a-chat")), ("idle", json!(true))],
            ),
            (
                json!({"kind":"add_row", "body":"Synthetic"}),
                vec![("chat_id", json!(chat)), ("ref", json!("note-1"))],
            ),
            (
                json!({"kind":"add_chat_row", "chat_id":chat, "body":"Synthetic", "idempotency_key":"note-1"}),
                vec![("ref", json!("note-1")), ("body", json!(" "))],
            ),
            (
                json!({"kind":"send_message", "recipients":[chat], "body":"Sample", "hide_sender":false}),
                vec![
                    ("recipients", json!(recipients)),
                    ("recipients", json!([chat, chat])),
                    ("recipients", json!([])),
                    ("body", json!("x".repeat(GARCON_MESSAGE_BODY_MAX_BYTES + 1))),
                ],
            ),
            (
                json!({"kind":"create_schedule", "definition":schedule}),
                vec![
                    ("first_run", json!({"type":"after","minutes":0.5})),
                    ("first_run", json!({"type":"after-interval"})),
                    (
                        "first_run",
                        json!({"type":"at","atUtc":"2026-12-12T00:00:01.000Z"}),
                    ),
                    ("interval_minutes", json!(0)),
                    ("end_at", json!("2026-12-12T00:00:00.000Z")),
                    ("body", json!("x".repeat(SCHEDULED_PROMPT_MAX_LENGTH))),
                ],
            ),
            (
                json!({"kind":"create_schedule", "definition":{"first_run":{"type":"after-interval"}, "busy":"skip", "interval_minutes":5, "body":""}}),
                vec![(
                    "first_run",
                    json!({"type":"after-interval", "origin":"forged"}),
                )],
            ),
            (
                json!({"kind":"list_child_chats", "limit":100, "offset":0}),
                vec![("limit", json!(101)), ("offset", json!(u64::MAX))],
            ),
            (
                json!({"kind":"list_chats", "limit":100, "offset":0}),
                vec![("limit", json!(0)), ("filter", json!("x".repeat(4097)))],
            ),
            (
                json!({"kind":"list_preambles","limit":10,"offset":0}),
                vec![("limit", json!(0)), ("executor_id", json!("local"))],
            ),
            (
                json!({"kind":"search_transcripts", "query":"sample", "sort":"relevance", "offset":0, "limit":5, "snippetLimit":1}),
                vec![
                    ("query", json!(" ")),
                    ("snippetLimit", json!(0)),
                    ("snippetLimit", json!(21)),
                    ("role", json!("wrong")),
                ],
            ),
            (
                json!({"kind":"read_chat", "chatId":chat, "limit":5}),
                vec![("ordinal", json!(7)), ("transcriptViewId", json!("\n"))],
            ),
            (
                json!({"kind":"ticket_write", "idempotency_key":"ticket-1", "payload":{"action":"create","input":{"title":"Sample"}}}),
                vec![
                    ("idempotency_key", json!(" padded ")),
                    ("ref", json!("ticket-1")),
                    ("payload", json!({"action":"create","input":{"title":""}})),
                ],
            ),
            (
                json!({"kind":"ticket_read", "payload":{"action":"list","query":{"limit":5}}}),
                vec![
                    ("ref", json!("x".repeat(129))),
                    ("idempotency_key", json!("x".repeat(129))),
                    ("payload", json!({"action":"list","query":{"limit":0}})),
                    (
                        "payload",
                        json!({"action":"read","query":{"ticketId":"G-1","beforeCommentSequence":7}}),
                    ),
                    (
                        "payload",
                        json!({"action":"history","query":{"ticketId":"invalid"}}),
                    ),
                ],
            ),
        ];
        let need = |call: &Value| {
            Opaque::from_value(json!(
                json!({"kind":"need","index":0,"call":call}).to_string()
            ))
        };
        let mut retired = schedule;
        retired["kind"] = json!("schedule");
        assert!(shape.decode(&need(&retired)).is_err());
        for (call, invalid_fields) in cases {
            assert!(shape.decode(&need(&call)).is_ok(), "{}", call["kind"]);
            for (name, invalid) in invalid_fields {
                let mut forged = call.clone();
                if call["kind"] == "create_schedule" {
                    forged["definition"][name] = invalid;
                } else {
                    forged[name] = invalid;
                }
                assert!(
                    shape.decode(&need(&forged)).is_err(),
                    "{}.{name}",
                    call["kind"]
                );
            }
        }
    }

    #[test]
    fn failed_replies_carry_only_well_formed_details_and_results_may_hold_null() {
        use garcon_contract::script::{ScriptErrorCode, ScriptFailureDetail, ScriptValue};

        let request = interactive();
        let shape = ScriptReplyShape::for_request(&request);
        let failed = |detail| {
            shape
                .decode(
                    &encode_reply(&ScriptStepReply::Failed {
                        code: ScriptErrorCode::InvalidResult,
                        library_id: None,
                        line: Some(1),
                        message: "Synthetic failure".into(),
                        detail,
                    })
                    .unwrap(),
                )
                .is_ok()
        };
        assert!(failed(Some(ScriptFailureDetail::ValueType {
            name: "range".into(),
            key: false
        })));
        assert!(failed(Some(ScriptFailureDetail::Arguments {
            function: "tickets.create".into()
        })));
        for invalid in [
            ScriptFailureDetail::ValueType {
                name: "bad name\n".into(),
                key: false,
            },
            ScriptFailureDetail::ValueType {
                name: String::new(),
                key: false,
            },
            ScriptFailureDetail::Arguments {
                function: "not_a_function".into(),
            },
        ] {
            assert!(!failed(Some(invalid)));
        }
        let done = |result: ScriptReturn| {
            shape
                .decode(
                    &encode_reply(&ScriptStepReply::Done {
                        result,
                        chat_data: None,
                    })
                    .unwrap(),
                )
                .is_ok()
        };
        assert!(done(ScriptReturn::Value(ScriptValue::Array(vec![
            ScriptValue::Null
        ]))));
        assert!(!done(ScriptReturn::Value(ScriptValue::Null)));
        assert!(done(ScriptReturn::Null));
    }

    #[test]
    fn diagnostic_lines_are_bounded_by_the_identified_source() {
        use garcon_contract::{script::ScriptErrorCode, script_library::ScriptLibrary};
        let mut request = interactive();
        for (id, padding) in [("long", 5), ("short", 2)] {
            request.libraries.push(ScriptLibrary {
                data_unavailable: false,
                data: None,
                id: id.into(),
                group: "default".into(),
                source: format!("{}def {id}():\n    return 1 / 0", "\n".repeat(padding)),
                exports: vec![id.into()],
            });
        }
        let shape = ScriptReplyShape::for_request(&request);
        let accepts = |id: Option<&str>, line| {
            let reply = ScriptStepReply::Failed {
                code: ScriptErrorCode::Runtime,
                library_id: id.map(str::to_owned),
                line,
                message: "Synthetic failure".into(),
                detail: None,
            };
            let encoded = encode_reply(&reply).unwrap();
            let json: Value = decode(&encoded).unwrap();
            assert_eq!(json.get("libraryId").and_then(Value::as_str), id);
            shape.decode(&encoded).is_ok()
        };
        assert!(accepts(Some("long"), Some(7)));
        assert!(accepts(Some("short"), Some(4)));
        assert!(accepts(None, Some(1)));
        assert!(!accepts(None, Some(2)));
        assert!(!accepts(Some("short"), Some(5)));
        assert!(!accepts(Some("long"), Some(8)));
        assert!(!accepts(Some("long"), Some(0)));
        assert!(!accepts(Some("long"), None));
        assert!(!accepts(Some("unknown"), Some(1)));
    }

    #[test]
    fn script_error_replies_and_emit_only_requests_have_strict_shapes() {
        use garcon_contract::script::ScriptErrorCode;

        let request = interactive();
        let shape = ScriptReplyShape::for_request(&request);
        for (line, message, valid) in [
            (Some(1), "synthetic".into(), true),
            (Some(0), "synthetic".into(), false),
            (Some(2), "synthetic".into(), false),
            (None, "x".repeat(MAX_SCRIPT_ERROR_BYTES + 1), false),
        ] {
            let reply = ScriptStepReply::Failed {
                code: ScriptErrorCode::Syntax,
                library_id: None,
                line,
                message,
                detail: None,
            };
            assert_eq!(shape.decode(&encode_reply(&reply).unwrap()).is_ok(), valid);
        }
        let emit = ScriptStepRequest {
            profile: ScriptProfile::EmitOnly,
            ..interactive()
        };
        assert_eq!(
            decode_request(&encode_request(&emit).unwrap()).unwrap(),
            emit
        );
        let invalid = Opaque::from_value(json!(
            r#"{"version":2,"source":"return","profile":{"kind":"emitOnly","chat_data":{}},"answers":[]}"#
        ));
        assert!(decode_request(&invalid).is_err());
    }
}
