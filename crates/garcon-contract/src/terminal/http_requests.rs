use serde::{Deserialize, Deserializer};

use super::{
    TERMINAL_ID_MAX_BYTES, TERMINAL_REQUEST_ID_MAX_BYTES, TerminalCreateRequest,
    TerminalRenameRequest, TerminalTerminateRequest, Title, executor_id, normalize_terminal_title,
    trim,
};

#[derive(Debug, thiserror::Error)]
#[error("{0}")]
struct InvalidField(&'static str);

fn required_text(
    text: String,
    max_bytes: usize,
    message: &'static str,
) -> Result<String, InvalidField> {
    if trim(&text).is_empty() || text.len() > max_bytes {
        Err(InvalidField(message))
    } else {
        Ok(text)
    }
}

#[derive(Deserialize)]
#[serde(try_from = "String")]
struct RequestId(String);

impl TryFrom<String> for RequestId {
    type Error = InvalidField;

    fn try_from(text: String) -> Result<Self, Self::Error> {
        required_text(
            text,
            TERMINAL_REQUEST_ID_MAX_BYTES,
            "invalid terminal request identifier",
        )
        .map(Self)
    }
}

#[derive(Deserialize)]
#[serde(try_from = "String")]
struct TerminalId(String);

impl TryFrom<String> for TerminalId {
    type Error = InvalidField;

    fn try_from(text: String) -> Result<Self, Self::Error> {
        required_text(text, TERMINAL_ID_MAX_BYTES, "invalid terminal identifier").map(Self)
    }
}

#[derive(Deserialize)]
#[serde(try_from = "String")]
struct ExecutorId(String);

impl TryFrom<String> for ExecutorId {
    type Error = InvalidField;

    fn try_from(text: String) -> Result<Self, Self::Error> {
        executor_id(&serde_json::Value::String(text))
            .map(|id| Self(id.to_owned()))
            .ok_or(InvalidField("invalid executor identifier"))
    }
}

#[derive(Deserialize)]
#[serde(try_from = "String")]
struct TerminalTitle(Option<String>);

impl TryFrom<String> for TerminalTitle {
    type Error = InvalidField;

    fn try_from(text: String) -> Result<Self, Self::Error> {
        match normalize_terminal_title(&serde_json::Value::String(text)) {
            Title::Invalid => Err(InvalidField("invalid terminal title")),
            Title::Cleared => Ok(Self(None)),
            Title::Text(title) => Ok(Self(Some(title.to_owned()))),
        }
    }
}

fn when_present<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    deserializer: D,
) -> Result<Option<T>, D::Error> {
    T::deserialize(deserializer).map(Some)
}

#[derive(Deserialize)]
#[serde(from = "CreateBody")]
pub struct TerminalCreateHttpRequest(pub TerminalCreateRequest);

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CreateBody {
    request_id: RequestId,
    #[serde(default, deserialize_with = "when_present")]
    executor_id: Option<ExecutorId>,
    #[serde(default, deserialize_with = "when_present")]
    expected_terminal_runtime_id: Option<TerminalId>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    requested_initial_working_directory: Option<String>,
}

impl From<CreateBody> for TerminalCreateHttpRequest {
    fn from(body: CreateBody) -> Self {
        Self(TerminalCreateRequest {
            request_id: body.request_id.0,
            executor_id: body.executor_id.map(|id| id.0),
            expected_terminal_runtime_id: body.expected_terminal_runtime_id.map(|id| id.0),
            requested_initial_working_directory: body.requested_initial_working_directory,
        })
    }
}

#[derive(Deserialize)]
#[serde(from = "TerminateBody")]
pub struct TerminalTerminateHttpRequest(pub TerminalTerminateRequest);

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct TerminateBody {
    terminal_id: TerminalId,
    request_id: RequestId,
}

impl From<TerminateBody> for TerminalTerminateHttpRequest {
    fn from(body: TerminateBody) -> Self {
        Self(TerminalTerminateRequest {
            terminal_id: body.terminal_id.0,
            request_id: body.request_id.0,
        })
    }
}

#[derive(Deserialize)]
#[serde(from = "RenameBody")]
pub struct TerminalRenameHttpRequest(pub TerminalRenameRequest);

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RenameBody {
    terminal_id: TerminalId,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    title: Option<TerminalTitle>,
}

impl From<RenameBody> for TerminalRenameHttpRequest {
    fn from(body: RenameBody) -> Self {
        Self(TerminalRenameRequest {
            terminal_id: body.terminal_id.0,
            title: body.title.and_then(|title| title.0),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strict_json::decode;
    use serde_json::{Value, to_value};

    #[test]
    fn serialized_terminal_requests_preserve_required_nullable_fields() {
        let create = TerminalCreateRequest {
            request_id: "request-1".into(),
            executor_id: None,
            expected_terminal_runtime_id: None,
            requested_initial_working_directory: None,
        };
        let body = to_value(&create).unwrap();
        assert_eq!(
            body.get("requestedInitialWorkingDirectory"),
            Some(&Value::Null)
        );
        assert!(!body.as_object().unwrap().contains_key("executorId"));
        assert!(
            !body
                .as_object()
                .unwrap()
                .contains_key("expectedTerminalRuntimeId")
        );
        assert_eq!(
            decode::<TerminalCreateHttpRequest>(&body).unwrap().0,
            create
        );

        let rename = TerminalRenameRequest {
            terminal_id: "terminal-1".into(),
            title: None,
        };
        let body = to_value(&rename).unwrap();
        assert_eq!(body.get("title"), Some(&Value::Null));
        assert_eq!(
            decode::<TerminalRenameHttpRequest>(&body).unwrap().0,
            rename
        );

        let terminate = TerminalTerminateRequest {
            terminal_id: "terminal-1".into(),
            request_id: "request-2".into(),
        };
        let body = to_value(&terminate).unwrap();
        assert_eq!(
            decode::<TerminalTerminateHttpRequest>(&body).unwrap().0,
            terminate
        );
    }
}
