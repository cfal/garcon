use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    path::Path,
    rc::Rc,
};

use bytes::Bytes;
use futures::future::LocalBoxFuture;
use garcon_contract::settings::{
    DEFAULT_REMOTE_FEATURE_SETTINGS, RemoteExecutionDefaults, RemotePathSettings,
    RemoteTelegramStatus, default_execution_defaults,
};
use garcon_interface::resources::ExecutorResult;
use garcon_js::{Number, SystemClock, trim};
use garcon_stores::{
    settings::{SettingsStore, SettingsStoreOptions},
    telegram_settings_store::{
        TelegramBotIdentity, TelegramResolvedRecipient, TelegramTokenSource,
    },
};
use http::{Method, Request};
use indexmap::IndexMap;
use serde::Deserialize;
use serde_json::{Map, Value};
use tokio::{sync::oneshot, task::LocalSet};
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
const LINK: &str = "/api/v1/app/telegram/recipient/link";
const RECIPIENT: &str = "/api/v1/app/telegram/recipient";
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
    store: RefCell<Option<Rc<TelegramSettingsStore>>>,
    identities: BTreeMap<String, (f64, &'static str, &'static str)>,
    links: RefCell<Vec<TelegramLinkResolution>>,
    sends: Cell<usize>,
    delivers: Cell<bool>,
    held_identity: RefCell<Option<(oneshot::Sender<()>, oneshot::Receiver<()>)>>,
}

impl Delivery {
    fn new() -> Self {
        Self {
            store: RefCell::default(),
            identities: BTreeMap::from([("123:token".to_owned(), (123.0, "Parity_Bot", "Parity"))]),
            links: RefCell::default(),
            sends: Cell::new(0),
            delivers: Cell::new(true),
            held_identity: RefCell::default(),
        }
    }
}

#[async_trait(?Send)]
impl TelegramDelivery for Delivery {
    fn is_configured(&self) -> bool {
        self.store
            .borrow()
            .as_ref()
            .is_some_and(|store| store.is_configured())
    }

    async fn send_text(&self, _: TelegramDeliveryTarget, _: &str) -> bool {
        self.sends.set(self.sends.get() + 1);
        self.delivers.get()
    }

    async fn bot_identity(&self, bot_token: Option<&str>) -> ExecutorResult<TelegramBotIdentity> {
        let held = self.held_identity.borrow_mut().take();
        if let Some((entered, release)) = held {
            entered.send(()).unwrap();
            release.await.unwrap();
        }
        let store = self.store.borrow().clone();
        let own = match (bot_token, store) {
            (None, Some(store)) => TelegramTokenSource::read_bot_token(store.as_ref(), None)
                .await?
                .map(|token| token.expose().to_owned())
                .unwrap_or_default(),
            _ => String::new(),
        };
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
        _: &TelegramPendingRecipientLink,
        timeout_seconds: Number,
    ) -> ExecutorResult<TelegramLinkResolution> {
        assert_eq!(timeout_seconds, Number(20.0));
        self.links
            .borrow_mut()
            .pop()
            .ok_or_else(|| "No scripted link resolution".into())
    }
}

#[derive(Clone, Default)]
struct Marker {
    fails: Rc<Cell<bool>>,
    meanwhile: Rc<RefCell<Option<LocalBoxFuture<'static, ()>>>>,
}

#[async_trait(?Send)]
impl RemoteSettingsSource for Marker {
    async fn remote_settings_snapshot(&self) -> ExecutorResult<AppSettingsSnapshot> {
        if self.fails.get() {
            return Err("synthetic snapshot failure".into());
        }
        let meanwhile = self.meanwhile.take();
        if let Some(meanwhile) = meanwhile {
            meanwhile.await;
        }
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
                pending_link_id: None,
                revision: 0,
                storage_unavailable: false,
                bot_token_unreadable: false,
            },
        })
    }
}

struct Fixture {
    routes: RouteMap<Route>,
    delivery: Rc<Delivery>,
    telegram: Rc<TelegramSettingsStore>,
    settings: Rc<SettingsStore>,
    remote_settings: Marker,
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
    delivery.store.replace(Some(telegram.clone()));
    let requests = TrackedTasks::default();
    let remote_settings = Marker::default();
    let routes = create_telegram_routes(TelegramRouteServices {
        delivery: delivery.clone(),
        telegram: telegram.clone(),
        settings: settings.clone(),
        remote_settings: Rc::new(remote_settings.clone()),
        requests: requests.clone(),
        writes: TaskTracker::new(),
    });
    Fixture {
        routes,
        delivery,
        telegram,
        settings,
        remote_settings,
        requests,
    }
}

fn token_body(fixture: &Fixture, token: &str) -> Value {
    serde_json::json!({"botToken": token, "expectedRevision": fixture.telegram.revision()})
}

fn clear_path(fixture: &Fixture) -> String {
    at_revision(TOKEN, fixture)
}

fn at_revision(path: &str, fixture: &Fixture) -> String {
    format!("{path}?expectedRevision={}", fixture.telegram.revision())
}

fn link_path(fixture: &Fixture) -> String {
    at_revision(LINK, fixture)
}

fn test_path(fixture: &Fixture) -> String {
    at_revision(TEST, fixture)
}

fn recipient_path(fixture: &Fixture) -> String {
    at_revision(RECIPIENT, fixture)
}

fn resolve_path(fixture: &Fixture) -> String {
    match fixture.telegram.pending_recipient_link() {
        Some(pending) => format!("{RESOLVE}?linkId={}", pending.link_id),
        None => RESOLVE.to_owned(),
    }
}

async fn clear_token(fixture: &Fixture) {
    fixture
        .telegram
        .clear_bot_token(fixture.telegram.revision(), async { Ok(()) })
        .await
        .unwrap();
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
        &routes[url.path()][&method],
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
    if let Some(recorded) = expected.get_mut("linkId")
        && recorded
            .as_str()
            .is_some_and(|recorded| recorded.starts_with("{{uuid"))
        && actual["linkId"]
            .as_str()
            .is_some_and(|id| uuid::Uuid::parse_str(id).is_ok())
    {
        *recorded = actual["linkId"].clone();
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
        let route = path.split('?').next().unwrap();
        let mounted = fixture.routes.get(route).is_some_and(|methods| {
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
                {"name":"before","http":{"method":"POST","path":"/api/v1/app/telegram/test?expectedRevision=0"}},
                {"name":"socket","ws":{"path":"/api/v1/app/telegram/test"}},
                {"name":"restart","restart":true},
                {"name":"after","http":{"method":"POST","path":"/api/v1/app/telegram/token/test","json":{"expectedRevision":0}}}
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
                {"name":"after~non-ascii-json","expected":response(&refused("expectedRevision is required", "VALIDATION_FAILED"))},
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
async fn a_token_save_whose_durability_is_unknown_answers_storage_unavailable_every_time() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let config = root.path().join("config");
            let fixture = fixture(&config, &root.path().join("workspace"), Delivery::new()).await;
            let token = token_body(&fixture, "123:token");
            let _fault = garcon_base::json_file_store::testing::fail_next_directory_sync(&config);
            for _ in 0..2 {
                let (status, refused) =
                    call(&fixture.routes, "PUT", TOKEN, Sent::Json(&token)).await;
                assert_eq!(status, 503, "{refused}");
                assert_eq!(refused["errorCode"], "NOTIFICATION_STORAGE_UNAVAILABLE");
                assert_eq!(refused["retryable"], false);
                assert!(!refused.to_string().contains("123:token"));
            }
        })
        .await;
}

fn enabled(fixture: &Fixture) -> Value {
    fixture.settings.snapshot().ui.as_value()["notifications"]["telegram"]["enabled"].clone()
}

fn assert_refresh_required((status, reply): (u16, Value)) {
    assert_eq!(status, 500, "{reply}");
    assert_eq!(reply["errorCode"], "NOTIFICATION_SETTINGS_REFRESH_REQUIRED");
    assert_eq!(reply["retryable"], false);
    assert_eq!(reply["success"], false);
    assert!(!reply.to_string().contains("synthetic"));
}

#[tokio::test]
async fn committed_changes_whose_reply_cannot_be_built_require_a_refresh() {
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
            let token = token_body(&fixture, "123:token");
            fixture.remote_settings.fails.set(true);

            assert_refresh_required(call(routes, "PUT", TOKEN, Sent::Json(&token)).await);
            assert!(fixture.telegram.is_configured());

            assert_refresh_required(call(routes, "POST", &link_path(&fixture), Sent::None).await);
            assert!(fixture.telegram.pending_recipient_link().is_some());

            fixture
                .delivery
                .links
                .borrow_mut()
                .push(TelegramLinkResolution {
                    recipient: Some(TelegramResolvedRecipient {
                        chat_id: "4242".into(),
                        username: None,
                        display_name: None,
                    }),
                    next_offset: Some(Number(5.0)),
                });
            let empty = Value::Object(Map::new());
            assert_refresh_required(
                call(routes, "POST", &resolve_path(&fixture), Sent::Json(&empty)).await,
            );
            assert_eq!(fixture.telegram.recipient_chat_id(), "4242");

            let recipient = recipient_path(&fixture);
            assert_refresh_required(call(routes, "DELETE", &recipient, Sent::None).await);
            assert_eq!(fixture.telegram.recipient_chat_id(), "");

            assert_refresh_required(
                call(routes, "DELETE", &clear_path(&fixture), Sent::None).await,
            );
            assert!(!fixture.telegram.is_configured());
        })
        .await;
}

#[tokio::test]
async fn a_reply_names_the_revision_its_own_change_committed() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let fixture = fixture(
                &root.path().join("config"),
                &root.path().join("workspace"),
                Delivery::new(),
            )
            .await;
            fixture
                .delivery
                .links
                .borrow_mut()
                .push(TelegramLinkResolution {
                    recipient: Some(TelegramResolvedRecipient {
                        chat_id: "4242".into(),
                        username: None,
                        display_name: None,
                    }),
                    next_offset: Some(Number(5.0)),
                });
            let empty = Value::Object(Map::new());
            let token = token_body(&fixture, "123:token");
            assert_superseded_reply(&fixture, "PUT", TOKEN, Sent::Json(&token)).await;
            assert_superseded_reply(&fixture, "POST", &link_path(&fixture), Sent::None).await;
            let linked = call(&fixture.routes, "POST", &link_path(&fixture), Sent::None).await;
            assert_eq!(linked.0, 200);
            let resolve = resolve_path(&fixture);
            assert_superseded_reply(&fixture, "POST", &resolve, Sent::Json(&empty)).await;
            let recipient = recipient_path(&fixture);
            assert_superseded_reply(&fixture, "DELETE", &recipient, Sent::None).await;
            assert_superseded_reply(&fixture, "DELETE", &clear_path(&fixture), Sent::None).await;
        })
        .await;
}

async fn assert_superseded_reply(fixture: &Fixture, method: &str, path: &str, sent: Sent<'_>) {
    let before = fixture.telegram.revision();
    let telegram = fixture.telegram.clone();
    fixture
        .remote_settings
        .meanwhile
        .replace(Some(Box::pin(async move {
            telegram.clear_recipient(telegram.revision()).await.unwrap();
        })));
    let (status, reply) = call(&fixture.routes, method, path, sent).await;
    assert_eq!(status, 200, "{method} {path}: {reply}");
    assert_eq!(reply["success"], true, "{method} {path}: {reply}");
    assert_eq!(reply["telegramRevision"], before + 1, "{method} {path}");
    assert_eq!(fixture.telegram.revision(), before + 2, "{method} {path}");
}

#[tokio::test]
async fn a_token_clear_that_cannot_disable_notifications_keeps_the_token_and_can_be_retried() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let workspace = root.path().join("workspace");
            let fixture = fixture(&root.path().join("config"), &workspace, Delivery::new()).await;
            let token = token_body(&fixture, "123:token");
            let (status, _) = call(&fixture.routes, "PUT", TOKEN, Sent::Json(&token)).await;
            assert_eq!(status, 200);
            let notifications = serde_json::json!({"telegram":{"enabled":true}});
            fixture
                .settings
                .set_ui_settings(&Map::from_iter([(
                    "notifications".to_owned(),
                    notifications,
                )]))
                .await
                .unwrap();
            assert_eq!(enabled(&fixture), true);
            let held = garcon_base::json_file_store::testing::hold_rename(
                &workspace.join("project-settings.json"),
                0,
            );
            held.release
                .send(Err(std::io::Error::other("synthetic rename failure")))
                .unwrap();
            let (status, refused) =
                call(&fixture.routes, "DELETE", &clear_path(&fixture), Sent::None).await;
            assert_eq!(status, 500, "{refused}");
            assert_eq!(refused["errorCode"], "INTERNAL_ERROR");
            assert!(fixture.telegram.is_configured());
            assert_eq!(enabled(&fixture), true);

            let (status, _) =
                call(&fixture.routes, "DELETE", &clear_path(&fixture), Sent::None).await;
            assert_eq!(status, 200);
            assert!(!fixture.telegram.is_configured());
            assert_eq!(enabled(&fixture), false);
        })
        .await;
}

#[tokio::test]
async fn a_token_clear_whose_disable_may_have_been_saved_requires_a_refresh() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let workspace = root.path().join("workspace");
            let fixture = fixture(&root.path().join("config"), &workspace, Delivery::new()).await;
            let token = token_body(&fixture, "123:token");
            let (status, _) = call(&fixture.routes, "PUT", TOKEN, Sent::Json(&token)).await;
            assert_eq!(status, 200);
            fixture
                .settings
                .set_ui_settings(&Map::from_iter([(
                    "notifications".to_owned(),
                    serde_json::json!({"telegram":{"enabled":true}}),
                )]))
                .await
                .unwrap();
            let fault = garcon_base::json_file_store::testing::fail_next_directory_sync(&workspace);
            assert_refresh_required(
                call(&fixture.routes, "DELETE", &clear_path(&fixture), Sent::None).await,
            );
            drop(fault);
            assert!(fixture.telegram.is_configured());
            assert_eq!(enabled(&fixture), false);

            let (status, _) =
                call(&fixture.routes, "DELETE", &clear_path(&fixture), Sent::None).await;
            assert_eq!(status, 200);
            assert!(!fixture.telegram.is_configured());
        })
        .await;
}

#[tokio::test]
async fn a_token_clear_that_only_disables_notifications_requires_a_refresh() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let config = root.path().join("config");
            let fixture = fixture(&config, &root.path().join("workspace"), Delivery::new()).await;
            let token = token_body(&fixture, "123:token");
            let (status, _) = call(&fixture.routes, "PUT", TOKEN, Sent::Json(&token)).await;
            assert_eq!(status, 200);
            fixture
                .settings
                .set_ui_settings(&Map::from_iter([(
                    "notifications".to_owned(),
                    serde_json::json!({"telegram":{"enabled":true}}),
                )]))
                .await
                .unwrap();
            let held = garcon_base::json_file_store::testing::hold_rename(
                &config.join("notifications.json"),
                0,
            );
            held.release
                .send(Err(std::io::Error::other("synthetic rename failure")))
                .unwrap();
            assert_refresh_required(
                call(&fixture.routes, "DELETE", &clear_path(&fixture), Sent::None).await,
            );
            assert!(fixture.telegram.is_configured());
            assert_eq!(enabled(&fixture), false);

            let (status, _) =
                call(&fixture.routes, "DELETE", &clear_path(&fixture), Sent::None).await;
            assert_eq!(status, 200);
            assert!(!fixture.telegram.is_configured());
        })
        .await;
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
            let token = |value: &str| token_body(&fixture, value);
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
            assert_eq!(saved["telegramRevision"], 1);
            assert_eq!(saved.as_object().unwrap().len(), 3);
            assert_eq!(
                TelegramTokenSource::read_bot_token(fixture.telegram.as_ref(), None)
                    .await
                    .unwrap()
                    .unwrap()
                    .expose(),
                "123:token"
            );
            assert!(fixture.delivery.is_configured());
            assert!(fixture.telegram.pending_recipient_link().is_none());
            let (status, linked) = call(routes, "POST", &link_path(&fixture), Sent::None).await;
            assert_eq!(status, 200);
            assert!(is_recorded_link(&linked["linkUrl"], "[..hex:32]"));
            assert_eq!(
                fixture.telegram.pending_recipient_link().unwrap().link_code.len(),
                32
            );

            let token_test = "/api/v1/app/telegram/token/test";
            let revision = fixture.telegram.revision();
            for shown in [revision - 1, revision + 1] {
                let stale = serde_json::json!({"expectedRevision": shown});
                assert_eq!(
                    call(routes, "POST", token_test, Sent::Json(&stale)).await,
                    (
                        409,
                        refused(
                            "Telegram settings changed. Try again.",
                            "NOTIFICATION_SETTINGS_CHANGED"
                        )
                    )
                );
            }
            assert_eq!(
                call(routes, "POST", token_test, Sent::Json(&empty)).await,
                (400, refused("expectedRevision is required", "VALIDATION_FAILED"))
            );
            let shown = serde_json::json!({"expectedRevision": revision});
            let (status, tested) = call(routes, "POST", token_test, Sent::Json(&shown)).await;
            assert_eq!(status, 200);
            assert_eq!(
                tested,
                serde_json::json!({"success": true, "bot": {"id": 123, "username": "Parity_Bot", "firstName": "Parity"}})
            );
            assert_eq!(
                call(routes, "POST", &test_path(&fixture), Sent::None).await,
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
                let (status, resolved) = call(routes, "POST", &resolve_path(&fixture), Sent::Json(&empty)).await;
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
                call(routes, "POST", &resolve_path(&fixture), Sent::Json(&empty)).await,
                (
                    409,
                    refused(
                        "Telegram link expired or changed. Start a new link.",
                        "telegram_link_changed"
                    )
                )
            );

            let (status, sent) = call(routes, "POST", &test_path(&fixture), Sent::None).await;
            assert_eq!(status, 200);
            assert_eq!(sent, serde_json::json!({"success": true}));
            assert_eq!(fixture.delivery.sends.get(), 1);

            let revision = fixture.telegram.revision();
            for shown in [revision - 1, revision + 1] {
                let path = format!("{TEST}?expectedRevision={shown}");
                assert_eq!(
                    call(routes, "POST", &path, Sent::None).await,
                    (
                        409,
                        refused(
                            "Telegram settings changed. Try again.",
                            "NOTIFICATION_SETTINGS_CHANGED"
                        )
                    )
                );
            }
            assert_eq!(
                call(routes, "POST", TEST, Sent::None).await,
                (400, refused("expectedRevision is required", "VALIDATION_FAILED"))
            );
            assert_eq!(fixture.delivery.sends.get(), 1);

            for token in [false, true] {
                let path = if token {
                    clear_path(&fixture)
                } else {
                    recipient_path(&fixture)
                };
                let (status, cleared) = call(routes, "DELETE", &path, Sent::None).await;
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
            let body = |value: &str| token_body(&fixture, value);
            let (status, _) = call(
                &fixture.routes,
                "PUT",
                TOKEN,
                Sent::Json(&body("123:token")),
            )
            .await;
            assert_eq!(status, 200);
            assert_eq!(
                call(&fixture.routes, "POST", &link_path(&fixture), Sent::None)
                    .await
                    .0,
                200
            );

            fixture.requests.close();
            fixture.requests.cancel();
            let empty = Value::Object(Default::default());
            let (status, ended) = call(
                &fixture.routes,
                "POST",
                &resolve_path(&fixture),
                Sent::Json(&empty),
            )
            .await;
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
        let token = token_body(&fixture, "123:token");
        assert_eq!(
            call(&fixture.routes, "PUT", TOKEN, Sent::Json(&token))
                .await
                .0,
            200
        );
        assert_eq!(
            call(&fixture.routes, "POST", &link_path(&fixture), Sent::None)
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
            call(
                &fixture.routes,
                "POST",
                &resolve_path(&fixture),
                Sent::Json(&empty)
            )
            .await,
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
        let (status, resolved) = call(
            &fixture.routes,
            "POST",
            &resolve_path(&fixture),
            Sent::Json(&empty),
        )
        .await;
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
            let token = |value: &str| token_body(&fixture, value);
            let (blank, rejected, accepted) =
                (token("  "), token("123:rejected"), token("123:token"));
            let empty = serde_json::json!({});
            let mut refusals = vec![
                refusal(routes, "POST", &test_path(&fixture), Sent::None).await,
                refusal(routes, "PUT", TOKEN, Sent::Json(&blank)).await,
                refusal(routes, "PUT", TOKEN, Sent::Json(&rejected)).await,
                refusal(routes, "POST", &resolve_path(&fixture), Sent::Json(&empty)).await,
            ];
            assert_eq!(
                call(routes, "PUT", TOKEN, Sent::Json(&accepted)).await.0,
                200
            );
            assert_eq!(
                call(routes, "POST", &link_path(&fixture), Sent::None)
                    .await
                    .0,
                200
            );
            refusals.push(refusal(routes, "POST", &test_path(&fixture), Sent::None).await);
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
                call(routes, "POST", &resolve_path(&fixture), Sent::Json(&empty))
                    .await
                    .0,
                200
            );
            fixture.delivery.delivers.set(false);
            refusals.push(refusal(routes, "POST", &test_path(&fixture), Sent::None).await);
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
    assert_eq!(
        bot_token(&input).as_ref().map(SensitiveString::expose),
        Some("synthetic")
    );
}

#[tokio::test]
async fn a_token_whose_validation_finishes_late_cannot_replace_a_newer_token_or_undo_any_clear() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let mut delivery = Delivery::new();
            delivery
                .identities
                .insert("456:delayed".to_owned(), (456.0, "Delayed_Bot", "Delayed"));
            let fixture = Rc::new(
                fixture(
                    &root.path().join("config"),
                    &root.path().join("workspace"),
                    delivery,
                )
                .await,
            );
            let newer = || TelegramBotIdentity {
                id: Number(789.0),
                username: "newer_bot".into(),
                first_name: "Newer".into(),
            };
            let save_newer = async || {
                let revision = fixture.telegram.revision();
                fixture
                    .telegram
                    .set_bot_token(
                        &SensitiveString::new("789:synthetic-newer".into()),
                        newer(),
                        revision,
                    )
                    .await
                    .unwrap();
            };
            for (competing, kept) in [
                ("replace", Some("789:synthetic-newer")),
                ("clear", None),
                ("save-then-clear", None),
                ("clear-while-unconfigured", None),
            ] {
                let (entered, entry) = oneshot::channel();
                let (release, held) = oneshot::channel();
                fixture
                    .delivery
                    .held_identity
                    .replace(Some((entered, held)));
                let body = token_body(&fixture, "456:delayed");
                let delayed = tokio::task::spawn_local({
                    let fixture = fixture.clone();
                    async move { call(&fixture.routes, "PUT", TOKEN, Sent::Json(&body)).await }
                });
                entry.await.unwrap();
                match competing {
                    "replace" => save_newer().await,
                    "clear" | "clear-while-unconfigured" => clear_token(&fixture).await,
                    _ => {
                        save_newer().await;
                        clear_token(&fixture).await;
                    }
                }
                let expected = fixture.telegram.bot_token_reference();
                release.send(()).unwrap();
                let (status, body) = delayed.await.unwrap();
                assert_eq!(status, 409, "{competing}: {body}");
                assert_eq!(body["errorCode"], "NOTIFICATION_SETTINGS_CHANGED");
                assert_eq!(fixture.telegram.bot_token_reference(), expected);
                let saved =
                    TelegramTokenSource::read_bot_token(fixture.telegram.as_ref(), None).await;
                assert_eq!(
                    saved.unwrap().map(|token| token.expose().to_owned()),
                    kept.map(str::to_owned),
                    "{competing}"
                );
            }
        })
        .await;
}

#[tokio::test]
async fn token_changes_prepared_against_older_settings_are_refused_before_any_effect() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let mut delivery = Delivery::new();
            delivery
                .identities
                .insert("456:other".to_owned(), (456.0, "Other_Bot", "Other"));
            let fixture = fixture(
                &root.path().join("config"),
                &root.path().join("workspace"),
                delivery,
            )
            .await;
            let routes = &fixture.routes;
            for body in [
                serde_json::json!({"botToken": "123:token"}),
                serde_json::json!({"botToken": "123:token", "expectedRevision": -1}),
                serde_json::json!({"botToken": "123:token", "expectedRevision": "0"}),
            ] {
                let (status, refused) = call(routes, "PUT", TOKEN, Sent::Json(&body)).await;
                assert_eq!(status, 400, "{refused}");
                assert_eq!(refused["errorCode"], "VALIDATION_FAILED");
            }
            for query in ["", "?expectedRevision=", "?expectedRevision=-1"] {
                let path = format!("{TOKEN}{query}");
                let (status, refused) = call(routes, "DELETE", &path, Sent::None).await;
                assert_eq!(status, 400, "{refused}");
                assert_eq!(refused["errorCode"], "VALIDATION_FAILED");
            }
            let stale_save = token_body(&fixture, "456:other");
            let stale_clear = clear_path(&fixture);
            let save = token_body(&fixture, "123:token");
            assert_eq!(call(routes, "PUT", TOKEN, Sent::Json(&save)).await.0, 200);
            let notifications = serde_json::json!({"telegram":{"enabled":true}});
            fixture
                .settings
                .set_ui_settings(&Map::from_iter([(
                    "notifications".to_owned(),
                    notifications,
                )]))
                .await
                .unwrap();
            let kept = fixture.telegram.bot_token_reference();
            for (method, path, sent) in [
                ("PUT", TOKEN, Sent::Json(&stale_save)),
                ("DELETE", stale_clear.as_str(), Sent::None),
            ] {
                let (status, refused) = call(routes, method, path, sent).await;
                assert_eq!(status, 409, "{method}: {refused}");
                assert_eq!(refused["errorCode"], "NOTIFICATION_SETTINGS_CHANGED");
                assert_eq!(fixture.telegram.bot_token_reference(), kept);
                assert_eq!(enabled(&fixture), true);
            }
        })
        .await;
}

#[tokio::test]
async fn a_reconciling_read_waits_for_a_token_save_through_validation_and_persistence() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let config = root.path().join("config");
            let fixture =
                Rc::new(fixture(&config, &root.path().join("workspace"), Delivery::new()).await);
            let (entered, entry) = oneshot::channel();
            let (release, held) = oneshot::channel();
            fixture
                .delivery
                .held_identity
                .replace(Some((entered, held)));
            let mut rename = garcon_base::json_file_store::testing::hold_rename(
                &config.join("notifications.json"),
                0,
            );
            let body = token_body(&fixture, "123:token");
            let request = tokio::task::spawn_local({
                let fixture = fixture.clone();
                async move { call(&fixture.routes, "PUT", TOKEN, Sent::Json(&body)).await }
            });
            entry.await.unwrap();
            request.abort();
            assert!(request.await.unwrap_err().is_cancelled());

            let settled = fixture.telegram.changes_settled();
            tokio::pin!(settled);
            assert!(futures::poll!(settled.as_mut()).is_pending());
            release.send(()).unwrap();
            (&mut rename.entered).await.unwrap();
            assert!(futures::poll!(settled.as_mut()).is_pending());
            assert!(!fixture.telegram.is_configured());
            rename.release.send(Ok(())).unwrap();
            settled.await;
            assert!(fixture.telegram.is_configured());
        })
        .await;
}

#[tokio::test]
async fn a_pending_link_from_an_older_file_resolves_only_when_the_request_names_it() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let config = root.path().join("config");
            std::fs::create_dir_all(&config).unwrap();
            let created = garcon_js::to_iso_string(garcon_js::Clock::now_ms(&SystemClock)).unwrap();
            let legacy = serde_json::json!({"version": 1, "telegram": {
                "botToken": "synthetic-legacy-token", "botId": 123, "botUsername": "garcon_bot",
                "pendingLinkCode": "synthetic-code", "pendingLinkCreatedAt": created,
            }});
            std::fs::write(config.join("notifications.json"), legacy.to_string()).unwrap();
            let fixture = fixture(&config, &root.path().join("workspace"), Delivery::new()).await;
            fixture
                .delivery
                .links
                .borrow_mut()
                .push(TelegramLinkResolution {
                    recipient: None,
                    next_offset: Some(Number(4.0)),
                });
            let (status, refused) = call(&fixture.routes, "POST", RESOLVE, Sent::None).await;
            assert_eq!(status, 409, "{refused}");
            assert_eq!(refused["errorCode"], "telegram_link_changed");
            assert_eq!(fixture.delivery.links.borrow().len(), 1);
            let named = resolve_path(&fixture);
            let (status, resolved) = call(&fixture.routes, "POST", &named, Sent::None).await;
            assert_eq!(status, 200, "{resolved}");
            assert!(fixture.delivery.links.borrow().is_empty());
        })
        .await;
}

#[tokio::test]
async fn recipient_changes_prepared_against_another_configuration_are_refused_before_any_effect() {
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
            for (method, path) in [("POST", LINK), ("DELETE", RECIPIENT)] {
                let (status, refused) = call(routes, method, path, Sent::None).await;
                assert_eq!(status, 400, "{refused}");
                assert_eq!(refused["errorCode"], "VALIDATION_FAILED");
            }
            let save = token_body(&fixture, "123:token");
            assert_eq!(call(routes, "PUT", TOKEN, Sent::Json(&save)).await.0, 200);
            let (stale_link, stale_clear) = (link_path(&fixture), recipient_path(&fixture));
            assert_eq!(call(routes, "POST", &stale_link, Sent::None).await.0, 200);
            let stale_resolve = resolve_path(&fixture);
            assert_eq!(
                call(routes, "POST", &link_path(&fixture), Sent::None)
                    .await
                    .0,
                200
            );
            let newer = fixture.telegram.pending_recipient_link().unwrap().link_id;
            fixture
                .delivery
                .links
                .borrow_mut()
                .push(TelegramLinkResolution {
                    recipient: None,
                    next_offset: Some(Number(4.0)),
                });
            for (method, path, code) in [
                ("POST", stale_link.as_str(), "NOTIFICATION_SETTINGS_CHANGED"),
                ("DELETE", &stale_clear, "NOTIFICATION_SETTINGS_CHANGED"),
                ("POST", &stale_resolve, "telegram_link_changed"),
                ("POST", RESOLVE, "telegram_link_changed"),
            ] {
                let (status, refused) = call(routes, method, path, Sent::None).await;
                assert_eq!(status, 409, "{path}: {refused}");
                assert_eq!(refused["errorCode"], code);
                assert_eq!(
                    fixture.telegram.pending_recipient_link().unwrap().link_id,
                    newer
                );
            }
            assert_eq!(fixture.delivery.links.borrow().len(), 1);
        })
        .await;
}
