//! Ports `server/legacy/server/controller/notifications/telegram.ts`.

use std::{cell::RefCell, error::Error, future::Future, pin::Pin, rc::Rc, time::Duration};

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
    TelegramBotIdentity, TelegramLinkResolution as StoredLinkResolution,
    TelegramResolvedRecipient as StoredRecipient,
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

pub struct TelegramNotifier {
    bot_token: RefCell<String>,
    transport: Rc<dyn Transport>,
    logger: Rc<dyn Logger>,
}

#[cfg(test)]
thread_local! {
    /// The transport of the next notifier, so a controller test can hold Telegram's replies.
    pub(crate) static NEXT_TRANSPORT: RefCell<Option<Rc<dyn Transport>>> =
        const { RefCell::new(None) };
}

impl TelegramNotifier {
    pub fn new(bot_token: String) -> Self {
        #[cfg(test)]
        if let Some(transport) = NEXT_TRANSPORT.with_borrow_mut(Option::take) {
            return Self::with_transport(bot_token, transport);
        }
        Self::with_transport(bot_token, Rc::new(Http))
    }

    fn with_transport(bot_token: String, transport: Rc<dyn Transport>) -> Self {
        Self {
            bot_token: RefCell::new(bot_token),
            transport,
            logger: Rc::new(create_logger("notifications:telegram")),
        }
    }

    pub fn set_bot_token(&self, bot_token: String) {
        self.bot_token.replace(bot_token);
    }

    pub fn is_configured(&self) -> bool {
        !self.bot_token.borrow().is_empty()
    }

    pub async fn get_bot_identity(
        &self,
        override_token: Option<&str>,
    ) -> Result<TelegramBotIdentity> {
        let token = override_token
            .map(str::to_owned)
            .unwrap_or_else(|| self.bot_token.borrow().clone());
        let result = self
            .request("getMe", &token, &serde_json::json!({}), Some(SHORT_TIMEOUT))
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

    pub async fn resolve_recipient_link(
        &self,
        link_code: &str,
        offset: Option<Number>,
        timeout_seconds: Number,
    ) -> Result<TelegramLinkResolution> {
        let token = self.bot_token.borrow().clone();
        if token.is_empty() {
            return Err(error("Error", "Telegram bot token is not configured"));
        }
        let code = trim(link_code);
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
        let updates = self.request("getUpdates", &token, &payload, None).await?;
        resolve_updates(&updates, code, offset)
    }

    pub fn send(
        &self,
        chat_id: &str,
        message: &str,
        html: bool,
    ) -> impl Future<Output = bool> + use<> {
        let token = self.bot_token.borrow().clone();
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
        let body = (!token.is_empty() && !chat_id.is_empty()).then(|| {
            serde_json::to_vec(&Payload {
                chat_id,
                text: message,
                parse_mode: html.then_some("HTML"),
            })
        });
        async move {
            let Some(body) = body else {
                return false;
            };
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
                    let body = reply.body.await.unwrap_or_default();
                    logger.warn(&format!(
                        "telegram: sendMessage failed ({}): {}",
                        reply.status,
                        redact(body, &token)
                    ));
                    false
                }
                Err(failure) => {
                    logger.warn(&format!(
                        "telegram: send error: {}",
                        redact(failure.to_string(), &token)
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
            .map_err(|failure| {
                let name = failure
                    .downcast_ref::<NamedError>()
                    .map_or("Error", |failure| failure.name.as_str());
                error(name, redact(failure.to_string(), token))
            })?;
        let ok = reply.ok();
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
        let detail = body
            .get("description")
            .filter(|value| is_truthy(value))
            .map_or_else(String::new, |value| {
                format!(": {}", js_string(ErrorInput::Json(value)))
            });
        Err(error(
            "Error",
            redact(format!("Telegram {method} failed{detail}"), token),
        ))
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

// The Telegram routes read the notifier through this trait, because the HTTP
// crate sits below the controller.
#[async_trait(?Send)]
impl TelegramDelivery for TelegramNotifier {
    fn is_configured(&self) -> bool {
        TelegramNotifier::is_configured(self)
    }

    fn set_bot_token(&self, bot_token: &str) {
        TelegramNotifier::set_bot_token(self, bot_token.to_owned());
    }

    async fn send_text(&self, chat_id: &str, message: &str) -> bool {
        TelegramNotifier::send(self, chat_id, message, false).await
    }

    async fn bot_identity(&self, bot_token: Option<&str>) -> Result<TelegramBotIdentity> {
        TelegramNotifier::get_bot_identity(self, bot_token).await
    }

    async fn resolve_link(
        &self,
        link_code: &str,
        offset: Option<Number>,
        timeout_seconds: Number,
    ) -> Result<StoredLinkResolution> {
        Ok(StoredLinkResolution::from(
            self.resolve_recipient_link(link_code, offset, timeout_seconds)
                .await?,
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

// Matches /^\/start(?:@\w+)?(?:\s+(.+))?$/i after the original trims the message.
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

fn redact(message: String, token: &str) -> String {
    let trimmed = trim(token);
    if trimmed.is_empty() {
        message.replace(token, "[redacted]")
    } else {
        message.replace(trimmed, "[redacted]")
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
pub(crate) mod original_event_wiring;
#[cfg(test)]
pub(crate) mod testing;
#[cfg(test)]
mod tests;
