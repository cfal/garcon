use std::time::Duration;

use tokio::{task::JoinHandle, time::timeout};

use super::*;
use crate::sdk_client::tests::{BodyFault, CONNECTION_CLOSED, serve_held_chunked_body};

mod retirement;

const SESSION: &str = "new-session";
const INTERRUPTED: &str = "OpenCode interrupted the turn";
const ABORTED: Option<(&str, &str)> = Some(("MessageAbortedError", "Aborted"));
#[tokio::test]
async fn publishes_the_original_failure_when_the_active_event_stream_connection_closes() {
    for fault in [BodyFault::Reset, BodyFault::Truncated] {
        check_stream_body_failure(fault, CONNECTION_CLOSED).await;
    }
}

#[tokio::test]
async fn leaves_an_unrelated_event_stream_decoder_failure_unchanged() {
    check_stream_body_failure(BodyFault::InvalidChunk, "error decoding response body").await;
}

async fn check_stream_body_failure(fault: BodyFault, expected: &str) {
    LocalSet::new()
        .run_until(async {
            let (url, release, server) = serve_held_chunked_body(
                "200 OK",
                "text/event-stream",
                "data: {\"id\":\"evt_first\",\"type\":\"server.connected\",\"data\":{\"stream\":\"test\"}}\n\n",
                fault,
            )
            .await;
            let mut instance = InstanceFixture::new(true);
            instance
                .client
                .event_sdk
                .set(Some(OpenCodeSdkClient::new(&url)));
            let runtime = runtime(&[&instance]);
            let published = Published::default();
            let outcome = published.resume(&runtime, "run-a");
            next_prompt(&mut instance).await;
            published.assert_no_terminal();

            release.send(()).unwrap();
            server.await.unwrap();
            let error = timeout(Duration::from_secs(2), outcome)
                .await
                .unwrap()
                .unwrap()
                .unwrap_err();
            assert_eq!(error.to_string(), expected, "{fault:?}");
            published.assert_terminal("run-a", Some(expected));
            runtime.shutdown().await;
        })
        .await;
}

#[derive(Default)]
pub(super) struct Published(Rc<RefCell<Vec<AgentRuntimeEvent>>>);

impl Published {
    pub(super) fn assert_empty(&self) {
        assert!(self.0.borrow().is_empty());
    }

    pub(super) fn start(&self, run: &str) -> OpenCodeStartRequest {
        let events = self.0.clone();
        let mut start = request(move |event| events.borrow_mut().push(event));
        start.execution.operation.run_id = run.to_owned();
        start
    }

    pub(super) fn resume(
        &self,
        runtime: &Rc<OpenCodeRuntime>,
        run: &str,
    ) -> JoinHandle<ExecutorResult<()>> {
        let runtime = runtime.clone();
        let resume = OpenCodeResumeRequest {
            agent_session_id: SESSION.to_owned(),
            start: self.start(run),
        };
        spawn_local(async move { runtime.run_turn(resume).await })
    }

    fn assert_no_terminal(&self) {
        assert!(!self.0.borrow().iter().any(is_terminal));
    }

    pub(super) fn assert_contains_error(&self, content: &str) {
        use garcon_contract::chat_types::ChatMessage;

        assert!(self.0.borrow().iter().any(|event| match event {
            AgentRuntimeEvent::Rows { rows } => rows.iter().any(|row| {
                matches!(&row.message, ChatMessage::Error(message) if message.content == content)
            }),
            _ => false,
        }));
    }

    pub(super) fn terminal_count(&self) -> usize {
        self.0
            .borrow()
            .iter()
            .filter(|event| is_terminal(event))
            .count()
    }

    pub(super) fn assert_finished_without_final_response(&self, run: &str) {
        let events = self.0.borrow();
        let terminals = events
            .iter()
            .filter(|event| is_terminal(event))
            .collect::<Vec<_>>();
        let [
            AgentRuntimeEvent::RunEnded {
                run_id,
                outcome:
                    ProviderRunOutcome::Finished {
                        final_response: None,
                    },
                ..
            },
        ] = terminals.as_slice()
        else {
            panic!(
                "expected one finished terminal without a response, got {}",
                terminals.len()
            );
        };
        assert_eq!(run_id, run);
    }

    pub(super) fn assert_terminal(&self, run: &str, failure: Option<&str>) {
        let events = self.0.borrow();
        let terminals = events
            .iter()
            .filter(|event| is_terminal(event))
            .collect::<Vec<_>>();
        let [
            AgentRuntimeEvent::RunEnded {
                run_id, outcome, ..
            },
        ] = terminals.as_slice()
        else {
            panic!("expected exactly one terminal, got {}", terminals.len());
        };
        assert_eq!(run_id, run);
        match outcome {
            ProviderRunOutcome::Finished { .. } => assert_eq!(failure, None),
            ProviderRunOutcome::Failed { error } => assert_eq!(
                Some(error.as_ref().unwrap().message.as_deref().unwrap()),
                failure,
            ),
        }
    }

    fn assert_error_row(&self, entry_id: &str, content: &str) {
        use garcon_contract::chat_types::ChatMessage;

        let events = self.0.borrow();
        let rows = events
            .iter()
            .filter_map(|event| match event {
                AgentRuntimeEvent::Rows { rows } => Some(rows),
                _ => None,
            })
            .flatten()
            .collect::<Vec<_>>();
        let [row] = rows.as_slice() else {
            panic!("expected exactly one error row, got {} rows", rows.len());
        };
        assert!(matches!(&row.message, ChatMessage::Error(message) if message.content == content));
        assert_eq!(
            row.provider_meta.as_ref().unwrap().as_value()["entryId"],
            entry_id
        );
    }

    pub(super) fn assert_text(&self, expected: &[&str]) {
        use garcon_contract::chat_types::ChatMessage;

        let events = self.0.borrow();
        let content = events
            .iter()
            .filter_map(|event| match event {
                AgentRuntimeEvent::Rows { rows } => Some(rows),
                _ => None,
            })
            .flatten()
            .map(|row| match &row.message {
                ChatMessage::Assistant(message) => message.content.as_str(),
                other => panic!("unexpected message: {other:?}"),
            })
            .collect::<Vec<_>>();
        assert_eq!(content, expected);
    }
}

fn is_terminal(event: &AgentRuntimeEvent) -> bool {
    matches!(event, AgentRuntimeEvent::RunEnded { .. })
}

pub(super) struct HeldReply(oneshot::Sender<Reply>);

impl HeldReply {
    pub(super) fn install(slot: &Cell<Option<oneshot::Receiver<Reply>>>) -> Self {
        let (send, receive) = oneshot::channel();
        assert!(slot.replace(Some(receive)).is_none());
        Self(send)
    }

    pub(super) async fn send(self, result: ExecutorResult<OpenCodeSdkResult>) {
        let (consumed, wait) = oneshot::channel();
        assert!(
            self.0.send((result, consumed)).is_ok(),
            "provider request dropped"
        );
        wait.await.expect("provider reply consumed");
    }

    pub(super) async fn success(self, data: Value) {
        self.send(Ok(OpenCodeSdkResult::success(data, 200))).await;
    }

    async fn reject_abort(self) {
        self.send(Ok(OpenCodeSdkResult::failure(
            json!({"message":"abort rejected"}),
            500,
        )))
        .await;
    }
}

pub(super) fn stream_for(instance: &InstanceFixture) -> mpsc::UnboundedSender<Value> {
    let (send, receive) = mpsc::unbounded_channel();
    assert!(instance.client.events.replace(Some(receive)).is_none());
    send
}

pub(super) fn envelope(kind: &str, id: &str, properties: Value) -> Value {
    json!({"directory":"/project", "payload":{"type":kind,"id":id,"properties":properties}})
}

pub(super) fn connect(provider: &mpsc::UnboundedSender<Value>) {
    provider
        .send(envelope("server.connected", "connected", json!({})))
        .unwrap();
}

pub(super) async fn next_request(instance: &mut InstanceFixture, expected: OpenCodeRequest) {
    assert_eq!(
        timeout(Duration::from_secs(2), instance.requests.recv())
            .await
            .unwrap(),
        Some(expected)
    );
}

pub(super) async fn wait_for(mut predicate: impl FnMut() -> bool) {
    for _ in 0..100 {
        if predicate() {
            return;
        }
        tokio::task::yield_now().await;
    }
    panic!("Timed out waiting for condition");
}

pub(super) fn calls(clients: &[&Client]) -> Vec<Call> {
    clients
        .iter()
        .flat_map(|client| client.calls.borrow().clone())
        .collect()
}

pub(super) fn called(clients: &[&Client], operation: OpenCodeRequest) -> usize {
    calls(clients)
        .iter()
        .filter(|(called, _)| *called == operation)
        .count()
}

pub(super) fn nth_call(
    clients: &[&Client],
    operation: OpenCodeRequest,
    occurrence: usize,
) -> usize {
    calls(clients)
        .iter()
        .enumerate()
        .filter(|(_, (called, _))| *called == operation)
        .map(|(index, _)| index)
        .nth(occurrence)
        .unwrap_or_else(|| panic!("no {operation:?} call {occurrence}"))
}

pub(super) async fn next_prompt(instance: &mut InstanceFixture) -> Map<String, Value> {
    next_request(instance, OpenCodeRequest::SessionPrompt).await;
    instance.client.prompt_parameters.take().unwrap()
}

pub(super) fn prompt_part(parameters: &Map<String, Value>, user: &str) -> Value {
    let mut part = parameters["parts"][0].clone();
    part["messageID"] = json!(user);
    envelope(
        "message.part.updated",
        user,
        json!({"sessionID":SESSION,"part":part}),
    )
}

pub(super) fn completion(assistant: &str, user: &str, failure: Option<(&str, &str)>) -> Value {
    let mut info = json!({"id":assistant,"parentID":user,"role":"assistant",
        "finish":if failure.is_some() { "error" } else { "stop" }, "time":{"completed":1000}});
    if let Some((name, message)) = failure {
        info["error"] = json!({"name":name,"data":{"message":message}});
    }
    info
}

pub(super) fn response(info: &Value) -> Value {
    json!({"info":info,"parts":[]})
}

pub(super) fn assistant_event(info: &Value) -> Value {
    let id = format!("{}-terminal", info["id"].as_str().unwrap());
    envelope(
        "message.updated",
        &id,
        json!({"sessionID":SESSION,"info":info}),
    )
}

fn assistant_text(assistant: &str, parent: &str, event_id: &str, text: &str) -> [Value; 2] {
    [
        envelope(
            "message.updated",
            assistant,
            json!({"sessionID":SESSION,
            "info":{"id":assistant,"role":"assistant","parentID":parent}}),
        ),
        envelope(
            "message.part.updated",
            event_id,
            json!({"sessionID":SESSION,
            "part":{"id":event_id,"type":"text","messageID":assistant,"text":text}}),
        ),
    ]
}

pub(super) fn idle() -> Value {
    envelope(
        "session.status",
        "idle",
        json!({"sessionID":SESSION,"status":{"type":"idle"}}),
    )
}

pub(super) async fn flush_events(
    runtime: &Rc<OpenCodeRuntime>,
    provider: &mpsc::UnboundedSender<Value>,
) {
    let delivered = runtime
        .listener
        .wait_for_event(Rc::new(|event| event.kind == "test.barrier"), None);
    provider
        .send(envelope("test.barrier", "barrier", json!({})))
        .unwrap();
    timeout(Duration::from_secs(2), delivered)
        .await
        .unwrap()
        .unwrap();
}

async fn complete_prompt(
    runtime: &Rc<OpenCodeRuntime>,
    provider: &mpsc::UnboundedSender<Value>,
    prompt: HeldReply,
    info: &Value,
) {
    provider.send(assistant_event(info)).unwrap();
    flush_events(runtime, provider).await;
    prompt.success(response(info)).await;
}

async fn recover(turn: &mut InstanceFixture, runtime: &Rc<OpenCodeRuntime>, published: &Published) {
    let prompt = HeldReply::install(&turn.client.prompt_reply);
    let outcome = published.resume(runtime, "run-b");
    next_prompt(turn).await;
    prompt
        .success(response(&completion("assistant-b", "user-b", None)))
        .await;
    outcome.await.unwrap().unwrap();
    published.assert_terminal("run-b", None);
}

#[tokio::test(start_paused = true)]
async fn rejects_a_stream_that_ends_before_server_connected() {
    LocalSet::new()
        .run_until(async {
            let mut instance = InstanceFixture::new(true);
            drop(stream_for(&instance));
            let runtime = runtime(&[&instance]);
            let failure = runtime.start_session(request(|_| {})).await.unwrap_err();
            assert_eq!(
                failure.to_string(),
                "OpenCode event stream ended before server.connected"
            );
            assert_eq!(instance.client.subscriptions.borrow().len(), 1);
            assert!(instance.requests.try_recv().is_err());
            runtime.shutdown().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn times_out_a_stream_that_never_reaches_server_connected() {
    LocalSet::new().run_until(async {
        let mut instance = InstanceFixture::new(true);
        let _provider = stream_for(&instance);
        let runtime = runtime(&[&instance]);
        let failure = runtime.start_session(request(|_| {})).await.unwrap_err();
        assert_eq!(failure.to_string(), "OpenCode event stream readiness timed out after 1000ms");
        assert!(matches!(instance.client.subscriptions.borrow().as_slice(), [signal] if signal.aborted()));
        assert!(instance.requests.try_recv().is_err());
        runtime.shutdown().await;
    }).await;
}

#[tokio::test(start_paused = true)]
async fn fails_a_running_turn_when_the_connected_event_stream_stops_delivering_heartbeats() {
    LocalSet::new()
        .run_until(async {
            let mut instance = InstanceFixture::new(true);
            let runtime = runtime(&[&instance]);
            let provider = stream_for(&instance);
            connect(&provider);
            let published = Published::default();
            let outcome = published.resume(&runtime, "run-a");
            next_prompt(&mut instance).await;

            tokio::time::advance(Duration::from_millis(999)).await;
            published.assert_no_terminal();
            assert!(runtime.is_running(SESSION));
            tokio::time::advance(Duration::from_millis(1)).await;
            let failure = "OpenCode event stream heartbeat timed out after 1000ms";
            assert_eq!(outcome.await.unwrap().unwrap_err().to_string(), failure);
            published.assert_terminal("run-a", Some(failure));
            assert!(!runtime.is_running(SESSION));
            assert!(runtime.is_temporarily_unavailable());
            runtime.shutdown().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn ignores_durable_sync_frames_while_completing_a_turn_from_global_envelopes() {
    LocalSet::new().run_until(async {
        let turn = StoppingTurn::start().await;
        let mut leaked_sync = turn.runtime.listener.wait_for_event(Rc::new(|event| event.kind == "sync"), None);
        turn.provider.send(json!({"directory":"/project","payload":{"id":"sync-1","type":"sync", "syncEvent": {
            "type":"message.updated.v1","id":"inner","seq":1,"aggregateID":SESSION,"data":{}
        }}})).unwrap();
        turn.provider.send(json!({"directory":"/project"})).unwrap();
        complete_prompt(&turn.runtime, &turn.provider, turn.prompt, &completion("assistant-a", "user-a", None)).await;
        assert!(futures::poll!(&mut leaked_sync).is_pending());
        turn.published.assert_terminal("run-a", None);
        assert!(!turn.runtime.is_running(SESSION));
        turn.runtime.shutdown().await;
    }).await;
}

#[tokio::test(start_paused = true)]
async fn reports_a_rejected_provider_abort_without_retiring_the_running_turn() {
    LocalSet::new()
        .run_until(async {
            let mut instance = InstanceFixture::new(true);
            let runtime = runtime(&[&instance]);
            let abort = HeldReply::install(&instance.client.abort_reply);
            let prompt = HeldReply::install(&instance.client.prompt_reply);
            let published = Published::default();
            runtime
                .start_session(published.start("run-a"))
                .await
                .unwrap();
            next_request(&mut instance, OpenCodeRequest::SessionCreate).await;
            next_prompt(&mut instance).await;

            let stopping = runtime.abort(SESSION);
            next_request(&mut instance, OpenCodeRequest::SessionAbort).await;
            abort.reject_abort().await;
            assert!(!stopping.await);
            assert!(runtime.is_running(SESSION));
            published.assert_no_terminal();

            prompt
                .success(response(&completion("assistant-a", "user-a", None)))
                .await;
            published.assert_terminal("run-a", None);
            runtime.shutdown().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn does_not_report_the_aborted_first_prompt_as_a_provider_failure() {
    LocalSet::new()
        .run_until(async {
            let mut instance = InstanceFixture::new(true);
            let runtime = runtime(&[&instance]);
            let prompt = HeldReply::install(&instance.client.prompt_reply);
            let published = Published::default();
            runtime
                .start_session(published.start("run-a"))
                .await
                .unwrap();
            next_request(&mut instance, OpenCodeRequest::SessionCreate).await;
            next_prompt(&mut instance).await;
            assert!(runtime.abort(SESSION).await);
            prompt
                .send(Err(error("Error", "request cancelled by abort")))
                .await;
            published.assert_terminal("run-a", None);
            assert!(!runtime.is_running(SESSION));
            runtime.shutdown().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn turn_boundary_stop_uses_initialized_client_during_cooldown() {
    LocalSet::new()
        .run_until(async {
            let mut instance = InstanceFixture::new(true);
            let runtime = runtime(&[&instance]);
            let _prompt = HeldReply::install(&instance.client.prompt_reply);
            let published = Published::default();
            runtime
                .start_session(published.start("run-a"))
                .await
                .unwrap();
            next_request(&mut instance, OpenCodeRequest::SessionCreate).await;
            next_prompt(&mut instance).await;
            runtime.mark_temporarily_unavailable("request timed out".to_owned(), None);

            assert!(runtime.abort(SESSION).await);
            next_request(&mut instance, OpenCodeRequest::SessionAbort).await;
            assert!(runtime.state.borrow().pending_session_aborts.is_empty());
            assert!(!runtime.is_running(SESSION));
            published.assert_terminal("run-a", None);
            runtime.shutdown().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn does_not_relabel_a_late_aborted_prompt_failure_as_its_successor() {
    LocalSet::new()
        .run_until(async {
            let mut instance = InstanceFixture::new(true);
            let runtime = runtime(&[&instance]);
            let retired_prompt = HeldReply::install(&instance.client.prompt_reply);
            let first = Published::default();
            runtime.start_session(first.start("run-a")).await.unwrap();
            next_request(&mut instance, OpenCodeRequest::SessionCreate).await;
            next_prompt(&mut instance).await;
            assert!(runtime.abort(SESSION).await);
            next_request(&mut instance, OpenCodeRequest::SessionAbort).await;

            let successor = Published::default();
            let second = successor.resume(&runtime, "run-b");
            next_prompt(&mut instance).await;
            retired_prompt
                .send(Err(error("Error", "late cancellation from turn A")))
                .await;
            assert!(runtime.is_running(SESSION));
            first.assert_terminal("run-a", None);
            successor.assert_no_terminal();

            assert!(runtime.abort(SESSION).await);
            assert_eq!(
                second.await.unwrap().unwrap_err().to_string(),
                "OpenCode session aborted"
            );
            successor.assert_terminal("run-b", None);
            runtime.shutdown().await;
        })
        .await;
}

struct StoppingTurn {
    instance: InstanceFixture,
    runtime: Rc<OpenCodeRuntime>,
    provider: mpsc::UnboundedSender<Value>,
    published: Published,
    prompt: HeldReply,
    abort: HeldReply,
}

impl StoppingTurn {
    async fn start() -> Self {
        let mut instance = InstanceFixture::new(true);
        let runtime = runtime(&[&instance]);
        let provider = stream_for(&instance);
        connect(&provider);
        let prompt = HeldReply::install(&instance.client.prompt_reply);
        let abort = HeldReply::install(&instance.client.abort_reply);
        let published = Published::default();
        runtime
            .start_session(published.start("run-a"))
            .await
            .unwrap();
        next_request(&mut instance, OpenCodeRequest::SessionCreate).await;
        let parameters = next_prompt(&mut instance).await;
        provider.send(prompt_part(&parameters, "user-a")).unwrap();
        flush_events(&runtime, &provider).await;
        Self {
            instance,
            runtime,
            provider,
            published,
            prompt,
            abort,
        }
    }

    async fn stop(&mut self) -> LocalBoxFuture<'static, bool> {
        let stopping = self.runtime.abort(SESSION);
        next_request(&mut self.instance, OpenCodeRequest::SessionAbort).await;
        stopping
    }
}

#[tokio::test(start_paused = true)]
async fn does_not_finish_the_turn_when_its_named_completion_arrives_before_abort_resolves() {
    LocalSet::new()
        .run_until(async {
            let mut turn = StoppingTurn::start().await;
            let stopping = turn.stop().await;
            let info = completion("assistant-a", "user-a", None);
            turn.provider.send(assistant_event(&info)).unwrap();
            flush_events(&turn.runtime, &turn.provider).await;
            turn.prompt.success(response(&info)).await;
            turn.published.assert_no_terminal();
            assert!(turn.runtime.is_running(SESSION));

            turn.abort.success(json!(true)).await;
            assert!(stopping.await);
            turn.published.assert_terminal("run-a", None);
            assert!(!turn.runtime.is_running(SESSION));
            turn.runtime.shutdown().await;
        })
        .await;
}

async fn released_terminal(failure: Option<(&str, &str)>, expected: Option<&str>) {
    let mut turn = StoppingTurn::start().await;
    let stopping = turn.stop().await;
    let info = completion("assistant-a", "user-a", failure);
    turn.provider.send(assistant_event(&info)).unwrap();
    flush_events(&turn.runtime, &turn.provider).await;
    turn.prompt.success(response(&info)).await;
    turn.published.assert_no_terminal();
    assert!(turn.runtime.is_running(SESSION));

    turn.abort.reject_abort().await;
    assert!(!stopping.await);
    turn.published.assert_terminal("run-a", expected);
    assert!(!turn.runtime.is_running(SESSION));
    turn.runtime.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn replays_a_deferred_named_completion_when_the_provider_rejects_the_abort() {
    LocalSet::new()
        .run_until(released_terminal(None, None))
        .await;
}

#[tokio::test(start_paused = true)]
async fn preserves_a_named_provider_failure_when_a_rejected_abort_releases_it() {
    LocalSet::new()
        .run_until(released_terminal(
            Some(("ContextOverflowError", "cannot compact")),
            Some("cannot compact"),
        ))
        .await;
}

#[tokio::test(start_paused = true)]
async fn keeps_a_recorded_abort_silent_when_prompt_transport_fails_during_stop() {
    LocalSet::new()
        .run_until(async {
            let mut turn = StoppingTurn::start().await;
            let stopping = turn.stop().await;
            let info = completion(
                "assistant-a",
                "user-a",
                Some(("MessageAbortedError", "Aborted")),
            );
            turn.provider.send(assistant_event(&info)).unwrap();
            flush_events(&turn.runtime, &turn.provider).await;
            turn.published.assert_no_terminal();

            turn.prompt
                .send(Err(error("Error", "prompt transport closed")))
                .await;
            turn.published.assert_no_terminal();
            assert!(turn.runtime.is_running(SESSION));

            turn.abort.success(json!(true)).await;
            assert!(stopping.await);
            turn.published.assert_terminal("run-a", None);
            turn.runtime.shutdown().await;
        })
        .await;
}

enum TerminalOrder {
    BeforeRejection,
    AfterRejection,
}

async fn fails_rejected_stop(order: TerminalOrder) {
    let mut turn = StoppingTurn::start().await;
    let stopping = turn.stop().await;
    let info = completion("assistant-a", "user-a", ABORTED);
    match order {
        TerminalOrder::BeforeRejection => {
            complete_prompt(&turn.runtime, &turn.provider, turn.prompt, &info).await;
            turn.published.assert_no_terminal();
            turn.abort.reject_abort().await;
            assert!(!stopping.await);
        }
        TerminalOrder::AfterRejection => {
            turn.abort.reject_abort().await;
            assert!(!stopping.await);
            turn.published.assert_no_terminal();
            complete_prompt(&turn.runtime, &turn.provider, turn.prompt, &info).await;
        }
    }
    turn.published.assert_terminal("run-a", Some(INTERRUPTED));
    assert!(!turn.runtime.is_running(SESSION));
    recover(&mut turn.instance, &turn.runtime, &Published::default()).await;
    assert!(turn.instance.requests.try_recv().is_err());
    turn.runtime.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn fails_a_named_abort_consistently_when_its_terminal_arrives_before_stop_rejection() {
    LocalSet::new()
        .run_until(fails_rejected_stop(TerminalOrder::BeforeRejection))
        .await;
}

#[tokio::test(start_paused = true)]
async fn fails_a_named_abort_consistently_when_its_terminal_arrives_after_stop_rejection() {
    LocalSet::new()
        .run_until(fails_rejected_stop(TerminalOrder::AfterRejection))
        .await;
}

async fn rejected_quiescence(
    mut turn: StoppingTurn,
    coalesced: Option<LocalBoxFuture<'static, bool>>,
    successor: Published,
    outcome: JoinHandle<ExecutorResult<()>>,
    prompt: HeldReply,
) {
    let info = completion("assistant-a", "user-a", ABORTED);
    complete_prompt(&turn.runtime, &turn.provider, turn.prompt, &info).await;
    turn.published.assert_no_terminal();
    successor.assert_no_terminal();
    assert!(turn.instance.requests.try_recv().is_err());

    turn.abort.reject_abort().await;
    if let Some(stopping) = coalesced {
        assert!(!stopping.await);
    }
    next_prompt(&mut turn.instance).await;
    turn.published.assert_terminal("run-a", Some(INTERRUPTED));
    prompt
        .success(response(&completion("assistant-b", "user-b", None)))
        .await;
    outcome.await.unwrap().unwrap();
    successor.assert_terminal("run-b", None);
    assert!(turn.instance.requests.try_recv().is_err());
    turn.runtime.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn fails_a_deferred_abort_when_successor_quiescence_is_rejected() {
    LocalSet::new()
        .run_until(async {
            let mut turn = StoppingTurn::start().await;
            let prompt = HeldReply::install(&turn.instance.client.prompt_reply);
            let successor = Published::default();
            let outcome = successor.resume(&turn.runtime, "run-b");
            next_request(&mut turn.instance, OpenCodeRequest::SessionAbort).await;
            rejected_quiescence(turn, None, successor, outcome, prompt).await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn coalesces_a_user_stop_onto_successor_quiescence() {
    LocalSet::new()
        .run_until(async {
            let mut turn = StoppingTurn::start().await;
            let prompt = HeldReply::install(&turn.instance.client.prompt_reply);
            let successor = Published::default();
            let outcome = successor.resume(&turn.runtime, "run-b");
            next_request(&mut turn.instance, OpenCodeRequest::SessionAbort).await;
            let mut stopping = turn.runtime.abort(SESSION);
            assert!(futures::poll!(&mut stopping).is_pending());
            rejected_quiescence(turn, Some(stopping), successor, outcome, prompt).await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn fails_a_starting_turn_when_its_named_assistant_is_unexpectedly_aborted() {
    LocalSet::new()
        .run_until(async {
            let turn = StoppingTurn::start().await;
            let info = completion("assistant-aborted", "user-a", ABORTED);
            complete_prompt(&turn.runtime, &turn.provider, turn.prompt, &info).await;
            turn.published.assert_terminal("run-a", Some(INTERRUPTED));
            turn.published
                .assert_error_row("assistant-aborted", INTERRUPTED);
            assert!(!turn.runtime.is_running(SESSION));
            turn.runtime.shutdown().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn fails_an_unexpectedly_aborted_continuation_and_recovers_without_quiescing_it() {
    LocalSet::new()
        .run_until(async {
            let mut turn = StoppingTurn::start().await;
            complete_prompt(
                &turn.runtime,
                &turn.provider,
                turn.prompt,
                &completion("assistant-a", "user-a", None),
            )
            .await;
            turn.published.assert_terminal("run-a", None);

            let interrupted = Published::default();
            let prompt = HeldReply::install(&turn.instance.client.prompt_reply);
            let outcome = interrupted.resume(&turn.runtime, "interrupted");
            let parameters = next_prompt(&mut turn.instance).await;
            turn.provider
                .send(prompt_part(&parameters, "user-interrupted"))
                .unwrap();
            complete_prompt(
                &turn.runtime,
                &turn.provider,
                prompt,
                &completion("assistant-interrupted", "user-interrupted", ABORTED),
            )
            .await;
            assert_eq!(outcome.await.unwrap().unwrap_err().to_string(), INTERRUPTED);
            interrupted.assert_terminal("interrupted", Some(INTERRUPTED));
            assert!(!turn.runtime.is_running(SESSION));

            recover(&mut turn.instance, &turn.runtime, &Published::default()).await;
            assert!(turn.instance.requests.try_recv().is_err());
            turn.runtime.shutdown().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn fails_an_unexpectedly_aborted_manual_compaction() {
    LocalSet::new().run_until(async {
        let mut turn = StoppingTurn::start().await;
        complete_prompt(&turn.runtime, &turn.provider, turn.prompt, &completion("assistant-a", "user-a", None)).await;
        turn.published.assert_terminal("run-a", None);
        let summarized = HeldReply::install(&turn.instance.client.summarize_reply);
        let compacted = Published::default();
        let compaction = spawn_local({
            let runtime = turn.runtime.clone();
            let mut execution = compacted.start("run-compact").execution;
            execution.model = Some("provider/model".to_owned());
            async move { runtime.compact(SESSION, execution).await }
        });
        next_request(&mut turn.instance, OpenCodeRequest::SessionSummarize).await;
        turn.provider.send(envelope("message.part.updated", "part-compaction", json!({
            "sessionID":SESSION, "part":{"id":"part-compaction","messageID":"user-compaction","type":"compaction"}
        }))).unwrap();
        flush_events(&turn.runtime, &turn.provider).await;
        let mut info = completion("assistant-summary", "user-compaction", ABORTED);
        info["summary"] = json!(true);
        turn.provider.send(assistant_event(&info)).unwrap();
        flush_events(&turn.runtime, &turn.provider).await;
        summarized.success(response(&info)).await;
        assert_eq!(compaction.await.unwrap().unwrap_err().to_string(), INTERRUPTED);
        compacted.assert_terminal("run-compact", Some(INTERRUPTED));
        compacted.assert_error_row("assistant-summary", INTERRUPTED);
        turn.runtime.shutdown().await;
    }).await;
}

#[tokio::test(start_paused = true)]
async fn attributes_reused_session_output_and_idle_events_to_the_exact_provider_message() {
    LocalSet::new()
        .run_until(async {
            let mut turn = StoppingTurn::start().await;
            complete_prompt(
                &turn.runtime,
                &turn.provider,
                turn.prompt,
                &completion("assistant-a", "user-a", None),
            )
            .await;
            turn.published.assert_terminal("run-a", None);

            let successor = Published::default();
            let prompt = HeldReply::install(&turn.instance.client.prompt_reply);
            let outcome = successor.resume(&turn.runtime, "run-b");
            let parameters = next_prompt(&mut turn.instance).await;
            for event in assistant_text("assistant-a", "user-a", "text-stale", "stale") {
                turn.provider.send(event).unwrap();
            }
            turn.provider.send(idle()).unwrap();
            flush_events(&turn.runtime, &turn.provider).await;
            assert!(turn.runtime.is_running(SESSION));
            successor.assert_no_terminal();
            successor.assert_text(&[]);

            turn.provider
                .send(prompt_part(&parameters, "user-b"))
                .unwrap();
            turn.provider.send(idle()).unwrap();
            flush_events(&turn.runtime, &turn.provider).await;
            assert!(turn.runtime.is_running(SESSION));
            successor.assert_no_terminal();

            let [updated, text] = assistant_text("assistant-b", "user-b", "evt_0009", "current");
            turn.provider.send(updated).unwrap();
            turn.provider
                .send(envelope(
                    "message.updated",
                    "evt_0010",
                    json!({"sessionID":SESSION,
                        "info":{"id":"user-concurrent","role":"user","time":{"created":1001}}
                    }),
                ))
                .unwrap();
            turn.provider.send(text).unwrap();
            complete_prompt(
                &turn.runtime,
                &turn.provider,
                prompt,
                &completion("assistant-b", "user-b", None),
            )
            .await;
            outcome.await.unwrap().unwrap();
            turn.published.assert_text(&[]);
            turn.published.assert_terminal("run-a", None);
            successor.assert_text(&["current"]);
            successor.assert_terminal("run-b", None);
            turn.runtime.shutdown().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn binds_only_the_user_message_that_owns_the_submitted_prompt_part() {
    LocalSet::new().run_until(async {
        let mut instance = InstanceFixture::new(true);
        let runtime = runtime(&[&instance]);
        let provider = stream_for(&instance);
        connect(&provider);
        let prompt = HeldReply::install(&instance.client.prompt_reply);
        let published = Published::default();
        runtime.start_session(published.start("run-a")).await.unwrap();
        next_request(&mut instance, OpenCodeRequest::SessionCreate).await;
        let parameters = next_prompt(&mut instance).await;
        provider.send(envelope("message.updated", "unrelated-user", json!({"sessionID":SESSION,
            "info":{"id":"user-internal","role":"user","time":{"created":1001}}
        }))).unwrap();
        provider.send(envelope("message.part.updated", "unrelated-part", json!({"sessionID":SESSION,
            "part":{"id":"prt_internal","messageID":"user-internal","type":"text","text":"provider continuation"}
        }))).unwrap();
        for event in assistant_text("assistant-internal", "user-internal", "stale-part", "stale") {
            provider.send(event).unwrap();
        }
        flush_events(&runtime, &provider).await;
        published.assert_text(&[]);
        assert!(!published.0.borrow().iter().any(|event| matches!(event, AgentRuntimeEvent::Steerable)));

        provider.send(prompt_part(&parameters, "user-a")).unwrap();
        for event in assistant_text("assistant-a", "user-a", "current-part", "current") {
            provider.send(event).unwrap();
        }
        flush_events(&runtime, &provider).await;
        published.assert_text(&["current"]);
        published.assert_no_terminal();
        complete_prompt(&runtime, &provider, prompt, &completion("assistant-a", "user-a", None)).await;
        published.assert_terminal("run-a", None);
        runtime.shutdown().await;
    }).await;
}

#[tokio::test(start_paused = true)]
async fn ignores_a_session_error_that_arrives_after_the_session_was_aborted() {
    LocalSet::new()
        .run_until(async {
            let mut turn = StoppingTurn::start().await;
            let stopping = turn.stop().await;
            turn.abort.success(json!(true)).await;
            assert!(stopping.await);
            turn.provider
                .send(envelope(
                    "session.error",
                    "late-error",
                    json!({"sessionID":SESSION,
                        "error":{"name":"ProviderError","data":{"message":"late provider error"}}
                    }),
                ))
                .unwrap();
            flush_events(&turn.runtime, &turn.provider).await;
            turn.published.assert_text(&[]);
            turn.published.assert_terminal("run-a", None);
            turn.runtime.shutdown().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn settles_the_pending_turn_waiter_with_the_session_error_without_an_unhandled_rejection() {
    LocalSet::new()
        .run_until(async {
            let mut instance = InstanceFixture::new(true);
            let runtime = runtime(&[&instance]);
            let provider = stream_for(&instance);
            connect(&provider);
            let prompt = HeldReply::install(&instance.client.prompt_reply);
            let published = Published::default();
            let outcome = published.resume(&runtime, "run-error");
            let parameters = next_prompt(&mut instance).await;
            provider.send(prompt_part(&parameters, "user-a")).unwrap();
            let info = completion(
                "assistant-error",
                "user-a",
                Some(("ProviderError", "truncated stream")),
            );
            complete_prompt(&runtime, &provider, prompt, &info).await;
            assert_eq!(
                outcome.await.unwrap().unwrap_err().to_string(),
                "truncated stream"
            );
            published.assert_terminal("run-error", Some("truncated stream"));
            runtime.shutdown().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn fails_a_context_overflow_that_reaches_idle_without_successful_compaction() {
    LocalSet::new()
        .run_until(async {
            let turn = StoppingTurn::start().await;
            let [updated, _] = assistant_text("assistant-a", "user-a", "part-a", "");
            turn.provider.send(updated).unwrap();
            let info = completion(
                "assistant-a",
                "user-a",
                Some(("ContextOverflowError", "cannot compact")),
            );
            turn.provider.send(idle()).unwrap();
            complete_prompt(&turn.runtime, &turn.provider, turn.prompt, &info).await;
            turn.published
                .assert_terminal("run-a", Some("cannot compact"));
            turn.runtime.shutdown().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn a_manual_summary_does_not_publish_success_before_execution_settles() {
    LocalSet::new().run_until(async {
        let mut turn = StoppingTurn::start().await;
        complete_prompt(&turn.runtime, &turn.provider, turn.prompt, &completion("assistant-a", "user-a", None)).await;
        let summarized = HeldReply::install(&turn.instance.client.summarize_reply);
        let compacted = Published::default();
        let compaction = spawn_local({
            let runtime = turn.runtime.clone();
            let execution = compacted.start("run-compact").execution;
            async move { runtime.compact(SESSION, execution).await }
        });
        next_request(&mut turn.instance, OpenCodeRequest::SessionSummarize).await;
        turn.provider.send(envelope("message.part.updated", "part-compaction", json!({
            "sessionID":SESSION, "part":{"id":"part-compaction","messageID":"user-compaction","type":"compaction"}
        }))).unwrap();
        let mut info = completion("assistant-summary", "user-compaction", None);
        info["summary"] = json!(true);
        turn.provider.send(assistant_event(&info)).unwrap();
        flush_events(&turn.runtime,&turn.provider).await;
        compacted.assert_no_terminal();
        summarized.send(Err(error("Error","execution failed after summary"))).await;
        assert_eq!(compaction.await.unwrap().unwrap_err().to_string(), "execution failed after summary");
        compacted.assert_terminal("run-compact",Some("execution failed after summary"));
        turn.runtime.shutdown().await;
    }).await;
}

#[tokio::test(start_paused = true)]
async fn stopping_manual_compaction_waits_for_the_owned_abort_without_a_summary() {
    LocalSet::new()
        .run_until(async {
            let mut turn = StoppingTurn::start().await;
            complete_prompt(
                &turn.runtime,
                &turn.provider,
                turn.prompt,
                &completion("assistant-a", "user-a", None),
            )
            .await;
            let summarized = HeldReply::install(&turn.instance.client.summarize_reply);
            let compacted = Published::default();
            let compaction = spawn_local({
                let runtime = turn.runtime.clone();
                let execution = compacted.start("run-compact").execution;
                async move { runtime.compact(SESSION, execution).await }
            });
            next_request(&mut turn.instance, OpenCodeRequest::SessionSummarize).await;
            let stopping = turn.runtime.abort(SESSION);
            next_request(&mut turn.instance, OpenCodeRequest::SessionAbort).await;
            summarized
                .success(response(&completion(
                    "user-compaction",
                    "user-compaction",
                    ABORTED,
                )))
                .await;
            flush_events(&turn.runtime, &turn.provider).await;
            compacted.assert_no_terminal();
            turn.abort.success(json!(true)).await;
            assert!(stopping.await);
            assert_eq!(
                compaction.await.unwrap().unwrap_err().to_string(),
                "OpenCode session aborted"
            );
            compacted.assert_terminal("run-compact", None);
            turn.runtime.shutdown().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn turn_boundary_stop_timeout_does_not_suspend_other_sessions() {
    LocalSet::new()
        .run_until(async {
            let mut instance = InstanceFixture::new(true);
            let runtime = runtime_with_options(
                &[&instance],
                OpenCodeRuntimeOptions {
                    sse_heartbeat_timeout: Some(Duration::from_secs(30)),
                    ..Default::default()
                },
            );
            let abort = HeldReply::install(&instance.client.abort_reply);
            let _prompt = HeldReply::install(&instance.client.prompt_reply);
            let published = Published::default();
            runtime
                .start_session(published.start("run-a"))
                .await
                .unwrap();
            next_request(&mut instance, OpenCodeRequest::SessionCreate).await;
            next_prompt(&mut instance).await;
            let mut stopping = runtime.abort(SESSION);
            next_request(&mut instance, OpenCodeRequest::SessionAbort).await;
            tokio::time::advance(Duration::from_secs(2)).await;
            assert!(futures::poll!(&mut stopping).is_pending());
            abort
                .send(Err(Box::new(OpenCodeTimeoutError::new(
                    "Stop",
                    Duration::from_secs(1),
                ))))
                .await;
            assert!(!stopping.await);
            assert!(!runtime.is_temporarily_unavailable());
            assert!(runtime.get_client().await.is_ok());
            assert!(runtime.abort(SESSION).await);
            runtime.shutdown().await;
        })
        .await;
}
