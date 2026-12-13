use garcon_contract::{
    garcon_workflow_signal::{
        WORKFLOW_SIGNAL_PAYLOAD_MAX_BYTES, WORKFLOW_SIGNALS_PER_MESSAGE_MAX, is_item_key,
        is_signal_name,
    },
    script::{
        SCRIPT_MAX_CALLS, SCRIPT_MAX_EMITTED_BYTES, SCRIPT_MAX_STEP_BYTES, SCRIPT_MAX_VALUE_BYTES,
        ScriptProfile, ScriptReturn, ScriptStepReply, ScriptStepRequest, object_depth_is_valid,
        script_encode_json, script_fits_encoded,
    },
};
use garcon_js::json::Opaque;
use serde::{Serialize, de::DeserializeOwned};
use serde_json::Value;

const MAX_SCRIPT_ERROR_BYTES: usize = 1024;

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
    encode(request)
}

pub fn decode_request(payload: &Opaque) -> Result<ScriptStepRequest, InvalidScriptStep> {
    decode(payload)
}

pub fn encode_reply(reply: &ScriptStepReply) -> Result<Opaque, InvalidScriptStep> {
    encode(reply)
}

#[derive(Clone, Copy)]
pub struct ScriptReplyShape {
    answered: usize,
    profile: ReplyProfile,
}

#[derive(Clone, Copy)]
enum ReplyProfile {
    Interactive { persist: bool },
    EmitOnly,
}

impl ScriptReplyShape {
    pub fn for_request(request: &ScriptStepRequest) -> Self {
        Self {
            answered: request.answers.len(),
            profile: match &request.profile {
                ScriptProfile::Interactive { persist, .. } => ReplyProfile::Interactive {
                    persist: persist.is_some(),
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
            (_, ScriptStepReply::Failed { line, message, .. }) => {
                *line != Some(0) && !message.is_empty() && message.len() <= MAX_SCRIPT_ERROR_BYTES
            }
            (ReplyProfile::Interactive { .. }, ScriptStepReply::Need { index, call }) => {
                self.answered < SCRIPT_MAX_CALLS
                    && *index as usize == self.answered
                    && call.is_valid()
            }
            (
                ReplyProfile::Interactive { persist: expected },
                ScriptStepReply::Done { result, persist },
            ) => {
                expected == persist.is_some()
                    && persist.as_ref().is_none_or(|data| {
                        object_depth_is_valid(data)
                            && script_fits_encoded(data, SCRIPT_MAX_VALUE_BYTES)
                    })
                    && match result {
                        ScriptReturn::Value(value) => {
                            value.depth_is_valid(0)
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
    use garcon_contract::script::{SCRIPT_VERSION, ScriptCall, ScriptObject, ScriptValue};
    use serde_json::json;

    fn interactive() -> ScriptStepRequest {
        ScriptStepRequest {
            version: SCRIPT_VERSION,
            source: "return args.integer".into(),
            profile: ScriptProfile::Interactive {
                persist: None,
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
            persist: None,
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
        assert_eq!(expected.len(), SCRIPT_MAX_STEP_BYTES);
        let encoded = encode_request(&request).unwrap();
        assert_eq!(encoded.as_str(), Some(expected.as_str()));
        assert_eq!(decode_request(&encoded).unwrap(), request);

        request.source.push('a');
        let over = serde_json::to_string(&request).unwrap();
        assert_eq!(over.len(), SCRIPT_MAX_STEP_BYTES + 1);
        assert!(encode_request(&request).is_err());
        assert!(decode_request(&Opaque::from_value(Value::String(over))).is_err());
    }

    #[test]
    fn script_replies_reject_malformed_indexes_profiles_and_limits() {
        let request = interactive();
        let shape = ScriptReplyShape::for_request(&request);
        let need = |index| {
            encode_reply(&ScriptStepReply::Need {
                index,
                call: ScriptCall::ChatId,
            })
            .unwrap()
        };
        assert!(shape.decode(&need(0)).is_ok());
        assert!(shape.decode(&need(1)).is_err());
        let emit = ScriptReplyShape::for_request(&ScriptStepRequest {
            profile: ScriptProfile::EmitOnly,
            ..request
        });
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
            json!(r#"{"kind":"done","result":{"kind":"silent"},"persist":{}}"#),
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
            persist: None,
        };
        assert!(shape.decode(&encode_reply(&large_result).unwrap()).is_err());
    }

    #[test]
    fn need_checks_each_call_before_host_lookup() {
        use garcon_contract::{
            garcon_commands::{GARCON_MESSAGE_BODY_MAX_BYTES, MAX_GARCON_MESSAGE_RECIPIENTS},
            garcon_start_agent::GARCON_START_PROMPT_MAX_BYTES,
            scheduled_prompts::SCHEDULED_PROMPT_MAX_LENGTH,
        };

        let shape = ScriptReplyShape::for_request(&interactive());
        let chat = "1700000000000001";
        let recipients = (0..=MAX_GARCON_MESSAGE_RECIPIENTS)
            .map(|index| (1_700_000_000_000_001_u64 + index as u64).to_string())
            .collect::<Vec<_>>();
        let schedule = json!({
            "kind":"schedule", "first_run":{"type":"after","minutes":1},
            "busy":"queue", "body":"Sample"
        });
        let cases = [
            (json!({"kind":"chat_id"}), vec![("origin", json!("forged"))]),
            (
                json!({"kind":"start_agent", "prompt":"Example", "title":"Sample", "model":"sample", "ref":"start-1"}),
                vec![
                    ("title", json!("bad\nline")),
                    ("title", json!(" padded ")),
                    ("executor_id", json!("not-an-executor")),
                    ("agent_id", json!("\t")),
                    ("provider_id", json!("x".repeat(257))),
                    ("reasoning_effort", json!("\ninvalid")),
                    ("ref", json!("not a ref")),
                    (
                        "prompt",
                        json!("x".repeat(GARCON_START_PROMPT_MAX_BYTES + 1)),
                    ),
                ],
            ),
            (
                json!({"kind":"resume_agent", "chat_id":chat, "prompt":"Example", "notify":false}),
                vec![("prompt", json!("  ")), ("ref", json!("not a ref"))],
            ),
            (
                json!({"kind":"stop_agent", "chat_id":chat, "remove":false}),
                vec![("chat_id", json!("not-a-chat")), ("origin", json!(chat))],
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
                schedule,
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
                json!({"kind":"schedule", "first_run":{"type":"after-interval"}, "busy":"skip", "interval_minutes":5, "body":""}),
                vec![(
                    "first_run",
                    json!({"type":"after-interval", "origin":"forged"}),
                )],
            ),
            (
                json!({"kind":"children", "limit":100, "offset":0}),
                vec![("limit", json!(101)), ("offset", json!(u64::MAX))],
            ),
            (
                json!({"kind":"list_chats", "limit":100, "offset":0}),
                vec![("limit", json!(0)), ("filter", json!("x".repeat(4097)))],
            ),
            (
                json!({"kind":"search_transcripts", "query":"sample", "sort":"relevance", "offset":0, "limit":5, "snippetLimit":1}),
                vec![("query", json!(" ")), ("snippetLimit", json!(0))],
            ),
            (
                json!({"kind":"read_chat", "chatId":chat, "limit":5}),
                vec![("ordinal", json!(7)), ("transcriptViewId", json!("\n"))],
            ),
            (
                json!({"kind":"ticket_write", "ref":"ticket-1", "payload":{"action":"create","input":{"title":"Sample"}}}),
                vec![
                    ("ref", json!(" padded ")),
                    ("payload", json!({"action":"create","input":{"title":""}})),
                ],
            ),
            (
                json!({"kind":"ticket_read", "payload":{"action":"list","query":{"limit":5}}}),
                vec![
                    ("ref", json!("x".repeat(129))),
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
        for (call, invalid_fields) in cases {
            assert!(shape.decode(&need(&call)).is_ok(), "{}", call["kind"]);
            for (name, invalid) in invalid_fields {
                let mut forged = call.clone();
                forged[name] = invalid;
                assert!(
                    shape.decode(&need(&forged)).is_err(),
                    "{}.{name}",
                    call["kind"]
                );
            }
        }
    }

    #[test]
    fn script_error_replies_and_emit_only_requests_have_strict_shapes() {
        use garcon_contract::script::ScriptErrorCode;

        let shape = ScriptReplyShape::for_request(&interactive());
        for (line, message, valid) in [
            (Some(1), "synthetic".into(), true),
            (Some(0), "synthetic".into(), false),
            (None, "x".repeat(MAX_SCRIPT_ERROR_BYTES + 1), false),
        ] {
            let reply = ScriptStepReply::Failed {
                code: ScriptErrorCode::LuaSyntax,
                line,
                message,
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
            r#"{"version":1,"source":"return","profile":{"kind":"emitOnly","persist":{}},"answers":[]}"#
        ));
        assert!(decode_request(&invalid).is_err());
    }
}
