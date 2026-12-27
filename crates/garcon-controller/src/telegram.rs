use std::{error::Error, future::Future, pin::Pin, rc::Rc, time::Duration};

use async_trait::async_trait;
use garcon_base::{
    errors::{ErrorInput, NamedError, js_string, timeout_error},
    log::{Logger, create_logger},
};
use garcon_http::routes::telegram::TelegramDelivery;
use garcon_js::{
    Number, is_safe_integer,
    json::{as_number, is_truthy},
    trim, trim_start,
};
use garcon_outbound::provider_http::{self, Method};
use garcon_stores::telegram_settings_store::{
    TelegramBotIdentity, TelegramDeliveryTarget, TelegramLinkResolution as StoredLinkResolution,
    TelegramPendingRecipientLink, TelegramResolvedRecipient as StoredRecipient,
    TelegramTokenSource,
};
use serde::Serialize;
use serde_json::Value;
use tokio::time::Instant;

const TELEGRAM_API: &str = "https://api.telegram.org";
const SHORT_TIMEOUT: Duration = Duration::from_secs(10);

type Result<T> = std::result::Result<T, Box<dyn Error>>;
type ReplyBody = Pin<Box<dyn Future<Output = Result<String>>>>;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TelegramResolvedRecipient {
    pub chat_id: String,
    pub username: Option<String>,
    pub display_name: Option<String>,
    pub next_offset: Option<Number>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TelegramLinkResolution {
    pub recipient: Option<TelegramResolvedRecipient>,
    pub next_offset: Option<Number>,
}

impl From<TelegramLinkResolution> for StoredLinkResolution {
    fn from(resolution: TelegramLinkResolution) -> Self {
        Self {
            recipient: resolution.recipient.map(|recipient| StoredRecipient {
                chat_id: recipient.chat_id,
                username: recipient.username,
                display_name: recipient.display_name,
            }),
            next_offset: resolution.next_offset,
        }
    }
}

struct Reply {
    status: u16,
    body: ReplyBody,
}

impl Reply {
    fn ok(&self) -> bool {
        (200..300).contains(&self.status)
    }
}

#[async_trait(?Send)]
trait Transport {
    async fn post(&self, url: String, body: Vec<u8>, deadline: Option<Instant>) -> Result<Reply>;
}

struct Http;

#[async_trait(?Send)]
impl Transport for Http {
    async fn post(&self, url: String, body: Vec<u8>, deadline: Option<Instant>) -> Result<Reply> {
        let response = before_deadline(
            deadline,
            provider_http::send(
                Method::POST,
                &url,
                provider_http::json_headers(),
                Some(body),
            ),
        )
        .await?;
        Ok(Reply {
            status: response.status().as_u16(),
            body: Box::pin(before_deadline(
                deadline,
                provider_http::text_body(response),
            )),
        })
    }
}

async fn before_deadline<T>(
    deadline: Option<Instant>,
    work: impl Future<Output = Result<T>>,
) -> Result<T> {
    match deadline {
        Some(deadline) => tokio::time::timeout_at(deadline, work)
            .await
            .map_err(|_| timeout_error())?,
        None => work.await,
    }
}

pub(crate) struct TelegramNotifier {
    tokens: Rc<dyn TelegramTokenSource>,
    transport: Rc<dyn Transport>,
    logger: Rc<dyn Logger>,
}

pub(crate) struct TelegramTransport(Rc<dyn Transport>);

impl TelegramNotifier {
    pub(crate) fn new(tokens: Rc<dyn TelegramTokenSource>) -> Self {
        Self::with_transport(tokens, TelegramTransport(Rc::new(Http)))
    }

    pub(crate) fn with_transport(
        tokens: Rc<dyn TelegramTokenSource>,
        transport: TelegramTransport,
    ) -> Self {
        Self {
            tokens,
            transport: transport.0,
            logger: Rc::new(create_logger("notifications:telegram")),
        }
    }

    pub(crate) fn is_configured(&self) -> bool {
        self.tokens.is_configured()
    }

    pub(crate) fn delivery_target(&self) -> Option<TelegramDeliveryTarget> {
        self.tokens.delivery_target()
    }

    async fn saved_token(
        &self,
        expected: Option<&garcon_stores::credentials::CredentialReference>,
    ) -> Result<garcon_base::sensitive::SensitiveString> {
        self.tokens
            .read_bot_token(expected)
            .await?
            .ok_or_else(|| error("Error", "Telegram bot token is not configured"))
    }

    pub(crate) async fn get_bot_identity(
        &self,
        override_token: Option<&str>,
    ) -> Result<TelegramBotIdentity> {
        let saved = match override_token {
            Some(_) => None,
            None => Some(self.saved_token(None).await?),
        };
        let token = override_token
            .or_else(|| saved.as_ref().map(|saved| saved.expose()))
            .unwrap_or_default();
        let result = self
            .request("getMe", token, &serde_json::json!({}), Some(SHORT_TIMEOUT))
            .await?;
        if result.is_null() {
            return Err(error(
                "TypeError",
                "null is not an object (evaluating 'result.id')",
            ));
        }
        let id = result
            .get("id")
            .and_then(as_number)
            .ok_or_else(|| error("Error", "Telegram getMe response did not include a bot id"))?;
        let username = result
            .get("username")
            .and_then(Value::as_str)
            .filter(|name| !trim(name).is_empty())
            .ok_or_else(|| {
                error(
                    "Error",
                    "Telegram getMe response did not include a bot username",
                )
            })?;
        Ok(TelegramBotIdentity {
            id: Number(id),
            username: normalize_username(username),
            first_name: result
                .get("first_name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned(),
        })
    }

    pub(crate) async fn resolve_recipient_link(
        &self,
        link: &TelegramPendingRecipientLink,
        timeout_seconds: Number,
    ) -> Result<TelegramLinkResolution> {
        let token = self.saved_token(Some(&link.bot_token)).await?;
        let offset = link.offset;
        let code = trim(&link.link_code);
        if code.is_empty() {
            return Err(error("Error", "Telegram link code is not configured"));
        }
        #[derive(Serialize)]
        struct Payload {
            timeout: Number,
            allowed_updates: [&'static str; 1],
            #[serde(skip_serializing_if = "Option::is_none")]
            offset: Option<Number>,
        }
        let payload = Payload {
            timeout: timeout_seconds,
            allowed_updates: ["message"],
            offset: offset.filter(|number| is_safe_integer(number.0) && number.0 >= 0.0),
        };
        let updates = self
            .request("getUpdates", token.expose(), &payload, None)
            .await?;
        resolve_updates(&updates, code, offset)
    }

    pub(crate) fn send(
        &self,
        target: TelegramDeliveryTarget,
        message: &str,
        html: bool,
    ) -> impl Future<Output = bool> + use<> {
        let tokens = self.tokens.clone();
        let transport = self.transport.clone();
        let logger = self.logger.clone();
        let deadline = Instant::now() + SHORT_TIMEOUT;
        #[derive(Serialize)]
        struct Payload<'a> {
            chat_id: &'a str,
            text: &'a str,
            #[serde(skip_serializing_if = "Option::is_none")]
            parse_mode: Option<&'static str>,
        }
        let body = (tokens.delivery_target().as_ref() == Some(&target)).then(|| {
            serde_json::to_vec(&Payload {
                chat_id: &target.chat_id,
                text: message,
                parse_mode: html.then_some("HTML"),
            })
        });
        async move {
            let Some(body) = body else {
                return false;
            };
            let token = match tokens.read_bot_token(Some(&target.bot_token)).await {
                Ok(Some(token)) => token,
                Ok(None) => return false,
                Err(failure) => {
                    logger.warn(&format!("telegram: send error: {failure}"));
                    return false;
                }
            };
            if tokens.delivery_target().as_ref() != Some(&target) {
                return false;
            }
            let token = token.expose();
            let outcome = match body {
                Ok(body) => {
                    transport
                        .post(
                            format!("{TELEGRAM_API}/bot{token}/sendMessage"),
                            body,
                            Some(deadline),
                        )
                        .await
                }
                Err(error) => Err(error.into()),
            };
            match outcome {
                Ok(reply) if reply.ok() => true,
                Ok(reply) => {
                    logger.warn(&format!(
                        "telegram: sendMessage failed (HTTP {})",
                        reply.status
                    ));
                    false
                }
                Err(failure) => {
                    logger.warn(&format!(
                        "telegram: {}",
                        transport_failure("sendMessage", failure.as_ref())
                    ));
                    false
                }
            }
        }
    }

    async fn request(
        &self,
        method: &str,
        token: &str,
        payload: &impl Serialize,
        timeout: Option<Duration>,
    ) -> Result<Value> {
        let token = trim(token);
        if token.is_empty() {
            return Err(error("Error", "Telegram bot token is not configured"));
        }
        let reply = self
            .post(method, token, payload, timeout)
            .await
            .map_err(|failure| transport_failure(method, failure.as_ref()))?;
        let ok = reply.ok();
        let status = reply.status;
        let parse_error = || {
            error(
                "Error",
                format!("Telegram {method} returned a non-JSON response"),
            )
        };
        let mut body: Value =
            garcon_js::json::from_str(&reply.body.await.map_err(|_| parse_error())?)
                .map_err(|_| parse_error())?;
        if body.is_null() {
            let property = if ok { "ok" } else { "description" };
            return Err(error(
                "TypeError",
                format!("null is not an object (evaluating 'body.{property}')"),
            ));
        }
        if ok
            && body.get("ok").and_then(Value::as_bool) == Some(true)
            && let Some(result) = body
                .as_object_mut()
                .and_then(|object| object.shift_remove("result"))
        {
            return Ok(result);
        }
        Err(error("Error", failure_message(method, status, &body)))
    }

    async fn post(
        &self,
        method: &str,
        token: &str,
        payload: &impl Serialize,
        timeout: Option<Duration>,
    ) -> Result<Reply> {
        let deadline = timeout.map(|duration| Instant::now() + duration);
        self.transport
            .post(
                format!("{TELEGRAM_API}/bot{token}/{method}"),
                serde_json::to_vec(payload)?,
                deadline,
            )
            .await
    }
}

#[async_trait(?Send)]
impl TelegramDelivery for TelegramNotifier {
    fn is_configured(&self) -> bool {
        TelegramNotifier::is_configured(self)
    }

    async fn send_text(&self, target: TelegramDeliveryTarget, message: &str) -> bool {
        TelegramNotifier::send(self, target, message, false).await
    }

    async fn bot_identity(&self, bot_token: Option<&str>) -> Result<TelegramBotIdentity> {
        TelegramNotifier::get_bot_identity(self, bot_token).await
    }

    async fn resolve_link(
        &self,
        link: &TelegramPendingRecipientLink,
        timeout_seconds: Number,
    ) -> Result<StoredLinkResolution> {
        Ok(StoredLinkResolution::from(
            self.resolve_recipient_link(link, timeout_seconds).await?,
        ))
    }
}

fn resolve_updates(
    updates: &Value,
    code: &str,
    mut next_offset: Option<Number>,
) -> Result<TelegramLinkResolution> {
    let mut recipient = None;
    for update in updates.as_array().into_iter().flatten() {
        if update.is_null() {
            return Err(error(
                "TypeError",
                "null is not an object (evaluating 'update.update_id')",
            ));
        }
        if let Some(id) = update.get("update_id").and_then(as_number) {
            let previous = next_offset.map_or(0.0, |offset| offset.0);
            next_offset = Some(Number(if previous.is_nan() {
                previous
            } else {
                previous.max(id + 1.0)
            }));
        }
        let message = &update["message"];
        if start_payload_from_text(&message["text"])? != Some(code) {
            continue;
        }
        let chat = &message["chat"];
        if chat.get("type").and_then(Value::as_str) != Some("private") {
            continue;
        }
        let Some(chat_id) = chat.get("id").filter(|value| !value.is_null()) else {
            continue;
        };
        let from = &message["from"];
        recipient = Some(TelegramResolvedRecipient {
            chat_id: js_string(ErrorInput::Json(chat_id)).into_owned(),
            username: from
                .get("username")
                .and_then(Value::as_str)
                .map(normalize_username),
            display_name: display_name(from).or_else(|| display_name(chat)),
            next_offset,
        });
        break;
    }
    Ok(TelegramLinkResolution {
        recipient,
        next_offset,
    })
}

fn normalize_username(username: &str) -> String {
    trim(username).trim_start_matches('@').to_lowercase()
}

fn display_name(info: &Value) -> Option<String> {
    let name = ["first_name", "last_name"]
        .into_iter()
        .filter_map(|key| info.get(key).and_then(Value::as_str))
        .map(trim)
        .filter(|name| !name.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    (!name.is_empty()).then_some(name)
}

fn start_payload_from_text(value: &Value) -> Result<Option<&str>> {
    if !is_truthy(value) {
        return Ok(None);
    }
    let text = trim(value.as_str().ok_or_else(|| {
        error(
            "TypeError",
            "text.trim is not a function. (In 'text.trim()', 'text.trim' is undefined)",
        )
    })?);
    let Some(prefix) = text
        .get(..6)
        .filter(|prefix| prefix.eq_ignore_ascii_case("/start"))
    else {
        return Ok(None);
    };
    let mut rest = &text[prefix.len()..];
    if let Some(name) = rest.strip_prefix('@') {
        let length = name
            .bytes()
            .take_while(|byte| byte.is_ascii_alphanumeric() || *byte == b'_')
            .count();
        if length == 0 {
            return Ok(None);
        }
        rest = &name[length..];
    }
    let payload = trim_start(rest);
    Ok((payload.len() < rest.len()
        && !payload.is_empty()
        && !payload.contains(['\n', '\r', '\u{2028}', '\u{2029}']))
    .then_some(payload))
}

fn failure_message(method: &str, status: u16, body: &Value) -> String {
    let code = body
        .get("error_code")
        .and_then(as_number)
        .filter(|code| is_safe_integer(*code) && (100.0..=599.0).contains(code))
        .map_or_else(String::new, |code| format!(", error {code}"));
    format!("Telegram {method} failed (HTTP {status}{code})")
}

fn transport_failure(method: &str, failure: &(dyn Error + 'static)) -> Box<dyn Error> {
    match failure.downcast_ref::<NamedError>() {
        Some(named) if named.name == "TimeoutError" => {
            error("TimeoutError", format!("Telegram {method} timed out"))
        }
        _ => error("Error", format!("Telegram {method} request failed")),
    }
}

fn error(name: &str, message: impl Into<String>) -> Box<dyn Error> {
    Box::new(NamedError {
        name: name.to_owned(),
        message: message.into(),
        code: None,
    })
}

#[cfg(test)]
mod lifecycle;
#[cfg(test)]
pub(crate) mod recording_transport;
#[cfg(test)]
pub(crate) mod testing;
#[cfg(test)]
mod tests;
