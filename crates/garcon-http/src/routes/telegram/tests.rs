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
    http_route_types::{HttpRouteContext, LoggedRouteFailure, RouteBody, ServerPrincipal},
    listener::RequestBody,
};

const TOKEN: &str = "/api/v1/app/telegram/token";
const TEST: &str = "/api/v1/app/telegram/test";
const RESOLVE: &str = "/api/v1/app/telegram/recipient/resolve";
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
    #[serde(flatten)]
    kind: StepKind,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum StepKind {
    Http {
        http: RecordedRequest,
    },
    WebSocket {
        #[serde(rename = "ws")]
        _ws: serde::de::IgnoredAny,
    },
    Restart {
        #[serde(rename = "restart")]
        _restart: bool,
    },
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
    expected: Value,
}

impl Golden {
    fn http_response(&self, name: &str) -> Expected {
        let case = self
            .cases
            .iter()
            .find(|case| case.name == name)
            .unwrap_or_else(|| panic!("missing HTTP golden case {name}"));
        Expected::deserialize(&case.expected)
            .unwrap_or_else(|error| panic!("invalid HTTP golden case {name}: {error}"))
    }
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

struct Delivery {
    token: RefCell<String>,
    identities: BTreeMap<String, (f64, &'static str, &'static str)>,
    links: RefCell<Vec<TelegramLinkResolution>>,
    sends: Cell<usize>,
    delivers: Cell<bool>,
}

impl Delivery {
    fn new() -> Self {
        Self {
            token: RefCell::default(),
            identities: BTreeMap::from([("123:token".to_owned(), (123.0, "Parity_Bot", "Parity"))]),
            links: RefCell::default(),
            sends: Cell::new(0),
            delivers: Cell::new(true),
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
        self.delivers.get()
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
        TelegramSettingsStore::open(&config, Rc::new(SystemClock))
            .await
            .unwrap(),
    );
    let settings = SettingsStore::open(&workspace, SettingsStoreOptions::default())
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

#[derive(Clone, Copy)]
enum Sent<'a> {
    None,
    Json(&'a Value),
    Unterminated,
}

async fn call(routes: &RouteMap<Route>, method: &str, path: &str, sent: Sent<'_>) -> (u16, Value) {
    let response = exchange(routes, method, path, sent).await;
    let status = response.status().as_u16();
    let RouteBody::Buffered(Some(bytes)) = response.into_body() else {
        panic!("{method} {path} answers with JSON");
    };
    (status, garcon_js::json::from_slice(bytes.as_ref()).unwrap())
}

async fn exchange(
    routes: &RouteMap<Route>,
    method: &str,
    path: &str,
    sent: Sent<'_>,
) -> Response<RouteBody> {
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
        .body(RequestBody::new(
            http_body_util::Full::new(Bytes::from(body)),
            CancellationToken::new(),
        ))
        .unwrap();
    let url = request_url(&request).unwrap();
    let peer = "127.0.0.1:1".parse().unwrap();
    invoke_raw_route(
        &routes[path][&method],
        request,
        url,
        HttpRouteContext::new(Some(ServerPrincipal::Local), peer),
    )
    .await
    .unwrap()
}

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

async fn replay(name: &str, scenario: &str, golden: &str, answers: usize) {
    let scenario: Scenario = garcon_js::json::from_str(scenario).unwrap();
    let golden: Golden = garcon_js::json::from_str(golden).unwrap();
    let root = tempfile::tempdir().unwrap();
    let config = root.path().join("config");
    std::fs::create_dir_all(&config).unwrap();
    for (path, content) in &scenario.server.files {
        assert_eq!(path, "config/notifications.json");
        std::fs::write(config.join("notifications.json"), content).unwrap();
    }
    let fixture = fixture(&config, &root.path().join("workspace"), Delivery::new()).await;
    let telegram: Vec<_> = scenario
        .steps
        .iter()
        .filter_map(|step| match &step.kind {
            StepKind::Http { http } if http.path.starts_with("/api/v1/app/telegram/") => {
                Some((step.name.as_str(), http))
            }
            _ => None,
        })
        .collect();
    let mut replayed = 0;
    for &(name, http) in &telegram {
        let (method, path) = (http.method.as_str(), http.path.as_str());
        let recorded = golden.http_response(name);
        let mounted = fixture.routes.get(path).is_some_and(|methods| {
            methods.contains_key(&Method::from_bytes(method.as_bytes()).unwrap())
        });
        if !mounted {
            assert_eq!(recorded.status, 404, "{name}");
            continue;
        }
        let sent = http.json.as_ref().map_or(Sent::None, Sent::Json);
        let (status, actual) = call(&fixture.routes, method, path, sent).await;
        assert_recorded(name, &recorded, status, actual);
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
        for &(name, http) in telegram.iter().filter(|(_, http)| http.json.is_some()) {
            let name = format!("{name}{variant}");
            let recorded = golden.http_response(&name);
            let (status, actual) = call(&fixture.routes, &http.method, &http.path, sent).await;
            assert_recorded(&name, &recorded, status, actual);
            replayed += 1;
        }
    }
    assert_eq!(replayed, answers, "{name}: recorded Telegram answers");
}

#[tokio::test]
async fn pairs_telegram_http_cases_and_traps_across_websocket_restart_and_disk_cases() {
    LocalSet::new()
        .run_until(async {
            let scenario = r#"{"traps":true,"steps":[
                {"name":"before","http":{"method":"POST","path":"/api/v1/app/telegram/test"}},
                {"name":"socket","ws":{"path":"/api/v1/app/telegram/test"}},
                {"name":"restart","restart":true},
                {"name":"after","http":{"method":"POST","path":"/api/v1/app/telegram/token/test","json":{}}}
            ]}"#;
            let unconfigured = refused("Telegram bot token is not configured", "VALIDATION_FAILED");
            let mut token_test = refused("Telegram token test failed", "telegram_token_test_failed");
            token_test["details"] = serde_json::json!("Telegram bot token is not configured");
            let response = |value: &Value| {
                serde_json::json!({"status":400,"body":{"kind":"json","value":value}})
            };
            let golden = serde_json::json!({"cases":[
                {"name":"before","expected":response(&unconfigured)},
                {"name":"socket","expected":{"opened":false,"frames":[]}},
                {"name":"restart","expected":{"files":[]}},
                {"name":"after","expected":response(&token_test)},
                {"name":"socket~unauthenticated","expected":{"opened":false,"frames":[]}},
                {"name":"after~malformed-json","expected":response(&refused("Malformed JSON", "VALIDATION_FAILED"))},
                {"name":"after~non-ascii-json","expected":response(&token_test)},
                {"name":"disk-snapshot","expected":{"files":[]}}
            ]});
            replay("mixed-telegram", scenario, &golden.to_string(), 4).await;
        })
        .await;
}

#[test]
#[should_panic(expected = "invalid HTTP golden case test: missing field `status`")]
fn rejects_a_telegram_http_golden_case_without_a_status() {
    let golden: Golden = garcon_js::json::from_str(
        r#"{"cases":[{"name":"test","expected":{"body":{"kind":"json","value":{}}}}]}"#,
    )
    .unwrap();
    golden.http_response("test");
}

#[tokio::test]
async fn unconfigured_telegram_routes_match_the_original_server() {
    LocalSet::new()
        .run_until(async {
            replay(
                "telegram",
                include_str!("../../../tests/fixtures/scenarios/telegram.json"),
                include_str!("../../../tests/fixtures/golden/telegram.json"),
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
                include_str!("../../../tests/fixtures/scenarios/telegram-seeded.json"),
                include_str!("../../../tests/fixtures/golden/telegram-seeded.json"),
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
                include_str!("../../../tests/fixtures/scenarios/telegram-token-test.json"),
                include_str!("../../../tests/fixtures/golden/telegram-token-test.json"),
                9,
            )
            .await
        })
        .await;
}

fn refused(error: &str, code: &str) -> Value {
    serde_json::json!({"error": error, "errorCode": code, "retryable": false, "success": false})
}

#[test]
fn the_test_reply_picks_its_status_from_the_cause_and_follows_the_policy() {
    use garcon_base::errors::ErrorInput;

    use crate::route_error::json_error_from_unknown;

    type Case = (fn() -> std::io::Error, StatusCode);
    let cases: [Case; 4] = [
        (
            || std::io::Error::other("Telegram rejected the request"),
            StatusCode::BAD_REQUEST,
        ),
        (
            || std::io::Error::other("the bot token was refused"),
            StatusCode::BAD_REQUEST,
        ),
        (
            || std::io::Error::other("upstream did not answer"),
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
        (
            || {
                let root = tempfile::tempdir().unwrap();
                std::fs::read(root.path().join("missing")).unwrap_err()
            },
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
    ];
    for (make, status) in cases {
        let direct = json_error_from_unknown(ErrorInput::Error(&make()), Some(status), None, None);
        let reply = reply_to_test(Err(make().into())).unwrap();
        assert_eq!(reply.status(), status);
        assert_eq!(reply.headers(), direct.headers());
        let policy_body: &[u8] = direct.body();
        assert_eq!(reply.body().as_deref(), Some(policy_body));
    }
    let plain = RouteError::reported(Box::new(LoggedRouteFailure))
        .into_response()
        .unwrap();
    let reply = reply_to_test(Err(Box::new(LoggedRouteFailure))).unwrap();
    assert_eq!(reply.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(reply.body(), plain.body());
    assert_eq!(reply.headers(), plain.headers());
}

#[tokio::test]
async fn a_corrupt_stored_file_is_reported_and_any_other_failure_takes_the_400_hint() {
    use garcon_base::{
        errors::ErrorInput,
        json_file_store::{JsonFileStore, ReadJsonStateError},
    };

    use crate::route_error::json_error_from_unknown;

    let root = tempfile::tempdir().unwrap();
    let file = root.path().join("telegram.json");
    tokio::fs::write(&file, "{broken").await.unwrap();
    let store = JsonFileStore::default();
    let read_corrupt = store
        .read_json_state_file(&file, || (), |_| Ok(()))
        .await
        .unwrap_err();
    let ReadJsonStateError::Corrupt(bare_corrupt) = store
        .read_json_state_file(&file, || (), |_| Ok(()))
        .await
        .unwrap_err()
    else {
        panic!("a quarantined state file reads as corrupt");
    };
    let corrupt: [(&str, Box<dyn std::error::Error>); 2] = [
        ("read corrupt", Box::new(read_corrupt)),
        ("bare corrupt", Box::new(bare_corrupt)),
    ];
    for (shape, error) in corrupt {
        let reply = reply_or_corrupt(Err(error)).unwrap();
        assert_eq!(reply.status(), StatusCode::INTERNAL_SERVER_ERROR, "{shape}");
        assert_eq!(
            reply.body().as_deref(),
            Some(br#"{"success":false,"error":"Internal server error","errorCode":"INTERNAL_ERROR","retryable":true}"#.as_slice()),
            "{shape}"
        );
    }
    let plain = RouteError::reported(Box::new(LoggedRouteFailure))
        .into_response()
        .unwrap();
    let reply = reply_or_corrupt(Err(Box::new(LoggedRouteFailure))).unwrap();
    assert_eq!(reply.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(reply.headers(), plain.headers());
    assert_eq!(reply.body(), plain.body());

    let cause = std::fs::read(root.path().join("missing")).unwrap_err();
    let direct = json_error_from_unknown(
        ErrorInput::Error(&cause),
        Some(StatusCode::BAD_REQUEST),
        None,
        None,
    );
    let reply = reply_or_corrupt(Err(cause.into())).unwrap();
    assert_eq!(reply.status(), StatusCode::BAD_REQUEST);
    assert_eq!(reply.headers(), direct.headers());
    let policy_body: &[u8] = direct.body();
    assert_eq!(reply.body().as_deref(), Some(policy_body));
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

#[test]
fn a_persist_panic_answers_the_unhandled_route_error_and_logs_once() {
    use garcon_base::panic_containment::test_fault;

    use crate::listener::panic_child;

    if let Some(stderr) = panic_child::stderr_of(
        "routes::telegram::tests::a_persist_panic_answers_the_unhandled_route_error_and_logs_once",
    ) {
        let logged = panic_child::report(
            "[lib:http-route] Unhandled route error",
            "http.telegram.persist panicked: test fault at http.telegram.persist",
        );
        assert_eq!(stderr.matches(&logged).count(), 1, "{stderr}");
        assert_eq!(
            stderr.matches("Unhandled route error").count(),
            1,
            "{stderr}"
        );
        assert_eq!(panic_child::backtraces(&stderr), 1, "{stderr}");
        assert!(!stderr.contains("[panic]"), "{stderr}");
        return;
    }
    panic_child::run_local(async {
        let root = tempfile::tempdir().unwrap();
        let fixture = fixture(
            &root.path().join("config"),
            &root.path().join("workspace"),
            Delivery::new(),
        )
        .await;
        let token = Value::Object(Map::from_iter([(
            "botToken".to_owned(),
            Value::String("123:token".to_owned()),
        )]));
        assert_eq!(
            call(&fixture.routes, "PUT", TOKEN, Sent::Json(&token))
                .await
                .0,
            200
        );
        let unmatched = || TelegramLinkResolution {
            recipient: None,
            next_offset: Some(Number(4.0)),
        };
        let empty = Value::Object(Default::default());

        fixture.delivery.links.borrow_mut().push(unmatched());
        let armed = test_fault::arm_once("http.telegram.persist");
        assert_eq!(
            call(&fixture.routes, "POST", RESOLVE, Sent::Json(&empty)).await,
            (
                500,
                serde_json::json!({
                    "success": false,
                    "error": "Internal server error",
                    "errorCode": "INTERNAL_ERROR",
                    "retryable": true,
                })
            )
        );
        drop(armed);

        fixture.delivery.links.borrow_mut().push(unmatched());
        let (status, resolved) = call(&fixture.routes, "POST", RESOLVE, Sent::Json(&empty)).await;
        assert_eq!(
            (status, &resolved["success"]),
            (200, &Value::Bool(false)),
            "{resolved}"
        );
    });
}

const TELEGRAM_REFUSALS: [(StatusCode, &str); 6] = [
    (
        StatusCode::BAD_REQUEST,
        r#"{"success":false,"error":"Telegram bot token is not configured","errorCode":"VALIDATION_FAILED","retryable":false}"#,
    ),
    (
        StatusCode::BAD_REQUEST,
        r#"{"success":false,"error":"botToken is required","errorCode":"telegram_bot_token_required","retryable":false}"#,
    ),
    (
        StatusCode::BAD_REQUEST,
        r#"{"success":false,"error":"Telegram token test failed","errorCode":"telegram_token_test_failed","retryable":false,"details":"Telegram getMe request failed"}"#,
    ),
    (
        StatusCode::CONFLICT,
        r#"{"success":false,"error":"Telegram link expired or changed. Start a new link.","errorCode":"telegram_link_changed","retryable":false}"#,
    ),
    (
        StatusCode::BAD_REQUEST,
        r#"{"success":false,"error":"Telegram recipient is not linked","errorCode":"VALIDATION_FAILED","retryable":false}"#,
    ),
    (
        StatusCode::BAD_GATEWAY,
        r#"{"success":false,"error":"Telegram delivery failed. Check your bot token and linked recipient.","errorCode":"telegram_delivery_failed","retryable":false}"#,
    ),
];

struct Refusal {
    status: StatusCode,
    headers: http::HeaderMap,
    body: String,
}

async fn refusal(routes: &RouteMap<Route>, method: &str, path: &str, sent: Sent<'_>) -> Refusal {
    let response = exchange(routes, method, path, sent).await;
    let RouteBody::Buffered(Some(body)) = response.body() else {
        panic!("{method} {path} answers with JSON");
    };
    Refusal {
        status: response.status(),
        headers: response.headers().clone(),
        body: String::from_utf8(body.to_vec()).unwrap(),
    }
}

#[tokio::test]
async fn telegram_refusals_keep_their_reply_bytes_status_and_headers() {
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
            let token = |value: &str| serde_json::json!({ "botToken": value });
            let (blank, rejected, accepted) =
                (token("  "), token("123:rejected"), token("123:token"));
            let empty = serde_json::json!({});
            let mut refusals = vec![
                refusal(routes, "POST", TEST, Sent::None).await,
                refusal(routes, "PUT", TOKEN, Sent::Json(&blank)).await,
                refusal(routes, "PUT", TOKEN, Sent::Json(&rejected)).await,
                refusal(routes, "POST", RESOLVE, Sent::Json(&empty)).await,
            ];
            assert_eq!(
                call(routes, "PUT", TOKEN, Sent::Json(&accepted)).await.0,
                200
            );
            refusals.push(refusal(routes, "POST", TEST, Sent::None).await);
            fixture
                .delivery
                .links
                .borrow_mut()
                .push(TelegramLinkResolution {
                    recipient: Some(TelegramResolvedRecipient {
                        chat_id: "4242".into(),
                        username: Some("@Someone".into()),
                        display_name: Some("Some One".into()),
                    }),
                    next_offset: Some(Number(5.0)),
                });
            assert_eq!(
                call(routes, "POST", RESOLVE, Sent::Json(&empty)).await.0,
                200
            );
            fixture.delivery.delivers.set(false);
            refusals.push(refusal(routes, "POST", TEST, Sent::None).await);
            assert_eq!(refusals.len(), TELEGRAM_REFUSALS.len());
            for (actual, (status, reply)) in refusals.iter().zip(TELEGRAM_REFUSALS) {
                let body = &actual.body;
                assert_eq!(actual.status, status, "{body}");
                assert_eq!(actual.headers.len(), 1, "{:?}", actual.headers);
                assert_eq!(
                    actual.headers[http::header::CONTENT_TYPE],
                    "application/json;charset=utf-8"
                );
                assert_eq!(*body, reply);
            }
            assert_eq!(fixture.delivery.sends.get(), 1);
        })
        .await;
}

#[test]
fn token_reader_trims_only_strings_and_preserves_the_saved_token_fallback() {
    for input in [
        Value::Null,
        serde_json::json!({}),
        serde_json::json!({"botToken":5}),
        serde_json::json!({"botToken":"  "}),
    ] {
        assert!(bot_token(&input).is_none());
    }
    let input = serde_json::json!({"botToken":"  synthetic  ", "other":true});
    assert_eq!(bot_token(&input).as_deref(), Some("synthetic"));
}
