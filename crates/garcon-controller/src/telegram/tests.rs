use garcon_cases::{CaseError, replay, unknown};
use serde::Deserialize;
use serde_json::json;

use super::*;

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
            let notifier = TelegramNotifier {
                transport: transport.clone(),
                ..TelegramNotifier::new(input.token().to_owned())
            };
            let outcome: Result<Value> = runtime.block_on(async {
            match input {
                Input::Send { chat_id, text, html, .. } => Ok(json!(notifier.send(&chat_id, &text, html).await)),
                Input::Identity { r#override, .. } => {
                    let identity = notifier.get_bot_identity(r#override.as_deref()).await?;
                    Ok(json!({"id": wire(identity.id), "username": identity.username, "firstName": identity.first_name}))
                }
                Input::Resolve { code, offset, timeout, .. } => Ok(wire(notifier.resolve_recipient_link(&code, offset, timeout).await?)),
                Input::Configuration { replacements, .. } => {
                    let mut statuses = vec![notifier.is_configured()];
                    for token in replacements {
                        notifier.set_bot_token(token);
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

#[tokio::test]
async fn sends_with_the_token_captured_before_delivery_can_yield() {
    let transport = Rc::new(Script {
        requests: RefCell::default(),
        reply: MockReply::Response {
            status: 200,
            body: String::new(),
        },
    });
    let notifier = TelegramNotifier {
        transport: transport.clone(),
        ..TelegramNotifier::new("original-token".to_owned())
    };
    let delivery = notifier.send("1", "test", false);
    notifier.set_bot_token("replacement-token".to_owned());
    assert!(delivery.await);
    assert!(
        transport.requests.borrow()[0]
            .url
            .ends_with("/botoriginal-token/sendMessage")
    );
}

#[tokio::test]
async fn bot_tokens_do_not_escape_the_connector_error_or_logs() {
    #[derive(Default)]
    struct Messages(RefCell<Vec<String>>);

    impl Logger for Messages {
        fn debug(&self, _: &str) {}
        fn info(&self, _: &str) {}
        fn warn(&self, message: &str) {
            self.0.borrow_mut().push(message.to_owned());
        }
        fn error(&self, _: &str) {}
    }

    let token = "123:synthetic-secret";
    let logger = Rc::new(Messages::default());
    let notifier = TelegramNotifier {
        logger: logger.clone(),
        transport: Rc::new(Script {
            requests: RefCell::default(),
            reply: MockReply::Response {
                status: 401,
                body: format!(r#"{{"ok":false,"description":"request bot{token} failed"}}"#),
            },
        }),
        ..TelegramNotifier::new(token.to_owned())
    };
    let failure = notifier.get_bot_identity(None).await.err().unwrap();
    assert!(failure.to_string().contains("[redacted]"));
    assert!(!failure.to_string().contains(token));
    assert!(!notifier.send("1", "test", false).await);
    assert_eq!(logger.0.borrow().len(), 1);
    assert!(!logger.0.borrow()[0].contains(token));
}
