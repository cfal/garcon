use garcon_js::{OptionalNullable, trim};
use serde::{Deserialize, Deserializer, de::Error as _};

use super::{AgentHandoffRequest, ValidationError};
use crate::{
    agent_integration::{AgentSettingsEnvelope, parse_agent_settings_envelope},
    async_user_questions::{AsyncQuestionReply, parse_async_question_reply},
    chat_execution_command_parsing::optional_agent_handoff_request,
    chat_modes::{
        DEFAULT_PERMISSION_MODE, DEFAULT_THINKING_MODE, PermissionMode, ThinkingMode,
        normalize_permission_mode, normalize_thinking_mode,
    },
    command_request_validation::TrimmedString,
    request_json::RequestJson,
    user_message_presentation::{UserMessagePresentation, parse_user_message_presentation},
    ws_requests::AgentCommandImage,
};

impl TryFrom<RequestJson> for AgentHandoffRequest {
    type Error = ValidationError;

    fn try_from(handoff: RequestJson) -> Result<Self, ValidationError> {
        optional_agent_handoff_request(Some(handoff.as_value()))?
            .ok_or_else(|| ValidationError::new("handoff is required"))
    }
}

pub(super) const NO_COMMAND_OR_IMAGES: &str = "command or images are required";

pub(super) fn require_command_or_images(
    command: &str,
    images: Option<&[AgentCommandImage]>,
) -> Result<(), ValidationError> {
    if trim(command).is_empty() && images.is_none_or(<[AgentCommandImage]>::is_empty) {
        Err(ValidationError::new(NO_COMMAND_OR_IMAGES))
    } else {
        Ok(())
    }
}

pub(super) fn agent_settings<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<AgentSettingsEnvelope>, D::Error> {
    Option::<RequestJson>::deserialize(deserializer)?
        .map(|settings| {
            parse_agent_settings_envelope(settings.as_value())
                .ok_or_else(|| D::Error::custom("expected agent settings"))
        })
        .transpose()
}

pub(super) fn nullable_trimmed<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<OptionalNullable<String>, D::Error> {
    Option::<TrimmedString>::deserialize(deserializer)
        .map(|text| OptionalNullable::from(text.map(TrimmedString::into_string)))
}

pub(super) fn presentation<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<UserMessagePresentation>, D::Error> {
    let presentation = RequestJson::deserialize(deserializer)?;
    parse_user_message_presentation(Some(presentation.as_value())).map_err(D::Error::custom)
}

pub(super) fn question_reply<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<AsyncQuestionReply>, D::Error> {
    let reply = RequestJson::deserialize(deserializer)?;
    parse_async_question_reply(Some(reply.as_value()))
        .map_err(|_| D::Error::custom("Invalid async question reply"))
}

pub(super) fn normalized_permission_mode<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<PermissionMode>, D::Error> {
    let mode = RequestJson::deserialize(deserializer)?;
    Ok(Some(normalize_permission_mode(
        mode.as_value(),
        DEFAULT_PERMISSION_MODE,
    )))
}

pub(super) fn normalized_thinking_mode<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<ThinkingMode>, D::Error> {
    let mode = RequestJson::deserialize(deserializer)?;
    Ok(Some(normalize_thinking_mode(
        mode.as_value(),
        DEFAULT_THINKING_MODE,
    )))
}
