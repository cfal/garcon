use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    path::Path,
    rc::Rc,
};

use bytes::Bytes;
use garcon_contract::settings::{
    DEFAULT_REMOTE_FEATURE_SETTINGS, RemoteExecutionDefaults, RemotePathSettings,
    RemoteTelegramStatus, default_execution_defaults,
};
use garcon_interface::resources::ExecutorResult;
use garcon_js::{Number, SystemClock, trim};
use garcon_stores::{
    settings::{SettingsStore, SettingsStoreOptions},
    telegram_settings_store::{TelegramBotIdentity, TelegramResolvedRecipient},
};
use http::{Method, Request};
use indexmap::IndexMap;
use serde::Deserialize;
use serde_json::{Map, Value};
use tokio::task::LocalSet;
use tokio_util::sync::CancellationToken;

use super::*;
use crate::{
    http_request::request_url,
    http_route::invoke_raw_route,
    http_route_types::{HttpRouteContext, RouteBody, ServerPrincipal},
    listener::RequestBody,
};

const TOKEN: &str = "/api/v1/app/telegram/token";
const TEST: &str = "/api/v1/app/telegram/test";
const RESOLVE: &str = "/api/v1/app/telegram/recipient/resolve";
// Stands in for the snapshot of the settings routes, which are not ported yet.
const MARKER_VERSION: u64 = 424_242;

#[derive(Deserialize)]
struct Scenario {
    #[serde(default)]
    server: Server,
    steps: Vec<Step>,
}

#[derive(Deserialize, Default)]
struct Server {
    #[serde(default)]
    files: BTreeMap<String, String>,
}

#[derive(Deserialize)]
struct Step {
    name: String,
    http: RecordedRequest,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RecordedRequest {
    method: String,
    path: String,
    #[serde(default)]
    json: Option<Value>,
}

#[derive(Deserialize)]
struct Golden {
    cases: Vec<Case>,
}

#[derive(Deserialize)]
struct Case {
    name: String,
    expected: Expected,
}

#[derive(Deserialize)]
struct Expected {
    status: u16,
    body: GoldenBody,
}

#[derive(Deserialize)]
struct GoldenBody {
    #[serde(default)]
    value: Option<Value>,
}

// The notifier as far as these routes observe it: a token, the identities it
// answers for, the link resolutions it returns, and the messages it sends.
struct Delivery {
    token: RefCell<String>,
    identities: BTreeMap<String, (f64, &'static str, &'static str)>,
    links: RefCell<Vec<TelegramLinkResolution>>,
    sends: Cell<usize>,
}

impl Delivery {
    fn new() -> Self {
        Self {
            token: RefCell::default(),
            identities: BTreeMap::from([("123:token".to_owned(), (123.0, "Parity_Bot", "Parity"))]),
            links: RefCell::default(),
            sends: Cell::new(0),
        }
    }
}

#[async_trait(?Send)]
impl TelegramDelivery for Delivery {
    fn is_configured(&self) -> bool {
        !self.token.borrow().is_empty()
    }

    fn set_bot_token(&self, bot_token: &str) {
        self.token.replace(bot_token.to_owned());
    }

    async fn send_text(&self, _: &str, _: &str) -> bool {
        self.sends.set(self.sends.get() + 1);
        true
    }

    async fn bot_identity(&self, bot_token: Option<&str>) -> ExecutorResult<TelegramBotIdentity> {
        let own = self.token.borrow().clone();
        let token = bot_token
            .map(trim)
            .filter(|token| !token.is_empty())
            .map_or(own, str::to_owned);
        if token.is_empty() {
            return Err("Telegram bot token is not configured".into());
        }
        let (id, username, first_name) = self
            .identities
            .get(&token)
            .copied()
            .ok_or("Telegram getMe request failed")?;
        Ok(TelegramBotIdentity {
            id: Number(id),
            username: username.to_owned(),
            first_name: first_name.to_owned(),
        })
    }

    async fn resolve_link(
        &self,
        _: &str,
        _: Option<Number>,
        timeout_seconds: Number,
    ) -> ExecutorResult<TelegramLinkResolution> {
        assert_eq!(timeout_seconds, Number(20.0));
        self.links
            .borrow_mut()
            .pop()
            .ok_or_else(|| "No scripted link resolution".into())
    }
}

struct Marker;

#[async_trait(?Send)]
impl RemoteSettingsSource for Marker {
    async fn remote_settings_snapshot(&self) -> ExecutorResult<AppSettingsSnapshot> {
        Ok(AppSettingsSnapshot {
            version: MARKER_VERSION,
            features: DEFAULT_REMOTE_FEATURE_SETTINGS,
            ui: Map::new(),
            ui_effective: Default::default(),
            paths: RemotePathSettings {
                pinned_project_paths: vec![],
                browse_start_path: String::new(),
                recent_project_paths: vec![],
                by_executor: None,
            },
            pinned_chat_ids: vec![],
            recent_agent_settings: vec![],
            execution_defaults: RemoteExecutionDefaults {
                global: default_execution_defaults(),
                by_agent: IndexMap::new(),
            },
            project_base_path: "/marker".into(),
            telegram: RemoteTelegramStatus {
                bot_token_available: false,
                bot_username: None,
                bot_first_name: None,
                recipient_username: None,
                recipient_display_name: None,
                recipient_linked: false,
                pending_link: false,
                link_url: None,
            },
        })
    }
}

struct Fixture {
    routes: RouteMap<Route>,
    delivery: Rc<Delivery>,
    telegram: Rc<TelegramSettingsStore>,
    settings: Rc<SettingsStore>,
    requests: TrackedTasks,
}

async fn fixture(config: &Path, workspace: &Path, delivery: Delivery) -> Fixture {
    std::fs::create_dir_all(config).unwrap();
    std::fs::create_dir_all(workspace).unwrap();
    let telegram = Rc::new(
        TelegramSettingsStore::open(&config.to_string_lossy(), Rc::new(SystemClock))
            .await
            .unwrap(),
    );
    let settings = SettingsStore::open(
        &workspace.to_string_lossy(),
        SettingsStoreOptions::default(),
    )
    .await
    .unwrap();
    let delivery = Rc::new(delivery);
    let requests = TrackedTasks::default();
    let routes = create_telegram_routes(TelegramRouteServices {
        delivery: delivery.clone(),
        telegram: telegram.clone(),
        settings: settings.clone(),
        remote_settings: Rc::new(Marker),
        requests: requests.clone(),
        writes: TaskTracker::new(),
    });
    Fixture {
        routes,
        delivery,
        telegram,
        settings,
        requests,
    }
}

// How a recorded request reaches the route. The recorder's traps replace a
// step's JSON with an unterminated body or with an object holding non-ASCII
// text and a NUL, and send both after the scenario's own steps.
#[derive(Clone, Copy)]
enum Sent<'a> {
    None,
    Json(&'a Value),
    Unterminated,
}

async fn call(routes: &RouteMap<Route>, method: &str, path: &str, sent: Sent<'_>) -> (u16, Value) {
    let method = Method::from_bytes(method.as_bytes()).unwrap();
    let body = match sent {
        Sent::None => Vec::new(),
        Sent::Json(value) => garcon_js::json::stringify(value).into_bytes(),
        Sent::Unterminated => b"{\"unterminated".to_vec(),
    };
    let mut request = Request::builder()
        .method(method.clone())
        .uri(path)
        .header("host", "localhost");
    if matches!(sent, Sent::Json(_) | Sent::Unterminated) {
        request = request.header("content-type", "application/json");
    }
    let request = request
        .body(RequestBody::buffered(
            Bytes::from(body),
            CancellationToken::new(),
        ))
        .unwrap();
    let url = request_url(&request).unwrap();
    let peer = "127.0.0.1:1".parse().unwrap();
    let response = invoke_raw_route(
        &routes[path][&method],
        request,
        url,
        HttpRouteContext::new(Some(ServerPrincipal::Local), peer),
    )
    .await
    .unwrap();
    let status = response.status().as_u16();
    let RouteBody::Buffered(Some(bytes)) = response.into_body() else {
        panic!("{method} {path} answers with JSON");
    };
    (status, garcon_js::json::from_slice(bytes.as_ref()).unwrap())
}

// The link code is random: the recording keeps its shape.
fn is_recorded_link(actual: &Value, recorded: &str) -> bool {
    actual.as_str().is_some_and(|url| {
        recorded.ends_with("[..hex:32]")
            && url
                .strip_prefix("https://t.me/parity_bot?start=")
                .is_some_and(|code| {
                    code.len() == 32 && code.bytes().all(|byte| byte.is_ascii_hexdigit())
                })
    })
}

// Compares a reply with its recording. The snapshot is the settings routes'
// contract; here it only has to be the source's answer, in the same position.
fn assert_recorded(name: &str, recorded: &Expected, status: u16, mut actual: Value) {
    assert_eq!(status, recorded.status, "{name}");
    let Some(mut expected) = recorded.body.value.clone() else {
        return;
    };
    let recorded_settings = expected.as_object_mut().unwrap().shift_remove("settings");
    let actual_settings = actual.as_object_mut().unwrap().shift_remove("settings");
    match (recorded_settings, actual_settings) {
        (None, None) => {}
        (Some(_), Some(snapshot)) => assert_eq!(snapshot["version"], MARKER_VERSION, "{name}"),
        _ => panic!("{name}: the reply does not answer with a snapshot as recorded"),
    }
    if let Some(recorded) = expected.get_mut("linkUrl")
        && recorded
            .as_str()
            .is_some_and(|recorded| is_recorded_link(&actual["linkUrl"], recorded))
    {
        *recorded = actual["linkUrl"].clone();
    }
    assert_eq!(actual, expected, "{name}");
}

// Replays every Telegram request of a recorded scenario, with the body
// variants of the recorder, against the recorded answers.
async fn replay(name: &str, scenario: &str, golden: &str, answers: usize) {
    let scenario: Scenario = garcon_js::json::from_str(scenario).unwrap();
    let mut golden: Value = garcon_js::json::from_str(golden).unwrap();
    // The replay appends cases that are not HTTP steps, such as the disk snapshot.
    golden["cases"]
        .as_array_mut()
        .unwrap()
        .retain(|case| case["expected"].get("status").is_some());
    let golden: Golden = serde_json::from_value(golden).unwrap();
    let root = tempfile::tempdir().unwrap();
    let config = root.path().join("config");
    std::fs::create_dir_all(&config).unwrap();
    for (path, content) in &scenario.server.files {
        assert_eq!(path, "config/notifications.json");
        std::fs::write(config.join("notifications.json"), content).unwrap();
    }
    let fixture = fixture(&config, &root.path().join("workspace"), Delivery::new()).await;
    let recorded = |name: &str| golden.cases.iter().find(|case| case.name == name);
    let telegram: Vec<_> = scenario
        .steps
        .iter()
        .filter(|step| step.http.path.starts_with("/api/v1/app/telegram/"))
        .collect();
    let mut replayed = 0;
    for step in &telegram {
        let (method, path) = (step.http.method.as_str(), step.http.path.as_str());
        let recorded = &recorded(&step.name).unwrap().expected;
        // A method the route does not serve is the router's answer.
        let mounted = fixture.routes.get(path).is_some_and(|methods| {
            methods.contains_key(&Method::from_bytes(method.as_bytes()).unwrap())
        });
        if !mounted {
            assert_eq!(recorded.status, 404, "{}", step.name);
            continue;
        }
        let sent = step.http.json.as_ref().map_or(Sent::None, Sent::Json);
        let (status, actual) = call(&fixture.routes, method, path, sent).await;
        assert_recorded(&step.name, recorded, status, actual);
        replayed += 1;
    }
    let text = Value::Object(Map::from_iter([(
        "text".to_owned(),
        Value::String("ü 雪 😀 \u{202e} \0".to_owned()),
    )]));
    for (variant, sent) in [
        ("~malformed-json", Sent::Unterminated),
        ("~non-ascii-json", Sent::Json(&text)),
    ] {
        for step in telegram.iter().filter(|step| step.http.json.is_some()) {
            let name = format!("{}{variant}", step.name);
            let (status, actual) =
                call(&fixture.routes, &step.http.method, &step.http.path, sent).await;
            assert_recorded(&name, &recorded(&name).unwrap().expected, status, actual);
            replayed += 1;
        }
    }
    assert_eq!(replayed, answers, "{name}: recorded Telegram answers");
}

#[tokio::test]
async fn unconfigured_telegram_routes_match_the_original_server() {
    LocalSet::new()
        .run_until(async {
            replay(
                "telegram",
                include_str!("../../../../parity/scenarios/telegram.json"),
                include_str!("../../../../parity/golden/telegram.json"),
                29,
            )
            .await
        })
        .await;
}

#[tokio::test]
async fn seeded_telegram_routes_match_the_original_server() {
    LocalSet::new()
        .run_until(async {
            replay(
                "telegram-seeded",
                include_str!("../../../../parity/scenarios/telegram-seeded.json"),
                include_str!("../../../../parity/golden/telegram-seeded.json"),
                14,
            )
            .await
        })
        .await;
}

#[tokio::test]
async fn token_tests_without_a_saved_token_match_the_original_server() {
    LocalSet::new()
        .run_until(async {
            replay(
                "telegram-token-test",
                include_str!("../../../../parity/scenarios/telegram-token-test.json"),
                include_str!("../../../../parity/golden/telegram-token-test.json"),
                9,
            )
            .await
        })
        .await;
}

fn refused(error: &str, code: &str) -> Value {
    serde_json::json!({"error": error, "errorCode": code, "retryable": false, "success": false})
}

#[tokio::test]
async fn configured_routes_save_the_token_link_the_recipient_and_send_the_test_message() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let fixture = fixture(
                &root.path().join("config"),
                &root.path().join("workspace"),
                Delivery::new(),
            )
            .await;
            let routes = &fixture.routes;
            let empty = Value::Object(Default::default());
            let token = |value: &str| {
                Value::Object(Map::from_iter([(
                    "botToken".to_owned(),
                    Value::String(value.to_owned()),
                )]))
            };
            let rejected_body = token("123:rejected");
            let (status, rejected) = call(routes, "PUT", TOKEN, Sent::Json(&rejected_body)).await;
            assert_eq!(status, 400);
            assert_eq!(
                rejected,
                serde_json::json!({
                    "details": "Telegram getMe request failed",
                    "error": "Telegram token test failed",
                    "errorCode": "telegram_token_test_failed",
                    "retryable": false,
                    "success": false,
                })
            );
            assert!(!fixture.telegram.is_configured());

            let saved_body = token(" 123:token ");
            let (status, saved) = call(routes, "PUT", TOKEN, Sent::Json(&saved_body)).await;
            assert_eq!(status, 200);
            assert_eq!(saved["success"], true);
            assert_eq!(saved["settings"]["version"], MARKER_VERSION);
            assert_eq!(saved.as_object().unwrap().len(), 2);
            assert_eq!(fixture.telegram.bot_token(), "123:token");
            assert_eq!(fixture.delivery.token.borrow().as_str(), "123:token");
            assert_eq!(
                fixture.telegram.pending_recipient_link().unwrap().link_code.len(),
                32
            );

            let (status, tested) = call(
                routes,
                "POST",
                "/api/v1/app/telegram/token/test",
                Sent::Json(&empty),
            )
            .await;
            assert_eq!(status, 200);
            assert_eq!(
                tested,
                serde_json::json!({"success": true, "bot": {"id": 123, "username": "Parity_Bot", "firstName": "Parity"}})
            );
            assert_eq!(
                call(routes, "POST", TEST, Sent::None).await,
                (400, refused("Telegram recipient is not linked", "VALIDATION_FAILED"))
            );
            assert_eq!(fixture.delivery.sends.get(), 0);

            for (resolution, success) in [
                (
                    TelegramLinkResolution {
                        recipient: None,
                        next_offset: Some(Number(4.0)),
                    },
                    false,
                ),
                (
                    TelegramLinkResolution {
                        recipient: Some(TelegramResolvedRecipient {
                            chat_id: "4242".into(),
                            username: Some("@Someone".into()),
                            display_name: Some("Some One".into()),
                        }),
                        next_offset: Some(Number(5.0)),
                    },
                    true,
                ),
            ] {
                fixture.delivery.links.borrow_mut().push(resolution);
                let (status, resolved) = call(routes, "POST", RESOLVE, Sent::Json(&empty)).await;
                assert_eq!(status, 200);
                assert_eq!(resolved["success"], success);
                assert_eq!(
                    resolved["error"],
                    if success {
                        Value::Null
                    } else {
                        Value::String("No matching Telegram /start message found yet".into())
                    }
                );
                assert_eq!(resolved["settings"]["version"], MARKER_VERSION);
            }
            assert_eq!(fixture.telegram.recipient_chat_id(), "4242");
            assert!(fixture.telegram.pending_recipient_link().is_none());
            assert_eq!(
                call(routes, "POST", RESOLVE, Sent::Json(&empty)).await,
                (
                    409,
                    refused(
                        "Telegram link expired or changed. Start a new link.",
                        "telegram_link_changed"
                    )
                )
            );

            let (status, sent) = call(routes, "POST", TEST, Sent::None).await;
            assert_eq!(status, 200);
            assert_eq!(sent, serde_json::json!({"success": true}));
            assert_eq!(fixture.delivery.sends.get(), 1);

            for path in ["/api/v1/app/telegram/recipient", TOKEN] {
                let (status, cleared) = call(routes, "DELETE", path, Sent::None).await;
                assert_eq!(status, 200);
                assert_eq!(cleared["success"], true);
                assert_eq!(cleared["settings"]["version"], MARKER_VERSION);
            }
            assert_eq!(fixture.telegram.recipient_chat_id(), "");
            assert!(!fixture.telegram.is_configured());
            assert!(!fixture.delivery.is_configured());
            assert_eq!(
                fixture.settings.snapshot().ui.as_value()["notifications"]["telegram"]["enabled"],
                false
            );
        })
        .await;
}

#[tokio::test]
async fn a_request_that_shutdown_has_ended_neither_reads_telegram_nor_persists() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let fixture = fixture(
                &root.path().join("config"),
                &root.path().join("workspace"),
                Delivery::new(),
            )
            .await;
            let body = |value: &str| {
                Value::Object(Map::from_iter([(
                    "botToken".to_owned(),
                    Value::String(value.to_owned()),
                )]))
            };
            let (status, _) = call(
                &fixture.routes,
                "PUT",
                TOKEN,
                Sent::Json(&body("123:token")),
            )
            .await;
            assert_eq!(status, 200);

            // A link is pending, so a resolve would read Telegram and then persist.
            fixture.requests.close();
            fixture.requests.cancel();
            let empty = Value::Object(Default::default());
            let (status, ended) = call(&fixture.routes, "POST", RESOLVE, Sent::Json(&empty)).await;
            assert_eq!(status, 503);
            assert_eq!(
                ended,
                serde_json::json!({
                    "error": "The server is shutting down",
                    "errorCode": "SERVER_SHUTTING_DOWN",
                    "retryable": true,
                    "success": false,
                })
            );
            assert_eq!(fixture.delivery.sends.get(), 0);
            assert!(fixture.telegram.pending_recipient_link().is_some());
        })
        .await;
}
