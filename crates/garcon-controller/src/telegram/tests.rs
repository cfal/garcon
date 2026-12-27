use garcon_cases::{CaseError, replay, unknown};
use garcon_test_doubles::{LogLevel, RecordingLogger};
use serde::Deserialize;
use serde_json::json;
use std::cell::{Cell, RefCell};

use garcon_base::sensitive::SensitiveString;
use garcon_stores::{credentials::CredentialReference, error::StoreResult};

use super::*;

type DuringRead = Box<dyn Fn(&Tokens)>;

struct Tokens {
    token: RefCell<String>,
    generation: Cell<u8>,
    chat_id: RefCell<String>,
    during_read: RefCell<Option<DuringRead>>,
}

impl Tokens {
    fn new(token: &str) -> Rc<Self> {
        Rc::new(Self {
            token: RefCell::new(token.to_owned()),
            generation: Cell::new(1),
            chat_id: RefCell::new("1".to_owned()),
            during_read: RefCell::default(),
        })
    }

    fn reference(&self) -> CredentialReference {
        CredentialReference::parse(
            &json!({"generation": format!("{:02x}", self.generation.get()).repeat(32)}),
        )
        .unwrap()
    }

    fn replace(&self, token: &str) {
        self.token.replace(token.to_owned());
        self.generation.set(self.generation.get() + 1);
    }

    fn target(&self, chat_id: &str) -> TelegramDeliveryTarget {
        TelegramDeliveryTarget {
            bot_token: self.reference(),
            chat_id: chat_id.to_owned(),
        }
    }
}

#[async_trait(?Send)]
impl TelegramTokenSource for Tokens {
    fn is_configured(&self) -> bool {
        !self.token.borrow().is_empty()
    }

    fn delivery_target(&self) -> Option<TelegramDeliveryTarget> {
        let chat_id = self.chat_id.borrow().clone();
        (self.is_configured() && !chat_id.is_empty()).then(|| self.target(&chat_id))
    }

    async fn read_bot_token(
        &self,
        expected: Option<&CredentialReference>,
    ) -> StoreResult<Option<SensitiveString>> {
        if expected.is_some_and(|expected| expected != &self.reference()) {
            return Err("Telegram settings changed. Try again.".into());
        }
        if let Some(during_read) = self.during_read.borrow().as_ref() {
            during_read(self);
        }
        let token = self.token.borrow().clone();
        Ok((!token.is_empty()).then(|| SensitiveString::new(token)))
    }
}

fn pending_link(
    bot_token: CredentialReference,
    code: String,
    offset: Option<Number>,
) -> TelegramPendingRecipientLink {
    TelegramPendingRecipientLink {
        link_id: "synthetic-link".into(),
        bot_token,
        bot_id: None,
        link_code: code,
        offset,
    }
}

#[derive(Clone, Deserialize)]
#[serde(untagged)]
enum MockReply {
    Response { status: u16, body: String },
    Json { status: u16, json: Value },
    Failure { error: String },
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Request {
    url: String,
    method: &'static str,
    content_type: &'static str,
    body: String,
    short_timeout: bool,
}

struct Script {
    requests: RefCell<Vec<Request>>,
    reply: MockReply,
}

#[async_trait(?Send)]
impl Transport for Script {
    async fn post(&self, url: String, body: Vec<u8>, deadline: Option<Instant>) -> Result<Reply> {
        self.requests.borrow_mut().push(Request {
            url,
            method: "POST",
            content_type: "application/json",
            body: String::from_utf8(body)?,
            short_timeout: deadline.is_some(),
        });
        match self.reply.clone() {
            MockReply::Response { status, body } => Ok(Reply {
                status,
                body: Box::pin(async { Ok(body) }),
            }),
            MockReply::Json { status, json } => Ok(Reply {
                status,
                body: Box::pin(async move { Ok(garcon_js::json::stringify(&json)) }),
            }),
            MockReply::Failure { error: message } => Err(error("Error", message)),
        }
    }
}

#[derive(Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "lowercase",
    rename_all_fields = "camelCase"
)]
enum Input {
    Send {
        token: String,
        chat_id: String,
        text: String,
        #[serde(default)]
        html: bool,
    },
    Identity {
        token: String,
        r#override: Option<String>,
    },
    Resolve {
        token: String,
        code: String,
        offset: Option<Number>,
        timeout: Number,
    },
    Configuration {
        token: String,
        replacements: Vec<String>,
    },
}

impl Input {
    fn token(&self) -> &str {
        match self {
            Self::Send { token, .. }
            | Self::Identity { token, .. }
            | Self::Resolve { token, .. }
            | Self::Configuration { token, .. } => token,
        }
    }
}

fn wire(value: impl Serialize) -> Value {
    garcon_js::json::from_slice(&serde_json::to_vec(&value).unwrap()).unwrap()
}

#[test]
fn original_telegram_cases_match() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap();
    let stats = replay(
        concat!(env!("CARGO_MANIFEST_DIR"), "/tests/cases/telegram"),
        |function, args| {
            if function != "telegram" {
                return Err(CaseError::unhandled(function));
            }
            let input: Input =
                serde_json::from_value(unknown(function, args.first())?.into_owned())
                    .map_err(|_| CaseError::unhandled(function))?;
            let reply = serde_json::from_value(unknown(function, args.get(1))?.into_owned())
                .map_err(|_| CaseError::unhandled(function))?;
            let transport = Rc::new(Script {
                requests: RefCell::default(),
                reply,
            });
            let tokens = Tokens::new(input.token());
            let notifier = TelegramNotifier {
                transport: transport.clone(),
                ..TelegramNotifier::new(tokens.clone())
            };
            let outcome: Result<Value> = runtime.block_on(async {
            match input {
                Input::Send { chat_id, text, html, .. } => {
                    tokens.chat_id.replace(chat_id.clone());
                    Ok(json!(notifier.send(tokens.target(&chat_id), &text, html).await))
                }
                Input::Identity { r#override, .. } => {
                    let identity = notifier.get_bot_identity(r#override.as_deref()).await?;
                    Ok(json!({"id": wire(identity.id), "username": identity.username, "firstName": identity.first_name}))
                }
                Input::Resolve { code, offset, timeout, .. } => Ok(wire(notifier.resolve_recipient_link(&pending_link(tokens.reference(), code, offset), timeout).await?)),
                Input::Configuration { replacements, .. } => {
                    let mut statuses = vec![notifier.is_configured()];
                    for token in replacements {
                        tokens.replace(&token);
                        statuses.push(notifier.is_configured());
                    }
                    Ok(json!(statuses))
                }
            }
        });
            let requests = transport.requests.take();
            Ok(match outcome {
                Ok(value) => json!({ "value": value, "requests": requests }),
                Err(failure) => json!({
                    "error": {
                        "name": failure.downcast_ref::<NamedError>().map_or("Error", |named| &named.name),
                        "message": failure.to_string(),
                    },
                    "requests": requests
                }),
            })
        },
    );
    assert_eq!(stats.with_wildcards, 0);
}

#[tokio::test(start_paused = true)]
async fn short_deadline_covers_the_http_body_as_well_as_the_headers() {
    let deadline = Instant::now() + SHORT_TIMEOUT;
    let failure = before_deadline(Some(deadline), std::future::pending::<Result<()>>())
        .await
        .unwrap_err();
    assert_eq!(
        failure.downcast_ref::<NamedError>().unwrap().name,
        "TimeoutError"
    );
    assert_eq!(Instant::now(), deadline);
}

fn recording_notifier(tokens: &Rc<Tokens>) -> (TelegramNotifier, Rc<Script>) {
    let transport = Rc::new(Script {
        requests: RefCell::default(),
        reply: MockReply::Response {
            status: 200,
            body: String::new(),
        },
    });
    let notifier = TelegramNotifier {
        transport: transport.clone(),
        ..TelegramNotifier::new(tokens.clone())
    };
    (notifier, transport)
}

#[tokio::test]
async fn sends_only_with_the_token_and_recipient_captured_when_scheduled() {
    let tokens = Tokens::new("original-token");
    let (notifier, transport) = recording_notifier(&tokens);
    assert!(notifier.send(tokens.target("1"), "test", false).await);
    assert!(
        transport.requests.borrow()[0]
            .url
            .ends_with("/botoriginal-token/sendMessage")
    );
    assert!(!notifier.send(tokens.target("2"), "test", false).await);
    assert_eq!(transport.requests.borrow().len(), 1);
}

#[tokio::test]
async fn a_token_replaced_before_delivery_runs_cancels_the_send() {
    let tokens = Tokens::new("original-token");
    let (notifier, transport) = recording_notifier(&tokens);
    let delivery = notifier.send(tokens.target("1"), "test", false);
    tokens.replace("replacement-token");
    assert!(!delivery.await);
    assert!(transport.requests.borrow().is_empty());
}

#[tokio::test]
async fn a_recipient_removed_during_the_token_read_cancels_the_send() {
    let tokens = Tokens::new("original-token");
    let (notifier, transport) = recording_notifier(&tokens);
    tokens.during_read.replace(Some(Box::new(|tokens: &Tokens| {
        tokens.chat_id.replace(String::new());
    })));
    let delivery = notifier.send(tokens.target("1"), "test", false);
    assert!(!delivery.await);
    assert!(transport.requests.borrow().is_empty());
}

#[tokio::test]
async fn telegram_failures_publish_fixed_messages_without_upstream_content() {
    let token = "123:synthetic-secret";
    let tokens = Tokens::new(token);
    for (reply, expected) in [
        (
            MockReply::Response {
                status: 401,
                body: format!(r#"{{"ok":false,"error_code":401,"description":"request bot{token} failed"}}"#),
            },
            "Telegram getMe failed (HTTP 401, error 401)",
        ),
        (
            MockReply::Response {
                status: 404,
                body: r#"{"ok":false,"description":"no route for /bot123%3Asynthetic-secret/getMe"}"#.into(),
            },
            "Telegram getMe failed (HTTP 404)",
        ),
        (
            MockReply::Response {
                status: 502,
                body: r#"{"ok":false,"error_code":"synthetic-secr","description":"partial synthetic-secr"}"#.into(),
            },
            "Telegram getMe failed (HTTP 502)",
        ),
        (
            MockReply::Failure {
                error: "error sending request for url (https://api.telegram.org/bot123%3Asynthetic-secret/getMe)".into(),
            },
            "Telegram getMe request failed",
        ),
    ] {
        let logger = Rc::new(RecordingLogger::default());
        let notifier = TelegramNotifier {
            logger: logger.clone(),
            transport: Rc::new(Script {
                requests: RefCell::default(),
                reply,
            }),
            ..TelegramNotifier::new(tokens.clone())
        };
        let failure = notifier.get_bot_identity(None).await.err().unwrap();
        assert_eq!(failure.to_string(), expected);
        assert!(!notifier.send(tokens.target("1"), "test", false).await);
        let warnings = logger.messages(LogLevel::Warn);
        assert_eq!(warnings.len(), 1);
        for fragment in ["synthetic", "secr", "%3A", "description", "route"] {
            assert!(!warnings[0].contains(fragment), "{}", warnings[0]);
        }
    }
}
