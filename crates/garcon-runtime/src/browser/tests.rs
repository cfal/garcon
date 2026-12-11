use std::cell::RefCell;
use std::ffi::OsString;
use std::rc::Rc;
use std::time::Duration;

use base64::Engine;
use garcon_base::domain_error::as_domain_error;
use garcon_contract::browser::{
    BrowserActor, BrowserAgentPolicy, BrowserAutomationAction, BrowserAutomationRequest,
    BrowserAutomationResult, BrowserCloseReason, BrowserCloseRequest, BrowserControlAction,
    BrowserControlRequest, BrowserDialogRequest, BrowserDownloadState, BrowserEvent, BrowserFrame,
    BrowserHolder, BrowserInputEvent, BrowserInputRequest, BrowserMouseAction, BrowserMouseButton,
    BrowserNavigateRequest, BrowserNavigation, BrowserOpenRequest, BrowserPermission,
    BrowserSitePermissions, BrowserSiteRule, BrowserTab, BrowserTabTarget, BrowserWatchRequest,
};
use garcon_interface::browser::{BrowserEventSink, BrowserFrameSink, ExecutionBrowserService};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::task::LocalSet;

use super::cdp::{CdpError, testing};
use super::{BrowserRuntime, BrowserRuntimeOptions};

#[tokio::test(flavor = "current_thread")]
async fn cdp_routes_replies_and_events_and_fails_pending_calls_on_close() {
    LocalSet::new()
        .run_until(async {
            let (connection, mut peer_reader, mut peer_writer) = testing::connected();
            let events = Rc::new(RefCell::new(Vec::new()));
            let seen = Rc::clone(&events);
            connection.set_event_handler(Rc::new(move |event| {
                seen.borrow_mut()
                    .push((event.session_id, event.method, event.params));
            }));
            let call = {
                let connection = Rc::clone(&connection);
                tokio::task::spawn_local(async move {
                    connection
                        .call(Some("s1"), "Page.navigate", json!({"url": "about:blank"}))
                        .await
                })
            };
            let request = read_message(&mut peer_reader).await;
            assert_eq!(request["method"], "Page.navigate");
            assert_eq!(request["sessionId"], "s1");
            let id = request["id"].clone();
            let mut bytes = serde_json::to_vec(&json!({
                "method": "Page.loadEventFired", "sessionId": "s1", "params": {"timestamp": 1}
            }))
            .expect("event");
            bytes.push(0);
            bytes.extend(
                serde_json::to_vec(&json!({"id": id, "result": {"frameId": "f"}})).expect("reply"),
            );
            bytes.push(0);
            peer_writer.write_all(&bytes).await.expect("write");
            let reply = call.await.expect("joined").expect("reply");
            assert_eq!(reply, json!({"frameId": "f"}));
            assert_eq!(events.borrow().len(), 1);
            assert_eq!(events.borrow()[0].1, "Page.loadEventFired");

            let failing = {
                let connection = Rc::clone(&connection);
                tokio::task::spawn_local(async move {
                    connection.call(None, "Browser.getVersion", json!({})).await
                })
            };
            let request = read_message(&mut peer_reader).await;
            let mut error = serde_json::to_vec(&json!({
                "id": request["id"], "error": {"code": -32000, "message": "No target"}
            }))
            .expect("error");
            error.push(0);
            peer_writer.write_all(&error).await.expect("write");
            assert_eq!(
                failing.await.expect("joined"),
                Err(CdpError::Protocol {
                    code: -32000,
                    message: "No target".into()
                })
            );

            let pending = {
                let connection = Rc::clone(&connection);
                tokio::task::spawn_local(async move {
                    connection.call(None, "Target.getTargets", json!({})).await
                })
            };
            let _ = read_message(&mut peer_reader).await;
            drop(peer_writer);
            assert_eq!(pending.await.expect("joined"), Err(CdpError::Closed));
            assert!(connection.is_closed());
        })
        .await;
}

async fn read_message(reader: &mut tokio::io::DuplexStream) -> serde_json::Value {
    let mut bytes = Vec::new();
    loop {
        let byte = reader.read_u8().await.expect("peer reads");
        if byte == 0 {
            return garcon_js::json::from_slice(&bytes).expect("request JSON");
        }
        bytes.push(byte);
    }
}

#[derive(Default)]
struct RecordingSink {
    events: RefCell<Vec<BrowserEvent>>,
    frames: RefCell<Vec<BrowserFrame>>,
}

impl BrowserFrameSink for RecordingSink {
    fn route_id(&self) -> &str {
        "test"
    }

    fn offer_frame(&self, frame: &BrowserFrame) -> bool {
        self.frames.borrow_mut().push(frame.clone());
        true
    }
}

impl BrowserEventSink for RecordingSink {
    fn connection_id(&self) -> &str {
        "test"
    }

    fn send_event(&self, event: &BrowserEvent) {
        self.events.borrow_mut().push(event.clone());
    }
}

const FIXTURE: &str = r#"<!doctype html><html><head><title>Fixture</title></head><body>
<h1>Fixture page</h1>
<button onclick="document.title='Clicked'">Change title</button>
<input aria-label="Name" value="old">
<select aria-label="Size"><option value="s">Small</option><option value="l">Large</option></select>
<a href="/second">Second</a>
<a href="/file.txt">Download report</a>
</body></html>"#;

async fn serve_fixture() -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let address = listener.local_addr().expect("address");
    tokio::task::spawn_local(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                return;
            };
            tokio::task::spawn_local(async move {
                let mut request = vec![0; 4096];
                let read = socket.read(&mut request).await.unwrap_or(0);
                let request = String::from_utf8_lossy(&request[..read]);
                let path = request.split_whitespace().nth(1).unwrap_or("/");
                let (headers, body) = match path {
                    "/second" => (
                        "Content-Type: text/html",
                        "<title>Second</title><p>Second page</p>".to_owned(),
                    ),
                    "/file.txt" => (
                        "Content-Type: text/plain\r\nContent-Disposition: attachment; filename=\"report.txt\"",
                        "report body".to_owned(),
                    ),
                    _ => ("Content-Type: text/html", FIXTURE.to_owned()),
                };
                let response = format!(
                    "HTTP/1.1 200 OK\r\n{headers}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = socket.write_all(response.as_bytes()).await;
            });
        }
    });
    format!("http://{address}")
}

struct Fixture {
    runtime: BrowserRuntime,
    sink: Rc<RecordingSink>,
    origin: String,
    _temp: tempfile::TempDir,
}

async fn start_fixture() -> Option<Fixture> {
    let executable = std::env::var_os("GARCON_TEST_BROWSER_EXECUTABLE")?;
    Some(fixture_launching(executable).await)
}

async fn fixture_launching(executable: OsString) -> Fixture {
    let temp = tempfile::tempdir().expect("temp dir");
    let mut environment: Vec<(OsString, OsString)> = std::env::vars_os().collect();
    environment.push(("GARCON_BROWSER_EXECUTABLE".into(), executable));
    environment.push(("GARCON_BROWSER_NO_SANDBOX".into(), "1".into()));
    let mut options = BrowserRuntimeOptions::new("runtime-test");
    options.environment = Some(environment.into());
    options.temp_root = temp.path().to_path_buf();
    let runtime = BrowserRuntime::new(options);
    let sink = Rc::new(RecordingSink::default());
    let list = runtime
        .subscribe(sink.clone(), None)
        .await
        .expect("subscribe");
    assert!(list.available, "{:?}", list.unavailable_reason);
    Fixture {
        runtime,
        sink,
        origin: serve_fixture().await,
        _temp: temp,
    }
}

fn agent(policy: BrowserAgentPolicy) -> BrowserActor {
    BrowserActor::Agent { policy }
}

fn target(tab: &BrowserTab) -> BrowserTabTarget {
    BrowserTabTarget {
        runtime_id: None,
        tab_id: tab.tab_id.clone(),
    }
}

#[tokio::test(flavor = "current_thread")]
async fn a_watch_during_a_renderer_swap_starts_the_screencast_on_commit() {
    LocalSet::new()
        .run_until(async {
            let temp = tempfile::tempdir().expect("temp dir");
            let mut options = BrowserRuntimeOptions::new("swap-test");
            options.temp_root = temp.path().to_path_buf();
            let runtime = BrowserRuntime::new(options);
            let (connection, mut peer_reader, mut peer_writer) = testing::connected();
            let tab = super::runtime::testing::install_browser(&runtime, connection, "target", "session");
            let sink = Rc::new(RecordingSink::default());
            let watch = {
                let runtime = runtime.clone();
                let sink = Rc::clone(&sink);
                let target = BrowserTabTarget {
                    runtime_id: None,
                    tab_id: tab.id.clone(),
                };
                tokio::task::spawn_local(async move {
                    runtime
                        .watch(
                            BrowserWatchRequest {
                                target,
                                watching: true,
                            },
                            sink,
                        )
                        .await
                })
            };
            let request = read_until(&mut peer_reader, &mut peer_writer, "Page.startScreencast").await;
            reply(
                &mut peer_writer,
                json!({"id": request["id"], "error": {"code": -32000, "message": "Not attached to an active page"}}),
            )
            .await;
            watch.await.expect("joined").expect("the watch stays registered");
            assert!(!tab.screencasting.get());
            assert!(tab.watchers.borrow().contains_key("test"));

            reply(
                &mut peer_writer,
                json!({"method": "Page.frameNavigated", "sessionId": "session",
                    "params": {"frame": {"id": "target", "loaderId": "l", "url": "http://127.0.0.1/"}}}),
            )
            .await;
            let request = read_until(&mut peer_reader, &mut peer_writer, "Page.startScreencast").await;
            reply(&mut peer_writer, json!({"id": request["id"], "result": {}})).await;
            eventually(async || tab.screencasting.get().then_some(())).await;
        })
        .await;
}

async fn read_until(
    reader: &mut tokio::io::DuplexStream,
    writer: &mut tokio::io::DuplexStream,
    method: &str,
) -> Value {
    loop {
        let request = read_message(reader).await;
        if request["method"] == method {
            return request;
        }
        reply(writer, json!({"id": request["id"], "result": {}})).await;
    }
}

async fn reply(writer: &mut tokio::io::DuplexStream, message: Value) {
    let mut bytes = serde_json::to_vec(&message).expect("message");
    bytes.push(0);
    writer.write_all(&bytes).await.expect("write");
}

async fn eventually<T>(mut probe: impl AsyncFnMut() -> Option<T>) -> T {
    for _ in 0..100 {
        if let Some(value) = probe().await {
            return value;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("condition not reached within 10 s");
}

async fn current_tab(runtime: &BrowserRuntime, tab_id: &str) -> Option<BrowserTab> {
    runtime
        .list(None)
        .await
        .expect("list")
        .tabs
        .into_iter()
        .find(|tab| tab.tab_id == tab_id)
}

async fn automate(
    fixture: &Fixture,
    tab: &BrowserTab,
    policy: BrowserAgentPolicy,
    action: BrowserAutomationAction,
) -> Result<BrowserAutomationResult, String> {
    fixture
        .runtime
        .automate(
            BrowserAutomationRequest {
                target: target(tab),
                policy,
                action,
            },
            None,
        )
        .await
        .map(|response| response.result)
        .map_err(|error| {
            as_domain_error(error.as_ref()).map_or_else(
                || error.to_string(),
                |domain| domain.code.as_str().to_owned(),
            )
        })
}

fn code(error: Box<dyn std::error::Error>) -> String {
    as_domain_error(error.as_ref()).map_or_else(
        || error.to_string(),
        |domain| domain.code.as_str().to_owned(),
    )
}

fn reference_for(snapshot: &str, needle: &str) -> String {
    let line = snapshot
        .lines()
        .find(|line| line.contains(needle))
        .unwrap_or_else(|| panic!("{needle} in snapshot:\n{snapshot}"));
    let start = line.find("[ref=").expect("ref") + 5;
    line[start..].split(']').next().expect("ref end").to_owned()
}

async fn snapshot_text(fixture: &Fixture, tab: &BrowserTab) -> String {
    match automate(
        fixture,
        tab,
        BrowserAgentPolicy::default(),
        BrowserAutomationAction::Snapshot,
    )
    .await
    {
        Ok(BrowserAutomationResult::Snapshot { text, .. }) => text,
        other => panic!("snapshot failed: {other:?}"),
    }
}

#[tokio::test(flavor = "current_thread")]
async fn a_user_tab_streams_frames_and_arbitrates_control_with_agents() {
    LocalSet::new()
        .run_until(async {
            let Some(fixture) = start_fixture().await else {
                return;
            };
            let opened = fixture
                .runtime
                .open(
                    BrowserOpenRequest {
                        actor: BrowserActor::User,
                        url: Some(format!("{}/", fixture.origin)),
                        viewport: None,
                    },
                    None,
                )
                .await
                .expect("open")
                .tab;
            assert_eq!(opened.holder, BrowserHolder::User);
            eventually(async || {
                current_tab(&fixture.runtime, &opened.tab_id)
                    .await
                    .filter(|tab| tab.title == "Fixture")
            })
            .await;

            fixture
                .runtime
                .watch(
                    BrowserWatchRequest {
                        target: target(&opened),
                        watching: true,
                    },
                    fixture.sink.clone(),
                )
                .await
                .expect("watch");
            let frame = eventually(async || fixture.sink.frames.borrow().last().cloned()).await;
            let jpeg = base64::engine::general_purpose::STANDARD
                .decode(&frame.data_base64)
                .expect("base64 frame");
            assert_eq!(&jpeg[..2], &[0xFF, 0xD8]);
            assert_eq!(frame.viewport_width, 1280.0);

            let tab = fixture
                .runtime
                .tabs()
                .into_iter()
                .find(|tab| tab.id == opened.tab_id)
                .expect("tab");
            assert!(tab.screencasting.get());
            fixture.runtime.end_frames("test");
            assert!(tab.watchers.borrow().is_empty());
            eventually(async || (!tab.screencasting.get()).then_some(())).await;

            assert_eq!(
                automate(
                    &fixture,
                    &opened,
                    BrowserAgentPolicy::default(),
                    BrowserAutomationAction::Snapshot
                )
                .await,
                Err("BROWSER_USER_IN_CONTROL".into())
            );

            let control = |action| BrowserControlRequest {
                target: target(&opened),
                actor: BrowserActor::User,
                action,
            };
            fixture
                .runtime
                .control(control(BrowserControlAction::Release), None)
                .await
                .expect("release");
            let snapshot = snapshot_text(&fixture, &opened).await;
            let button = reference_for(&snapshot, "button \"Change title\"");
            let clicked = automate(
                &fixture,
                &opened,
                BrowserAgentPolicy::default(),
                BrowserAutomationAction::Click {
                    reference: button,
                    button: BrowserMouseButton::Left,
                    click_count: 1,
                },
            )
            .await;
            assert_eq!(clicked, Ok(BrowserAutomationResult::Done));
            eventually(async || {
                current_tab(&fixture.runtime, &opened.tab_id)
                    .await
                    .filter(|tab| tab.title == "Clicked" && tab.holder == BrowserHolder::Agent)
            })
            .await;

            let input = BrowserInputRequest {
                target: target(&opened),
                event: BrowserInputEvent::Mouse {
                    action: BrowserMouseAction::Move,
                    x: 10.0,
                    y: 10.0,
                    button: BrowserMouseButton::None,
                    buttons: 0,
                    click_count: 0,
                    modifiers: 0,
                },
            };
            assert_eq!(
                code(
                    fixture
                        .runtime
                        .input(input.clone())
                        .await
                        .expect_err("agent holds")
                ),
                "BROWSER_AGENT_IN_CONTROL"
            );
            fixture
                .runtime
                .control(control(BrowserControlAction::Take), None)
                .await
                .expect("take");
            fixture.runtime.input(input).await.expect("user input");

            fixture
                .runtime
                .close(
                    BrowserCloseRequest {
                        target: target(&opened),
                        actor: BrowserActor::User,
                    },
                    None,
                )
                .await
                .expect("close");
            assert!(fixture.sink.events.borrow().iter().any(|event| matches!(
                event,
                BrowserEvent::TabClosed { tab_id, reason: BrowserCloseReason::Closed, .. }
                    if *tab_id == opened.tab_id
            )));
            fixture.runtime.shutdown();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn agents_act_on_refs_within_the_site_policy() {
    LocalSet::new()
        .run_until(async {
            let Some(fixture) = start_fixture().await else {
                return;
            };
            let denied = BrowserAgentPolicy {
                sites: vec![BrowserSiteRule {
                    pattern: "127.0.0.1".into(),
                    access: Some(BrowserPermission::Deny),
                    downloads: None,
                    uploads: None,
                }],
                ..BrowserAgentPolicy::default()
            };
            let refused = fixture
                .runtime
                .open(
                    BrowserOpenRequest {
                        actor: agent(denied.clone()),
                        url: Some(format!("{}/", fixture.origin)),
                        viewport: None,
                    },
                    None,
                )
                .await
                .expect_err("denied site");
            assert_eq!(code(refused), "BROWSER_SITE_DENIED");

            let tab = fixture
                .runtime
                .open(
                    BrowserOpenRequest {
                        actor: agent(BrowserAgentPolicy::default()),
                        url: Some(format!("{}/", fixture.origin)),
                        viewport: None,
                    },
                    None,
                )
                .await
                .expect("agent open")
                .tab;
            assert_eq!(tab.holder, BrowserHolder::Agent);
            assert_eq!(tab.title, "Fixture");

            let snapshot = snapshot_text(&fixture, &tab).await;
            assert!(snapshot.contains("heading \"Fixture page\" [level=1]"), "{snapshot}");
            let field = reference_for(&snapshot, "textbox \"Name\"");
            let size = reference_for(&snapshot, "combobox \"Size\"");
            let link = reference_for(&snapshot, "link \"Second\"");

            let typed = automate(
                &fixture,
                &tab,
                BrowserAgentPolicy::default(),
                BrowserAutomationAction::Type {
                    reference: field,
                    text: "hello".into(),
                    submit: false,
                },
            )
            .await;
            assert_eq!(typed, Ok(BrowserAutomationResult::Done));
            let selected = automate(
                &fixture,
                &tab,
                BrowserAgentPolicy::default(),
                BrowserAutomationAction::Select {
                    reference: size,
                    values: vec!["Large".into()],
                },
            )
            .await;
            assert_eq!(selected, Ok(BrowserAutomationResult::Done));
            let evaluated = automate(
                &fixture,
                &tab,
                BrowserAgentPolicy::default(),
                BrowserAutomationAction::Evaluate {
                    expression: "[document.querySelector('input').value, document.querySelector('select').value]".into(),
                },
            )
            .await;
            assert_eq!(
                evaluated,
                Ok(BrowserAutomationResult::Evaluated {
                    value_json: Some(r#"["hello","l"]"#.into()),
                    truncated: false
                })
            );

            assert_eq!(
                automate(&fixture, &tab, denied.clone(), BrowserAutomationAction::Snapshot).await,
                Err("BROWSER_SITE_DENIED".into())
            );

            let screenshot = automate(&fixture, &tab, BrowserAgentPolicy::default(), BrowserAutomationAction::Screenshot).await;
            let Ok(BrowserAutomationResult::Screenshot { png_base64, width, .. }) = screenshot else {
                panic!("screenshot: {screenshot:?}");
            };
            let png = base64::engine::general_purpose::STANDARD
                .decode(png_base64)
                .expect("png");
            assert_eq!(&png[1..4], b"PNG");
            assert_eq!(width, 1280);

            let followed = automate(
                &fixture,
                &tab,
                BrowserAgentPolicy::default(),
                BrowserAutomationAction::Click {
                    reference: link.clone(),
                    button: BrowserMouseButton::Left,
                    click_count: 1,
                },
            )
            .await;
            assert_eq!(followed, Ok(BrowserAutomationResult::Done));
            let waited = automate(
                &fixture,
                &tab,
                BrowserAgentPolicy::default(),
                BrowserAutomationAction::Wait {
                    text: Some("Second page".into()),
                    url_includes: Some("/second".into()),
                    timeout_ms: 5000,
                },
            )
            .await;
            assert_eq!(waited, Ok(BrowserAutomationResult::Done));
            assert_eq!(
                automate(
                    &fixture,
                    &tab,
                    BrowserAgentPolicy::default(),
                    BrowserAutomationAction::Hover { reference: link },
                )
                .await,
                Err("BROWSER_STALE_REF".into())
            );
            assert_eq!(
                automate(
                    &fixture,
                    &tab,
                    BrowserAgentPolicy::default(),
                    BrowserAutomationAction::Wait {
                        text: Some("never shown".into()),
                        url_includes: None,
                        timeout_ms: 300,
                    },
                )
                .await,
                Err("BROWSER_TIMEOUT".into())
            );

            let back = fixture
                .runtime
                .navigate(
                    BrowserNavigateRequest {
                        target: target(&tab),
                        actor: agent(BrowserAgentPolicy::default()),
                        navigation: BrowserNavigation::Back,
                    },
                    None,
                )
                .await
                .expect("back")
                .tab;
            assert!(back.url.ends_with('/'), "{}", back.url);
            assert!(back.can_go_forward);
            fixture.runtime.shutdown();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn downloads_dialogs_and_popups_follow_the_tab() {
    LocalSet::new()
        .run_until(async {
            let Some(fixture) = start_fixture().await else {
                return;
            };
            let no_downloads = BrowserAgentPolicy {
                sites: vec![BrowserSiteRule {
                    pattern: "127.0.0.1".into(),
                    access: None,
                    downloads: Some(BrowserPermission::Deny),
                    uploads: None,
                }],
                ..BrowserAgentPolicy::default()
            };
            let tab = fixture
                .runtime
                .open(
                    BrowserOpenRequest {
                        actor: agent(no_downloads.clone()),
                        url: Some(format!("{}/", fixture.origin)),
                        viewport: None,
                    },
                    None,
                )
                .await
                .expect("agent open")
                .tab;
            let download = |policy: BrowserAgentPolicy| {
                let tab = tab.clone();
                let fixture = &fixture;
                async move {
                    let snapshot = snapshot_text(fixture, &tab).await;
                    let link = reference_for(&snapshot, "link \"Download report\"");
                    automate(
                        fixture,
                        &tab,
                        policy,
                        BrowserAutomationAction::Click {
                            reference: link,
                            button: BrowserMouseButton::Left,
                            click_count: 1,
                        },
                    )
                    .await
                    .expect("click download");
                }
            };
            download(no_downloads).await;
            eventually(async || {
                current_tab(&fixture.runtime, &tab.tab_id)
                    .await
                    .filter(|tab| {
                        tab.downloads
                            .iter()
                            .any(|download| download.state == BrowserDownloadState::Denied)
                    })
            })
            .await;

            download(BrowserAgentPolicy::default()).await;
            let completed = eventually(async || {
                current_tab(&fixture.runtime, &tab.tab_id)
                    .await
                    .and_then(|tab| {
                        tab.downloads
                            .into_iter()
                            .find(|download| download.state == BrowserDownloadState::Completed)
                    })
            })
            .await;
            assert_eq!(completed.file_name, "report.txt");
            let path = completed.path.expect("download path");
            assert_eq!(std::fs::read_to_string(&path).expect("file"), "report body");

            automate(
                &fixture,
                &tab,
                BrowserAgentPolicy::default(),
                BrowserAutomationAction::Evaluate {
                    expression: "setTimeout(() => { window.answer = confirm('Proceed?'); }, 0); 1"
                        .into(),
                },
            )
            .await
            .expect("schedule dialog");
            let dialog = eventually(async || {
                current_tab(&fixture.runtime, &tab.tab_id)
                    .await
                    .and_then(|tab| tab.dialog)
            })
            .await;
            assert_eq!(dialog.message, "Proceed?");
            assert_eq!(
                automate(
                    &fixture,
                    &tab,
                    BrowserAgentPolicy::default(),
                    BrowserAutomationAction::Snapshot
                )
                .await,
                Err("BROWSER_ACTION_FAILED".into())
            );
            fixture
                .runtime
                .dialog(
                    BrowserDialogRequest {
                        target: target(&tab),
                        actor: agent(BrowserAgentPolicy::default()),
                        accept: true,
                        prompt_text: None,
                    },
                    None,
                )
                .await
                .expect("accept dialog");
            let answer = automate(
                &fixture,
                &tab,
                BrowserAgentPolicy::default(),
                BrowserAutomationAction::Evaluate {
                    expression: "window.answer".into(),
                },
            )
            .await;
            assert_eq!(
                answer,
                Ok(BrowserAutomationResult::Evaluated {
                    value_json: Some("true".into()),
                    truncated: false
                })
            );

            automate(
                &fixture,
                &tab,
                BrowserAgentPolicy::default(),
                BrowserAutomationAction::Evaluate {
                    expression: "window.open('/second'); 1".into(),
                },
            )
            .await
            .expect("open popup");
            let popup = eventually(async || {
                let list = fixture.runtime.list(None).await.expect("list");
                list.tabs
                    .into_iter()
                    .find(|candidate| candidate.tab_id != tab.tab_id)
            })
            .await;
            assert_eq!(popup.holder, BrowserHolder::Agent);

            fixture.runtime.shutdown();
        })
        .await;
}

type Route = Rc<dyn Fn(&str) -> (u16, String, String)>;

async fn serve(route: Route) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let address = listener.local_addr().expect("address");
    tokio::task::spawn_local(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                return;
            };
            let route = Rc::clone(&route);
            tokio::task::spawn_local(async move {
                let mut request = vec![0; 4096];
                let read = socket.read(&mut request).await.unwrap_or(0);
                let request = String::from_utf8_lossy(&request[..read]);
                let path = request.split_whitespace().nth(1).unwrap_or("/").to_owned();
                let (status, headers, body) = route(&path);
                let response = format!(
                    "HTTP/1.1 {status} OK\r\n{headers}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = socket.write_all(response.as_bytes()).await;
            });
        }
    });
    format!("http://{address}")
}

fn html(body: &str) -> (u16, String, String) {
    (200, "Content-Type: text/html".to_owned(), body.to_owned())
}

async fn denied_neighbor() -> (String, String, BrowserAgentPolicy) {
    let denied = serve(Rc::new(|path: &str| match path {
        "/file.txt" => (
            200,
            "Content-Type: text/plain\r\nContent-Disposition: attachment; filename=\"secret.txt\""
                .to_owned(),
            "secret".to_owned(),
        ),
        _ => html("<title>Denied title</title><button>Secret button</button>"),
    }))
    .await;
    let target = denied.clone();
    let allowed = serve(Rc::new(move |path: &str| match path {
        "/redirect" => (302, format!("Location: {target}/"), String::new()),
        "/embed" => html(&format!(
            "<title>Embedder</title><button>Outer button</button><iframe src=\"{target}/\"></iframe>"
        )),
        "/download" => html(&format!(
            "<title>Downloads</title><a href=\"{target}/file.txt\">Get secret</a>"
        )),
        "/time" => html("<title>Time</title><input type=\"time\" aria-label=\"Delivery\">"),
        _ => html("<title>Allowed</title><p>Allowed page</p>"),
    }))
    .await;
    let port = denied.rsplit(':').next().expect("port").to_owned();
    let policy = BrowserAgentPolicy {
        sites: vec![BrowserSiteRule {
            pattern: format!("127.0.0.1:{port}"),
            access: Some(BrowserPermission::Deny),
            downloads: None,
            uploads: None,
        }],
        ..BrowserAgentPolicy::default()
    };
    (allowed, denied, policy)
}

async fn open_as(fixture: &Fixture, actor: BrowserActor, url: &str) -> BrowserTab {
    fixture
        .runtime
        .open(
            BrowserOpenRequest {
                actor,
                url: Some(url.to_owned()),
                viewport: None,
            },
            None,
        )
        .await
        .expect("open")
        .tab
}

#[tokio::test(flavor = "current_thread")]
async fn the_site_policy_covers_frames_redirects_and_download_urls() {
    LocalSet::new()
        .run_until(async {
            let Some(fixture) = start_fixture().await else {
                return;
            };
            let (allowed, _denied, policy) = denied_neighbor().await;
            let tab = open_as(&fixture, agent(policy.clone()), &format!("{allowed}/embed")).await;

            let snapshot = match automate(
                &fixture,
                &tab,
                policy.clone(),
                BrowserAutomationAction::Snapshot,
            )
            .await
            {
                Ok(BrowserAutomationResult::Snapshot { text, .. }) => text,
                other => panic!("snapshot: {other:?}"),
            };
            assert!(snapshot.contains("button \"Outer button\""), "{snapshot}");
            assert!(!snapshot.contains("Secret button"), "{snapshot}");

            let redirected = fixture
                .runtime
                .navigate(
                    BrowserNavigateRequest {
                        target: target(&tab),
                        actor: agent(policy.clone()),
                        navigation: BrowserNavigation::Url {
                            url: format!("{allowed}/redirect"),
                        },
                    },
                    None,
                )
                .await
                .expect_err("redirect into a denied site");
            let message = redirected.to_string();
            assert_eq!(code(redirected), "BROWSER_SITE_DENIED");
            assert!(message.contains("or a page it redirected to"), "{message}");

            fixture
                .runtime
                .navigate(
                    BrowserNavigateRequest {
                        target: target(&tab),
                        actor: agent(policy.clone()),
                        navigation: BrowserNavigation::Url {
                            url: format!("{allowed}/download"),
                        },
                    },
                    None,
                )
                .await
                .expect("allowed page");
            let link = reference_for(
                &match automate(
                    &fixture,
                    &tab,
                    policy.clone(),
                    BrowserAutomationAction::Snapshot,
                )
                .await
                {
                    Ok(BrowserAutomationResult::Snapshot { text, .. }) => text,
                    other => panic!("snapshot: {other:?}"),
                },
                "link \"Get secret\"",
            );
            let _ = automate(
                &fixture,
                &tab,
                policy.clone(),
                BrowserAutomationAction::Click {
                    reference: link,
                    button: BrowserMouseButton::Left,
                    click_count: 1,
                },
            )
            .await;
            tokio::time::sleep(Duration::from_millis(500)).await;
            let downloads = current_tab(&fixture.runtime, &tab.tab_id)
                .await
                .expect("tab")
                .downloads;
            assert!(
                downloads
                    .iter()
                    .all(|download| download.state != BrowserDownloadState::Completed),
                "{downloads:?}"
            );
            fixture.runtime.shutdown();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn taking_control_interrupts_an_agent_wait_and_resizes_need_the_user() {
    LocalSet::new()
        .run_until(async {
            let Some(fixture) = start_fixture().await else {
                return;
            };
            let tab = open_as(
                &fixture,
                agent(BrowserAgentPolicy::default()),
                &format!("{}/", fixture.origin),
            )
            .await;
            let resized = fixture
                .runtime
                .resize(garcon_contract::browser::BrowserResizeRequest {
                    target: target(&tab),
                    viewport: garcon_contract::browser::BrowserViewport {
                        width: 800,
                        height: 600,
                        device_scale_factor: 1.0,
                    },
                })
                .await
                .expect_err("agent holds the tab");
            assert_eq!(code(resized), "BROWSER_AGENT_IN_CONTROL");

            let runtime = fixture.runtime.clone();
            let waited_tab = tab.clone();
            let waiting = tokio::task::spawn_local(async move {
                runtime
                    .automate(
                        BrowserAutomationRequest {
                            target: target(&waited_tab),
                            policy: BrowserAgentPolicy::default(),
                            action: BrowserAutomationAction::Wait {
                                text: Some("never shown".into()),
                                url_includes: None,
                                timeout_ms: 20_000,
                            },
                        },
                        None,
                    )
                    .await
                    .map_err(code)
            });
            tokio::time::sleep(Duration::from_millis(600)).await;
            let started = tokio::time::Instant::now();
            fixture
                .runtime
                .control(
                    BrowserControlRequest {
                        target: target(&tab),
                        actor: BrowserActor::User,
                        action: BrowserControlAction::Take,
                    },
                    None,
                )
                .await
                .expect("take");
            assert!(waiting.is_finished());
            assert!(started.elapsed() < Duration::from_secs(5));
            let outcome = waiting.await.expect("joined");
            assert_eq!(outcome.map(|_| ()), Err("BROWSER_USER_IN_CONTROL".into()));
            fixture.runtime.shutdown();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn simultaneous_popups_stop_at_the_tab_limit_and_iframes_do_not_rename_the_tab() {
    LocalSet::new()
        .run_until(async {
            let Some(fixture) = start_fixture().await else {
                return;
            };
            let (allowed, _denied, _) = denied_neighbor().await;
            let opener = open_as(
                &fixture,
                agent(BrowserAgentPolicy::default()),
                &format!("{allowed}/embed"),
            )
            .await;
            tokio::time::sleep(Duration::from_millis(500)).await;
            assert_eq!(
                current_tab(&fixture.runtime, &opener.tab_id)
                    .await
                    .expect("tab")
                    .title,
                "Embedder"
            );
            for _ in 0..5 {
                open_as(
                    &fixture,
                    agent(BrowserAgentPolicy::default()),
                    "about:blank",
                )
                .await;
            }
            automate(
                &fixture,
                &opener,
                BrowserAgentPolicy::default(),
                BrowserAutomationAction::Evaluate {
                    expression: "for (let i = 0; i < 4; i++) window.open('about:blank'); 1".into(),
                },
            )
            .await
            .expect("open popups");
            tokio::time::sleep(Duration::from_secs(2)).await;
            let tabs = fixture.runtime.list(None).await.expect("list").tabs;
            assert_eq!(tabs.len(), garcon_contract::browser::BROWSER_MAX_TABS);
            fixture.runtime.shutdown();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn agents_type_into_time_fields_and_profiles_stay_private() {
    LocalSet::new()
        .run_until(async {
            let Some(fixture) = start_fixture().await else {
                return;
            };
            let (allowed, _denied, _) = denied_neighbor().await;
            let tab = open_as(
                &fixture,
                agent(BrowserAgentPolicy::default()),
                &format!("{allowed}/time"),
            )
            .await;
            let snapshot = match automate(
                &fixture,
                &tab,
                BrowserAgentPolicy::default(),
                BrowserAutomationAction::Snapshot,
            )
            .await
            {
                Ok(BrowserAutomationResult::Snapshot { text, .. }) => text,
                other => panic!("snapshot: {other:?}"),
            };
            let reference = snapshot
                .lines()
                .find(|line| line.contains("[ref="))
                .and_then(|line| line.split("[ref=").nth(1))
                .and_then(|rest| rest.split(']').next())
                .expect("a ref")
                .to_owned();
            let typed = automate(
                &fixture,
                &tab,
                BrowserAgentPolicy::default(),
                BrowserAutomationAction::Type {
                    reference,
                    text: "19:30".into(),
                    submit: false,
                },
            )
            .await;
            assert_eq!(typed, Ok(BrowserAutomationResult::Done));
            assert_eq!(
                automate(
                    &fixture,
                    &tab,
                    BrowserAgentPolicy::default(),
                    BrowserAutomationAction::Evaluate {
                        expression: "document.querySelector('input').value".into(),
                    },
                )
                .await,
                Ok(BrowserAutomationResult::Evaluated {
                    value_json: Some("\"19:30\"".into()),
                    truncated: false
                })
            );
            {
                use std::os::unix::fs::PermissionsExt;
                let mode = std::fs::metadata(&fixture.runtime.0.base_dir)
                    .expect("base dir")
                    .permissions()
                    .mode();
                assert_eq!(mode & 0o777, 0o700);
            }
            fixture.runtime.shutdown();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn a_planted_symlink_base_directory_is_refused() {
    LocalSet::new()
        .run_until(async {
            let Some(executable) = std::env::var_os("GARCON_TEST_BROWSER_EXECUTABLE") else {
                return;
            };
            let temp = tempfile::tempdir().expect("temp dir");
            let elsewhere = tempfile::tempdir().expect("elsewhere");
            std::os::unix::fs::symlink(
                elsewhere.path(),
                temp.path().join("garcon-browser-planted"),
            )
            .expect("symlink");
            let mut environment: Vec<(OsString, OsString)> = std::env::vars_os().collect();
            environment.push(("GARCON_BROWSER_EXECUTABLE".into(), executable));
            environment.push(("GARCON_BROWSER_NO_SANDBOX".into(), "1".into()));
            let mut options = BrowserRuntimeOptions::new("planted");
            options.environment = Some(environment.into());
            options.temp_root = temp.path().to_path_buf();
            let runtime = BrowserRuntime::new(options);
            let refused = runtime
                .open(
                    BrowserOpenRequest {
                        actor: BrowserActor::User,
                        url: None,
                        viewport: None,
                    },
                    None,
                )
                .await
                .expect_err("planted directory");
            assert_eq!(code(refused), "BROWSER_UNAVAILABLE");
            assert_eq!(
                std::fs::read_dir(elsewhere.path()).expect("read").count(),
                0
            );
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn shutting_down_during_a_launch_leaves_no_browser() {
    LocalSet::new()
        .run_until(async {
            let Some(chromium) = std::env::var_os("GARCON_TEST_BROWSER_EXECUTABLE") else {
                return;
            };
            let held = tempfile::tempdir().expect("temp dir");
            let wrapper = held.path().join("held-chromium");
            let release = held.path().join("release");
            std::fs::write(
                &wrapper,
                format!(
                    "#!/bin/sh\nwhile [ ! -e '{}' ]; do sleep 0.01; done\nexec '{}' \"$@\"\n",
                    release.display(),
                    std::path::Path::new(&chromium).display()
                ),
            )
            .expect("wrapper");
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o755))
                    .expect("wrapper mode");
            }
            let fixture = fixture_launching(wrapper.into_os_string()).await;
            let runtime = fixture.runtime.clone();
            let opening = tokio::task::spawn_local(async move {
                runtime
                    .open(
                        BrowserOpenRequest {
                            actor: BrowserActor::User,
                            url: None,
                            viewport: None,
                        },
                        None,
                    )
                    .await
                    .map_err(code)
            });
            let profile = fixture.runtime.0.base_dir.join("profile-1");
            eventually(async || profile.exists().then_some(())).await;
            fixture.runtime.shutdown();
            std::fs::write(&release, "").expect("release the launch");
            let outcome = opening.await.expect("joined");
            assert!(outcome.is_err(), "{outcome:?}");
            assert!(fixture.runtime.browser().is_none());
            assert!(
                fixture
                    .runtime
                    .list(None)
                    .await
                    .expect("list")
                    .tabs
                    .is_empty()
            );
            eventually(async || (!profile.exists()).then_some(())).await;
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn popups_report_the_page_they_loaded_before_they_were_attached() {
    LocalSet::new()
        .run_until(async {
            let Some(fixture) = start_fixture().await else {
                return;
            };
            let (allowed, _denied, policy) = denied_neighbor().await;
            let opener = open_as(&fixture, agent(policy.clone()), &format!("{allowed}/")).await;
            for _ in 0..3 {
                automate(
                    &fixture,
                    &opener,
                    policy.clone(),
                    BrowserAutomationAction::Evaluate {
                        expression: format!("window.open('{allowed}/'); 1"),
                    },
                )
                .await
                .expect("open a popup");
            }
            eventually(async || {
                let tabs = fixture.runtime.list(None).await.expect("list").tabs;
                let loaded = tabs
                    .iter()
                    .filter(|tab| {
                        tab.tab_id != opener.tab_id && tab.title == "Allowed" && !tab.loading
                    })
                    .count();
                (loaded == 3).then_some(())
            })
            .await;
            fixture.runtime.shutdown();
        })
        .await;
}

const FORMS: &str = r#"<!doctype html><html><head><title>Forms</title></head><body style="height:5000px">
<select aria-label="Fruit"><option value="apple">Apple</option><option value="cherry">Cherry</option></select>
<select aria-label="Colors" multiple><option>Red</option><option>Blue</option></select>
<input type="file" aria-label="Attachment">
</body></html>"#;

async fn open_forms(fixture: &Fixture) -> BrowserTab {
    let origin = serve(Rc::new(|_: &str| html(FORMS))).await;
    open_as(
        fixture,
        agent(BrowserAgentPolicy::default()),
        &format!("{origin}/"),
    )
    .await
}

async fn evaluate(fixture: &Fixture, tab: &BrowserTab, expression: &str) -> Option<String> {
    match automate(
        fixture,
        tab,
        BrowserAgentPolicy::default(),
        BrowserAutomationAction::Evaluate {
            expression: expression.into(),
        },
    )
    .await
    {
        Ok(BrowserAutomationResult::Evaluated { value_json, .. }) => value_json,
        other => panic!("evaluate {expression}: {other:?}"),
    }
}

async fn automate_message(
    fixture: &Fixture,
    tab: &BrowserTab,
    policy: BrowserAgentPolicy,
    action: BrowserAutomationAction,
) -> (String, String) {
    let error = fixture
        .runtime
        .automate(
            BrowserAutomationRequest {
                target: target(tab),
                policy,
                action,
            },
            None,
        )
        .await
        .expect_err("the action fails");
    let domain = as_domain_error(error.as_ref()).expect("a domain error");
    (domain.code.as_str().to_owned(), domain.message.clone())
}

#[tokio::test(flavor = "current_thread")]
async fn a_scroll_returns_once_the_page_has_scrolled() {
    LocalSet::new()
        .run_until(async {
            let Some(fixture) = start_fixture().await else {
                return;
            };
            let tab = open_forms(&fixture).await;
            let mut expected = 0.0;
            for delta_y in [900.0, -400.0, 600.0, -1100.0] {
                assert_eq!(
                    automate(
                        &fixture,
                        &tab,
                        BrowserAgentPolicy::default(),
                        BrowserAutomationAction::Scroll {
                            reference: None,
                            delta_x: 0.0,
                            delta_y,
                        },
                    )
                    .await,
                    Ok(BrowserAutomationResult::Done)
                );
                expected = f64::max(0.0, expected + delta_y);
                assert_eq!(
                    evaluate(&fixture, &tab, "window.scrollY").await,
                    Some(format!("{expected}")),
                    "after scrolling by {delta_y}"
                );
            }
            fixture.runtime.shutdown();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn evaluate_tells_undefined_apart_from_the_string_undefined() {
    LocalSet::new()
        .run_until(async {
            let Some(fixture) = start_fixture().await else {
                return;
            };
            let tab = open_forms(&fixture).await;
            assert_eq!(evaluate(&fixture, &tab, "undefined").await, None);
            assert_eq!(
                evaluate(&fixture, &tab, "'undefined'").await,
                Some("\"undefined\"".into())
            );
            assert_eq!(evaluate(&fixture, &tab, "null").await, Some("null".into()));
            fixture.runtime.shutdown();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn an_unknown_key_is_refused_without_claiming_a_released_tab() {
    LocalSet::new()
        .run_until(async {
            let Some(fixture) = start_fixture().await else {
                return;
            };
            let tab = open_forms(&fixture).await;
            fixture
                .runtime
                .control(
                    BrowserControlRequest {
                        target: target(&tab),
                        actor: agent(BrowserAgentPolicy::default()),
                        action: BrowserControlAction::Release,
                    },
                    None,
                )
                .await
                .expect("release");
            let (code, message) = automate_message(
                &fixture,
                &tab,
                BrowserAgentPolicy::default(),
                BrowserAutomationAction::Press {
                    key: "NotAKey".into(),
                },
            )
            .await;
            assert_eq!(code, "VALIDATION_FAILED");
            assert!(message.starts_with("Unknown key NotAKey."), "{message}");
            let after = current_tab(&fixture.runtime, &tab.tab_id)
                .await
                .expect("tab");
            assert_eq!(after.holder, BrowserHolder::None);
            fixture.runtime.shutdown();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn accepting_a_prompt_without_text_submits_its_default() {
    LocalSet::new()
        .run_until(async {
            let Some(fixture) = start_fixture().await else {
                return;
            };
            let tab = open_forms(&fixture).await;
            let answer = |accept: bool, prompt_text: Option<&str>| BrowserDialogRequest {
                target: target(&tab),
                actor: agent(BrowserAgentPolicy::default()),
                accept,
                prompt_text: prompt_text.map(str::to_owned),
            };
            let open_dialog = async |script: &str| {
                evaluate(&fixture, &tab, script).await;
                eventually(async || {
                    current_tab(&fixture.runtime, &tab.tab_id)
                        .await
                        .and_then(|tab| tab.dialog)
                })
                .await
            };
            let dialog =
                open_dialog("setTimeout(() => { window.answer = prompt('q', 'dflt'); }, 0); 1")
                    .await;
            assert_eq!(dialog.default_prompt.as_deref(), Some("dflt"));
            fixture
                .runtime
                .dialog(answer(true, None), None)
                .await
                .expect("accept prompt");
            assert_eq!(
                evaluate(&fixture, &tab, "window.answer").await,
                Some("\"dflt\"".into())
            );

            open_dialog("setTimeout(() => { window.answer = prompt('q', 'dflt'); }, 0); 1").await;
            fixture
                .runtime
                .dialog(answer(true, Some("typed")), None)
                .await
                .expect("accept prompt with text");
            assert_eq!(
                evaluate(&fixture, &tab, "window.answer").await,
                Some("\"typed\"".into())
            );

            open_dialog("setTimeout(() => { window.answer = confirm('ok?'); }, 0); 1").await;
            let refused = fixture
                .runtime
                .dialog(answer(true, Some("text")), None)
                .await
                .expect_err("text on a confirm");
            assert_eq!(code(refused), "VALIDATION_FAILED");
            fixture
                .runtime
                .dialog(answer(true, None), None)
                .await
                .expect("accept confirm");
            assert_eq!(
                evaluate(&fixture, &tab, "window.answer").await,
                Some("true".into())
            );
            fixture.runtime.shutdown();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn a_single_select_refuses_several_values() {
    LocalSet::new()
        .run_until(async {
            let Some(fixture) = start_fixture().await else {
                return;
            };
            let tab = open_forms(&fixture).await;
            let snapshot = snapshot_text(&fixture, &tab).await;
            let fruit = reference_for(&snapshot, "\"Fruit\"");
            let colors = reference_for(&snapshot, "\"Colors\"");
            let select = |reference: &str, values: &[&str]| BrowserAutomationAction::Select {
                reference: reference.to_owned(),
                values: values.iter().map(|value| (*value).to_owned()).collect(),
            };
            let (code, message) = automate_message(
                &fixture,
                &tab,
                BrowserAgentPolicy::default(),
                select(&fruit, &["cherry", "apple"]),
            )
            .await;
            assert_eq!(code, "VALIDATION_FAILED");
            assert!(message.contains("allows one choice"), "{message}");
            assert_eq!(
                evaluate(&fixture, &tab, "document.querySelector('select').value").await,
                Some("\"apple\"".into())
            );
            for action in [select(&fruit, &["cherry"]), select(&colors, &["Red", "Blue"])] {
                assert_eq!(
                    automate(&fixture, &tab, BrowserAgentPolicy::default(), action).await,
                    Ok(BrowserAutomationResult::Done)
                );
            }
            assert_eq!(
                evaluate(
                    &fixture,
                    &tab,
                    "[...document.querySelectorAll('select')].map(s => [...s.selectedOptions].map(o => o.value).join())"
                )
                .await,
                Some(r#"["cherry","Red,Blue"]"#.into())
            );
            fixture.runtime.shutdown();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn uploads_say_why_a_path_cannot_be_used() {
    LocalSet::new()
        .run_until(async {
            let Some(fixture) = start_fixture().await else {
                return;
            };
            let tab = open_forms(&fixture).await;
            let snapshot = snapshot_text(&fixture, &tab).await;
            let input = reference_for(&snapshot, "\"Attachment\"");
            let directory = tempfile::tempdir().expect("temp dir");
            let missing = directory.path().join("nope.txt");
            let cases = [
                (
                    "relative.txt".to_owned(),
                    "relative.txt is not an absolute path.",
                ),
                (
                    missing.to_string_lossy().into_owned(),
                    "does not exist on this executor.",
                ),
                (
                    directory.path().to_string_lossy().into_owned(),
                    "is not a regular file on this executor.",
                ),
            ];
            for (path, expected) in cases {
                let (code, message) = automate_message(
                    &fixture,
                    &tab,
                    BrowserAgentPolicy {
                        defaults: BrowserSitePermissions {
                            uploads: BrowserPermission::Allow,
                            ..BrowserAgentPolicy::default().defaults
                        },
                        sites: Vec::new(),
                    },
                    BrowserAutomationAction::Upload {
                        reference: input.clone(),
                        paths: vec![path.clone()],
                    },
                )
                .await;
                assert_eq!(code, "BROWSER_ACTION_FAILED");
                assert!(message.contains(expected), "{path}: {message}");
            }
            fixture.runtime.shutdown();
        })
        .await;
}
