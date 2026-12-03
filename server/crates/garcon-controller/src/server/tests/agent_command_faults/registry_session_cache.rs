use garcon_base::domain_error::as_domain_error;
use garcon_chats::store::ChatRegistryPatch;
use garcon_contract::error_codes::ErrorCode;

use super::*;

const AUTH: &str = "/fixture/api/v1/agents/auth";
const OFFLINE: &str = "22222222-2222-4222-8222-222222222222";

async fn auth(f: &Fixture, path: &str) -> (u16, Value) {
    let (status, _, json) = http_runs::request_response_at(&f.controller, "GET", path, "").await;
    (status, garcon_js::json::from_str(&json).unwrap())
}

fn assert_cached(f: &Fixture, established: &garcon_interface::producer::AgentEstablishedSession) {
    let chats = f.controller.chats().registry();
    let entry = chats.get_chat(CHAT).unwrap();
    assert_eq!(
        entry.agent_session_id.as_deref(),
        Some(established.agent_session_id.as_str())
    );
    assert_eq!(entry.native_session, established.native_session);
    assert_eq!(
        chats
            .get_chat_by_agent_session_id(Some(&established.agent_session_id), Some(AGENT), None)
            .unwrap()
            .0
            .as_str(),
        CHAT,
    );
}

#[tokio::test]
async fn updates_the_execution_cache_before_an_accepted_session_publish_returns() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::open(false).await;
            let established = session();
            let registry = &f.controller.chats().execution.runtime.registry;
            registry
                .publish_session_fact(CHAT, established.clone())
                .unwrap();
            assert_cached(&f, &established);
            f.close().await;
        })
        .await;
}

#[tokio::test]
async fn caches_a_session_fact_that_arrives_after_interruption_for_future_resume() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::open(false).await;
            let producer = f.ledger.open_producer(CHAT, AGENT).unwrap();
            f.ledger.begin_run(CHAT, Some("synthetic-run")).unwrap();
            f.ledger.interrupt_run(CHAT).unwrap();
            assert!(f.ledger.active_run_id(CHAT).is_none());
            tokio::task::yield_now().await;
            let established = session();
            producer
                .sink()
                .publish(AgentProducerEvent::Session {
                    session: established.clone(),
                })
                .unwrap();
            assert_eq!(
                f.store
                    .current_rows(CHAT)
                    .unwrap()
                    .iter()
                    .map(|row| row.data.kind())
                    .collect::<Vec<_>>(),
                ["run-ended", "session"]
            );
            assert_cached(&f, &established);
            f.close().await;
        })
        .await;
}

#[tokio::test]
async fn returns_the_same_no_auth_status_for_known_agents_in_individual_and_catalog_requests() {
    LocalSet::new().run_until(async {
        let f = Fixture::open(false).await;
        for url in [AUTH.to_owned(), format!("{AUTH}?agent={AGENT}")] {
            let (status, body) = auth(&f, &url).await;
            assert_eq!(status, 200);
            assert_eq!(body, json!({(AGENT): {
                "authenticated": false, "canReauth": false, "label": "Synthetic agent", "source": "none",
            }}));
        }
        f.close().await;
    }).await;
}

#[tokio::test]
async fn returns_a_client_error_for_unknown_agent_auth_and_an_empty_command_catalog() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::open(false).await;
            let (status, body) = auth(&f, &format!("{AUTH}?agent=unknown-agent")).await;
            assert_eq!(status, 400);
            assert_eq!(
                body,
                json!({
                    "success": false, "error": "Unknown agent: unknown-agent",
                    "errorCode": "VALIDATION_FAILED", "retryable": false,
                })
            );
            let registry = &f.controller.chats().execution.runtime.registry;
            assert!(
                registry
                    .get_slash_commands("unknown-agent", "/repo", None)
                    .await
                    .unwrap()
                    .is_empty()
            );
            f.close().await;
        })
        .await;
}

#[tokio::test]
async fn preserves_executor_unavailable_responses_rather_than_treating_remote_agents_as_unknown() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::open(false).await;
            let (status, body) = auth(
                &f,
                &format!("{AUTH}?agent=unknown-agent&executorId={OFFLINE}"),
            )
            .await;
            assert_eq!(status, 503, "{body}");
            assert_eq!(body["errorCode"], "EXECUTOR_UNAVAILABLE");
            let registry = &f.controller.chats().execution.runtime.registry;
            let error = registry
                .get_slash_commands("unknown-agent", "/repo", Some(OFFLINE))
                .await
                .unwrap_err();
            assert_eq!(
                as_domain_error(error.as_ref()).unwrap().code,
                ErrorCode::EXECUTOR_UNAVAILABLE
            );
            f.close().await;
        })
        .await;
}

#[tokio::test]
async fn reports_steering_support_only_for_integrations_the_executor_has_reported() {
    LocalSet::new()
        .run_until(async {
            for (agent, executor, steering, expected) in [
                (AGENT, None, true, 202),
                (AGENT, None, false, 422),
                ("unknown-agent", None, false, 202),
                (AGENT, Some(OFFLINE), false, 202),
            ] {
                let provider = Rc::new(Provider::default());
                provider.steering_enabled.set(steering);
                let f = Fixture::open_using(true, provider).await;
                let registry = f.controller.chats().registry();
                if let Some(executor) = executor {
                    let project = registry.get_chat(CHAT).unwrap().project_path;
                    registry
                        .install_agent_ownership(
                            CHAT,
                            Some(executor.into()),
                            project,
                            ChatRegistryPatch::default(),
                        )
                        .await
                        .unwrap()
                        .unwrap();
                } else if agent != AGENT {
                    registry
                        .update_chat(
                            CHAT,
                            ChatRegistryPatch {
                                agent_id: Some(agent.into()),
                                ..Default::default()
                            },
                        )
                        .unwrap()
                        .unwrap();
                }
                let (status, _, body) = f.http("POST", "steer", json!({
                "chatId": CHAT, "clientRequestId": "steer", "clientMessageId": "steer-message",
                "content": "Synthetic steering input", "transcriptViewId": f.view.as_str(),
                "whenTurnUnavailable": "queue",
            })).await;
                assert_eq!(status, expected, "{agent} {executor:?} {body}");
                if expected == 422 {
                    assert_eq!(body["errorCode"], "OPERATION_UNSUPPORTED");
                } else {
                    assert_eq!(body["delivery"], "queued");
                }
                f.close().await;
            }
        })
        .await;
}
