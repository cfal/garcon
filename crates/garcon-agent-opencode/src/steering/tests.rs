use std::error::Error;

use futures::FutureExt;
use garcon_agents_common::execution::runtime_events::runtime_operation;
use garcon_contract::chat_modes::PermissionMode;
use serde_json::json;
use tokio::{
    sync::mpsc,
    task::{LocalSet, spawn_local},
};

use super::*;
use crate::{
    sdk_client::{
        OpenCodeSdkClient,
        tests::{accept_request, serve_once},
    },
    turn_events::{SessionData, create_open_code_turn_context},
};

struct Fixture {
    controller: Rc<OpenCodeSteeringController>,
    session: OpenCodeSession,
    request: mpsc::UnboundedReceiver<OpenCodeEndpointRequest>,
}

fn turn(provider_prompt_request_completed: bool) -> OpenCodeTurnContext {
    let turn = create_open_code_turn_context(
        runtime_operation("run-a".to_owned(), Rc::new(|_| {})),
        false,
        &|| "prompt".to_owned(),
    );
    {
        let mut data = turn.borrow_mut();
        data.provider_message_id = Some("user-a".to_owned());
        data.provider_prompt_request_completed = provider_prompt_request_completed;
    }
    turn
}

fn fixture(provider_prompt_request_completed: bool) -> Fixture {
    let session = OpenCodeSession::new(SessionData {
        status: SessionStatus::Running,
        aborting: None,
        chat_id: "chat-1".to_owned(),
        model: Some("provider/model".to_owned()),
        thinking_variant: None,
        permission_mode: PermissionMode::Default,
        directory: Some("/repo".to_owned()),
        started_at: "1970-01-01T00:00:00.000Z".to_owned(),
        last_activity_at: 0.0,
        provider_work_requires_quiescence: false,
        active_steering_deliveries: 0,
        deferred_terminal: None,
        pending_steering_cancellations: Default::default(),
        turn: turn(provider_prompt_request_completed),
    });
    let client: Rc<dyn OpenCodeClient> = Rc::new(OpenCodeSdkClient::new("http://127.0.0.1:9911"));
    let (sent, request) = mpsc::unbounded_channel();
    let controller = OpenCodeSteeringController::new(OpenCodeSteeringOptions {
        request_timeout: Duration::from_millis(100),
        get_session: Rc::new({
            let session = session.clone();
            move |id| (id == "session-1").then(|| session.clone())
        }),
        get_client: Rc::new(move || {
            let client = client.clone();
            async { Ok(client) }.boxed_local()
        }),
        run_scoped_request: Rc::new(move |request| {
            sent.send(request)
                .unwrap_or_else(|_| panic!("outgoing request observer"));
            async { Ok(OpenCodeSdkResult::success(json!({}), 200)) }.boxed_local()
        }),
        release_deferred_terminal: Rc::new(|_, _| {}),
        bind_operation_part: Rc::new(|_, _| true),
        unbind_operation_part: Rc::new(|_, _| {}),
        new_id: Rc::new(|| "steer-id".to_owned()),
    });
    Fixture {
        controller,
        session,
        request,
    }
}

fn request(
    controller: &OpenCodeSteeringController,
    prepare: PrepareDelivery,
) -> RuntimeSteerRequest {
    RuntimeSteerRequest {
        question_reply: None,
        chat_id: "chat-1".to_owned(),
        project_path: "/repo".to_owned(),
        agent_session_id: "session-1".to_owned(),
        native_session: None,
        target: controller.capture_target("session-1"),
        input: "/review the current approach".to_owned(),
        client_message_id: "message-steer".to_owned(),
        prepare_delivery: prepare,
    }
}

fn steer(
    controller: &Rc<OpenCodeSteeringController>,
    prepare: PrepareDelivery,
) -> tokio::task::JoinHandle<ExecutorResult<AgentSteerResult>> {
    let controller = controller.clone();
    spawn_local(async move { controller.steer(request(&controller, prepare)).await })
}

fn acknowledgement(part_id: &str) -> SseEvent {
    SseEvent {
        id: Some("evt_steer".to_owned()),
        kind: "message.part.updated".to_owned(),
        properties: json!({"sessionID": "session-1", "part": {
            "id": part_id, "messageID": "user-steer", "type": "text", "text": "/review the current approach",
        }})
        .as_object()
        .cloned(),
    }
}

#[tokio::test(start_paused = true)]
async fn re_arms_quiescence_when_a_late_steering_acknowledgement_remains_unconsumed() {
    LocalSet::new()
        .run_until(async {
            let Fixture {
                controller,
                session,
                request: mut outgoing,
            } = fixture(true);
            let steering = steer(&controller, Rc::new(|| async { Ok(()) }.boxed_local()));
            let submitted = outgoing.recv().await.expect("steering submitted");
            assert_eq!(submitted.operation, OpenCodeRequest::SessionPromptAsync);
            assert_eq!(submitted.parameters["parts"][0]["id"], "prt_steerid");

            controller.observe_acknowledgement(&session, &acknowledgement("prt_steerid"));

            assert_eq!(steering.await.unwrap().unwrap(), AgentSteerResult::Accepted);
            let data = session.borrow();
            let turn = data.turn.borrow();
            let pending: Vec<&str> = turn
                .pending_steering_message_ids
                .iter()
                .map(String::as_str)
                .collect();
            assert_eq!(pending, ["user-steer"]);
            assert!(data.provider_work_requires_quiescence);
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn steering_enters_held_preparation_before_yielding() {
    LocalSet::new()
        .run_until(async {
            let Fixture {
                controller,
                session,
                request: mut outgoing,
            } = fixture(false);
            let (entered, mut entering) = oneshot::channel();
            let (release, released) = oneshot::channel();
            let preparation = RefCell::new(Some((entered, released)));
            let request = request(
                &controller,
                Rc::new(move || {
                    let (entered, released) = preparation.take().unwrap();
                    async move {
                        entered.send(()).unwrap();
                        released.await?;
                        Ok(())
                    }
                    .boxed_local()
                }),
            );
            let mut steering = std::pin::pin!(controller.steer(request));
            assert!(futures::poll!(&mut steering).is_pending());
            assert_eq!(entering.try_recv(), Ok(()), "preparation must enter inline");
            assert_eq!(session.borrow().active_steering_deliveries, 1);
            assert!(outgoing.try_recv().is_err());

            release.send(()).unwrap();
            let (result, ()) = futures::join!(steering, async {
                let submitted = outgoing.recv().await.unwrap();
                assert_eq!(submitted.operation, OpenCodeRequest::SessionPromptAsync);
                controller.observe_acknowledgement(&session, &acknowledgement("prt_steerid"));
            });
            assert_eq!(result.unwrap(), AgentSteerResult::Accepted);
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn a_preparation_that_settles_at_once_submits_after_the_caller_yields() {
    LocalSet::new()
        .run_until(async {
            let Fixture {
                controller,
                session,
                request: mut outgoing,
            } = fixture(false);
            let mut steering = std::pin::pin!(controller.steer(request(
                &controller,
                Rc::new(|| async { Ok(()) }.boxed_local()),
            )));

            assert!(futures::poll!(&mut steering).is_pending());
            assert!(
                outgoing.try_recv().is_err(),
                "the submission follows the preparation await"
            );

            let (result, ()) = futures::join!(steering, async {
                let submitted = outgoing.recv().await.unwrap();
                assert_eq!(submitted.operation, OpenCodeRequest::SessionPromptAsync);
                controller.observe_acknowledgement(&session, &acknowledgement("prt_steerid"));
            });
            assert_eq!(result.unwrap(), AgentSteerResult::Accepted);
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn does_not_re_arm_quiescence_after_an_acknowledged_stop() {
    LocalSet::new()
        .run_until(async {
            let Fixture {
                controller,
                session,
                request: mut outgoing,
            } = fixture(false);
            let (preparing, wait_preparing) = oneshot::channel();
            let (settle_later, preparation) = oneshot::channel::<Result<(), Box<dyn Error>>>();
            let preparing = RefCell::new(Some(preparing));
            let preparation = RefCell::new(Some(preparation));
            let steering = steer(
                &controller,
                Rc::new(move || {
                    preparing.borrow_mut().take().unwrap().send(()).unwrap();
                    let preparation = preparation.borrow_mut().take().unwrap();
                    async move { preparation.await.unwrap() }.boxed_local()
                }),
            );
            wait_preparing.await.unwrap();

            {
                let mut session = session.borrow_mut();
                session.status = SessionStatus::Aborted;
                session.provider_work_requires_quiescence = false;
            }
            settle_later
                .send(Err(crate::errors::error(
                    "Error",
                    "delivery preparation stopped",
                )))
                .unwrap();

            assert_eq!(
                steering.await.unwrap().unwrap_err().to_string(),
                "delivery preparation stopped"
            );
            assert!(outgoing.try_recv().is_err());
            assert!(!session.borrow().provider_work_requires_quiescence);
        })
        .await;
}

#[tokio::test]
async fn cleanup_cancels_each_pending_steer_by_its_own_id() {
    let mut fixture = fixture(true);
    let ids = ["msg_z", "msg_b"];
    fixture
        .session
        .borrow()
        .turn
        .borrow_mut()
        .pending_steering_message_ids
        .extend(ids.map(str::to_owned));
    fixture.controller.stage_pending_cleanup(&fixture.session);
    fixture.controller.stage_pending_cleanup(&fixture.session);
    let client = Rc::new(OpenCodeSdkClient::new("http://127.0.0.1:9911"));
    let pending = fixture
        .session
        .borrow()
        .pending_steering_cancellations
        .clone();
    for id in &pending {
        fixture
            .controller
            .remove_unconsumed(
                client.clone(),
                "session-1",
                id,
                &OpenCodeRequestScope::default(),
            )
            .await
            .unwrap();
    }
    for id in ids {
        let call = fixture.request.try_recv().unwrap();
        assert_eq!(call.operation, OpenCodeRequest::SessionCancelInput);
        assert_eq!(call.parameters["messageID"], id);
    }
    assert!(fixture.request.try_recv().is_err());
}

#[tokio::test(start_paused = true)]
async fn stop_before_preparation_finishes_prevents_steer_dispatch() {
    LocalSet::new()
        .run_until(async {
            let Fixture {
                controller,
                session,
                request: mut outgoing,
            } = fixture(false);
            let (release, held) = oneshot::channel();
            let held = RefCell::new(Some(held));
            let steering = steer(
                &controller,
                Rc::new(move || {
                    let held = held.take().unwrap();
                    async move {
                        held.await?;
                        Ok(())
                    }
                    .boxed_local()
                }),
            );
            tokio::task::yield_now().await;
            assert_eq!(session.borrow().active_steering_deliveries, 1);
            session.borrow_mut().aborting = Some(true);
            release.send(()).unwrap();
            let result = steering.await.unwrap();
            assert_eq!(result.unwrap(), turn_changed());
            assert!(outgoing.try_recv().is_err());
            assert!(
                !session
                    .borrow()
                    .turn
                    .borrow()
                    .provider_steering_delivery_unconfirmed
            );
        })
        .await;
}

fn sdk_fixture(client: &OpenCodeSdkClient) -> (Fixture, crate::session_feed::Submission) {
    let mut fixture = fixture(true);
    let options = &mut Rc::get_mut(&mut fixture.controller).unwrap().options;
    let sdk: Rc<dyn OpenCodeClient> = Rc::new(client.clone());
    options.get_client = Rc::new(move || futures::future::ready(Ok(sdk.clone())).boxed_local());
    options.run_scoped_request = Rc::new(|request| {
        async move {
            request
                .client
                .request(
                    request.operation,
                    request.parameters,
                    &garcon_interface::abort_signal::AbortSignal::new(),
                )
                .await
        }
        .boxed_local()
    });
    let feed = client.test_feed();
    let submission = feed
        .register("session-1", "msg_input", "prt_input", false, None)
        .unwrap();
    feed.project(json!({"id":"evt_begin","type":"session.execution.started","data":{"sessionID":"session-1"}})).unwrap();
    feed.project(json!({"id":"evt_input","type":"session.inbox.delivered","data":{"sessionID":"session-1","inboxID":"msg_input"}})).unwrap();
    (fixture, submission)
}

#[tokio::test]
async fn sdk_steer_after_submission_retirement_is_definitely_unsent() {
    LocalSet::new()
        .run_until(async {
            let client = OpenCodeSdkClient::new("http://127.0.0.1:0");
            let (fixture, submission) = sdk_fixture(&client);
            let pending = RefCell::new(Some(submission));
            let result = steer(
                &fixture.controller,
                Rc::new(move || {
                    let submission = pending.take().unwrap();
                    async move {
                        tokio::task::yield_now().await;
                        drop(submission);
                        Ok(())
                    }
                    .boxed_local()
                }),
            )
            .await
            .unwrap()
            .unwrap();
            assert!(matches!(
                result,
                AgentSteerResult::Failed {
                    outcome: AgentSteerFailureOutcome::NotSent,
                    ..
                }
            ));
            let session = fixture.session.borrow();
            assert!(!session.provider_work_requires_quiescence);
            assert!(!session.turn.borrow().provider_steering_delivery_unconfirmed);
            assert!(session.turn.borrow().provider_steering_part_ids.is_empty());
        })
        .await;
}

#[tokio::test]
async fn sdk_steer_releases_only_definite_rejections_and_retains_uncertain_inputs_for_stop() {
    LocalSet::new().run_until(async {
        for (status, reason) in [
            ("400 Bad Request", Some(Rejection::InvalidInput)),
            ("404 Not Found", Some(Rejection::NoActiveTurn)),
            ("409 Conflict", Some(Rejection::ProviderRejected)),
            ("500 Internal Server Error", None),
            ("200 OK", None),
            ("disconnect", None),
        ] {
            let message = match reason {
                Some(Rejection::InvalidInput) => "invalid input",
                Some(Rejection::NoActiveTurn) => "session not found",
                _ => "conflict",
            };
            let (client, server) = if status == "disconnect" {
                let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
                let client = OpenCodeSdkClient::new(&format!("http://{}",listener.local_addr().unwrap()));
                (client, tokio::spawn(async move {
                    drop(accept_request(&listener, "POST /session/session-1/prompt ").await);
                    String::new()
                }))
            } else {
                serve_once(status, Some("application/json"), &json!({"message":message}).to_string()).await
            };
            let (fixture, _submission) = sdk_fixture(&client);
            let result = steer(&fixture.controller, Rc::new(|| async { Ok(()) }.boxed_local())).await.unwrap().unwrap();
            server.await.unwrap();
            if let Some(reason) = reason {
                assert!(matches!(result, AgentSteerResult::Rejected {reason:actual,..} if actual==reason), "{status}: {result:?}");
            } else {
                assert!(matches!(result, AgentSteerResult::Failed {outcome:AgentSteerFailureOutcome::Unknown,..}), "{status}: {result:?}");
            }
            let session = fixture.session.borrow();
            assert_eq!(session.provider_work_requires_quiescence, reason.is_none());
            assert_eq!(session.turn.borrow().provider_steering_part_ids.is_empty(), reason.is_some());
            let stop = client.test_feed().begin_interrupt("session-1", "msg_input".into()).unwrap();
            assert_eq!(stop.steers.is_empty(), reason.is_some(), "{status}");
        }
    }).await;
}

#[tokio::test]
async fn sdk_withdraws_only_the_steer_cancelled_before_dispatch() {
    let client = OpenCodeSdkClient::new("http://127.0.0.1:0");
    let (_fixture, _submission) = sdk_fixture(&client);
    let feed = client.test_feed();
    let _sending = feed.steer("session-1", "msg_other", "prt_other").unwrap();
    let signal = garcon_interface::abort_signal::AbortSignal::new();
    signal.token().cancel();
    let params = json!({"sessionID":"session-1","parts":[{"id":"prt_cancelled","type":"text","text":"steer"}]});
    let failure = client
        .request(
            OpenCodeRequest::SessionPromptAsync,
            params.as_object().unwrap().clone(),
            &signal,
        )
        .await
        .unwrap_err();
    assert!(failure.is::<SteerNotSent>());
    let stop = feed
        .begin_interrupt("session-1", "msg_input".into())
        .unwrap();
    assert_eq!(stop.steers, ["msg_other"]);
}

#[tokio::test]
async fn turn_boundary_steer_request_reaches_native_after_success() {
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .unwrap();
    let client = OpenCodeSdkClient::new(&format!("http://{}", listener.local_addr().unwrap()));
    let (_fixture, submission) = sdk_fixture(&client);
    let feed = client.test_feed();
    let signal = garcon_interface::abort_signal::AbortSignal::new();
    let params =
        json!({"sessionID":"session-1","parts":[{"id":"prt_next","type":"text","text":"steer"}]});
    let mut request = std::pin::pin!(client.request(
        OpenCodeRequest::SessionPromptAsync,
        params.as_object().unwrap().clone(),
        &signal
    ));
    assert!(futures::poll!(&mut request).is_pending());
    feed.project(json!({"id":"evt_end","type":"session.execution.succeeded","data":{"sessionID":"session-1"}})).unwrap();
    assert!(feed.has_submission("session-1"));
    let body = json!({"id":"msg_next","sessionID":"session-1"}).to_string();
    let (result, ()) = tokio::join!(
        request,
        crate::sdk_client::tests::serve_json(&listener, "POST /session/session-1/prompt ", &body)
    );
    result.unwrap();
    for kind in [
        "inbox.enqueued",
        "execution.started",
        "inbox.delivered",
        "step.started",
        "execution.succeeded",
    ] {
        feed.project(json!({"id":format!("evt_{kind}"),"type":format!("session.{kind}"),"data":{"sessionID":"session-1","inboxID":"msg_next","item":{"type":"user"},"assistantMessageID":"msg_new"}})).unwrap();
    }
    assert_eq!(
        submission.wait(&signal).await.unwrap()["data"]["info"]["id"],
        "msg_new"
    );
}
