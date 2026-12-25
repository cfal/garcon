use std::{cell::Cell, collections::VecDeque};

use async_trait::async_trait;
use futures::{StreamExt, stream};
use garcon_contract::chat_modes::PermissionMode;
use garcon_interface::execution::AgentExecutionAdmission;
use garcon_js::clock::ManualClock;
use tokio::{sync::mpsc, task::LocalSet};
use tokio_util::sync::CancellationToken;

use super::{
    super::{
        global_event_listener::ConfirmEventDeliveryInput,
        instance_lifecycle::{OpenCodeServer, OpenCodeServerTermination},
        runtime_types::{OpenCodeExecutionRequest, OpenCodeResumeRequest, OpenCodeStartRequest},
        sdk_client::{OpenCodeEnvelopes, OpenCodeSdkClient},
        sse_events::{SseEvent, stream_global_events},
    },
    *,
};

mod abort;
mod fork;
mod forking;
mod idle_retirement;
mod models;
mod native_activity;
mod operation_routing;
mod panic_containment;
mod server_death;
mod session_activation;
mod steering;
mod turn_permissions;

type Reply = (ExecutorResult<OpenCodeSdkResult>, oneshot::Sender<()>);
type Call = (OpenCodeRequest, Map<String, Value>);
type RequestObserver = Rc<dyn Fn(OpenCodeRequest)>;

enum Answer {
    Failure(OpenCodeSdkResult),
    Reject(String),
    Held(oneshot::Receiver<Reply>),
}

async fn receive_reply(reply: oneshot::Receiver<Reply>) -> ExecutorResult<OpenCodeSdkResult> {
    let (result, consumed) = reply.await?;
    let _ = consumed.send(());
    result
}

struct ObservedRequest {
    operation: OpenCodeRequest,
    parameters: Map<String, Value>,
    signal: AbortSignal,
    reply: oneshot::Sender<ExecutorResult<OpenCodeSdkResult>>,
}

impl ObservedRequest {
    fn settle(self, result: ExecutorResult<OpenCodeSdkResult>) {
        assert!(
            self.reply.send(result).is_ok(),
            "provider request was dropped"
        );
    }

    fn success(self, data: Value) {
        self.settle(Ok(OpenCodeSdkResult::success(data, 200)));
    }
}

struct Client {
    requests: mpsc::UnboundedSender<OpenCodeRequest>,
    permission_reply: bool,
    config_providers: Cell<bool>,
    create: RefCell<Option<oneshot::Receiver<Value>>>,
    prompt: RefCell<Option<Value>>,
    prompt_parameters: RefCell<Option<Map<String, Value>>>,
    prompt_reply: Cell<Option<oneshot::Receiver<Reply>>>,
    abort_reply: Cell<Option<oneshot::Receiver<Reply>>>,
    summarize_reply: Cell<Option<oneshot::Receiver<Reply>>>,
    events: Cell<Option<mpsc::UnboundedReceiver<Value>>>,
    update_sdk: Cell<Option<OpenCodeSdkClient>>,
    event_sdk: Cell<Option<OpenCodeSdkClient>>,
    event_stream: Cell<Option<OpenCodeEnvelopes>>,
    subscriptions: RefCell<Vec<AbortSignal>>,
    next_subscription: Cell<Option<oneshot::Sender<()>>>,
    scripted: RefCell<Option<mpsc::UnboundedSender<ObservedRequest>>>,
    calls: RefCell<Vec<Call>>,
    answers: RefCell<VecDeque<(OpenCodeRequest, Answer)>>,
    sessions: RefCell<VecDeque<Value>>,
    prompt_async_reply: Cell<Option<oneshot::Receiver<Reply>>>,
    on_request: RefCell<Option<RequestObserver>>,
}

#[async_trait(?Send)]
impl OpenCodeClient for Client {
    async fn request(
        &self,
        operation: OpenCodeRequest,
        parameters: Map<String, Value>,
        signal: &AbortSignal,
    ) -> ExecutorResult<OpenCodeSdkResult> {
        let scripted = self.scripted.borrow().clone();
        if let Some(scripted) = scripted {
            let (reply, receive) = oneshot::channel();
            assert!(
                scripted
                    .send(ObservedRequest {
                        operation,
                        parameters,
                        signal: signal.clone(),
                        reply,
                    })
                    .is_ok(),
                "provider request observer closed"
            );
            return receive.await?;
        }
        self.calls
            .borrow_mut()
            .push((operation, parameters.clone()));
        if let Some(on_request) = self.on_request.borrow().clone() {
            on_request(operation);
        }
        if !matches!(
            operation,
            OpenCodeRequest::SessionGet
                | OpenCodeRequest::ConfigGet
                | OpenCodeRequest::AgentList
                | OpenCodeRequest::SessionUpdate
        ) {
            let _ = self.requests.send(operation);
        }
        if operation == OpenCodeRequest::SessionUpdate
            && let Some(sdk) = self.update_sdk.take()
        {
            return sdk.request(operation, parameters, signal).await;
        }
        if operation == OpenCodeRequest::SessionPrompt {
            self.prompt_parameters.replace(Some(parameters.clone()));
        }
        let pending = match operation {
            OpenCodeRequest::SessionPrompt => self.prompt_reply.take(),
            OpenCodeRequest::SessionPromptAsync => self.prompt_async_reply.take(),
            OpenCodeRequest::SessionAbort => self.abort_reply.take(),
            OpenCodeRequest::SessionSummarize => self.summarize_reply.take(),
            _ => None,
        };
        if let Some(reply) = pending {
            return receive_reply(reply).await;
        }
        let answer = {
            let mut answers = self.answers.borrow_mut();
            answers
                .iter()
                .position(|(called, _)| *called == operation)
                .and_then(|index| answers.remove(index))
                .map(|(_, answer)| answer)
        };
        if let Some(answer) = answer {
            return match answer {
                Answer::Failure(result) => Ok(result),
                Answer::Reject(message) => Err(error("Error", &message)),
                Answer::Held(reply) => receive_reply(reply).await,
            };
        }
        if operation == OpenCodeRequest::SessionPrompt {
            if let Some(response) = self.prompt.take() {
                return Ok(OpenCodeSdkResult::success(response, 200));
            }
            signal.token().cancelled().await;
            return Err(signal.abort_reason().into());
        }
        if operation == OpenCodeRequest::SessionCreate
            && let Some(receive) = self.create.take()
        {
            return Ok(OpenCodeSdkResult::success(receive.await?, 200));
        }
        if operation == OpenCodeRequest::SessionCreate
            && let Some(id) = self.sessions.borrow_mut().pop_front()
        {
            return Ok(OpenCodeSdkResult::success(
                json!({"id": id,"permission":parameters["permission"]}),
                200,
            ));
        }
        Ok(OpenCodeSdkResult::success(
            match operation {
                OpenCodeRequest::SessionGet => {
                    json!({"id":parameters["sessionID"], "permission":[]})
                }
                OpenCodeRequest::SessionUpdate => {
                    json!({"id":parameters["sessionID"], "permission":parameters["permission"]})
                }
                OpenCodeRequest::ConfigGet => json!({}),
                OpenCodeRequest::AgentList => test_agents(),
                OpenCodeRequest::SessionCreate => {
                    json!({"id": "new-session","permission":parameters["permission"]})
                }
                OpenCodeRequest::PermissionReply
                | OpenCodeRequest::QuestionReply
                | OpenCodeRequest::QuestionReject => json!({}),
                _ => json!(true),
            },
            200,
        ))
    }

    async fn global_events(&self, signal: &AbortSignal) -> ExecutorResult<OpenCodeEnvelopes> {
        self.subscriptions.borrow_mut().push(signal.clone());
        if let Some(subscribed) = self.next_subscription.take() {
            let _ = subscribed.send(());
        }
        if let Some(client) = self.event_sdk.take() {
            return client.global_events(signal).await;
        }
        if let Some(stream) = self.event_stream.take() {
            return Ok(stream);
        }
        if let Some(events) = self.events.take() {
            return Ok(stream::unfold(events, |mut events| async move {
                events.recv().await.map(|envelope| (Ok(envelope), events))
            })
            .boxed_local());
        }
        Ok(stream::iter([Ok(
            json!({"payload":{"type":"server.connected","properties":{}}}),
        )])
        .chain(stream::pending())
        .boxed_local())
    }

    fn supports_config_providers(&self) -> bool {
        self.config_providers.get()
    }
    fn supports_move_session(&self) -> bool {
        false
    }
    fn supports_permission_reply(&self) -> bool {
        self.permission_reply
    }
}

impl Client {
    fn answer(&self, operation: OpenCodeRequest, answer: Answer) {
        self.answers.borrow_mut().push_back((operation, answer));
    }
}

struct InstanceFixture {
    instance: Rc<OpenCodeInstance>,
    client: Rc<Client>,
    terminate: oneshot::Sender<()>,
    observed: oneshot::Receiver<()>,
    exited: Rc<Cell<bool>>,
    closed: Rc<Cell<u32>>,
    requests: mpsc::UnboundedReceiver<OpenCodeRequest>,
    termination: Rc<RefCell<OpenCodeServerTermination>>,
}

impl InstanceFixture {
    fn new(permission_reply: bool) -> Self {
        let (requests, receive_requests) = mpsc::unbounded_channel();
        let client = Rc::new(Client {
            requests,
            permission_reply,
            config_providers: Cell::new(false),
            create: RefCell::new(None),
            prompt: RefCell::new(None),
            prompt_parameters: RefCell::new(None),
            prompt_reply: Cell::new(None),
            abort_reply: Cell::new(None),
            summarize_reply: Cell::new(None),
            events: Cell::new(None),
            update_sdk: Cell::new(None),
            event_sdk: Cell::new(None),
            event_stream: Cell::new(None),
            subscriptions: RefCell::new(Vec::new()),
            next_subscription: Cell::new(None),
            scripted: RefCell::new(None),
            calls: RefCell::default(),
            answers: RefCell::default(),
            sessions: RefCell::default(),
            prompt_async_reply: Cell::new(None),
            on_request: RefCell::new(None),
        });
        let (terminate, receive) = oneshot::channel();
        let (observed, wait_observed) = oneshot::channel();
        let exited = Rc::new(Cell::new(false));
        let closed = Rc::new(Cell::new(0));
        let outcome = Rc::new(RefCell::new(OpenCodeServerTermination::Exit {
            code: Some(17),
            signal: None,
        }));
        let termination = {
            let exited = exited.clone();
            let outcome = outcome.clone();
            async move {
                let _ = receive.await;
                exited.set(true);
                let _ = observed.send(());
                outcome.borrow().clone()
            }
            .boxed_local()
            .shared()
        };
        let server = OpenCodeServer {
            close: Some(Rc::new({
                let closed = closed.clone();
                move || {
                    closed.set(closed.get() + 1);
                    Ok(())
                }
            })),
            termination: Some(termination),
            exit_observed: Some(Rc::new({
                let exited = exited.clone();
                move || exited.get()
            })),
        };
        let instance = Rc::new(OpenCodeInstance {
            applied_proxy: Default::default(),
            client: client.clone(),
            base_url: None,
            server: Some(server),
            close: None,
        });
        Self {
            instance,
            client,
            terminate,
            observed: wait_observed,
            exited,
            closed,
            requests: receive_requests,
            termination: outcome,
        }
    }

    async fn exit(self, runtime: &OpenCodeRuntime) -> mpsc::UnboundedReceiver<OpenCodeRequest> {
        self.terminate.send(()).unwrap();
        self.observed.await.unwrap();
        runtime
            .endpoint
            .run_transition(|| async { Ok(()) })
            .await
            .unwrap();
        self.requests
    }
}

fn test_agents() -> Value {
    json!([{"name":"build","mode":"primary","permission":[{"permission":"*","pattern":"*","action":"allow"}]}])
}

struct ScriptedEndpoint {
    instance: InstanceFixture,
    requests: mpsc::UnboundedReceiver<ObservedRequest>,
}

impl ScriptedEndpoint {
    fn new() -> Self {
        let instance = InstanceFixture::new(true);
        let (scripted, requests) = mpsc::unbounded_channel();
        instance.client.scripted.replace(Some(scripted));
        Self { instance, requests }
    }

    async fn resumed_prompt(&mut self) -> ObservedRequest {
        let get = self.request(OpenCodeRequest::SessionGet).await;
        let id = get.parameters["sessionID"].clone();
        get.success(json!({"id":id, "permission":[]}));
        self.request(OpenCodeRequest::ConfigGet)
            .await
            .success(json!({}));
        self.request(OpenCodeRequest::AgentList)
            .await
            .success(test_agents());
        let update = self.request(OpenCodeRequest::SessionUpdate).await;
        let session_id = update.parameters["sessionID"].clone();
        let rules = update.parameters["permission"].clone();
        update.success(json!({"id":session_id, "permission":rules}));
        let prompt = self.request(OpenCodeRequest::SessionPrompt).await;
        assert_eq!(prompt.parameters["sessionID"], session_id);
        prompt
    }

    async fn request(&mut self, operation: OpenCodeRequest) -> ObservedRequest {
        let request = tokio::time::timeout(std::time::Duration::from_secs(2), self.requests.recv())
            .await
            .expect("provider request not dispatched")
            .unwrap();
        assert_eq!(request.operation, operation);
        request
    }

    async fn exit(self, runtime: &OpenCodeRuntime) -> mpsc::UnboundedReceiver<ObservedRequest> {
        self.instance.exit(runtime).await;
        self.requests
    }
}

fn runtime(fixtures: &[&InstanceFixture]) -> Rc<OpenCodeRuntime> {
    runtime_with_options(fixtures, OpenCodeRuntimeOptions::default())
}

fn runtime_with_clock(
    fixtures: &[&InstanceFixture],
    clock: Rc<ManualClock>,
) -> Rc<OpenCodeRuntime> {
    runtime_with_options(
        fixtures,
        OpenCodeRuntimeOptions {
            clock: Some(clock),
            ..Default::default()
        },
    )
}

fn runtime_with_options(
    fixtures: &[&InstanceFixture],
    options: OpenCodeRuntimeOptions,
) -> Rc<OpenCodeRuntime> {
    let instances = RefCell::new(
        fixtures
            .iter()
            .rev()
            .map(|fixture| fixture.instance.clone())
            .collect::<Vec<_>>(),
    );
    OpenCodeRuntime::new(OpenCodeRuntimeOptions {
        clock: options
            .clock
            .or_else(|| Some(Rc::new(ManualClock::new(1000)))),
        request_timeout: options.request_timeout.or(Some(Duration::from_secs(1))),
        startup_timeout: Some(Duration::from_secs(1)),
        unavailable_retry: Some(Duration::from_secs(1)),
        sse_heartbeat_timeout: options
            .sse_heartbeat_timeout
            .or(Some(Duration::from_secs(1))),
        sse_retry_delay: Some(Duration::from_millis(100)),
        create_instance: Some(Rc::new(move |launch| {
            let instance = instances.borrow_mut().pop();
            if let Some(instance) = &instance {
                assert_eq!(launch.proxy, instance.applied_proxy);
            }
            async move { instance.ok_or_else(|| error("Error", "unexpected spawn")) }.boxed_local()
        })),
        ..options
    })
}

#[tokio::test]
async fn registers_confirmation_before_reading_the_buffered_delivery_event() {
    let endpoint = InstanceFixture::new(true);
    let runtime = runtime_with_options(
        &[&endpoint],
        OpenCodeRuntimeOptions {
            new_id: Some(Rc::new(|| "buffered".to_owned())),
            ..Default::default()
        },
    );
    let (send, receive) = mpsc::unbounded_channel();
    send.send(json!({"payload": {"type": "server.connected"}}))
        .unwrap();
    send.send(json!({"payload": {"type": "tui.toast.show", "properties": {
        "message": "garcon-event-stream-readiness-buffered"
    }}}))
    .unwrap();
    endpoint.client.events.set(Some(receive));

    let (deliver, receive) = oneshot::channel::<SseEvent>();
    let receive = Rc::new(Cell::new(Some(receive)));
    let confirmation = Rc::new(Cell::new(None));
    let signal = AbortSignal::new();
    let mut events = stream_global_events(endpoint.client.as_ref(), &signal, {
        let confirmation = confirmation.clone();
        let client = endpoint.client.clone();
        let receive = receive.clone();
        let signal = signal.clone();
        move || {
            confirmation.set(Some(runtime.clone().confirm_event_delivery(
                ConfirmEventDeliveryInput {
                    client: client.clone(),
                    directory: None,
                    signal: signal.clone(),
                    wait_for_event: Rc::new({
                        let receive = receive.clone();
                        move |matches, _| {
                            let receive = receive.take().expect("registered once");
                            async move {
                                let event = receive.await?;
                                assert!(matches(&event), "unexpected readiness echo");
                                Ok(event)
                            }
                            .boxed_local()
                        }
                    }),
                },
            )));
        }
    })
    .await
    .unwrap();
    let event = events
        .next()
        .now_or_never()
        .expect("no scheduling hop")
        .unwrap()
        .unwrap();
    assert!(
        receive.take().is_none(),
        "waiter was not registered synchronously"
    );
    deliver.send(event).unwrap();
    confirmation.take().expect("confirmation").await.unwrap();
    assert!(endpoint.client.calls.borrow().is_empty());
}

fn request(publish: impl Fn(AgentRuntimeEvent) + 'static) -> OpenCodeStartRequest {
    OpenCodeStartRequest {
        command: "hello".to_owned(),
        images: vec![],
        on_session_activated: None,
        execution: OpenCodeExecutionRequest {
            chat_id: "chat".to_owned(),
            project_path: "/project".to_owned(),
            model: None,
            permission_mode: PermissionMode::Default,
            thinking_mode: None,
            execution_admission: None,
            operation: AgentRuntimeOperation {
                run_id: "run".to_owned(),
                publish: Rc::new(publish),
            },
        },
    }
}

struct Admission {
    signal: CancellationToken,
    entered: RefCell<Option<oneshot::Sender<()>>>,
    resume: RefCell<Option<oneshot::Receiver<()>>>,
}

#[async_trait(?Send)]
impl AgentExecutionAdmission for Admission {
    fn signal(&self) -> &CancellationToken {
        &self.signal
    }

    async fn mark_started(&self) -> ExecutorResult<()> {
        self.entered.take().unwrap().send(()).unwrap();
        let resume = self.resume.take().unwrap();
        resume.await?;
        Ok(())
    }
}

#[tokio::test(start_paused = true)]
async fn rejects_a_start_whose_execution_admission_crosses_the_retirement_without_activating() {
    LocalSet::new()
        .run_until(async {
            let mut first = InstanceFixture::new(true);
            let mut replacement = InstanceFixture::new(true);
            let runtime = runtime(&[&first, &replacement]);
            let failures = Rc::new(RefCell::new(Vec::new()));
            let resume = OpenCodeResumeRequest {
                agent_session_id: "running".to_owned(),
                start: request({
                    let failures = failures.clone();
                    move |event| {
                        if let AgentRuntimeEvent::RunEnded {
                            outcome: ProviderRunOutcome::Failed { error: Some(error) },
                            ..
                        } = event
                        {
                            failures.borrow_mut().push(error.message);
                        }
                    }
                }),
            };
            let waiting_turn = spawn_local({
                let runtime = runtime.clone();
                async move { runtime.run_turn(resume).await }
            });
            assert_eq!(
                first.requests.recv().await,
                Some(OpenCodeRequest::SessionPrompt)
            );
            let (entered, wait_entered) = oneshot::channel();
            let (release, wait_release) = oneshot::channel();
            let activations = Rc::new(Cell::new(0));
            let start_events = abort::Published::default();
            let mut start = start_events.start("starting");
            start.execution.execution_admission = Some(Rc::new(Admission {
                signal: CancellationToken::new(),
                entered: RefCell::new(Some(entered)),
                resume: RefCell::new(Some(wait_release)),
            }));
            start.on_session_activated = Some(Rc::new({
                let activations = activations.clone();
                move |_| activations.set(activations.get() + 1)
            }));
            let admission = spawn_local({
                let runtime = runtime.clone();
                async move { runtime.start_session(start).await }
            });
            wait_entered.await.unwrap();
            assert_eq!(
                first.requests.recv().await,
                Some(OpenCodeRequest::SessionCreate)
            );
            assert!(runtime.mark_temporarily_unavailable(
                "request timed out".to_owned(),
                Some(runtime.generation())
            ));
            let mut retired_requests = first.exit(&runtime).await;
            assert!(!runtime.is_temporarily_unavailable());
            assert!(runtime.get_client_if_initialized().is_none());
            assert!(!runtime.is_running("running"));
            assert!(
                !runtime
                    .session("running")
                    .unwrap()
                    .borrow()
                    .provider_work_requires_quiescence
            );
            let message = "OpenCode server process terminated unexpectedly (code 17)";
            assert_eq!(
                waiting_turn.await.unwrap().unwrap_err().to_string(),
                message
            );
            assert_eq!(*failures.borrow(), vec![Some(message.to_owned())]);

            release.send(()).unwrap();
            assert_eq!(
                admission.await.unwrap().unwrap_err().to_string(),
                "OpenCode server process was retired while the request was in flight"
            );
            assert_eq!(activations.get(), 0);
            start_events.assert_terminal("starting", Some(message));
            assert!(runtime.session("new-session").is_none());
            assert!(retired_requests.try_recv().is_err());

            assert!(Rc::ptr_eq(
                &runtime.get_client().await.unwrap(),
                &replacement.instance.client
            ));
            assert_eq!(
                replacement.requests.recv().await,
                Some(OpenCodeRequest::SessionDelete)
            );
            assert_eq!(*failures.borrow(), vec![Some(message.to_owned())]);
            runtime.shutdown().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn preserves_an_armed_cooldown_when_a_deliberate_close_kills_a_live_process() {
    LocalSet::new()
        .run_until(async {
            let first = InstanceFixture::new(true);
            let closed = first.closed.clone();
            let runtime = runtime(&[&first]);
            runtime.get_client().await.unwrap();
            assert!(runtime.mark_temporarily_unavailable("request timed out".to_owned(), None));
            assert_eq!(closed.get(), 1);
            first.exit(&runtime).await;
            assert!(runtime.is_temporarily_unavailable());
            assert_eq!(runtime.unavailable_reason(), "request timed out");
            assert!(runtime.get_client().await.is_err());
            runtime.shutdown().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn rejects_an_admission_whose_session_create_resolves_after_the_instance_died() {
    LocalSet::new()
        .run_until(async {
            let mut first = InstanceFixture::new(true);
            let mut replacement = InstanceFixture::new(true);
            let runtime = runtime(&[&first, &replacement]);
            let (created, wait_created) = oneshot::channel();
            first.client.create.replace(Some(wait_created));
            let publications = Rc::new(Cell::new(0));
            let start = request({
                let publications = publications.clone();
                move |_| publications.set(publications.get() + 1)
            });
            let admission = spawn_local({
                let runtime = runtime.clone();
                async move { runtime.start_session(start).await }
            });
            assert_eq!(
                first.requests.recv().await,
                Some(OpenCodeRequest::SessionCreate)
            );
            let mut retired_requests = first.exit(&runtime).await;
            created.send(json!({"id": "late-session"})).unwrap();
            assert_eq!(
                admission.await.unwrap().unwrap_err().to_string(),
                "OpenCode server process was retired while the request was in flight",
            );
            assert_eq!(publications.get(), 0);
            assert!(runtime.session("late-session").is_none());
            assert!(runtime.get_client_if_initialized().is_none());
            assert!(retired_requests.try_recv().is_err());
            runtime.get_client().await.unwrap();
            assert_eq!(
                replacement.requests.recv().await,
                Some(OpenCodeRequest::SessionDelete)
            );
            runtime.shutdown().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn prompt_response_publishes_rows_before_its_terminal_and_retires_its_route() {
    LocalSet::new().run_until(async {
        let first = InstanceFixture::new(true);
        let runtime = runtime(&[&first]);
        first.client.prompt.replace(Some(json!({
            "info": {"id": "reply", "parentID": "input", "role": "assistant", "finish": "stop", "time": {"completed": 1000}},
            "parts": [{"id": "text", "messageID": "reply", "type": "text", "text": "answer"}],
        })));
        let output = Rc::new(RefCell::new(Vec::new()));
        let resume = OpenCodeResumeRequest { agent_session_id: "existing".to_owned(), start: request({
            let output = output.clone();
            move |event| output.borrow_mut().push(event)
        }) };
        runtime.run_turn(resume).await.unwrap();
        let events = output.take();
        assert!(matches!(events.as_slice(), [
            AgentRuntimeEvent::Rows { rows },
            AgentRuntimeEvent::RunEnded { outcome: ProviderRunOutcome::Finished { final_response: Some(AgentFinalResponse::Text { text }) }, .. }
        ] if rows.len() == 1 && text == "answer"));
        assert!(runtime.routes.idle());
        assert!(!runtime.is_running("existing"));
        runtime.shutdown().await;
    }).await;
}

#[tokio::test(start_paused = true)]
async fn a_refused_immediate_deletion_is_retained_after_the_cleanup_yields() {
    LocalSet::new()
        .run_until(async {
            let instance = InstanceFixture::new(true);
            instance.client.answer(
                OpenCodeRequest::SessionDelete,
                Answer::Reject("delete refused".to_owned()),
            );
            let runtime = runtime(&[&instance]);
            runtime.get_client().await.unwrap();
            let mut deletion = Box::pin(runtime.discard_session("gone", None));

            assert!(futures::poll!(&mut deletion).is_pending());
            assert_eq!(
                abort::called(&[&instance.client], OpenCodeRequest::SessionDelete),
                1
            );
            assert!(
                runtime.state.borrow().pending_session_deletions.is_empty(),
                "retention follows the request await"
            );

            deletion.await;
            assert!(
                runtime
                    .state
                    .borrow()
                    .pending_session_deletions
                    .contains_key("gone")
            );
            runtime.shutdown().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn fences_a_one_shot_query_whose_session_creation_crosses_the_death() {
    LocalSet::new()
        .run_until(async {
            let mut first = InstanceFixture::new(true);
            let mut replacement = InstanceFixture::new(true);
            let runtime = runtime(&[&first, &replacement]);
            let (created, wait_created) = oneshot::channel();
            first.client.create.replace(Some(wait_created));
            let query = spawn_local({
                let runtime = runtime.clone();
                async move {
                    runtime
                        .run_single_query(super::single_query::OpenCodeSingleQueryRequest {
                            prompt: "hello".to_owned(),
                            project_path: "/query".to_owned(),
                            model: String::new(),
                            permission_mode: "default".to_owned(),
                            thinking_mode: garcon_contract::chat_modes::ThinkingMode::None,
                            timeout_ms: None,
                            signal: AbortSignal::new(),
                        })
                        .await
                }
            });
            assert_eq!(
                first.requests.recv().await,
                Some(OpenCodeRequest::SessionCreate)
            );
            let mut retired = first.exit(&runtime).await;
            created.send(json!({"id": "one-shot-session"})).unwrap();
            assert_eq!(
                query.await.unwrap().unwrap_err().to_string(),
                "OpenCode server process was retired while the request was in flight"
            );
            assert!(retired.try_recv().is_err());
            runtime.get_client().await.unwrap();
            assert_eq!(
                replacement.requests.recv().await,
                Some(OpenCodeRequest::SessionDelete)
            );
            runtime.shutdown().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn one_shot_disables_tools_resolves_effort_and_deletes_its_session() {
    use garcon_contract::chat_modes::ThinkingMode;

    LocalSet::new()
        .run_until(async {
            let mut instance = InstanceFixture::new(true);
            let runtime = runtime(&[&instance]);
            for (mode, variant) in [
                (ThinkingMode::None, None),
                (ThinkingMode::Xhigh, Some("xhigh")),
            ] {
                instance.client.prompt.replace(Some(json!({"parts": [
                    {"type":"reasoning","text":"not a reply"},
                    {"type":"text","text":" hello "},
                    {"type":"text","text":"world"},
                ]})));
                let output = runtime
                    .run_single_query(super::single_query::OpenCodeSingleQueryRequest {
                        prompt: "query".to_owned(),
                        project_path: "/query".to_owned(),
                        model: "provider/model".to_owned(),
                        permission_mode: "default".to_owned(),
                        thinking_mode: mode,
                        timeout_ms: None,
                        signal: AbortSignal::new(),
                    })
                    .await
                    .unwrap();
                assert_eq!(output, "hello\nworld");
                let params = instance.client.prompt_parameters.take().unwrap();
                assert_eq!(params.get("variant").and_then(Value::as_str), variant);
                assert_eq!(params["tools"], json!({"*":false}));
                assert_eq!(
                    params["model"],
                    json!({"providerID":"provider","modelID":"model"})
                );
                assert_eq!(params["directory"], "/query");
                let mut expected = vec![OpenCodeRequest::SessionCreate];
                if mode != ThinkingMode::None {
                    expected.push(OpenCodeRequest::ProviderList);
                }
                expected.extend([
                    OpenCodeRequest::SessionPrompt,
                    OpenCodeRequest::SessionDelete,
                ]);
                for operation in expected {
                    assert_eq!(instance.requests.try_recv(), Ok(operation));
                }
            }
            runtime.shutdown().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn one_shot_timeout_keeps_native_session_cleanup_alive() {
    use std::{path::Path, time::Duration};

    use garcon_contract::{agent_integration::AgentSettingsEnvelope, chat_modes::ThinkingMode};
    use garcon_interface::{
        errors::{AgentIntegrationError, AgentIntegrationErrorCode},
        services::AgentSingleQueryRequest,
    };

    LocalSet::new()
        .run_until(async {
            let mut first = InstanceFixture::new(true);
            let runtime = runtime(&[&first]);
            let timed_out = spawn_local({
                let runtime = runtime.clone();
                async move {
                    runtime
                        .run_isolated_query(AgentSingleQueryRequest {
                            prompt: "hello".to_owned(),
                            model: String::new(),
                            thinking_mode: ThinkingMode::None,
                            timeout_ms: Some(garcon_js::Number(1000.0)),
                            settings: AgentSettingsEnvelope {
                                owner_id: "opencode".to_owned(),
                                schema_version: 1,
                                values: json!({}).into(),
                            },
                            endpoint: None,
                            signal: Default::default(),
                        })
                        .await
                }
            });
            assert_eq!(
                first.requests.recv().await,
                Some(OpenCodeRequest::SessionCreate)
            );
            assert_eq!(
                first.requests.recv().await,
                Some(OpenCodeRequest::SessionPrompt)
            );
            let parameters = first.client.prompt_parameters.take().unwrap();
            let directory = Path::new(parameters["directory"].as_str().unwrap());
            assert!(directory.is_dir());
            tokio::time::advance(Duration::from_secs(1)).await;
            let failure = timed_out
                .await
                .unwrap()
                .unwrap_err()
                .downcast::<AgentIntegrationError>()
                .unwrap();
            assert_eq!(failure.code, AgentIntegrationErrorCode::TIMEOUT);
            assert_eq!(failure.message, "Single query timed out after 1000ms.");
            assert!(!directory.exists());
            assert_eq!(
                tokio::time::timeout(Duration::from_secs(1), first.requests.recv())
                    .await
                    .unwrap(),
                Some(OpenCodeRequest::SessionDelete),
            );
            runtime.shutdown().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn a_cooldown_deadline_at_the_end_of_time_survives_a_clock_set_before_the_epoch() {
    LocalSet::new()
        .run_until(async {
            let clock = Rc::new(ManualClock::new(1000));
            let runtime = OpenCodeRuntime::new(OpenCodeRuntimeOptions {
                clock: Some(clock.clone()),
                unavailable_retry: Some(Duration::MAX),
                ..Default::default()
            });
            assert!(runtime.mark_temporarily_unavailable("request timed out".to_owned(), None));
            clock.set(-1);
            assert!(runtime.is_temporarily_unavailable());
            runtime.shutdown().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn closes_an_incompatible_sdk_instance_before_rejecting_startup() {
    LocalSet::new()
        .run_until(async {
            let first = InstanceFixture::new(false);
            let runtime = runtime(&[&first]);
            let failure = runtime.get_client().await.err().unwrap();
            assert_eq!(
                failure.to_string(),
                "OpenCode v2 client missing permission.reply; aborting startup"
            );
            assert_eq!(first.closed.get(), 1);
            assert!(runtime.get_client_if_initialized().is_none());
            assert!(runtime.is_temporarily_unavailable());
            runtime.shutdown().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn starts_again_on_a_later_operation_after_an_executable_refusal() {
    LocalSet::new()
        .run_until(async {
            let lookups = Rc::new(Cell::new(0));
            let clock = Rc::new(ManualClock::new(1_000));
            let runtime = OpenCodeRuntime::new(OpenCodeRuntimeOptions {
                clock: Some(clock.clone()),
                unavailable_retry: Some(Duration::from_secs(1)),
                find_executable: Some(Rc::new({
                    let lookups = lookups.clone();
                    move || {
                        let installed = lookups.get() == 0;
                        lookups.set(lookups.get() + 1);
                        installed
                    }
                })),
                ..Default::default()
            });
            assert!(runtime.is_available().await);

            let failure = runtime.get_client().await.err().unwrap();
            assert_eq!(
                failure.to_string(),
                "opencode executable not found in $PATH"
            );
            let cooling = runtime.get_client().await.err().unwrap();
            assert_eq!(
                cooling.to_string(),
                "OpenCode is temporarily unavailable: opencode executable not found in $PATH. Retry in 1s."
            );

            clock.advance(1_000);
            let again = runtime.get_client().await.err().unwrap();
            assert_eq!(
                again.to_string(),
                "opencode executable not found in $PATH"
            );
            assert_eq!(lookups.get(), 3, "the next operation starts again");
            runtime.shutdown().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn a_failed_permission_update_prevents_prompt_delivery() {
    LocalSet::new()
        .run_until(async {
            let instance = InstanceFixture::new(true);
            let runtime = runtime(&[&instance]);
            instance.client.answer(
                OpenCodeRequest::SessionUpdate,
                Answer::Reject("permission update refused".to_owned()),
            );
            instance
                .client
                .prompt
                .replace(Some(abort::response(&abort::completion(
                    "reply", "input", None,
                ))));
            let result = runtime
                .run_turn(OpenCodeResumeRequest {
                    agent_session_id: "existing".to_owned(),
                    start: request(|_| {}),
                })
                .await;
            assert!(
                result.is_err_and(|failure| failure
                    .to_string()
                    .contains("permission update refused"))
            );
            assert_eq!(
                abort::called(&[&instance.client], OpenCodeRequest::SessionPrompt),
                0
            );
            runtime.shutdown().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn resumed_prompts_install_permissions_only_when_unknown_or_changed() -> ExecutorResult<()> {
    LocalSet::new()
        .run_until(async {
            let instance = InstanceFixture::new(true);
            let runtime = runtime(&[&instance]);
            for (index, mode, updates) in [
                (1, PermissionMode::Default, 1),
                (2, PermissionMode::Default, 1),
                (3, PermissionMode::BypassPermissions, 2),
                (4, PermissionMode::Default, 3),
                (5, PermissionMode::Default, 3),
            ] {
                let mut start = request(|_| {});
                start.execution.permission_mode = mode;
                instance
                    .client
                    .prompt
                    .replace(Some(abort::response(&abort::completion(
                        &format!("reply-{index}"),
                        &format!("input-{index}"),
                        None,
                    ))));
                runtime
                    .run_turn(OpenCodeResumeRequest {
                        agent_session_id: "existing".to_owned(),
                        start,
                    })
                    .await?;
                assert_eq!(
                    abort::called(&[&instance.client], OpenCodeRequest::SessionUpdate),
                    updates
                );
            }
            runtime.shutdown().await;
            Ok(())
        })
        .await
}
