use std::time::Duration;

use garcon_agents_common::native_session::path_native_session::PathNativeSessionCodec;
use garcon_contract::{
    agent_integration::AgentSettingsEnvelope,
    chat_modes::ThinkingMode,
    transcript_seed::{NativeSeedPlacement, NativeSeedReceiptInput, create_native_seed_receipt},
};
use garcon_interface::{
    native_fork::{AgentNativeFork, AgentNativeForkOutcome, AgentNativeForkRequest},
    producer::AgentEstablishedSession,
    transcript::AgentChatReference,
};
use tokio::{
    task::JoinHandle,
    time::{advance, timeout},
};

use super::{super::super::forking::OpenCodeNativeForking, *};

const SOURCE: &str = "source-session";
const CHILD: &str = "forked-session";
const DIRECTORY: &str = "/project";

fn fork_request() -> AgentNativeForkRequest {
    let settings = AgentSettingsEnvelope {
        owner_id: "opencode".to_owned(),
        schema_version: 1,
        values: json!({}).into(),
    };
    AgentNativeForkRequest {
        expected_project_path: None,
        chat_id: "target-chat".to_owned(),
        project_path: DIRECTORY.to_owned(),
        model: "provider/model".to_owned(),
        permission_mode: PermissionMode::Default,
        thinking_mode: ThinkingMode::None,
        settings: settings.clone(),
        endpoint: None,
        signal: CancellationToken::new(),
        source: AgentChatReference {
            chat_id: "source-chat".to_owned(),
            agent_id: "opencode".to_owned(),
            agent_session_id: Some(SOURCE.to_owned()),
            project_path: DIRECTORY.to_owned(),
            model: "provider/model".to_owned(),
            native_session: None,
            carry_over_revision: "source".to_owned(),
            native_seed_receipt: None,
            settings,
        },
        at_user_input: false,
        prompted: false,
        prompted_tip_meta: None,
        provider_meta: None,
    }
}

fn facet(runtime: &Rc<OpenCodeRuntime>) -> OpenCodeNativeForking {
    OpenCodeNativeForking {
        runtime: runtime.clone(),
        native_sessions: Rc::new(PathNativeSessionCodec::new("opencode")),
        logger: runtime.logger.clone(),
    }
}

fn spawn_fork(
    runtime: &Rc<OpenCodeRuntime>,
    request: AgentNativeForkRequest,
) -> JoinHandle<ExecutorResult<AgentNativeForkOutcome>> {
    let forking = facet(runtime);
    spawn_local(async move { forking.fork(request, None).await })
}

fn assert_cancelled(result: ExecutorResult<AgentNativeForkOutcome>) {
    assert_eq!(
        result.unwrap_err().to_string(),
        AbortSignal::from_token(CancellationToken::new())
            .abort_reason()
            .to_string()
    );
}

fn point_fork_request() -> AgentNativeForkRequest {
    let mut request = fork_request();
    request.provider_meta = Some(json!({"entryId":"part-anchor"}).into());
    request
}

fn seeded_fork_request() -> AgentNativeForkRequest {
    let mut request = fork_request();
    request.source.native_seed_receipt = Some(
        create_native_seed_receipt(NativeSeedReceiptInput {
            agent_session_id: SOURCE,
            prefix: "SEED::",
            format: None,
            placement: NativeSeedPlacement::UserPrefix,
        })
        .unwrap(),
    );
    request
}

fn stored_seed() -> Value {
    json!([
        {"info":{"id":"user","role":"user","time":{"created":1000}},
         "parts":[{"id":"user-text","type":"text","text":"SEED::first prompt"}]},
        {"info":{"id":"assistant","role":"assistant","time":{"created":2000}},
         "parts":[{"id":"assistant-text","type":"text","text":"first reply"}]}
    ])
}

async fn fork_child_and_check_scope(endpoint: &mut ScriptedEndpoint) {
    let fork = endpoint.scoped_fork().await;
    assert_eq!(
        json!(fork.parameters),
        json!({"sessionID":SOURCE,"directory":DIRECTORY})
    );
    fork.child();
    let permission = endpoint.request(OpenCodeRequest::SessionUpdate).await;
    assert_eq!(permission.parameters["sessionID"], CHILD);
    assert_eq!(permission.parameters["directory"], DIRECTORY);
    permission.success(json!({}));
}

async fn child_history(endpoint: &mut ScriptedEndpoint) -> ObservedRequest {
    let get = endpoint.request(OpenCodeRequest::SessionGet).await;
    assert_eq!(
        json!(get.parameters),
        json!({"sessionID":CHILD,"directory":DIRECTORY})
    );
    get.success(json!({"directory":DIRECTORY}));
    let messages = endpoint.request(OpenCodeRequest::SessionMessages).await;
    assert_eq!(
        json!(messages.parameters),
        json!({"sessionID":CHILD,"directory":DIRECTORY})
    );
    messages
}

async fn delete_scoped_child(endpoint: &mut ScriptedEndpoint) {
    let deletion = endpoint.delete_child().await;
    assert_eq!(
        json!(deletion.parameters),
        json!({"sessionID":CHILD,"directory":DIRECTORY})
    );
    deletion.success(json!(true));
}

#[tokio::test(start_paused = true)]
async fn deletes_a_native_child_before_surfacing_post_start_admission_cancellation() {
    LocalSet::new()
        .run_until(async {
            let mut endpoint = ScriptedEndpoint::new();
            let runtime = runtime(&[&endpoint.instance]);
            let request = fork_request();
            let signal = request.signal.clone();
            let outcome = spawn_fork(&runtime, request);
            let provider_fork = endpoint.scoped_fork().await;
            signal.cancel();
            assert!(!provider_fork.signal.aborted());
            assert!(!outcome.is_finished());
            assert!(endpoint.requests.try_recv().is_err());
            provider_fork.child();
            let deletion = endpoint.delete_child().await;
            assert!(!outcome.is_finished());
            assert_eq!(deletion.parameters["directory"], DIRECTORY);
            deletion.success(json!(true));
            assert_cancelled(outcome.await.unwrap());
            assert!(endpoint.requests.try_recv().is_err());
            runtime.shutdown().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn preserves_admission_cancellation_during_boundary_lookup() {
    LocalSet::new()
        .run_until(async {
            let mut endpoint = ScriptedEndpoint::new();
            let runtime = runtime(&[&endpoint.instance]);
            let request = point_fork_request();
            let signal = request.signal.clone();
            let outcome = spawn_fork(&runtime, request);
            let lookup = endpoint.request(OpenCodeRequest::SessionMessages).await;
            assert_eq!(
                json!(lookup.parameters),
                json!({"sessionID":SOURCE,"directory":DIRECTORY})
            );
            signal.cancel();
            assert!(lookup.signal.aborted());
            let failure = lookup.signal.abort_reason();
            lookup.settle(Err(failure.into()));
            assert_cancelled(outcome.await.unwrap());
            assert!(endpoint.requests.try_recv().is_err());
            runtime.shutdown().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn rejects_boundary_admission_during_cold_startup_without_later_reading_or_forking() {
    LocalSet::new()
        .run_until(async {
            let mut endpoint = ScriptedEndpoint::new();
            let instance = endpoint.instance.instance.clone();
            let (started, wait_started) = oneshot::channel();
            let (ready, wait_ready) = oneshot::channel::<()>();
            let startup = RefCell::new(Some((started, wait_ready)));
            let runtime = OpenCodeRuntime::new(OpenCodeRuntimeOptions {
                create_instance: Some(Rc::new(move |launch| {
                    let signal = launch.signal;
                    let (started, wait_ready) = startup.take().unwrap();
                    let instance = instance.clone();
                    async move {
                        assert!(started.send(signal).is_ok());
                        wait_ready.await?;
                        Ok(instance)
                    }
                    .boxed_local()
                })),
                ..Default::default()
            });
            let request = point_fork_request();
            let signal = request.signal.clone();
            let outcome = spawn_fork(&runtime, request);
            let startup = wait_started.await.unwrap();
            signal.cancel();
            assert_cancelled(
                timeout(Duration::from_millis(25), outcome)
                    .await
                    .unwrap()
                    .unwrap(),
            );
            assert!(!startup.aborted());
            ready.send(()).unwrap();
            runtime.get_client().await.unwrap();
            assert!(endpoint.requests.try_recv().is_err());
            runtime.shutdown().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn preserves_cancellation_when_boundary_lookup_resolves_without_a_usable_anchor() {
    LocalSet::new()
        .run_until(async {
            let mut endpoint = ScriptedEndpoint::new();
            let runtime = runtime(&[&endpoint.instance]);
            let request = point_fork_request();
            let signal = request.signal.clone();
            let outcome = spawn_fork(&runtime, request);
            let lookup = endpoint.request(OpenCodeRequest::SessionMessages).await;
            signal.cancel();
            lookup.success(json!([]));
            assert_cancelled(outcome.await.unwrap());
            assert!(endpoint.requests.try_recv().is_err());
            runtime.shutdown().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn deletes_the_forked_session_when_receipt_retargeting_fails_after_the_fork() {
    LocalSet::new()
        .run_until(async {
            let mut endpoint = ScriptedEndpoint::new();
            let runtime = runtime(&[&endpoint.instance]);
            let outcome = spawn_fork(&runtime, seeded_fork_request());
            fork_child_and_check_scope(&mut endpoint).await;
            endpoint
                .request(OpenCodeRequest::SessionGet)
                .await
                .fail("fork history unavailable");
            delete_scoped_child(&mut endpoint).await;
            assert_eq!(
                outcome.await.unwrap().unwrap_err().to_string(),
                "fork history unavailable"
            );
            assert!(endpoint.requests.try_recv().is_err());
            runtime.shutdown().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn keeps_shutdown_from_closing_the_endpoint_before_failed_receipt_retargeting_deletes_the_child()
 {
    LocalSet::new()
        .run_until(async {
            let mut endpoint = ScriptedEndpoint::new();
            let runtime = runtime_with_options(
                &[&endpoint.instance],
                OpenCodeRuntimeOptions {
                    shutdown_native_fork_grace: Some(Duration::from_millis(100)),
                    ..Default::default()
                },
            );
            let outcome = spawn_fork(&runtime, seeded_fork_request());
            fork_child_and_check_scope(&mut endpoint).await;
            let messages = child_history(&mut endpoint).await;
            let mut shutdown = runtime.shutdown();
            advance(Duration::from_millis(25)).await;
            assert!(futures::poll!(&mut shutdown).is_pending());
            assert_eq!(endpoint.instance.closed.get(), 0);
            assert!(endpoint.requests.try_recv().is_err());
            messages.fail("fork history unavailable");
            let deletion = endpoint.delete_child().await;
            assert_eq!(endpoint.instance.closed.get(), 0);
            assert_eq!(deletion.parameters["directory"], DIRECTORY);
            deletion.success(json!(true));
            assert_eq!(
                outcome.await.unwrap().unwrap_err().to_string(),
                "fork history unavailable"
            );
            shutdown.await;
            assert_eq!(endpoint.instance.closed.get(), 1);
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn retargets_a_preserved_seed_receipt_onto_the_forked_session() {
    LocalSet::new()
        .run_until(async {
            let mut endpoint = ScriptedEndpoint::new();
            let runtime = runtime(&[&endpoint.instance]);
            let request = seeded_fork_request();
            let mut receipt = request.source.native_seed_receipt.clone().unwrap();
            receipt.agent_session_id = CHILD.to_owned();
            let outcome = spawn_fork(&runtime, request);
            fork_child_and_check_scope(&mut endpoint).await;
            child_history(&mut endpoint).await.success(stored_seed());
            let AgentNativeForkOutcome::Materialized { session } = outcome.await.unwrap().unwrap()
            else {
                panic!("fork did not materialize")
            };
            assert_eq!(session.agent_session_id, CHILD);
            assert_eq!(session.native_seed_receipt, Some(receipt));
            assert!(endpoint.requests.try_recv().is_err());
            runtime.shutdown().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn rejects_late_fork_replies_after_process_replacement() {
    LocalSet::new()
        .run_until(async {
            let replies = [
                (
                    OpenCodeRequest::SessionFork,
                    json!({"id":CHILD,"directory":DIRECTORY}),
                ),
                (OpenCodeRequest::SessionUpdate, json!({})),
                (OpenCodeRequest::SessionGet, json!({"directory":DIRECTORY})),
                (OpenCodeRequest::SessionMessages, stored_seed()),
            ];
            for (index, (stage, reply)) in replies.iter().enumerate() {
                let mut first = ScriptedEndpoint::new();
                let mut second = ScriptedEndpoint::new();
                let runtime = runtime(&[&first.instance, &second.instance]);
                let outcome = spawn_fork(&runtime, seeded_fork_request());
                first.check_source().await;
                for (operation, data) in &replies[..index] {
                    first.request(*operation).await.success(data.clone());
                }
                let pending = first.request(*stage).await;
                let mut retired = first.exit(&runtime).await;
                runtime.get_client().await.unwrap();
                pending.success(reply.clone());
                delete_scoped_child(&mut second).await;
                let failure = outcome.await.unwrap().unwrap_err();
                assert!(
                    failure.to_string().contains("retired"),
                    "{stage:?}: {failure}"
                );
                assert!(retired.try_recv().is_err());
                assert!(second.requests.try_recv().is_err());
                runtime.shutdown().await;
            }
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn deletes_the_child_when_successful_seed_loading_races_admission_cancellation() {
    LocalSet::new()
        .run_until(async {
            let mut endpoint = ScriptedEndpoint::new();
            let runtime = runtime(&[&endpoint.instance]);
            let request = seeded_fork_request();
            let signal = request.signal.clone();
            let outcome = spawn_fork(&runtime, request);
            fork_child_and_check_scope(&mut endpoint).await;
            let messages = child_history(&mut endpoint).await;
            signal.cancel();
            messages.success(stored_seed());
            delete_scoped_child(&mut endpoint).await;
            assert_cancelled(outcome.await.unwrap());
            assert!(endpoint.requests.try_recv().is_err());
            runtime.shutdown().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn deletes_the_forked_session_on_discard() {
    LocalSet::new()
        .run_until(async {
            let mut endpoint = ScriptedEndpoint::new();
            let runtime = runtime(&[&endpoint.instance]);
            runtime.get_client().await.unwrap();
            let forking = facet(&runtime);
            let outcome = spawn_local(async move {
                forking
                    .discard(
                        AgentEstablishedSession {
                            agent_session_id: CHILD.to_owned(),
                            native_session: None,
                            native_seed_receipt: None,
                        },
                        CancellationToken::new(),
                        None,
                    )
                    .await
            });
            let deletion = endpoint.delete_child().await;
            assert_eq!(json!(deletion.parameters), json!({"sessionID":CHILD}));
            deletion.success(json!(true));
            outcome.await.unwrap().unwrap();
            assert!(endpoint.requests.try_recv().is_err());
            runtime.shutdown().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn fork_rejects_a_tip_advanced_by_another_client() -> Result<(), Box<dyn std::error::Error>> {
    LocalSet::new().run_until(async {
        let mut endpoint = ScriptedEndpoint::new();
        let runtime = runtime(&[&endpoint.instance]);
        let outcome = spawn_fork(&runtime, point_fork_request());
        endpoint.request(OpenCodeRequest::SessionMessages).await.success(json!([
            {"info":{"id":"selected","role":"assistant","time":{"completed":2}},"parts":[{"id":"part-anchor"}]}
        ]));
        let request = endpoint.scoped_fork().await;
        assert!(!request.parameters.contains_key("messageID"));
        request.success(json!({"id":CHILD,"directory":DIRECTORY,"fork":{"sessionID":SOURCE,"boundary":{"type":"through","messageID":"later"}}}));
        delete_scoped_child(&mut endpoint).await;
        let Err(failure) = outcome.await? else {return Err("unexpected fork".into())};
        assert_eq!(failure.to_string(), "The selected ledger row has no provider-native fork position");
        runtime.shutdown().await;
        Ok(())
    }).await
}

#[tokio::test(start_paused = true)]
async fn fork_refuses_a_moved_source_before_dispatch() -> Result<(), Box<dyn std::error::Error>> {
    LocalSet::new()
        .run_until(async {
            let mut endpoint = ScriptedEndpoint::new();
            let runtime = runtime(&[&endpoint.instance]);
            let outcome = spawn_fork(&runtime, fork_request());
            let source = endpoint.request(OpenCodeRequest::SessionGet).await;
            assert_eq!(source.parameters["sessionID"], SOURCE);
            source.success(json!({"directory":"/another"}));
            assert!(outcome.await?.is_err());
            assert!(endpoint.requests.try_recv().is_err());
            runtime.shutdown().await;
            Ok(())
        })
        .await
}

#[tokio::test(start_paused = true)]
async fn fork_discards_a_misplaced_child_before_permission_update()
-> Result<(), Box<dyn std::error::Error>> {
    LocalSet::new()
        .run_until(async {
            let mut endpoint = ScriptedEndpoint::new();
            let runtime = runtime(&[&endpoint.instance]);
            let outcome = spawn_fork(&runtime, fork_request());
            endpoint
                .scoped_fork()
                .await
                .success(json!({"id":CHILD,"directory":"/another"}));
            delete_scoped_child(&mut endpoint).await;
            assert!(outcome.await?.is_err());
            assert!(endpoint.requests.try_recv().is_err());
            runtime.shutdown().await;
            Ok(())
        })
        .await
}
