pub fn cli_presentation(
    value: &serde_json::Value,
) -> Option<&serde_json::Map<String, serde_json::Value>> {
    let fields = value.as_object()?;
    (value["replyFrom"].is_null() || value["style"].is_string()).then_some(fields)
}

use garcon_js::array_index;
use serde::{Serialize, Serializer};
use serde_json::{Map, Value};

use crate::chat_id::{ChatId, parse_chat_id};
use crate::chat_row_contracts::parse_chat_row_title;
use crate::cli_presentation::{
    CliBodyDisclosure, CliPresentation, is_cli_body_disclosure, is_cli_presentation,
};
use crate::command_request_validation::CommandRequestValidationError;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UserMessagePresentation {
    Styled {
        presentation: CliPresentation,
        title: Option<String>,
        collapsed: bool,
    },
    Collapsed,
    ReplyFrom {
        from_chat_id: ChatId,
        presentation: Option<CliPresentation>,
        title: Option<String>,
        collapsed: bool,
    },
}

impl crate::chat_types::UserMessage {
    fn reply_sender(&self) -> Option<&ChatId> {
        match &self.presentation {
            Some(UserMessagePresentation::ReplyFrom { from_chat_id, .. }) => Some(from_chat_id),
            _ => None,
        }
    }

    pub fn attributed_content(&self) -> std::borrow::Cow<'_, str> {
        match self.reply_sender() {
            Some(id) => format!("Message from chat {id}:\n{}", self.display_content()).into(),
            None => self.content.as_str().into(),
        }
    }

    pub fn display_content(&self) -> std::borrow::Cow<'_, str> {
        match self.reply_sender() {
            Some(id) => crate::garcon_commands::strip_reply_parent_prefix(&self.content, id),
            None => self.content.as_str().into(),
        }
    }
}

impl UserMessagePresentation {
    pub fn from_chat(id: ChatId, style: Option<Self>) -> Self {
        let (presentation, title, collapsed) = match style {
            Some(Self::Styled {
                presentation,
                title,
                collapsed,
            }) => (Some(presentation), title, collapsed),
            Some(Self::Collapsed) => (None, None, true),
            _ => (None, None, false),
        };
        Self::ReplyFrom {
            from_chat_id: id,
            presentation,
            title,
            collapsed,
        }
    }
}

impl Serialize for UserMessagePresentation {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct WirePresentation<'a> {
            origin: &'static str,
            #[serde(flatten)]
            presentation: Option<&'a CliPresentation>,
            #[serde(skip_serializing_if = "Option::is_none")]
            title: Option<&'a str>,
            #[serde(skip_serializing_if = "Option::is_none")]
            disclosure: Option<CliBodyDisclosure>,
            #[serde(rename = "replyFrom", skip_serializing_if = "Option::is_none")]
            reply_from: Option<&'a ChatId>,
        }
        let (presentation, title, collapsed, reply_from) = match self {
            Self::Styled {
                presentation,
                title,
                collapsed,
            } => (Some(presentation), title.as_deref(), *collapsed, None),
            Self::Collapsed => (None, None, true, None),
            Self::ReplyFrom {
                from_chat_id,
                presentation,
                title,
                collapsed,
            } => (
                presentation.as_ref(),
                title.as_deref(),
                *collapsed,
                Some(from_chat_id),
            ),
        };
        WirePresentation {
            origin: "cli",
            presentation,
            title,
            disclosure: collapsed.then_some(CliBodyDisclosure::Collapsed),
            reply_from,
        }
        .serialize(serializer)
    }
}

#[derive(Debug, thiserror::Error)]
pub enum UserMessagePresentationError {
    #[error("user message presentation must be an object")]
    NotObject,
    #[error("user message presentation contains unsupported field: {0}")]
    UnsupportedField(String),
    #[error("user message presentation origin must be cli")]
    Origin,
    #[error("user message presentation disclosure is invalid")]
    Disclosure,
    #[error("styleless user message presentation must be collapsed")]
    ExpandedStyleless,
    #[error("styleless user message presentation cannot carry a title or custom style")]
    StyledFieldsWithoutStyle,
    #[error("user message presentation is invalid")]
    Style,
    #[error("user message presentation replyFrom is invalid")]
    ReplyFrom,
    #[error(transparent)]
    Title(#[from] CommandRequestValidationError),
}

impl UserMessagePresentationError {
    pub fn name(&self) -> &'static str {
        match self {
            Self::Title(_) => "CommandRequestValidationError",
            _ => "TypeError",
        }
    }
}

pub fn parse_user_message_presentation(
    value: Option<&Value>,
) -> Result<Option<UserMessagePresentation>, UserMessagePresentationError> {
    parse(value, false)
}

pub fn parse_stored_user_message_presentation(
    value: Option<&Value>,
) -> Result<Option<UserMessagePresentation>, UserMessagePresentationError> {
    parse(value, true)
}

fn parse(
    value: Option<&Value>,
    allow_reply_from: bool,
) -> Result<Option<UserMessagePresentation>, UserMessagePresentationError> {
    use UserMessagePresentationError as Error;
    let Some(value) = value else { return Ok(None) };
    let body = value.as_object().ok_or(Error::NotObject)?;
    if let Some(key) = body
        .keys()
        .filter(|key| {
            !matches!(
                key.as_str(),
                "origin" | "style" | "customStyle" | "title" | "disclosure"
            ) && !(allow_reply_from && key.as_str() == "replyFrom")
        })
        .min_by_key(|key| array_index(key).unwrap_or(u64::MAX))
    {
        return Err(Error::UnsupportedField(key.clone()));
    }
    if value["origin"] != "cli" {
        return Err(Error::Origin);
    }
    let disclosure = body
        .get("disclosure")
        .map(|value| is_cli_body_disclosure(value).ok_or(Error::Disclosure))
        .transpose()?;
    let title = parse_chat_row_title(&value["title"])?;
    let collapsed = disclosure == Some(CliBodyDisclosure::Collapsed);
    let reply_from = body
        .get("replyFrom")
        .map(|value| parse_chat_id(value).map_err(|_| Error::ReplyFrom))
        .transpose()?;
    let Some(style) = body.get("style") else {
        if body.contains_key("customStyle") || title.is_some() {
            return Err(Error::StyledFieldsWithoutStyle);
        }
        if let Some(from_chat_id) = reply_from {
            return Ok(Some(UserMessagePresentation::ReplyFrom {
                from_chat_id,
                presentation: None,
                title: None,
                collapsed,
            }));
        }
        if !collapsed {
            return Err(Error::ExpandedStyleless);
        }
        return Ok(Some(UserMessagePresentation::Collapsed));
    };
    let mut presentation = Map::new();
    presentation.insert("style".into(), style.clone());
    if let Some(custom) = body.get("customStyle") {
        presentation.insert("customStyle".into(), custom.clone());
    }
    let presentation = is_cli_presentation(&Value::Object(presentation)).ok_or(Error::Style)?;
    if let Some(from_chat_id) = reply_from {
        return Ok(Some(UserMessagePresentation::ReplyFrom {
            from_chat_id,
            presentation: Some(presentation),
            title: title.map(str::to_owned),
            collapsed,
        }));
    }
    Ok(Some(UserMessagePresentation::Styled {
        presentation,
        title: title.map(str::to_owned),
        collapsed,
    }))
}
#[cfg(test)]
mod tests {
    use super::{UserMessagePresentationError, parse_user_message_presentation};
    use crate::{chat_types::parse_chat_message, chat_view::parse_transcript_message};
    use serde_json::json;

    #[test]
    fn round_trips_presentation_as_a_first_class_user_message_field() {
        for (content, presentation) in [
            (
                "Body only",
                json!({"origin": "cli", "style": "error", "title": "Blocker"}),
            ),
            (
                "Collapsed body",
                json!({"origin": "cli", "disclosure": "collapsed"}),
            ),
            (
                "<garcon-message from=\"1787974832309199\" name=\"Audit &amp; notes\">\nBody\n</garcon-message>",
                json!({"origin": "cli", "replyFrom": "1787974832309199"}),
            ),
            (
                "Reply from child chat 1787974832309199:\nBody",
                json!({"origin": "cli", "replyFrom": "1787974832309199"}),
            ),
            (
                "Reply from child chat 1787974832309199:\nStyled body",
                json!({"origin": "cli", "style": "notice", "title": "Reply", "replyFrom": "1787974832309199"}),
            ),
        ] {
            let message = json!({"type": "user-message", "timestamp": "2026-08-22T00:00:00.000Z", "content": content, "presentation": presentation});
            assert_eq!(json!(parse_chat_message(&message).unwrap()), message);
        }
    }

    #[test]
    fn refuses_reply_from_in_external_presentation() {
        let value = json!({"origin": "cli", "replyFrom": "1787974832309199"});
        assert!(matches!(
            parse_user_message_presentation(Some(&value)),
            Err(UserMessagePresentationError::UnsupportedField(key)) if key == "replyFrom"
        ));
    }

    #[test]
    fn degrades_malformed_serialized_presentation_without_throwing() {
        let expected = json!({"type": "user-message", "timestamp": "2026-08-22T00:00:00.000Z", "content": "Body only"});
        let mut input = expected.clone();
        input["presentation"] =
            json!({"origin": "cli", "style": "notice", "title": "invalid\ntitle"});
        assert_eq!(json!(parse_chat_message(&input).unwrap()), expected);
        let item = parse_transcript_message(&json!({"ordinal": 1, "message": input}))
            .unwrap()
            .unwrap();
        assert_eq!(json!(item.message), expected);
    }
}
