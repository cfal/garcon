//! Replays `tests/oracles/telegram-lifecycle.ts` across client disconnects.

use std::{
    cell::{Cell, RefCell},
    future::ready,
    net::SocketAddr,
    path::PathBuf,
    rc::Rc,
    sync::Arc,
    time::Duration,
};

use async_trait::async_trait;
use garcon_base::{subscription::Subscription, tracked_tasks::TrackedTasks};
use garcon_cases::{CaseError, replay, unknown};
use garcon_contract::settings::{
    DEFAULT_REMOTE_FEATURE_SETTINGS, RemoteExecutionDefaults, RemotePathSettings,
    RemoteTelegramStatus, default_execution_defaults,
};
use garcon_http::{
    http_route::{HttpRouteOptions, HttpRouter},
    http_route_types::{AuthenticateHttpRequest, RouteFuture, RouteResponse, ServerPrincipal},
    listener::{HttpRequest, Listener},
    routes::{
        app_settings::{AppSettingsSnapshot, RemoteSettingsSource},
        telegram::{TelegramRouteServices, create_telegram_routes},
    },
};
use garcon_interface::resources::ExecutorResult;
use garcon_js::{SystemClock, json};
use garcon_stores::{
    settings::{LocalSettingsStore, LocalSettingsStoreOptions},
    telegram_settings_store::{
        LocalTelegramSettingsStore,
        testing::{WriteGate, gate_next_store},
    },
};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    task::LocalSet,
};
use tokio_util::{sync::CancellationToken, task::TaskTracker};

use super::{
    TelegramNotifier,
    testing::{TelegramHold, TelegramScript},
};

const SCENARIOS: [&str; 5] = ["resolve", "token", "tokenTest", "test", "recipient"];
const TOKEN: &str = r#"{"botToken":"123:token"}"#;
const WAIT: Duration = Duration::from_secs(3);

struct Snapshot;

#[async_trait(?Send)]
impl RemoteSettingsSource for Snapshot {
    async fn remote_settings_snapshot(&self) -> ExecutorResult<AppSettingsSnapshot> {
        Ok(AppSettingsSnapshot {
            version: 0,
            features: DEFAULT_REMOTE_FEATURE_SETTINGS,
            ui: Default::default(),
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
                by_agent: Default::default(),
            },
            project_base_path: String::new(),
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

struct LocalPrincipal;

impl AuthenticateHttpRequest for LocalPrincipal {
    fn authenticate<'a>(
        &'a self,
        _: &'a HttpRequest,
    ) -> RouteFuture<'a, Result<ServerPrincipal, Box<RouteResponse>>> {
        Box::pin(ready(Ok(ServerPrincipal::Local)))
    }
}

// The Telegram routes on a real listener, with the real notifier and store.
struct Fixture {
    address: SocketAddr,
    script: Rc<TelegramScript>,
    gate: Arc<WriteGate>,
    requests: TrackedTasks,
    writes: TaskTracker,
    // Each request's cancellation, in arrival order: it fires once its client is gone.
    cancellations: Rc<RefCell<Vec<CancellationToken>>>,
    changes: Rc<Cell<usize>>,
    notifications: PathBuf,
    stop: CancellationToken,
    server: tokio::task::JoinHandle<()>,
    // The router keeps the routes' services alive, and the root their files.
    _router: Rc<HttpRouter>,
    _changes: Subscription,
    _root: tempfile::TempDir,
}

impl Fixture {
    async fn open() -> Self {
        let root = tempfile::tempdir().unwrap();
        let config = root.path().join("config");
        let gate = Arc::new(WriteGate::default());
        gate_next_store(Arc::clone(&gate));
        let telegram = Rc::new(
            LocalTelegramSettingsStore::open(&config.to_string_lossy(), Arc::new(SystemClock))
                .await
                .unwrap(),
        );
        let settings = LocalSettingsStore::open(
            &root.path().join("workspace").to_string_lossy(),
            LocalSettingsStoreOptions::default(),
        )
        .await
        .unwrap();
        let script = Rc::new(TelegramScript::default());
        script.answer(
            "getMe",
            json!({"id": 123, "username": "Garcon_bot", "first_name": "Garcon"}),
        );
        let requests = TrackedTasks::default();
        let writes = TaskTracker::new();
        let routes = create_telegram_routes(TelegramRouteServices {
            delivery: Rc::new(TelegramNotifier::with_transport(
                telegram.bot_token(),
                script.clone(),
            )),
            telegram: Rc::clone(&telegram),
            settings,
            remote_settings: Rc::new(Snapshot),
            requests: requests.clone(),
            writes: writes.clone(),
        });
        let router = Rc::new(HttpRouter::new(
            routes,
            HttpRouteOptions {
                base_path: "/fixture".into(),
                auth_disabled: true,
                compression_enabled: false,
                server_instance_id: None,
                shutting_down: Rc::new(Cell::new(false)),
            },
            Rc::new(LocalPrincipal),
        ));
        let changes = Rc::new(Cell::new(0));
        let counted = Rc::clone(&changes);
        let subscription = telegram.subscribe_changes(Rc::new(move || {
            counted.set(counted.get() + 1);
            Ok(())
        }));
        let listener = Listener::bind("127.0.0.1", 0, 1024, 0).await.unwrap();
        let address = SocketAddr::from(([127, 0, 0, 1], listener.local_addr().unwrap().port()));
        let cancellations = Rc::new(RefCell::new(Vec::new()));
        let stop = CancellationToken::new();
        let server = {
            let router = Rc::clone(&router);
            let cancellations = Rc::clone(&cancellations);
            tokio::task::spawn_local(listener.serve(
                move |request, peer| {
                    let router = Rc::clone(&router);
                    cancellations
                        .borrow_mut()
                        .push(request.body().cancellation().clone());
                    async move { router.handle(request, peer).await }
                },
                stop.clone(),
            ))
        };
        Self {
            address,
            script,
            gate,
            requests,
            writes,
            cancellations,
            changes,
            notifications: config.join("notifications.json"),
            stop,
            server,
            _router: router,
            _changes: subscription,
            _root: root,
        }
    }

    // Whether a Telegram handler is still running.
    fn busy(&self) -> bool {
        !self.requests.is_empty() || !self.writes.is_empty()
    }

    async fn close(self) {
        self.stop.cancel();
        self.server.await.unwrap();
    }

    fn secrets(&self) -> Value {
        json::parse(&std::fs::read_to_string(&self.notifications).unwrap()).unwrap()["telegram"]
            .clone()
    }
}

// A request on a connection the test keeps open until it drops the stream.
async fn parked(address: SocketAddr, method: &str, pathname: &str, body: &str) -> TcpStream {
    send(address, method, pathname, body, false).await
}

async fn send(
    address: SocketAddr,
    method: &str,
    pathname: &str,
    body: &str,
    close: bool,
) -> TcpStream {
    let mut socket = TcpStream::connect(address).await.unwrap();
    let request = format!(
        "{method} /fixture/api/v1/app/telegram{pathname} HTTP/1.1\r\nHost: localhost\r\n\
         Content-Type: application/json\r\nContent-Length: {}\r\nConnection: {}\r\n\r\n{body}",
        body.len(),
        if close { "close" } else { "keep-alive" }
    );
    socket.write_all(request.as_bytes()).await.unwrap();
    socket
}

async fn call(address: SocketAddr, method: &str, pathname: &str, body: Option<&str>) -> Value {
    let mut socket = send(address, method, pathname, body.unwrap_or_default(), true).await;
    let mut response = String::new();
    tokio::time::timeout(WAIT, socket.read_to_string(&mut response))
        .await
        .expect("the server answers")
        .unwrap();
    let (head, body) = response.split_once("\r\n\r\n").unwrap();
    assert!(head.starts_with("HTTP/1.1 200 "), "{head}");
    json::parse(body).unwrap()
}

fn start_update(code: &str) -> Value {
    json!([{
        "update_id": 7,
        "message": {
            "text": format!("/start {code}"),
            "chat": {"id": 4242, "type": "private"},
            "from": {"username": "Someone"},
        },
    }])
}

// Stores a token and begins a link. Returns the code of the link.
async fn begin_link(f: &Fixture) -> String {
    call(f.address, "DELETE", "/token", None).await;
    call(f.address, "PUT", "/token", Some(TOKEN)).await;
    let link = call(f.address, "POST", "/recipient/link", None).await;
    let link = link["linkUrl"].as_str().unwrap();
    link[link.find("start=").unwrap() + "start=".len()..].to_owned()
}

async fn link_recipient(f: &Fixture) {
    let code = begin_link(f).await;
    f.script.answer("getUpdates", start_update(&code));
    call(f.address, "POST", "/recipient/resolve", None).await;
}

async fn arrive(promise: impl std::future::Future<Output = ()>) {
    tokio::time::timeout(WAIT, promise)
        .await
        .expect("reached in time");
}

// Sends from a client that disconnects once its handler waits on the held
// reply. Returns whether the handler had already settled.
async fn disconnect_during(
    f: &Fixture,
    method: &str,
    pathname: &str,
    hold: &mut TelegramHold,
    body: &str,
) -> bool {
    let before = f.cancellations.borrow().len();
    let socket = parked(f.address, method, pathname, body).await;
    tokio::time::timeout(WAIT, &mut hold.reached)
        .await
        .expect("the handler parks in Telegram")
        .unwrap();
    let gone = f.cancellations.borrow()[before].clone();
    drop(socket);
    arrive(gone.cancelled()).await;
    !f.busy()
}

// Waits for every handler to settle and reports whether they did.
async fn settles(f: &Fixture) -> bool {
    f.requests.close();
    f.writes.close();
    let idle = async {
        tokio::join!(f.requests.wait(), f.writes.wait());
    };
    tokio::time::timeout(WAIT, idle).await.is_ok()
}

// The scenarios of the oracle. `whileHeld` says whether the handler had
// settled while its client was gone and its reply still held; `afterAnswer`,
// whether it settled once released.
async fn scenario(f: &Fixture, name: &str) -> Value {
    match name {
        "resolve" => {
            let code = begin_link(f).await;
            let mut hold = f.script.hold("getUpdates");
            let changes = f.changes.get();
            disconnect_during(f, "POST", "/recipient/resolve", &mut hold, "").await;
            f.requests.close();
            tokio::time::timeout(WAIT, f.requests.wait())
                .await
                .expect("the disconnected long poll settles before Telegram answers");
            assert_eq!(f.script.dropped("getUpdates"), 1);
            let while_held = !f.busy();
            f.script.answer("getUpdates", start_update(&code));
            hold.release();
            let after_answer = settles(f).await;
            let stored = f.secrets();
            json!({
                "whileHeld": while_held,
                "afterAnswer": after_answer,
                "changes": f.changes.get() - changes,
                "chatId": stored["chatId"],
                "updateOffset": stored["updateOffset"],
            })
        }
        "token" => {
            call(f.address, "DELETE", "/token", None).await;
            let mut hold = f.script.hold("getMe");
            let while_held = disconnect_during(f, "PUT", "/token", &mut hold, TOKEN).await;
            let changes = f.changes.get();
            hold.release();
            let after_answer = settles(f).await;
            let stored = f.secrets();
            json!({
                "whileHeld": while_held,
                "afterAnswer": after_answer,
                "changes": f.changes.get() - changes,
                "botToken": stored["botToken"],
                "pendingLink": !stored["pendingLinkCode"].as_str().unwrap_or_default().is_empty(),
            })
        }
        "tokenTest" => {
            begin_link(f).await;
            let before = f.script.answered("getMe");
            let mut hold = f.script.hold("getMe");
            let while_held = disconnect_during(f, "POST", "/token/test", &mut hold, "{}").await;
            hold.release();
            let after_answer = settles(f).await;
            json!({
                "whileHeld": while_held,
                "afterAnswer": after_answer,
                "getMeAnswered": f.script.answered("getMe") - before,
            })
        }
        "test" => {
            link_recipient(f).await;
            let before = f.script.answered("sendMessage");
            let mut hold = f.script.hold("sendMessage");
            let while_held = disconnect_during(f, "POST", "/test", &mut hold, "").await;
            hold.release();
            let after_answer = settles(f).await;
            json!({
                "whileHeld": while_held,
                "afterAnswer": after_answer,
                "sendMessageAnswered": f.script.answered("sendMessage") - before,
            })
        }
        "recipient" => {
            link_recipient(f).await;
            let mut hold = f.gate.hold_next_write();
            let before = f.cancellations.borrow().len();
            let socket = parked(f.address, "DELETE", "/recipient", "").await;
            tokio::time::timeout(WAIT, &mut hold.reached)
                .await
                .expect("the store write arrives")
                .unwrap();
            let gone = f.cancellations.borrow()[before].clone();
            drop(socket);
            arrive(gone.cancelled()).await;
            let while_held = !f.busy();
            let changes = f.changes.get();
            hold.release();
            let after_answer = settles(f).await;
            json!({
                "whileHeld": while_held,
                "afterAnswer": after_answer,
                "changes": f.changes.get() - changes,
                "chatId": f.secrets()["chatId"],
            })
        }
        _ => unreachable!("the dispatcher names a scenario of the oracle"),
    }
}

#[tokio::test]
async fn disconnecting_aborts_a_held_telegram_long_poll_without_linking() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::open().await;
            assert_eq!(
                scenario(&fixture, "resolve").await,
                json!({
                    "whileHeld": true, "afterAnswer": true, "changes": 0,
                    "chatId": "", "updateOffset": null,
                }),
            );
            fixture.close().await;
        })
        .await;
}

#[test]
fn original_telegram_lifecycle_cases_match() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let stats = replay(
        concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/cases/telegram-lifecycle"
        ),
        |function, args| {
            if function != "telegramLifecycle" {
                return Err(CaseError::unhandled(function));
            }
            let input = unknown(function, args.first())?.into_owned();
            let Some(name) = input["scenario"].as_str() else {
                return Err(CaseError::undeliverable("a scenario name"));
            };
            if !SCENARIOS.contains(&name) {
                return Err(CaseError::undeliverable("a scenario of the oracle"));
            }
            let observation = LocalSet::new().block_on(&runtime, async {
                let fixture = Fixture::open().await;
                let observation = scenario(&fixture, name).await;
                fixture.close().await;
                observation
            });
            Ok(json::from_slice(&serde_json::to_vec(&observation).unwrap()).unwrap())
        },
    );
    assert_eq!(stats.total, SCENARIOS.len());
    assert_eq!(stats.passed, SCENARIOS.len());
    assert_eq!(stats.with_wildcards, 0);
    assert_eq!(stats.known_differences, 1);
}
