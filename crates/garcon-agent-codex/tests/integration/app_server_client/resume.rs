use super::*;
use garcon_agents_common::execution::provider_proxy::testing::TestProxy;
use garcon_contract::provider_proxy::ProviderProxyPolicy;

use garcon_agent_codex::runtime_types::{CodexProviderConfig, CodexResumeRequest};
use garcon_contract::chat_types::CompactionTrigger;
use indexmap::IndexMap;
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::Command,
    sync::mpsc::{UnboundedReceiver, unbounded_channel},
};

use crate::admission::{Admission, assert_matches_receipt, cancellation_cases};

fn single_lookup_proxy() -> Rc<TestProxy> {
    Rc::new(TestProxy::new(|call| {
        if call > 1 {
            return Err("unexpected proxy lookup".into());
        }
        Ok(ProviderProxyPolicy::Direct)
    }))
}

#[tokio::test]
async fn custom_inherit_bypasses_native_lookup_and_native_failure_prevents_creation() {
    use garcon_contract::{agent_execution::AgentEndpointSelection, api_providers::ApiProtocol};

    LocalSet::new()
        .run_until(async {
            let reader = Rc::new(TestProxy::new(|_| Err("unexpected proxy lookup".into())));
            let mut options = CodexAppServerRuntimeOptions::new(
                Rc::new(|_, _, proxy| {
                    assert_eq!(proxy, ProviderProxyPolicy::Inherit);
                    Err("custom client reached".into())
                }),
                Rc::new(String::new),
            );
            options.proxy = reader.clone();
            let runtime = CodexAppServerRuntime::new(options);
            let endpoint = AgentEndpointSelection {
                api_provider_id: "synthetic".into(),
                endpoint_id: "endpoint".into(),
                provider_label: "Synthetic".into(),
                protocol: ApiProtocol::OpenAiCompatible,
                base_url: "https://synthetic.invalid".into(),
                model: "synthetic-model".into(),
                is_local: false,
                capabilities: None,
                headers: IndexMap::new(),
                credential: None,
                proxy: ProviderProxyPolicy::Inherit,
            };
            for (endpoint, expected, calls) in [
                (Some(endpoint), "custom client reached", 0),
                (None, "unexpected proxy lookup", 1),
            ] {
                let (mut execution, _events) = request(std::path::Path::new("/synthetic"), "start");
                execution.endpoint = endpoint;
                let error = runtime
                    .start_session(CodexStartRequest {
                        execution,
                        on_session_activated: None,
                    })
                    .await
                    .unwrap_err();
                assert_eq!(error.to_string(), expected);
                assert_eq!(reader.calls(), calls);
            }
            runtime.shutdown().await.unwrap();
        })
        .await;
}

fn request(
    path: &std::path::Path,
    run_id: &str,
) -> (CodexExecutionRequest, UnboundedReceiver<AgentRuntimeEvent>) {
    let (publish, events) = unbounded_channel();
    let operation = codex_operation(
        "chat",
        run_id,
        Rc::new(move |event| {
            let _ = publish.send(event);
        }),
    );
    (
        CodexExecutionRequest {
            activation: ThreadActivationSettings {
                model: "synthetic-model".into(),
                project_path: path.to_str().unwrap().into(),
                permission_mode: PermissionMode::Default,
                speed: None,
                codex_config: None,
            },
            thinking_mode: None,
            endpoint: None,
            client_message_id: Some(format!("input-{run_id}")),
            admission: None,
            command: "Synthetic prompt.".into(),
            images: vec![],
            env_overrides: None,
            operation,
        },
        events,
    )
}

async fn completed(
    events: &mut UnboundedReceiver<AgentRuntimeEvent>,
    run_id: &str,
) -> Vec<ChatMessage> {
    tokio::time::timeout(Duration::from_secs(3), async {
        let mut messages = Vec::new();
        let mut steerable = 0;
        loop {
            match events.recv().await.unwrap() {
                AgentRuntimeEvent::Steerable => steerable += 1,
                AgentRuntimeEvent::Rows { rows } => {
                    messages.extend(rows.into_iter().map(|row| row.message))
                }
                AgentRuntimeEvent::RunEnded {
                    run_id: actual,
                    outcome,
                    ..
                } => {
                    assert_eq!(actual, run_id);
                    assert!(matches!(outcome, ProviderRunOutcome::Finished { .. }));
                    assert_eq!(steerable, 1);
                    return messages;
                }
                _ => panic!("unexpected runtime event"),
            }
        }
    })
    .await
    .expect("terminal deadline")
}

async fn wait_for_request(fixture: &Fixture, method: &str) {
    tokio::time::timeout(Duration::from_secs(6), async {
        while !fixture.trace.exists()
            || !fixture
                .frames()
                .iter()
                .any(|frame| frame["method"] == method)
        {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("Codex did not start {method}"));
}

#[tokio::test]
async fn tlv5_l07_07_a_refused_same_chat_start_preserves_the_established_codex_writer() {
    LocalSet::new()
        .run_until(async {
            let fixture = Rc::new(Fixture::new(FIXTURE));
            let root = fixture._directory.path();
            let native_path = root.join("rollout.jsonl");
            let release = root.join("release-steer");
            tokio::fs::write(&native_path, "{}\n").await.unwrap();
            let factory = {
                let fixture = fixture.clone();
                let release = release.to_str().unwrap().to_owned();
                Rc::new(
                    move |overrides: Option<IndexMap<String, String>>,
                          _: Option<&garcon_agent_codex::runtime_types::CodexProviderConfig>, _| {
                        let refusal = overrides.is_some_and(|values| values.contains_key("FIXTURE_START_REFUSAL"));
                        let mut options = fixture.options(if refusal { "start-refusal" } else { "managed-steer-terminal" });
                        options.env.insert("SYNTHETIC_CODEX_NATIVE_PATH".into(), native_path.to_str().unwrap().into());
                        options.env.insert("SYNTHETIC_CODEX_STEER_RELEASE".into(), release.clone());
                        Ok(CodexAppServerClient::new(options))
                    },
                )
            };
            let runtime = CodexAppServerRuntime::new(CodexAppServerRuntimeOptions::new(
                factory,
                Rc::new(|| "synthetic-occurrence".into()),
            ));
            let (execution, mut original_events) = request(root, "original");
            runtime.start_session(CodexStartRequest { execution, on_session_activated: None }).await.unwrap();
            let retained = runtime.capture_steer_target("thread").unwrap();

            let (mut execution, mut attempted_events) = request(root, "attempt");
            execution.env_overrides = Some(IndexMap::from([("FIXTURE_START_REFUSAL".into(), "1".into())]));
            let error = runtime.start_session(CodexStartRequest {
                execution, on_session_activated: None,
            }).await.expect_err("replacement must fail");
            assert!(error.to_string().contains("Synthetic thread start refusal"));
            assert!(matches!(attempted_events.try_recv().unwrap(), AgentRuntimeEvent::RunEnded {
                ref run_id, outcome: ProviderRunOutcome::Failed { .. }, ..
            } if run_id == "attempt"));
            assert!(attempted_events.try_recv().is_err());
            assert!(runtime.is_running("thread"));

            tokio::fs::write(&release, "").await.unwrap();
            assert_eq!(runtime.steer(RuntimeSteerRequest {
                chat_id: "chat".into(),
                project_path: root.to_str().unwrap().into(),
                agent_session_id: "thread".into(),
                native_session: None,
                target: Some(retained),
                input: "Synthetic continuation".into(),
                question_reply: None,
                client_message_id: "steer-old-source".into(),
                prepare_delivery: Rc::new(|| async { Ok(()) }.boxed_local()),
            }).await.unwrap(), AgentSteerResult::Accepted);
            let rows = completed(&mut original_events, "original").await;
            assert!(matches!(rows.as_slice(), [ChatMessage::Assistant(message)] if message.content == "Final answer."));
            assert_eq!(fixture.frames().iter().filter(|frame| frame["method"] == "turn/start").count(), 1);
            runtime.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn tlv5_l07_07_a_pinned_same_chat_start_refusal_keeps_the_held_codex_turn_live() {
    LocalSet::new()
        .run_until(async {
            tokio::time::timeout(Duration::from_secs(30), async {
                let home = tempdir().unwrap();
                let root = home.path().canonicalize().unwrap();
                let mut model = Command::new("bun")
                    .arg(concat!(
                        env!("CARGO_MANIFEST_DIR"),
                        "/tests/oracles/pinned-held-model.ts"
                    ))
                    .stdin(std::process::Stdio::piped())
                    .stdout(std::process::Stdio::piped())
                    .kill_on_drop(true)
                    .spawn()
                    .unwrap();
                let mut control = model.stdin.take().unwrap();
                let mut barrier = BufReader::new(model.stdout.take().unwrap()).lines();
                let base_url = barrier
                    .next_line()
                    .await
                    .unwrap()
                    .expect("scripted model URL");
                assert!(base_url.starts_with("http://127.0.0.1:"));
                tokio::fs::write(
                    root.join("config.toml"),
                    format!(
                        r#"model_provider = "scripted"
[model_providers.scripted]
name = "scripted"
base_url = "{base_url}"
wire_api = "responses"
[features]
plugins = false
"#,
                    ),
                )
                .await
                .unwrap();
                let runtime = CodexAppServerRuntime::new(CodexAppServerRuntimeOptions::new(
                    Rc::new({
                        let home = root.to_str().unwrap().to_owned();
                        move |_, _, _| {
                            Ok(CodexAppServerClient::new(super::pinned::pinned_options(
                                &home,
                            )))
                        }
                    }),
                    Rc::new(|| "synthetic-occurrence".into()),
                ));

                let (execution, mut original_events) = request(&root, "original");
                let started = runtime
                    .start_session(CodexStartRequest {
                        execution,
                        on_session_activated: None,
                    })
                    .await
                    .unwrap();
                assert_eq!(barrier.next_line().await.unwrap().as_deref(), Some("held"));

                let (mut execution, mut attempted_events) = request(&root, "refused");
                execution.activation.codex_config = Some(CodexProviderConfig {
                    config: serde_json::Map::from_iter([(
                        "model_provider".into(),
                        json!("unknown-synthetic-provider"),
                    )]),
                    ..Default::default()
                });
                let error = runtime
                    .start_session(CodexStartRequest {
                        execution,
                        on_session_activated: None,
                    })
                    .await
                    .expect_err("the pinned app-server must refuse thread/start");
                let rpc = error
                    .downcast_ref::<CodexAppServerRpcError>()
                    .expect("native RPC refusal");
                assert!(
                    rpc.message.contains("unknown-synthetic-provider"),
                    "{rpc:?}"
                );
                assert!(
                    matches!(attempted_events.try_recv().unwrap(), AgentRuntimeEvent::RunEnded {
                    ref run_id, outcome: ProviderRunOutcome::Failed { .. }, ..
                } if run_id == "refused")
                );
                assert!(attempted_events.try_recv().is_err());
                assert!(runtime.is_running(&started.agent_session_id));

                control.write_all(b"release\n").await.unwrap();
                let rows = completed(&mut original_events, "original").await;
                assert!(matches!(rows.as_slice(), [ChatMessage::Assistant(message)]
                    if message.content == "Synthetic retained Codex reply"));
                control.write_all(b"settled\n").await.unwrap();
                drop(control);
                assert!(model.wait().await.unwrap().success());
                runtime.shutdown().await.unwrap();
            })
            .await
            .expect("pinned same-chat refusal deadline");
        })
        .await;
}

#[tokio::test]
async fn abort_during_native_path_discovery_matches_the_original_receipt() {
    LocalSet::new()
        .run_until(async {
            for (reason, receipt) in cancellation_cases() {
                let fixture = Rc::new(Fixture::new(FIXTURE));
                let root = fixture._directory.path();
                let release = root.join("release-discovery");
                let factory = {
                    let fixture = fixture.clone();
                    let release = release.to_str().unwrap().to_owned();
                    Rc::new(
                        move |_,
                              _: Option<
                            &garcon_agent_codex::runtime_types::CodexProviderConfig,
                        >,
                              _| {
                            let mut options = fixture.options("held-discovery");
                            options.env.insert(
                                "SYNTHETIC_CODEX_DISCOVERY_RELEASE".into(),
                                release.clone(),
                            );
                            Ok(CodexAppServerClient::new(options))
                        },
                    )
                };
                let runtime = CodexAppServerRuntime::new(CodexAppServerRuntimeOptions::new(
                    factory,
                    Rc::new(|| "synthetic-occurrence".into()),
                ));
                let (mut execution, mut events) = request(root, "resume");
                let admission = Rc::new(Admission::new(reason));
                execution.admission = Some(admission.clone());
                let resume = tokio::task::spawn_local({
                    let runtime = runtime.clone();
                    let native_path = root.join("moved.jsonl").to_str().unwrap().to_owned();
                    async move {
                        runtime
                            .run_turn(CodexResumeRequest {
                                execution,
                                agent_session_id: "thread".into(),
                                native_path: Some(native_path),
                            })
                            .await
                    }
                });
                wait_for_request(&fixture, "thread/list").await;
                admission.signal.cancel();
                assert!(
                    !resume.is_finished(),
                    "discovery is allowed to settle in the original"
                );
                tokio::fs::write(release, b"").await.unwrap();
                let error = tokio::time::timeout(Duration::from_secs(6), resume)
                    .await
                    .unwrap()
                    .unwrap()
                    .unwrap_err();
                assert_matches_receipt(error.as_ref(), &receipt);
                assert!(events.try_recv().is_err());
                assert!(
                    !fixture
                        .frames()
                        .iter()
                        .any(|frame| frame["method"] == "thread/resume")
                );
                runtime.shutdown().await.unwrap();
            }
        })
        .await;
}

#[tokio::test]
async fn abort_while_waiting_for_an_interrupted_writer_matches_the_original_receipt() {
    LocalSet::new()
        .run_until(async {
            for (reason, receipt) in cancellation_cases() {
                let fixture = Rc::new(Fixture::new(FIXTURE));
                let root = fixture._directory.path();
                let native = root.join("rollout.jsonl");
                tokio::fs::write(&native, b"{}\n").await.unwrap();
                let release = root.join("release-interrupt");
                let factory = {
                    let fixture = fixture.clone();
                    let release = release.to_str().unwrap().to_owned();
                    let native = native.to_str().unwrap().to_owned();
                    Rc::new(
                        move |_,
                              _: Option<
                            &garcon_agent_codex::runtime_types::CodexProviderConfig,
                        >,
                              _| {
                            let mut options = fixture.options("held-turn");
                            options
                                .env
                                .insert("SYNTHETIC_CODEX_NATIVE_PATH".into(), native.clone());
                            options.env.insert(
                                "SYNTHETIC_CODEX_INTERRUPT_RELEASE".into(),
                                release.clone(),
                            );
                            Ok(CodexAppServerClient::new(options))
                        },
                    )
                };
                let runtime = CodexAppServerRuntime::new(CodexAppServerRuntimeOptions::new(
                    factory,
                    Rc::new(|| "synthetic-occurrence".into()),
                ));
                let (execution, _events) = request(root, "initial");
                runtime
                    .start_session(CodexStartRequest {
                        execution,
                        on_session_activated: None,
                    })
                    .await
                    .unwrap();
                let interrupt = tokio::task::spawn_local({
                    let runtime = runtime.clone();
                    async move { runtime.abort("thread").await }
                });
                wait_for_request(&fixture, "turn/interrupt").await;
                for reuse_writer in [true, false] {
                    let (mut execution, mut events) = request(root, "next");
                    if !reuse_writer {
                        execution.env_overrides = Some(IndexMap::from([(
                            "FIXTURE_SOURCE".into(),
                            "replacement".into(),
                        )]));
                    }
                    let admission = Rc::new(Admission::new(reason));
                    execution.admission = Some(admission.clone());
                    let mut resume = std::pin::pin!(runtime.run_turn(CodexResumeRequest {
                        execution,
                        agent_session_id: "thread".into(),
                        native_path: None,
                    }));
                    assert!(futures::poll!(&mut resume).is_pending());
                    tokio::time::timeout(
                        Duration::from_secs(6),
                        admission.second_signal_read.notified(),
                    )
                    .await
                    .unwrap();
                    admission.signal.cancel();
                    let error = tokio::time::timeout(Duration::from_secs(6), resume)
                        .await
                        .unwrap()
                        .unwrap_err();
                    assert_matches_receipt(error.as_ref(), &receipt);
                    assert!(events.try_recv().is_err());
                }
                assert_eq!(
                    fixture
                        .frames()
                        .iter()
                        .filter(|frame| frame["method"] == "turn/start")
                        .count(),
                    1
                );
                tokio::fs::write(release, b"").await.unwrap();
                assert!(
                    tokio::time::timeout(Duration::from_secs(6), interrupt)
                        .await
                        .unwrap()
                        .unwrap()
                );
                runtime.shutdown().await.unwrap();
            }
        })
        .await;
}

#[tokio::test]
async fn resume_reconciles_a_missing_path_and_reuses_the_writer_for_compaction() {
    LocalSet::new().run_until(async {
        let fixture = Rc::new(Fixture::new(FIXTURE));
        let root = fixture._directory.path();
        let actual_path = root.join("moved.jsonl").to_str().unwrap().to_owned();
        let old_path = root.join("absent.jsonl").to_str().unwrap().to_owned();
        tokio::fs::write(&actual_path, r#"{"type":"session_meta","timestamp":"2026-02-21T10:00:00.000Z","payload":{"id":"thread"}}"# .to_owned() + "\n")
            .await
            .unwrap();
        let factory = {
            let fixture = fixture.clone();
            let native_path = actual_path.clone();
            Rc::new(move |_, _: Option<&garcon_agent_codex::runtime_types::CodexProviderConfig>, _| {
                let mut options = fixture.options("managed-resume");
                options.env.insert("SYNTHETIC_CODEX_NATIVE_PATH".into(), native_path.clone());
                Ok(CodexAppServerClient::new(options))
            })
        };
        let clock = Rc::new(ManualClock::new(0));
        let mut options = CodexAppServerRuntimeOptions::new(factory, Rc::new(|| "synthetic-occurrence".into()));
        let reader = single_lookup_proxy();
        options.proxy = reader.clone();
        options.clock = clock.clone();
        options.retained_source_idle_ms = 10;
        options.retained_source_purge_interval_ms = 5;
        let runtime = CodexAppServerRuntime::new(options);

        let (execution, mut events) = request(root, "resume");
        runtime.run_turn(CodexResumeRequest {
            execution, agent_session_id: "thread".into(), native_path: Some(old_path),
        }).await.unwrap();
        assert!(matches!(completed(&mut events, "resume").await.as_slice(), [ChatMessage::Assistant(_)]));
        let (execution, mut events) = request(root, "compaction");
        runtime.compact(CodexResumeRequest {
            execution, agent_session_id: "thread".into(), native_path: Some(actual_path.clone()),
        }).await.unwrap();
        let messages = completed(&mut events, "compaction").await;
        assert!(matches!(messages.as_slice(), [ChatMessage::Compaction(message)] if message.trigger == CompactionTrigger::Manual), "compaction must carry the manual trigger");
        assert_eq!(runtime.source_endpoint_id("thread"), Some(None));
        assert_eq!(reader.calls(), 1);
        clock.set(10);
        runtime.start_purge_timer();
        tokio::time::timeout(Duration::from_secs(3), async {
            while runtime.source_endpoint_id("thread").is_some() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        }).await.expect("retained writer is reclaimed after the idle deadline");
        runtime.shutdown().await.unwrap();

        let frames = fixture.frames();
        let requests: Vec<_> = frames.iter().filter_map(|frame| frame["method"].as_str()).collect();
        assert_eq!(requests.iter().filter(|&&method| method == "initialize").count(), 2);
        assert_eq!(requests.iter().filter(|&&method| method == "thread/resume").count(), 1);
        let resume = frames.iter().find(|frame| frame["method"] == "thread/resume").unwrap();
        assert_eq!(resume["params"]["path"], actual_path);
        assert_eq!(resume["params"]["excludeTurns"], true);
    }).await;
}

#[tokio::test]
async fn fresh_compaction_keeps_provider_owned_effort() {
    LocalSet::new()
        .run_until(async {
            let fixture = Rc::new(Fixture::new(FIXTURE));
            let root = fixture._directory.path();
            let factory = {
                let fixture = fixture.clone();
                Rc::new(move |_, _: Option<&CodexProviderConfig>, _| {
                    Ok(CodexAppServerClient::new(fixture.options("managed-resume")))
                })
            };
            let runtime = CodexAppServerRuntime::new(CodexAppServerRuntimeOptions::new(
                factory,
                Rc::new(|| "synthetic-occurrence".into()),
            ));
            let (mut execution, mut events) = request(root, "compact");
            let defaults = execution.thread_configuration();
            execution.thinking_mode = Some(ThinkingMode::Low);
            runtime
                .compact(CodexResumeRequest {
                    execution,
                    agent_session_id: "thread".into(),
                    native_path: None,
                })
                .await
                .unwrap();
            completed(&mut events, "compact").await;
            runtime
                .update_session_settings("thread", None, &defaults)
                .await
                .unwrap();
            assert_eq!(runtime.source_endpoint_id("thread"), Some(None));
            runtime.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn retained_resume_reserves_the_writer_before_yielding() {
    assert_retained_operation_reserves_the_writer("resume", false).await;
}

#[tokio::test]
async fn retained_compaction_reserves_the_writer_before_yielding() {
    assert_retained_operation_reserves_the_writer("compaction", true).await;
}

#[derive(Default)]
struct StartObserver {
    started: Cell<bool>,
    checked: tokio::sync::Notify,
    signal: tokio_util::sync::CancellationToken,
}

#[async_trait::async_trait(?Send)]
impl garcon_interface::execution::AgentExecutionAdmission for StartObserver {
    fn signal(&self) -> &tokio_util::sync::CancellationToken {
        self.checked.notify_one();
        &self.signal
    }

    async fn mark_started(&self) -> garcon_interface::resources::ExecutorResult<()> {
        assert!(!self.started.replace(true));
        Ok(())
    }
}

async fn assert_retained_operation_reserves_the_writer(run_id: &str, compact: bool) {
    LocalSet::new()
        .run_until(async {
            let fixture = Rc::new(Fixture::new(FIXTURE));
            let root = fixture._directory.path();
            let path = root.join("rollout.jsonl");
            tokio::fs::write(&path, "{}\n").await.unwrap();
            let factory = {
                let fixture = fixture.clone();
                Rc::new(move |_, _: Option<&CodexProviderConfig>, _| {
                    let mut options = fixture.options("managed-resume");
                    options.env.insert(
                        "SYNTHETIC_CODEX_NATIVE_PATH".into(),
                        path.to_str().unwrap().to_owned(),
                    );
                    Ok(CodexAppServerClient::new(options))
                })
            };
            let runtime = CodexAppServerRuntime::new(CodexAppServerRuntimeOptions::new(
                factory,
                Rc::new(|| "synthetic-occurrence".into()),
            ));
            let (execution, mut events) = request(root, "initial");
            runtime
                .start_session(CodexStartRequest {
                    execution,
                    on_session_activated: None,
                })
                .await
                .unwrap();
            completed(&mut events, "initial").await;

            let resume = |execution| CodexResumeRequest {
                execution,
                agent_session_id: "thread".into(),
                native_path: None,
            };
            assert!(!runtime.is_running("thread"));
            let (mut execution, mut events) = request(root, run_id);
            let observer = Rc::new(StartObserver::default());
            execution.admission = Some(observer.clone());
            let operation = resume(execution);
            let mut admitted = std::pin::pin!(async {
                if compact {
                    runtime.compact(operation).await
                } else {
                    runtime.run_turn(operation).await
                }
            });
            assert!(futures::poll!(&mut admitted).is_pending());
            assert!(
                runtime.is_running("thread"),
                "{run_id} must claim the writer inline"
            );
            let mut competing = std::pin::pin!(runtime.compact(resume(request(root, "other").0)));
            let std::task::Poll::Ready(Err(error)) = futures::poll!(&mut competing) else {
                panic!("competing compaction must be refused inline");
            };
            assert_eq!(
                error.to_string(),
                "Cannot compact while a Codex turn is active"
            );
            admitted.await.unwrap();
            assert!(observer.started.get());
            completed(&mut events, run_id).await;
            runtime.shutdown().await.unwrap();
            let frames = fixture.frames();
            assert!(
                !frames
                    .iter()
                    .any(|frame| frame["method"] == "thread/resume")
            );
            assert_eq!(
                frames
                    .iter()
                    .filter(|frame| frame["method"] == "thread/compact/start")
                    .count(),
                usize::from(compact)
            );
        })
        .await;
}

#[tokio::test]
async fn concurrent_resume_and_compaction_do_not_replace_an_active_writer() {
    use garcon_contract::agent_integration::AgentSettingsEnvelope;
    use garcon_interface::execution::{
        AgentSessionConfiguration, AgentSessionConfigurationUpdate,
        AgentSessionConfigurationUpdates,
    };
    LocalSet::new()
        .run_until(async {
            let fixture = Rc::new(Fixture::new(FIXTURE));
            let root = fixture._directory.path();
            let path = root.join("rollout.jsonl").to_str().unwrap().to_owned();
            tokio::fs::write(&path, "{}\n").await.unwrap();
            let factory = {
                let fixture = fixture.clone();
                Rc::new(
                    move |_,
                          _: Option<&garcon_agent_codex::runtime_types::CodexProviderConfig>,
                          _| {
                        let mut options = fixture.options("held-turn");
                        options
                            .env
                            .insert("SYNTHETIC_CODEX_NATIVE_PATH".into(), path.clone());
                        Ok(CodexAppServerClient::new(options))
                    },
                )
            };
            let runtime = CodexAppServerRuntime::new(CodexAppServerRuntimeOptions::new(
                factory,
                Rc::new(|| "synthetic-occurrence".into()),
            ));
            let (execution, mut events) = request(root, "initial");
            runtime
                .start_session(CodexStartRequest {
                    execution,
                    on_session_activated: None,
                })
                .await
                .unwrap();
            assert!(matches!(
                events.try_recv().unwrap(),
                AgentRuntimeEvent::Steerable
            ));
            let saved = AgentSessionConfiguration {
                model: "synthetic-model".into(),
                permission_mode: PermissionMode::BypassPermissions,
                thinking_mode: ThinkingMode::None,
                endpoint: None,
                settings: AgentSettingsEnvelope {
                    owner_id: "codex".into(),
                    schema_version: 1,
                    values: serde_json::json!({"speed":"standard"}).into(),
                },
            };
            let mut faster = saved.clone();
            faster.settings.values = serde_json::json!({"speed":"fast"}).into();
            runtime
                .apply(
                    "thread",
                    AgentSessionConfigurationUpdate {
                        configuration: faster,
                        permission_mode_explicit: false,
                    },
                    saved,
                    None,
                )
                .await
                .unwrap();
            let resume = |run_id| CodexResumeRequest {
                execution: request(root, run_id).0,
                agent_session_id: "thread".into(),
                native_path: None,
            };
            let (turn, compaction) = tokio::join!(
                runtime.run_turn(resume("other")),
                runtime.compact(resume("compact"))
            );
            let error = turn.unwrap_err();
            assert_eq!(
                error.downcast_ref::<AgentIntegrationError>().unwrap().code,
                AgentIntegrationErrorCode::SESSION_BUSY
            );
            assert_eq!(
                compaction.unwrap_err().to_string(),
                "Cannot compact while a Codex turn is active"
            );
            assert!(runtime.is_running("thread"));
            runtime.shutdown().await.unwrap();
            let frames = fixture.frames();
            assert_eq!(
                frames
                    .iter()
                    .filter(|frame| frame["method"] == "initialize")
                    .count(),
                1
            );
            assert!(
                !frames.iter().any(|frame| frame["method"] == "thread/resume"
                    || frame["method"] == "thread/compact/start"
                    || frame["method"] == "thread/settings/update")
            );
        })
        .await;
}

#[tokio::test]
async fn retained_resume_waits_for_the_reserved_settings_reply_and_delivers_once() {
    LocalSet::new()
        .run_until(async {
            let fixture = Rc::new(Fixture::new(FIXTURE));
            let root = fixture._directory.path();
            let path = root.join("rollout.jsonl");
            tokio::fs::write(&path, b"{}\n").await.unwrap();
            let release = root.join("release-settings");
            let factory = {
                let fixture = fixture.clone();
                let path = path.to_str().unwrap().to_owned();
                let release = release.to_str().unwrap().to_owned();
                Rc::new(
                    move |_,
                          _: Option<&garcon_agent_codex::runtime_types::CodexProviderConfig>,
                          proxy| {
                        let mut options = fixture.options("managed-resume");
                        options.proxy = proxy;
                        options.env.insert("ALL_PROXY".into(), "synthetic".into());
                        options.env.insert("all_proxy".into(), "synthetic".into());
                        options
                            .env
                            .insert("SYNTHETIC_CODEX_NATIVE_PATH".into(), path.clone());
                        options
                            .env
                            .insert("SYNTHETIC_CODEX_SETTINGS_RELEASE".into(), release.clone());
                        Ok(CodexAppServerClient::new(options))
                    },
                )
            };
            let script = fs::read_to_string(&fixture.command).unwrap();
            fs::write(
                &fixture.command,
                script.replace(
                    "exec bun",
                    "test -z \"${ALL_PROXY+x}${all_proxy+x}\" || exit 1\nexec bun",
                ),
            )
            .unwrap();
            let reader = single_lookup_proxy();
            let mut options = CodexAppServerRuntimeOptions::new(
                factory,
                Rc::new(|| "synthetic-occurrence".into()),
            );
            options.proxy = reader.clone();
            let runtime = CodexAppServerRuntime::new(options);
            let (execution, mut events) = request(root, "initial");
            runtime
                .start_session(CodexStartRequest {
                    execution,
                    on_session_activated: None,
                })
                .await
                .unwrap();
            completed(&mut events, "initial").await;

            let (mut execution, mut events) = request(root, "next");
            execution.thinking_mode = Some(ThinkingMode::Low);
            let settings = execution.thread_configuration();
            let error = runtime.validate_session_settings("thread", Some("alternate"), &settings)
                .unwrap_err();
            assert_eq!(error.downcast_ref::<garcon_interface::errors::AgentIntegrationError>().unwrap().code,
                garcon_interface::errors::AgentIntegrationErrorCode::INVALID_ENDPOINT);
            assert_eq!(runtime.source_endpoint_id("thread"), Some(None));
            runtime.validate_session_settings("thread", None, &settings).unwrap();
            let update = tokio::task::spawn_local({
                let runtime = runtime.clone();
                async move { runtime.update_session_settings("thread", None, &settings).await }
            });
            tokio::time::timeout(Duration::from_secs(3), async {
                while !fixture
                    .frames()
                    .iter()
                    .any(|frame| frame["method"] == "thread/settings/update")
                {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            })
            .await
            .unwrap();
            let observer = Rc::new(StartObserver::default());
            execution.admission = Some(observer.clone());
            let mut resume = std::pin::pin!(runtime.run_turn(CodexResumeRequest {
                execution,
                agent_session_id: "thread".into(),
                native_path: path.to_str().map(str::to_owned),
            }));
            tokio::select! {
                result = &mut resume => panic!("resume finished before settings: {result:?}"),
                checked = tokio::time::timeout(Duration::from_secs(3), observer.checked.notified()) => {
                    checked.expect("resume never reached admission");
                }
            }
            assert!(!update.is_finished());
            assert!(!observer.started.get());
            assert_eq!(
                fixture
                    .frames()
                    .iter()
                    .filter(|frame| frame["method"] == "turn/start")
                    .count(),
                1
            );
            tokio::fs::write(release, b"").await.unwrap();
            update.await.unwrap().unwrap();
            tokio::time::timeout(Duration::from_secs(3), resume)
                .await
                .unwrap()
                .unwrap();
            assert!(observer.started.get());
            completed(&mut events, "next").await;
            assert_eq!(reader.calls(), 1);
            let reset = request(root, "reset").0.thread_configuration();
            runtime.validate_session_settings("thread", None, &reset).unwrap();
            assert_eq!(runtime.source_endpoint_id("thread"), Some(None));
            runtime.update_session_settings("thread", None, &reset).await.unwrap();
            assert_eq!(runtime.source_endpoint_id("thread"), None);
            runtime.shutdown().await.unwrap();
            let frames = fixture.frames();
            assert_eq!(
                frames
                    .iter()
                    .filter(|frame| frame["method"] == "turn/start")
                    .count(),
                2
            );
            assert!(
                !frames
                    .iter()
                    .any(|frame| frame["method"] == "thread/resume")
            );
        })
        .await;
}

#[tokio::test]
async fn retained_turns_reload_only_on_access_changes()
-> garcon_interface::resources::ExecutorResult<()> {
    LocalSet::new()
        .run_until(async {
            let fixture = Rc::new(Fixture::new(FIXTURE));
            let root = fixture._directory.path();
            let path = root.join("rollout.jsonl");
            tokio::fs::write(
                &path,
                concat!(
                    r#"{"type":"session_meta","timestamp":"2026-02-21T10:00:00.000Z","payload":{"id":"thread"}}"#,
                    "\n"
                ),
            )
            .await?;
            let native_path = path.display().to_string();
            let factory = {
                let fixture = fixture.clone();
                let path = native_path.clone();
                Rc::new(move |_, _: Option<&CodexProviderConfig>, _| {
                    let mut options = fixture.options("managed-resume");
                    options
                        .env
                        .insert("SYNTHETIC_CODEX_NATIVE_PATH".into(), path.clone());
                    Ok(CodexAppServerClient::new(options))
                })
            };
            let mut options = CodexAppServerRuntimeOptions::new(
                factory,
                Rc::new(|| "synthetic-occurrence".into()),
            );
            options.proxy = Rc::new(TestProxy::new(|call| {
                if call > 4 {
                    return Err("reload unavailable".into());
                }
                Ok(ProviderProxyPolicy::Direct)
            }));
            let runtime = CodexAppServerRuntime::new(options);
            let (execution, mut events) = request(root, "initial");
            runtime
                .start_session(CodexStartRequest {
                    execution,
                    on_session_activated: None,
                })
                .await?;
            completed(&mut events, "initial").await;
            for (id, mode, resumes) in [
                ("same", PermissionMode::Default, 0),
                ("manual", PermissionMode::ManualBypass, 1),
                ("workspace", PermissionMode::Default, 2),
                ("full", PermissionMode::BypassPermissions, 3),
                ("still-full", PermissionMode::BypassPermissions, 3),
                ("failed", PermissionMode::Default, 3),
            ] {
                let (mut execution, mut events) = request(root, id);
                execution.activation.permission_mode = mode;
                let result = runtime
                    .run_turn(CodexResumeRequest {
                        execution,
                        agent_session_id: "thread".into(),
                        native_path: Some(native_path.clone()),
                    })
                    .await;
                if id == "failed" {
                    assert!(result.is_err_and(|error| error.to_string().contains("reload unavailable")));
                } else {
                    result?;
                    completed(&mut events, id).await;
                }
                let frames = fixture.frames();
                let count = frames
                    .iter()
                    .filter(|frame| frame["method"] == "thread/resume")
                    .count();
                assert_eq!(count, resumes, "{id}");
            }
            runtime.shutdown().await?;
            let frames = fixture.frames();
            assert_eq!(
                frames
                    .iter()
                    .filter(|frame| frame["method"] == "turn/start")
                    .count(),
                6
            );
            Ok(())
        })
        .await
}

#[tokio::test]
async fn opening_checks_effective_confinement_and_reuses_read_only_threads()
-> garcon_interface::resources::ExecutorResult<()> {
    LocalSet::new()
        .run_until(async {
            for sandbox in ["dangerFullAccess", "externalSandbox", "readOnly"] {
                let fixture = Rc::new(Fixture::new(FIXTURE));
                let root = fixture._directory.path();
                let path = root.join("rollout.jsonl");
                tokio::fs::write(&path, "{}\n").await?;
                let factory = {
                    let fixture = fixture.clone();
                    Rc::new(move |_, _: Option<&CodexProviderConfig>, _| {
                        let mut options = fixture.options("managed-resume");
                        options.env.insert(
                            "SYNTHETIC_CODEX_NATIVE_PATH".into(),
                            path.display().to_string(),
                        );
                        options
                            .env
                            .insert("SYNTHETIC_CODEX_SANDBOX".into(), sandbox.into());
                        Ok(CodexAppServerClient::new(options))
                    })
                };
                let runtime = CodexAppServerRuntime::new(CodexAppServerRuntimeOptions::new(
                    factory,
                    Rc::new(|| "synthetic-occurrence".into()),
                ));
                let (execution, mut events) = request(root, "initial");
                let started = runtime
                    .start_session(CodexStartRequest {
                        execution,
                        on_session_activated: None,
                    })
                    .await;
                if sandbox == "readOnly" {
                    started?;
                    completed(&mut events, "initial").await;
                    let (execution, mut events) = request(root, "again");
                    let mut update = execution.thread_configuration();
                    runtime
                        .run_turn(CodexResumeRequest {
                            execution,
                            agent_session_id: "thread".into(),
                            native_path: None,
                        })
                        .await?;
                    completed(&mut events, "again").await;
                    assert_eq!(runtime.source_endpoint_id("thread"), Some(None));
                    update.permission_mode = PermissionMode::ManualBypass;
                    runtime
                        .update_session_settings("thread", None, &update)
                        .await?;
                    assert_eq!(runtime.source_endpoint_id("thread"), None);
                } else {
                    let error = started.err().ok_or("unexpected sandbox accepted")?;
                    let typed = error
                        .downcast_ref::<AgentIntegrationError>()
                        .ok_or("untyped error")?;
                    assert_eq!(typed.code, AgentIntegrationErrorCode::INVALID_SETTINGS);
                }
                runtime.shutdown().await?;
                let frames = fixture.frames();
                assert!(
                    !frames
                        .iter()
                        .any(|frame| frame["method"] == "thread/resume")
                );
                let starts = frames
                    .iter()
                    .filter(|frame| frame["method"] == "turn/start")
                    .count();
                assert_eq!(starts, if sandbox == "readOnly" { 2 } else { 0 });
            }
            Ok(())
        })
        .await
}

#[tokio::test]
async fn capacity_retry_stops_after_a_manual_bypass_turn_changes_to_default()
-> garcon_interface::resources::ExecutorResult<()> {
    LocalSet::new()
        .run_until(async {
            let fixture = Rc::new(Fixture::new(FIXTURE));
            let root = fixture._directory.path();
            let path = root.join("rollout.jsonl");
            tokio::fs::write(&path, "{}\n").await?;
            let release = root.join("release-capacity-failure");
            let factory = {
                let release = release.display().to_string();
                let fixture = fixture.clone();
                Rc::new(move |_, _: Option<&CodexProviderConfig>, _| {
                    let mut options = fixture.options("capacity-retry");
                    options
                        .env
                        .insert("SYNTHETIC_CODEX_CAPACITY_RELEASE".into(), release.clone());
                    options.env.insert(
                        "SYNTHETIC_CODEX_NATIVE_PATH".into(),
                        path.display().to_string(),
                    );
                    Ok(CodexAppServerClient::new(options))
                })
            };
            let mut options = CodexAppServerRuntimeOptions::new(
                factory,
                Rc::new(|| "synthetic-occurrence".into()),
            );
            options.capacity_retry_delays = vec![Duration::ZERO];
            let runtime = CodexAppServerRuntime::new(options);
            let (mut execution, mut events) = request(root, "manual");
            let defaults = execution.thread_configuration();
            execution.activation.permission_mode = PermissionMode::ManualBypass;
            runtime
                .start_session(CodexStartRequest {
                    execution,
                    on_session_activated: None,
                })
                .await?;
            runtime
                .update_session_settings("thread", None, &defaults)
                .await?;
            tokio::fs::write(release, b"").await?;
            let outcome = tokio::time::timeout(Duration::from_secs(3), async {
                while let Some(event) = events.recv().await {
                    if let AgentRuntimeEvent::RunEnded { outcome, .. } = event {
                        return Some(outcome);
                    }
                }
                None
            })
            .await?;
            assert!(matches!(outcome, Some(ProviderRunOutcome::Failed { .. })));
            runtime.shutdown().await?;
            let starts = fixture
                .frames()
                .iter()
                .filter(|frame| frame["method"] == "turn/start")
                .count();
            assert_eq!(starts, 1);
            Ok(())
        })
        .await
}
