use garcon_agents_common::execution::runtime_events::{
    AgentRuntimeEvent, RuntimePermissionResponse, runtime_operation,
};
use garcon_interface::producer::{
    AgentProviderPermissionLifecycle, AgentRequestedPermission, AgentTerminalPermission,
};
use garcon_js::ManualClock;
use tokio::{sync::mpsc, task::LocalSet};

use super::*;
use crate::{
    endpoint_coordinator::OpenCodeEndpointRequest, operation_routes::OpenCodeOperationRoutes,
    sdk_client::OpenCodeSdkClient, sdk_result::OpenCodeSdkResult,
    turn_events::create_open_code_turn_context,
};
use garcon_test_doubles::RecordingLogger;

impl OpenCodeDecisionController {
    pub(crate) fn automatic_replies_finished(&self) -> bool {
        self.automatic.borrow().is_empty()
    }
}

struct Fixture {
    controller: Rc<OpenCodeDecisionController>,
    client: Rc<dyn OpenCodeClient>,
    route: Route,
    source: OpenCodeOperationEventSource,
    published: Rc<RefCell<Vec<AgentRuntimeEvent>>>,
    requests: mpsc::UnboundedReceiver<OpenCodeEndpointRequest>,
}

fn fixture(permission_mode: PermissionMode) -> Fixture {
    fixture_with(permission_mode, |_| {})
}

fn fixture_with(
    permission_mode: PermissionMode,
    configure: impl FnOnce(&mut OpenCodeDecisionControllerOptions),
) -> Fixture {
    let published = Rc::new(RefCell::new(Vec::new()));
    let (send, requests) = mpsc::unbounded_channel();
    let client: Rc<dyn OpenCodeClient> = Rc::new(OpenCodeSdkClient::new("http://127.0.0.1:9911"));
    let logger = Rc::new(RecordingLogger::default());
    let routes = OpenCodeOperationRoutes::new(logger.clone());
    let turn = create_open_code_turn_context(
        runtime_operation("run".to_owned(), Rc::new(|_| {})),
        false,
        &|| "fixture".to_owned(),
    );
    turn.borrow_mut()
        .assistant_message_ids
        .insert("assistant".to_owned());
    let route = routes
        .register(
            "session",
            "chat",
            turn,
            true,
            permission_mode,
            Some("/repo".to_owned()),
        )
        .expect("register fixture turn");
    let mut options = OpenCodeDecisionControllerOptions {
        logger,
        publish: Rc::new({
            let published = published.clone();
            move |_, _, event| published.borrow_mut().push(event)
        }),
        get_client: Rc::new({
            let client = client.clone();
            move || {
                let client = client.clone();
                async move { Ok(client) }.boxed_local()
            }
        }),
        run_scoped_request: Rc::new(move |request| {
            send.send(request)
                .unwrap_or_else(|_| panic!("request observed"));
            async { Ok(OpenCodeSdkResult::success(Value::Bool(true), 200)) }.boxed_local()
        }),
        get_session: Rc::new(|_| None),
        stop_unconfirmed_approval: Rc::new(|_| {}),
        fail_turn: Rc::new(|_, _, _| panic!("provider requests succeed")),
        clock: Rc::new(ManualClock::new(1_700_000_000_000)),
        new_id: Rc::new(|| "occurrence".to_owned()),
    };
    configure(&mut options);
    Fixture {
        controller: OpenCodeDecisionController::new(options),
        client,
        route,
        source: OpenCodeOperationEventSource::Operation {
            session_id: "session".to_owned(),
        },
        published,
        requests,
    }
}

fn permission() -> SseEvent {
    SseEvent { id: None, kind: "permission.asked".to_owned(), properties: json!({
        "sessionID": "session", "id": "provider-request", "permission": "bash", "tool": { "messageID": "assistant", "callID": "call" }
    }).as_object().cloned() }
}

fn form_request() -> SseEvent {
    let properties = json!({
        "sessionID": "session",
        "id": "form",
        "tool": {"callID": "call", "messageID": "assistant"},
        "questions": [{
            "header": "Mode",
            "question": "Continue?",
            "options": [{"label": "Yes", "description": "Continue"}]
        }]
    });
    SseEvent {
        id: None,
        kind: "question.asked".into(),
        properties: properties.as_object().cloned(),
    }
}

#[tokio::test]
async fn permission_and_question_client_failures_before_dispatch_allow_retry() {
    for (event, operation) in [
        (permission(), OpenCodeRequest::PermissionReply),
        (form_request(), OpenCodeRequest::QuestionReject),
    ] {
        let Fixture {
            controller,
            client,
            route,
            source,
            published,
            mut requests,
        } = fixture_with(PermissionMode::Default, |options| {
            let get_client = options.get_client.clone();
            let first = Cell::new(true);
            options.get_client = Rc::new(move || {
                if first.replace(false) {
                    async { Err(std::io::Error::other("no provider client").into()) }.boxed_local()
                } else {
                    get_client()
                }
            });
        });
        assert!(controller.handle(client, &event, &source, &route));
        let response = requested(&published);
        assert_eq!(
            response.respond(deny()).await.unwrap_err().to_string(),
            "no provider client"
        );
        assert!(requests.try_recv().is_err());
        assert!(published.borrow().is_empty());
        assert!(!controller.idle());
        response.respond(deny()).await.unwrap();
        assert_eq!(requests.try_recv().unwrap().operation, operation);
        assert!(controller.idle());
    }
}

#[tokio::test]
async fn permission_failure_after_dispatch_does_not_cancel_at_settlement() {
    let Fixture {
        controller,
        client,
        route,
        source,
        published,
        ..
    } = fixture_with(PermissionMode::Default, |options| {
        options.run_scoped_request = Rc::new(|request| {
            assert_eq!(request.operation, OpenCodeRequest::PermissionReply);
            async {
                Ok(OpenCodeSdkResult::failure(
                    json!({"message": "reply failed"}),
                    500,
                ))
            }
            .boxed_local()
        });
    });
    assert!(controller.handle(client, &permission(), &source, &route));
    let response = requested(&published);
    assert_eq!(
        response.respond(deny()).await.unwrap_err().to_string(),
        "reply failed"
    );
    controller.cancel_for_session("session", "session-complete");
    assert!(
        published.borrow().is_empty(),
        "settlement published a cancellation for an ambiguous answer"
    );
    assert!(controller.idle());
}

fn requested(events: &RefCell<Vec<AgentRuntimeEvent>>) -> Rc<dyn RuntimePermissionResponse> {
    let event = events.borrow_mut().remove(0);
    match event {
        AgentRuntimeEvent::Permission {
            run_id,
            lifecycle:
                AgentProviderPermissionLifecycle::Requested(AgentRequestedPermission::Requested {
                    permission_occurrence_id,
                    ..
                }),
            decision: Some(decision),
        } => {
            assert_eq!(run_id, "run");
            assert_eq!(permission_occurrence_id, "occurrence");
            assert_eq!(decision.permission_occurrence_id(), "occurrence");
            decision
        }
        _ => panic!("provider request must publish a typed permission occurrence"),
    }
}

fn deny() -> PermissionDecisionPayload {
    PermissionDecisionPayload {
        allow: false,
        always_allow: None,
        response: None,
    }
}

#[tokio::test]
async fn skip_feedback_requires_a_waiting_steer_in_the_question_session() -> ExecutorResult<()> {
    use garcon_contract::chat_command_contracts::PermissionDecisionResponse;
    use garcon_js::json::Opaque;

    for (child, waiting) in [(false, true), (true, true), (false, false)] {
        let Fixture {
            controller,
            client,
            route,
            mut source,
            published,
            mut requests,
        } = fixture(PermissionMode::Default);
        if child {
            source = OpenCodeOperationEventSource::TaskChild {
                session_id: "child".into(),
            };
        }
        let mut form = form_request();
        if let Some(properties) = &mut form.properties {
            properties.insert("sessionID".into(), json!(source.session_id()));
        }
        assert!(controller.handle(client, &form, &source, &route));
        if waiting {
            route
                .turn
                .borrow_mut()
                .pending_steering_message_ids
                .insert("steer".into());
        }
        let mut skip = deny();
        skip.response = Some(PermissionDecisionResponse::Provider(Opaque::from_value(
            json!({"type":"ask-user-question-response","outcome":"skipped"}),
        )));
        requested(&published).respond(skip).await?;
        let request = requests.try_recv()?;
        assert_eq!(request.operation, OpenCodeRequest::QuestionReject);
        assert_eq!(request.parameters["sessionID"], source.session_id());
        assert_eq!(
            request.parameters.get("message").and_then(Value::as_str),
            (!child && waiting)
                .then_some("The user skipped this question and sent a message instead.")
        );
    }
    Ok(())
}

#[tokio::test]
async fn responds_to_the_original_provider_id_in_the_captured_directory() {
    LocalSet::new()
        .run_until(async {
            let Fixture {
                controller,
                client,
                route,
                source,
                published,
                mut requests,
            } = fixture(PermissionMode::Default);
            assert!(controller.handle(client, &permission(), &source, &route));
            assert!(!controller.idle());
            let response = requested(&published);
            response
                .respond(deny())
                .await
                .expect("provider accepts decision");
            let request = requests.recv().await.expect("provider reply request");
            assert_eq!(request.operation, OpenCodeRequest::PermissionReply);
            assert_eq!(request.parameters["requestID"], "provider-request");
            assert_eq!(request.parameters["directory"], "/repo");
            assert_eq!(request.parameters["reply"], "reject");
            assert_eq!(request.parameters["message"], "User denied tool use");
            assert!(controller.idle());
            assert!(response.respond(deny()).await.is_err());
        })
        .await;
}

#[tokio::test]
async fn cancels_pending_permissions_before_releasing_the_handle() {
    LocalSet::new().run_until(async {
        let Fixture { controller, client, route, source, published, mut requests } = fixture(PermissionMode::Default);
        assert!(controller.handle(client, &permission(), &source, &route));
        let response = requested(&published);
        controller.cancel_for_session("other", "cancelled");
        assert!(!controller.idle());
        controller.cancel_for_session("session", "aborted");
        let terminal = published.borrow_mut().remove(0);
        assert!(matches!(terminal, AgentRuntimeEvent::Permission { lifecycle: AgentProviderPermissionLifecycle::Terminal(
            AgentTerminalPermission::Cancelled { permission_occurrence_id, reason: Some(reason) }
        ), decision: None, .. } if permission_occurrence_id == "occurrence" && reason == "aborted"));
        assert_eq!(response.respond(deny()).await.expect_err("stale response").to_string(), "OpenCode permission occurrence is no longer pending");
        assert!(requests.try_recv().is_err());
        assert!(controller.idle());
    }).await;
}

#[tokio::test]
async fn manual_bypass_answers_once_without_creating_a_pending_occurrence() {
    LocalSet::new()
        .run_until(async {
            let Fixture {
                controller,
                client,
                route,
                source,
                published,
                mut requests,
            } = fixture(PermissionMode::ManualBypass);
            assert!(controller.handle(client, &permission(), &source, &route));
            let request = requests.recv().await.expect("automatic reply");
            assert_eq!(request.label, "OpenCode manual bypass permission reply");
            assert_eq!(request.parameters["reply"], "once");
            assert!(published.borrow().is_empty());
            assert!(controller.idle());
        })
        .await;
}

#[tokio::test]
async fn rejects_an_unrenderable_question_without_publishing_a_permission() {
    LocalSet::new().run_until(async {
        let Fixture { controller, client, route, source, published, mut requests } = fixture(PermissionMode::Default);
        let event = SseEvent { id: Some("event".to_owned()), kind: "question.asked".to_owned(), properties: json!({
            "id": "question", "questions": [], "tool": { "callID": "tool", "messageID": "assistant" }
        }).as_object().cloned() };
        assert!(controller.handle(client, &event, &source, &route));
        let request = requests.recv().await.expect("automatic rejection");
        assert_eq!(request.operation, OpenCodeRequest::QuestionReject);
        assert_eq!(request.parameters["requestID"], "question");
        assert!(published.borrow().is_empty());
        assert!(controller.idle());
    }).await;
}

#[tokio::test]
async fn a_competing_permission_reply_during_lookup_or_a_failed_send_cancels_the_occurrence_once() {
    for before_send in [true, false] {
        let Fixture {
            controller,
            client,
            route,
            source,
            published,
            ..
        } = fixture_with(PermissionMode::Default, |options| {
            if before_send {
                let get = options.get_client.clone();
                options.get_client = Rc::new(move || {
                    let pending = get();
                    async move {
                        tokio::task::yield_now().await;
                        pending.await
                    }
                    .boxed_local()
                });
            } else {
                options.run_scoped_request = Rc::new(|_| {
                    async {
                        tokio::task::yield_now().await;
                        Ok(OpenCodeSdkResult::failure(json!({"message":"failed"}), 500))
                    }
                    .boxed_local()
                });
            }
        });
        assert!(controller.handle(client, &permission(), &source, &route));
        let response = requested(&published);
        let mut send = std::pin::pin!(response.respond(deny()));
        assert!(futures::poll!(&mut send).is_pending());
        let reply = SseEvent {
            id: None,
            kind: "permission.replied".into(),
            properties:
                json!({"sessionID":"session","requestID":"provider-request","reply":"once"})
                    .as_object()
                    .cloned(),
        };
        controller.handle_reply(&reply);
        assert_eq!(published.borrow().len(), usize::from(before_send));
        assert!(send.await.is_err());
        controller.handle_reply(&reply);
        assert!(controller.idle());
        assert!(
            matches!(published.borrow().as_slice(),[AgentRuntimeEvent::Permission { lifecycle: AgentProviderPermissionLifecycle::Terminal(
            AgentTerminalPermission::Cancelled { permission_occurrence_id, reason: Some(reason) }
        ), decision: None, .. }] if permission_occurrence_id=="occurrence" && reason=="provider-replied-once")
        );
    }
}

#[tokio::test]
async fn a_terminal_during_a_dispatched_deny_does_not_cancel_the_decision() {
    for (event, kind, properties) in [
        (
            permission(),
            "permission.replied",
            json!({"sessionID":"session","requestID":"provider-request","reply":"reject"}),
        ),
        (
            form_request(),
            "form.cancelled",
            json!({"sessionID":"session","id":"form"}),
        ),
    ] {
        let Fixture {
            controller,
            client,
            route,
            source,
            published,
            ..
        } = fixture_with(PermissionMode::Default, |options| {
            options.run_scoped_request = Rc::new(|_| {
                async {
                    tokio::task::yield_now().await;
                    Ok(OpenCodeSdkResult::success(Value::Bool(true), 200))
                }
                .boxed_local()
            });
        });
        assert!(controller.handle(client, &event, &source, &route));
        let response = requested(&published);
        let mut send = std::pin::pin!(response.respond(deny()));
        assert!(futures::poll!(&mut send).is_pending());
        controller.handle_reply(&SseEvent {
            id: None,
            kind: kind.into(),
            properties: properties.as_object().cloned(),
        });
        controller.cancel_for_session("session", "session-complete");
        send.await.unwrap();
        assert!(published.borrow().is_empty(), "{kind}");
        assert!(controller.idle());
    }
}
