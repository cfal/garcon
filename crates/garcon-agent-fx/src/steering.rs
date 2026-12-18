use std::rc::Rc;

use garcon_agents_acp::errors::AcpRpcError;
use garcon_agents_acp::policy::{AcpSteerDelivery, AcpSteerRefusal, AcpTurnSteering};
use garcon_agents_acp::protocol::{AcpJsonRpcId, AcpSessionPromptResult};
use garcon_interface::services::AgentSteerRejectionReason;
use serde_json::{Map, Value, json};

const NOT_DELIVERED: &str =
    "Steering prompt was not delivered because the turn ended first; send it as a new prompt";

pub(crate) struct FxSteering;

pub(crate) fn fx_steering() -> Rc<dyn AcpTurnSteering> {
    Rc::new(FxSteering)
}

impl AcpTurnSteering for FxSteering {
    fn mark_steering(&self, params: &mut Map<String, Value>) {
        params.insert("_meta".to_owned(), json!({"fx": {"steer": true}}));
    }

    fn echoed_request(&self, params: &Map<String, Value>) -> Option<AcpJsonRpcId> {
        let update = params.get("update")?;
        if update.get("sessionUpdate")?.as_str()? != "user_message_chunk" {
            return None;
        }
        AcpJsonRpcId::of(
            update
                .get("_meta")?
                .get("fx")?
                .get("steering")?
                .get("requestId")?,
        )
    }

    fn delivered(&self, result: &AcpSessionPromptResult) -> Option<AcpSteerDelivery> {
        match result.pointer("/_meta/fx/steering")?.as_str()? {
            "absorbed" => Some(AcpSteerDelivery::Absorbed),
            "dropped" => Some(AcpSteerDelivery::Dropped),
            _ => None,
        }
    }

    fn refusal(&self, error: &AcpRpcError) -> Option<AcpSteerRefusal> {
        use AgentSteerRejectionReason::{InvalidInput, ProviderRejected, TurnNotSteerable};
        if error.has_code(-32602.0) {
            return Some(AcpSteerRefusal {
                reason: Some(InvalidInput),
            });
        }
        if !error.has_code(-32600.0) {
            return None;
        }
        let reason = match error.message.as_str() {
            "Prompt already in progress" => Some(TurnNotSteerable),
            "Steering queue is full" => Some(ProviderRejected),
            "Compaction cannot steer a running turn" => Some(InvalidInput),
            NOT_DELIVERED => None,
            _ => return None,
        };
        Some(AcpSteerRefusal { reason })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn refused(code: f64, message: &str) -> Option<AcpSteerRefusal> {
        fx_steering().refusal(&AcpRpcError::new(
            Some(&json!(message)),
            Some(json!(code)),
            None,
        ))
    }

    #[test]
    fn marks_a_prompt_as_steering_without_touching_its_content() {
        let mut params = Map::from_iter([
            ("sessionId".to_owned(), json!("native-1")),
            (
                "prompt".to_owned(),
                json!([{"type": "text", "text": "Synthetic steering"}]),
            ),
        ]);
        fx_steering().mark_steering(&mut params);
        assert_eq!(
            Value::Object(params),
            json!({
                "sessionId": "native-1",
                "prompt": [{"type": "text", "text": "Synthetic steering"}],
                "_meta": {"fx": {"steer": true}}
            })
        );
    }

    #[test]
    fn reads_the_wire_request_of_a_steering_replay_only() {
        let steering = fx_steering();
        let echo = |request: Value, extra: Option<(&str, Value)>| {
            let mut steering_meta = json!({"requestId": request});
            if let Some((key, value)) = extra {
                steering_meta[key] = value;
            }
            let update = json!({
                "sessionId": "native-1",
                "update": {
                    "sessionUpdate": "user_message_chunk",
                    "content": {"type": "text", "text": "Synthetic steering"},
                    "_meta": {"fx": {"steering": steering_meta}}
                }
            });
            update
                .as_object()
                .map(|update| steering.echoed_request(update))
        };
        assert_eq!(
            echo(json!(42), None),
            Some(Some(AcpJsonRpcId::Number(42.0)))
        );
        assert_eq!(
            echo(json!("steer-1"), None),
            Some(Some(AcpJsonRpcId::String("steer-1".to_owned())))
        );
        assert_eq!(
            echo(Value::Null, Some(("inputId", json!("s1")))),
            Some(None)
        );
        for update in [
            json!({"update": {"sessionUpdate": "user_message_chunk"}}),
            json!({"_meta": {"fx": {"steering": {}}}}),
            json!({"_meta": {"fx": {"historyNewestEnd": true}}}),
            json!({"_meta": {"fx": {"steering": {"other": 1}}}}),
            json!({
                "update": {"sessionUpdate": "user_message_chunk"},
                "_meta": {"fx": {"steering": {"requestId": 42}}}
            }),
            json!({
                "update": {
                    "sessionUpdate": "agent_message_chunk",
                    "_meta": {"fx": {"steering": {"requestId": 42}}}
                }
            }),
            json!({"update": {
                "sessionUpdate": "tool_call",
                "_meta": {"fx": {"steering": {"requestId": 42}}}
            }}),
        ] {
            assert_eq!(
                update
                    .as_object()
                    .and_then(|update| steering.echoed_request(update)),
                None
            );
        }
    }

    #[test]
    fn reads_the_terminal_delivery_marker() {
        let steering = fx_steering();
        let delivered = |result: Value| steering.delivered(&result);
        assert_eq!(
            delivered(json!({"stopReason": "end_turn", "_meta": {"fx": {"steering": "absorbed"}}})),
            Some(AcpSteerDelivery::Absorbed)
        );
        assert_eq!(
            delivered(json!({"stopReason": "cancelled", "_meta": {"fx": {"steering": "dropped"}}})),
            Some(AcpSteerDelivery::Dropped)
        );
        for result in [
            json!({"stopReason": "end_turn", "usage": {"inputTokens": 3}}),
            json!({"stopReason": "cancelled"}),
            json!({"_meta": {"fx": {"steering": "later"}}}),
            json!({"_meta": {"fx": {"steering": null}}}),
        ] {
            assert_eq!(delivered(result), None);
        }
    }

    #[test]
    fn classifies_only_the_refusals_fx_answers_without_consuming_the_input() {
        use AgentSteerRejectionReason::{InvalidInput, ProviderRejected, TurnNotSteerable};
        assert_eq!(
            refused(-32600.0, NOT_DELIVERED),
            Some(AcpSteerRefusal { reason: None })
        );
        assert_eq!(
            refused(-32600.0, "Prompt already in progress"),
            Some(AcpSteerRefusal {
                reason: Some(TurnNotSteerable)
            })
        );
        assert_eq!(
            refused(-32600.0, "Steering queue is full"),
            Some(AcpSteerRefusal {
                reason: Some(ProviderRejected)
            })
        );
        assert_eq!(
            refused(-32602.0, "Steering prompts accept text content blocks only"),
            Some(AcpSteerRefusal {
                reason: Some(InvalidInput)
            })
        );
        assert_eq!(
            refused(-32600.0, "Compaction cannot steer a running turn"),
            Some(AcpSteerRefusal {
                reason: Some(InvalidInput)
            })
        );
        for (code, message) in [
            (-32603.0, "Session could not be saved"),
            (-32001.0, "Model unavailable"),
            (-32600.0, "Session is closing"),
        ] {
            assert_eq!(refused(code, message), None);
        }
    }
}
