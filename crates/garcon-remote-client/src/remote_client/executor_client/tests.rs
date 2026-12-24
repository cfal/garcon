use std::{cell::Cell, rc::Rc, time::Duration};

use garcon_base::errors::{SharedDiagnosticError, abort_error_with_message};
use garcon_interface::{
    abort_signal::AbortSignal,
    execution_runtime::{
        ExecutionProjectInspectRequest, ExecutionProjectService, ResolveFileMentionsRequest,
        TicketProjectDefaultRequest,
    },
    resources::ExecutorCallOptions,
};
use garcon_link::rpc_lane::RpcLane;
use serde_json::json;
use tokio::{task::LocalSet, time};

use super::RemoteProjects;
use crate::remote_client::remote_client_worker_fixture::{Worker, hold, reply};

fn projects(worker: &Worker) -> RemoteProjects {
    RemoteProjects(worker.sessions.clone())
}

fn aborting(signal: &AbortSignal) -> Option<ExecutorCallOptions<AbortSignal>> {
    Some(ExecutorCallOptions {
        signal: Some(signal.clone()),
        ..Default::default()
    })
}

#[tokio::test]
async fn project_calls_go_to_the_primary_lane_with_their_requests() {
    LocalSet::new()
        .run_until(async {
            let worker = Worker::new(reply(json!("/fixture/notes.txt")));
            let resolved = projects(&worker)
                .resolve_file_mentions(
                    ResolveFileMentionsRequest {
                        project_path: "/fixture".into(),
                        command: "@notes".into(),
                    },
                    None,
                )
                .await
                .unwrap();
            assert_eq!(resolved, "/fixture/notes.txt");
            assert!(
                projects(&worker)
                    .inspect(
                        ExecutionProjectInspectRequest {
                            project_path: "/fixture".into(),
                            include_git_repository: Some(true),
                        },
                        None,
                    )
                    .await
                    .is_err()
            );
            assert!(
                projects(&worker)
                    .ticket_project_default(
                        TicketProjectDefaultRequest {
                            project_path: "/fixture".into(),
                        },
                        None,
                    )
                    .await
                    .is_err()
            );
            assert_eq!(
                worker.methods(),
                [
                    (RpcLane::Primary, "projects.resolveFileMentions".to_owned()),
                    (RpcLane::Primary, "projects.inspect".to_owned()),
                    (RpcLane::Primary, "projects.ticketProjectDefault".to_owned()),
                ]
            );
            let calls = worker.calls.borrow();
            assert_eq!(
                calls[0].request,
                json!({"projectPath": "/fixture", "command": "@notes"})
            );
            assert_eq!(
                calls[1].request,
                json!({"projectPath": "/fixture", "includeGitRepository": true})
            );
            assert!(calls.iter().all(|call| call.integration_id.is_empty()));
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn an_aborted_ticket_default_lookup_reports_the_abort_reason() {
    LocalSet::new()
        .run_until(async {
            let request = || TicketProjectDefaultRequest {
                project_path: "/fixture".into(),
            };
            let reason = || {
                SharedDiagnosticError::from_diagnostic(abort_error_with_message(
                    "The ticket panel closed",
                ))
            };

            let worker = Worker::new(reply(json!(null)));
            let signal = AbortSignal::new();
            signal.abort(reason());
            let error = projects(&worker)
                .ticket_project_default(request(), aborting(&signal))
                .await
                .err()
                .unwrap();
            assert!(
                error.to_string().contains("The ticket panel closed"),
                "{error}"
            );
            assert!(worker.calls.borrow().is_empty());

            let cancelled = Rc::new(Cell::new(false));
            let worker = Worker::new(hold(cancelled.clone()));
            let signal = AbortSignal::new();
            let stop = signal.clone();
            let calls = worker.calls.clone();
            tokio::task::spawn_local(async move {
                while calls.borrow().is_empty() {
                    time::sleep(Duration::from_millis(1)).await;
                }
                stop.abort(reason());
            });
            let error = projects(&worker)
                .ticket_project_default(request(), aborting(&signal))
                .await
                .err()
                .unwrap();
            assert!(
                error.to_string().contains("The ticket panel closed"),
                "{error}"
            );
            time::sleep(Duration::from_millis(10)).await;
            assert!(cancelled.get(), "the worker call is cancelled");
        })
        .await;
}

#[tokio::test]
async fn session_unsubscription_can_reenter_the_disposed_client() {
    use super::{
        ExecutionRuntimeApi, ExecutorAvailability, RemoteExecutorClient,
        RemoteExecutorClientOptions, SessionWatch, Subscription, WebSocketLink,
    };
    use garcon_link::{link_handshake::LinkRole, websocket_link::WebSocketLinkOptions};

    LocalSet::new()
        .run_until(async {
            let mut options = WebSocketLinkOptions::new(LinkRole::Controller, "A".repeat(43));
            options.executor_id = Some("executor".into());
            let client = RemoteExecutorClient::new(
                "executor".into(),
                WebSocketLink::new(options).unwrap(),
                RemoteExecutorClientOptions {
                    reconnect_grace_ms: 1000,
                    expected_inventory: None,
                    report_error: Rc::new(|_| {}),
                    setup_rpc: Rc::new(|_| {}),
                    logger: Rc::new(garcon_base::log::create_logger("fixture")),
                },
            )
            .unwrap();
            let weak = Rc::downgrade(&client);
            let calls = Rc::new(Cell::new(0));
            let observed = calls.clone();
            let previous = std::mem::replace(
                &mut client.state.borrow_mut().watch,
                SessionWatch::Installing,
            );
            let watch = Subscription::new(move || {
                drop(previous);
                let client = weak.upgrade().unwrap();
                assert!(
                    client.state.try_borrow_mut().is_ok(),
                    "session cleanup retained the client borrow"
                );
                assert!(matches!(client.state.borrow().watch, SessionWatch::Retired));
                assert_eq!(client.availability(), ExecutorAvailability::Disposed);
                client.cancel_timer(RpcLane::Bulk);
                observed.set(observed.get() + 1);
            });
            client.state.borrow_mut().watch = SessionWatch::Listening(watch);
            client.dispose().await.unwrap();
            client.dispose().await.unwrap();
            assert_eq!(calls.get(), 1);
        })
        .await;
}

#[tokio::test]
async fn script_export_stops_before_publication_and_reports_uncertain_final_reply() {
    use garcon_interface::errors::AgentDeliveryOutcome;
    use tokio_util::sync::CancellationToken;

    LocalSet::new()
        .run_until(async {
            for revoked in [true, false] {
                let worker = Worker::new(reply(json!(null)));
                let checks = Cell::new(0);
                let result = super::write_script_export(
                    &worker.sessions,
                    "worker",
                    "file.md",
                    "🌍".repeat(40_000),
                    Rc::new(move || !revoked || checks.replace(checks.get() + 1) == 0),
                    CancellationToken::new(),
                )
                .await;
                let expected = if revoked {
                    AgentDeliveryOutcome::Rejected
                } else {
                    AgentDeliveryOutcome::Unknown
                };
                assert_eq!(result.err(), Some(expected));
                for _ in 0..10 {
                    tokio::task::yield_now().await;
                }
                let calls = worker.calls.borrow();
                assert!(calls.iter().all(|call| call.lane == RpcLane::Bulk));
                assert_eq!(calls[0].request["last"], false);
                if !revoked {
                    assert_eq!(calls[1].request["last"], true);
                    assert_eq!(
                        calls[1].request["offset"].as_f64().unwrap() as usize,
                        calls[0].request["data"].as_str().unwrap().len()
                    );
                }
                assert_eq!(calls.last().unwrap().method.as_str(), "script.exportRemove");
            }
        })
        .await;
}

#[tokio::test]
async fn revoked_published_export_requires_confirmed_removal() {
    use garcon_interface::errors::AgentDeliveryOutcome::{Rejected, Unknown};
    LocalSet::new()
        .run_until(async {
            for failed in [true, false] {
                let worker = Worker::new(Rc::new(move |method, _, _| {
                    let remove = method == "script.exportRemove";
                    Box::pin(async move {
                        if !remove {
                            return Ok(Some(garcon_js::json::Opaque::from_value(
                                json!({"path":"/file", "expires_at":1000}),
                            )));
                        }
                        tokio::task::yield_now().await;
                        if failed {
                            return Err(Rc::new(std::io::Error::other("remove failed"))
                                as garcon_link::message_session::SessionError);
                        }
                        Ok(None)
                    })
                }));
                let first = Cell::new(true);
                let result = super::write_script_export(
                    &worker.sessions,
                    "worker",
                    "file.md",
                    "abc".into(),
                    Rc::new(move || first.replace(false)),
                    Default::default(),
                )
                .await;
                assert_eq!(result.err(), Some(if failed { Unknown } else { Rejected }));
                assert_eq!(worker.calls.borrow().len(), 2);
            }
        })
        .await;
}
