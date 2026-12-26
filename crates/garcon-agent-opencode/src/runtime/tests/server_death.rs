use std::time::Duration;

use garcon_contract::chat_modes::ThinkingMode;
use garcon_interface::errors::{AgentIntegrationError, AgentIntegrationErrorCode};
use tokio::{task::JoinHandle, time::timeout};

use super::{
    super::{
        super::{
            endpoint_coordinator::OpenCodeForkOptions,
            sse_events::{OpenCodeSseFrameTooLarge, read_sdk_events_with_limit},
        },
        single_query::OpenCodeSingleQueryRequest,
    },
    abort::{Published, completion, connect, response, stream_for},
    *,
};

const SESSION: &str = "new-session";
const RETIRED: &str = "OpenCode server process was retired while the request was in flight";
const EXITED: &str = "OpenCode server process terminated unexpectedly (code 17)";

fn discovery_request(published: &Published, run: &str) -> OpenCodeStartRequest {
    let mut start = published.start(run);
    start.execution.model = Some("provider/model".to_owned());
    start.execution.thinking_mode = Some(ThinkingMode::High);
    start
}

fn spawn_resume(
    runtime: &Rc<OpenCodeRuntime>,
    start: OpenCodeStartRequest,
) -> JoinHandle<ExecutorResult<()>> {
    let runtime = runtime.clone();
    spawn_local(async move {
        runtime
            .run_turn(OpenCodeResumeRequest {
                agent_session_id: SESSION.to_owned(),
                start,
            })
            .await
    })
}

fn finish_prompt(prompt: ObservedRequest) {
    prompt.success(response(&completion(
        "assistant-replacement",
        "user-replacement",
        None,
    )));
}

async fn delete_created_session(endpoint: &mut ScriptedEndpoint, session: &str) {
    let delete = endpoint.request(OpenCodeRequest::SessionDelete).await;
    assert_eq!(
        json!(delete.parameters),
        json!({"sessionID":session,"directory":"/project"})
    );
    delete.success(json!(true));
}

#[tokio::test(start_paused = true)]
async fn ignores_a_late_discovery_failure_from_a_death_retired_generation() {
    LocalSet::new()
        .run_until(async {
            let mut first = ScriptedEndpoint::new();
            let replacement = ScriptedEndpoint::new();
            let runtime = runtime_with_options(
                &[&first.instance, &replacement.instance],
                OpenCodeRuntimeOptions {
                    model_discovery_timeout: Some(Duration::from_millis(30)),
                    ..Default::default()
                },
            );
            let discovery = spawn_local({
                let runtime = runtime.clone();
                async move { runtime.get_models().await }
            });
            let request = first.request(OpenCodeRequest::ProviderList).await;
            first.exit(&runtime).await;
            assert!(runtime.get_client_if_initialized().is_none());
            assert!(discovery.await.unwrap().is_empty());
            assert!(
                request.signal.aborted(),
                "retired discovery reached its timeout"
            );
            assert!(!runtime.is_temporarily_unavailable());
            assert!(Rc::ptr_eq(
                &runtime.get_client().await.unwrap(),
                &replacement.instance.instance.client
            ));
            request.settle(Err(error("Error", "retired model discovery timed out")));
            runtime.shutdown().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn disarms_a_cooldown_when_cleanup_closes_an_already_dead_process() {
    LocalSet::new()
        .run_until(async {
            let mut first = ScriptedEndpoint::new();
            let replacement = ScriptedEndpoint::new();
            let runtime = runtime_with_options(
                &[&first.instance, &replacement.instance],
                OpenCodeRuntimeOptions {
                    model_discovery_timeout: Some(Duration::from_millis(30)),
                    ..Default::default()
                },
            );
            let discovery = spawn_local({
                let runtime = runtime.clone();
                async move { runtime.get_models().await }
            });
            let request = first.request(OpenCodeRequest::ProviderList).await;
            first.instance.exited.set(true);
            assert!(discovery.await.unwrap().is_empty());
            assert!(request.signal.aborted());
            assert_eq!(first.instance.closed.get(), 1);
            assert!(runtime.is_temporarily_unavailable());
            assert!(runtime.get_client_if_initialized().is_none());

            first.exit(&runtime).await;
            assert!(!runtime.is_temporarily_unavailable());
            assert!(Rc::ptr_eq(
                &runtime.get_client().await.unwrap(),
                &replacement.instance.instance.client
            ));
            request.settle(Err(error("Error", "provider closed")));
            runtime.shutdown().await;
        })
        .await;
}

#[derive(Clone, Copy, Debug)]
enum AdmissionKind {
    Start,
    Resume,
    OneShot,
}

#[tokio::test(start_paused = true)]
async fn fences_admission_when_discovery_crosses_death() {
    LocalSet::new()
        .run_until(async {
            for kind in [
                AdmissionKind::Start,
                AdmissionKind::Resume,
                AdmissionKind::OneShot,
            ] {
                for reply in [
                    Ok(OpenCodeSdkResult::success(
                        json!({"connected":[], "all":[]}),
                        200,
                    )),
                    Err(error("Error", "discovery unavailable")),
                ] {
                    let mut first = ScriptedEndpoint::new();
                    let mut second = ScriptedEndpoint::new();
                    let runtime = runtime(&[&first.instance, &second.instance]);
                    let published = Published::default();
                    let activated = Rc::new(Cell::new(false));
                    let mut start = discovery_request(&published, "discovery");
                    start.on_session_activated = Some(Rc::new({
                        let activated = activated.clone();
                        move |_| activated.set(true)
                    }));
                    let admission = spawn_local({
                        let runtime = runtime.clone();
                        async move {
                            match kind {
                                AdmissionKind::Start => {
                                    runtime.start_session(start).await.map(drop)
                                }
                                AdmissionKind::Resume => {
                                    runtime
                                        .run_turn(OpenCodeResumeRequest {
                                            agent_session_id: SESSION.to_owned(),
                                            start,
                                        })
                                        .await
                                }
                                AdmissionKind::OneShot => runtime
                                    .run_single_query(OpenCodeSingleQueryRequest {
                                        prompt: start.command,
                                        project_path: start.execution.project_path,
                                        model: start.execution.model.unwrap(),
                                        permission_mode: "default".to_owned(),
                                        thinking_mode: ThinkingMode::High,
                                        timeout_ms: None,
                                        signal: AbortSignal::new(),
                                    })
                                    .await
                                    .map(drop),
                            }
                        }
                    });
                    let creates_session = !matches!(kind, AdmissionKind::Resume);
                    if creates_session {
                        first
                            .request(OpenCodeRequest::SessionCreate)
                            .await
                            .success(json!({"id":SESSION}));
                    }
                    let discovery = first.request(OpenCodeRequest::ProviderList).await;
                    let mut retired = first.exit(&runtime).await;
                    discovery.settle(reply);
                    assert_eq!(
                        admission.await.unwrap().unwrap_err().to_string(),
                        RETIRED,
                        "{kind:?}"
                    );
                    assert!(!activated.get());
                    published.assert_empty();
                    assert!(!runtime.is_running(SESSION));
                    assert!(retired.try_recv().is_err());
                    assert!(runtime.get_client_if_initialized().is_none());
                    assert!(!runtime.is_temporarily_unavailable());
                    assert!(Rc::ptr_eq(
                        &runtime.get_client().await.unwrap(),
                        &second.instance.instance.client
                    ));
                    if creates_session {
                        delete_created_session(&mut second, SESSION).await;
                    }
                    runtime.shutdown().await;
                    assert!(second.requests.try_recv().is_err());
                }
            }
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn preserves_the_replacement_turn_waiter_when_retired_discovery_finishes_late() {
    LocalSet::new()
        .run_until(async {
            let mut first = ScriptedEndpoint::new();
            let mut second = ScriptedEndpoint::new();
            let runtime = runtime(&[&first.instance, &second.instance]);
            let retired = Published::default();
            let stale = spawn_resume(&runtime, discovery_request(&retired, "retired"));
            let discovery = first.request(OpenCodeRequest::ProviderList).await;
            let mut stale_requests = first.exit(&runtime).await;
            let replacement = Published::default();
            let successor = replacement.resume(&runtime, "replacement");
            let prompt = second.request(OpenCodeRequest::SessionPrompt).await;

            discovery.success(json!({"connected":[],"all":[]}));
            assert_eq!(stale.await.unwrap().unwrap_err().to_string(), RETIRED);
            assert!(runtime.is_running(SESSION));
            assert!(!successor.is_finished());
            assert!(stale_requests.try_recv().is_err());
            retired.assert_empty();
            finish_prompt(prompt);
            successor.await.unwrap().unwrap();
            replacement.assert_terminal("replacement", None);
            assert!(second.requests.try_recv().is_err());
            runtime.shutdown().await;
        })
        .await;
}

#[derive(Default)]
struct StreamFailure(Cell<Option<oneshot::Sender<()>>>);

impl AgentLogger for StreamFailure {
    fn debug(&self, _: &str, _: Option<&IndexMap<String, Opaque>>) {}
    fn info(&self, _: &str, _: Option<&IndexMap<String, Opaque>>) {}
    fn warn(&self, _: &str, _: Option<&IndexMap<String, Opaque>>) {}
    fn error(&self, message: &str, _: Option<&IndexMap<String, Opaque>>) {
        if message == "OpenCode SSE listener failed and will reconnect"
            && let Some(failed) = self.0.take()
        {
            let _ = failed.send(());
        }
    }
}

#[tokio::test(start_paused = true)]
async fn waits_for_the_turn_terminal_when_the_stream_fails_during_discovery() {
    LocalSet::new()
        .run_until(async {
            let mut endpoint = ScriptedEndpoint::new();
            let (failed, stream_failed) = oneshot::channel();
            let runtime = runtime_with_options(
                &[&endpoint.instance],
                OpenCodeRuntimeOptions {
                    logger: Some(Rc::new(StreamFailure(Cell::new(Some(failed))))),
                    ..Default::default()
                },
            );
            let provider = stream_for(&endpoint.instance);
            connect(&provider);
            let published = Published::default();
            let turn = spawn_resume(&runtime, discovery_request(&published, "discovery"));
            let discovery = endpoint.request(OpenCodeRequest::ProviderList).await;
            drop(provider);
            timeout(Duration::from_secs(2), stream_failed)
                .await
                .unwrap()
                .unwrap();
            assert!(!turn.is_finished());
            published.assert_empty();

            discovery.success(json!({"connected":[],"all":[]}));
            let prompt = endpoint.request(OpenCodeRequest::SessionPrompt).await;
            assert!(!turn.is_finished());
            finish_prompt(prompt);
            turn.await.unwrap().unwrap();
            published.assert_terminal("discovery", None);
            assert_eq!(endpoint.instance.client.subscriptions.borrow().len(), 2);
            runtime.shutdown().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn publishes_exactly_one_failure_when_a_provider_error_terminal_races_the_death() {
    LocalSet::new()
        .run_until(async {
            let mut endpoint = ScriptedEndpoint::new();
            let runtime = runtime(&[&endpoint.instance]);
            let published = Published::default();
            let turn = published.resume(&runtime, "running");
            let prompt = endpoint.request(OpenCodeRequest::SessionPrompt).await;
            let mut retired = endpoint.exit(&runtime).await;

            assert!(prompt.signal.aborted());
            prompt.success(response(&completion(
                "late-assistant",
                "late-user",
                Some(("ProviderError", "late error")),
            )));
            assert_eq!(turn.await.unwrap().unwrap_err().to_string(), EXITED);
            runtime.shutdown().await;
            published.assert_terminal("running", Some(EXITED));
            published.assert_text(&[]);
            assert!(retired.try_recv().is_err());
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn an_oversized_event_fails_all_active_turns_and_retires_the_shared_instance() {
    LocalSet::new()
        .run_until(async {
            let mut first = ScriptedEndpoint::new();
            let mut second = ScriptedEndpoint::new();
            let runtime = runtime(&[&first.instance, &second.instance]);
            let connected = br#"data: {"payload":{"type":"server.connected"}}"#;
            let limit = connected.len();
            let (chunks, stream) = mpsc::unbounded_channel();
            let stream = stream::unfold(stream, |mut stream| async move {
                stream
                    .recv()
                    .await
                    .map(|chunk| (Ok::<Vec<u8>, std::io::Error>(chunk), stream))
            });
            first
                .instance
                .client
                .event_stream
                .set(Some(read_sdk_events_with_limit(
                    stream,
                    AbortSignal::new(),
                    limit,
                )));
            chunks
                .send([connected.as_slice(), b"\n\n"].concat())
                .unwrap();

            let primary = Published::default();
            let primary_turn = primary.resume(&runtime, "primary");
            let primary_prompt = first.request(OpenCodeRequest::SessionPrompt).await;
            let peer = Published::default();
            let mut start = peer.start("peer");
            start.execution.chat_id = "peer-chat".to_owned();
            let peer_turn = spawn_local({
                let runtime = runtime.clone();
                async move {
                    runtime
                        .run_turn(OpenCodeResumeRequest {
                            agent_session_id: "peer-session".to_owned(),
                            start,
                        })
                        .await
                }
            });
            let peer_prompt = first.request(OpenCodeRequest::SessionPrompt).await;
            assert!(runtime.mark_temporarily_unavailable("synthetic cooldown".to_owned(), None));

            chunks.send(vec![b'x'; limit]).unwrap();
            chunks.send(vec![b'x']).unwrap();
            for (published, id, turn, prompt) in [
                (&primary, "primary", primary_turn, primary_prompt),
                (&peer, "peer", peer_turn, peer_prompt),
            ] {
                let failure = timeout(Duration::from_secs(2), turn)
                    .await
                    .unwrap()
                    .unwrap()
                    .unwrap_err();
                assert!(
                    error_of::<OpenCodeSseFrameTooLarge>(failure.as_ref()).is_some(),
                    "{failure}"
                );
                published.assert_terminal(id, Some(&failure.to_string()));
                assert!(prompt.signal.aborted());
            }
            assert_eq!(first.instance.closed.get(), 1);
            assert!(runtime.get_client_if_initialized().is_none());
            assert!(!runtime.is_temporarily_unavailable());
            assert!(second.instance.client.subscriptions.borrow().is_empty());

            let replacement = Published::default();
            let successor = replacement.resume(&runtime, "replacement");
            finish_prompt(second.request(OpenCodeRequest::SessionPrompt).await);
            successor.await.unwrap().unwrap();
            replacement.assert_terminal("replacement", None);
            assert_eq!(primary.terminal_count(), 1);
            assert_eq!(peer.terminal_count(), 1);
            runtime.shutdown().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn skips_quiescence_for_a_session_whose_provider_work_died_with_the_process() {
    LocalSet::new()
        .run_until(async {
            let mut first = ScriptedEndpoint::new();
            let mut second = ScriptedEndpoint::new();
            let runtime = runtime(&[&first.instance, &second.instance]);
            let previous = Published::default();
            let turn = previous.resume(&runtime, "running");
            let prompt = first.request(OpenCodeRequest::SessionPrompt).await;
            first.exit(&runtime).await;
            prompt.settle(Err(error("Error", "retired provider")));
            assert_eq!(turn.await.unwrap().unwrap_err().to_string(), EXITED);
            previous.assert_terminal("running", Some(EXITED));

            let replacement = Published::default();
            let successor = replacement.resume(&runtime, "replacement");
            finish_prompt(second.request(OpenCodeRequest::SessionPrompt).await);
            successor.await.unwrap().unwrap();
            assert!(second.requests.try_recv().is_err());
            replacement.assert_terminal("replacement", None);
            runtime.shutdown().await;
        })
        .await;
}

async fn stale_created_session(request_timeout: Option<Duration>) {
    let mut first = ScriptedEndpoint::new();
    let mut second = ScriptedEndpoint::new();
    let runtime = runtime_with_options(
        &[&first.instance, &second.instance],
        OpenCodeRuntimeOptions {
            request_timeout,
            ..Default::default()
        },
    );
    let start = Published::default();
    let admission = spawn_local({
        let runtime = runtime.clone();
        let start = start.start("stale");
        async move { runtime.start_session(start).await }
    });
    let create = first.request(OpenCodeRequest::SessionCreate).await;
    let mut retired = first.exit(&runtime).await;
    create.success(json!({"id":"late-session"}));
    assert_eq!(admission.await.unwrap().unwrap_err().to_string(), RETIRED);
    assert!(
        retired.try_recv().is_err(),
        "must not send delete to stale endpoint"
    );
    assert!(!runtime.is_temporarily_unavailable());
    assert!(!runtime.is_running("late-session"));
    start.assert_empty();
    assert!(Rc::ptr_eq(
        &runtime.get_client().await.unwrap(),
        &second.instance.instance.client
    ));
    delete_created_session(&mut second, "late-session").await;
    runtime.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn retains_a_created_session_for_the_replacement_when_cleanup_hits_the_dead_endpoint() {
    LocalSet::new().run_until(stale_created_session(None)).await;
}

#[tokio::test(start_paused = true)]
async fn never_arms_the_cooldown_when_stale_cleanup_deletion_would_hang() {
    LocalSet::new()
        .run_until(stale_created_session(Some(Duration::from_millis(60))))
        .await;
}

async fn compaction_in_flight(
    endpoint: &mut ScriptedEndpoint,
    runtime: &Rc<OpenCodeRuntime>,
    published: &Published,
) -> (JoinHandle<ExecutorResult<()>>, ObservedRequest) {
    let seed = Published::default();
    let seed_turn = seed.resume(runtime, "seed");
    finish_prompt(endpoint.request(OpenCodeRequest::SessionPrompt).await);
    seed_turn.await.unwrap().unwrap();
    seed.assert_terminal("seed", None);
    let execution = discovery_request(published, "compaction").execution;
    let compact = spawn_local({
        let runtime = runtime.clone();
        async move { runtime.compact(SESSION, execution).await }
    });
    endpoint
        .request(OpenCodeRequest::ProviderList)
        .await
        .success(json!([{"providerID":"provider","id":"model","variants":[{"id":"high"}]}]));
    let summarize = endpoint.request(OpenCodeRequest::SessionSummarize).await;
    assert_eq!(summarize.parameters["variant"], "high");
    (compact, summarize)
}

#[tokio::test(start_paused = true)]
async fn rejects_a_native_fork_while_the_source_session_is_running_a_compaction() {
    LocalSet::new()
        .run_until(async {
            let mut endpoint = ScriptedEndpoint::new();
            let runtime = runtime(&[&endpoint.instance]);
            let published = Published::default();
            let (compaction, summarize) =
                compaction_in_flight(&mut endpoint, &runtime, &published).await;
            let failure = timeout(
                Duration::from_millis(10),
                runtime.fork_session(SESSION, OpenCodeForkOptions::default(), None),
            )
            .await
            .unwrap()
            .unwrap_err();
            let failure = failure.downcast::<AgentIntegrationError>().unwrap();
            assert_eq!(
                failure.code,
                AgentIntegrationErrorCode::TRANSCRIPT_UNAVAILABLE
            );
            assert!(failure.retryable);
            assert_eq!(
                failure.details.unwrap().as_value(),
                &json!({"nativeForkReason":"not-settled"})
            );
            assert!(endpoint.requests.try_recv().is_err());
            endpoint.exit(&runtime).await;
            summarize.settle(Err(error("Error", EXITED)));
            assert_eq!(compaction.await.unwrap().unwrap_err().to_string(), EXITED);
            published.assert_terminal("compaction", Some(EXITED));
            runtime.shutdown().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn fails_a_manual_compaction_turn_once_when_the_server_dies_during_summarize() {
    LocalSet::new()
        .run_until(async {
            let mut endpoint = ScriptedEndpoint::new();
            let runtime = runtime(&[&endpoint.instance]);
            let published = Published::default();
            let (compaction, summarize) =
                compaction_in_flight(&mut endpoint, &runtime, &published).await;
            endpoint.exit(&runtime).await;
            assert!(summarize.signal.aborted());
            let failure = summarize.signal.abort_reason();
            summarize.settle(Err(failure.into()));
            assert_eq!(compaction.await.unwrap().unwrap_err().to_string(), EXITED);
            published.assert_terminal("compaction", Some(EXITED));
            published.assert_text(&[]);
            runtime.shutdown().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn a_disconnect_does_not_claim_the_process_died() -> ExecutorResult<()> {
    LocalSet::new()
        .run_until(async {
            let mut first = ScriptedEndpoint::new();
            *first.instance.termination.borrow_mut() =
                OpenCodeServerTermination::Error(crate::errors::shared_error(
                    "Error",
                    "Shared OpenCode service disconnected. Native work may continue or resume.",
                ));
            let runtime = runtime(&[&first.instance]);
            let previous = Published::default();
            let turn = previous.resume(&runtime, "running");
            let prompt = first.request(OpenCodeRequest::SessionPrompt).await;
            first.exit(&runtime).await;
            prompt.settle(Err(error("Error", "retired provider")));
            let message = turn.await?.err().ok_or("missing disconnect")?.to_string();
            assert!(message.contains("disconnected"));
            assert!(!message.contains("process terminated"));
            Ok(())
        })
        .await
}
