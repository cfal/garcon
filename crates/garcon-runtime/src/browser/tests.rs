use std::cell::RefCell;
use std::ffi::OsString;
use std::rc::Rc;
use std::time::Duration;

use base64::Engine;
use garcon_contract::browser::{
    BrowserActor, BrowserAgentPolicy, BrowserAutomationAction, BrowserAutomationRequest,
    BrowserAutomationResult, BrowserCloseReason, BrowserCloseRequest, BrowserControlAction,
    BrowserControlRequest, BrowserDialogRequest, BrowserDownloadState, BrowserEvent, BrowserFrame,
    BrowserHolder, BrowserInputEvent, BrowserInputRequest, BrowserMouseAction, BrowserMouseButton,
    BrowserNavigateRequest, BrowserNavigation, BrowserOpenRequest, BrowserPermission,
    BrowserSitePermissions, BrowserSiteRule, BrowserTab, BrowserTabTarget, BrowserWatchRequest,
};
use garcon_interface::{
    browser::{BrowserCall, BrowserEventSink, BrowserFrameSink, ExecutionBrowserService},
    domain_error::as_domain_error,
};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::task::LocalSet;

use super::cdp::{CdpError, testing};
use super::{BrowserRuntime, BrowserRuntimeOptions};

mod select_picker;

#[tokio::test(flavor = "current_thread")]
async fn oversized_reply_does_not_break_another_session() {
    LocalSet::new()
        .run_until(async {
            let (connection, mut reader, mut writer) = testing::connected();
            let peer = async {
                let request = read_message(&mut reader).await;
                let header = format!("{{\"id\":{},\"result\":\"", request["id"]);
                writer.write_all(header.as_bytes()).await.expect("header");
                let chunk = vec![b'x'; 1024 * 1024];
                for _ in 0..65 {
                    if writer.write_all(&chunk).await.is_err() {
                        return;
                    }
                }
                writer.write_all(b"\"}\0").await.expect("end");
                let request = read_message(&mut reader).await;
                assert_eq!(request["sessionId"], "other");
                writer
                    .write_all(format!("{{\"id\":{},\"result\":true}}\0", request["id"]).as_bytes())
                    .await
                    .expect("reply");
            };
            let calls = async {
                assert!(matches!(
                    connection
                        .call(Some("first"), "Runtime.evaluate", json!({}))
                        .await,
                    Err(CdpError::Protocol { .. })
                ));
                assert_eq!(
                    connection
                        .call(Some("other"), "Page.getFrameTree", json!({}))
                        .await,
                    Ok(json!(true))
                );
            };
            tokio::join!(peer, calls);
        })
        .await;
}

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
    environment.retain(|(key, _)| {
        key != "GARCON_BROWSER_EXECUTABLE" && key != "GARCON_BROWSER_NO_SANDBOX"
    });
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
async fn title_storm_coalesces_to_latest_without_delaying_control() {
    LocalSet::new().run_until(async {
        let runtime = BrowserRuntime::new(BrowserRuntimeOptions::new("titles"));
        let (connection,_reader,mut writer) = testing::connected();
        let tab = super::runtime::testing::install_browser(&runtime,connection,"target","session");
        let sink = Rc::new(RecordingSink::default());
        runtime.subscribe(sink.clone(),None).await.unwrap();
        for title in 0..1000 {
            reply(&mut writer,json!({"sessionId":"session","method":"Runtime.bindingCalled","params":{"name":"garconTitleChanged","payload":title.to_string()}})).await;
        }
        eventually(async || (tab.state.borrow().title=="999").then_some(())).await;
        runtime.control(BrowserControlRequest{target:target(&tab.snapshot()),actor:BrowserActor::User,action:BrowserControlAction::Release},None).await.unwrap();
        assert!(sink.events.borrow().len()<10);
        assert!(matches!(sink.events.borrow().last(),Some(BrowserEvent::TabUpdated{tab,..}) if tab.holder==BrowserHolder::None && tab.title=="999"));
        runtime.close_tab_locally(&tab,BrowserCloseReason::Closed);
        tokio::time::sleep(Duration::from_millis(150)).await;
        assert!(matches!(sink.events.borrow().last(),Some(BrowserEvent::TabClosed{..})));
        runtime.shutdown();
    }).await;
}

#[tokio::test(flavor = "current_thread")]
async fn evaluation_rejects_context_replacement_during_authorization() {
    LocalSet::new().run_until(async {
        let runtime = BrowserRuntime::new(BrowserRuntimeOptions::new("evaluation"));
        let (connection,mut reader,mut writer) = testing::connected();
        let tab = super::runtime::testing::install_browser(&runtime,connection,"target","session");
        tab.control(&BrowserActor::User,BrowserControlAction::Release,0).unwrap();
        let created = |id:&str,default:bool| json!({"sessionId":"session","method":"Runtime.executionContextCreated","params":{"context":{"id":1,"uniqueId":id,"auxData":{"isDefault":default,"frameId":"target"}}}});
        reply(&mut writer,created("first",true)).await;
        reply(&mut writer,created("isolated",false)).await;
        let action = runtime.automate(BrowserAutomationRequest {target:target(&tab.snapshot()),policy:Default::default(),action:BrowserAutomationAction::Evaluate{expression:"1".into()}},None);
        let peer = async {
            let tree = |request: &Value| json!({"id":request["id"],"result":{"frameTree":{"frame":{"id":"target","url":"about:blank"}}}});
            let initial = read_message(&mut reader).await;
            reply(&mut writer,tree(&initial)).await;
            let check = read_message(&mut reader).await;
            assert_eq!(check["method"],"Page.getFrameTree");
            assert_eq!(tab.document.borrow().main_context.as_deref(),Some("first"));
            reply(&mut writer,created("replacement",true)).await;
            reply(&mut writer,tree(&check)).await;
        };
        let (result,())=tokio::join!(action,peer);
        assert_eq!(code(result.unwrap_err()),"BROWSER_ACTION_FAILED");
        assert!(tokio::time::timeout(Duration::from_millis(30),read_message(&mut reader)).await.is_err());
        runtime.shutdown();
    }).await;
}

#[tokio::test(start_paused = true)]
async fn evaluation_fences_main_commits_through_authorization_and_reply() {
    LocalSet::new().run_until(async {
        for (main, dispatched) in [(false, false), (true, false), (false, true), (true, true)] {
            let runtime = BrowserRuntime::new(BrowserRuntimeOptions::new("evaluation"));
            let (connection, mut reader, mut writer) = testing::connected();
            let tab = super::runtime::testing::install_browser(&runtime, connection, "target", "session");
            runtime.control(user_control(&tab.snapshot(), BrowserControlAction::Release), None).await.unwrap();
            tab.document.borrow_mut().main_context = Some("first".into());
            let action = runtime.automate(BrowserAutomationRequest {
                target: target(&tab.snapshot()), policy: Default::default(),
                action: BrowserAutomationAction::Evaluate { expression: "1".into() },
            }, None);
            let peer = async {
                let tree = |request: &Value| json!({"id":request["id"],"result":{"frameTree":{"frame":{"id":"target","url":"about:blank"}}}});
                let initial = read_message(&mut reader).await;
                reply(&mut writer, tree(&initial)).await;
                let check = read_message(&mut reader).await;
                assert_eq!(check["method"], "Page.getFrameTree");
                let evaluation = if dispatched {
                    reply(&mut writer, tree(&check)).await;
                    Some(read_message(&mut reader).await)
                } else {
                    None
                };
                let frame = if main { json!({"id":"target","url":"about:blank"}) } else { json!({"id":"child","parentId":"target","url":"about:blank"}) };
                reply(&mut writer, json!({"sessionId":"session","method":"Page.frameAttached","params":{"frameId":"child"}})).await;
                reply(&mut writer, json!({"sessionId":"session","method":"Page.frameNavigated","params":{"frame":frame}})).await;
                reply(&mut writer, json!({"sessionId":"session","method":"Page.frameDetached","params":{"frameId":"child"}})).await;
                if main {
                    reply(&mut writer, json!({"sessionId":"session","method":"Runtime.executionContextCreated","params":{"context":{"id":1,"uniqueId":"first","auxData":{"isDefault":true,"frameId":"target"}}}})).await;
                }
                if !dispatched {
                    reply(&mut writer, tree(&check)).await;
                }
                if !main || dispatched {
                    let eval = match evaluation {
                        Some(eval) => eval,
                        None => tokio::time::timeout(Duration::from_secs(1), read_beside_picker(&mut reader, &mut writer)).await.expect("evaluation dispatched"),
                    };
                    assert_eq!(eval["method"], "Runtime.evaluate");
                    assert_eq!(eval["params"]["uniqueContextId"], "first");
                    reply(&mut writer, json!({"id":eval["id"],"result":{"result":{"value":"1"}}})).await;
                }
            };
            let (result, ()) = tokio::join!(action, peer);
            if main {
                assert_eq!(code(result.unwrap_err()), if dispatched { "BROWSER_ACTION_PARTIAL" } else { "BROWSER_ACTION_FAILED" });
            } else {
                result.expect("child changes leave the main document authorized");
            }
            runtime.shutdown();
        }
    }).await;
}

#[tokio::test(start_paused = true)]
async fn an_abandoned_take_does_not_invalidate_an_outstanding_agent_evaluation() {
    LocalSet::new().run_until(async {
        for cancel in [true, false] {
            let runtime = BrowserRuntime::new(BrowserRuntimeOptions::new("abandoned-take"));
            let (connection, mut reader, mut writer) = testing::connected();
            let tab = super::runtime::testing::install_browser(&runtime, connection, "target", "session");
            tab.control(&BrowserActor::User, BrowserControlAction::Release, 0).unwrap();
            tab.document.borrow_mut().main_context = Some("authorized".into());
            let action = runtime.automate(BrowserAutomationRequest {
                target: target(&tab.snapshot()),
                policy: Default::default(),
                action: BrowserAutomationAction::Evaluate { expression: "123".into() },
            }, None);
            let peer = async {
                for _ in 0..2 {
                    let call = read_message(&mut reader).await;
                    assert_eq!(call["method"], "Page.getFrameTree");
                    reply(&mut writer, json!({"id":call["id"],"result":{"frameTree":{"frame":{"id":"target","url":"about:blank"}}}})).await;
                }
                let evaluation = read_message(&mut reader).await;
                assert_eq!(evaluation["method"], "Runtime.evaluate");
                let signal = tokio_util::sync::CancellationToken::new();
                let options = BrowserCall::CancellableController {
                    check: &|| Ok(BrowserAgentPolicy::default()),
                    signal: signal.clone(),
                };
                let take = runtime.control(BrowserControlRequest {
                    target: target(&tab.snapshot()), actor: BrowserActor::User, action: BrowserControlAction::Take,
                }, Some(options));
                let interrupt = async {
                    eventually(async || tab.handoff().is_some().then_some(())).await;
                    if cancel { signal.cancel(); }
                };
                let (failed, ()) = tokio::join!(take, interrupt);
                let error = failed.unwrap_err();
                let message = &as_domain_error(error.as_ref()).unwrap().message;
                if cancel {
                    assert_eq!(message, "The browser request was cancelled.");
                } else {
                    assert!(message.contains("Browser work is still running"));
                }
                assert!(tab.handoff().is_none());
                assert_eq!(tab.holder(), BrowserHolder::Agent);
                reply(&mut writer, json!({"id":evaluation["id"],"result":{"result":{"value":"123"}}})).await;
            };
            let (response, ()) = tokio::join!(action, peer);
            assert_eq!(response.unwrap().tab.holder, BrowserHolder::Agent);
            runtime.shutdown();
        }
    }).await;
}

#[tokio::test(start_paused = true)]
async fn take_waits_for_evaluate_after_timeout_or_cancellation() {
    LocalSet::new().run_until(async {
        for cancel in [false,true] {
            let runtime = BrowserRuntime::new(BrowserRuntimeOptions::new("handoff"));
            let (connection,mut reader,mut writer) = testing::connected();
            let tab = super::runtime::testing::install_browser(&runtime,connection,"target","session");
            tab.control(&BrowserActor::User,BrowserControlAction::Release,0).unwrap();
            tab.document.borrow_mut().main_context = Some("authorized".into());
            let signal = tokio_util::sync::CancellationToken::new();
            let options = garcon_interface::browser::BrowserCall::Executor(garcon_interface::resources::ExecutorCallOptions {signal: Some(signal.clone()),..Default::default()});
            let action = runtime.automate(BrowserAutomationRequest {target:target(&tab.snapshot()),policy:Default::default(),action:BrowserAutomationAction::Evaluate{expression:"new Promise(()=>{})".into()}},Some(options));
            let peer = async {
                for _ in 0..2 {
                    let call = read_message(&mut reader).await;
                    reply(&mut writer,json!({"id":call["id"],"result":{"frameTree":{"frame":{"id":"target","url":"about:blank"}}}})).await;
                }
                let eval = read_message(&mut reader).await;
                assert_eq!(eval["method"],"Runtime.evaluate");
                assert_eq!(eval["params"]["uniqueContextId"],"authorized");
                if cancel {signal.cancel();}
                eval
            };
            let (result,eval) = tokio::join!(action,peer);
            assert_eq!(code(result.unwrap_err()),if cancel {"BROWSER_ACTION_PARTIAL"} else {"BROWSER_TIMEOUT"});
            let control = |action| runtime.control(BrowserControlRequest{target:target(&tab.snapshot()),actor:BrowserActor::User,action},None);
            assert!(tokio::time::timeout(Duration::from_millis(10),control(BrowserControlAction::Take)).await.is_err());
            let take = control(BrowserControlAction::Take);
            let settle = async {
                tokio::task::yield_now().await;
                assert!(tab.handoff().is_some());
                assert_eq!(tab.holder(),BrowserHolder::Agent);
                assert!(tab.ownership.borrow().agent_policy.is_some());
                assert!(control(BrowserControlAction::Release).await.is_err());
                assert!(runtime.input(BrowserInputRequest{target:target(&tab.snapshot()),event:BrowserInputEvent::Text{text:"blocked".into()}}).await.is_err());
                reply(&mut writer,json!({"id":eval["id"],"result":{}})).await;
            };
            let (taken,())=tokio::join!(take,settle);
            assert_eq!(taken.unwrap().tab.holder,BrowserHolder::User);
            runtime.shutdown();
        }
    }).await;
}

#[tokio::test(flavor = "current_thread")]
async fn snapshot_shares_a_long_frame_url_across_refs() {
    LocalSet::new().run_until(async {
        let Some(fixture) = start_fixture().await else { return; };
        let tab = open_forms(&fixture).await;
        evaluate(&fixture,&tab,"history.replaceState(null,'','/?'+ 'x'.repeat(131072)); document.body.innerHTML='<button>test</button>'.repeat(512);true").await;
        snapshot_text(&fixture,&tab).await;
        let owner = &fixture.runtime.tabs()[0];
        let refs = std::cell::Ref::map(owner.document.borrow(), |document| &document.refs);
        assert!(refs.len() >= 512);
        let url = &refs.values().next().expect("button").frame_url;
        assert!(url.len() >= 131072);
        assert!(refs.values().all(|target| Rc::ptr_eq(&target.frame_url, url)));
        drop(refs);
        fixture.runtime.shutdown();
    }).await;
}

#[tokio::test(flavor = "current_thread")]
async fn user_navigation_reports_load_failure_without_closing_the_tab() {
    LocalSet::new()
        .run_until(async {
            let runtime = BrowserRuntime::new(BrowserRuntimeOptions::new("navigation-test"));
            let (connection, mut reader, mut writer) = testing::connected();
            let tab =
                super::runtime::testing::install_browser(&runtime, connection, "target", "session");
            for error in ["net::ERR_CONNECTION_REFUSED", "net::ERR_ABORTED"] {
                let navigation = runtime.navigate(
                    BrowserNavigateRequest {
                        target: target(&tab.snapshot()),
                        actor: BrowserActor::User,
                        navigation: BrowserNavigation::Url {
                            url: "http://localhost/".into(),
                        },
                    },
                    None,
                );
                let peer = async {
                    let request = read_until(&mut reader, &mut writer, "Page.navigate").await;
                    reply(
                        &mut writer,
                        json!({"id":request["id"],"result":{"errorText":error}}),
                    )
                    .await;
                };
                let (result, ()) = tokio::join!(navigation, peer);
                assert_eq!(
                    code(result.expect_err("load failure")),
                    "BROWSER_ACTION_FAILED"
                );
                assert!(!tab.is_closed());
            }
            runtime.shutdown();
        })
        .await;
}

fn user_control(tab: &BrowserTab, action: BrowserControlAction) -> BrowserControlRequest {
    BrowserControlRequest {
        target: target(tab),
        actor: BrowserActor::User,
        action,
    }
}

#[tokio::test(start_paused = true)]
async fn take_waits_for_navigation_after_caller_loss_and_gates_agent_close() {
    LocalSet::new().run_until(async {
        let runtime = BrowserRuntime::new(BrowserRuntimeOptions::new("navigation"));
        let (connection, mut reader, mut writer) = testing::connected();
        let tab = super::runtime::testing::install_browser(&runtime, connection, "target", "session");
        let control = |action| runtime.control(user_control(&tab.snapshot(), action), None);
        control(BrowserControlAction::Release).await.unwrap();
        let request = BrowserNavigateRequest {
            target: target(&tab.snapshot()),
            actor: agent(Default::default()),
            navigation: BrowserNavigation::Url { url: "http://localhost/".into() },
        };
        let navigating = runtime.clone();
        let pending = tokio::task::spawn_local(async move { navigating.navigate(request, None).await });
        let tree = read_message(&mut reader).await;
        assert_eq!(tree["method"], "Page.getFrameTree");
        reply(&mut writer, json!({"id":tree["id"],"result":{"frameTree":{"frame":{"id":"target","url":"about:blank"}}}})).await;
        let navigation = read_message(&mut reader).await;
        assert_eq!(navigation["method"], "Page.navigate");
        pending.abort();
        assert!(pending.await.unwrap_err().is_cancelled());
        let mut take = std::pin::pin!(control(BrowserControlAction::Take));
        assert!(tokio::time::timeout(Duration::from_millis(10), &mut take).await.is_err());
        assert_eq!(tab.holder(), BrowserHolder::Agent);
        let close = |actor| runtime.close(BrowserCloseRequest { target: target(&tab.snapshot()), actor }, None);
        assert_eq!(code(close(agent(Default::default())).await.unwrap_err()), "BROWSER_AGENT_IN_CONTROL");
        reply(&mut writer, json!({"id":navigation["id"],"result":{}})).await;
        assert_eq!(take.await.unwrap().tab.holder, BrowserHolder::User);
        assert_eq!(code(close(agent(Default::default())).await.unwrap_err()), "BROWSER_USER_IN_CONTROL");
        runtime.shutdown();
    }).await;
}

#[tokio::test(flavor = "current_thread")]
async fn chromium_take_waits_for_abandoned_navigation_response() {
    LocalSet::new()
        .run_until(async {
            let Some(fixture) = start_fixture().await else {
                return;
            };
            let tab = open_as(&fixture, agent(Default::default()), &fixture.origin).await;
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let request = BrowserNavigateRequest {
                target: target(&tab),
                actor: agent(Default::default()),
                navigation: BrowserNavigation::Url {
                    url: format!("http://{}/held", listener.local_addr().unwrap()),
                },
            };
            let receive = async {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut request = [0; 4096];
                assert!(socket.read(&mut request).await.unwrap() > 0);
                socket
            };
            let mut socket = tokio::select! {
                result = fixture.runtime.navigate(request, None) => panic!("early navigation: {result:?}"),
                socket = tokio::time::timeout(Duration::from_secs(10), receive) => socket.unwrap(),
            };
            let mut take = std::pin::pin!(fixture.runtime.control(user_control(&tab, BrowserControlAction::Take), None));
            assert!(tokio::time::timeout(Duration::from_millis(50), &mut take).await.is_err());
            socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok").await.unwrap();
            assert_eq!(take.await.unwrap().tab.holder, BrowserHolder::User);
            fixture.runtime.shutdown();
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn only_user_close_can_interrupt_take() {
    LocalSet::new()
        .run_until(async {
            let runtime = BrowserRuntime::new(BrowserRuntimeOptions::new("close"));
            let (connection, mut reader, mut writer) = testing::connected();
            let tab =
                super::runtime::testing::install_browser(&runtime, connection, "target", "session");
            let control = |action| runtime.control(user_control(&tab.snapshot(), action), None);
            control(BrowserControlAction::Release).await.unwrap();
            let lock = tab.automation.lock().await;
            let mut take = std::pin::pin!(control(BrowserControlAction::Take));
            assert!(
                tokio::time::timeout(Duration::from_millis(10), &mut take)
                    .await
                    .is_err()
            );
            let close = |actor| {
                runtime.close(
                    BrowserCloseRequest {
                        target: target(&tab.snapshot()),
                        actor,
                    },
                    None,
                )
            };
            assert_eq!(
                code(close(agent(Default::default())).await.unwrap_err()),
                "BROWSER_AGENT_IN_CONTROL"
            );
            let peer = async {
                let request = read_message(&mut reader).await;
                assert_eq!(request["method"], "Target.closeTarget");
                reply(
                    &mut writer,
                    json!({"id":request["id"],"result":{"success":true}}),
                )
                .await;
            };
            let (result, ()) = tokio::join!(close(BrowserActor::User), peer);
            assert!(result.unwrap().closed);
            drop(lock);
            assert_eq!(code(take.await.unwrap_err()), "BROWSER_TAB_NOT_FOUND");
            runtime.shutdown();
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn implicit_claims_wait_for_late_agent_close_settlement() {
    LocalSet::new()
        .run_until(async {
            for success in [false, true] {
                let runtime = BrowserRuntime::new(BrowserRuntimeOptions::new("implicit"));
                let (connection, mut reader, mut writer) = testing::connected();
                let tab = super::runtime::testing::install_browser(
                    &runtime,
                    connection.clone(),
                    "target",
                    "session",
                );
                runtime
                    .control(
                        user_control(&tab.snapshot(), BrowserControlAction::Release),
                        None,
                    )
                    .await
                    .unwrap();
                let close = runtime.close(
                    BrowserCloseRequest {
                        target: target(&tab.snapshot()),
                        actor: agent(Default::default()),
                    },
                    None,
                );
                let (result, request) = tokio::join!(close, read_message(&mut reader));
                assert_eq!(code(result.unwrap_err()), "BROWSER_TIMEOUT");
                let input = || {
                    runtime.input(BrowserInputRequest {
                        target: target(&tab.snapshot()),
                        event: BrowserInputEvent::Text {
                            text: "test".into(),
                        },
                    })
                };
                assert_eq!(code(input().await.unwrap_err()), "BROWSER_AGENT_IN_CONTROL");
                let navigation = BrowserNavigateRequest {
                    target: target(&tab.snapshot()),
                    actor: BrowserActor::User,
                    navigation: BrowserNavigation::Reload,
                };
                assert_eq!(
                    code(runtime.navigate(navigation, None).await.unwrap_err()),
                    "BROWSER_AGENT_IN_CONTROL"
                );
                tab.set_dialog(Some(garcon_contract::browser::BrowserDialog {
                    dialog_id: "dialog".into(),
                    kind: garcon_contract::browser::BrowserDialogKind::Alert,
                    message: "test".into(),
                    default_prompt: None,
                }));
                let dialog = BrowserDialogRequest {
                    target: target(&tab.snapshot()),
                    actor: BrowserActor::User,
                    dialog_id: "dialog".into(),
                    accept: false,
                    prompt_text: None,
                };
                assert_eq!(
                    code(runtime.dialog(dialog, None).await.unwrap_err()),
                    "BROWSER_AGENT_IN_CONTROL"
                );
                assert_eq!(tab.holder(), BrowserHolder::None);
                tab.set_dialog(None);
                reply(
                    &mut writer,
                    json!({"id":request["id"],"result":{"success":success}}),
                )
                .await;
                while connection.executing("session") {
                    connection.execution_changed().await;
                }
                if success {
                    assert_eq!(code(input().await.unwrap_err()), "BROWSER_TAB_NOT_FOUND");
                } else {
                    input().await.expect("claim after rejection");
                    assert_eq!(tab.holder(), BrowserHolder::User);
                }
                runtime.shutdown();
            }
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn take_waits_for_agent_close_even_after_timeout() {
    LocalSet::new()
        .run_until(async {
            for success in [false, true] {
                let runtime = BrowserRuntime::new(BrowserRuntimeOptions::new("close"));
                let (connection, mut reader, mut writer) = testing::connected();
                let tab = super::runtime::testing::install_browser(
                    &runtime, connection, "target", "session",
                );
                let control = |action| runtime.control(user_control(&tab.snapshot(), action), None);
                control(BrowserControlAction::Release).await.unwrap();
                let close = runtime.close(
                    BrowserCloseRequest {
                        target: target(&tab.snapshot()),
                        actor: agent(Default::default()),
                    },
                    None,
                );
                let (result, request) = tokio::join!(close, read_message(&mut reader));
                assert_eq!(request["method"], "Target.closeTarget");
                assert!(request.get("sessionId").is_none());
                assert_eq!(code(result.unwrap_err()), "BROWSER_TIMEOUT");
                let mut take = std::pin::pin!(control(BrowserControlAction::Take));
                assert!(
                    tokio::time::timeout(Duration::from_millis(10), &mut take)
                        .await
                        .is_err()
                );
                reply(
                    &mut writer,
                    json!({"id":request["id"],"result":{"success":success}}),
                )
                .await;
                if success {
                    assert_eq!(code(take.await.unwrap_err()), "BROWSER_TAB_NOT_FOUND");
                    assert!(runtime.tabs().is_empty());
                } else {
                    assert_eq!(take.await.unwrap().tab.holder, BrowserHolder::User);
                }
                runtime.shutdown();
            }
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn takeover_interrupts_a_pending_load() {
    LocalSet::new()
        .run_until(async {
            let runtime = BrowserRuntime::new(BrowserRuntimeOptions::new("load-test"));
            let (connection, _reader, _writer) = testing::connected();
            let tab =
                super::runtime::testing::install_browser(&runtime, connection, "target", "session");
            tab.control(&BrowserActor::User, BrowserControlAction::Release, 0)
                .expect("release");
            tab.claim(&agent(BrowserAgentPolicy::default()), 0)
                .expect("claim");
            tab.state.borrow_mut().loading = true;
            let wait = super::runtime::wait_for_load(&tab, tab.control_epoch());
            let takeover = async {
                tokio::task::yield_now().await;
                runtime
                    .control(
                        user_control(&tab.snapshot(), BrowserControlAction::Take),
                        None,
                    )
                    .await
                    .expect("take");
            };
            let (result, ()) =
                tokio::join!(tokio::time::timeout(Duration::from_secs(1), wait), takeover);
            result.expect("load wait must stop after takeover");
            assert!(tab.state.borrow().loading);
            runtime.shutdown();
        })
        .await;
}

#[tokio::test]
async fn queued_input_stops_at_a_control_handoff() {
    LocalSet::new()
        .run_until(async {
            let runtime = BrowserRuntime::new(BrowserRuntimeOptions::new("input-test"));
            let (connection, mut reader, mut writer) = testing::connected();
            let tab =
                super::runtime::testing::install_browser(&runtime, connection, "target", "session");
            let input = |text: &str| BrowserInputRequest {
                target: target(&tab.snapshot()),
                event: BrowserInputEvent::Text { text: text.into() },
            };
            runtime.input(input("first")).await.expect("first");
            let first = read_until(&mut reader, &mut writer, "Input.insertText").await;
            runtime.input(input("second")).await.expect("second");
            let epoch = tab.control_epoch();
            runtime
                .control(
                    BrowserControlRequest {
                        target: target(&tab.snapshot()),
                        actor: BrowserActor::User,
                        action: BrowserControlAction::Take,
                    },
                    None,
                )
                .await
                .unwrap();
            assert_eq!(tab.control_epoch(), epoch);
            runtime
                .control(
                    BrowserControlRequest {
                        target: target(&tab.snapshot()),
                        actor: BrowserActor::User,
                        action: BrowserControlAction::Release,
                    },
                    None,
                )
                .await
                .expect("release");
            tab.claim(&agent(BrowserAgentPolicy::default()), 0)
                .expect("claim");
            reply(&mut writer, json!({"id":first["id"],"result":{}})).await;
            assert!(
                tokio::time::timeout(Duration::from_millis(100), read_message(&mut reader))
                    .await
                    .is_err()
            );
            runtime.shutdown();
        })
        .await;
}

#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn failed_create_rearms_idle_shutdown() {
    LocalSet::new()
        .run_until(async {
            let runtime = BrowserRuntime::new(BrowserRuntimeOptions::new("idle-test"));
            let (connection, mut reader, mut writer) = testing::connected();
            let tab =
                super::runtime::testing::install_browser(&runtime, connection, "target", "session");
            runtime.close_tab_locally(&tab, BrowserCloseReason::Closed);
            tokio::time::sleep(Duration::from_secs(50)).await;
            let opening = runtime.clone();
            let pending = tokio::task::spawn_local(async move {
                opening
                    .open(
                        BrowserOpenRequest {
                            actor: BrowserActor::User,
                            url: None,
                            viewport: None,
                        },
                        None,
                    )
                    .await
            });
            let create = read_until(&mut reader, &mut writer, "Target.createTarget").await;
            tokio::time::sleep(Duration::from_secs(15)).await;
            assert!(runtime.browser().is_some());
            reply(
                &mut writer,
                json!({"id":create["id"],"error":{"code":-1,"message":"failed"}}),
            )
            .await;
            assert!(pending.await.expect("join").is_err());
            tokio::time::sleep(Duration::from_secs(61)).await;
            assert!(runtime.browser().is_none());
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn failed_close_keeps_target_registered() {
    LocalSet::new()
        .run_until(async {
            let runtime = BrowserRuntime::new(BrowserRuntimeOptions::new("close"));
            let (connection, mut reader, mut writer) = testing::connected();
            let tab =
                super::runtime::testing::install_browser(&runtime, connection, "target", "session");
            let request = BrowserCloseRequest {
                target: target(&tab.snapshot()),
                actor: BrowserActor::User,
            };
            let closing = runtime.clone();
            let pending =
                tokio::task::spawn_local(async move { closing.close(request, None).await });
            let close = read_until(&mut reader, &mut writer, "Target.closeTarget").await;
            reply(
                &mut writer,
                json!({"id":close["id"],"error":{"code":-32000,"message":"close failed"}}),
            )
            .await;
            assert!(pending.await.expect("close").is_err());
            assert_eq!(runtime.tabs().len(), 1);
            runtime.shutdown();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn popup_attach_stops_on_opener_take() {
    LocalSet::new().run_until(async {
        let runtime=BrowserRuntime::new(BrowserRuntimeOptions::new("popup"));
        let (connection,mut reader,mut writer)=testing::connected();
        let tab=super::runtime::testing::install_browser(&runtime,connection,"target","session");
        tab.control(&BrowserActor::User,BrowserControlAction::Release,0).expect("release");
        tab.claim(&agent(Default::default()),0).expect("agent");
        reply(&mut writer,json!({"method":"Target.attachedToTarget","params":{"sessionId":"new","targetInfo":{"type":"page","targetId":"popup","openerId":"target"}}})).await;
        let enable=read_until(&mut reader,&mut writer,"Runtime.enable").await;
        assert_eq!(runtime.tabs().len(),1);
        tab.control(&BrowserActor::User,BrowserControlAction::Take,1).expect("take");
        reply(&mut writer,json!({"id":enable["id"],"result":{}})).await;
        loop {
            let message=read_message(&mut reader).await;
            assert_ne!(message["method"],"Runtime.runIfWaitingForDebugger");
            if message["method"]=="Target.closeTarget" {break;}
            reply(&mut writer,json!({"id":message["id"],"result":{}})).await;
        }
        assert_eq!(runtime.tabs().len(),1);
        runtime.shutdown();
    }).await;
}

#[derive(Clone, Copy)]
enum InitialTake {
    Commit,
    Timeout,
    CancelBeforeFailure,
    CancelAfterFailure,
    RetireAfterFailure,
    CancelBeforeSuccess,
}

async fn check_initial_take(outcome: InitialTake) {
    let runtime = BrowserRuntime::new(BrowserRuntimeOptions::new("initial"));
    let (connection, mut reader, mut writer) = testing::connected();
    super::runtime::testing::install_browser(&runtime, connection, "target", "session");
    let opening = runtime.clone();
    let mut pending = tokio::task::spawn_local(async move {
        opening
            .open(
                BrowserOpenRequest {
                    actor: agent(Default::default()),
                    url: Some("http://localhost/".into()),
                    viewport: None,
                },
                None,
            )
            .await
    });
    let create = read_until(&mut reader, &mut writer, "Target.createTarget").await;
    reply(&mut writer,json!({"method":"Target.attachedToTarget","params":{"sessionId":"new","targetInfo":{"type":"page","targetId":"opened"}}})).await;
    reply(
        &mut writer,
        json!({"id":create["id"],"result":{"targetId":"opened"}}),
    )
    .await;
    let enable = read_until(&mut reader, &mut writer, "Runtime.enable").await;
    assert_eq!(runtime.tabs().len(), 1);
    reply(&mut writer, json!({"id":enable["id"],"result":{}})).await;
    let navigate = read_until(&mut reader, &mut writer, "Page.navigate").await;
    let tab = runtime
        .tabs()
        .into_iter()
        .find(|tab| tab.target_id == "opened")
        .expect("opened");
    let signal = tokio_util::sync::CancellationToken::new();
    let options = garcon_interface::browser::BrowserCall::Executor(
        garcon_interface::resources::ExecutorCallOptions {
            signal: Some(signal.clone()),
            ..Default::default()
        },
    );
    let mut take = runtime.control(
        user_control(&tab.snapshot(), BrowserControlAction::Take),
        Some(options),
    );
    assert!(
        tokio::time::timeout(Duration::from_millis(10), &mut take)
            .await
            .is_err()
    );
    assert_eq!(tab.holder(), BrowserHolder::Agent);
    let failure = json!({"id":navigate["id"],"error":{"code":-32000,"message":"interrupted"}});
    match outcome {
        InitialTake::Commit | InitialTake::CancelAfterFailure | InitialTake::RetireAfterFailure => {
            let lock = tab.automation.lock().await;
            reply(&mut writer, failure).await;
            assert!(pending.await.unwrap().is_err());
            assert!(!tab.is_closed());
            if matches!(outcome, InitialTake::RetireAfterFailure) {
                signal.cancel();
            }
            drop(lock);
            if matches!(outcome, InitialTake::Commit) {
                assert_eq!(take.await.unwrap().tab.holder, BrowserHolder::User);
            } else if matches!(outcome, InitialTake::RetireAfterFailure) {
                assert_eq!(code(take.await.unwrap_err()), "BROWSER_ACTION_FAILED");
                assert_eq!(tab.holder(), BrowserHolder::Agent);
            } else {
                drop(take);
            }
        }
        InitialTake::CancelBeforeSuccess => {
            drop(take);
            reply(&mut writer, json!({"id":navigate["id"],"result":{}})).await;
            let peer = async {
                let info = read_until(&mut reader, &mut writer, "Target.getTargetInfo").await;
                reply(
                    &mut writer,
                    json!({"id":info["id"],"result":{"targetInfo":{"url":"http://localhost/"}}}),
                )
                .await;
            };
            let result = tokio::select! {
                result = &mut pending => result,
                () = peer => pending.await,
            };
            assert_eq!(result.unwrap().unwrap().tab.holder, BrowserHolder::Agent);
        }
        InitialTake::Timeout | InitialTake::CancelBeforeFailure => {
            if matches!(outcome, InitialTake::Timeout) {
                assert_eq!(code(take.await.unwrap_err()), "BROWSER_ACTION_FAILED");
            } else {
                drop(take);
            }
            reply(&mut writer, failure).await;
            assert!(pending.await.unwrap().is_err());
        }
    }
    if matches!(
        outcome,
        InitialTake::Commit | InitialTake::CancelBeforeSuccess
    ) {
        assert!(!tab.is_closed());
        assert_eq!(runtime.tabs().len(), 2);
    } else {
        assert!(tab.is_closed());
        assert_eq!(runtime.tabs().len(), 1);
        let close = read_message(&mut reader).await;
        assert_eq!(close["method"], "Target.closeTarget");
        assert_eq!(close["params"]["targetId"], "opened");
    }
    runtime.shutdown();
}

#[tokio::test(start_paused = true)]
async fn initial_failure_after_user_take_preserves_tab() {
    LocalSet::new()
        .run_until(check_initial_take(InitialTake::Commit))
        .await;
}

#[tokio::test(start_paused = true)]
async fn initial_failure_after_take_timeout_returns_capacity() {
    LocalSet::new()
        .run_until(check_initial_take(InitialTake::Timeout))
        .await;
}

#[tokio::test(start_paused = true)]
async fn initial_failure_after_cancelled_take_returns_capacity() {
    LocalSet::new()
        .run_until(check_initial_take(InitialTake::CancelBeforeFailure))
        .await;
}

#[tokio::test(start_paused = true)]
async fn initial_failure_during_cancelled_take_returns_capacity() {
    LocalSet::new()
        .run_until(check_initial_take(InitialTake::CancelAfterFailure))
        .await;
}

#[tokio::test(start_paused = true)]
async fn cancelled_executor_take_loses_to_failed_open_cleanup() {
    LocalSet::new()
        .run_until(async {
            for _ in 0..16 {
                check_initial_take(InitialTake::RetireAfterFailure).await;
            }
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn initial_success_after_cancelled_take_keeps_agent() {
    LocalSet::new()
        .run_until(check_initial_take(InitialTake::CancelBeforeSuccess))
        .await;
}

#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn cancelled_create_closes_the_late_target() {
    LocalSet::new()
        .run_until(async {
            let runtime = BrowserRuntime::new(BrowserRuntimeOptions::new("create-test"));
            let (connection, mut reader, mut writer) = testing::connected();
            let _tab =
                super::runtime::testing::install_browser(&runtime, connection, "target", "session");
            let opening = runtime.clone();
            let pending = tokio::task::spawn_local(async move {
                opening
                    .open(
                        BrowserOpenRequest {
                            actor: BrowserActor::User,
                            url: None,
                            viewport: None,
                        },
                        None,
                    )
                    .await
            });
            let create = read_until(&mut reader, &mut writer, "Target.createTarget").await;
            pending.abort();
            let _ = pending.await;
            tokio::time::advance(Duration::from_secs(31)).await;
            tokio::task::yield_now().await;
            reply(
                &mut writer,
                json!({"id":create["id"],"result":{"targetId":"late"}}),
            )
            .await;
            let close = tokio::time::timeout(Duration::from_secs(1), read_message(&mut reader))
                .await
                .expect("close late target");
            assert_eq!(close["method"], "Target.closeTarget");
            assert_eq!(close["params"]["targetId"], "late");
            runtime.shutdown();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn failed_initial_navigation_returns_tab_capacity() {
    LocalSet::new()
        .run_until(async {
            let Some(fixture) = start_fixture().await else {
                return;
            };
            let (allowed, _, policy) = denied_neighbor().await;
            fixture
                .runtime
                .open(
                    BrowserOpenRequest {
                        actor: agent(policy),
                        url: Some(format!("{allowed}/redirect")),
                        viewport: None,
                    },
                    None,
                )
                .await
                .expect_err("denied redirect");
            assert!(
                fixture
                    .runtime
                    .list(None)
                    .await
                    .expect("list")
                    .tabs
                    .is_empty()
            );
            for _ in 0..garcon_contract::browser::BROWSER_MAX_TABS {
                open_as(&fixture, BrowserActor::User, "about:blank").await;
            }
            fixture.runtime.shutdown();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn static_overflow_restarts_at_lower_quality_then_smaller_dimensions() {
    LocalSet::new().run_until(async {
        let runtime = BrowserRuntime::new(BrowserRuntimeOptions::new("capture"));
        let (connection, mut reader, mut writer) = testing::connected();
        let tab = super::runtime::testing::install_browser(&runtime,connection,"target","session");
        tab.capture.borrow_mut().watchers.insert("test".into(), Rc::new(RecordingSink::default()));
        tab.start_capture();
        let large = "A".repeat(garcon_contract::browser::BROWSER_MAX_FRAME_BASE64_BYTES + 4);
        let frame = |data: &str| json!({"sessionId":"session","method":"Page.screencastFrame","params":{"sessionId":1,"data":data}});
        let mut previous = None;
        for quality in [50,35,35,35] {
            reply(&mut writer,frame(&large)).await;
            let start = read_until(&mut reader,&mut writer,"Page.startScreencast").await;
            let params = &start["params"];
            assert_eq!(params["sendLastFrame"], true);
            assert_eq!(params["quality"],quality);
            let width = params["maxWidth"].as_f64().unwrap();
            if let Some(old) = previous { assert!(width < old); }
            if quality == 35 {previous = Some(width);}
            reply(&mut writer,json!({"id":start["id"],"result":{}})).await;
        }
        for data in ["!abc", "éé", "AA=="] { reply(&mut writer,frame(data)).await; }
        eventually(async || tab.capture.borrow().last_frame.clone()).await;
        assert_eq!(tab.capture.borrow().frame_seq,1);
        runtime.shutdown();
    }).await;
}

async fn start_preview(
    runtime: &BrowserRuntime,
    tab: &super::tab::Tab,
    reader: &mut tokio::io::DuplexStream,
    writer: &mut tokio::io::DuplexStream,
) -> Rc<RecordingSink> {
    let sink = Rc::new(RecordingSink::default());
    let watch = runtime.watch(
        BrowserWatchRequest {
            target: target(&tab.snapshot()),
            watching: true,
        },
        sink.clone(),
    );
    let start = async {
        let request = read_message(reader).await;
        assert_eq!(request["method"], "Page.startScreencast");
        assert_eq!(request["params"]["sendLastFrame"], true);
        reply(writer, json!({"id": request["id"], "result": {}})).await;
    };
    let (watched, ()) = tokio::join!(watch, start);
    watched.unwrap();
    sink
}

fn resize_request(tab: &super::tab::Tab) -> garcon_contract::browser::BrowserResizeRequest {
    garcon_contract::browser::BrowserResizeRequest {
        target: target(&tab.snapshot()),
        viewport: garcon_contract::browser::BrowserViewport {
            width: 800,
            height: 600,
            device_scale_factor: 1.0,
        },
    }
}

#[tokio::test(start_paused = true)]
async fn older_paints_are_acknowledged_without_replacing_the_preview() {
    LocalSet::new().run_until(async {
        let runtime = BrowserRuntime::new(BrowserRuntimeOptions::new("paint-order"));
        let (connection, mut reader, mut writer) = testing::connected();
        let tab = super::runtime::testing::install_browser(&runtime, connection, "target", "session");
        let sink = start_preview(&runtime, &tab, &mut reader, &mut writer).await;
        for (id, metadata, data, expected, seq) in [
            (1, json!({"timestamp":2.5}), "AA==", "AA==", 1),
            (2, json!({"timestamp":2.4}), "AQ==", "AA==", 1),
            (3, json!({}), "Ag==", "Ag==", 2),
            (4, json!({"timestamp":2.3}), "Aw==", "Ag==", 2),
            (5, json!({"timestamp":2.5}), "BA==", "BA==", 3),
            (6, json!({"timestamp":2.4}), "BQ==", "BA==", 3),
            (7, json!({"timestamp":2.6}), "Bg==", "Bg==", 4),
        ] {
            if id == 6 {
                let restart = async {
                    for method in [
                        "Emulation.setDeviceMetricsOverride",
                        "Page.stopScreencast",
                        "Page.startScreencast",
                    ] {
                        let call = read_message(&mut reader).await;
                        assert_eq!(call["method"], method);
                        reply(&mut writer, json!({"id":call["id"],"result":{}})).await;
                    }
                };
                let (resized, ()) = tokio::join!(runtime.resize(resize_request(&tab)), restart);
                resized.unwrap();
            }
            reply(&mut writer, json!({"sessionId":"session","method":"Page.screencastFrame","params":{"sessionId":id,"metadata":metadata,"data":data}})).await;
            let ack = tokio::time::timeout(Duration::from_secs(1), read_message(&mut reader)).await.unwrap();
            assert_eq!(ack["method"], "Page.screencastFrameAck");
            assert_eq!(ack["params"]["sessionId"], id);
            assert_eq!(tab.capture.borrow().frame_seq, seq);
            assert_eq!(sink.frames.borrow().len() as u64, seq);
            assert_eq!(sink.frames.borrow().last().unwrap().data_base64, expected);
            assert_eq!(tab.capture.borrow().last_frame.as_ref().unwrap().data_base64, expected);
        }
        runtime.shutdown();
    }).await;
}

#[tokio::test(start_paused = true)]
async fn agent_held_watch_retries_after_loading_stops_during_start() {
    LocalSet::new().run_until(async {
        let runtime = BrowserRuntime::new(BrowserRuntimeOptions::new("watch-swap"));
        let (connection, mut reader, mut writer) = testing::connected();
        let tab = super::runtime::testing::install_browser(&runtime, connection, "target", "session");
        tab.state.borrow_mut().holder = BrowserHolder::Agent;
        let sink = Rc::new(RecordingSink::default());
        let watch = runtime.watch(BrowserWatchRequest {
            target: target(&tab.snapshot()),
            watching: true,
        }, sink.clone());
        let swap = async {
            let start = read_message(&mut reader).await;
            assert_eq!(start["method"], "Page.startScreencast");
            reply(&mut writer, json!({"sessionId":"session","method":"Page.frameStoppedLoading","params":{"frameId":"target"}})).await;
            reply(&mut writer, json!({"id":start["id"],"error":{"code":-32000,"message":"Not attached to an active page"}})).await;
            let retry = tokio::time::timeout(Duration::from_secs(1), read_message(&mut reader)).await.expect("retry without resize or another navigation");
            assert_eq!(retry["method"], "Page.startScreencast");
            reply(&mut writer, json!({"id":retry["id"],"result":{}})).await;
            reply(&mut writer, json!({"sessionId":"session","method":"Page.screencastFrame","params":{"sessionId":42,"data":"AA=="}})).await;
        };
        let (watched, ()) = tokio::join!(watch, swap);
        watched.unwrap();
        eventually(async || sink.frames.borrow().first().cloned()).await;
        runtime.shutdown();
    }).await;
}

#[tokio::test(start_paused = true)]
async fn timed_out_metrics_require_confirmation_even_for_the_cached_viewport() {
    LocalSet::new()
        .run_until(async {
            let runtime = BrowserRuntime::new(BrowserRuntimeOptions::new("metrics-timeout"));
            let (connection, mut reader, mut writer) = testing::connected();
            let tab =
                super::runtime::testing::install_browser(&runtime, connection, "target", "session");
            let original = tab.snapshot().viewport;
            let (result, request) = tokio::join!(
                runtime.resize(resize_request(&tab)),
                read_message(&mut reader)
            );
            assert_eq!(request["method"], "Emulation.setDeviceMetricsOverride");
            assert_eq!(request["params"]["width"], 800);
            let error = result.unwrap_err();
            assert_eq!(
                as_domain_error(error.as_ref()).unwrap().code.as_str(),
                "BROWSER_TIMEOUT"
            );
            assert_eq!(tab.snapshot().viewport, original);
            let restore = || {
                runtime.resize(garcon_contract::browser::BrowserResizeRequest {
                    target: target(&tab.snapshot()),
                    viewport: original,
                })
            };
            let confirm = async {
                let call = tokio::time::timeout(Duration::from_secs(1), read_message(&mut reader))
                    .await
                    .expect("cached metrics need confirmation");
                assert_eq!(call["method"], "Emulation.setDeviceMetricsOverride");
                assert_eq!(call["params"]["width"], original.width);
                assert_eq!(call["params"]["height"], original.height);
                reply(&mut writer, json!({"id":call["id"],"result":{}})).await;
            };
            let (restored, ()) = tokio::join!(restore(), confirm);
            restored.unwrap();
            restore().await.unwrap();
            runtime.shutdown();
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn identical_resize_retries_restore_frames_after_failed_screencast_stop() {
    LocalSet::new()
        .run_until(async {
            let runtime = BrowserRuntime::new(BrowserRuntimeOptions::new("resize-retry"));
            let (connection, mut reader, mut writer) = testing::connected();
            let tab = super::runtime::testing::install_browser(&runtime, connection, "target", "session");
            let sink = start_preview(&runtime, &tab, &mut reader, &mut writer).await;
            let resize = || runtime.resize(resize_request(&tab));
            let fail_stop = async {
                let metrics = read_message(&mut reader).await;
                assert_eq!(metrics["method"], "Emulation.setDeviceMetricsOverride");
                reply(&mut writer, json!({"id":metrics["id"],"result":{}})).await;
                let stop = read_message(&mut reader).await;
                assert_eq!(stop["method"], "Page.stopScreencast");
                reply(&mut writer, json!({"id":stop["id"],"error":{"code":-32000,"message":"stop failed"}})).await;
            };
            let (failed, ()) = tokio::join!(resize(), fail_stop);
            let failed = failed.unwrap_err();
            let failure = as_domain_error(failed.as_ref()).expect("resize error");
            assert_eq!(failure.code.as_str(), "BROWSER_ACTION_FAILED");
            assert!(failure.retryable, "viewer must retry missing capture");
            let (timed_out, start) = tokio::join!(resize(), read_message(&mut reader));
            assert_eq!(start["method"], "Page.startScreencast");
            let timed_out = timed_out.unwrap_err();
            let timeout = as_domain_error(timed_out.as_ref()).expect("capture timeout");
            assert_eq!(timeout.code.as_str(), "BROWSER_TIMEOUT");
            assert!(timeout.retryable);
            let mut first = resize();
            let mut second = resize();
            for retry in [&mut first, &mut second] {
                assert!(tokio::time::timeout(Duration::from_millis(10), retry).await.is_err(), "retry confirmed before capture restarted");
            }
            let restart = tokio::time::timeout(Duration::from_secs(1), read_message(&mut reader))
                .await
                .expect("watch restarted");
            assert_eq!(restart["method"], "Page.startScreencast");
            reply(&mut writer, json!({"id":restart["id"],"result":{}})).await;
            let (first, second) = tokio::join!(first, second);
            first.unwrap();
            second.unwrap();
            reply(&mut writer, json!({"sessionId":"session","method":"Page.screencastFrame","params":{"sessionId":42,"data":"AA=="}})).await;
            let frame = eventually(async || sink.frames.borrow().first().cloned()).await;
            assert_eq!(frame.data_base64, "AA==");
            assert_eq!((frame.width, frame.height), (800, 600));
            runtime.shutdown();
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn resize_retries_when_loading_stops_before_renderer_rejects_capture() {
    LocalSet::new()
        .run_until(async {
            let runtime = BrowserRuntime::new(BrowserRuntimeOptions::new("resize-swap"));
            let (connection, mut reader, mut writer) = testing::connected();
            let tab = super::runtime::testing::install_browser(&runtime, connection, "target", "session");
            let sink = start_preview(&runtime, &tab, &mut reader, &mut writer).await;
            let resize = || runtime.resize(resize_request(&tab));
            let swap = async {
                for method in ["Emulation.setDeviceMetricsOverride", "Page.stopScreencast"] {
                    let call = read_message(&mut reader).await;
                    assert_eq!(call["method"], method);
                    reply(&mut writer, json!({"id":call["id"],"result":{}})).await;
                }
                let start = read_message(&mut reader).await;
                assert_eq!(start["method"], "Page.startScreencast");
                reply(&mut writer, json!({"sessionId":"session","method":"Page.frameStoppedLoading","params":{"frameId":"target"}})).await;
                reply(&mut writer, json!({"id":start["id"],"error":{"code":-32000,"message":"Not attached to an active page"}})).await;
            };
            let (result, ()) = tokio::join!(resize(), swap);
            let error = result.expect_err("the viewer must retry deferred capture");
            assert!(as_domain_error(error.as_ref()).unwrap().retryable);
            let restart = async {
                let start = tokio::time::timeout(Duration::from_secs(1), read_message(&mut reader))
                    .await
                    .expect("same-size retry must restart capture without another loading event");
                assert_eq!(start["method"], "Page.startScreencast");
                reply(&mut writer, json!({"id":start["id"],"result":{}})).await;
                reply(&mut writer, json!({"sessionId":"session","method":"Page.screencastFrame","params":{"sessionId":42,"data":"AA=="}})).await;
            };
            let (retried, ()) = tokio::join!(resize(), restart);
            retried.unwrap();
            let frame = eventually(async || sink.frames.borrow().first().cloned()).await;
            assert_eq!((frame.width, frame.height), (800, 600));
            runtime.shutdown();
        })
        .await;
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
            assert!(!tab.is_casting());
            assert!(tab.capture.borrow().watchers.contains_key("test"));

            reply(
                &mut peer_writer,
                json!({"method": "Page.frameNavigated", "sessionId": "session",
                    "params": {"frame": {"id": "target", "loaderId": "l", "url": "http://127.0.0.1/"}}}),
            )
            .await;
            let request = read_until(&mut peer_reader, &mut peer_writer, "Page.startScreencast").await;
            reply(&mut peer_writer, json!({"id": request["id"], "result": {}})).await;
            eventually(async || tab.is_casting().then_some(())).await;
        })
        .await;
}

async fn read_beside_picker(
    reader: &mut tokio::io::DuplexStream,
    writer: &mut tokio::io::DuplexStream,
) -> Value {
    loop {
        let message = read_message(reader).await;
        let installing = message["method"] == "Runtime.evaluate"
            && message["params"]["expression"]
                .as_str()
                .is_some_and(|source| source.contains("garconSelectPicker"));
        let creating = message["method"] == "Page.createIsolatedWorld"
            && message["params"]["worldName"] == "garcon";
        if !installing && !creating {
            return message;
        }
        reply(writer, json!({"id": message["id"], "result": {}})).await;
    }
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
            assert!(tab.is_casting());
            fixture.runtime.end_frames("test");
            assert!(tab.capture.borrow().watchers.is_empty());
            eventually(async || (!tab.is_casting()).then_some(())).await;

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
async fn direct_attachment_open_keeps_the_download_tab_and_enforces_policy() {
    LocalSet::new()
        .run_until(async {
            let Some(fixture) = start_fixture().await else {
                return;
            };
            let url = format!("{}/file.txt", fixture.origin);
            let denied = BrowserAgentPolicy {
                sites: vec![BrowserSiteRule {
                    pattern: "127.0.0.1".into(),
                    access: None,
                    downloads: Some(BrowserPermission::Deny),
                    uploads: None,
                }],
                ..BrowserAgentPolicy::default()
            };
            for (actor, expected) in [
                (BrowserActor::User, BrowserDownloadState::Completed),
                (agent(Default::default()), BrowserDownloadState::Completed),
                (agent(denied), BrowserDownloadState::Denied),
            ] {
                let tab = open_as(&fixture, actor, &url).await;
                let download = eventually(async || {
                    current_tab(&fixture.runtime, &tab.tab_id)
                        .await?
                        .downloads
                        .into_iter()
                        .find(|record| record.state == expected)
                })
                .await;
                assert_eq!(download.url, url);
                if expected == BrowserDownloadState::Completed {
                    let path = download.path.expect("retained attachment");
                    assert_eq!(tokio::fs::read(path).await.unwrap(), b"report body");
                } else {
                    assert!(download.path.is_none());
                }
            }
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
                        dialog_id: dialog.dialog_id,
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
async fn successive_local_opens_and_navigations_load_the_requested_document() {
    LocalSet::new()
        .run_until(async {
            let Some(fixture) = start_fixture().await else {
                return;
            };
            let origin = fixture.origin.replace("127.0.0.1", "localhost");
            let actor = agent(BrowserAgentPolicy::default());
            let mut tabs = Vec::new();
            for _ in 0..3 {
                let tab = open_as(&fixture, actor.clone(), &format!("{origin}/second")).await;
                assert_eq!(
                    evaluate(&fixture, &tab, "document.body.innerText")
                        .await
                        .as_deref(),
                    Some("\"Second page\"")
                );
                tabs.push(tab);
            }
            for tab in tabs {
                fixture
                    .runtime
                    .navigate(
                        BrowserNavigateRequest {
                            target: target(&tab),
                            actor: actor.clone(),
                            navigation: BrowserNavigation::Url {
                                url: format!("{origin}/"),
                            },
                        },
                        None,
                    )
                    .await
                    .expect("navigate existing tab");
                assert_eq!(
                    evaluate(&fixture, &tab, "document.title").await.as_deref(),
                    Some("\"Fixture\"")
                );
            }
            fixture.runtime.shutdown();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn popup_and_released_redirects_never_request_denied_documents() {
    LocalSet::new().run_until(async {
        let Some(fixture) = start_fixture().await else {return;};
        let hits = Rc::new(RefCell::new(Vec::new()));
        let requests = hits.clone();
        let denied = serve(Rc::new(move |path| { requests.borrow_mut().push(path.to_owned()); html("Denied") })).await;
        let destination = denied.clone();
        let redirects = Rc::new(std::cell::Cell::new(0));
        let count = redirects.clone();
        let origin = serve(Rc::new(move |path| match path {
            "/redirect" => {count.set(count.get()+1); (302, format!("Location: {destination}/redirected"),String::new())},
            _ => html("Allowed"),
        })).await;
        let policy = BrowserAgentPolicy {sites:vec![BrowserSiteRule{pattern:denied.trim_start_matches("http://").into(),access:Some(BrowserPermission::Deny),downloads:None,uploads:None}],..BrowserAgentPolicy::default()};
        let tab = open_as(&fixture,agent(policy.clone()),&origin).await;
        automate(&fixture,&tab,policy.clone(),BrowserAutomationAction::Evaluate {expression:format!("window.open('{denied}/direct'); window.open('/redirect'); setTimeout(()=>location='/redirect',500); true")}).await.expect("schedule");
        fixture.runtime.control(BrowserControlRequest{target:target(&tab),actor:agent(policy),action:BrowserControlAction::Release},None).await.expect("release");
        eventually(async || (redirects.get()==2).then_some(())).await;
        tokio::time::sleep(Duration::from_millis(250)).await;
        assert!(hits.borrow().is_empty(),"{hits:?}");
        fixture.runtime.shutdown();
    }).await;
}

#[tokio::test(flavor = "current_thread")]
async fn blank_and_inherited_uploads_obey_site_permissions() {
    LocalSet::new()
        .run_until(async {
            let Some(fixture) = start_fixture().await else {
                return;
            };
            let origin = serve(Rc::new(|_| {
                html("<iframe srcdoc=\"<input type=file aria-label=Attachment>\"></iframe>")
            }))
            .await;
            for url in ["about:blank", origin.as_str()] {
                let tab = open_as(&fixture, agent(BrowserAgentPolicy::default()), url).await;
                if url == "about:blank" {
                    evaluate(
                        &fixture,
                        &tab,
                        "document.body.innerHTML='<input type=file aria-label=Attachment>'",
                    )
                    .await;
                }
                let reference = reference_for(&snapshot_text(&fixture, &tab).await, "Attachment");
                let mut policy = BrowserAgentPolicy::default();
                if url != "about:blank" {
                    policy.defaults.uploads = BrowserPermission::Allow;
                    policy.sites.push(BrowserSiteRule {
                        pattern: "127.0.0.1".into(),
                        access: None,
                        downloads: None,
                        uploads: Some(BrowserPermission::Deny),
                    });
                }
                let (code, _) = automate_message(
                    &fixture,
                    &tab,
                    policy,
                    BrowserAutomationAction::Upload {
                        reference,
                        paths: vec!["relative".into()],
                    },
                )
                .await;
                assert_eq!(code, "BROWSER_SITE_DENIED");
            }
            fixture.runtime.shutdown();
        })
        .await;
}

async fn release_user(fixture: &Fixture, tab: &BrowserTab) {
    fixture
        .runtime
        .control(
            BrowserControlRequest {
                target: target(tab),
                actor: BrowserActor::User,
                action: BrowserControlAction::Release,
            },
            None,
        )
        .await
        .expect("release");
}

fn deny_site(origin: &str) -> BrowserAgentPolicy {
    BrowserAgentPolicy {
        sites: vec![BrowserSiteRule {
            pattern: origin.trim_start_matches("http://").into(),
            access: Some(BrowserPermission::Deny),
            uploads: None,
            downloads: None,
        }],
        ..Default::default()
    }
}

#[tokio::test(flavor = "current_thread")]
async fn isolated_child_cannot_request_denied_grandchild() {
    LocalSet::new()
        .run_until(async {
            let Some((_dir, fixture)) = isolated_fixture().await else {
                return;
            };
            let hits = Rc::new(std::cell::Cell::new(0));
            let requests = hits.clone();
            let leaf = serve(Rc::new(move |_| {
                requests.set(requests.get() + 1);
                html("Denied")
            }))
            .await;
            let policy = deny_site(&leaf);
            let middle = serve(Rc::new(move |_| {
                html(&format!("<iframe src='{leaf}'></iframe>"))
            }))
            .await
            .replace("127.0.0.1", "localhost");
            let origin = serve(Rc::new(move |_| {
                html(&format!(
                    "<iframe src='{middle}' onload=\"document.title='finished'\"></iframe>"
                ))
            }))
            .await;
            let tab = open_as(&fixture, agent(policy), &origin).await;
            eventually(async || {
                current_tab(&fixture.runtime, &tab.tab_id)
                    .await
                    .filter(|tab| tab.title == "finished")
            })
            .await;
            assert_eq!(hits.get(), 0);
            fixture.runtime.shutdown();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn isolated_downloads_use_the_committed_initiator() {
    LocalSet::new().run_until(async {
        let Some((_dir,fixture)) = isolated_fixture().await else {return;};
        let file = serve(Rc::new(|_| (200,"Content-Disposition: attachment; filename=test.txt".into(),"data".into()))).await;
        let child = serve(Rc::new(move |_|html(&format!("<script>onmessage=()=>location='{file}/file'</script>")))).await.replace("127.0.0.1","localhost");
        let mut denied = deny_site(&child);
        denied.sites[0].access=None;
        denied.sites[0].downloads=Some(BrowserPermission::Deny);
        let origin = serve(Rc::new(move |_|html(&format!("<iframe src='{child}' onload=\"this.contentWindow.postMessage('go','*')\"></iframe>")))).await;
        for (actor,expected) in [(agent(Default::default()),BrowserDownloadState::Completed),(agent(denied),BrowserDownloadState::Denied),(BrowserActor::User,BrowserDownloadState::Completed)] {
            let tab = open_as(&fixture,actor,&origin).await;
            eventually(async ||current_tab(&fixture.runtime,&tab.tab_id).await.filter(|tab|tab.downloads.iter().any(|download|download.state==expected))).await;
        }
        fixture.runtime.shutdown();
    }).await;
}

#[tokio::test(flavor = "current_thread")]
async fn denied_document_prevents_take_and_navigation() {
    LocalSet::new()
        .run_until(async {
            let Some(fixture) = start_fixture().await else {
                return;
            };
            let origin = serve(Rc::new(|_| html("<title>Denied</title>"))).await;
            let tab = open_as(&fixture, BrowserActor::User, &origin).await;
            let tab = eventually(async || {
                current_tab(&fixture.runtime, &tab.tab_id)
                    .await
                    .filter(|tab| tab.title == "Denied")
            })
            .await;
            release_user(&fixture, &tab).await;
            let actor = agent(deny_site(&origin));
            let take = fixture
                .runtime
                .control(
                    BrowserControlRequest {
                        target: target(&tab),
                        actor: actor.clone(),
                        action: BrowserControlAction::Take,
                    },
                    None,
                )
                .await;
            let navigate = fixture
                .runtime
                .navigate(
                    BrowserNavigateRequest {
                        target: target(&tab),
                        actor,
                        navigation: BrowserNavigation::Url {
                            url: "about:blank".into(),
                        },
                    },
                    None,
                )
                .await;
            assert_eq!(code(take.expect_err("take")), "BROWSER_SITE_DENIED");
            assert_eq!(code(navigate.expect_err("navigate")), "BROWSER_SITE_DENIED");
            let after = current_tab(&fixture.runtime, &tab.tab_id)
                .await
                .expect("tab");
            assert_eq!(after.holder, BrowserHolder::None);
            assert_eq!(after.url, tab.url);
            fixture.runtime.shutdown();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn large_evaluation_releases_oversized_buffer() {
    LocalSet::new()
        .run_until(async {
            let Some(fixture) = start_fixture().await else {
                return;
            };
            let tab = open_forms(&fixture).await;
            let result = automate(
                &fixture,
                &tab,
                Default::default(),
                BrowserAutomationAction::Evaluate {
                    expression: "'x'.repeat(70*1024*1024)".into(),
                },
            )
            .await
            .expect("evaluation");
            let BrowserAutomationResult::Evaluated {
                value_json: Some(text),
                truncated: true,
            } = result
            else {
                panic!("truncated result")
            };
            assert_eq!(
                text.len(),
                garcon_contract::browser::BROWSER_MAX_EVALUATE_RESULT_BYTES
            );
            assert_eq!(text.capacity(), text.len());
            fixture.runtime.shutdown();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn covered_ref_cannot_click_denied_frame() {
    LocalSet::new().run_until(async {
        let Some(fixture) = start_fixture().await else {return;};
        let child = serve(Rc::new(|_|html("<body onclick=\"parent.postMessage('clicked','*')\" style='height:100vh'>Denied</body>"))).await;
        let policy = deny_site(&child);
        let origin = serve(Rc::new(move |_|html(&format!("<script>onmessage=()=>document.title='clicked'</script><button>Covered</button><button style='margin-left:400px'>Safe</button><iframe style='position:absolute;left:0;top:0;border:0' src='{child}' onload=\"document.title='loaded'\"></iframe>")))).await;
        let tab = open_as(&fixture,BrowserActor::User,&origin).await;
        eventually(async ||current_tab(&fixture.runtime,&tab.tab_id).await.filter(|tab|tab.title=="loaded")).await;
        release_user(&fixture,&tab).await;
        let BrowserAutomationResult::Snapshot{text,..} = automate(&fixture,&tab,policy.clone(),BrowserAutomationAction::Snapshot).await.expect("snapshot") else {panic!("snapshot")};
        automate(&fixture,&tab,policy.clone(),BrowserAutomationAction::Hover{reference:reference_for(&text,"Safe")}).await.expect("uncovered");
        let reference = reference_for(&text,"Covered");
        fixture.runtime.control(BrowserControlRequest{target:target(&tab),actor:agent(policy.clone()),action:BrowserControlAction::Release},None).await.expect("release");
        let result = automate(&fixture,&tab,policy,BrowserAutomationAction::Click {reference,button:BrowserMouseButton::Left,click_count:1}).await;
        assert_eq!(result.err().as_deref(),Some("BROWSER_SITE_DENIED"));
        assert_eq!(current_tab(&fixture.runtime,&tab.tab_id).await.expect("tab").holder,BrowserHolder::None);
        assert!(!text.lines().any(|line|line.contains("Iframe")&&line.contains("[ref=")));
        assert_eq!(current_tab(&fixture.runtime,&tab.tab_id).await.expect("tab").title,"loaded");
        fixture.runtime.shutdown();
    }).await;
}

#[tokio::test(flavor = "current_thread")]
async fn unrelated_commit_during_click_preserves_release() {
    LocalSet::new().run_until(async {
        let runtime = BrowserRuntime::new(BrowserRuntimeOptions::new("pointer-test"));
        let (connection, mut reader, mut writer) = testing::connected();
        let tab = super::runtime::testing::install_browser(&runtime,connection,"target","session");
        tab.control(&BrowserActor::User,BrowserControlAction::Release,0).expect("release");
        tab.document.borrow_mut().refs.insert("e1".into(),super::tab::RefTarget { backend_node_id:1,frame_id:None,frame_url:"about:blank".into() });
        let request = BrowserAutomationRequest {target:target(&tab.snapshot()),policy:Default::default(),action:BrowserAutomationAction::Click {reference:"e1".into(),button:BrowserMouseButton::Left,click_count:1}};
        let mut pressed = false;
        let mut committed = false;
        let mut released = false;
        let calls = runtime.automate(request,None);
        tokio::pin!(calls);
        loop {
            let call = tokio::select! {
                result = &mut calls => {result.expect("click"); break;},
                call = read_message(&mut reader) => call,
            };
            if call["method"] == "DOM.describeNode" && pressed && !committed {
                reply(&mut writer,json!({"sessionId":"session","method":"Page.frameNavigated","params":{"frame":{"id":"ad","parentId":"target","url":"https://ad.example/"}}})).await;
                committed = true;
            }
            pressed |= call["params"]["type"] == "mousePressed";
            released |= call["params"]["type"] == "mouseReleased";
            reply(&mut writer,json!({"id":call["id"],"result":{"frameTree":{"frame":{"id":"target","url":"about:blank"},"childFrames":[{"frame":{"id":"ad","url":"https://ad.example/"}}]},"quads":[[0,0,10,0,10,10,0,10]],"frameId":"target","backendNodeId":1,"node":{"nodeName":"BUTTON"}}})).await;
        }
        assert!(committed && released);
        runtime.shutdown();
    }).await;
}

#[tokio::test(flavor = "current_thread")]
async fn closed_shadow_frame_blocks_press_and_submit() {
    LocalSet::new().run_until(async {
        let Some(fixture) = start_fixture().await else {return;};
        let child = serve(Rc::new(|_|html("<input><script>onkeydown=e=>parent.postMessage(e.key,'*')</script>"))).await;
        let policy = deny_site(&child);
        let origin = serve(Rc::new(move |_|html(&format!("<input aria-label='Outer' oninput='focusChild()'><div></div><script>const root=document.querySelector('div').attachShadow({{mode:'closed'}});const frame=document.createElement('iframe');function focusChild(){{frame.contentWindow.focus()}}frame.onload=()=>{{focusChild();document.title='loaded'}};frame.src='{child}';root.append(frame)</script>")))).await;
        let tab = open_as(&fixture,BrowserActor::User,&origin).await;
        eventually(async ||current_tab(&fixture.runtime,&tab.tab_id).await.filter(|tab|tab.title=="loaded")).await;
        release_user(&fixture,&tab).await;
        evaluate(&fixture,&tab,"window.submitted=false;onmessage=e=>{if(e.data==='Enter')submitted=true};onkeydown=e=>{if(e.key==='Enter')submitted=true};0").await;
        let BrowserAutomationResult::Snapshot{text,..} = automate(&fixture,&tab,policy.clone(),BrowserAutomationAction::Snapshot).await.expect("snapshot") else {panic!("snapshot")};
        let press = automate(&fixture,&tab,policy.clone(),BrowserAutomationAction::Press {key:"Enter".into()}).await;
        let submit = automate(&fixture,&tab,policy,BrowserAutomationAction::Type {reference:reference_for(&text,"Outer"),text:"abc".into(),submit:true}).await;
        assert_eq!(press.err().as_deref(),Some("BROWSER_SITE_DENIED"));
        assert_eq!(submit.err().as_deref(),Some("BROWSER_ACTION_PARTIAL"));
        assert_eq!(evaluate(&fixture,&tab,"document.querySelector('input').value").await.as_deref(),Some("\"abc\""));
        assert_eq!(evaluate(&fixture,&tab,"window.submitted").await.as_deref(),Some("false"));
        fixture.runtime.shutdown();
    }).await;
}

async fn released_embed(fixture: &Fixture, isolated: bool) -> (BrowserTab, BrowserAgentPolicy) {
    released_embed_with_siblings(fixture, isolated, 0).await
}

async fn released_embed_with_siblings(
    fixture: &Fixture,
    isolated: bool,
    count: usize,
) -> (BrowserTab, BrowserAgentPolicy) {
    let child = serve(Rc::new(|_| {
        html("<input><script>document.querySelector('input').focus();addEventListener('keydown',event=>parent.postMessage(event.key,'*'))</script>")
    }))
    .await;
    let child = if isolated {
        child.replace("127.0.0.1", "localhost")
    } else {
        child
    };
    let policy = BrowserAgentPolicy {
        sites: vec![BrowserSiteRule {
            pattern: child.trim_start_matches("http://").into(),
            access: Some(BrowserPermission::Deny),
            uploads: None,
            downloads: None,
        }],
        ..Default::default()
    };
    let siblings = "<iframe hidden srcdoc='empty'></iframe>".repeat(count);
    let origin = serve(Rc::new(move |_| html(&format!("{siblings}<script>onmessage=event=>document.title=event.data</script><iframe src='{child}' onload=\"this.contentWindow.focus();document.title=document.activeElement===this?'focused':'failed'\"></iframe>")))).await;
    let tab = open_as(fixture, BrowserActor::User, &origin).await;
    eventually(async || {
        current_tab(&fixture.runtime, &tab.tab_id)
            .await
            .filter(|tab| tab.title == "focused")
    })
    .await;
    fixture
        .runtime
        .control(
            BrowserControlRequest {
                target: target(&tab),
                actor: BrowserActor::User,
                action: BrowserControlAction::Release,
            },
            None,
        )
        .await
        .expect("release");
    (tab, policy)
}

async fn isolated_fixture() -> Option<(tempfile::TempDir, Fixture)> {
    use std::os::unix::fs::PermissionsExt;
    let chromium = std::env::var_os("GARCON_TEST_BROWSER_EXECUTABLE")?;
    let dir = tempfile::tempdir().expect("temp dir");
    let wrapper = dir.path().join("isolated");
    std::fs::write(
        &wrapper,
        format!(
            "#!/bin/sh\nexec '{}' --site-per-process \"$@\"\n",
            std::path::Path::new(&chromium).display()
        ),
    )
    .expect("wrapper");
    std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o755)).expect("mode");
    let fixture = fixture_launching(wrapper.into_os_string()).await;
    Some((dir, fixture))
}

#[tokio::test(flavor = "current_thread")]
async fn allowed_isolated_child_permits_screenshot() {
    LocalSet::new()
        .run_until(async {
            let Some((_dir, fixture)) = isolated_fixture().await else {
                return;
            };
            let (tab, _) = released_embed(&fixture, true).await;
            let capture = automate(
                &fixture,
                &tab,
                BrowserAgentPolicy::default(),
                BrowserAutomationAction::Screenshot,
            )
            .await
            .expect("allowed screenshot");
            assert!(matches!(
                capture,
                BrowserAutomationResult::Screenshot { .. }
            ));
            fixture.runtime.shutdown();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn isolated_focus_checks_policy_and_delivers_allowed_key() {
    LocalSet::new()
        .run_until(async {
            let Some((_dir, fixture)) = isolated_fixture().await else {
                return;
            };
            let (tab, policy) = released_embed(&fixture, true).await;
            let press = || BrowserAutomationAction::Press {
                key: "Enter".into(),
            };
            assert_eq!(
                automate(&fixture, &tab, policy, press())
                    .await
                    .err()
                    .as_deref(),
                Some("BROWSER_SITE_DENIED")
            );
            automate(&fixture, &tab, BrowserAgentPolicy::default(), press())
                .await
                .expect("allowed press");
            eventually(async || {
                current_tab(&fixture.runtime, &tab.tab_id)
                    .await
                    .filter(|tab| tab.title == "Enter")
            })
            .await;
            fixture.runtime.shutdown();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn nested_isolated_child_checks_grandchild_origin() {
    LocalSet::new()
        .run_until(async {
            let Some((_dir, fixture)) = isolated_fixture().await else {
                return;
            };
            let leaf = serve(Rc::new(|_| html("<p>Leaf</p>"))).await;
            let policy = BrowserAgentPolicy {
                sites: vec![BrowserSiteRule {
                    pattern: leaf.trim_start_matches("http://").into(),
                    access: Some(BrowserPermission::Deny),
                    uploads: None,
                    downloads: None,
                }],
                ..Default::default()
            };
            let middle = serve(Rc::new(move |_| {
                html(&format!("<iframe src='{leaf}'></iframe>"))
            }))
            .await
            .replace("127.0.0.1", "localhost");
            let origin = serve(Rc::new(move |_| {
                html(&format!(
                    "<iframe src='{middle}' onload=\"document.title='loaded'\"></iframe>"
                ))
            }))
            .await;
            let tab = open_as(&fixture, BrowserActor::User, &origin).await;
            eventually(async || {
                current_tab(&fixture.runtime, &tab.tab_id)
                    .await
                    .filter(|tab| tab.title == "loaded")
            })
            .await;
            fixture
                .runtime
                .control(
                    BrowserControlRequest {
                        target: target(&tab),
                        actor: BrowserActor::User,
                        action: BrowserControlAction::Release,
                    },
                    None,
                )
                .await
                .expect("release");
            automate(
                &fixture,
                &tab,
                BrowserAgentPolicy::default(),
                BrowserAutomationAction::Screenshot,
            )
            .await
            .expect("allowed nested frames");
            assert_eq!(
                automate(&fixture, &tab, policy, BrowserAutomationAction::Screenshot)
                    .await
                    .err()
                    .as_deref(),
                Some("BROWSER_SITE_DENIED")
            );
            fixture.runtime.shutdown();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn isolated_child_blocks_screenshot() {
    LocalSet::new()
        .run_until(async {
            let Some((_dir, fixture)) = isolated_fixture().await else {
                return;
            };
            let (tab, policy) = released_embed(&fixture, true).await;
            assert_eq!(
                automate(&fixture, &tab, policy, BrowserAutomationAction::Screenshot)
                    .await
                    .err()
                    .as_deref(),
                Some("BROWSER_SITE_DENIED")
            );
            fixture.runtime.shutdown();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn press_rejects_focused_denied_child() {
    LocalSet::new()
        .run_until(async {
            let Some(fixture) = start_fixture().await else {
                return;
            };
            let (tab, policy) = released_embed(&fixture, false).await;
            assert_eq!(
                automate(
                    &fixture,
                    &tab,
                    policy,
                    BrowserAutomationAction::Press {
                        key: "Enter".into()
                    }
                )
                .await
                .err()
                .as_deref(),
                Some("BROWSER_SITE_DENIED")
            );
            assert_eq!(
                current_tab(&fixture.runtime, &tab.tab_id)
                    .await
                    .expect("tab")
                    .holder,
                BrowserHolder::None
            );
            fixture.runtime.shutdown();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn press_follows_focus_among_many_siblings() {
    LocalSet::new()
        .run_until(async {
            let Some(fixture) = start_fixture().await else {
                return;
            };
            let (tab, policy) = released_embed_with_siblings(&fixture, false, 21).await;
            let press = || BrowserAutomationAction::Press {
                key: "Enter".into(),
            };
            assert_eq!(
                automate(&fixture, &tab, policy, press())
                    .await
                    .err()
                    .as_deref(),
                Some("BROWSER_SITE_DENIED")
            );
            automate(&fixture, &tab, BrowserAgentPolicy::default(), press())
                .await
                .expect("allowed");
            eventually(async || {
                current_tab(&fixture.runtime, &tab.tab_id)
                    .await
                    .filter(|tab| tab.title == "Enter")
            })
            .await;
            fixture.runtime.shutdown();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn denied_data_frame_redacts_snapshot_and_error() {
    LocalSet::new().run_until(async {
        let Some(fixture) = start_fixture().await else {return;};
        let origin = serve(Rc::new(|_|html("<iframe src='data:text/html,privateMarker' onload=\"document.title='ready'\"></iframe>"))).await;
        let tab = open_as(&fixture,BrowserActor::User,&origin).await;
        eventually(async ||current_tab(&fixture.runtime,&tab.tab_id).await.filter(|tab|tab.title=="ready")).await;
        fixture.runtime.control(BrowserControlRequest{target:target(&tab),actor:BrowserActor::User,action:BrowserControlAction::Release},None).await.expect("release");
        let text = snapshot_text(&fixture,&tab).await;
        let error = fixture.runtime.automate(BrowserAutomationRequest{target:target(&tab),policy:BrowserAgentPolicy::default(),action:BrowserAutomationAction::Screenshot},None).await.expect_err("denied");
        assert!(text.contains("not shown") && !text.contains("privateMarker"),"{text}");
        assert!(error.to_string().contains("data:text/html") && !error.to_string().contains("privateMarker"),"{error}");
        fixture.runtime.shutdown();
    }).await;
}

#[tokio::test(flavor = "current_thread")]
async fn screenshot_shows_scrolled_viewport() {
    LocalSet::new().run_until(async {
        let Some(fixture) = start_fixture().await else {return;};
        let tab = open_forms(&fixture).await;
        evaluate(&fixture,&tab,"document.body.style.margin='0';document.body.innerHTML='<div style=\"height:100vh;background:red\"></div><div style=\"height:100vh;background:blue\"></div>';scrollTo(0,innerHeight);true").await;
        let BrowserAutomationResult::Screenshot{png_base64,..}=automate(&fixture,&tab,BrowserAgentPolicy::default(),BrowserAutomationAction::Screenshot).await.expect("capture") else {panic!("png")};
        let pixel=evaluate(&fixture,&tab,&format!("(async()=>{{const image=new Image();image.src='data:image/png;base64,{png_base64}';await image.decode();const ctx=document.createElement('canvas').getContext('2d');ctx.drawImage(image,0,0);return Array.from(ctx.getImageData(5,5,1,1).data)}})()")).await;
        assert_eq!(pixel.as_deref(),Some("[0,0,255,255]"));
        fixture.runtime.shutdown();
    }).await;
}

#[tokio::test(flavor = "current_thread")]
async fn short_wait_polls_again_and_bounds_a_stalled_probe() {
    LocalSet::new().run_until(async {
        let Some(fixture)=start_fixture().await else{return;};
        let tab=open_forms(&fixture).await;
        let wait=||BrowserAutomationAction::Wait{text:Some("later".into()),url_includes:None,timeout_ms:100};
        evaluate(&fixture,&tab,"setTimeout(()=>document.body.textContent='later',50);true").await;
        automate(&fixture,&tab,Default::default(),wait()).await.expect("second probe");
        evaluate(&fixture,&tab,"Object.defineProperty(document.body,'innerText',{get(){const until=performance.now()+500;while(performance.now()<until){}return 'later'}});true").await;
        assert_eq!(automate(&fixture,&tab,Default::default(),wait()).await.err().as_deref(),Some("BROWSER_TIMEOUT"));
        fixture.runtime.shutdown();
    }).await;
}

#[tokio::test(flavor = "current_thread")]
async fn wait_matches_hash_only_transition() {
    LocalSet::new()
        .run_until(async {
            let Some(fixture) = start_fixture().await else {
                return;
            };
            let tab = open_forms(&fixture).await;
            evaluate(
                &fixture,
                &tab,
                "setTimeout(()=>location.hash='/settings',100);true",
            )
            .await;
            automate(
                &fixture,
                &tab,
                BrowserAgentPolicy::default(),
                BrowserAutomationAction::Wait {
                    text: None,
                    url_includes: Some("#/settings".into()),
                    timeout_ms: 2000,
                },
            )
            .await
            .expect("hash route");
            fixture.runtime.shutdown();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn released_user_page_cannot_screenshot_denied_frames() {
    LocalSet::new()
        .run_until(async {
            let Some(fixture) = start_fixture().await else {
                return;
            };
            let (tab, policy) = released_embed(&fixture, false).await;
            assert_eq!(
                automate(&fixture, &tab, policy, BrowserAutomationAction::Screenshot)
                    .await
                    .err()
                    .as_deref(),
                Some("BROWSER_SITE_DENIED")
            );
            assert_eq!(
                current_tab(&fixture.runtime, &tab.tab_id)
                    .await
                    .expect("tab")
                    .holder,
                BrowserHolder::None
            );
            fixture.runtime.shutdown();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn inherited_blank_popup_rejects_denied_automation() {
    LocalSet::new()
        .run_until(async {
            let Some(fixture) = start_fixture().await else {
                return;
            };
            let origin = serve(Rc::new(|_| {
                html("<script>window.popup=window.open('about:blank')</script>")
            }))
            .await;
            let opener = open_as(&fixture, BrowserActor::User, &origin).await;
            let popup = eventually(async || {
                fixture
                    .runtime
                    .list(None)
                    .await
                    .expect("list")
                    .tabs
                    .into_iter()
                    .find(|tab| tab.tab_id != opener.tab_id)
            })
            .await;
            fixture
                .runtime
                .control(
                    BrowserControlRequest {
                        target: target(&popup),
                        actor: BrowserActor::User,
                        action: BrowserControlAction::Release,
                    },
                    None,
                )
                .await
                .expect("release");
            let mut policy = BrowserAgentPolicy::default();
            policy.defaults.access = BrowserPermission::Deny;
            for action in [
                BrowserAutomationAction::Evaluate {
                    expression: "document.title".into(),
                },
                BrowserAutomationAction::Wait {
                    text: None,
                    url_includes: Some("blank".into()),
                    timeout_ms: 500,
                },
            ] {
                assert_eq!(
                    automate(&fixture, &popup, policy.clone(), action).await,
                    Err("BROWSER_SITE_DENIED".into())
                );
            }
            fixture
                .runtime
                .control(
                    BrowserControlRequest {
                        target: target(&opener),
                        actor: BrowserActor::User,
                        action: BrowserControlAction::Release,
                    },
                    None,
                )
                .await
                .expect("release opener");
            evaluate(
                &fixture,
                &opener,
                "window.popup.setTimeout('confirm(1)', 100);true",
            )
            .await;
            let dialog = eventually(async || {
                current_tab(&fixture.runtime, &popup.tab_id)
                    .await
                    .and_then(|tab| tab.dialog)
            })
            .await;
            let error = fixture
                .runtime
                .dialog(
                    BrowserDialogRequest {
                        dialog_id: dialog.dialog_id,
                        target: target(&popup),
                        actor: agent(policy),
                        accept: true,
                        prompt_text: None,
                    },
                    None,
                )
                .await
                .expect_err("denied dialog");
            assert_eq!(
                as_domain_error(error.as_ref())
                    .expect("domain")
                    .code
                    .as_str(),
                "BROWSER_SITE_DENIED"
            );
            fixture.runtime.shutdown();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn previous_snapshot_refs_never_retarget() {
    LocalSet::new()
        .run_until(async {
            let Some(fixture) = start_fixture().await else {
                return;
            };
            let tab = open_forms(&fixture).await;
            let reference = reference_for(&snapshot_text(&fixture, &tab).await, "Fruit");
            evaluate(
                &fixture,
                &tab,
                "document.body.innerHTML='<button>Replacement</button>'",
            )
            .await;
            assert!(snapshot_text(&fixture, &tab).await.contains("Replacement"));
            assert_eq!(
                automate(
                    &fixture,
                    &tab,
                    BrowserAgentPolicy::default(),
                    BrowserAutomationAction::Hover { reference }
                )
                .await,
                Err("BROWSER_STALE_REF".into())
            );
            fixture.runtime.shutdown();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn browser_loss_removes_staged_download() {
    LocalSet::new()
        .run_until(async {
            let temp = tempfile::tempdir().expect("root");
            let mut options = BrowserRuntimeOptions::new("lost");
            options.temp_root = temp.path().to_owned();
            let runtime = BrowserRuntime::new(options);
            let (connection, _reader, writer) = testing::connected();
            let tab =
                super::runtime::testing::install_browser(&runtime, connection, "target", "session");
            tab.document
                .borrow_mut()
                .frames
                .insert("target".into(), "https://example.org".into());
            let staging =
                super::downloads::staging_dir(&runtime.0.base_dir, tab.browser_generation);
            let next =
                super::downloads::staging_dir(&runtime.0.base_dir, tab.browser_generation + 1);
            tokio::fs::create_dir_all(&next)
                .await
                .expect("next generation");
            tokio::fs::create_dir_all(&staging).await.expect("staging");
            super::downloads::will_begin(
                &runtime,
                &json!({"frameId":"target","guid":"pending","url":"https://example.org/file"}),
            );
            assert!(runtime.0.state.borrow().downloads.contains_key("pending"));
            tokio::fs::write(staging.join("pending.crdownload"), b"partial")
                .await
                .expect("stage");
            drop(writer);
            eventually(async || runtime.browser().is_none().then_some(())).await;
            eventually(async || {
                (!tokio::fs::try_exists(&staging).await.expect("exists")).then_some(())
            })
            .await;
            assert!(next.exists());
            runtime.shutdown();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn unreadable_child_marks_snapshot_incomplete() {
    LocalSet::new().run_until(async {
        let runtime=BrowserRuntime::new(BrowserRuntimeOptions::new("child-ax"));
        let (connection,mut reader,mut writer)=testing::connected();
        let tab=super::runtime::testing::install_browser(&runtime,connection,"target","session");
        tab.control(&BrowserActor::User,BrowserControlAction::Release,0).expect("release");
        let request=BrowserAutomationRequest{target:target(&tab.snapshot()),policy:Default::default(),action:BrowserAutomationAction::Snapshot};
        let capture=runtime.clone();
        let task=tokio::task::spawn_local(async move {capture.automate(request,None).await.expect("capture").result});
        loop {
            let call=read_message(&mut reader).await;
            if call["method"]=="Accessibility.getFullAXTree" && call["params"]["frameId"]=="child" {
                reply(&mut writer,json!({"id":call["id"],"error":{"code":-32000,"message":"unavailable"}})).await;
                break;
            }
            reply(&mut writer,json!({"id":call["id"],"result":{"frameTree":{"frame":{"id":"target","url":"about:blank"},"childFrames":[{"frame":{"id":"child","url":"https://example.org"}}]},"nodes":[]}})).await;
        }
        let BrowserAutomationResult::Snapshot{text,truncated,..}=task.await.expect("join") else{panic!("snapshot")};
        assert!(truncated && text.contains("not shown"),"{text}");
        runtime.shutdown();
    }).await;
}

#[tokio::test(flavor = "current_thread")]
async fn frame_commit_invalidates_in_progress_snapshot() {
    LocalSet::new().run_until(async {
        let runtime=BrowserRuntime::new(BrowserRuntimeOptions::new("snapshot-test"));
        let (connection,mut reader,mut writer)=testing::connected();
        let tab=super::runtime::testing::install_browser(&runtime,connection,"target","session");
        tab.control(&BrowserActor::User,BrowserControlAction::Release,0).expect("release");
        let request=BrowserAutomationRequest{target:target(&tab.snapshot()),policy:BrowserAgentPolicy::default(),action:BrowserAutomationAction::Snapshot};
        let capture=runtime.clone();
        let task=tokio::task::spawn_local(async move {capture.automate(request,None).await.map_err(code)});
        loop {
            let call=read_message(&mut reader).await;
            let done=call["method"]=="Accessibility.getFullAXTree";
            if done {reply(&mut writer,json!({"sessionId":"session","method":"Page.frameNavigated","params":{"frame":{"id":"target","url":"https://new.example/"}}})).await;}
            reply(&mut writer,json!({"id":call["id"],"result":{"targetInfo":{"url":"about:blank"},"frameTree":{"frame":{"id":"target","url":"about:blank"}},"nodes":[]}})).await;
            if done {break;}
        }
        assert_eq!(task.await.expect("join").err().as_deref(),Some("BROWSER_STALE_REF"));
        runtime.shutdown();
    }).await;
}

#[tokio::test(flavor = "current_thread")]
async fn embedded_downloads_remain_restricted_after_release() {
    LocalSet::new()
        .run_until(async {
            let Some(fixture) = start_fixture().await else {
                return;
            };
            let file = serve(Rc::new(|_| {
                (
                    200,
                    "Content-Disposition: attachment; filename=test.txt".into(),
                    "data".into(),
                )
            }))
            .await;
            let frame = serve(Rc::new(move |_| {
                html(&format!(
                    "<script>onmessage=()=>setTimeout(()=>location='{file}/file',500)</script>"
                ))
            }))
            .await;
            let pattern = frame.trim_start_matches("http://").to_owned();
            let origin = serve(Rc::new(move |_| {
                html(&format!("<iframe src='{frame}/'></iframe>"))
            }))
            .await;
            let policy = BrowserAgentPolicy {
                sites: vec![BrowserSiteRule {
                    pattern,
                    access: None,
                    downloads: Some(BrowserPermission::Deny),
                    uploads: None,
                }],
                ..BrowserAgentPolicy::default()
            };
            for release in [false, true] {
                let initial = if release {
                    BrowserAgentPolicy::default()
                } else {
                    policy.clone()
                };
                let tab = open_as(&fixture, agent(initial.clone()), &origin).await;
                automate(
                    &fixture,
                    &tab,
                    initial,
                    BrowserAutomationAction::Evaluate {
                        expression: "frames[0].postMessage('go','*')".into(),
                    },
                )
                .await
                .expect("trigger");
                if release {
                    fixture
                        .runtime
                        .control(
                            BrowserControlRequest {
                                target: target(&tab),
                                actor: agent(policy.clone()),
                                action: BrowserControlAction::Release,
                            },
                            None,
                        )
                        .await
                        .expect("release");
                }
                let download = eventually(async || {
                    current_tab(&fixture.runtime, &tab.tab_id)
                        .await?
                        .downloads
                        .into_iter()
                        .next()
                })
                .await;
                assert_eq!(download.state, BrowserDownloadState::Denied);
            }
            fixture.runtime.shutdown();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn refused_document_allows_recovery_on_the_same_tab() {
    use garcon_contract::browser::BrowserSitePermissionKind;
    LocalSet::new()
        .run_until(async {
            let Some(fixture) = start_fixture().await else {
                return;
            };
            let allowed = serve(Rc::new(|_| html("<title>Recovered</title>"))).await;
            let tab = open_as(&fixture, agent(Default::default()), "about:blank").await;
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
                .await
                .expect("listener");
            let refused = format!("http://{}", listener.local_addr().expect("address"));
            drop(listener);
            let navigate = async |navigation| {
                fixture
                    .runtime
                    .navigate(
                        BrowserNavigateRequest {
                            target: target(&tab),
                            actor: agent(Default::default()),
                            navigation,
                        },
                        None,
                    )
                    .await
            };
            let failure = navigate(BrowserNavigation::Url {
                url: refused.clone(),
            })
            .await
            .expect_err("refused");
            assert!(
                failure.to_string().contains("ERR_CONNECTION_REFUSED"),
                "{failure}"
            );
            let live = fixture.runtime.tabs().pop().expect("live tab");
            let origin = live.frame_origin(&live.target_id).expect("committed frame");
            let mut permissive = BrowserAgentPolicy::default();
            permissive.defaults.uploads = BrowserPermission::Allow;
            for permission in [
                BrowserSitePermissionKind::Uploads,
                BrowserSitePermissionKind::Downloads,
            ] {
                assert!(super::runtime::denies(&permissive, &origin, permission));
            }
            for action in [BrowserControlAction::Release, BrowserControlAction::Take] {
                fixture
                    .runtime
                    .control(
                        BrowserControlRequest {
                            target: target(&tab),
                            actor: agent(Default::default()),
                            action,
                        },
                        None,
                    )
                    .await
                    .expect("control");
            }
            for action in [
                BrowserAutomationAction::Snapshot,
                BrowserAutomationAction::Screenshot,
            ] {
                automate(&fixture, &tab, Default::default(), action)
                    .await
                    .expect("inspect error document");
            }
            let denied = fixture
                .runtime
                .navigate(
                    BrowserNavigateRequest {
                        target: target(&tab),
                        actor: agent(deny_site(&refused)),
                        navigation: BrowserNavigation::Reload,
                    },
                    None,
                )
                .await
                .expect_err("denied reload");
            assert_eq!(code(denied), "BROWSER_SITE_DENIED");
            navigate(BrowserNavigation::Reload)
                .await
                .expect("allowed reload");
            let recovered = navigate(BrowserNavigation::Url {
                url: allowed.clone(),
            })
            .await
            .expect("recover");
            assert_eq!(recovered.tab.tab_id, tab.tab_id);
            assert_eq!(recovered.tab.url, format!("{allowed}/"));
            navigate(BrowserNavigation::Url { url: refused })
                .await
                .expect_err("refused again");
            let back = navigate(BrowserNavigation::Back)
                .await
                .expect("back from error");
            assert_eq!(back.tab.url, format!("{allowed}/"));
            fixture.runtime.shutdown();
        })
        .await;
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
            let mut download_policy = policy.clone();
            download_policy.sites[0].access = None;
            download_policy.sites[0].downloads = Some(BrowserPermission::Deny);
            let _ = automate(
                &fixture,
                &tab,
                download_policy,
                BrowserAutomationAction::Click {
                    reference: link,
                    button: BrowserMouseButton::Left,
                    click_count: 1,
                },
            )
            .await;
            let download = eventually(async || {
                current_tab(&fixture.runtime, &tab.tab_id)
                    .await?
                    .downloads
                    .into_iter()
                    .next()
            })
            .await;
            assert_eq!(download.state, BrowserDownloadState::Denied);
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
async fn submit_stops_when_chromium_moves_focus_during_replacement() {
    LocalSet::new()
        .run_until(async {
            let Some(fixture) = start_fixture().await else {
                return;
            };
            let tab = open_forms(&fixture).await;
            evaluate(
                &fixture,
                &tab,
                r#"
                    document.body.innerHTML = '<div id=c contenteditable role=textbox>old text</div><div id=f contenteditable role=textbox>\n  <p>old</p>\n</div><input type=time value="10:30">';
                    window.enters = [];
                    document.addEventListener('keydown', event => {
                        if (event.key === 'Enter') enters.push(event.target.id);
                    }, true);
                "#,
            )
            .await;
            let submit = |reference, text: &str| BrowserAutomationAction::Type {
                reference,
                text: text.into(),
                submit: true,
            };
            let policy = BrowserAgentPolicy::default();
            let first = reference_for(&snapshot_text(&fixture, &tab).await, "textbox");
            assert_eq!(
                automate(&fixture, &tab, policy.clone(), submit(first, "step one")).await,
                Ok(BrowserAutomationResult::Done)
            );
            assert_eq!(
                evaluate(&fixture, &tab, "[document.activeElement.id, enters, c.lastElementChild.tagName]").await,
                Some(r#"["c",["c"],"DIV"]"#.into())
            );
            let next = reference_for(&snapshot_text(&fixture, &tab).await, "textbox");
            let (code, message) = automate_message(&fixture, &tab, policy, submit(next, "a  b")).await;
            assert_eq!(code, "BROWSER_ACTION_PARTIAL");
            assert!(message.starts_with("The requested field does not have focus."));
            assert_eq!(
                current_tab(&fixture.runtime, &tab.tab_id).await.expect("tab").holder,
                BrowserHolder::Agent
            );
            assert_eq!(
                evaluate(&fixture, &tab, "[document.activeElement.id, enters, c.textContent]").await,
                Some(r#"["f",["c"],"a  b"]"#.into())
            );
            fixture.runtime.shutdown();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn submit_preserves_contenteditable_lines_and_spaces() {
    LocalSet::new().run_until(async {
        let Some(fixture) = start_fixture().await else { return };
        let tab = open_forms(&fixture).await;
        let mut failures = Vec::new();
        for (initial, text) in [
            ("old", "new"), ("old", ""), ("<br>", ""), ("old", "a  b"),
            ("old", "a\n\nb"), ("old", "a\n"), ("old", "\na\n"), ("\n  <p>old</p>\n", "new"),
        ] {
            evaluate(&fixture, &tab, r#"
                document.body.innerHTML = '<div contenteditable role="textbox" aria-label="Composer">old</div>';
                window.enters = 0;
                document.body.firstElementChild.onkeydown = event => {
                    if (event.key === 'Enter') { enters++; event.preventDefault(); }
                };
            "#).await;
            evaluate(&fixture, &tab, &format!("document.body.firstElementChild.innerHTML = {}", json!(initial))).await;
            let reference = reference_for(&snapshot_text(&fixture, &tab).await, "Composer");
            let result = automate(&fixture, &tab, BrowserAgentPolicy::default(), BrowserAutomationAction::Type {
                reference, text: text.into(), submit: true,
            }).await;
            let count = evaluate(&fixture, &tab, "enters").await;
            if result != Ok(BrowserAutomationResult::Done) || count.as_deref() != Some("1") {
                let html = evaluate(&fixture, &tab, "document.body.firstElementChild.innerHTML").await;
                failures.push((initial, text, result, count, html));
            }
        }
        fixture.runtime.shutdown();
        assert!(failures.is_empty(), "{failures:?}");
    }).await;
}

async fn check_reverted_submit(markup: &str, handler: &str, requested: &str) {
    LocalSet::new()
        .run_until(async {
            let Some(fixture) = start_fixture().await else {
                return;
            };
            let tab = open_forms(&fixture).await;
            evaluate(
                &fixture,
                &tab,
                &format!(
                    r#"
                document.body.innerHTML = `{markup}`;
                const field = document.body.firstElementChild;
                field.setAttribute('aria-label', 'SubmitTarget');
                window.entered = [];
                window.handled = false;
                field.addEventListener('keydown', event => {{
                    if (event.key === 'Enter') entered.push(field.value ?? field.textContent);
                }});
                {handler}
            "#
                ),
            )
            .await;
            let reference = reference_for(&snapshot_text(&fixture, &tab).await, "SubmitTarget");
            let result = automate(
                &fixture,
                &tab,
                BrowserAgentPolicy::default(),
                BrowserAutomationAction::Type {
                    reference,
                    text: requested.into(),
                    submit: true,
                },
            )
            .await;
            assert_eq!(evaluate(&fixture, &tab, "entered").await, Some("[]".into()));
            assert_eq!(
                evaluate(&fixture, &tab, "handled").await,
                Some("true".into())
            );
            assert_eq!(result, Err("BROWSER_ACTION_PARTIAL".into()));
            fixture.runtime.shutdown();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn submit_refuses_cancelled_contenteditable_input() {
    for (initial, requested) in [
        ("old", "new"),
        ("\n  <p>old</p>\n", "new"),
        ("<br><div>a</div><div><br></div>", "\n\na\n"),
        ("old", ""),
    ] {
        check_reverted_submit(
            &format!("<div contenteditable role=\"textbox\">{initial}</div>"),
            "field.addEventListener('beforeinput', event => { handled = true; event.preventDefault(); })",
            requested,
        )
        .await;
    }
}

#[tokio::test(flavor = "current_thread")]
async fn submit_refuses_reverted_time_input() {
    check_reverted_submit(
        "<input type=time value=\"19:45\">",
        "field.addEventListener('change', () => { handled = true; field.value = '19:45'; })",
        "18:30",
    )
    .await;
}

async fn check_released_edit(
    fixture: &Fixture,
    tab: &BrowserTab,
    markup: &str,
    change: &str,
    text: &str,
    expected: &str,
) {
    evaluate(fixture, tab, &format!(r#"
        document.body.innerHTML = '<input id="other"><div>{markup}</div>';
        window.field = document.querySelector('div').firstElementChild;
        field.setAttribute('aria-label', 'Replacement');
        field.value = '42';
        other.focus();
        window.events = [];
        for (const name of ['focus','blur','input','change','keydown']) document.body.addEventListener(name, () => events.push(name), true);
    "#)).await;
    let reference = reference_for(&snapshot_text(fixture, tab).await, "Replacement");
    evaluate(fixture, tab, change).await;
    fixture
        .runtime
        .control(
            BrowserControlRequest {
                target: target(tab),
                actor: agent(BrowserAgentPolicy::default()),
                action: BrowserControlAction::Release,
            },
            None,
        )
        .await
        .expect("release");
    let action = BrowserAutomationAction::Type {
        reference,
        text: text.into(),
        submit: expected == "changed",
    };
    if expected == "accepted" {
        assert_eq!(
            automate(fixture, tab, BrowserAgentPolicy::default(), action).await,
            Ok(BrowserAutomationResult::Done)
        );
        assert_eq!(
            evaluate(fixture, tab, "field.value").await,
            Some(format!("\"{text}\""))
        );
        return;
    }
    let (_, message) = automate_message(fixture, tab, BrowserAgentPolicy::default(), action).await;
    if expected == "changed" {
        assert_eq!(
            evaluate(fixture, tab, "events.includes('keydown')").await,
            Some("false".into())
        );
        return;
    }
    assert_eq!(
        current_tab(&fixture.runtime, &tab.tab_id)
            .await
            .expect("tab")
            .holder,
        BrowserHolder::None,
        "{change}: {message}"
    );
    assert!(message.contains(expected), "{change}: {message}");
    assert_eq!(
        evaluate(
            fixture,
            tab,
            "[field.value, document.activeElement === other, events]"
        )
        .await,
        Some(r#"["42",true,[]]"#.into())
    );
}

#[tokio::test(flavor = "current_thread")]
async fn released_edits_require_exact_replacements() {
    LocalSet::new()
        .run_until(async {
            let Some(fixture) = start_fixture().await else {
                return;
            };
            let tab = open_forms(&fixture).await;
            for markup in [
                "<input type=number>",
                "<input maxlength=3>",
                "<textarea maxlength=3></textarea>",
            ] {
                check_released_edit(&fixture, &tab, markup, "true", "123abc", "did not accept")
                    .await;
                check_released_edit(&fixture, &tab, markup, "true", "123", "accepted").await;
                check_released_edit(&fixture, &tab, markup, "true", "", "accepted").await;
            }
            check_released_edit(
                &fixture,
                &tab,
                "<input>",
                "field.oninput = () => field.value = 'different'",
                "abc",
                "changed",
            )
            .await;
            fixture.runtime.shutdown();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn released_edits_require_rendered_active_editors() {
    LocalSet::new()
        .run_until(async {
            let Some(fixture) = start_fixture().await else {
                return;
            };
            let tab = open_forms(&fixture).await;
            for change in [
                "field.hidden = true",
                "field.style.visibility = 'hidden'",
                "field.parentElement.inert = true",
                "field.remove()",
            ] {
                check_released_edit(&fixture, &tab, "<input>", change, "abc", "not editable").await;
            }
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
            evaluate(&fixture, &tab, "window.previousFocus = document.body.appendChild(document.createElement('input')); previousFocus.focus(); window.events = []; for (const name of ['focus','blur','input','change']) document.addEventListener(name, () => events.push(name), true)").await;
            for readonly in [false, true] {
                let reference = reference_for(&snapshot_text(&fixture, &tab).await, "Delivery");
                evaluate(&fixture, &tab, &format!("document.querySelector('input').readOnly = {readonly}")).await;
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
                let (_, message) = automate_message(
                    &fixture,
                    &tab,
                    BrowserAgentPolicy::default(),
                    BrowserAutomationAction::Type {
                        reference,
                        text: "25:00".into(),
                        submit: false,
                    },
                )
                .await;
                assert_eq!(
                    current_tab(&fixture.runtime, &tab.tab_id).await.expect("tab").holder,
                    BrowserHolder::None
                );
                if readonly {
                    assert!(message.contains("not editable"), "{message}");
                } else {
                    assert!(message.contains("did not accept"), "{message}");
                }
                assert_eq!(
                    evaluate(&fixture, &tab, "[document.querySelector('input').value, document.activeElement === previousFocus, events]").await,
                    Some(r#"["19:30",true,[]]"#.into())
                );
            }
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
<form onsubmit="event.preventDefault(); window.sent = this.elements[0].value"><input aria-label="Prefilled" value="old"></form>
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
async fn disabled_field_does_not_redirect_typing() {
    LocalSet::new().run_until(async {
        let Some(fixture)=start_fixture().await else {return;};
        let tab=open_forms(&fixture).await;
        evaluate(&fixture,&tab,"document.body.innerHTML='<form><input id=a value=old><input disabled aria-label=Disabled></form>';document.forms[0].onsubmit=e=>{e.preventDefault();window.sent=true};a.focus();true").await;
        let reference=reference_for(&snapshot_text(&fixture,&tab).await,"Disabled");
        let result=automate(&fixture,&tab,Default::default(),BrowserAutomationAction::Type{reference,text:"wrong".into(),submit:true}).await;
        assert_eq!(evaluate(&fixture,&tab,"[a.value,!!window.sent]").await.as_deref(),Some("[\"old\",false]"));
        assert!(result.is_err());
        fixture.runtime.shutdown();
    }).await;
}

#[tokio::test(flavor = "current_thread")]
async fn refused_centre_scroll_does_not_claim() {
    LocalSet::new().run_until(async {
        let Some(fixture)=start_fixture().await else{return;};
        let origin=serve(Rc::new(|_|html("<iframe style='position:fixed;inset:0;width:100%;height:100%' src='data:text/html,blocked'></iframe>"))).await;
        let tab=open_as(&fixture,BrowserActor::User,&origin).await;
        release_user(&fixture,&tab).await;
        let action=BrowserAutomationAction::Scroll{reference:None,delta_x:0.,delta_y:100.};
        assert_eq!(automate(&fixture,&tab,Default::default(),action).await.err().as_deref(),Some("BROWSER_SITE_DENIED"));
        assert_eq!(current_tab(&fixture.runtime,&tab.tab_id).await.expect("tab").holder,BrowserHolder::None);
        fixture.runtime.shutdown();
    }).await;
}

#[tokio::test(flavor = "current_thread")]
async fn denied_upload_ancestor_leaves_tab_released() {
    LocalSet::new()
        .run_until(async {
            let Some(fixture) = start_fixture().await else {
                return;
            };
            let child = serve(Rc::new(|_| html("<input type=file aria-label=UploadHere>"))).await;
            let mut policy = BrowserAgentPolicy::default();
            policy.sites.push(BrowserSiteRule {
                pattern: child.trim_start_matches("http://").into(),
                access: None,
                downloads: None,
                uploads: Some(BrowserPermission::Allow),
            });
            let origin = serve(Rc::new(move |_| {
                html(&format!("<iframe src='{child}'></iframe>"))
            }))
            .await;
            let tab = open_as(&fixture, agent(Default::default()), &origin).await;
            let reference = reference_for(&snapshot_text(&fixture, &tab).await, "UploadHere");
            fixture
                .runtime
                .control(
                    BrowserControlRequest {
                        target: target(&tab),
                        actor: agent(policy.clone()),
                        action: BrowserControlAction::Release,
                    },
                    None,
                )
                .await
                .expect("release");
            let file = tempfile::NamedTempFile::new().expect("file");
            let (code, _) = automate_message(
                &fixture,
                &tab,
                policy,
                BrowserAutomationAction::Upload {
                    reference,
                    paths: vec![file.path().display().to_string()],
                },
            )
            .await;
            assert_eq!(code, "BROWSER_SITE_DENIED");
            assert_eq!(
                current_tab(&fixture.runtime, &tab.tab_id)
                    .await
                    .expect("tab")
                    .holder,
                BrowserHolder::None
            );
            fixture.runtime.shutdown();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn upload_in_first_frame_ignores_unrelated_siblings() {
    LocalSet::new()
        .run_until(async {
            let Some(fixture) = start_fixture().await else {
                return;
            };
            let origin = serve(Rc::new(|_| {
                html(&format!(
                    "<iframe srcdoc='<input type=file aria-label=UploadHere>'></iframe>{}",
                    "<iframe hidden srcdoc='empty'></iframe>".repeat(19)
                ))
            }))
            .await;
            let tab = open_as(&fixture, agent(Default::default()), &origin).await;
            let reference = reference_for(&snapshot_text(&fixture, &tab).await, "UploadHere");
            let file = tempfile::NamedTempFile::new().expect("file");
            let mut policy = BrowserAgentPolicy::default();
            policy.defaults.uploads = BrowserPermission::Allow;
            automate(
                &fixture,
                &tab,
                policy,
                BrowserAutomationAction::Upload {
                    reference,
                    paths: vec![file.path().display().to_string()],
                },
            )
            .await
            .expect("upload");
            assert_eq!(
                evaluate(
                    &fixture,
                    &tab,
                    "frames[0].document.querySelector('input').files.length"
                )
                .await
                .as_deref(),
                Some("1")
            );
            fixture.runtime.shutdown();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn pointer_ignores_unrelated_frames() {
    LocalSet::new()
        .run_until(async {
            let Some(fixture) = start_fixture().await else {
                return;
            };
            let origin = serve(Rc::new(|_| {
                html(&format!(
                    "<button onclick='document.title=1'>Top</button>{}",
                    "<iframe hidden srcdoc='x'></iframe>".repeat(24)
                ))
            }))
            .await;
            let tab = open_as(&fixture, agent(Default::default()), &origin).await;
            let result = automate(
                &fixture,
                &tab,
                Default::default(),
                BrowserAutomationAction::Snapshot,
            )
            .await
            .expect("snapshot");
            let BrowserAutomationResult::Snapshot {
                text, truncated, ..
            } = result
            else {
                panic!("snapshot")
            };
            assert!(truncated);
            let reference = reference_for(&text, "Top");
            automate(
                &fixture,
                &tab,
                Default::default(),
                BrowserAutomationAction::Click {
                    reference,
                    button: BrowserMouseButton::Left,
                    click_count: 1,
                },
            )
            .await
            .expect("top click");
            assert_eq!(
                evaluate(&fixture, &tab, "document.title").await.as_deref(),
                Some("\"1\"")
            );
            fixture.runtime.shutdown();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn click_buttons_match_pressed_and_released_masks() {
    LocalSet::new().run_until(async {
        let Some(fixture)=start_fixture().await else {return;};
        let tab=open_forms(&fixture).await;
        evaluate(&fixture,&tab,"document.body.innerHTML='<button>Button</button>';window.seen=[];oncontextmenu=e=>e.preventDefault();onmousedown=onmouseup=e=>seen.push([e.button,e.buttons]);true").await;
        let reference=reference_for(&snapshot_text(&fixture,&tab).await,"Button");
        for button in [BrowserMouseButton::Right,BrowserMouseButton::Middle] {
            automate(&fixture,&tab,Default::default(),BrowserAutomationAction::Click{reference:reference.clone(),button,click_count:1}).await.expect("click");
        }
        assert_eq!(evaluate(&fixture,&tab,"seen").await.as_deref(),Some("[[2,2],[2,0],[1,4],[1,0]]"));
        fixture.runtime.shutdown();
    }).await;
}

#[tokio::test(flavor = "current_thread")]
async fn denied_data_download_has_bounded_metadata() {
    LocalSet::new().run_until(async {
        let Some(fixture)=start_fixture().await else {return;};
        let tab=open_forms(&fixture).await;
        let mut policy=BrowserAgentPolicy::default();
        policy.defaults.downloads=BrowserPermission::Deny;
        automate(&fixture,&tab,policy,BrowserAutomationAction::Evaluate{expression:"const link=document.createElement('a');link.download='data.txt';link.href='data:text/plain,'+'x'.repeat(3*1024*1024);link.click();true".into()}).await.expect("trigger");
        let record=eventually(async ||current_tab(&fixture.runtime,&tab.tab_id).await?.downloads.into_iter().next()).await;
        assert_eq!(record.state,BrowserDownloadState::Denied);
        assert!(record.url.starts_with("data:text/plain") && record.url.len()<100);
        assert!(serde_json::to_vec(&fixture.runtime.list(None).await.expect("list")).expect("json").len()<16384);
        fixture.runtime.shutdown();
    }).await;
}

#[tokio::test(flavor = "current_thread")]
async fn takeover_dismisses_consecutive_select_change_dialogs() {
    LocalSet::new().run_until(async {
        let Some(fixture) = start_fixture().await else { return; };
        let tab = open_forms(&fixture).await;
        evaluate(&fixture,&tab,"document.querySelector('select').onchange=()=>window.answers=[confirm('first'),confirm('second')];0").await;
        let action = BrowserAutomationAction::Select {
            reference: reference_for(&snapshot_text(&fixture,&tab).await,"\"Fruit\""),
            values: vec!["cherry".into()],
        };
        tokio::select! {
            result = automate(&fixture,&tab,Default::default(),action)=>panic!("{result:?}"),
            _ = eventually(async || current_tab(&fixture.runtime,&tab.tab_id).await?.dialog)=>{}
        }
        let result = fixture.runtime.control(BrowserControlRequest{target:target(&tab),actor:BrowserActor::User,action:BrowserControlAction::Take},None).await.unwrap();
        assert_eq!(result.tab.holder,BrowserHolder::User);
        assert!(result.tab.dialog.is_none());
        release_user(&fixture,&tab).await;
        assert_eq!(evaluate(&fixture,&tab,"window.answers").await.as_deref(),Some("[false,false]"));
        fixture.runtime.shutdown();
    }).await;
}

#[tokio::test]
async fn takeover_rechecks_late_dialogs_without_granting_input_early() {
    LocalSet::new().run_until(async {
        let runtime = BrowserRuntime::new(BrowserRuntimeOptions::new("late-dialog"));
        let (connection,mut reader,mut writer) = testing::connected();
        let tab = super::runtime::testing::install_browser(&runtime,connection.clone(),"target","session");
        tab.control(&BrowserActor::User,BrowserControlAction::Release,0).unwrap();
        tab.claim(&agent(Default::default()),0).unwrap();
        let call = tokio::select! {
            result = connection.agent_call("session","session","Runtime.callFunctionOn",json!({"objectId":"select"}),Duration::from_secs(5))=>panic!("{result:?}"),
            call = read_message(&mut reader)=>call,
        };
        let take = runtime.control(BrowserControlRequest{target:target(&tab.snapshot()),actor:BrowserActor::User,action:BrowserControlAction::Take},None);
        let peer = async {
            eventually(async || tab.handoff().is_some().then_some(())).await;
            for message in ["first","closed concurrently","second"] {
                reply(&mut writer,json!({"sessionId":"session","method":"Page.javascriptDialogOpening","params":{"frameId":"target","type":"confirm","message":message}})).await;
                let dismissal = read_message(&mut reader).await;
                assert_eq!(dismissal["method"],"Page.handleJavaScriptDialog");
                assert_eq!(dismissal["params"]["accept"],false);
                assert_eq!(tab.snapshot().dialog.unwrap().message,message);
                assert_eq!(tab.holder(),BrowserHolder::Agent);
                if message == "closed concurrently" {
                    reply(&mut writer, json!({"sessionId":"session","method":"Page.javascriptDialogClosed","params":{}})).await;
                    reply(&mut writer, json!({"id":dismissal["id"],"error":{"code":-32000,"message":"No dialog is showing"}})).await;
                } else {
                    reply(&mut writer,json!({"id":dismissal["id"],"result":{}})).await;
                }
            }
            eventually(async || tab.snapshot().dialog.is_none().then_some(())).await;
            assert_eq!(tab.holder(),BrowserHolder::Agent);
            reply(&mut writer,json!({"id":call["id"],"result":{}})).await;
        };
        let (result,())=tokio::time::timeout(Duration::from_secs(6),async {tokio::join!(take,peer)}).await.unwrap();
        assert_eq!(result.unwrap().tab.holder,BrowserHolder::User);
        runtime.shutdown();
    }).await;
}

#[tokio::test]
async fn takeover_dismisses_confirm_blocking_disconnected_agent() {
    LocalSet::new().run_until(async {
        let Some(fixture) = start_fixture().await else { return; };
        let tab = open_as(&fixture,agent(Default::default()),&fixture.origin).await;
        tokio::select! {
            result = automate(&fixture,&tab,Default::default(),BrowserAutomationAction::Evaluate {expression:"window.answer=confirm('take?')".into()})=>panic!("{result:?}"),
            _ = eventually(async || current_tab(&fixture.runtime,&tab.tab_id).await?.dialog)=>{}
        }
        let result = fixture.runtime.control(BrowserControlRequest{target:target(&tab),actor:BrowserActor::User,action:BrowserControlAction::Take},None).await.unwrap();
        assert_eq!(result.tab.holder,BrowserHolder::User);
        assert!(result.tab.dialog.is_none());
        release_user(&fixture,&tab).await;
        assert_eq!(evaluate(&fixture,&tab,"window.answer").await.as_deref(),Some("false"));
        fixture.runtime.shutdown();
    }).await;
}

#[tokio::test(start_paused = true)]
async fn context_loss_retires_only_the_evaluation_when_chromium_never_replies() {
    LocalSet::new().run_until(async {
        for numeric in [false, true] {
            let runtime = BrowserRuntime::new(BrowserRuntimeOptions::new("context-loss"));
            let (connection, mut reader, mut writer) = testing::connected();
            let tab = super::runtime::testing::install_browser(&runtime, connection.clone(), "target", "session");
            tab.document.borrow_mut().main_context = Some("first".into());
            tab.document.borrow_mut().context_number = Some(7);
            let timeout = Duration::from_secs(10);
            let evaluation = connection.agent_call("session", "session", "Runtime.evaluate", json!({"uniqueContextId":"first"}), timeout);
            let navigate = connection.agent_call("session", "session", "Page.navigate", json!({}), timeout);
            let peer = async {
                let first = read_message(&mut reader).await;
                let second = read_message(&mut reader).await;
                let navigation = if first["method"] == "Page.navigate" { first } else { second };
                assert_eq!(navigation["method"], "Page.navigate");
                if numeric {
                    reply(&mut writer, json!({"sessionId":"session","method":"Runtime.executionContextDestroyed","params":{"executionContextId":7}})).await;
                } else {
                    reply(&mut writer, json!({"sessionId":"session","method":"Page.frameNavigated","params":{"frame":{"id":"target","url":"about:blank"}}})).await;
                    reply(&mut writer, json!({"sessionId":"session","method":"Runtime.executionContextsCleared","params":{}})).await;
                }
                reply(&mut writer, json!({"id":navigation["id"],"result":{}})).await;
            };
            let (evaluated, navigated, ()) = tokio::join!(evaluation, navigate, peer);
            assert!(matches!(evaluated, Err(CdpError::Protocol { .. })));
            navigated.unwrap();
            assert!(!connection.executing("session"));
            runtime.shutdown();
        }
    }).await;
}

#[tokio::test]
async fn text_wait_reauthorizes_after_context_destruction() {
    LocalSet::new().run_until(async {
        let runtime = BrowserRuntime::new(BrowserRuntimeOptions::new("probe"));
        let (connection,mut reader,mut writer) = testing::connected();
        let tab = super::runtime::testing::install_browser(&runtime,connection,"target","session");
        tab.control(&BrowserActor::User,BrowserControlAction::Release,0).unwrap();
        tab.document.borrow_mut().main_context = Some("first".into());
        let wait = runtime.automate(BrowserAutomationRequest {target:target(&tab.snapshot()),policy:Default::default(),action:BrowserAutomationAction::Wait{text:Some("ready".into()),url_includes:None,timeout_ms:5000}},None);
        let peer = async {
            for context in ["first","second"] {
                let mut checked = false;
                loop {
                    let call = read_message(&mut reader).await;
                    if call["method"]=="Runtime.evaluate" {
                        assert!(checked);
                        assert_eq!(call["params"]["uniqueContextId"],context);
                        if context=="first" {
                            reply(&mut writer,json!({"sessionId":"session","method":"Runtime.executionContextsCleared","params":{}})).await;
                            reply(&mut writer,json!({"sessionId":"session","method":"Runtime.executionContextCreated","params":{"context":{"uniqueId":"second","auxData":{"frameId":"target","isDefault":true}}}})).await;
                        } else {
                            reply(&mut writer,json!({"id":call["id"],"result":{"result":{"value":true}}})).await;
                        }
                        break;
                    }
                    assert_eq!(call["method"],"Page.getFrameTree");
                    checked=true;
                    reply(&mut writer,json!({"id":call["id"],"result":{"frameTree":{"frame":{"id":"target","url":"about:blank"}}}})).await;
                }
            }
        };
        let (result,())=tokio::time::timeout(Duration::from_secs(6),async {tokio::join!(wait,peer)}).await.unwrap();
        result.unwrap();
        runtime.shutdown();
    }).await;
}

#[tokio::test]
async fn cancelled_dialog_stays_reserved_until_cdp_rejection() {
    LocalSet::new().run_until(async {
        let runtime = BrowserRuntime::new(BrowserRuntimeOptions::new("answer"));
        let (connection,mut reader,mut writer) = testing::connected();
        let tab = super::runtime::testing::install_browser(&runtime,connection.clone(),"target","session");
        reply(&mut writer,json!({"sessionId":"session","method":"Page.javascriptDialogOpening","params":{"frameId":"target","type":"confirm"}})).await;
        let dialog = eventually(async || tab.snapshot().dialog).await;
        tab.control(&BrowserActor::User,BrowserControlAction::Release,0).unwrap();
        let answer = || runtime.dialog(BrowserDialogRequest{target:target(&tab.snapshot()),actor:agent(Default::default()),dialog_id:dialog.dialog_id.clone(),accept:true,prompt_text:None},None);
        let first = tokio::select! {result=answer()=>panic!("unexpected {result:?}"),request=read_message(&mut reader)=>request};
        assert_eq!(first["method"],"Page.handleJavaScriptDialog");
        assert_eq!(code(answer().await.unwrap_err()),"BROWSER_ACTION_FAILED");
        let take = runtime.control(BrowserControlRequest{target:target(&tab.snapshot()),actor:BrowserActor::User,action:BrowserControlAction::Take},None);
        assert!(tokio::time::timeout(Duration::from_millis(10),take).await.is_err());
        assert_eq!(tab.holder(),BrowserHolder::Agent);
        reply(&mut writer,json!({"id":first["id"],"error":{"code":-32000,"message":"rejected"}})).await;
        eventually(async || (!connection.answering(&dialog.dialog_id)).then_some(())).await;
        let peer = async {
            let retry = read_message(&mut reader).await;
            reply(&mut writer,json!({"id":retry["id"],"result":{}})).await;
        };
        let (result,())=tokio::join!(answer(),peer);
        assert!(result.unwrap().tab.dialog.is_none());
        runtime.shutdown();
    }).await;
}

#[tokio::test]
async fn agent_inventory_checks_dialog_origins_without_changing_viewer_inventory() {
    LocalSet::new().run_until(async {
        let runtime = BrowserRuntime::new(BrowserRuntimeOptions::new("inventory"));
        let (connection,_reader,mut writer) = testing::connected();
        let tab = super::runtime::testing::install_browser(&runtime,connection,"target","session");
        reply(&mut writer,json!({"sessionId":"session","method":"Page.javascriptDialogOpening","params":{"frameId":"target","type":"confirm"}})).await;
        let dialog = eventually(async || tab.snapshot().dialog).await;
        let check = || Ok(deny_site("denied.example"));
        let list = async || {
            let direct = runtime.list(Some(BrowserCall::Controller(&check))).await.unwrap();
            let cancellable = runtime.list(Some(BrowserCall::CancellableController {
                check: &check,
                signal: tokio_util::sync::CancellationToken::new(),
            })).await.unwrap();
            assert_eq!(direct.tabs[0].dialog, cancellable.tabs[0].dialog);
            direct.tabs.into_iter().next().unwrap().dialog
        };
        assert!(list().await.is_none());
        tab.control(&BrowserActor::User,BrowserControlAction::Release,0).unwrap();
        assert_eq!(list().await,Some(dialog.clone()));
        for origin in ["https://allowed.example","https://denied.example"] {
            tab.document.borrow_mut().frames.insert(tab.target_id.clone(),origin.into());
            tab.dialog.borrow_mut().origin = Some((tab.target_id.clone(),origin.into()));
            assert_eq!(list().await.is_some(),origin=="https://allowed.example");
        }
        assert_eq!(runtime.list(None).await.unwrap().tabs[0].dialog,Some(dialog));
        runtime.shutdown();
    }).await;
}

#[tokio::test(start_paused = true)]
async fn downloads_retry_only_the_latest_metadata_and_never_delay_close() {
    struct Pressure(RefCell<Vec<String>>);
    impl BrowserEventSink for Pressure {
        fn connection_id(&self) -> &str {
            "pressure"
        }
        fn send_event(&self, event: &BrowserEvent) {
            assert!(matches!(event, BrowserEvent::TabClosed { .. }));
            self.0.borrow_mut().push("close".into());
        }
        fn offer_metadata(&self, event: &BrowserEvent) -> bool {
            let BrowserEvent::TabUpdated { tab, .. } = event else {
                panic!("metadata")
            };
            self.0
                .borrow_mut()
                .push(tab.downloads.last().unwrap().id.clone());
            false
        }
    }
    LocalSet::new()
        .run_until(async {
            let runtime = BrowserRuntime::new(BrowserRuntimeOptions::new("pressure"));
            let (connection, _reader, _writer) = testing::connected();
            let tab =
                super::runtime::testing::install_browser(&runtime, connection, "target", "session");
            let sink = Rc::new(Pressure(RefCell::default()));
            runtime.subscribe(sink.clone(), None).await.unwrap();
            for id in 0..20 {
                super::downloads::will_begin(
                    &runtime,
                    &json!({"frameId":"target","guid":id.to_string(),"url":"https://example.org/"}),
                );
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
            assert_eq!(&*sink.0.borrow(), &["19", "19"]);
            runtime.close_tab_locally(&tab, BrowserCloseReason::Closed);
            tokio::time::sleep(Duration::from_millis(250)).await;
            assert_eq!(&*sink.0.borrow(), &["19", "19", "close"]);
            runtime.shutdown();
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
                dialog_id: fixture.runtime.tabs()[0]
                    .snapshot()
                    .dialog
                    .expect("prompt")
                    .dialog_id,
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

            let replacement =
                open_dialog("setTimeout(()=>window.answer=prompt('q','x'.repeat(2400)),0);1").await;
            assert_ne!(dialog.dialog_id, replacement.dialog_id);
            let stale = BrowserDialogRequest {
                dialog_id: dialog.dialog_id,
                ..answer(true, Some("wrong"))
            };
            let error = fixture
                .runtime
                .dialog(stale, None)
                .await
                .expect_err("stale prompt");
            assert_eq!(code(error), "BROWSER_ACTION_FAILED");
            fixture
                .runtime
                .dialog(answer(true, None), None)
                .await
                .expect("default");
            assert_eq!(
                evaluate(&fixture, &tab, "window.answer.length")
                    .await
                    .as_deref(),
                Some("2400")
            );
            open_dialog("setTimeout(()=>window.answer=prompt('q'),0);1").await;
            let error = fixture
                .runtime
                .dialog(answer(true, Some(&"x".repeat(65537))), None)
                .await
                .expect_err("oversized");
            assert_eq!(code(error), "VALIDATION_FAILED");
            fixture
                .runtime
                .dialog(answer(false, None), None)
                .await
                .expect("dismiss");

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
async fn submit_does_not_reauthorize_after_enter_changes_focus() {
    LocalSet::new().run_until(async {
        let Some(fixture) = start_fixture().await else {return;};
        let tab = open_forms(&fixture).await;
        for destination in ["document.querySelector('iframe').contentWindow.focus()", "location.href='/result'"] {
            evaluate(&fixture,&tab,&format!("document.body.innerHTML='<input aria-label=Search><iframe srcdoc=empty></iframe>';document.querySelector('input').oninput=()=>document.body.append(document.createElement('iframe'));document.querySelector('input').onkeydown=()=>{{document.title='submitted';{destination}}};true")).await;
            let reference = reference_for(&snapshot_text(&fixture,&tab).await,"Search");
            automate(&fixture,&tab,Default::default(),BrowserAutomationAction::Type{reference,text:"query".into(),submit:true}).await.expect("submit");
            eventually(async || current_tab(&fixture.runtime,&tab.tab_id).await.filter(|page|if destination.starts_with("location"){page.url.ends_with("/result")}else{page.title=="submitted"})).await;
        }
        fixture.runtime.shutdown();
    }).await;
}

#[tokio::test(flavor = "current_thread")]
async fn empty_replacement_submits_empty_text() {
    LocalSet::new()
        .run_until(async {
            let Some(fixture) = start_fixture().await else {
                return;
            };
            let tab = open_forms(&fixture).await;
            let reference = reference_for(&snapshot_text(&fixture, &tab).await, "\"Prefilled\"");
            automate(
                &fixture,
                &tab,
                BrowserAgentPolicy::default(),
                BrowserAutomationAction::Type {
                    reference,
                    text: String::new(),
                    submit: true,
                },
            )
            .await
            .expect("type and submit");
            assert_eq!(
                evaluate(&fixture, &tab, "window.sent").await,
                Some("\"\"".into())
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
            for values in [&["missing"][..], &["Blue", "missing"]] {
                let (code, message) = automate_message(&fixture, &tab, BrowserAgentPolicy::default(), select(&colors, values)).await;
                assert_eq!(code, "BROWSER_ACTION_FAILED");
                assert!(message.contains("Not all values"), "{message}");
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
            fixture
                .runtime
                .control(
                    BrowserControlRequest {
                        target: target(&tab),
                        actor: agent(Default::default()),
                        action: BrowserControlAction::Release,
                    },
                    None,
                )
                .await
                .expect("release");
            let directory = tempfile::tempdir().expect("temp dir");
            let missing = directory.path().join("nope.txt");
            let file = tempfile::NamedTempFile::new().expect("file");
            let fruit = reference_for(&snapshot, "\"Fruit\"");
            let cases = [
                (
                    &input,
                    "relative.txt".to_owned(),
                    "relative.txt is not an absolute path.",
                ),
                (
                    &input,
                    missing.to_string_lossy().into_owned(),
                    "does not exist on this executor.",
                ),
                (
                    &input,
                    directory.path().to_string_lossy().into_owned(),
                    "is not a regular file on this executor.",
                ),
                (
                    &fruit,
                    file.path().display().to_string(),
                    "is not a file input.",
                ),
            ];
            for (reference, path, expected) in cases {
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
                        reference: reference.clone(),
                        paths: vec![path.clone()],
                    },
                )
                .await;
                assert_eq!(code, "BROWSER_ACTION_FAILED");
                assert!(message.contains(expected), "{path}: {message}");
                assert_eq!(
                    current_tab(&fixture.runtime, &tab.tab_id)
                        .await
                        .expect("tab")
                        .holder,
                    BrowserHolder::None
                );
            }
            fixture.runtime.shutdown();
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn uploads_distinguish_invalid_targets_from_uncertain_dispatch() {
    LocalSet::new().run_until(async {
        let file = tempfile::NamedTempFile::new().expect("file");
        for (element, rejection, expected) in [
            ("select", None, "BROWSER_ACTION_FAILED"),
            ("input", Some("Node is not a file input element"), "BROWSER_ACTION_FAILED"),
            ("input", Some("Execution context was destroyed"), "BROWSER_ACTION_PARTIAL"),
            ("input", None, "BROWSER_TIMEOUT"),
        ] {
            let runtime = BrowserRuntime::new(BrowserRuntimeOptions::new("upload"));
            let (connection, mut reader, mut writer) = testing::connected();
            let tab = super::runtime::testing::install_browser(&runtime, connection, "target", "session");
            tab.control(&BrowserActor::User, BrowserControlAction::Release, 0).unwrap();
            tab.document.borrow_mut().refs.insert("e1".into(), super::tab::RefTarget {
                backend_node_id: 7,
                frame_id: None,
                frame_url: "about:blank".into(),
            });
            let mut policy = BrowserAgentPolicy::default();
            policy.defaults.uploads = BrowserPermission::Allow;
            let action = runtime.automate(BrowserAutomationRequest {
                target: target(&tab.snapshot()),
                policy,
                action: BrowserAutomationAction::Upload {
                    reference: "e1".into(),
                    paths: vec![file.path().display().to_string()],
                },
            }, None);
            let peer = async {
                loop {
                    let call = read_message(&mut reader).await;
                    let result = match call["method"].as_str().unwrap() {
                        "Page.getFrameTree" => json!({"frameTree":{"frame":{"id":"target","url":"about:blank"}}}),
                        "DOM.describeNode" => {
                            assert_eq!(tab.holder(), BrowserHolder::None);
                            assert_eq!(call["params"]["backendNodeId"], 7);
                            json!({"node":{"localName":element,"attributes":["id","file","type","FILE"]}})
                        }
                        "DOM.setFileInputFiles" => {
                            assert_eq!(element, "input");
                            if let Some(message) = rejection {
                                reply(&mut writer, json!({"id":call["id"],"error":{"code":-32000,"message":message}})).await;
                            }
                            break;
                        }
                        method => panic!("unexpected method {method}"),
                    };
                    reply(&mut writer, json!({"id":call["id"],"result":result})).await;
                    if element == "select" && call["method"] == "DOM.describeNode" {
                        break;
                    }
                }
            };
            let (result, ()) = tokio::join!(action, peer);
            let error = result.unwrap_err();
            let domain = as_domain_error(error.as_ref()).unwrap();
            assert_eq!(domain.code.as_str(), expected);
            assert_eq!(domain.message.contains("not a file input"), expected == "BROWSER_ACTION_FAILED");
            if element == "select" {
                assert_eq!(tab.holder(), BrowserHolder::None);
            }
            runtime.shutdown();
        }
    }).await;
}
