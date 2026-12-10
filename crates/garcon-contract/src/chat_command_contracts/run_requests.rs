use garcon_js::{OptionalNullable, trim};
use serde::{Deserialize, Deserializer, de::Error as _};
use serde_json::Value;

use super::{
    AgentHandoffRequest, AgentRunCommandRequest, CommandRoutingOverrides, PermissionFallbackPolicy,
    SteerCommandRequest, SteerUnavailableTurnPolicy, ValidationError,
};
use crate::{
    agent_integration::{AgentSettingsEnvelope, parse_agent_settings_envelope},
    api_providers::ApiProtocol,
    async_user_questions::{
        AsyncQuestionReply, async_question_reply_text, parse_async_question_reply,
    },
    chat_execution_command_parsing::optional_agent_handoff_request,
    chat_id::ChatId,
    chat_modes::{PermissionMode, ThinkingMode},
    command_request_validation::{
        CommandChatId, CommandCorrelationId, NonBlankString, PositiveSafeInteger, Present,
        TrimmedString, absent, present, sorted_unique_ordinals,
    },
    request_json::RequestJson,
    tags::normalize_tags,
    trimmed_string::NonEmptyTrimmedString,
    user_message_presentation::{UserMessagePresentation, parse_user_message_presentation},
    ws_requests::AgentCommandImage,
};

const UNANCHORED_QUESTION_REPLY: &str = "Question replies require their source view, ownership, and exact text without queueing or handoff";
const ROUTING_WITHOUT_MODEL: &str = "model is required with routing overrides";
const ENDPOINT_WITHOUT_PROVIDER: &str = "apiProviderId is required with modelEndpointId";
const HANDOFF_WITH_OVERRIDES: &str =
    "handoff cannot be combined with same-agent execution overrides";
const TAGS_NOT_ARRAY: &str = "tagsToAdd must be an array";
const NO_COMMAND_OR_IMAGES: &str = "command or images are required";
const QUEUED_STEER_PRESENTATION: &str =
    "A steer that may be queued cannot set userMessagePresentation";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct AgentRunBody {
    client_request_id: CommandCorrelationId,
    client_message_id: CommandCorrelationId,
    chat_id: CommandChatId,
    transcript_view_id: NonEmptyTrimmedString,
    #[serde(default)]
    excluded_resend_ordinals: Option<Vec<PositiveSafeInteger>>,
    #[serde(default)]
    command: Option<String>,
    #[serde(default)]
    images: Option<Vec<AgentCommandImage>>,
    #[serde(default)]
    permission_mode: Option<PermissionMode>,
    #[serde(default)]
    thinking_mode: Option<ThinkingMode>,
    #[serde(default, deserialize_with = "agent_settings")]
    agent_settings: Option<AgentSettingsEnvelope>,
    #[serde(default)]
    model: Option<NonEmptyTrimmedString>,
    #[serde(default = "absent", deserialize_with = "nullable_trimmed")]
    api_provider_id: OptionalNullable<String>,
    #[serde(default = "absent", deserialize_with = "nullable_trimmed")]
    model_endpoint_id: OptionalNullable<String>,
    #[serde(default = "absent")]
    model_protocol: OptionalNullable<ApiProtocol>,
    #[serde(default)]
    expected_agent_id: Option<NonEmptyTrimmedString>,
    #[serde(default)]
    expected_agent_ownership_epoch: Option<NonEmptyTrimmedString>,
    #[serde(default)]
    tags_to_add: Option<RequestJson>,
    #[serde(default)]
    permission_fallback_policy: Option<PermissionFallbackPolicy>,
    #[serde(default, deserialize_with = "handoff")]
    handoff: Option<AgentHandoffRequest>,
    #[serde(default, deserialize_with = "presentation")]
    user_message_presentation: Option<UserMessagePresentation>,
    #[serde(default, deserialize_with = "question_reply")]
    question_reply: Option<AsyncQuestionReply>,
}

impl TryFrom<AgentRunBody> for AgentRunCommandRequest {
    type Error = ValidationError;

    fn try_from(body: AgentRunBody) -> Result<Self, ValidationError> {
        let chat_id = body.chat_id.into_chat_id();
        let transcript_view_id = body.transcript_view_id.into_string();
        let command = body.command.unwrap_or_default();
        let images_attached = body
            .images
            .as_ref()
            .is_some_and(|images| !images.is_empty());
        if let Some(reply) = &body.question_reply {
            let source = QuestionReplySource {
                chat_id: &chat_id,
                transcript_view_id: &transcript_view_id,
                text: &command,
                expected_agent: body.expected_agent_id.is_some()
                    && body.expected_agent_ownership_epoch.is_some(),
                queued_or_augmented: body.handoff.is_some()
                    || body.user_message_presentation.is_some()
                    || images_attached,
            };
            source.check(reply)?;
        }
        let routing = CommandRoutingOverrides {
            api_provider_id: body.api_provider_id,
            model_endpoint_id: body.model_endpoint_id,
            model_protocol: body.model_protocol,
        };
        if body.model.is_none() && !routing.is_absent() {
            return Err(ValidationError::new(ROUTING_WITHOUT_MODEL));
        }
        if !routing.model_endpoint_id.is_absent() && routing.api_provider_id.is_absent() {
            return Err(ValidationError::new(ENDPOINT_WITHOUT_PROVIDER));
        }
        if body.handoff.is_some()
            && (body.model.is_some()
                || !routing.is_absent()
                || body.permission_mode.is_some()
                || body.thinking_mode.is_some()
                || body.agent_settings.is_some())
        {
            return Err(ValidationError::new(HANDOFF_WITH_OVERRIDES));
        }
        let tags_to_add = match body.tags_to_add.map(RequestJson::into_value) {
            None => None,
            Some(Value::Array(tags)) => Some(normalize_tags(&tags)),
            Some(_) => return Err(ValidationError::new(TAGS_NOT_ARRAY)),
        };
        if trim(&command).is_empty() && !images_attached {
            return Err(ValidationError::new(NO_COMMAND_OR_IMAGES));
        }
        Ok(Self {
            client_request_id: body.client_request_id.into_string(),
            client_message_id: body.client_message_id.into_string(),
            chat_id,
            transcript_view_id,
            excluded_resend_ordinals: body
                .excluded_resend_ordinals
                .and_then(sorted_unique_ordinals),
            command,
            images: body.images,
            permission_mode: body.permission_mode,
            thinking_mode: body.thinking_mode,
            agent_settings: body.agent_settings,
            model: body.model.map(NonEmptyTrimmedString::into_string),
            routing,
            expected_agent_id: body
                .expected_agent_id
                .map(NonEmptyTrimmedString::into_string),
            expected_agent_ownership_epoch: body
                .expected_agent_ownership_epoch
                .map(NonEmptyTrimmedString::into_string),
            tags_to_add,
            permission_fallback_policy: body.permission_fallback_policy,
            handoff: body.handoff,
            user_message_presentation: body.user_message_presentation,
            question_reply: body.question_reply,
        })
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct SteerBody {
    client_request_id: CommandCorrelationId,
    client_message_id: CommandCorrelationId,
    chat_id: CommandChatId,
    transcript_view_id: NonEmptyTrimmedString,
    content: NonBlankString,
    #[serde(default, deserialize_with = "question_reply")]
    question_reply: Option<AsyncQuestionReply>,
    #[serde(default)]
    expected_agent_id: Option<NonEmptyTrimmedString>,
    #[serde(default)]
    expected_agent_ownership_epoch: Option<NonEmptyTrimmedString>,
    #[serde(default, deserialize_with = "presentation")]
    user_message_presentation: Option<UserMessagePresentation>,
    #[serde(default, deserialize_with = "turn_policy")]
    when_turn_unavailable: Option<SteerUnavailableTurnPolicy>,
    #[serde(default, deserialize_with = "present")]
    handoff: Option<Present>,
    #[serde(default)]
    images: Option<RequestJson>,
}

impl TryFrom<SteerBody> for SteerCommandRequest {
    type Error = ValidationError;

    fn try_from(body: SteerBody) -> Result<Self, ValidationError> {
        let chat_id = body.chat_id.into_chat_id();
        let transcript_view_id = body.transcript_view_id.into_string();
        let content = body.content.into_string();
        let may_queue = body.when_turn_unavailable == Some(SteerUnavailableTurnPolicy::Queue);
        if let Some(reply) = &body.question_reply {
            let images_attached = body
                .images
                .as_ref()
                .and_then(|images| images.as_value().as_array())
                .is_some_and(|images| !images.is_empty());
            let source = QuestionReplySource {
                chat_id: &chat_id,
                transcript_view_id: &transcript_view_id,
                text: &content,
                expected_agent: body.expected_agent_id.is_some()
                    && body.expected_agent_ownership_epoch.is_some(),
                queued_or_augmented: may_queue
                    || body.handoff.is_some()
                    || body.user_message_presentation.is_some()
                    || images_attached,
            };
            source.check(reply)?;
        }
        if may_queue && body.user_message_presentation.is_some() {
            return Err(ValidationError::new(QUEUED_STEER_PRESENTATION));
        }
        Ok(Self {
            client_request_id: body.client_request_id.into_string(),
            client_message_id: body.client_message_id.into_string(),
            chat_id,
            transcript_view_id,
            content,
            question_reply: body.question_reply,
            expected_agent_id: body
                .expected_agent_id
                .map(NonEmptyTrimmedString::into_string),
            expected_agent_ownership_epoch: body
                .expected_agent_ownership_epoch
                .map(NonEmptyTrimmedString::into_string),
            user_message_presentation: body.user_message_presentation,
            when_turn_unavailable: body.when_turn_unavailable,
        })
    }
}

struct QuestionReplySource<'a> {
    chat_id: &'a ChatId,
    transcript_view_id: &'a str,
    text: &'a str,
    expected_agent: bool,
    queued_or_augmented: bool,
}

impl QuestionReplySource<'_> {
    fn check(&self, reply: &AsyncQuestionReply) -> Result<(), ValidationError> {
        let answered_here = reply.source.as_ref().is_some_and(|source| {
            source.chat_id.as_str() == self.chat_id.as_str()
                && source.transcript_view_id == self.transcript_view_id
        });
        if answered_here
            && self.text == async_question_reply_text(reply)
            && self.expected_agent
            && !self.queued_or_augmented
        {
            Ok(())
        } else {
            Err(ValidationError::new(UNANCHORED_QUESTION_REPLY))
        }
    }
}

fn agent_settings<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<AgentSettingsEnvelope>, D::Error> {
    Option::<RequestJson>::deserialize(deserializer)?
        .map(|settings| {
            parse_agent_settings_envelope(settings.as_value())
                .ok_or_else(|| D::Error::custom("expected agent settings"))
        })
        .transpose()
}

fn nullable_trimmed<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<OptionalNullable<String>, D::Error> {
    Option::<TrimmedString>::deserialize(deserializer)
        .map(|text| OptionalNullable::from(text.map(TrimmedString::into_string)))
}

fn handoff<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<AgentHandoffRequest>, D::Error> {
    let handoff = RequestJson::deserialize(deserializer)?;
    optional_agent_handoff_request(Some(handoff.as_value())).map_err(D::Error::custom)
}

fn presentation<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<UserMessagePresentation>, D::Error> {
    let presentation = RequestJson::deserialize(deserializer)?;
    parse_user_message_presentation(Some(presentation.as_value())).map_err(D::Error::custom)
}

fn question_reply<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<AsyncQuestionReply>, D::Error> {
    let reply = RequestJson::deserialize(deserializer)?;
    parse_async_question_reply(Some(reply.as_value()))
        .map_err(|_| D::Error::custom("Invalid async question reply"))
}

fn turn_policy<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<SteerUnavailableTurnPolicy>, D::Error> {
    SteerUnavailableTurnPolicy::deserialize(deserializer).map(Some)
}

#[cfg(test)]
mod tests {
    use serde::{Serialize, de::DeserializeOwned};
    use serde_json::json;

    use super::*;

    const CHAT: &str = "1783725900000000";

    fn read<T: DeserializeOwned>(value: &Value) -> Result<T, serde_json::Error> {
        serde_json::from_value(value.clone())
    }

    fn round_trips<T: Serialize + DeserializeOwned + PartialEq + std::fmt::Debug>(request: &T) {
        assert_eq!(
            &read::<T>(&serde_json::to_value(request).unwrap()).unwrap(),
            request
        );
    }

    fn run() -> Value {
        json!({
            "clientRequestId":" request ","clientMessageId":"message","chatId":CHAT,
            "transcriptViewId":" view ","command":" hello ","excludedResendOrdinals":[4,2,4],
            "permissionMode":"plan","model":" model ","apiProviderId":" provider ",
            "modelEndpointId":null,"modelProtocol":"openai-compatible",
            "tagsToAdd":["Review Needed",7],"permissionFallbackPolicy":"require-explicit-bypass"
        })
    }

    fn run_refusal(value: &Value) -> String {
        let body: AgentRunBody = read(value).unwrap();
        AgentRunCommandRequest::try_from(body)
            .err()
            .unwrap()
            .message
    }

    fn steer_refusal(value: &Value) -> String {
        let body: SteerBody = read(value).unwrap();
        SteerCommandRequest::try_from(body).err().unwrap().message
    }

    fn with(base: &Value, fields: Value) -> Value {
        let mut body = base.clone();
        body.as_object_mut()
            .unwrap()
            .extend(fields.as_object().unwrap().clone());
        body
    }

    #[test]
    fn agent_runs_normalize_and_check_their_overrides() {
        let request: AgentRunCommandRequest = read(&run()).unwrap();
        assert_eq!(request.client_request_id, "request");
        assert_eq!(request.transcript_view_id, "view");
        assert_eq!(request.command, " hello ");
        assert_eq!(request.excluded_resend_ordinals, Some(vec![2, 4]));
        assert_eq!(request.model.as_deref(), Some("model"));
        assert_eq!(request.routing.api_provider_id.as_deref(), Some("provider"));
        assert!(request.routing.model_endpoint_id.is_null());
        assert_eq!(request.tags_to_add, Some(vec!["review-needed".to_owned()]));
        round_trips(&request);
        for (field, value) in [
            ("permissionMode", json!("unknown")),
            ("thinkingMode", json!(3)),
            ("agentSettings", json!({})),
            ("handoff", Value::Null),
            ("userMessagePresentation", Value::Null),
            ("permissionFallbackPolicy", json!("allow")),
            ("modelProtocol", json!("unknown")),
        ] {
            let mut invalid = run();
            invalid[field] = value;
            assert!(read::<AgentRunBody>(&invalid).is_err(), "{field}");
        }
        let handoff = json!({
            "clientRequestId":"request","clientMessageId":"message","chatId":CHAT,
            "transcriptViewId":"view","command":"hello","handoff":{
                "target":{"agentId":"codex","model":"fixture"},"expectedAgentOwnershipEpoch":"epoch"
            }
        });
        round_trips(&read::<AgentRunCommandRequest>(&handoff).unwrap());
    }

    #[test]
    fn agent_run_rules_refuse_a_body_that_reads() {
        let run = json!({
            "clientRequestId":"request","clientMessageId":"message","chatId":CHAT,
            "transcriptViewId":"view","command":"hello"
        });
        let handoff = json!({
            "target":{"agentId":"codex","model":"fixture"},"expectedAgentOwnershipEpoch":"epoch"
        });
        let settings = json!({"ownerId":"codex","schemaVersion":1,"values":{}});
        for (fields, refusal) in [
            (json!({"apiProviderId":"provider"}), ROUTING_WITHOUT_MODEL),
            (
                json!({"model":"model","modelEndpointId":"endpoint"}),
                ENDPOINT_WITHOUT_PROVIDER,
            ),
            (
                json!({"handoff":handoff,"model":"model"}),
                HANDOFF_WITH_OVERRIDES,
            ),
            (
                json!({"handoff":handoff,"permissionMode":"plan"}),
                HANDOFF_WITH_OVERRIDES,
            ),
            (
                json!({"handoff":handoff,"thinkingMode":"low"}),
                HANDOFF_WITH_OVERRIDES,
            ),
            (
                json!({"handoff":handoff,"agentSettings":settings}),
                HANDOFF_WITH_OVERRIDES,
            ),
            (json!({"tagsToAdd":"tag"}), TAGS_NOT_ARRAY),
            (json!({"command":"  "}), NO_COMMAND_OR_IMAGES),
            (json!({"command":"  ","tagsToAdd":"tag"}), TAGS_NOT_ARRAY),
        ] {
            assert_eq!(
                run_refusal(&with(&run, fields.clone())),
                refusal,
                "{fields}"
            );
        }
    }

    #[test]
    fn agent_runs_differ_from_the_old_parser_only_where_declared() {
        let image = json!([
            {"data":"data:image/png;base64,iVBORw0K","name":"screen.png","mimeType":"image/png"}
        ]);
        let run = json!({
            "clientRequestId":"request","clientMessageId":"message","chatId":CHAT,
            "transcriptViewId":"view","command":5,"images":image
        });
        assert!(read::<AgentRunBody>(&run).is_err());
        let reply = json!({
            "questionId":"question-1","question":"Which environment?","answer":"Staging",
            "source":{"chatId":CHAT,"transcriptViewId":"view","ordinal":3}
        });
        let text =
            async_question_reply_text(&parse_async_question_reply(Some(&reply)).unwrap().unwrap());
        let mut answered = json!({
            "clientRequestId":"request","clientMessageId":"message","chatId":format!(" {CHAT} "),
            "transcriptViewId":" view ","command":text,"expectedAgentId":"codex",
            "expectedAgentOwnershipEpoch":"owner","questionReply":reply
        });
        assert!(read::<AgentRunCommandRequest>(&answered).is_ok());
        answered["whenTurnUnavailable"] = json!("queue");
        assert!(read::<AgentRunCommandRequest>(&answered).is_ok());
    }

    #[test]
    fn steers_keep_their_content_and_refuse_a_queued_presentation() {
        let steer = json!({
            "clientRequestId":"request","clientMessageId":"message","chatId":CHAT,
            "transcriptViewId":"view","content":" also check ","whenTurnUnavailable":"queue"
        });
        let request: SteerCommandRequest = read(&steer).unwrap();
        assert_eq!(request.content, " also check ");
        assert_eq!(
            request.when_turn_unavailable,
            Some(SteerUnavailableTurnPolicy::Queue)
        );
        round_trips(&request);
        for (field, value) in [
            ("whenTurnUnavailable", Value::Null),
            ("whenTurnUnavailable", json!("later")),
            ("content", json!(" ")),
            ("userMessagePresentation", json!({"origin":"cli"})),
            ("questionReply", Value::Null),
        ] {
            let mut invalid = steer.clone();
            invalid[field] = value;
            assert!(read::<SteerBody>(&invalid).is_err(), "{field}");
        }
        let presentation = json!({"origin":"cli","style":"error","title":"Blocker"});
        let queued = with(&steer, json!({"userMessagePresentation":presentation}));
        assert_eq!(steer_refusal(&queued), QUEUED_STEER_PRESENTATION);
        let reject = with(&queued, json!({"whenTurnUnavailable":"reject"}));
        let mut unset = queued.clone();
        unset.as_object_mut().unwrap().remove("whenTurnUnavailable");
        for direct in [reject, unset] {
            let request: SteerCommandRequest = read(&direct).unwrap();
            assert!(request.user_message_presentation.is_some());
        }
    }
}
