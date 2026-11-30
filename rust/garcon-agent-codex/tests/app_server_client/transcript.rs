use super::*;

use std::path::Path;

use garcon_agent_codex::{history_source::CodexHistoryService, transcript::CodexNativeEvidence};
use garcon_agents_common::native_session::{
    evidence_source::AgentNativeEvidenceSource,
    path_native_session::{PathNativeSessionCodec, PathNativeSessionValue},
};
use garcon_contract::agent_integration::AgentSettingsEnvelope;
use garcon_interface::{
    native_history::{AgentHistoryImportRequest, AgentNativeSessionAccess},
    transcript::AgentChatReference,
};
use tokio_util::sync::CancellationToken;

async fn write_legacy_rollout(path: &Path, thread: &str, content: &str) {
    const AT: &str = "2026-07-24T00:00:00.000Z";
    let meta = json!({"type":"session_meta","timestamp":AT,"payload":{"id":thread}});
    let row = json!({"type":"response_item","timestamp":AT,"payload":{
        "type":"message","role":"assistant","content":[{"type":"output_text","text":content}]
    }});
    tokio::fs::write(path, format!("{meta}\n{row}\n"))
        .await
        .unwrap();
}

#[tokio::test]
async fn tlv5_adopt_11_codex_distinguishes_absent_invalid_and_mismatched_rollouts_before_retry() {
    LocalSet::new()
        .run_until(async {
            for scenario in ["absent", "fallback", "not-directory", "invalid-metadata", "thread-mismatch"] {
                let fixture = Rc::new(Fixture::new(FIXTURE));
                let root = fixture._directory.path();
                let preferred = root.join("preferred");
                let stored = preferred.join("stored.jsonl");
                let discovered = root.join("discovered.jsonl");
                if scenario != "absent" {
                    write_legacy_rollout(
                        &discovered,
                        if scenario == "thread-mismatch" { "different-thread" } else { "thread" },
                        "Synthetic discovery content",
                    ).await;
                }
                match scenario {
                    "not-directory" => tokio::fs::write(&preferred, "not a directory").await.unwrap(),
                    "invalid-metadata" => {
                        tokio::fs::create_dir(&preferred).await.unwrap();
                        tokio::fs::write(&stored, br#"{"type":"session_meta","payload":{}}"#).await.unwrap();
                    }
                    _ => {}
                }
                let make_client = Rc::new({
                    let fixture = fixture.clone();
                    let discovered = discovered.clone();
                    move || {
                        let mut options = fixture.options("legacy-discovery");
                        options.env.insert("SYNTHETIC_CODEX_NATIVE_PATH".into(), discovered.to_str().unwrap().into());
                        Ok(CodexAppServerClient::new(options))
                    }
                });
                let runtime = CodexAppServerRuntime::new(CodexAppServerRuntimeOptions::new(
                    Rc::new({
                        let make_client = make_client.clone();
                        move |_, _| make_client()
                    }),
                    Rc::new(|| "synthetic-occurrence".into()),
                ));
                let codec = Rc::new(PathNativeSessionCodec::new("codex"));
                let native_session = codec.encode(PathNativeSessionValue {
                    path: (scenario != "thread-mismatch").then(|| stored.to_str().unwrap().to_owned()),
                    agent_session_id: Some("thread".into()),
                    model_endpoint_id: None,
                });
                let evidence = CodexNativeEvidence {
                    runtime,
                    history: Rc::new(CodexHistoryService { create_client: make_client, logger: Rc::new(NoopLogger) }),
                    native_sessions: codec,
                    logger: Rc::new(NoopLogger),
                };
                let request = AgentHistoryImportRequest {
                    chat: AgentChatReference {
                        chat_id: "chat".into(), agent_id: "codex".into(), agent_session_id: Some("thread".into()),
                        project_path: root.to_str().unwrap().into(), model: "synthetic-model".into(), native_session,
                        carry_over_revision: "synthetic".into(), native_seed_receipt: None,
                        settings: AgentSettingsEnvelope { owner_id: "codex".into(), schema_version: 1, values: json!({}).into() },
                    },
                    signal: CancellationToken::new(),
                };
                let discovery_calls = || {
                    if !fixture.trace.exists() { return 0 }
                    fixture.frames().iter().filter(|frame| frame["method"] == "thread/list").count()
                };
                let result = evidence.load_legacy(request.clone()).await;
                match scenario {
                    "absent" => assert!(result.unwrap().messages.is_empty()),
                    "fallback" => assert!(matches!(result.unwrap().messages.as_slice(), [row]
                        if matches!(&row.value, ChatMessage::Assistant(message) if message.content == "Synthetic discovery content"))),
                    _ => {
                        let error = result.unwrap_err();
                        let error = error.downcast_ref::<AgentIntegrationError>().unwrap();
                        let detail = error.details.as_ref().unwrap();
                        if scenario == "not-directory" {
                            assert_eq!(error.code, AgentIntegrationErrorCode::UNAVAILABLE);
                            assert_eq!(detail["reason"], "path-read-error");
                            assert_eq!(detail["causeCode"], "ENOTDIR");
                            tokio::fs::remove_file(&preferred).await.unwrap();
                        } else {
                            assert_eq!(error.code, AgentIntegrationErrorCode::TRANSCRIPT_UNAVAILABLE);
                            assert_eq!(detail["reason"], scenario);
                        }
                    }
                }
                let should_discover = !matches!(scenario, "not-directory" | "invalid-metadata");
                assert_eq!(discovery_calls(), usize::from(should_discover), "{scenario}");

                if scenario == "thread-mismatch" {
                    write_legacy_rollout(&discovered, "thread", "Synthetic repaired source").await;
                } else {
                    tokio::fs::create_dir_all(&preferred).await.unwrap();
                    write_legacy_rollout(&stored, "thread", "Synthetic repaired source").await;
                }
                let repaired = evidence.load_legacy(request).await.unwrap();
                assert!(matches!(repaired.messages.as_slice(), [row]
                    if matches!(&row.value, ChatMessage::Assistant(message) if message.content == "Synthetic repaired source")), "{scenario}");
                assert_eq!(discovery_calls(), usize::from(should_discover), "{scenario}");
                evidence.runtime.shutdown().await;
            }
        })
        .await;
}

#[tokio::test]
async fn tlv5_adopt_11_codex_discovers_a_relocated_legacy_rollout_through_the_pinned_cli() {
    LocalSet::new()
        .run_until(async {
            const THREAD: &str = "10000000-0000-4000-8000-000000000021";
            const OTHER: &str = "10000000-0000-4000-8000-000000000022";
            const AT: &str = "2026-07-24T00:00:00.000Z";
            const REPLY: &str = "Synthetic relocated reply";

            let home = tempdir().unwrap();
            let root = home.path().canonicalize().unwrap();
            let sessions = root.join("sessions/2026/07/24");
            tokio::fs::create_dir_all(&sessions).await.unwrap();
            tokio::fs::write(root.join("config.toml"), "[features]\nplugins = false\n")
                .await
                .unwrap();
            let preferred = root.join("old-rollout.jsonl");
            let relocated = sessions.join(format!("rollout-2026-07-24T00-00-00-{THREAD}.jsonl"));
            let lines = [
                json!({"type":"session_meta","timestamp":AT,"payload":{
                    "id":THREAD,"timestamp":AT,"cwd":root,"originator":"codex_cli_rs",
                    "source":"cli","cli_version":"0.171.0","model_provider":"openai"
                }}),
                json!({"type":"event_msg","timestamp":AT,"payload":{
                    "type":"user_message","message":"Synthetic original input",
                    "images":[],"local_images":[],"text_elements":[]
                }}),
                json!({"type":"response_item","timestamp":AT,"payload":{
                    "type":"message","role":"assistant","content":[{"type":"output_text","text":REPLY}]
                }}),
            ];
            let rollout = lines.iter().map(|line| format!("{line}\n")).collect::<String>();
            tokio::fs::write(&relocated, rollout).await.unwrap();

            let make_client = Rc::new({
                let home = root.to_str().unwrap().to_owned();
                move || Ok(CodexAppServerClient::new(super::pinned::pinned_options(&home)))
            });
            let runtime = CodexAppServerRuntime::new(CodexAppServerRuntimeOptions::new(
                Rc::new({
                    let make_client = make_client.clone();
                    move |_, _| make_client()
                }),
                Rc::new(|| "synthetic-occurrence".into()),
            ));
            let codec = Rc::new(PathNativeSessionCodec::new("codex"));
            let evidence = CodexNativeEvidence {
                runtime,
                history: Rc::new(CodexHistoryService {
                    create_client: make_client,
                    logger: Rc::new(NoopLogger),
                }),
                native_sessions: codec.clone(),
                logger: Rc::new(NoopLogger),
            };
            let request = |thread: &str| AgentHistoryImportRequest {
                chat: AgentChatReference {
                    chat_id: "chat".into(),
                    agent_id: "codex".into(),
                    agent_session_id: Some(thread.into()),
                    project_path: root.to_str().unwrap().into(),
                    model: "synthetic-model".into(),
                    native_session: codec.encode(PathNativeSessionValue {
                        path: Some(preferred.to_str().unwrap().into()),
                        agent_session_id: Some(thread.into()),
                        model_endpoint_id: None,
                    }),
                    carry_over_revision: "synthetic".into(),
                    native_seed_receipt: None,
                    settings: AgentSettingsEnvelope {
                        owner_id: "codex".into(), schema_version: 1, values: json!({}).into(),
                    },
                },
                signal: CancellationToken::new(),
            };
            let selected = request(THREAD);
            let check = tokio::time::timeout(Duration::from_secs(15), async {
                assert!(evidence.load_legacy(request(OTHER)).await.unwrap().messages.is_empty());
                assert_eq!(
                    evidence.runtime.resolve_native_path(Some(THREAD)).await.unwrap().as_deref(),
                    relocated.to_str(),
                );
                write_legacy_rollout(&preferred, OTHER, "Synthetic conflicting reply").await;
                let error = evidence.load_legacy(selected.clone()).await.unwrap_err();
                let typed = error.downcast_ref::<AgentIntegrationError>().unwrap();
                assert_eq!(typed.code, AgentIntegrationErrorCode::TRANSCRIPT_UNAVAILABLE);
                assert_eq!(typed.details.as_ref().unwrap()["reason"], "thread-mismatch");

                tokio::fs::remove_file(&preferred).await.unwrap();
                let restored = evidence.load_legacy(selected).await.unwrap();
                let replies = restored.messages.iter().filter_map(|row| match &row.value {
                    ChatMessage::Assistant(message) => Some(message.content.as_str()),
                    _ => None,
                }).collect::<Vec<_>>();
                assert_eq!(replies, [REPLY]);
            }).await;
            evidence.runtime.shutdown().await;
            check.unwrap();
        })
        .await;
}

#[tokio::test]
async fn native_evidence_keeps_pathless_identity_but_fails_closed_for_explicit_load() {
    LocalSet::new()
        .run_until(async {
            let fixture = Rc::new(Fixture::new(FIXTURE));
            let make_client =
                Rc::new(move || Ok(CodexAppServerClient::new(fixture.options("no-rollout"))));
            let runtime = CodexAppServerRuntime::new(CodexAppServerRuntimeOptions::new(
                Rc::new({
                    let make_client = make_client.clone();
                    move |_, _| make_client()
                }),
                Rc::new(|| "synthetic-occurrence".into()),
            ));
            let codec = Rc::new(PathNativeSessionCodec::new("codex"));
            let native_session = codec.encode(PathNativeSessionValue {
                path: None,
                agent_session_id: Some("thread".into()),
                model_endpoint_id: Some("synthetic-endpoint".into()),
            });
            let evidence = CodexNativeEvidence {
                runtime: runtime.clone(),
                history: Rc::new(CodexHistoryService {
                    create_client: make_client,
                    logger: Rc::new(NoopLogger),
                }),
                native_sessions: codec,
                logger: Rc::new(NoopLogger),
            };
            let request = AgentHistoryImportRequest {
                chat: AgentChatReference {
                    chat_id: "chat".into(),
                    agent_id: "codex".into(),
                    agent_session_id: Some("thread".into()),
                    project_path: "/synthetic".into(),
                    model: "synthetic-model".into(),
                    native_session: native_session.clone(),
                    carry_over_revision: "synthetic".into(),
                    native_seed_receipt: None,
                    settings: AgentSettingsEnvelope {
                        owner_id: "codex".into(),
                        schema_version: 1,
                        values: Opaque::from_value(json!({})),
                    },
                },
                signal: CancellationToken::new(),
            };
            assert_eq!(
                evidence
                    .resolve_native_session(request.clone())
                    .await
                    .unwrap(),
                native_session
            );
            assert_eq!(
                evidence.describe_source(request.clone()).await.unwrap(),
                None
            );
            let error = evidence.load(request.clone()).await.unwrap_err();
            let error = error.downcast_ref::<AgentIntegrationError>().unwrap();
            assert_eq!(
                error.code,
                AgentIntegrationErrorCode::TRANSCRIPT_UNAVAILABLE
            );
            assert_eq!(error.details.as_ref().unwrap()["reason"], "not-found");
            assert!(
                evidence
                    .load_legacy(request)
                    .await
                    .unwrap()
                    .messages
                    .is_empty()
            );
            runtime.shutdown().await;
        })
        .await;
}
