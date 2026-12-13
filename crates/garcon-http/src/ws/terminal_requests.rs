use garcon_contract::terminal::{
    TERMINAL_MAX_INPUT_BYTES, TerminalAttachIntent, TerminalErrorCode, TerminalStreamClientMessage,
    TerminalStreamClientPayload,
};
use garcon_js::{Number, is_integer, trim};
use serde::{Deserialize, Deserializer, de::DeserializeOwned, de::Error as _};
use serde_json::Value;

use crate::json_route::{InvalidRequestBody, deserialize_request};

const TERMINAL_IDENTIFIER_MAX_BYTES: usize = 256;

pub(super) fn read_browser_terminal_message(
    raw: &Value,
) -> Result<Option<TerminalStreamClientMessage>, InvalidRequestBody> {
    use TerminalStreamClientPayload::*;
    let (payload, attachment_id) = match raw.get("type").and_then(Value::as_str) {
        Some("terminal-input") => {
            let body: InputBody = read_body(raw)?;
            (
                TerminalInput {
                    terminal_id: body.terminal_id.0,
                    data: body.data,
                },
                body.attachment_id,
            )
        }
        Some("terminal-attach") => {
            let body: AttachBody = read_body(raw)?;
            (
                TerminalAttach {
                    terminal_id: body.terminal_id.0,
                    client_id: body.client_id,
                    after_sequence: body.after_sequence,
                    intent: body.intent,
                    attachment_epoch: body.attachment_epoch,
                },
                body.attachment_id,
            )
        }
        Some("terminal-resize") => {
            let body: ResizeBody = read_body(raw)?;
            (
                TerminalResize {
                    terminal_id: body.terminal_id.0,
                    cols: body.cols,
                    rows: body.rows,
                },
                body.attachment_id,
            )
        }
        Some("terminal-detach") => {
            let body: DetachBody = read_body(raw)?;
            (
                TerminalDetach {
                    terminal_id: body.terminal_id.0,
                },
                body.attachment_id,
            )
        }
        _ => return Ok(None),
    };
    Ok(Some(TerminalStreamClientMessage {
        payload,
        attachment_id: attachment_id.map(|id| id.0),
    }))
}

fn read_body<T: DeserializeOwned>(raw: &Value) -> Result<T, InvalidRequestBody> {
    deserialize_request(raw, TerminalErrorCode::TERMINAL_VALIDATION.as_str())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct InputBody {
    terminal_id: TerminalIdentifier,
    #[serde(default, deserialize_with = "present_identifier")]
    attachment_id: Option<TerminalIdentifier>,
    #[serde(deserialize_with = "input_data")]
    data: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AttachBody {
    terminal_id: TerminalIdentifier,
    #[serde(default, deserialize_with = "present_identifier")]
    attachment_id: Option<TerminalIdentifier>,
    #[serde(deserialize_with = "client_id")]
    client_id: String,
    #[serde(deserialize_with = "sequence")]
    after_sequence: Number,
    intent: TerminalAttachIntent,
    #[serde(default, deserialize_with = "attachment_epoch")]
    attachment_epoch: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ResizeBody {
    terminal_id: TerminalIdentifier,
    #[serde(default, deserialize_with = "present_identifier")]
    attachment_id: Option<TerminalIdentifier>,
    #[serde(deserialize_with = "dimension")]
    cols: Number,
    #[serde(deserialize_with = "dimension")]
    rows: Number,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DetachBody {
    terminal_id: TerminalIdentifier,
    #[serde(default, deserialize_with = "present_identifier")]
    attachment_id: Option<TerminalIdentifier>,
}

struct TerminalIdentifier(String);

impl<'de> Deserialize<'de> for TerminalIdentifier {
    fn deserialize<D: Deserializer<'de>>(input: D) -> Result<Self, D::Error> {
        let value = <&str>::deserialize(input)?;
        if value.len() > TERMINAL_IDENTIFIER_MAX_BYTES || trim(value).is_empty() {
            return Err(D::Error::custom(
                "expected a non-blank terminal identifier of at most 256 bytes",
            ));
        }
        Ok(Self(value.to_owned()))
    }
}

fn present_identifier<'de, D: Deserializer<'de>>(
    input: D,
) -> Result<Option<TerminalIdentifier>, D::Error> {
    TerminalIdentifier::deserialize(input).map(Some)
}

fn attachment_epoch<'de, D: Deserializer<'de>>(input: D) -> Result<Option<String>, D::Error> {
    Option::<TerminalIdentifier>::deserialize(input)
        .map(|epoch| Some(epoch.map_or_else(String::new, |id| id.0)))
}

fn input_data<'de, D: Deserializer<'de>>(input: D) -> Result<String, D::Error> {
    let value = <&str>::deserialize(input)?;
    if value.len() > TERMINAL_MAX_INPUT_BYTES {
        return Err(D::Error::custom("terminal input exceeds its byte limit"));
    }
    Ok(value.to_owned())
}

fn client_id<'de, D: Deserializer<'de>>(input: D) -> Result<String, D::Error> {
    let value = <&str>::deserialize(input)?;
    if trim(value).is_empty() {
        return Err(D::Error::custom("expected a non-blank client identifier"));
    }
    Ok(value.to_owned())
}

fn sequence<'de, D: Deserializer<'de>>(input: D) -> Result<Number, D::Error> {
    integer_at_least(input, 0.0)
}

fn dimension<'de, D: Deserializer<'de>>(input: D) -> Result<Number, D::Error> {
    integer_at_least(input, 1.0)
}

fn integer_at_least<'de, D: Deserializer<'de>>(input: D, minimum: f64) -> Result<Number, D::Error> {
    let value = f64::deserialize(input)?;
    if !is_integer(value) || value < minimum {
        return Err(D::Error::custom(format_args!(
            "expected an integer of at least {minimum}"
        )));
    }
    Ok(Number(value))
}
