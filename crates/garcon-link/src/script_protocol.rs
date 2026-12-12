use garcon_contract::{
    garcon_workflow_signal::{
        WORKFLOW_SIGNAL_PAYLOAD_MAX_BYTES, WORKFLOW_SIGNALS_PER_MESSAGE_MAX, is_item_key,
        is_signal_name,
    },
    script::{
        SCRIPT_MAX_CALLS, SCRIPT_MAX_PREFIX_BYTES, SCRIPT_MAX_STEP_BYTES, SCRIPT_MAX_VALUE_BYTES,
        ScriptProfile, ScriptReturn, ScriptStepReply, ScriptStepRequest, object_depth_is_valid,
        script_fits_encoded,
    },
};
use garcon_js::json::Opaque;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;
use serde_json::value::RawValue;

const MAX_SCRIPT_ERROR_BYTES: usize = 1024;

#[derive(Debug, thiserror::Error)]
#[error("Invalid script step payload")]
pub struct InvalidScriptStep;

fn encode(value: &impl Serialize) -> Result<Opaque, InvalidScriptStep> {
    if !script_fits_encoded(value, SCRIPT_MAX_STEP_BYTES) {
        return Err(InvalidScriptStep);
    }
    let json = serde_json::to_string(value).map_err(|_| InvalidScriptStep)?;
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
    serde_json::from_str(json).map_err(|_| InvalidScriptStep)
}

#[derive(Deserialize)]
struct WireProfile<'a> {
    #[serde(borrow)]
    profile: &'a RawValue,
}

#[derive(Deserialize)]
struct WireCall<'a> {
    #[serde(borrow)]
    call: &'a RawValue,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TagOnly {
    #[serde(rename = "kind")]
    _kind: serde::de::IgnoredAny,
}

fn check_tag_only(raw: &RawValue) -> Result<(), InvalidScriptStep> {
    serde_json::from_str::<TagOnly>(raw.get())
        .map(|_| ())
        .map_err(|_| InvalidScriptStep)
}

pub fn encode_request(request: &ScriptStepRequest) -> Result<Opaque, InvalidScriptStep> {
    encode(request)
}

pub fn decode_request(payload: &Opaque) -> Result<ScriptStepRequest, InvalidScriptStep> {
    let request: ScriptStepRequest = decode(payload)?;
    if matches!(request.profile, ScriptProfile::EmitOnly) {
        let raw: WireProfile<'_> =
            serde_json::from_str(json_text(payload)?).map_err(|_| InvalidScriptStep)?;
        check_tag_only(raw.profile)?;
    }
    Ok(request)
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
        if matches!(reply, ScriptStepReply::Need { .. }) {
            let raw: WireCall<'_> =
                serde_json::from_str(json_text(payload)?).map_err(|_| InvalidScriptStep)?;
            check_tag_only(raw.call)?;
        }
        Ok(reply)
    }

    fn accepts(self, reply: &ScriptStepReply) -> bool {
        match (self.profile, reply) {
            (_, ScriptStepReply::Failed { line, message, .. }) => {
                *line != Some(0) && !message.is_empty() && message.len() <= MAX_SCRIPT_ERROR_BYTES
            }
            (ReplyProfile::Interactive { .. }, ScriptStepReply::Need { index, .. }) => {
                self.answered < SCRIPT_MAX_CALLS && *index as usize == self.answered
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
                    && script_fits_encoded(items, SCRIPT_MAX_PREFIX_BYTES)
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
