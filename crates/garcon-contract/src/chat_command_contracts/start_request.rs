use garcon_js::{OptionalNullable, trim};
use serde::{
    Deserialize, Deserializer,
    de::{Error as _, MapAccess, Visitor, value::MapAccessDeserializer},
};
use serde_json::Value;

use super::{
    ClientChatStartOrigin, CommandRoutingOverrides, StartChatCommandRequest, ValidationError,
    optional_images, optional_ordered_preamble_ids,
    request_fields::{
        normalized_permission_mode, normalized_thinking_mode, require_command_or_images,
    },
};
use crate::{
    chat_execution_command_parsing::{optional_api_protocol, required_agent_settings},
    chat_id::ChatId,
    chat_input_command_parsing::{
        QUESTION_REPLY_REQUIRES_DIRECT_ADMISSION, parse_command_user_message_presentation,
    },
    chat_modes::{DEFAULT_PERMISSION_MODE, DEFAULT_THINKING_MODE, PermissionMode, ThinkingMode},
    command_request_validation::{
        Present, REQUEST_OBJECT_REQUIRED, present, validate_chat_id, validate_content,
        validate_correlation_id,
    },
    executors::is_executor_id_text,
    request_json::RequestJson,
    script_permissions::ScriptPermissions,
    tags::normalize_tags,
};

#[derive(Default)]
struct StartText(Option<String>);

impl<'de> Deserialize<'de> for StartText {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        match RequestJson::deserialize(deserializer)?.into_value() {
            Value::String(text) => Ok(Self(Some(text))),
            other => {
                garcon_js::json::drop_value(other);
                Ok(Self(None))
            }
        }
    }
}

impl StartText {
    fn required(&self, field: &str) -> Result<&str, ValidationError> {
        validate_content(self.0.as_deref(), field).map(trim)
    }

    fn correlation(&self, field: &str) -> Result<String, ValidationError> {
        validate_correlation_id(self.required(field)?, field).map(str::to_owned)
    }

    fn chat_id(&self, field: &str) -> Result<ChatId, ValidationError> {
        validate_chat_id(self.required(field)?, field)
    }
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct StartChatBody {
    #[serde(deserialize_with = "present")]
    question_reply: Option<Present>,
    executor_id: OptionalNullable<StartText>,
    #[serde(deserialize_with = "present")]
    options: Option<Present>,
    #[serde(deserialize_with = "present")]
    parent_chat: Option<Present>,
    #[serde(deserialize_with = "present")]
    lineage: Option<Present>,
    origin: StartText,
    client_request_id: StartText,
    client_message_id: StartText,
    chat_id: StartText,
    parent_chat_id: Option<StartText>,
    agent_id: StartText,
    images: Option<RequestJson>,
    command: StartText,
    agent_settings: Option<RequestJson>,
    #[serde(deserialize_with = "present")]
    user_message_presentation: Option<RequestJson>,
    #[serde(deserialize_with = "present")]
    ordered_preamble_ids: Option<RequestJson>,
    project_path: StartText,
    model: StartText,
    api_provider_id: OptionalNullable<StartText>,
    model_endpoint_id: OptionalNullable<StartText>,
    #[serde(deserialize_with = "present")]
    model_protocol: Option<RequestJson>,
    #[serde(deserialize_with = "normalized_permission_mode")]
    permission_mode: Option<PermissionMode>,
    #[serde(deserialize_with = "normalized_thinking_mode")]
    thinking_mode: Option<ThinkingMode>,
    #[serde(default, deserialize_with = "present")]
    chat_script_permissions: Option<ScriptPermissions>,
    tags: Option<RequestJson>,
}

fn routing_id(
    value: &OptionalNullable<StartText>,
    field: &str,
) -> Result<OptionalNullable<String>, ValidationError> {
    match value.as_option() {
        None if value.is_absent() => Ok(OptionalNullable::ABSENT),
        None => Ok(OptionalNullable::NULL),
        Some(text) => text
            .0
            .as_deref()
            .map(|s| OptionalNullable::some(trim(s).to_owned()))
            .ok_or_else(|| ValidationError::new(format!("{field} must be a string or null"))),
    }
}

struct StartObject;

impl<'de> Visitor<'de> for StartObject {
    type Value = Result<StartChatCommandRequest, ValidationError>;

    fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("a chat start request object")
    }

    fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
        let body = StartChatBody::deserialize(MapAccessDeserializer::new(map));
        Ok(body
            .map_err(|error| ValidationError::new(error.to_string()))
            .and_then(StartChatCommandRequest::try_from))
    }
}

impl<'de> Deserialize<'de> for StartChatCommandRequest {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer
            .deserialize_map(StartObject)
            .map_err(|_| D::Error::custom(REQUEST_OBJECT_REQUIRED))?
            .map_err(D::Error::custom)
    }
}

impl StartChatBody {
    pub fn into_browser_parts(
        mut self,
    ) -> Result<(StartChatCommandRequest, Option<ScriptPermissions>), ValidationError> {
        let chat_script_permissions = self.chat_script_permissions.take();
        let request = self.try_into()?;
        Ok((request, chat_script_permissions))
    }
}

impl TryFrom<StartChatBody> for StartChatCommandRequest {
    type Error = ValidationError;

    fn try_from(body: StartChatBody) -> Result<Self, ValidationError> {
        if body.chat_script_permissions.is_some() {
            return Err(ValidationError::new(
                "chatScriptPermissions requires a browser start",
            ));
        }
        if body.question_reply.is_some() {
            return Err(ValidationError::new(
                QUESTION_REPLY_REQUIRES_DIRECT_ADMISSION,
            ));
        }
        let executor_id = match body.executor_id.as_option() {
            None if body.executor_id.is_absent() => OptionalNullable::ABSENT,
            None => OptionalNullable::NULL,
            Some(StartText(Some(id))) if is_executor_id_text(id) => {
                OptionalNullable::some(id.clone())
            }
            _ => return Err(ValidationError::new("executorId is invalid")),
        };
        if body.options.is_some() {
            return Err(ValidationError::new("options is not supported"));
        }
        if body.parent_chat.is_some() || body.lineage.is_some() {
            return Err(ValidationError::new(
                "Storage relationships are not supported; use parentChatId",
            ));
        }
        let origin = match body.origin.0.as_deref() {
            Some("interactive") => ClientChatStartOrigin::Interactive,
            Some("cli") => ClientChatStartOrigin::Cli,
            _ => return Err(ValidationError::new("origin must be interactive or cli")),
        };
        let client_request_id = body.client_request_id.correlation("clientRequestId")?;
        let client_message_id = body.client_message_id.correlation("clientMessageId")?;
        let chat_id = body.chat_id.chat_id("chatId")?;
        let parent_chat_id = body
            .parent_chat_id
            .map(|id| id.chat_id("parentChatId"))
            .transpose()?;
        let agent_id = body.agent_id.required("agentId")?.to_owned();
        let images = optional_images(body.images.as_ref().map(RequestJson::as_value))?;
        let command = body.command.0.unwrap_or_default();
        require_command_or_images(&command, images.as_deref())?;
        let agent_settings = required_agent_settings(
            body.agent_settings
                .as_ref()
                .map_or(&Value::Null, RequestJson::as_value),
            "agentSettings",
        )?;
        let user_message_presentation = parse_command_user_message_presentation(
            body.user_message_presentation
                .as_ref()
                .map(RequestJson::as_value),
        )?;
        let ordered_preamble_ids = optional_ordered_preamble_ids(
            body.ordered_preamble_ids
                .as_ref()
                .map(RequestJson::as_value),
        )?;
        if agent_settings.owner_id != agent_id {
            return Err(ValidationError::new(
                "agentSettings must be owned by agentId",
            ));
        }
        Ok(Self {
            origin,
            client_request_id,
            client_message_id,
            chat_id,
            parent_chat_id,
            agent_id,
            project_path: validate_content(body.project_path.0.as_deref(), "projectPath")?
                .to_owned(),
            executor_id,
            model: body.model.required("model")?.to_owned(),
            routing: CommandRoutingOverrides {
                api_provider_id: routing_id(&body.api_provider_id, "apiProviderId")?,
                model_endpoint_id: routing_id(&body.model_endpoint_id, "modelEndpointId")?,
                model_protocol: optional_api_protocol(
                    body.model_protocol.as_ref().map(RequestJson::as_value),
                )?,
            },
            permission_mode: body.permission_mode.unwrap_or(DEFAULT_PERMISSION_MODE),
            thinking_mode: body.thinking_mode.unwrap_or(DEFAULT_THINKING_MODE),
            agent_settings,
            command,
            images,
            tags: normalize_tags(
                body.tags
                    .as_ref()
                    .and_then(|tags| tags.as_value().as_array())
                    .map_or(&[], Vec::as_slice),
            ),
            user_message_presentation,
            ordered_preamble_ids,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strict_json::decode;
    use serde_json::json;

    #[test]
    fn non_object_starts_have_the_canonical_refusal() {
        for body in [
            Value::Null,
            json!(false),
            json!(5),
            json!("start"),
            json!([]),
            json!([{}]),
        ] {
            let error = decode::<StartChatCommandRequest>(&body).unwrap_err();
            assert_eq!(
                error.to_string().as_bytes(),
                b"request body must be an object",
                "{body}"
            );
        }
    }

    fn start() -> Value {
        json!({
            "origin":"cli","clientRequestId":" request ","clientMessageId":" message ",
            "chatId":"1783725900000000","agentId":"codex","projectPath":" /work ",
            "model":"fixture","agentSettings":{"ownerId":"codex","schemaVersion":1,"values":{}},
            "command":"hello"
        })
    }

    #[test]
    fn preserves_absent_null_and_trimmed_empty_start_overrides() {
        for field in ["apiProviderId", "modelEndpointId"] {
            let mut input = start();
            let wire = |body: &Value| json!(decode::<StartChatCommandRequest>(body).unwrap());
            assert!(wire(&input).get(field).is_none());
            for (raw, expected) in [
                (Value::Null, Value::Null),
                (json!("  "), json!("")),
                (json!(" item "), json!("item")),
            ] {
                input[field] = raw;
                assert_eq!(wire(&input).get(field), Some(&expected));
            }
            input[field] = json!(5);
            assert_eq!(
                decode::<StartChatCommandRequest>(&input)
                    .unwrap_err()
                    .to_string(),
                format!("{field} must be a string or null")
            );
        }
    }

    #[test]
    fn image_only_starts_treat_non_string_commands_as_empty() {
        let mut input = start();
        for value in [Value::Null, json!(5), json!(false), json!({}), json!([])] {
            input["command"] = value;
            input["images"] = json!([]);
            assert_eq!(
                decode::<StartChatCommandRequest>(&input)
                    .unwrap_err()
                    .to_string(),
                "command or images are required"
            );
            input["images"] = json!([{"data":"data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+/f1sAAAAASUVORK5CYII="}]);
            let accepted = decode::<StartChatCommandRequest>(&input).unwrap();
            assert_eq!(accepted.command, "");
            assert_eq!(json!(accepted.images), input["images"]);
        }
    }

    #[test]
    fn browser_starts_alone_accept_chat_script_permissions() {
        let mut input = start();
        input["origin"] = json!("interactive");
        input["chatScriptPermissions"] = json!({"mode":"off"});
        let (request, permissions) = decode::<StartChatBody>(&input)
            .unwrap()
            .into_browser_parts()
            .unwrap();
        assert_eq!(request.origin, ClientChatStartOrigin::Interactive);
        assert_eq!(permissions, Some(ScriptPermissions::OFF));
        assert_eq!(
            decode::<StartChatCommandRequest>(&input)
                .unwrap_err()
                .to_string(),
            "chatScriptPermissions requires a browser start"
        );
        input["chatScriptPermissions"] = Value::Null;
        assert!(decode::<StartChatBody>(&input).is_err());
        let mut omitted = start();
        omitted["origin"] = json!("interactive");
        let (_, permissions) = decode::<StartChatBody>(&omitted)
            .unwrap()
            .into_browser_parts()
            .unwrap();
        assert_eq!(permissions, None);
    }
}
