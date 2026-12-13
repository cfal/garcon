use garcon_js::OptionalNullable;
use serde::Deserialize;

use super::{
    AgentHandoffCommandRequest, AgentHandoffRequest, CommandRoutingOverrides,
    DeleteChatCommandRequest, ForkChatCommandRequest, ForkRunCommandRequest, ValidationError,
    request_fields::{
        agent_settings, normalized_permission_mode, normalized_thinking_mode, nullable_trimmed,
        require_command_or_images,
    },
};
use crate::{
    agent_integration::AgentSettingsEnvelope,
    api_providers::ApiProtocol,
    chat_input_command_parsing::NoQuestionReply,
    chat_modes::{PermissionMode, ThinkingMode},
    command_request_validation::{
        CommandChatId, CommandCorrelationId, PositiveSafeInteger, TrimmedString, absent, present,
    },
    trimmed_string::NonEmptyTrimmedString,
    ws_requests::AgentCommandImage,
};

const VIEW_WITHOUT_CUTOFF: &str = "transcriptViewId requires upToOrdinal";
const CUTOFF_WITHOUT_VIEW: &str = "upToOrdinal requires transcriptViewId";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ForkChatBody {
    source_chat_id: CommandChatId,
    chat_id: CommandChatId,
    #[serde(default, deserialize_with = "present")]
    up_to_ordinal: Option<PositiveSafeInteger>,
    #[serde(default, deserialize_with = "present")]
    allow_handoff_fork: Option<bool>,
    #[serde(default)]
    transcript_view_id: Option<NonEmptyTrimmedString>,
    #[serde(default, deserialize_with = "present")]
    client_request_id: Option<CommandCorrelationId>,
}

impl TryFrom<ForkChatBody> for ForkChatCommandRequest {
    type Error = ValidationError;

    fn try_from(body: ForkChatBody) -> Result<Self, ValidationError> {
        match (&body.transcript_view_id, &body.up_to_ordinal) {
            (Some(_), None) => return Err(ValidationError::new(VIEW_WITHOUT_CUTOFF)),
            (None, Some(_)) => return Err(ValidationError::new(CUTOFF_WITHOUT_VIEW)),
            _ => {}
        }
        Ok(Self {
            source_chat_id: body.source_chat_id.into_chat_id(),
            chat_id: body.chat_id.into_chat_id(),
            up_to_ordinal: body.up_to_ordinal.map(PositiveSafeInteger::get),
            allow_handoff_fork: body.allow_handoff_fork.filter(|allow| *allow),
            transcript_view_id: body
                .transcript_view_id
                .map(NonEmptyTrimmedString::into_string),
            client_request_id: body
                .client_request_id
                .map(CommandCorrelationId::into_string),
        })
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct DeleteChatBody {
    chat_id: CommandChatId,
}

impl From<DeleteChatBody> for DeleteChatCommandRequest {
    fn from(body: DeleteChatBody) -> Self {
        Self {
            chat_id: body.chat_id.into_chat_id(),
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ForkRunBody {
    client_request_id: CommandCorrelationId,
    client_message_id: CommandCorrelationId,
    source_chat_id: CommandChatId,
    chat_id: CommandChatId,
    #[serde(default)]
    command: Option<String>,
    #[serde(default, deserialize_with = "present")]
    allow_handoff_fork: Option<bool>,
    #[serde(default)]
    images: Option<Vec<AgentCommandImage>>,
    #[serde(default, deserialize_with = "normalized_permission_mode")]
    permission_mode: Option<PermissionMode>,
    #[serde(default, deserialize_with = "normalized_thinking_mode")]
    thinking_mode: Option<ThinkingMode>,
    #[serde(default, deserialize_with = "agent_settings")]
    agent_settings: Option<AgentSettingsEnvelope>,
    #[serde(default)]
    model: Option<TrimmedString>,
    #[serde(default = "absent", deserialize_with = "nullable_trimmed")]
    api_provider_id: OptionalNullable<String>,
    #[serde(default = "absent", deserialize_with = "nullable_trimmed")]
    model_endpoint_id: OptionalNullable<String>,
    #[serde(default = "absent")]
    model_protocol: OptionalNullable<ApiProtocol>,
    #[serde(default)]
    question_reply: NoQuestionReply,
}

impl TryFrom<ForkRunBody> for ForkRunCommandRequest {
    type Error = ValidationError;

    fn try_from(body: ForkRunBody) -> Result<Self, ValidationError> {
        let ForkRunBody {
            client_request_id,
            client_message_id,
            source_chat_id,
            chat_id,
            command,
            allow_handoff_fork,
            images,
            permission_mode,
            thinking_mode,
            agent_settings,
            model,
            api_provider_id,
            model_endpoint_id,
            model_protocol,
            question_reply: NoQuestionReply,
        } = body;
        let command = command.unwrap_or_default();
        require_command_or_images(&command, images.as_deref())?;
        Ok(Self {
            client_request_id: client_request_id.into_string(),
            client_message_id: client_message_id.into_string(),
            source_chat_id: source_chat_id.into_chat_id(),
            chat_id: chat_id.into_chat_id(),
            command,
            allow_handoff_fork: allow_handoff_fork.filter(|allow| *allow),
            images,
            permission_mode,
            thinking_mode,
            agent_settings,
            model: model.map(TrimmedString::into_string),
            routing: CommandRoutingOverrides {
                api_provider_id,
                model_endpoint_id,
                model_protocol,
            },
        })
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct AgentHandoffBody {
    chat_id: CommandChatId,
    client_request_id: CommandCorrelationId,
    handoff: AgentHandoffRequest,
}

impl From<AgentHandoffBody> for AgentHandoffCommandRequest {
    fn from(body: AgentHandoffBody) -> Self {
        Self {
            chat_id: body.chat_id.into_chat_id(),
            client_request_id: body.client_request_id.into_string(),
            handoff: body.handoff,
        }
    }
}

#[cfg(test)]
mod tests {
    use serde::{Serialize, de::DeserializeOwned};
    use serde_json::{Value, json};

    use super::{super::request_fields::NO_COMMAND_OR_IMAGES, *};
    use crate::self_handoff_contracts::SelfHandoffRunCommandRequest;

    const SOURCE: &str = "1783725900000000";
    const CHAT: &str = "1783725900000001";

    fn read<T: DeserializeOwned>(value: &Value) -> Result<T, serde_json::Error> {
        serde_json::from_value(value.clone())
    }

    fn round_trips<T: Serialize + DeserializeOwned + PartialEq + std::fmt::Debug>(request: &T) {
        assert_eq!(
            &read::<T>(&serde_json::to_value(request).unwrap()).unwrap(),
            request
        );
    }

    fn refusal<B: DeserializeOwned, T: TryFrom<B, Error = ValidationError>>(
        value: &Value,
    ) -> String {
        let body: B = read(value).unwrap();
        T::try_from(body).err().unwrap().message
    }

    #[test]
    fn fork_chats_pair_the_cutoff_with_its_view() {
        let fork = json!({
            "sourceChatId":SOURCE,"chatId":CHAT,"upToOrdinal":2,"transcriptViewId":" view ",
            "allowHandoffFork":false,"clientRequestId":" request "
        });
        let request: ForkChatCommandRequest = read(&fork).unwrap();
        assert_eq!(request.transcript_view_id.as_deref(), Some("view"));
        assert_eq!(request.allow_handoff_fork, None);
        assert_eq!(request.client_request_id.as_deref(), Some("request"));
        round_trips(&request);
        round_trips(
            &read::<ForkChatCommandRequest>(&json!({"sourceChatId":SOURCE,"chatId":CHAT})).unwrap(),
        );
        for (field, value) in [
            ("upToOrdinal", Value::Null),
            ("upToOrdinal", json!(0)),
            ("allowHandoffFork", Value::Null),
            ("allowHandoffFork", json!("yes")),
            ("clientRequestId", Value::Null),
        ] {
            let mut invalid = fork.clone();
            invalid[field] = value;
            assert!(read::<ForkChatBody>(&invalid).is_err(), "{field}");
        }
        for (cutoff, expected) in [
            (json!({"transcriptViewId":"view"}), VIEW_WITHOUT_CUTOFF),
            (json!({"upToOrdinal":2}), CUTOFF_WITHOUT_VIEW),
            (
                json!({"upToOrdinal":2,"transcriptViewId":null}),
                CUTOFF_WITHOUT_VIEW,
            ),
        ] {
            let mut body = json!({"sourceChatId":SOURCE,"chatId":CHAT});
            body.as_object_mut()
                .unwrap()
                .extend(cutoff.as_object().unwrap().clone());
            assert_eq!(
                refusal::<ForkChatBody, ForkChatCommandRequest>(&body),
                expected,
                "{cutoff}"
            );
        }
    }

    #[test]
    fn fork_runs_normalize_modes_and_refuse_question_replies() {
        let run = json!({
            "clientRequestId":"request","clientMessageId":"message","sourceChatId":SOURCE,
            "chatId":CHAT,"command":" go ","allowHandoffFork":true,"permissionMode":"unknown",
            "thinkingMode":null,"model":" ","apiProviderId":null
        });
        let request: ForkRunCommandRequest = read(&run).unwrap();
        assert_eq!(request.command, " go ");
        assert_eq!(request.allow_handoff_fork, Some(true));
        assert_eq!(request.permission_mode, Some(PermissionMode::Default));
        assert_eq!(request.thinking_mode, Some(ThinkingMode::None));
        assert_eq!(request.model.as_deref(), Some(""));
        assert!(request.routing.api_provider_id.is_null());
        round_trips(&request);
        for (field, value) in [
            ("questionReply", Value::Null),
            ("agentSettings", json!({})),
            ("sourceChatId", json!("source")),
        ] {
            let mut invalid = run.clone();
            invalid[field] = value;
            assert!(read::<ForkRunBody>(&invalid).is_err(), "{field}");
        }
        let mut blank = run.clone();
        blank["command"] = json!(" ");
        assert_eq!(
            refusal::<ForkRunBody, ForkRunCommandRequest>(&blank),
            NO_COMMAND_OR_IMAGES
        );
        blank["images"] = json!([
            {"data":"data:image/png;base64,iVBORw0K","name":"screen.png","mimeType":"image/png"}
        ]);
        assert!(read::<ForkRunCommandRequest>(&blank).is_ok());
        blank["command"] = json!(5);
        assert!(read::<ForkRunBody>(&blank).is_err());
        assert!(read::<SelfHandoffRunCommandRequest>(&blank).is_err());
    }

    #[test]
    fn handoffs_and_deletes_read_their_ids() {
        let handoff = json!({
            "chatId":CHAT,"clientRequestId":"request","handoff":{
                "target":{"agentId":"codex","model":"fixture"},"expectedAgentOwnershipEpoch":"epoch"
            }
        });
        round_trips(&read::<AgentHandoffCommandRequest>(&handoff).unwrap());
        let mut invalid = handoff.clone();
        invalid.as_object_mut().unwrap().remove("handoff");
        assert!(read::<AgentHandoffCommandRequest>(&invalid).is_err());
        invalid["handoff"] = Value::Null;
        assert!(read::<AgentHandoffCommandRequest>(&invalid).is_err());
        let delete: DeleteChatCommandRequest =
            read(&json!({"chatId":format!(" {CHAT} ")})).unwrap();
        assert_eq!(delete.chat_id.as_str(), CHAT);
        assert!(read::<DeleteChatCommandRequest>(&json!({"chatId":"chat"})).is_err());
    }
}
