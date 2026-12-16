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
    sdk_client::OpenCodeSdkClient,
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
        pending_steering_revert_message_id: None,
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

#[test]
fn stop_with_a_local_tool_continues_only_for_its_own_assistant_step() {
    let Fixture {
        controller,
        session,
        ..
    } = fixture(false);
    let turn = session.borrow().turn.clone();
    let observe = |kind: &str, properties: Value| {
        let event = SseEvent {
            id: None,
            kind: kind.into(),
            properties: properties.as_object().cloned(),
        };
        assert!(crate::turn_events::open_code_event_belongs_to_turn(
            &turn,
            &event,
            &|_, _| {}
        ));
    };
    let assistant = |id: &str, created: u64, finish: Option<&str>| {
        let info = json!({
            "id": id, "parentID": "user-a", "role": "assistant",
            "time": {"created": created}, "finish": finish
        });
        observe("message.updated", json!({"info": info}));
    };
    let tool = |id: &str, provider_executed: bool, state: Value| {
        let part = json!({
            "type": "tool", "messageID": "first", "id": id,
            "metadata": {"providerExecuted": provider_executed}, "state": state
        });
        observe("message.part.updated", json!({"part": part}));
    };
    assistant("first", 1, None);
    tool("remote", true, json!({"status": "completed"}));
    tool("local", false, json!({"status": "running"}));
    assistant("first", 1, Some("stop"));
    assert!(controller.capture_target("session-1").is_some());
    tool(
        "local",
        false,
        json!({"status": "error", "metadata": {"interrupted": true}}),
    );
    assert!(controller.capture_target("session-1").is_none());
    tool("other", false, json!({"status": "completed"}));
    assert!(controller.capture_target("session-1").is_some());
    assistant("second", 2, None);
    assistant("first", 1, Some("stop"));
    assert!(controller.capture_target("session-1").is_some());
    assistant("second", 2, Some("stop"));
    tool("late", false, json!({"status": "completed"}));
    assert!(controller.capture_target("session-1").is_none());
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

            controller.observe_acknowledgement(&session, &acknowledgement("prt_steerid"));
            assert!(
                session
                    .borrow()
                    .turn
                    .borrow()
                    .pending_steering_message_ids
                    .is_empty()
            );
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
