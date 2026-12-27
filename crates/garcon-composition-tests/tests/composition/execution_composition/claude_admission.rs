use std::time::Duration;

use garcon_contract::{
    agent_execution::{
        AgentCredentialReference, AgentCredentialReferenceKind, AgentEndpointSelection,
    },
    api_providers::ApiProtocol,
    chat_modes::{PermissionMode, ThinkingMode},
};
use garcon_execution::{
    chat_command_settlement::ChatCommandSettlement,
    command_ledger::{CommandLedgerStatus, LedgerAcceptInput},
    session_types::RunAgentTurnOptions,
    types::{AcceptedDirectInput, AcceptedExecutionCommand},
};
use garcon_interface::{
    errors::{AgentCallError, AgentDeliveryOutcome},
    execution::{AgentExecutionContext, AgentExecutionStartRequest},
    host::AgentResolvedCredential,
    producer::AgentProducerBindRequest,
    resources::{
        AgentProducerBindingKind, ExecutorCallOptions, ExecutorResult, create_agent_resource_ref,
    },
};
use garcon_remote_client::executor_manager::ExecutorCredentialAuthority;
use garcon_stores::api_providers::access::CredentialRelease;
use serde_json::Value;
use tokio::sync::Notify;

use super::*;
use crate::managed_local::executor_with_environment;

const CHAT: &str = "1767225600000001";
const TURN: &str = "synthetic-turn";
const REQUEST: &str = "synthetic-request";

struct CancelledCredentials {
    entered: Rc<Notify>,
    undelivered_read: bool,
}

#[async_trait::async_trait(?Send)]
impl ExecutorCredentialAuthority for CancelledCredentials {
    async fn resolve_integration(
        &self,
        executor_id: &str,
        _: &[ApiProtocol],
        reference: &AgentCredentialReference,
        signal: tokio_util::sync::CancellationToken,
    ) -> ExecutorResult<CredentialRelease<AgentResolvedCredential>> {
        assert_eq!(executor_id, "local");
        assert_eq!(reference.endpoint_id, "synthetic-endpoint");
        self.entered.notify_one();
        signal.cancelled().await;
        if self.undelivered_read {
            return Err(AgentCallError::new(
                AgentDeliveryOutcome::NotDispatched,
                "synthetic credential read not dispatched",
            )
            .into());
        }
        Ok(CredentialRelease {
            value: AgentResolvedCredential {
                api_key: "synthetic".into(),
                headers: Default::default(),
            },
            current: Rc::new(|| true),
        })
    }

    async fn resolve_saved_discovery(
        &self,
        _: &str,
        _: &AgentCredentialReference,
        _: &garcon_interface::execution_runtime::ApiProviderDiscoveryTarget,
        _: tokio_util::sync::CancellationToken,
    ) -> ExecutorResult<CredentialRelease<garcon_base::sensitive::SensitiveString>> {
        Err("unexpected discovery credential".into())
    }
}

async fn cancelled_receipt(cause: &str, undelivered_read: bool) -> Value {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().to_str().unwrap();
    let entered = Rc::new(Notify::new());
    let executor = executor_with_environment(
        root.path(),
        &[
            ("HOME".into(), path.into()),
            ("PATH".into(), path.into()),
            (
                "CLAUDE_BINARY".into(),
                root.path().join("unused-claude").into_os_string(),
            ),
            (
                "CLAUDE_CONFIG_DIR".into(),
                root.path().join("claude").into_os_string(),
            ),
        ],
    );
    let executor_config = ExecutorConfigStore::open(path).await.unwrap();
    let (link, url, secret) = bind_link().await;
    let mut startup = options(executor_config, link, root.path()).await;
    startup.credentials = Rc::new(CancelledCredentials {
        entered: entered.clone(),
        undelivered_read,
    });
    let foundation = ExecutionFoundation::start(startup).await.unwrap();
    let worker =
        ManagedLocalWorker::launch(&executor, root.path(), (&url, &secret), &foundation.manager)
            .await;
    let integration = foundation
        .manager
        .require_executor("local")
        .unwrap()
        .get_agent_integration("claude", None)
        .await
        .unwrap();
    let stores = bind_stores(root.path(), &foundation).await.unwrap();
    stores
        .chats
        .add_chat(NewChatRegistryEntry::new(
            parse_chat_id(&json!(CHAT)).unwrap(),
            "claude".into(),
            "sonnet".into(),
            path.into(),
            ChatPreambleSelection {
                revision: 0,
                ordered_preamble_ids: vec![],
            },
        ))
        .unwrap();
    let settings = SettingsStore::open(path, Default::default()).await.unwrap();
    let mut handles = foundation
        .build_execution(
            "fixture-instance".into(),
            Rc::new(DetachedFailures::new(Rc::new(create_logger(
                "claude-admission-test",
            )))),
            stores,
            ExecutionRuntimeBindings {
                preamble_selection: Rc::new(Idle),
                chat_mutation_lock: Rc::default(),
                launch_context: Rc::new(Idle),
                settings,
                on_settings_committed: None,
                max_sessions: 50,
            },
        )
        .unwrap();

    let binding = create_agent_resource_ref(
        integration.producers.scope().unwrap(),
        AgentProducerBindingKind::Producer,
        || "fixture-producer".into(),
    );
    integration
        .producers
        .bind(
            AgentProducerBindRequest {
                binding: binding.clone(),
                chat_id: CHAT.into(),
            },
            None,
        )
        .await
        .unwrap();
    let request = AgentExecutionStartRequest {
        context: AgentExecutionContext {
            chat_id: CHAT.into(),
            project_path: path.into(),
            model: "sonnet".into(),
            permission_mode: PermissionMode::Default,
            thinking_mode: ThinkingMode::None,
            settings: integration.settings.defaults().unwrap(),
            endpoint: Some(AgentEndpointSelection {
                proxy: Default::default(),
                api_provider_id: "synthetic-provider".into(),
                endpoint_id: "synthetic-endpoint".into(),
                provider_label: "Synthetic".into(),
                protocol: ApiProtocol::AnthropicMessages,
                base_url: "https://synthetic.invalid".into(),
                model: "sonnet".into(),
                is_local: false,
                capabilities: None,
                headers: Default::default(),
                credential: Some(AgentCredentialReference {
                    kind: AgentCredentialReferenceKind::ApiProviderEndpoint,
                    api_provider_id: "synthetic-provider".into(),
                    endpoint_id: "synthetic-endpoint".into(),
                    revision: 1,
                }),
            }),
            run_id: TURN.into(),
            producer_binding: binding.clone(),
            submission: None,
        },
        prompt: "synthetic prompt".into(),
        attachments: vec![],
        carried_context: None,
        native_fork: None,
    };
    let ledger = handles.command_ledger.clone();
    let command = AcceptedExecutionCommand {
        key: format!("chat-start:{CHAT}:{REQUEST}"),
        chat_id: garcon_contract::chat_id::ChatId::parse_str(CHAT).unwrap(),
        client_request_id: REQUEST.into(),
        turn_id: Some(TURN.into()),
        entry_id: None,
    };
    ledger
        .accept(&LedgerAcceptInput {
            command_type: "chat-start".into(),
            chat_id: command.chat_id.to_string(),
            client_request_id: REQUEST.into(),
            payload: json!({}).into(),
            turn_id: command.turn_id.clone(),
            entry_id: None,
        })
        .await
        .unwrap();

    let coordinator = &handles.coordinator;
    let agent = integration.execution.clone();
    let run = coordinator.run_initial_input(AcceptedDirectInput {
        command,
        content: String::new(),
        options: RunAgentTurnOptions {
            client_request_id: Some(REQUEST.into()),
            turn_id: Some(TURN.into()),
            ..Default::default()
        },
        settlement: Rc::new(ChatCommandSettlement::new(ledger.clone())),
        preparation: None,
        dispatch: Some(Box::new(move |admission| {
            Box::pin(async move {
                let signal = admission.signal().clone();
                agent
                    .start_with_admission(
                        request,
                        Some(ExecutorCallOptions {
                            signal: Some(signal),
                            ..Default::default()
                        }),
                        Some(admission),
                    )
                    .await?;
                panic!("cancelled credential lookup reached Claude activation");
            })
        })),
        user_message_presentation: None,
        admission_deadline: None,
    });
    let cancel = async {
        entered.notified().await;
        match cause {
            "stop" => {
                coordinator.stop_active_turn(CHAT).await.unwrap();
            }
            "shutdown" => {
                coordinator.begin_shutdown();
            }
            "deletion" => {
                coordinator.delete_chat_queue_file(CHAT).await.unwrap();
            }
            _ => unreachable!(),
        }
    };
    let (result, ()) = tokio::join!(run, cancel);
    let error = result.unwrap_err();
    let record = ledger.get_turn_record(CHAT, TURN).await.unwrap();
    assert_eq!(record.status, CommandLedgerStatus::Failed);
    let record = serde_json::to_value(record).unwrap();
    assert_eq!(record["error"], error.to_string());
    integration.producers.close(binding, None).await.unwrap();
    handles.unsubscribe();
    handles.manager.dispose().await.unwrap();
    assert!(worker.stop().await.success());
    json!({"error":record["error"],"errorCode":record["errorCode"]})
}

#[tokio::test]
async fn claude_credential_wait_cancellation_receipts_match_bun_for_stop_shutdown_and_deletion() {
    let expected: [Value; 3] = garcon_js::json::from_str(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../garcon-execution/tests/fixtures/cancelled-start-receipts.json"
    )))
    .unwrap();
    LocalSet::new()
        .run_until(async {
            for (cause, expected) in ["stop", "shutdown", "deletion"].into_iter().zip(expected) {
                for undelivered in [false, true] {
                    let actual = tokio::time::timeout(
                        Duration::from_secs(10),
                        cancelled_receipt(cause, undelivered),
                    )
                    .await
                    .unwrap_or_else(|_| panic!("{cause}: cancellation did not settle"));
                    assert_eq!(actual, expected, "{cause}, undelivered={undelivered}");
                }
            }
        })
        .await;
}
