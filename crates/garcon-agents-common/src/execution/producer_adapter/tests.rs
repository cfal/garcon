use std::{io, pin::pin, time::Duration};

use futures::future::LocalBoxFuture;
use garcon_base::{errors::NamedError, panic_containment::test_fault, subscription::Subscription};
use garcon_contract::chat_types::{AssistantMessage, ChatMessage, parse_tool_use_message};
use garcon_interface::{
    native_message_source::NativeSourced,
    services::{AgentSteerRequest, AgentSteerResult, AgentSteerTargetRequest},
};
use garcon_js::json::Opaque;
use garcon_test_doubles::RecordingLogger;
use serde_json::json;
use tokio::{sync::oneshot, task::LocalSet, time::timeout};

use super::*;
use crate::execution::{
    admission::{assert_execution_open, mark_execution_started},
    control_adapters::{RuntimeSteering, create_agent_steering},
    runtime_events::{RuntimeSteerRequest, RuntimeSteerTarget, runtime_rows},
};

mod binding_lifecycle;

type Start = dyn Fn(
    AgentRuntimeStartRequest,
    AgentRuntimePublisher,
) -> LocalBoxFuture<'static, ExecutorResult<AgentEstablishedSession>>;
type Resume = dyn Fn(
    AgentRuntimeResumeRequest,
    AgentRuntimePublisher,
) -> LocalBoxFuture<'static, ExecutorResult<()>>;
type Abort = dyn Fn(String) -> LocalBoxFuture<'static, ExecutorResult<bool>>;

struct Runtime {
    start: RefCell<Rc<Start>>,
    resume: RefCell<Rc<Resume>>,
    abort: RefCell<Rc<Abort>>,
}

#[async_trait(?Send)]
impl AgentRuntimeExecution for Runtime {
    async fn start(
        &self,
        request: AgentRuntimeStartRequest,
        publish: AgentRuntimePublisher,
    ) -> ExecutorResult<AgentEstablishedSession> {
        let action = self.start.borrow().clone();
        action(request, publish).await
    }
    async fn resume(
        &self,
        request: AgentRuntimeResumeRequest,
        publish: AgentRuntimePublisher,
    ) -> ExecutorResult<()> {
        let action = self.resume.borrow().clone();
        action(request, publish).await
    }
    async fn abort(&self, agent_session_id: &str) -> ExecutorResult<bool> {
        let action = self.abort.borrow().clone();
        action(agent_session_id.to_owned()).await
    }
    fn running_sessions(&self) -> Vec<AgentRunningSession> {
        Vec::new()
    }
}

pub(in crate::execution) struct Fixture {
    pub(in crate::execution) adapter: Rc<AgentProducerAdapter>,
    runtime: Rc<Runtime>,
    logger: Rc<RecordingLogger>,
    pub(in crate::execution) source: AgentExecutionStartRequest,
    events: Rc<RefCell<Vec<AgentProducerNotification>>>,
    abortions: Rc<RefCell<Vec<String>>>,
    closed_sink: Rc<Cell<bool>>,
    _subscription: Subscription,
}

impl Fixture {
    pub(in crate::execution) async fn new() -> Self {
        let source: AgentExecutionStartRequest = garcon_js::json::from_str(r#"{
          "chatId":"chat-1","projectPath":"/project","model":"model","permissionMode":"default",
          "thinkingMode":"medium","settings":{"ownerId":"test","schemaVersion":1,"values":{}},
          "endpoint":null,"runId":"run-1",
          "producerBinding":{"executorId":"test-node","instanceId":"test-runtime","integrationId":"test","kind":"producer","id":"first"},
          "prompt":"hello","attachments":[],"carriedContext":null
        }"#).unwrap();
        let abortions = Rc::new(RefCell::new(Vec::new()));
        let runtime = Rc::new(Runtime {
            start: RefCell::new(Rc::new(|_, _| Box::pin(async { Ok(session("session-1")) }))),
            resume: RefCell::new(Rc::new(|_, _| Box::pin(async { Ok(()) }))),
            abort: RefCell::new(Rc::new({
                let abortions = abortions.clone();
                move |session| {
                    abortions.borrow_mut().push(session);
                    Box::pin(async { Ok(true) })
                }
            })),
        });
        let logger = Rc::new(RecordingLogger::default());
        let adapter = create_agent_producer_adapter(
            runtime.clone(),
            logger.clone(),
            source.context.producer_binding.scope.clone(),
            new_ids(),
        );
        let closed_sink = Rc::new(Cell::new(false));
        let events = Rc::new(RefCell::new(Vec::new()));
        let subscription = adapter.subscribe(Rc::new({
            let (events, closed_sink) = (events.clone(), closed_sink.clone());
            move |notification| {
                if closed_sink.get() {
                    return Err(io::Error::other("Transcript producer sink is closed").into());
                }
                events.borrow_mut().push(notification);
                Ok(())
            }
        }));
        adapter
            .bind(
                AgentProducerBindRequest {
                    chat_id: source.context.chat_id.clone(),
                    binding: source.context.producer_binding.clone(),
                },
                None,
            )
            .await
            .unwrap();
        Self {
            adapter,
            runtime,
            logger,
            source,
            events,
            abortions,
            closed_sink,
            _subscription: subscription,
        }
    }

    pub(in crate::execution) async fn start(&self) -> ExecutorResult<AgentExecutionHandle> {
        self.adapter.start(self.source.clone(), None).await
    }

    async fn replacement(&self) -> AgentExecutionStartRequest {
        let mut next = self.source.clone();
        next.context.run_id = "replacement".into();
        next.context.producer_binding.id = "replacement-binding".into();
        self.adapter
            .bind(
                AgentProducerBindRequest {
                    binding: next.context.producer_binding.clone(),
                    chat_id: next.context.chat_id.clone(),
                },
                None,
            )
            .await
            .unwrap();
        next
    }

    async fn close(&self) {
        self.adapter
            .close(self.source.context.producer_binding.clone(), None)
            .await
            .unwrap();
    }

    fn detach(&self) {
        self.adapter
            .detach(self.source.context.producer_binding.clone());
    }

    fn wire_events(&self) -> Vec<Value> {
        self.events
            .borrow()
            .iter()
            .map(|notification| wire(&notification.event))
            .collect()
    }
}

pub(in crate::execution) fn new_ids() -> Rc<dyn Fn() -> String> {
    let count = Cell::new(0);
    Rc::new(move || {
        count.update(|count| count + 1);
        format!("resource-{}", count.get())
    })
}

fn wire(value: &impl serde::Serialize) -> Value {
    garcon_js::json::from_slice(&serde_json::to_vec(value).unwrap()).unwrap()
}

fn session(id: &str) -> AgentEstablishedSession {
    AgentEstablishedSession {
        agent_session_id: id.into(),
        native_session: None,
        native_seed_receipt: None,
    }
}

fn resume(request: &AgentExecutionStartRequest) -> AgentExecutionResumeRequest {
    AgentExecutionResumeRequest {
        context: request.context.clone(),
        agent_session_id: "session-1".into(),
        native_session: None,
        prompt: request.prompt.clone(),
        attachments: request.attachments.clone(),
    }
}

fn row(content: &str) -> AgentRuntimeEvent {
    AgentRuntimeEvent::Rows {
        rows: runtime_rows([NativeSourced::new(ChatMessage::Assistant(
            AssistantMessage {
                timestamp: "2026-01-01T00:00:00Z".into(),
                content: content.into(),
                questions: None,
            },
        ))]),
    }
}

fn ended(run_id: &str) -> AgentRuntimeEvent {
    AgentRuntimeEvent::RunEnded {
        run_id: run_id.into(),
        outcome: ProviderRunOutcome::Finished {
            final_response: None,
        },
        working_directory: None,
    }
}

fn assert_code<T>(result: ExecutorResult<T>, expected: AgentIntegrationErrorCode) {
    let error = result.err().expect("expected a call error");
    assert_eq!(
        error.downcast_ref::<AgentCallError>().unwrap().code,
        expected
    );
}

struct Decision {
    id: String,
    calls: RefCell<Vec<PermissionDecisionPayload>>,
    fail: Cell<bool>,
    before_result: RefCell<Option<LocalBoxFuture<'static, ()>>>,
}

#[async_trait(?Send)]
impl RuntimePermissionResponse for Decision {
    fn permission_occurrence_id(&self) -> &str {
        &self.id
    }
    async fn respond(&self, request: PermissionDecisionPayload) -> ExecutorResult<()> {
        self.calls.borrow_mut().push(request);
        let before_result = self.before_result.take();
        if let Some(before_result) = before_result {
            before_result.await;
        }
        if self.fail.get() {
            return Err(io::Error::other("provider rejected the reply").into());
        }
        Ok(())
    }
}

fn permission(run_id: &str, occurrence: &str, command: &str) -> (AgentRuntimeEvent, Rc<Decision>) {
    let decision = Rc::new(Decision {
        id: occurrence.into(),
        calls: RefCell::default(),
        fail: Cell::new(false),
        before_result: RefCell::default(),
    });
    let requested_tool = Box::new(parse_tool_use_message(&json!({
        "type":"bash-tool-use","timestamp":"2026-01-01T00:00:00Z","toolUseId":"tool-1","command":command,
    })).unwrap());
    (
        AgentRuntimeEvent::Permission {
            run_id: run_id.into(),
            lifecycle: AgentProviderPermissionLifecycle::Requested(
                AgentRequestedPermission::Requested {
                    permission_occurrence_id: occurrence.into(),
                    requested_tool,
                    options: Vec::new(),
                    reason: None,
                },
            ),
            decision: Some(decision.clone()),
        },
        decision,
    )
}

fn permission_cancel(run_id: &str, occurrence: &str) -> AgentRuntimeEvent {
    AgentRuntimeEvent::Permission {
        run_id: run_id.into(),
        lifecycle: AgentProviderPermissionLifecycle::Terminal(AgentTerminalPermission::Cancelled {
            permission_occurrence_id: occurrence.into(),
            reason: Some("aborted".into()),
        }),
        decision: None,
    }
}

fn permission_expire(run_id: &str, occurrence: &str) -> AgentRuntimeEvent {
    AgentRuntimeEvent::Permission {
        run_id: run_id.into(),
        lifecycle: AgentProviderPermissionLifecycle::Terminal(AgentTerminalPermission::Expired {
            permission_occurrence_id: occurrence.into(),
        }),
        decision: None,
    }
}

fn response(notification: &AgentProducerNotification) -> AgentPermissionRespondRequest {
    let AgentProducerNotificationEvent::Provider(AgentProducerEvent::Permission {
        permission: AgentProducerPermission::Requested { decision, .. },
        ..
    }) = &notification.event
    else {
        panic!("expected a permission request")
    };
    AgentPermissionRespondRequest {
        response: decision.response.clone(),
        decision: PermissionDecisionPayload {
            allow: true,
            always_allow: None,
            response: None,
        },
    }
}

async fn start_publishing(
    fixture: &Fixture,
    source: AgentExecutionStartRequest,
) -> AgentRuntimePublisher {
    let (send, receive) = oneshot::channel();
    let send = RefCell::new(Some(send));
    fixture
        .runtime
        .start
        .replace(Rc::new(move |request, publish| {
            send.take().unwrap().send(publish).ok().unwrap();
            let session_id = request.context.chat_id;
            Box::pin(async move { Ok(session(&session_id)) })
        }));
    fixture.adapter.start(source, None).await.unwrap();
    receive.await.unwrap()
}

async fn another_chat(fixture: &Fixture, index: usize) -> AgentExecutionStartRequest {
    let mut source = fixture.source.clone();
    source.context.chat_id = format!("other-chat-{index}");
    source.context.run_id = format!("other-run-{index}");
    source.context.producer_binding.id = format!("other-binding-{index}");
    fixture
        .adapter
        .bind(
            AgentProducerBindRequest {
                binding: source.context.producer_binding.clone(),
                chat_id: source.context.chat_id.clone(),
            },
            None,
        )
        .await
        .unwrap();
    source
}

fn fill_permissions(publish: &AgentRuntimePublisher, run_id: &str) -> Vec<Rc<Decision>> {
    (0..16)
        .map(|index| {
            let (event, decision) = permission(run_id, &format!("{run_id}-{index}"), "pwd");
            publish(event);
            decision
        })
        .collect()
}

async fn wait_for_denials(fixture: &Fixture) {
    let binding = fixture
        .adapter
        .state
        .bindings
        .get(&fixture.source.context.producer_binding)
        .unwrap();
    binding.pending.close();
    let drained = timeout(Duration::from_secs(5), binding.pending.wait()).await;
    binding.pending.reopen();
    drained.expect("tracked automatic denial did not finish");
}

fn assert_denied(decision: &Decision) {
    assert_eq!(
        &*decision.calls.borrow(),
        &[PermissionDecisionPayload {
            allow: false,
            always_allow: None,
            response: None,
        }],
    );
}

#[tokio::test]
async fn propagates_native_fork_to_the_runtime_start_request() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new().await;
            let received = Rc::new(RefCell::new(None));
            fixture.runtime.start.replace(Rc::new({
                let received = received.clone();
                move |request, _| {
                    received.borrow_mut().replace(request.native_fork);
                    Box::pin(async { Ok(session("session-1")) })
                }
            }));
            let mut source = fixture.source.clone();
            source.native_fork = Some(Opaque::from_value(json!({
                "source": "synthetic-source",
                "child": "synthetic-child",
                "message": null,
            })));
            let expected = Some(source.native_fork.clone());
            fixture.adapter.start(source, None).await.unwrap();
            assert_eq!(*received.borrow(), expected);
        })
        .await;
}

#[tokio::test]
async fn caps_each_chat_independently_and_reuses_an_answered_slot() {
    LocalSet::new().run_until(async {
        let fixture = Fixture::new().await;
        let publish = start_publishing(&fixture, fixture.source.clone()).await;
        let decisions = fill_permissions(&publish, "run-1");
        let second = another_chat(&fixture, 0).await;
        let other = start_publishing(&fixture, second.clone()).await;
        let other_decisions = fill_permissions(&other, &second.context.run_id);

        let (request, overflow) = permission("run-1", "overflow", "overflow");
        publish(request);
        let (request, again) = permission("run-1", "again", "again");
        publish(request);
        publish(permission_cancel("run-1", "overflow"));
        publish(permission_expire("run-1", "again"));
        wait_for_denials(&fixture).await;
        assert_denied(&overflow);
        assert_denied(&again);
        let events = fixture.wire_events();
        let permissions: Vec<_> = events.iter().filter(|event| event["type"] == "permission").collect();
        assert_eq!(permissions.len(), 32);
        assert!(permissions.iter().all(|event| event["lifecycle"]["kind"] == "requested"));
        let notices: Vec<_> = events.iter().filter(|event| event["type"] == "notice").collect();
        assert_eq!(notices, [&json!({
            "type": "notice", "runId": "run-1", "title": "Pending permission limit reached",
            "content": "A permission or question request was automatically denied because this chat already has 16 pending requests. Resolve any remaining pending requests or continue once the turn settles.",
        })]);
        {
            let warnings = fixture.logger.warnings();
            assert_eq!(warnings.len(), 2);
            for (index, id) in ["overflow", "again"].into_iter().enumerate() {
                assert_eq!(wire(&Opaque::from_ref(&warnings[index].1)), json!({
                    "chatId": "chat-1", "runId": "run-1", "permissionOccurrenceId": id, "limit": "16"
                }));
            }
        }

        let responses: Vec<_> = fixture.events.borrow().iter().filter(|event| {
            matches!(&event.event, AgentProducerNotificationEvent::Provider(AgentProducerEvent::Permission { .. }))
        }).map(response).collect();
        fixture.adapter.respond(responses[0].clone(), None).await.unwrap();
        let (request, refill) = permission("run-1", "refill", "refill");
        publish(request);
        let last = response(fixture.events.borrow().last().unwrap());
        fixture.adapter.respond(last, None).await.unwrap();
        for request in responses.into_iter().skip(1) {
            fixture.adapter.respond(request, None).await.unwrap();
        }
        for decision in decisions.iter().chain(&other_decisions).chain([&refill]) {
            assert_eq!(decision.calls.borrow().len(), 1);
            assert!(decision.calls.borrow()[0].allow);
        }
        publish(ended("run-1"));
        assert_eq!(fixture.wire_events().last().unwrap()["outcome"], "finished");
    }).await;
}

#[tokio::test]
async fn reuses_admitted_slots_after_cancellation_and_expiry() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new().await;
            let publish = start_publishing(&fixture, fixture.source.clone()).await;
            fill_permissions(&publish, "run-1");
            let mut refills = Vec::new();
            for (index, terminal) in [
                permission_cancel("run-1", "run-1-0"),
                permission_expire("run-1", "run-1-1"),
            ]
            .into_iter()
            .enumerate()
            {
                publish(terminal);
                let (request, decision) = permission("run-1", &format!("refill-{index}"), "pwd");
                publish(request);
                let reply = response(fixture.events.borrow().last().unwrap());
                refills.push((reply, decision));
            }
            for (reply, decision) in refills {
                fixture.adapter.respond(reply, None).await.unwrap();
                assert_eq!(decision.calls.borrow().len(), 1);
                assert!(decision.calls.borrow()[0].allow);
            }
            assert!(fixture.logger.warnings().is_empty());
        })
        .await;
}

#[tokio::test]
async fn retiring_before_denial_poll_skips_respond_and_leaves_the_binding_reusable() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new().await;
            let publish = start_publishing(&fixture, fixture.source.clone()).await;
            fill_permissions(&publish, "run-1");
            let (event, denied) = permission("run-1", "overflow", "pwd");
            denied.fail.set(true);
            publish(event);
            let warnings_before_end = fixture.logger.warnings().len();
            publish(ended("run-1"));

            wait_for_denials(&fixture).await;
            assert!(
                denied.calls.borrow().is_empty(),
                "respond ran after retirement"
            );
            assert_eq!(fixture.logger.warnings().len(), warnings_before_end);

            let mut next = fixture.source.clone();
            next.context.run_id = "run-2".into();
            let publish = start_publishing(&fixture, next).await;
            fill_permissions(&publish, "run-2");
            let (event, denied) = permission("run-2", "new-overflow", "pwd");
            publish(event);
            wait_for_denials(&fixture).await;
            assert_denied(&denied);
        })
        .await;
}

async fn start_pending_denial(fixture: &Fixture) -> (AgentRuntimePublisher, oneshot::Receiver<()>) {
    let publish = start_publishing(fixture, fixture.source.clone()).await;
    fill_permissions(&publish, "run-1");
    let (event, denied) = permission("run-1", "pending-overflow", "pwd");
    let (enter, entered) = oneshot::channel();
    let (on_drop, dropped) = oneshot::channel();
    denied.before_result.replace(Some(Box::pin(async move {
        let _observe_drop = defer(|| {
            let _ = on_drop.send(());
        });
        enter.send(()).unwrap();
        std::future::pending().await
    })));
    publish(event);
    timeout(Duration::from_secs(5), entered)
        .await
        .expect("automatic denial did not enter respond")
        .unwrap();
    assert_denied(&denied);
    (publish, dropped)
}

#[tokio::test(start_paused = true)]
async fn retiring_an_operation_drops_a_pending_denial() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new().await;
            let (publish, dropped) = start_pending_denial(&fixture).await;
            publish(ended("run-1"));
            wait_for_denials(&fixture).await;
            dropped
                .await
                .expect("pending provider reply was not dropped");
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn closing_a_binding_drops_a_pending_denial_before_draining() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new().await;
            let (_publish, dropped) = start_pending_denial(&fixture).await;
            timeout(Duration::from_secs(5), fixture.close())
                .await
                .expect("binding close waited for the stalled provider reply");
            dropped
                .await
                .expect("pending provider reply was not dropped");
        })
        .await;
}

#[tokio::test]
async fn a_denial_that_retires_its_operation_does_not_log_its_error() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new().await;
            let publish = start_publishing(&fixture, fixture.source.clone()).await;
            fill_permissions(&publish, "run-1");
            let (event, denied) = permission("run-1", "overflow", "pwd");
            denied.fail.set(true);
            denied.before_result.replace(Some(Box::pin({
                let publish = publish.clone();
                async move { publish(ended("run-1")) }
            })));
            publish(event);
            let warnings_before_end = fixture.logger.warnings().len();
            wait_for_denials(&fixture).await;
            assert_denied(&denied);
            assert_eq!(fixture.wire_events().last().unwrap()["type"], "run-ended");
            assert_eq!(fixture.logger.warnings().len(), warnings_before_end);
        })
        .await;
}

#[tokio::test]
async fn detaching_a_binding_does_not_cancel_its_automatic_denial() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new().await;
            let publish = start_publishing(&fixture, fixture.source.clone()).await;
            fill_permissions(&publish, "run-1");
            let (event, denied) = permission("run-1", "overflow", "pwd");
            publish(event);
            fixture.detach();
            wait_for_denials(&fixture).await;
            assert_denied(&denied);
        })
        .await;
}

#[tokio::test]
async fn suppresses_a_cancel_after_an_automatic_denial_fails() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new().await;
            let publish = start_publishing(&fixture, fixture.source.clone()).await;
            fill_permissions(&publish, "run-1");
            let (event, denied) = permission("run-1", "failed-denial", "pwd");
            denied.fail.set(true);
            publish(event);
            wait_for_denials(&fixture).await;
            assert_denied(&denied);
            {
                let warnings = fixture.logger.warnings();
                assert_eq!(warnings.len(), 2);
                assert_eq!(
                    warnings[1].0,
                    "Failed to deny permission at the pending limit"
                );
                assert_eq!(
                    &warnings[1].1["reason"],
                    &json!("provider rejected the reply")
                );
            }
            let before = fixture.wire_events();
            publish(permission_cancel("run-1", "failed-denial"));
            assert_eq!(fixture.wire_events(), before);
            publish(ended("run-1"));
            assert_eq!(fixture.wire_events().last().unwrap()["outcome"], "finished");
        })
        .await;
}

#[tokio::test]
async fn denies_at_the_integration_budget_without_claiming_the_chat_is_full() {
    LocalSet::new().run_until(async {
        let fixture = Fixture::new().await;
        let publish = start_publishing(&fixture, fixture.source.clone()).await;
        for index in 0..DEFAULT_AGENT_RESOURCE_LIMIT / 16 {
            let source = another_chat(&fixture, index).await;
            let other = start_publishing(&fixture, source.clone()).await;
            fill_permissions(&other, &source.context.run_id);
        }
        fixture.events.borrow_mut().clear();
        let (event, denied) = permission("run-1", "integration-overflow", "pwd");
        publish(event);
        wait_for_denials(&fixture).await;
        assert_denied(&denied);
        assert!(fixture.adapter.state.active.borrow()["chat-1"].state.borrow().rejected_permissions.is_empty());
        assert_eq!(fixture.wire_events(), [json!({
            "type": "notice", "runId": "run-1", "title": "Integration permission limit reached",
            "content": "A permission or question request was automatically denied because this integration has reached its limit of 4,096 pending requests. Resolve an existing request and try again.",
        })]);
        let warnings = fixture.logger.warnings();
        assert_eq!(warnings.len(), 1);
        assert_eq!(wire(&Opaque::from_ref(&warnings[0].1)), json!({
            "chatId": "chat-1", "runId": "run-1",
            "permissionOccurrenceId": "integration-overflow", "limit": "4096",
        }));
    }).await;
}

#[tokio::test]
async fn forwards_gaps_in_order_and_ignores_gaps_after_binding_teardown() {
    for detach in [false, true] {
        let fixture = Fixture::new().await;
        let publish = start_publishing(&fixture, fixture.source.clone()).await;
        let before = fixture.events.borrow().len();
        publish(row("before"));
        publish(AgentRuntimeEvent::PublicationGap);
        publish(row("after"));
        publish(ended("run-1"));
        {
            let events = fixture.events.borrow();
            assert_eq!(
                events[before + 1].event,
                control(AgentProducerControlEvent::PublicationGap),
            );
            assert_eq!(
                fixture.wire_events()[before..]
                    .iter()
                    .map(|event| event["type"].as_str().unwrap())
                    .collect::<Vec<_>>(),
                ["rows", "publication-gap", "rows", "run-ended"],
            );
        }
        if detach {
            fixture.detach();
        } else {
            fixture.close().await;
        }
        publish(AgentRuntimeEvent::PublicationGap);
        assert_eq!(fixture.events.borrow().len(), before + 4);
        assert!(fixture.logger.warnings().is_empty());
    }
}

#[tokio::test]
async fn publishes_sessions_rows_and_terminal_events_without_spending_completed_execution_slots() {
    let fixture = Fixture::new().await;
    let late: Rc<RefCell<Option<AgentRuntimePublisher>>> = Rc::default();
    fixture.runtime.start.replace(Rc::new({
        let late = late.clone();
        move |request, publish| {
            let late = late.clone();
            Box::pin(async move {
                let current = session("session-1");
                publish(AgentRuntimeEvent::Session {
                    session: current.clone(),
                });
                if request.context.run_id == "run-1" {
                    late.replace(Some(publish.clone()));
                    publish(row("answer"));
                }
                publish(ended(&request.context.run_id));
                Ok(current)
            })
        }
    }));
    let handle = fixture.start().await.unwrap();
    let events = fixture.wire_events();
    assert_eq!(
        events
            .iter()
            .map(|event| event["type"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["session", "rows", "run-ended"]
    );
    assert_eq!(events[0]["session"]["agentSessionId"], "session-1");
    assert_eq!(events[1]["rows"][0]["message"]["type"], "assistant-message");
    assert_eq!(events[1]["rows"][0]["message"]["content"], "answer");
    assert_eq!(
        events[2],
        json!({"type":"run-ended","runId":"run-1","outcome":"finished"})
    );
    assert_code(
        fixture.adapter.abort(handle, None).await,
        AgentIntegrationErrorCode::STALE_RESOURCE,
    );

    for index in 2..=4097 {
        let mut request = fixture.source.clone();
        request.context.chat_id = format!("chat-{index}");
        request.context.run_id = format!("run-{index}");
        request.context.producer_binding.id = format!("binding-{index}");
        fixture
            .adapter
            .bind(
                AgentProducerBindRequest {
                    chat_id: request.context.chat_id.clone(),
                    binding: request.context.producer_binding.clone(),
                },
                None,
            )
            .await
            .unwrap();
        let handle = fixture.adapter.start(request, None).await.unwrap();
        assert_code(
            fixture.adapter.abort(handle, None).await,
            AgentIntegrationErrorCode::STALE_RESOURCE,
        );
    }
    assert_eq!(fixture.events.borrow().len(), 4097 * 2 + 1);
    late.borrow().as_ref().unwrap()(row("late first-chat output"));
    assert_eq!(
        fixture.wire_events().last().unwrap()["rows"][0]["message"]["content"],
        "late first-chat output"
    );
    assert!(fixture.logger.warnings().is_empty());
    fixture.close().await;
    assert!(fixture.abortions.borrow().is_empty());
    late.borrow().as_ref().unwrap()(row("retired first binding"));
    assert_eq!(fixture.events.borrow().len(), 4097 * 2 + 2);
}

fn publish_during_start(fixture: &Fixture, events: Vec<AgentRuntimeEvent>) {
    fixture.runtime.start.replace(Rc::new({
        let events = RefCell::new(events);
        move |_, publish| {
            let events = events.take();
            Box::pin(async move {
                let native = session("session-1");
                publish(AgentRuntimeEvent::Session {
                    session: native.clone(),
                });
                for event in events {
                    publish(event);
                }
                Ok(native)
            })
        }
    }));
}

#[tokio::test]
async fn forwards_typed_permission_lifecycle_events_without_interpreting_chat_rows() {
    let fixture = Fixture::new().await;
    let (requested, capability) = permission("run-1", "occurrence-1", "pwd");
    publish_during_start(
        &fixture,
        vec![
            row("before"),
            requested,
            permission_cancel("run-1", "occurrence-1"),
            row("after"),
        ],
    );
    fixture.start().await.unwrap();
    let events = fixture.wire_events();
    assert_eq!(
        events
            .iter()
            .map(|event| event["type"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["session", "rows", "permission", "permission", "rows"],
    );
    assert_eq!(events[1]["rows"][0]["message"]["content"], "before");
    assert_eq!(events[2]["runId"], "run-1");
    assert_eq!(events[2]["lifecycle"]["kind"], "requested");
    assert_eq!(
        events[2]["lifecycle"]["permissionOccurrenceId"],
        "occurrence-1"
    );
    assert_eq!(events[2]["lifecycle"]["requestedTool"]["command"], "pwd");
    assert_eq!(
        events[2]["decision"]["permissionOccurrenceId"],
        "occurrence-1"
    );
    assert_eq!(
        events[2]["decision"]["response"]["kind"],
        "permission-response"
    );
    assert_eq!(
        events[3],
        json!({"type":"permission", "runId":"run-1", "lifecycle": {
            "kind":"cancelled", "permissionOccurrenceId":"occurrence-1", "reason":"aborted"
        }})
    );
    assert_eq!(events[4]["rows"][0]["message"]["content"], "after");
    assert!(capability.calls.borrow().is_empty());
}

#[tokio::test]
async fn preserves_each_permission_occurrence_and_drops_unnamed_events_without_content() {
    let fixture = Fixture::new().await;
    let (tx_events, permissions) = {
        let (first, first_decision) = permission("run-1", "first-occurrence", "first");
        let (second, second_decision) = permission("run-1", "second-occurrence", "second");
        let (missing, _) = permission("", "private-occurrence", "private-command");
        (
            vec![
                row("before"),
                first,
                second,
                permission_cancel("run-1", "first-occurrence"),
                missing,
                row("after"),
            ],
            [first_decision, second_decision],
        )
    };
    publish_during_start(&fixture, tx_events);
    fixture.start().await.unwrap();
    let events = fixture.wire_events();
    assert_eq!(
        events
            .iter()
            .map(|event| event["type"].as_str().unwrap())
            .collect::<Vec<_>>(),
        [
            "session",
            "rows",
            "permission",
            "permission",
            "permission",
            "rows"
        ]
    );
    assert_eq!(
        events[2]["decision"]["permissionOccurrenceId"],
        "first-occurrence"
    );
    assert_eq!(
        events[3]["decision"]["permissionOccurrenceId"],
        "second-occurrence"
    );
    assert_ne!(
        events[2]["decision"]["response"],
        events[3]["decision"]["response"]
    );
    assert_eq!(
        &events[2..=4]
            .iter()
            .map(|event| event["lifecycle"]["permissionOccurrenceId"]
                .as_str()
                .unwrap())
            .collect::<Vec<_>>(),
        &["first-occurrence", "second-occurrence", "first-occurrence"]
    );
    assert_eq!(events[4]["lifecycle"]["kind"], "cancelled");
    let first = response(&fixture.events.borrow()[2]);
    let second = response(&fixture.events.borrow()[3]);
    assert_code(
        fixture.adapter.respond(first, None).await,
        AgentIntegrationErrorCode::STALE_RESOURCE,
    );
    fixture.adapter.respond(second.clone(), None).await.unwrap();
    assert_code(
        fixture.adapter.respond(second, None).await,
        AgentIntegrationErrorCode::STALE_RESOURCE,
    );
    assert!(permissions[0].calls.borrow().is_empty());
    assert_eq!(permissions[1].calls.borrow().len(), 1);
    let warning = fixture.logger.warnings();
    assert_eq!(warning.len(), 1);
    assert_eq!(warning[0].0, "Dropped an unnamed provider permission event");
    assert_eq!(
        wire(&Opaque::from_ref(&warning[0].1)),
        json!({"chatId":"chat-1", "eventType":"permission", "reason":"missing operation run ID"})
    );
    let published = serde_json::to_string(&events).unwrap();
    assert!(!published.contains("private-occurrence") && !published.contains("private-command"));
}

#[tokio::test]
async fn unavailable_sink_drops_events_but_still_retires_run_ended() {
    let fixture = Fixture::new().await;
    fixture.runtime.start.replace(Rc::new({
        let closed = fixture.closed_sink.clone();
        move |request, publish| {
            let closed = closed.clone();
            Box::pin(async move {
                let native = session("session-1");
                publish(AgentRuntimeEvent::Session {
                    session: native.clone(),
                });
                closed.set(true);
                publish(row("after close"));
                publish(ended(&request.context.run_id));
                Ok(native)
            })
        }
    }));
    let handle = fixture.start().await.unwrap();
    let events = fixture.wire_events();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["type"], "session");
    {
        let warnings = fixture.logger.warnings();
        assert_eq!(warnings.len(), 2);
        assert_eq!(
            warnings[0].0,
            "Dropped a provider event for an unavailable transcript sink"
        );
        assert_eq!(warnings[0].1["eventType"].as_str(), Some("rows"));
        assert_eq!(warnings[1].1["eventType"].as_str(), Some("run-ended"));
    }
    assert_code(
        fixture.adapter.abort(handle, None).await,
        AgentIntegrationErrorCode::STALE_RESOURCE,
    );
}

#[tokio::test]
async fn a_panicking_listener_drops_run_ended_but_still_retires_the_operation() {
    const PLANTED: &str = "producer_adapter.test_listener";
    let fixture = Fixture::new().await;
    let panicking: Rc<Listener> = Rc::new(|notification| {
        if wire(&notification.event)["type"] == "run-ended" {
            test_fault::maybe_panic(PLANTED);
        }
        Ok(())
    });
    let _panicking = fixture.adapter.subscribe(panicking);
    fixture.runtime.start.replace(Rc::new(|request, publish| {
        Box::pin(async move {
            let native = session("session-1");
            publish(AgentRuntimeEvent::Session {
                session: native.clone(),
            });
            publish(ended(&request.context.run_id));
            Ok(native)
        })
    }));
    let fault = test_fault::arm_once(PLANTED);
    let handle = fixture.start().await.unwrap();
    drop(fault);
    {
        let warnings = fixture.logger.warnings();
        assert_eq!(warnings.len(), 1);
        assert_eq!(
            warnings[0].0,
            "Dropped a provider event for an unavailable transcript sink"
        );
        assert_eq!(warnings[0].1["eventType"].as_str(), Some("run-ended"));
        assert_eq!(
            warnings[0].1["error"].as_str(),
            Some(format!("test fault at {PLANTED}").as_str())
        );
        assert!(
            warnings[0].1["backtrace"]
                .as_str()
                .is_some_and(|backtrace| !backtrace.is_empty())
        );
    }
    assert_code(
        fixture.adapter.abort(handle, None).await,
        AgentIntegrationErrorCode::STALE_RESOURCE,
    );

    let mut next = fixture.source.clone();
    next.context.run_id = "run-2".into();
    fixture.adapter.start(next, None).await.unwrap();
    assert_eq!(
        fixture.wire_events().last(),
        Some(&json!({"type":"run-ended","runId":"run-2","outcome":"finished"}))
    );
}

#[tokio::test]
async fn a_panic_after_run_ended_publication_still_retires_the_operation() {
    let fixture = Fixture::new().await;
    fixture.runtime.start.replace(Rc::new(|request, publish| {
        Box::pin(async move {
            let native = session("session-1");
            publish(AgentRuntimeEvent::Session {
                session: native.clone(),
            });
            let fault = test_fault::arm_once("producer_adapter.after_publish");
            let unwound =
                garcon_base::panic_containment::contain_sync("adapter_test.publish", || {
                    publish(ended(&request.context.run_id))
                });
            drop(fault);
            assert!(unwound.is_err());
            Ok(native)
        })
    }));
    let handle = fixture.start().await.unwrap();
    assert_eq!(
        fixture
            .wire_events()
            .last()
            .map(|event| event["type"].clone()),
        Some(json!("run-ended"))
    );
    assert_code(
        fixture.adapter.abort(handle, None).await,
        AgentIntegrationErrorCode::STALE_RESOURCE,
    );
}

#[tokio::test]
async fn a_panicking_listener_rejects_the_start_notification() {
    use garcon_interface::producer::{AgentProducerControlEvent, AgentProducerNotificationEvent};

    const PLANTED: &str = "producer_adapter.test_started";
    let fixture = Fixture::new().await;
    let panicking: Rc<Listener> = Rc::new(|notification| {
        if matches!(
            notification.event,
            AgentProducerNotificationEvent::Control(AgentProducerControlEvent::Started { .. })
        ) {
            test_fault::maybe_panic(PLANTED);
        }
        Ok(())
    });
    let _panicking = fixture.adapter.subscribe(panicking);
    fixture.runtime.start.replace(Rc::new(|request, _| {
        Box::pin(async move {
            mark_execution_started(request.context.admission.as_ref()).await?;
            Ok(session("session-1"))
        })
    }));
    let fault = test_fault::arm_once(PLANTED);
    let error = fixture.start().await.expect_err("the start must fail");
    drop(fault);
    assert_eq!(
        error.to_string(),
        format!("producer_adapter.mark_started panicked: test fault at {PLANTED}")
    );
    let mut next = fixture.source.clone();
    next.context.run_id = "run-2".into();
    fixture.adapter.start(next, None).await.unwrap();
}

#[tokio::test]
async fn synchronous_delivery_observes_added_and_removed_subscriptions() {
    let fixture = Fixture::new().await;
    let calls = Rc::new(RefCell::new(Vec::new()));
    let second_off = Rc::new(RefCell::new(None::<Subscription>));
    let added = Rc::new(RefCell::new(None));
    let new: Rc<Listener> = Rc::new({
        let calls = calls.clone();
        move |_| {
            calls.borrow_mut().push("added");
            Ok(())
        }
    });
    let _first = fixture.adapter.subscribe(Rc::new({
        let adapter = Rc::downgrade(&fixture.adapter);
        let calls = calls.clone();
        let second_off = second_off.clone();
        let added = added.clone();
        move |_| {
            calls.borrow_mut().push("first");
            drop(second_off.take());
            added.replace(Some(adapter.upgrade().unwrap().subscribe(new.clone())));
            Ok(())
        }
    }));
    second_off.replace(Some(fixture.adapter.subscribe(Rc::new({
        let calls = calls.clone();
        move |_| {
            calls.borrow_mut().push("removed");
            Ok(())
        }
    }))));
    fixture.start().await.unwrap();
    assert_eq!(*calls.borrow(), ["first", "added"]);
}

#[tokio::test]
async fn aborts_only_the_closed_startup_and_normalizes_its_error() {
    LocalSet::new()
        .run_until(async {
            for published in [false, true] {
                for cooperative in [false, true] {
                    let fixture = Fixture::new().await;
                    let (release, gate) = oneshot::channel();
                    let admission: Rc<RefCell<Option<CancellationToken>>> = Rc::default();
                    fixture.runtime.start.replace(Rc::new({
                        let admission = admission.clone();
                        let gate = RefCell::new(Some(gate));
                        move |request, publish| {
                            let gate = gate.take().unwrap();
                            let admission = admission.clone();
                            Box::pin(async move {
                                admission.replace(Some(request.context.admission.signal().clone()));
                                let native = session("closed-session");
                                if published {
                                    publish(AgentRuntimeEvent::Session {
                                        session: native.clone(),
                                    });
                                }
                                gate.await.unwrap();
                                if cooperative {
                                    assert_execution_open(request.context.admission.as_ref())?;
                                }
                                Ok(native)
                            })
                        }
                    }));
                    let mut start = pin!(fixture.start());
                    assert!(futures::poll!(&mut start).is_pending());
                    fixture.close().await;
                    assert!(admission.borrow().as_ref().unwrap().is_cancelled());
                    assert_eq!(fixture.abortions.borrow().len(), usize::from(published));
                    release.send(()).unwrap();
                    let rejected = start.await.unwrap_err();
                    let rejected = rejected.downcast_ref::<AgentCallError>().unwrap();
                    assert_eq!(rejected.code, AgentIntegrationErrorCode::STALE_RESOURCE);
                    assert_eq!(
                        rejected.outcome,
                        garcon_interface::errors::AgentDeliveryOutcome::Rejected
                    );
                    assert_eq!(
                        fixture.abortions.borrow().len(),
                        usize::from(published || !cooperative)
                    );
                    assert_eq!(fixture.events.borrow().len(), usize::from(published));
                    assert!(
                        fixture
                            .abortions
                            .borrow()
                            .iter()
                            .all(|id| id == "closed-session")
                    );
                }
            }
        })
        .await;
}

#[tokio::test]
async fn caller_cancellation_keeps_its_abort_error_while_the_binding_remains_open() {
    let error = cancelled_start(None).await;
    assert_eq!(
        error.downcast_ref::<NamedError>().unwrap().name,
        "AbortError"
    );
    assert_eq!(error.to_string(), "The operation was aborted.");
}

struct CallerAdmission {
    signal: CancellationToken,
    reason: &'static str,
}

#[async_trait(?Send)]
impl AgentExecutionAdmission for CallerAdmission {
    fn signal(&self) -> &CancellationToken {
        &self.signal
    }

    fn abort_reason(&self) -> Option<String> {
        self.signal.is_cancelled().then(|| self.reason.to_owned())
    }

    async fn mark_started(&self) -> ExecutorResult<()> {
        panic!("The runtime must reject before activation");
    }
}

#[tokio::test]
async fn caller_cancellation_preserves_the_reason_in_the_runtime() {
    assert_eq!(
        cancelled_start(Some("Synthetic cancellation"))
            .await
            .to_string(),
        "Synthetic cancellation"
    );
}

async fn cancelled_start(reason: Option<&'static str>) -> Box<dyn Error> {
    let fixture = Fixture::new().await;
    let (release, gate) = oneshot::channel();
    fixture.runtime.start.replace(Rc::new({
        let gate = RefCell::new(Some(gate));
        move |request, _| {
            let gate = gate.take().unwrap();
            Box::pin(async move {
                gate.await.unwrap();
                assert_execution_open(request.context.admission.as_ref())?;
                Ok(session("session-1"))
            })
        }
    }));
    let signal = CancellationToken::new();
    let mut pending = pin!(fixture.adapter.start_with_admission(
        fixture.source.clone(),
        Some(ExecutorCallOptions {
            signal: Some(signal.clone()),
            ..Default::default()
        }),
        reason.map(|reason| Rc::new(CallerAdmission {
            signal: signal.clone(),
            reason,
        }) as Rc<dyn AgentExecutionAdmission>),
    ));
    assert!(futures::poll!(&mut pending).is_pending());
    signal.cancel();
    release.send(()).unwrap();
    let error = pending.await.unwrap_err();
    fixture.close().await;
    error
}

#[tokio::test]
async fn detach_denies_pending_and_future_permissions_but_keeps_admission_busy_until_completion() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new().await;
            let publisher: Rc<RefCell<Option<AgentRuntimePublisher>>> = Rc::default();
            fixture.runtime.start.replace(Rc::new({
                let publisher = publisher.clone();
                move |_, publish| {
                    publisher.replace(Some(publish));
                    Box::pin(async { Ok(session("session-1")) })
                }
            }));
            fixture.start().await.unwrap();
            let publish = publisher.borrow().as_ref().unwrap().clone();
            let (event, first) = permission("run-1", "first", "pwd");
            publish(event);
            fixture.detach();
            let (event, second) = permission("run-1", "second", "ls");
            publish(event);
            publish(row("detached output"));
            let next = fixture.replacement().await;
            assert_code(
                fixture.adapter.start(next.clone(), None).await,
                AgentIntegrationErrorCode::SESSION_BUSY,
            );
            assert_code(
                fixture.adapter.resume(resume(&next), None).await,
                AgentIntegrationErrorCode::SESSION_BUSY,
            );
            assert_code(
                fixture
                    .adapter
                    .run_existing(resume(&next), |_, _| async { Ok(()) }, None)
                    .await,
                AgentIntegrationErrorCode::SESSION_BUSY,
            );
            tokio::task::yield_now().await;
            assert_eq!(fixture.events.borrow().len(), 2);
            let reply = response(&fixture.events.borrow()[1]);
            assert_code(
                fixture.adapter.respond(reply, None).await,
                AgentIntegrationErrorCode::STALE_RESOURCE,
            );
            for capability in [first, second] {
                let decisions = capability.calls.borrow();
                assert_eq!(
                    &*decisions,
                    &[PermissionDecisionPayload {
                        allow: false,
                        always_allow: None,
                        response: None
                    }]
                );
            }
            assert!(fixture.abortions.borrow().is_empty());
            publish(ended("run-1"));
            assert_code(
                fixture.start().await,
                AgentIntegrationErrorCode::STALE_RESOURCE,
            );
            fixture.detach();
            fixture.adapter.start(next, None).await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn an_idle_detachment_removes_the_binding_immediately() {
    let fixture = Fixture::new().await;
    fixture.detach();
    assert_code(
        fixture.start().await,
        AgentIntegrationErrorCode::STALE_RESOURCE,
    );
}

#[tokio::test]
async fn a_late_native_session_is_aborted_before_startup_returns_unless_the_replacement_owns_it() {
    LocalSet::new()
        .run_until(async {
            for replacement_owns in [false, true] {
                let fixture = Fixture::new().await;
                let (release, gate) = oneshot::channel();
                let publisher: Rc<RefCell<Option<AgentRuntimePublisher>>> = Rc::default();
                fixture.runtime.start.replace(Rc::new({
                    let publisher = publisher.clone();
                    let gate = RefCell::new(Some(gate));
                    move |_, publish| {
                        let gate = gate.take().unwrap();
                        publisher.replace(Some(publish));
                        Box::pin(async move {
                            gate.await.unwrap();
                            Ok(session("session-1"))
                        })
                    }
                }));
                let mut start = pin!(fixture.start());
                assert!(futures::poll!(&mut start).is_pending());
                fixture.close().await;
                let next = fixture.replacement().await;
                let replacement = if replacement_owns {
                    Some(fixture.adapter.resume(resume(&next), None).await.unwrap())
                } else {
                    None
                };
                publisher.borrow().as_ref().unwrap()(AgentRuntimeEvent::Session {
                    session: session("session-1"),
                });
                assert_eq!(
                    fixture.abortions.borrow().len(),
                    usize::from(!replacement_owns)
                );
                assert!(fixture.events.borrow().is_empty());
                release.send(()).unwrap();
                assert_code(start.await, AgentIntegrationErrorCode::STALE_RESOURCE);
                if let Some(handle) = replacement {
                    assert!(fixture.adapter.abort(handle, None).await.unwrap());
                }
                assert_eq!(&*fixture.abortions.borrow(), &["session-1"]);
            }
        })
        .await;
}

#[tokio::test]
async fn failed_abort_keeps_the_binding_closed() {
    let fixture = Fixture::new().await;
    fixture.runtime.abort.replace(Rc::new(|_| {
        Box::pin(async { Err(io::Error::other("Synthetic native abort failure").into()) })
    }));
    let handle = fixture.start().await.unwrap();
    fixture.close().await;
    assert_code(
        fixture.adapter.abort(handle, None).await,
        AgentIntegrationErrorCode::STALE_RESOURCE,
    );
    let warnings = fixture.logger.warnings();
    assert_eq!(
        warnings[0].0,
        "Failed to abort execution for a closed producer binding"
    );
    assert_eq!(
        warnings[0].1["reason"].as_str(),
        Some("Synthetic native abort failure")
    );
}

#[tokio::test]
async fn releases_execution_slots_when_native_dispatch_fails() {
    let fixture = Fixture::new().await;
    fixture.runtime.start.replace(Rc::new(|_, _| {
        Box::pin(async { Err(io::Error::other("synthetic launch failure").into()) })
    }));
    for index in 1..=4097 {
        let mut request = fixture.source.clone();
        if index > 1 {
            request.context.chat_id = format!("chat-{index}");
            request.context.producer_binding.id = format!("binding-{index}");
            fixture
                .adapter
                .bind(
                    AgentProducerBindRequest {
                        binding: request.context.producer_binding.clone(),
                        chat_id: request.context.chat_id.clone(),
                    },
                    None,
                )
                .await
                .unwrap();
        }
        assert_eq!(
            fixture
                .adapter
                .start(request, None)
                .await
                .unwrap_err()
                .to_string(),
            "synthetic launch failure"
        );
    }
    assert!(fixture.events.borrow().is_empty());
    assert!(fixture.logger.warnings().is_empty());
}

#[tokio::test]
async fn a_late_permission_fact_cannot_restore_authority_or_steering() {
    let fixture = Fixture::new().await;
    fixture.runtime.start.replace(Rc::new(|request, publish| {
        Box::pin(async move {
            let native = session("session-1");
            publish(AgentRuntimeEvent::Session {
                session: native.clone(),
            });
            publish(AgentRuntimeEvent::Steerable);
            publish(ended(&request.context.run_id));
            publish(AgentRuntimeEvent::Steerable);
            publish(permission(&request.context.run_id, "late", "pwd").0);
            Ok(native)
        })
    }));
    fixture.start().await.unwrap();
    let wire = fixture.wire_events();
    assert_eq!(
        wire.iter()
            .map(|event| event["type"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["session", "steerable", "run-ended", "permission"]
    );
    assert_eq!(wire[1]["runId"], "run-1");
    assert_eq!(wire[3]["runId"], "run-1");
    assert_eq!(wire[3]["lifecycle"]["kind"], "requested");
    assert_eq!(wire[3]["lifecycle"]["permissionOccurrenceId"], "late");
    let request = response(&fixture.events.borrow()[3]);
    assert_code(
        fixture.adapter.respond(request, None).await,
        AgentIntegrationErrorCode::STALE_RESOURCE,
    );
    assert!(fixture.logger.warnings().is_empty());
}

#[tokio::test]
async fn resume_returns_a_handle_before_native_settlement_and_cancels_before_abort() {
    LocalSet::new()
        .run_until(timeout(Duration::from_secs(5), async {
            let fixture = Fixture::new().await;
            let admission: Rc<RefCell<Option<CancellationToken>>> = Rc::default();
            let (release, gate) = oneshot::channel();
            fixture.runtime.resume.replace(Rc::new({
                let admission = admission.clone();
                let gate = RefCell::new(Some(gate));
                move |request, _| {
                    let gate = gate.take().unwrap();
                    let admission = admission.clone();
                    Box::pin(async move {
                        admission.replace(Some(request.context.admission.signal().clone()));
                        gate.await.unwrap();
                        mark_execution_started(request.context.admission.as_ref()).await
                    })
                }
            }));
            fixture.runtime.abort.replace(Rc::new({
                let admission = admission.clone();
                move |_| {
                    assert!(admission.borrow().as_ref().unwrap().is_cancelled());
                    Box::pin(async { Ok(false) })
                }
            }));
            let caller = Rc::new(CallerAdmission {
                signal: CancellationToken::new(),
                reason: "Later caller cancellation",
            });
            let handle = fixture
                .adapter
                .resume_with_admission(resume(&fixture.source), None, Some(caller.clone()))
                .await
                .unwrap();
            let retired = handle.clone();
            assert!(!admission.borrow().as_ref().unwrap().is_cancelled());
            assert!(!fixture.adapter.abort(handle, None).await.unwrap());
            caller.signal.cancel();
            release.send(()).unwrap();
            tokio::task::yield_now().await;
            let events = fixture.wire_events();
            assert_eq!(events.len(), 1);
            assert_eq!(events[0]["type"], "run-ended");
            assert_eq!(events[0]["outcome"], "failed");
            assert_eq!(events[0]["error"]["message"], "The operation was aborted.");

            let next_admission = Rc::new(RefCell::new(None));
            fixture.runtime.resume.replace(Rc::new({
                let next_admission = next_admission.clone();
                move |request, _| {
                    next_admission.replace(Some(request.context.admission.signal().clone()));
                    Box::pin(async { Ok(()) })
                }
            }));
            let mut next = resume(&fixture.source);
            next.context.run_id = "run-2".into();
            let successor = fixture.adapter.resume(next, None).await.unwrap();
            assert_ne!(retired, successor);
            assert_code(
                fixture.adapter.abort(retired, None).await,
                AgentIntegrationErrorCode::STALE_RESOURCE,
            );
            assert!(!next_admission.borrow().as_ref().unwrap().is_cancelled());
        }))
        .await
        .unwrap();
}

#[tokio::test]
async fn closing_a_binding_joins_an_admitted_resume_without_late_publication() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new().await;
            let directory = tempfile::tempdir().unwrap();
            let journal = directory.path().join("resume-settled");
            let (release, write) = oneshot::channel();
            fixture.runtime.resume.replace(Rc::new({
                let journal = journal.clone();
                let write = RefCell::new(Some(write));
                move |request, publish| {
                    let write = write.take().unwrap();
                    let journal = journal.clone();
                    Box::pin(async move {
                        write.await.unwrap();
                        assert!(request.context.admission.signal().is_cancelled());
                        std::fs::write(journal, b"settled")?;
                        publish(row("late resume"));
                        Ok(())
                    })
                }
            }));
            fixture
                .adapter
                .resume(resume(&fixture.source), None)
                .await
                .unwrap();
            let mut closing = pin!(fixture.close());
            assert!(futures::poll!(&mut closing).is_pending());
            assert!(!journal.exists());

            release.send(()).unwrap();
            closing.await;
            assert_eq!(std::fs::read(journal).unwrap(), b"settled");
            assert!(fixture.wire_events().is_empty());
        })
        .await;
}

#[tokio::test]
async fn publishes_one_terminal_when_resume_reports_failure_and_then_rejects() {
    LocalSet::new()
        .run_until(async {
            for reports in [false, true] {
                let fixture = Fixture::new().await;
                fixture
                    .runtime
                    .resume
                    .replace(Rc::new(move |request, publish| {
                        Box::pin(async move {
                            if reports {
                                publish(AgentRuntimeEvent::RunEnded {
                                    run_id: request.context.run_id,
                                    outcome: ProviderRunOutcome::Failed {
                                        error: Some(AgentRunFailureDetail {
                                            code: "UNAVAILABLE".into(),
                                            message: Some("quota".into()),
                                        }),
                                    },
                                    working_directory: None,
                                });
                            }
                            Err(io::Error::other("resume failed").into())
                        })
                    }));
                fixture
                    .adapter
                    .resume(resume(&fixture.source), None)
                    .await
                    .unwrap();
                let events = fixture.wire_events();
                assert_eq!(events.len(), 1);
                assert_eq!(events[0]["type"], "run-ended");
                assert_eq!(
                    events[0]["error"]["message"],
                    if reports { "quota" } else { "resume failed" }
                );
            }
        })
        .await;
}

#[tokio::test]
async fn run_existing_and_a_replacement_keep_their_exact_publishers() {
    let fixture = Fixture::new().await;
    let publisher: Rc<RefCell<Option<AgentRuntimePublisher>>> = Rc::default();
    let result = fixture
        .adapter
        .run_existing(
            resume(&fixture.source),
            {
                let publisher = publisher.clone();
                move |_, publish| async move {
                    publisher.replace(Some(publish.clone()));
                    publish(row("compacted"));
                    Ok("done")
                }
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(result.1, "done");
    assert_eq!(
        fixture.events.borrow()[0].binding,
        fixture.source.context.producer_binding
    );
    assert_eq!(
        fixture.wire_events()[0]["rows"][0]["message"]["content"],
        "compacted"
    );
    fixture.close().await;
    fixture
        .adapter
        .start(fixture.replacement().await, None)
        .await
        .unwrap();
    let count = fixture.events.borrow().len();
    publisher.borrow().as_ref().unwrap()(row("from the replaced generation"));
    assert_eq!(fixture.events.borrow().len(), count);
    assert_eq!(
        fixture.logger.warnings()[0].0,
        "Dropped a provider event for an unavailable transcript sink"
    );
}

#[tokio::test]
async fn existing_operation_admission_keeps_a_late_caller_cancellation_reason() {
    let fixture = Fixture::new().await;
    let caller = Rc::new(CallerAdmission {
        signal: CancellationToken::new(),
        reason: "Synthetic compaction cancellation",
    });
    let error = fixture
        .adapter
        .run_existing_with_admission(
            resume(&fixture.source),
            {
                let caller = caller.clone();
                move |request, _| async move {
                    caller.signal.cancel();
                    mark_execution_started(request.context.admission.as_ref()).await
                }
            },
            None,
            Some(caller),
        )
        .await
        .unwrap_err();
    assert_eq!(error.to_string(), "Synthetic compaction cancellation");
    assert!(fixture.events.borrow().is_empty());
}

struct SteeringRuntime {
    admitted: Rc<Cell<usize>>,
    fence: RefCell<Option<Box<dyn FnOnce()>>>,
}

#[async_trait(?Send)]
impl RuntimeSteering for SteeringRuntime {
    fn capture_target(&self, agent_session_id: &str) -> Option<RuntimeSteerTarget> {
        (agent_session_id == "session-1")
            .then(|| Rc::new(agent_session_id.to_owned()) as RuntimeSteerTarget)
    }

    async fn steer(&self, request: RuntimeSteerRequest) -> ExecutorResult<AgentSteerResult> {
        if let Some(fence) = self.fence.take() {
            fence();
        }
        (request.prepare_delivery)().await?;
        assert_eq!(
            request.target.unwrap().downcast_ref::<String>().unwrap(),
            "session-1"
        );
        self.admitted.update(|n| n + 1);
        Ok(AgentSteerResult::Accepted)
    }
}

#[tokio::test(start_paused = true)]
async fn steering_consumes_a_target_and_fences_delivery_and_expiry() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new().await;
            let publisher: Rc<RefCell<Option<AgentRuntimePublisher>>> = Rc::default();
            fixture.runtime.start.replace(Rc::new({
                let publisher = publisher.clone();
                move |_, publish| {
                    publisher.replace(Some(publish));
                    Box::pin(async { Ok(session("session-1")) })
                }
            }));
            fixture.start().await.unwrap();
            let runtime = Rc::new(SteeringRuntime {
                admitted: Rc::new(Cell::new(0)),
                fence: RefCell::default(),
            });
            let steering =
                create_agent_steering(fixture.adapter.clone(), runtime.clone(), new_ids());
            let capture = AgentSteerTargetRequest {
                chat_id: "chat-1".into(),
                agent_session_id: "session-1".into(),
                native_session: None,
                producer_binding: fixture.source.context.producer_binding.clone(),
                expected_run_id: "run-1".into(),
            };
            let mut request = AgentSteerRequest {
                question_reply: None,
                chat_id: "chat-1".into(),
                project_path: "/project".into(),
                agent_session_id: "session-1".into(),
                native_session: None,
                target: None,
                input: "input".into(),
                client_message_id: "message".into(),
            };
            assert!(matches!(
                steering.steer(request.clone(), None).await.unwrap(),
                AgentSteerResult::Rejected { .. }
            ));
            request.target = steering
                .capture_target(capture.clone(), None)
                .await
                .unwrap();
            assert_eq!(
                steering.steer(request.clone(), None).await.unwrap(),
                AgentSteerResult::Accepted
            );
            assert_code(
                steering.steer(request.clone(), None).await,
                AgentIntegrationErrorCode::STALE_RESOURCE,
            );

            request.target = steering
                .capture_target(capture.clone(), None)
                .await
                .unwrap();
            tokio::time::sleep(Duration::from_secs(31)).await;
            assert_code(
                steering.steer(request.clone(), None).await,
                AgentIntegrationErrorCode::STALE_RESOURCE,
            );
            request.target = steering
                .capture_target(capture.clone(), None)
                .await
                .unwrap();
            runtime.fence.replace(Some(Box::new(move || {
                publisher.borrow().as_ref().unwrap()(ended("run-1"))
            })));
            assert_code(
                steering.steer(request, None).await,
                AgentIntegrationErrorCode::STALE_RESOURCE,
            );
            assert_eq!(runtime.admitted.get(), 1);
            assert!(
                steering
                    .capture_target(capture, None)
                    .await
                    .unwrap()
                    .is_none()
            );
        })
        .await;
}

#[tokio::test]
async fn refuses_a_binding_without_a_chat_with_a_native_error() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new().await;
            let error = fixture
                .adapter
                .bind(
                    AgentProducerBindRequest {
                        chat_id: String::new(),
                        binding: fixture.source.context.producer_binding.clone(),
                    },
                    None,
                )
                .await
                .unwrap_err();
            assert_eq!(error.to_string(), "Producer chat ID is required");
            assert_eq!(
                garcon_interface::diagnostics::error_metadata(error.as_ref()).name,
                "Error"
            );
        })
        .await;
}

#[tokio::test]
async fn abort_can_publish_completion_before_returning() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new().await;
            let publish = start_publishing(&fixture, fixture.source.clone()).await;
            let operation = fixture.adapter.state.active.borrow()["chat-1"].clone();
            let handle = operation.handle.clone();
            fixture.runtime.abort.replace(Rc::new({
                let operation = operation.clone();
                move |session| {
                    assert_eq!(session, "chat-1");
                    assert!(operation.signal.is_cancelled());
                    assert!(operation.state.borrow().cancelled_locally);
                    assert!(!operation.ended());
                    publish(ended("run-1"));
                    assert!(operation.ended());
                    Box::pin(async { Ok(true) })
                }
            }));
            assert!(fixture.adapter.abort(handle, None).await.unwrap());
            assert!(operation.retired.is_cancelled());
            assert!(fixture.adapter.state.active.borrow().is_empty());
            assert_eq!(fixture.wire_events().last().unwrap()["type"], "run-ended");
        })
        .await;
}

#[tokio::test]
async fn close_claims_each_session_once_and_never_reclaims_a_finished_run() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new().await;
            let publish = start_publishing(&fixture, fixture.source.clone()).await;
            let owner = &fixture.adapter.state;
            let operation = owner.active.borrow()["chat-1"].clone();
            assert_eq!(
                owner.claim_closed_abort(&operation).as_deref(),
                Some("chat-1")
            );
            assert_eq!(owner.claim_closed_abort(&operation), None);
            publish(AgentRuntimeEvent::Session {
                session: session("late"),
            });
            assert_eq!(
                owner.claim_closed_abort(&operation).as_deref(),
                Some("late")
            );
            publish(ended("run-1"));
            assert_eq!(owner.claim_closed_abort(&operation), None);
        })
        .await;
}
