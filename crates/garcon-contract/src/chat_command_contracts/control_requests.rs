use garcon_js::json::Opaque;
use serde::Deserialize;

use super::{
    AgentStopCommandRequest, PermissionDecisionCommandRequest, PermissionDecisionResponse,
    ValidationError, normalize_ask_user_question_decision_response,
};
use crate::{
    chat_transient_feed::parse_chat_transient_control_action,
    command_request_validation::{CommandChatId, CommandCorrelationId, TrimmedString},
    request_json::RequestJson,
    trimmed_string::NonEmptyTrimmedString,
};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct AgentStopBody {
    client_request_id: CommandCorrelationId,
    chat_id: CommandChatId,
    #[serde(default)]
    agent_id: Option<TrimmedString>,
}

impl From<AgentStopBody> for AgentStopCommandRequest {
    fn from(body: AgentStopBody) -> Self {
        Self {
            client_request_id: body.client_request_id.into_string(),
            chat_id: body.chat_id.into_chat_id(),
            agent_id: body.agent_id.map(TrimmedString::into_string),
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct PermissionDecisionBody {
    client_request_id: CommandCorrelationId,
    chat_id: CommandChatId,
    permission_occurrence_id: NonEmptyTrimmedString,
    allow: bool,
    always_allow: bool,
    control: RequestJson,
    #[serde(default)]
    response: Option<RequestJson>,
}

impl TryFrom<PermissionDecisionBody> for PermissionDecisionCommandRequest {
    type Error = ValidationError;

    fn try_from(body: PermissionDecisionBody) -> Result<Self, ValidationError> {
        let control = parse_chat_transient_control_action(body.control.as_value())
            .ok_or_else(|| ValidationError::new("control is invalid"))?;
        let chat_id = body.chat_id.into_chat_id();
        let permission_occurrence_id = body.permission_occurrence_id.into_string();
        if control.chat_id != chat_id.as_str()
            || control.permission_occurrence_id != permission_occurrence_id
        {
            return Err(ValidationError::new(
                "control does not match the permission request",
            ));
        }
        Ok(Self {
            client_request_id: body.client_request_id.into_string(),
            chat_id,
            permission_occurrence_id,
            allow: body.allow,
            always_allow: body.always_allow,
            control,
            response: body.response.map(permission_response).transpose()?,
        })
    }
}

fn permission_response(
    response: RequestJson,
) -> Result<PermissionDecisionResponse, ValidationError> {
    let value = response.as_value();
    if !value.is_object() {
        return Err(ValidationError::new("response must be an object"));
    }
    if value["type"] != "ask-user-question-response" {
        return Ok(PermissionDecisionResponse::Provider(Opaque::from_value(
            response.into_value(),
        )));
    }
    normalize_ask_user_question_decision_response(value)
        .map(PermissionDecisionResponse::Structured)
        .ok_or_else(|| ValidationError::new("response contains an invalid structured answer"))
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    const CHAT: &str = "1783725900000000";

    fn permission() -> Value {
        json!({
            "clientRequestId":" request ","chatId":CHAT,"permissionOccurrenceId":" occurrence ",
            "allow":true,"alwaysAllow":false,"response":null,
            "control":{"serverInstanceId":"server","chatId":CHAT,"runId":"run","permissionOccurrenceId":"occurrence"}
        })
    }

    fn read(value: Value) -> Result<PermissionDecisionCommandRequest, serde_json::Error> {
        serde_json::from_value(value)
    }

    fn round_trips(request: &PermissionDecisionCommandRequest) {
        assert_eq!(
            &read(serde_json::to_value(request).unwrap()).unwrap(),
            request
        );
    }

    #[test]
    fn stop_requests_trim_ids_and_round_trip() {
        let request: AgentStopCommandRequest = serde_json::from_value(
            json!({"clientRequestId":" request ","chatId":CHAT,"agentId":" codex "}),
        )
        .unwrap();
        assert_eq!(request.client_request_id, "request");
        assert_eq!(request.agent_id.as_deref(), Some("codex"));
        let written = serde_json::to_value(&request).unwrap();
        assert_eq!(
            serde_json::from_value::<AgentStopCommandRequest>(written).unwrap(),
            request
        );
        for value in [
            json!({"clientRequestId":"request","chatId":"chat"}),
            json!({"clientRequestId":" ","chatId":CHAT}),
            json!({"clientRequestId":"request","chatId":CHAT,"agentId":7}),
        ] {
            assert!(
                serde_json::from_value::<AgentStopCommandRequest>(value.clone()).is_err(),
                "{value}"
            );
        }
    }

    #[test]
    fn permission_decisions_classify_responses_and_match_their_control() {
        let request = read(permission()).unwrap();
        assert_eq!(request.permission_occurrence_id, "occurrence");
        assert_eq!(request.response, None);
        round_trips(&request);
        let mut input = permission();
        input["response"] = json!({"type":"provider","answer":[1]});
        let request = read(input.clone()).unwrap();
        assert!(matches!(
            request.response,
            Some(PermissionDecisionResponse::Provider(_))
        ));
        round_trips(&request);
        input["response"] = json!({"type":"ask-user-question-response","outcome":"answered",
            "answers":[{"questionId":"question","selectedOptionIds":["option"]}]});
        let request = read(input).unwrap();
        assert!(matches!(
            request.response,
            Some(PermissionDecisionResponse::Structured(_))
        ));
        round_trips(&request);
        for (field, value) in [
            ("response", json!("yes")),
            ("response", json!({"type":"ask-user-question-response"})),
            ("control", json!({"chatId":CHAT})),
            ("permissionOccurrenceId", json!("other")),
            ("allow", json!("true")),
            ("alwaysAllow", Value::Null),
        ] {
            let mut invalid = permission();
            invalid[field] = value;
            assert!(read(invalid).is_err(), "{field}");
        }
    }
}
