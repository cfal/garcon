use std::{cell::RefCell, rc::Rc};

use garcon_contract::{
    terminal::{
        TerminalAttachIntent, TerminalCreateRequest, TerminalErrorCode,
        TerminalStreamServerMessage, TerminalStreamServerPayload, parse_terminal_metadata,
    },
    terminal_error::TerminalError,
};
use garcon_interface::errors::executor_disconnect::as_agent_call_error;
use garcon_interface::{
    errors::AgentDeliveryOutcome,
    resources::ExecutorResult,
    terminals::{
        ExecutionTerminalService, TerminalAttachKind, TerminalAttachRequest, TerminalAuthority,
        TerminalPeer,
    },
};
use garcon_js::Number;
use garcon_link::{rpc::ExecutorRpc, rpc_lane::RpcLane, terminal_protocol::TerminalNotification};
use indexmap::IndexSet;
use serde_json::{Value, json};
use tokio::task::LocalSet;

use super::{
    remote_client_worker_fixture::{Answer, EXECUTOR, Worker, fail, reply},
    remote_terminals::RemoteTerminalService,
};

const RUNTIME: &str = "11111111-1111-4111-8111-111111111111";
const OTHER_RUNTIME: &str = "22222222-2222-4222-8222-222222222222";
const SESSION: &str = "33333333-3333-4333-8333-333333333333";
const OTHER_EXECUTOR: &str = "cccccccc-cccc-4ccc-8ccc-cccccccccccc";

#[derive(Default)]
struct Peer {
    owned: RefCell<IndexSet<String>>,
    messages: RefCell<Vec<TerminalStreamServerMessage>>,
}

impl TerminalPeer for Peer {
    fn connection_id(&self) -> &str {
        "connection"
    }

    fn owned_terminal_ids(&self) -> &RefCell<IndexSet<String>> {
        &self.owned
    }

    fn send_terminal_message(&self, message: TerminalStreamServerMessage) {
        self.messages.borrow_mut().push(message);
    }
}

fn terminal(executor: &str, runtime: &str) -> String {
    format!("{executor}/{runtime}/{SESSION}")
}

fn metadata(id: &str) -> Value {
    json!({
        "terminalId": id,
        "displaySequence": 1,
        "latestOutputSequence": 0,
        "title": null,
        "initialWorkingDirectory": "/fixture",
        "createdAt": "2026-01-01T00:00:00.000Z",
        "processStatus": "running",
        "attachmentStatus": "detached",
        "exitCode": null,
    })
}

fn authority() -> TerminalAuthority {
    TerminalAuthority {
        key: "authority".into(),
        expires_at_ms: None,
    }
}

fn attach_request(terminal_id: &str) -> TerminalAttachRequest {
    TerminalAttachRequest {
        r#type: TerminalAttachKind::TerminalAttach,
        terminal_id: terminal_id.to_owned(),
        client_id: "client".into(),
        after_sequence: Number(0.0),
        intent: TerminalAttachIntent::Restore,
        attachment_epoch: None,
        attachment_id: Some("chosen-by-the-caller".into()),
    }
}

fn service(worker: &Worker) -> RemoteTerminalService {
    RemoteTerminalService::new(worker.sessions.clone())
}

fn primary(worker: &Worker) -> Rc<ExecutorRpc> {
    worker
        .sessions
        .current(RpcLane::Primary)
        .borrow()
        .as_ref()
        .unwrap()
        .rpc
        .clone()
}

fn terminal_error<T>(result: ExecutorResult<T>) -> (TerminalErrorCode, String, u16) {
    let error = result.err().expect("the call fails");
    let error = error
        .downcast_ref::<TerminalError>()
        .unwrap_or_else(|| panic!("not a terminal error: {error}"));
    (error.code, error.message.clone(), error.status)
}

fn assert_unavailable<T>(result: ExecutorResult<T>) {
    let error = result.err().expect("the call fails");
    let error = as_agent_call_error(error.as_ref()).expect("an agent call error");
    assert_eq!(error.outcome, AgentDeliveryOutcome::NotDispatched);
    assert_eq!(error.message, "Terminal attachment is unavailable");
}

#[tokio::test]
async fn the_inventory_is_listed_on_the_primary_lane_and_checked_against_the_executor() {
    LocalSet::new()
        .run_until(async {
            let inventory = |terminal_id: String, runtime: Option<&str>| {
                let mut reply = json!({
                    "success": true,
                    "terminals": [metadata(&terminal_id)],
                    "attachmentEpoch": "44444444-4444-4444-8444-444444444444",
                });
                if let Some(runtime) = runtime {
                    reply["terminalRuntimeId"] = json!(runtime);
                }
                reply
            };
            let worker = Worker::new(reply(inventory(terminal(EXECUTOR, RUNTIME), Some(RUNTIME))));
            let listed = service(&worker).list(authority(), None).await.unwrap();
            assert_eq!(listed.terminals.len(), 1);
            {
                let calls = worker.calls.borrow();
                assert_eq!(
                    (calls[0].lane, calls[0].method.as_str()),
                    (RpcLane::Primary, "terminals.list")
                );
                assert_eq!(
                    calls[0].request,
                    json!({"authority": {"key": "authority", "expiresAtMs": null}})
                );
            }

            for invalid in [
                inventory(terminal(OTHER_EXECUTOR, RUNTIME), Some(RUNTIME)),
                inventory(terminal(EXECUTOR, OTHER_RUNTIME), Some(RUNTIME)),
                inventory(terminal(EXECUTOR, RUNTIME), None),
            ] {
                let worker = Worker::new(reply(invalid));
                assert_eq!(
                    terminal_error(service(&worker).list(authority(), None).await),
                    (
                        TerminalErrorCode::TERMINAL_INTERNAL,
                        "Invalid terminal inventory.".to_owned(),
                        502
                    )
                );
            }
        })
        .await;
}

#[tokio::test]
async fn a_created_terminal_must_belong_to_the_expected_runtime() {
    LocalSet::new()
        .run_until(async {
            let request = || TerminalCreateRequest {
                request_id: "request".into(),
                executor_id: None,
                expected_terminal_runtime_id: Some(RUNTIME.into()),
                requested_initial_working_directory: Some("/fixture".into()),
            };
            let created = |id: String| json!({"success": true, "terminal": metadata(&id)});
            let worker = Worker::new(reply(created(terminal(EXECUTOR, RUNTIME))));
            let response = service(&worker)
                .create(authority(), request(), None)
                .await
                .unwrap();
            assert_eq!(response.terminal.terminal_id, terminal(EXECUTOR, RUNTIME));
            {
                let calls = worker.calls.borrow();
                assert_eq!(
                    (calls[0].lane, calls[0].method.as_str()),
                    (RpcLane::Primary, "terminals.create")
                );
                assert_eq!(calls[0].request["requestId"], "request");
                assert_eq!(calls[0].request["expectedTerminalRuntimeId"], RUNTIME);
                assert_eq!(calls[0].request["authority"]["key"], "authority");
            }

            let worker = Worker::new(reply(created(terminal(EXECUTOR, OTHER_RUNTIME))));
            assert_eq!(
                terminal_error(service(&worker).create(authority(), request(), None).await),
                (
                    TerminalErrorCode::TERMINAL_OUTCOME_UNKNOWN,
                    "Invalid terminal create response. Refresh the terminal list.".to_owned(),
                    502
                )
            );
        })
        .await;
}

#[tokio::test]
async fn rename_and_terminate_must_answer_for_the_terminal_they_were_sent_for() {
    LocalSet::new()
        .run_until(async {
            let id = terminal(EXECUTOR, RUNTIME);
            let other = terminal(EXECUTOR, OTHER_RUNTIME);
            let worker = Worker::new(reply(
                json!({"success": true, "terminalId": id, "title": "Build"}),
            ));
            let renamed = service(&worker)
                .rename(authority(), id.clone(), Some("Build".into()), None)
                .await
                .unwrap();
            assert_eq!(renamed.title.as_deref(), Some("Build"));
            {
                let calls = worker.calls.borrow();
                assert_eq!(
                    (calls[0].lane, calls[0].method.as_str()),
                    (RpcLane::Primary, "terminals.rename")
                );
                assert_eq!(calls[0].request["terminalId"], json!(id));
                assert_eq!(calls[0].request["title"], "Build");
            }

            let worker = Worker::new(reply(
                json!({"success": true, "terminalId": other, "title": "Build"}),
            ));
            assert_eq!(
                terminal_error(
                    service(&worker)
                        .rename(authority(), id.clone(), Some("Build".into()), None)
                        .await
                ),
                (
                    TerminalErrorCode::TERMINAL_OUTCOME_UNKNOWN,
                    "Invalid terminal rename response.".to_owned(),
                    502
                )
            );

            let worker = Worker::new(reply(
                json!({"success": true, "terminalId": id, "terminal": null}),
            ));
            service(&worker)
                .terminate(authority(), id.clone(), "stop".into(), None)
                .await
                .unwrap();
            assert_eq!(
                worker.methods(),
                [(RpcLane::Primary, "terminals.terminate".to_owned())]
            );
            assert_eq!(worker.calls.borrow()[0].request["requestId"], "stop");

            let worker = Worker::new(reply(
                json!({"success": true, "terminalId": other, "terminal": null}),
            ));
            assert_eq!(
                terminal_error(
                    service(&worker)
                        .terminate(authority(), id, "stop".into(), None)
                        .await
                ),
                (
                    TerminalErrorCode::TERMINAL_OUTCOME_UNKNOWN,
                    "Invalid terminal terminate response.".to_owned(),
                    502
                )
            );
        })
        .await;
}

#[tokio::test]
async fn an_attachment_carries_input_resize_and_notifications_until_the_terminal_ends() {
    LocalSet::new()
        .run_until(async {
            let id = terminal(EXECUTOR, RUNTIME);
            let worker = Worker::new(reply(json!(null)));
            let terminals = service(&worker);
            let peer = Rc::new(Peer::default());
            let shared: Rc<dyn TerminalPeer> = peer.clone();
            terminals
                .attach(authority(), shared.clone(), attach_request(&id))
                .await
                .unwrap();
            terminals
                .input(authority(), shared.clone(), id.clone(), "ls\n".into())
                .await
                .unwrap();
            terminals
                .resize(
                    authority(),
                    shared.clone(),
                    id.clone(),
                    Number(80.0),
                    Number(24.0),
                )
                .await
                .unwrap();
            let attachment_id = worker.calls.borrow()[0].request["attachmentId"]
                .as_str()
                .unwrap()
                .to_owned();
            {
                let calls = worker.calls.borrow();
                assert_ne!(attachment_id, "chosen-by-the-caller");
                assert_eq!(
                    calls
                        .iter()
                        .map(|call| (call.lane, call.method.as_str()))
                        .collect::<Vec<_>>(),
                    [
                        (RpcLane::Primary, "terminals.attach"),
                        (RpcLane::Primary, "terminals.input"),
                        (RpcLane::Primary, "terminals.resize"),
                    ]
                );
                assert_eq!(calls[0].request["terminalId"], json!(id));
                assert_eq!(
                    calls[1].request,
                    json!({
                        "authority": {"key": "authority", "expiresAtMs": null},
                        "attachmentId": attachment_id,
                        "terminalId": id,
                        "type": "terminal-input",
                        "data": "ls\n",
                    })
                );
                assert_eq!(calls[2].request["type"], "terminal-resize");
                assert_eq!(
                    (
                        calls[2].request["cols"].as_f64(),
                        calls[2].request["rows"].as_f64()
                    ),
                    (Some(80.0), Some(24.0))
                );
            }

            let notification = |payload| TerminalNotification {
                attachment_id: attachment_id.clone(),
                message: TerminalStreamServerMessage {
                    payload,
                    attachment_id: None,
                },
            };
            let attached = TerminalStreamServerPayload::TerminalAttached {
                terminal: parse_terminal_metadata(&metadata(&id)).unwrap(),
                replay: Vec::new(),
            };
            let bulk = worker
                .sessions
                .current(RpcLane::Bulk)
                .borrow()
                .as_ref()
                .unwrap()
                .rpc
                .clone();
            terminals
                .receive(notification(attached.clone()), &bulk)
                .unwrap();
            assert!(peer.messages.borrow().is_empty(), "another link is ignored");
            terminals
                .receive(notification(attached), &primary(&worker))
                .unwrap();
            assert!(peer.owned.borrow().contains(&id));
            assert_eq!(peer.messages.borrow().len(), 1);

            let mismatch = terminals.receive(
                notification(TerminalStreamServerPayload::TerminalTerminated {
                    terminal_id: terminal(EXECUTOR, OTHER_RUNTIME),
                }),
                &primary(&worker),
            );
            assert_eq!(
                mismatch.err().unwrap().to_string(),
                "Terminal notification target mismatch"
            );

            terminals
                .receive(
                    notification(TerminalStreamServerPayload::TerminalTerminated {
                        terminal_id: id.clone(),
                    }),
                    &primary(&worker),
                )
                .unwrap();
            assert!(peer.owned.borrow().is_empty());
            assert_eq!(peer.messages.borrow().len(), 2);
            assert_unavailable(
                terminals
                    .input(authority(), shared, id, "after".into())
                    .await,
            );
            assert_eq!(worker.calls.borrow().len(), 3);
        })
        .await;
}

#[tokio::test]
async fn a_failed_attach_is_forgotten_unless_takeover_is_required() {
    LocalSet::new()
        .run_until(async {
            let id = terminal(EXECUTOR, RUNTIME);
            for (code, kept) in [
                (TerminalErrorCode::TERMINAL_UNAVAILABLE, false),
                (TerminalErrorCode::TERMINAL_TAKEOVER_REQUIRED, true),
            ] {
                let answer: Answer =
                    fail(Rc::new(TerminalError::with_status(code, "refused", 409)));
                let worker = Worker::new(answer);
                let terminals = service(&worker);
                let peer: Rc<dyn TerminalPeer> = Rc::new(Peer::default());
                assert_eq!(
                    terminal_error(
                        terminals
                            .attach(authority(), peer.clone(), attach_request(&id))
                            .await
                    )
                    .0,
                    code
                );
                let input = terminals
                    .input(authority(), peer, id.clone(), "x".into())
                    .await;
                if kept {
                    assert_eq!(terminal_error(input).0, code);
                    assert_eq!(worker.calls.borrow().len(), 2);
                } else {
                    assert_unavailable(input);
                    assert_eq!(worker.calls.borrow().len(), 1);
                }
            }
        })
        .await;
}

#[tokio::test]
async fn disconnecting_tells_every_attached_peer_and_releases_its_terminals() {
    LocalSet::new()
        .run_until(async {
            let worker = Worker::new(reply(json!(null)));
            let terminals = service(&worker);
            let peer = Rc::new(Peer::default());
            let shared: Rc<dyn TerminalPeer> = peer.clone();
            let ids = [
                terminal(EXECUTOR, RUNTIME),
                terminal(EXECUTOR, OTHER_RUNTIME),
            ];
            for id in &ids {
                terminals
                    .attach(authority(), shared.clone(), attach_request(id))
                    .await
                    .unwrap();
                peer.owned.borrow_mut().insert(id.clone());
            }
            terminals.disconnect();
            assert!(peer.owned.borrow().is_empty());
            {
                let messages = peer.messages.borrow();
                assert_eq!(messages.len(), 2);
                for (message, id) in messages.iter().zip(&ids) {
                    assert_eq!(
                        message.payload,
                        TerminalStreamServerPayload::TerminalError {
                            terminal_id: Some(id.clone()),
                            code: TerminalErrorCode::TERMINAL_UNAVAILABLE,
                            message: "Terminal executor disconnected.".into(),
                        }
                    );
                }
            }
            assert_unavailable(
                terminals
                    .input(authority(), shared, ids[0].clone(), "x".into())
                    .await,
            );
        })
        .await;
}

#[tokio::test]
async fn detaching_a_peer_drops_only_its_own_attachments() {
    LocalSet::new()
        .run_until(async {
            let id = terminal(EXECUTOR, RUNTIME);
            let worker = Worker::new(reply(json!(null)));
            let terminals = service(&worker);
            let first: Rc<dyn TerminalPeer> = Rc::new(Peer::default());
            let second: Rc<dyn TerminalPeer> = Rc::new(Peer::default());
            for peer in [&first, &second] {
                terminals
                    .attach(authority(), peer.clone(), attach_request(&id))
                    .await
                    .unwrap();
            }
            terminals.detach_peer(authority(), first.clone());
            assert_unavailable(
                terminals
                    .input(authority(), first, id.clone(), "x".into())
                    .await,
            );
            terminals
                .input(authority(), second, id, "x".into())
                .await
                .unwrap();
        })
        .await;
}

#[tokio::test]
async fn attachments_are_bounded() {
    LocalSet::new()
        .run_until(async {
            let id = terminal(EXECUTOR, RUNTIME);
            let worker = Worker::new(reply(json!(null)));
            let terminals = service(&worker);
            let peer: Rc<dyn TerminalPeer> = Rc::new(Peer::default());
            for _ in 0..256 {
                terminals
                    .attach(authority(), peer.clone(), attach_request(&id))
                    .await
                    .unwrap();
            }
            assert_eq!(
                terminal_error(
                    terminals
                        .attach(authority(), peer, attach_request(&id))
                        .await
                ),
                (
                    TerminalErrorCode::TERMINAL_BACKPRESSURE,
                    "Terminal attachment budget exhausted.".to_owned(),
                    429
                )
            );
            assert_eq!(worker.calls.borrow().len(), 256);
        })
        .await;
}
