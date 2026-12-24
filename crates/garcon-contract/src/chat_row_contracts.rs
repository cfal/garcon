use garcon_js::trim;
use serde::{Deserialize, Deserializer, Serialize, de};
use serde_json::Value;

use crate::chat_id::ChatId;
use crate::cli_presentation::{
    CliBodyDisclosure, CliPresentation, CliRowFormat, deserialize_row_presentation,
};
use crate::command_request_validation::{
    CommandRequestValidationError, validate_chat_id, validate_content, validate_correlation_id,
};
use crate::js_safe_u64::JsSafeU64;

pub const CHAT_ROW_CONTENT_MAX_BYTES: usize = 64 * 1024;
pub const CHAT_ROW_TITLE_MAX_CODE_POINTS: usize = 120;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatRowTargetResponse {
    pub success: bool,
    pub chat_id: String,
    #[serde(deserialize_with = "nonempty_string")]
    pub transcript_view_id: String,
}

impl ChatRowTargetResponse {
    pub fn is_confirmation(&self) -> bool {
        self.success && !self.chat_id.is_empty()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AddChatRowRequest {
    pub client_request_id: String,
    pub client_message_id: String,
    pub chat_id: ChatId,
    pub transcript_view_id: String,
    pub presentation: CliPresentation,
    pub format: CliRowFormat,
    pub disclosure: CliBodyDisclosure,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub content: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AddChatRowResponse {
    pub success: bool,
    pub command_type: ChatRowCommandType,
    pub client_request_id: String,
    pub client_message_id: String,
    pub chat_id: String,
    pub transcript_view_id: String,
    #[serde(deserialize_with = "positive_ordinal")]
    pub ordinal: u64,
    #[serde(deserialize_with = "deserialize_row_presentation")]
    pub presentation: CliPresentation,
    pub format: CliRowFormat,
    pub disclosure: CliBodyDisclosure,
    pub status: AddChatRowStatus,
    #[serde(deserialize_with = "nonempty_string")]
    pub timestamp: String,
}

impl AddChatRowResponse {
    pub fn is_confirmation(&self) -> bool {
        self.success
            && !self.client_request_id.is_empty()
            && !self.client_message_id.is_empty()
            && !self.chat_id.is_empty()
            && !self.transcript_view_id.is_empty()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ChatRowCommandType {
    ChatRowAdd,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AddChatRowStatus {
    Appended,
    Duplicate,
}

pub fn parse_chat_row_content(value: &Value) -> Result<&str, CommandRequestValidationError> {
    validate_row_content(value.as_str())
}

fn validate_row_content(value: Option<&str>) -> Result<&str, CommandRequestValidationError> {
    let content = value
        .filter(|value| !trim(value).is_empty())
        .ok_or_else(|| CommandRequestValidationError::new("content is required"))?;
    if content.len() > CHAT_ROW_CONTENT_MAX_BYTES {
        return Err(CommandRequestValidationError::new(format!(
            "content must be at most {CHAT_ROW_CONTENT_MAX_BYTES} UTF-8 bytes"
        )));
    }
    Ok(content)
}

pub fn parse_chat_row_title(value: &Value) -> Result<Option<&str>, CommandRequestValidationError> {
    if value.is_null() {
        return Ok(None);
    }
    let text = value
        .as_str()
        .ok_or_else(|| CommandRequestValidationError::new("title must be a string"))?;
    validate_row_title(text).map(Some)
}

fn validate_row_title(text: &str) -> Result<&str, CommandRequestValidationError> {
    let title = trim(text);
    if title.is_empty() {
        return Err(CommandRequestValidationError::new(
            "title must not be empty",
        ));
    }
    if title
        .chars()
        .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
    {
        return Err(CommandRequestValidationError::new(
            "title must be a single line",
        ));
    }
    if title.chars().count() > CHAT_ROW_TITLE_MAX_CODE_POINTS {
        return Err(CommandRequestValidationError::new(format!(
            "title must be at most {CHAT_ROW_TITLE_MAX_CODE_POINTS} characters"
        )));
    }
    Ok(title)
}

#[derive(Deserialize)]
#[serde(transparent)]
struct Presentation(#[serde(deserialize_with = "deserialize_row_presentation")] CliPresentation);

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct RowInput {
    #[serde(deserialize_with = "read_field")]
    presentation: Option<Presentation>,
    #[serde(deserialize_with = "read_field")]
    format: Option<CliRowFormat>,
    #[serde(deserialize_with = "read_field")]
    disclosure: Option<CliBodyDisclosure>,
    #[serde(deserialize_with = "read_title")]
    title: Option<Result<String, CommandRequestValidationError>>,
    #[serde(deserialize_with = "read_field")]
    client_request_id: Option<String>,
    #[serde(deserialize_with = "read_field")]
    client_message_id: Option<String>,
    #[serde(deserialize_with = "read_field")]
    chat_id: Option<String>,
    #[serde(deserialize_with = "read_field")]
    transcript_view_id: Option<String>,
    #[serde(deserialize_with = "read_field")]
    content: Option<String>,
}

fn read_field<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    deserializer: D,
) -> Result<Option<T>, D::Error> {
    Ok(T::deserialize(deserializer).ok())
}

fn read_title<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Result<String, CommandRequestValidationError>>, D::Error> {
    Ok(Option::<String>::deserialize(deserializer)
        .map_err(|_| CommandRequestValidationError::new("title must be a string"))
        .transpose())
}

impl AddChatRowRequest {
    pub fn decode(value: &Value) -> Result<Self, CommandRequestValidationError> {
        use CommandRequestValidationError as Error;
        let input = crate::strict_json::decode::<RowInput>(value)
            .map_err(|_| Error::new("request body must be an object"))?;
        let presentation = input
            .presentation
            .ok_or_else(|| Error::new("presentation is invalid"))?
            .0;
        let format = input
            .format
            .ok_or_else(|| Error::new("format must be plain or markdown"))?;
        let disclosure = input
            .disclosure
            .ok_or_else(|| Error::new("disclosure must be expanded or collapsed"))?;
        let title = input
            .title
            .transpose()?
            .as_deref()
            .map(validate_row_title)
            .transpose()?
            .map(str::to_owned);
        let correlation = |raw: Option<String>, key| {
            validate_correlation_id(trim(validate_content(raw.as_deref(), key)?), key)
                .map(str::to_owned)
        };
        Ok(Self {
            client_request_id: correlation(input.client_request_id, "clientRequestId")?,
            client_message_id: correlation(input.client_message_id, "clientMessageId")?,
            chat_id: validate_chat_id(
                trim(validate_content(input.chat_id.as_deref(), "chatId")?),
                "chatId",
            )?,
            transcript_view_id: trim(validate_content(
                input.transcript_view_id.as_deref(),
                "transcriptViewId",
            )?)
            .to_owned(),
            presentation,
            format,
            disclosure,
            title,
            content: validate_row_content(input.content.as_deref())?.to_owned(),
        })
    }
}

fn nonempty_string<'de, D: Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    let text = String::deserialize(deserializer)?;
    if text.is_empty() {
        return Err(de::Error::custom("expected a nonempty string"));
    }
    Ok(text)
}

fn positive_ordinal<'de, D: Deserializer<'de>>(deserializer: D) -> Result<u64, D::Error> {
    let value = JsSafeU64::deserialize(deserializer)?.get();
    if value == 0 {
        return Err(de::Error::custom("expected a positive ordinal"));
    }
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn request() -> Value {
        json!({
            "clientRequestId":"request-1","clientMessageId":"message-1","chatId":"1787000000000000",
            "transcriptViewId":"view-1","presentation":{"style":"notice"},"format":"plain",
            "disclosure":"expanded","content":"  retained exactly\n"
        })
    }

    #[test]
    fn parses_every_chat_row_style_without_trimming_content() {
        let mut input = request();
        for presentation in [
            json!({"style":"notice"}),
            json!({"style":"info"}),
            json!({"style":"error"}),
            json!({"style":"custom","customStyle":{"lightAccent":"#7c3aed","darkAccent":"#c4b5fd"}}),
        ] {
            input["presentation"] = presentation;
            assert_eq!(json!(AddChatRowRequest::decode(&input).unwrap()), input);
        }
    }

    #[test]
    fn canonicalizes_optional_titles_without_changing_row_content() {
        let mut input = request();
        input["title"] = json!("  Release   validation  ");
        let parsed = AddChatRowRequest::decode(&input).unwrap();
        assert_eq!(parsed.title.as_deref(), Some("Release   validation"));
        assert_eq!(parsed.content, "  retained exactly\n");
        input["title"] = Value::Null;
        assert_eq!(json!(AddChatRowRequest::decode(&input).unwrap()), request());
        assert_eq!(
            parse_chat_row_title(&json!("Deployment")),
            Ok(Some("Deployment"))
        );
    }

    #[test]
    fn enforces_the_single_line_title_boundary_in_unicode_code_points() {
        let valid = "\u{1f680}".repeat(CHAT_ROW_TITLE_MAX_CODE_POINTS);
        assert_eq!(
            parse_chat_row_title(&json!(valid)),
            Ok(Some(valid.as_str()))
        );
        for too_long in ["x", "\u{1f680}"] {
            assert_eq!(
                parse_chat_row_title(&json!(too_long.repeat(121))),
                Err(CommandRequestValidationError::new(
                    "title must be at most 120 characters"
                ))
            );
        }
        assert_eq!(
            parse_chat_row_title(&json!(" \t ")),
            Err(CommandRequestValidationError::new(
                "title must not be empty"
            ))
        );
        for separator in ['\n', '\u{2028}', '\u{2029}', '\u{0085}'] {
            assert_eq!(
                parse_chat_row_title(&json!(format!("first{separator}second"))),
                Err(CommandRequestValidationError::new(
                    "title must be a single line"
                ))
            );
        }
        assert_eq!(
            parse_chat_row_title(&json!(42)),
            Err(CommandRequestValidationError::new("title must be a string"))
        );
        assert_eq!(
            parse_chat_row_title(&json!("\u{fffd}")),
            Ok(Some("\u{fffd}"))
        );
    }

    #[test]
    fn enforces_the_utf_8_content_boundary_and_well_formed_unicode() {
        let at_limit = "x".repeat(CHAT_ROW_CONTENT_MAX_BYTES);
        assert_eq!(
            parse_chat_row_content(&json!(at_limit)).unwrap().len(),
            CHAT_ROW_CONTENT_MAX_BYTES
        );
        for content in [
            "x".repeat(CHAT_ROW_CONTENT_MAX_BYTES + 1),
            "\u{e9}".repeat(CHAT_ROW_CONTENT_MAX_BYTES / 2 + 1),
        ] {
            assert_eq!(
                parse_chat_row_content(&json!(content)),
                Err(CommandRequestValidationError::new(
                    "content must be at most 65536 UTF-8 bytes"
                ))
            );
        }
        assert_eq!(
            parse_chat_row_content(&json!(" \n\t ")),
            Err(CommandRequestValidationError::new("content is required"))
        );
        assert_eq!(parse_chat_row_content(&json!("\u{fffd}")), Ok("\u{fffd}"));
    }

    #[test]
    fn rejects_invalid_presentations_and_formats_in_order() {
        let mut input = request();
        input["title"] = json!(42);
        input["disclosure"] = json!("hidden");
        input["format"] = json!("html");
        input["presentation"] = json!({"style":"custom"});
        for (key, valid, message) in [
            (
                "presentation",
                json!({"style":"notice"}),
                "presentation is invalid",
            ),
            ("format", json!("plain"), "format must be plain or markdown"),
            (
                "disclosure",
                json!("expanded"),
                "disclosure must be expanded or collapsed",
            ),
            ("title", Value::Null, "title must be a string"),
        ] {
            assert_eq!(
                AddChatRowRequest::decode(&input),
                Err(CommandRequestValidationError::new(message))
            );
            input[key] = valid;
        }
        assert!(AddChatRowRequest::decode(&input).is_ok());
    }

    #[test]
    fn parses_target_and_mutation_responses_strictly() {
        let mut target =
            json!({"success":true,"chatId":"1787000000000000","transcriptViewId":"view-1"});
        let decoded: ChatRowTargetResponse = serde_json::from_value(target.clone()).unwrap();
        assert_eq!(json!(decoded), target);
        target["transcriptViewId"] = json!("");
        assert!(serde_json::from_value::<ChatRowTargetResponse>(target).is_err());
        let response = json!({"success":true,"commandType":"chat-row-add","clientRequestId":"request-1",
            "clientMessageId":"message-1","chatId":"1787000000000000","transcriptViewId":"view-1",
            "ordinal":7,"presentation":{"style":"info"},"format":"markdown","disclosure":"collapsed",
            "status":"duplicate","timestamp":"2026-08-18T00:00:00.000Z"});
        let decoded: AddChatRowResponse = serde_json::from_value(response.clone()).unwrap();
        assert_eq!(json!(decoded), response);
        for (key, bad) in [
            ("ordinal", json!(0)),
            ("ordinal", json!(9_007_199_254_740_992_u64)),
            ("status", json!("accepted")),
            ("commandType", json!("agent-run")),
        ] {
            let mut invalid = response.clone();
            invalid[key] = bad;
            assert!(serde_json::from_value::<AddChatRowResponse>(invalid).is_err());
        }
    }
}
