use std::{ffi::OsString, os::unix::fs::PermissionsExt, path::Path, rc::Rc, time::Duration};

use super::{bind_stores, build_execution, options};
use garcon_chats::store::NewChatRegistryEntry;
use garcon_contract::chat_modes::{PermissionMode, ThinkingMode};
use garcon_contract::{chat_id::parse_chat_id, preambles::ChatPreambleSelection};
use garcon_controller::execution::ExecutionFoundation;
use garcon_execution::{
    chat_command_settlement::ChatCommandSettlement,
    chat_execution_coordinator::ChatExecutionCoordinator,
    command_ledger::{CommandLedgerStatus, LedgerAcceptInput, LedgerAcceptResult},
    session_types::RunAgentTurnOptions,
    types::{AcceptedDirectInput, AcceptedExecutionCommand, ChatExecutionCommands},
};
use garcon_executor::{Executor, ExecutorIntegrationOptions, ExecutorOptions};
use garcon_interface::{
    execution_v5::{AgentExecutionContextV5, AgentExecutionV5, AgentStartRequestV5},
    producer::AgentProducerBindRequest,
    resources::{AgentProducerBindingKind, ExecutorCallOptions, create_agent_resource_ref},
};
use garcon_js::json::Opaque;
use garcon_ledger::store::InitializeViewInput;
use garcon_stores::executors::config_store::ExecutorConfigStore;
use serde_json::{Value, json};
use tokio::{
    fs,
    process::Command,
    task::LocalSet,
    time::{sleep, timeout},
};
use tokio_util::sync::CancellationToken;

const CHAT: &str = "1783725900000000";
const RUN: &str = "synthetic-run";
const DEADLINE: Duration = Duration::from_secs(15);

async fn local_executor(root: &Path, binary: &Path) -> Executor {
    let path = std::env::var_os("PATH").unwrap();
    let child_environment = [
        (OsString::from("PATH"), path),
        ("HOME".into(), root.as_os_str().into()),
        ("AMP_BINARY".into(), binary.as_os_str().into()),
        ("FACTORY_BINARY".into(), binary.as_os_str().into()),
        ("FACTORY_HOME_OVERRIDE".into(), root.as_os_str().into()),
    ];
    Executor::start(ExecutorOptions {
        executor_id: "local".into(),
        project_base_path: root.to_str().unwrap().to_owned(),
        terminal_runtime_id: None,
        user_shell: None,
        child_environment: Some(Rc::from(child_environment)),
        integrations: Some(ExecutorIntegrationOptions {
            workspace_dir: root.to_str().unwrap().to_owned(),
            resolve_credential: Rc::new(|_| {
                Box::pin(async { Err("Unexpected provider credential request".into()) })
            }),
        }),
    })
    .await
    .unwrap()
}

async fn wait_for_marker(root: &Path, name: &str) {
    let path = root.join(name);
    while !fs::try_exists(&path).await.unwrap() {
        sleep(Duration::from_millis(5)).await;
    }
}

async fn receipt(root: &Path, binary: &Path, provider: &str, cause: &'static str) -> Value {
    let executor = local_executor(root, binary).await;
    let api = executor.api();
    let executor_config = ExecutorConfigStore::open(root.to_str().unwrap())
        .await
        .unwrap();
    let foundation = ExecutionFoundation::start(options(executor_config, api.clone(), root).await)
        .await
        .unwrap();
    let stores = bind_stores(root, &foundation).await.unwrap();
    let chat_id = parse_chat_id(&json!(CHAT)).unwrap();
    let model = if provider == "shell" { "notes" } else { "" };
    let chat = NewChatRegistryEntry::new(
        chat_id.clone(),
        provider.into(),
        if model.is_empty() { "synthetic" } else { model }.into(),
        root.to_str().unwrap().into(),
        ChatPreambleSelection {
            revision: 0,
            ordered_preamble_ids: vec![],
        },
    );
    stores.chats.add_chat(chat).unwrap();
    stores
        .ledger_store
        .initialize_current_view(
            &chat_id,
            InitializeViewInput {
                view_id: None,
                content_start_ordinal: 1,
                rows: &[],
            },
        )
        .unwrap();
    let mut handles = build_execution(root, &foundation, stores).await;
    let execution = handles.coordinator.clone();
    let integration = api.get_agent_integration(provider, None).await.unwrap();
    let binding = create_agent_resource_ref(
        integration.producers.scope().unwrap(),
        AgentProducerBindingKind::Producer,
        || "receipt-binding".to_owned(),
    );
    integration
        .producers
        .bind(
            AgentProducerBindRequest {
                binding: binding.clone(),
                chat_id: CHAT.to_owned(),
            },
            None,
        )
        .await
        .unwrap();
    let shell = provider == "shell";
    let request = AgentStartRequestV5 {
        context: AgentExecutionContextV5 {
            chat_id: CHAT.to_owned(),
            project_path: root.to_str().unwrap().to_owned(),
            model: model.to_owned(),
            permission_mode: PermissionMode::Default,
            thinking_mode: ThinkingMode::None,
            settings: integration.settings.defaults().unwrap(),
            endpoint: None,
            run_id: RUN.to_owned(),
            producer_binding: binding,
            submission: None,
        },
        prompt: if shell {
            "synthetic".to_owned()
        } else {
            "x".repeat(4 * 1024 * 1024)
        },
        prompt_had_unpaired_surrogate: false,
        raw_prompt: None,
        attachments: Vec::new(),
        carried_context: None,
    };
    let ledger = handles.command_ledger.clone();
    let LedgerAcceptResult::Accepted { record } = ledger
        .accept(&LedgerAcceptInput {
            command_type: "chat-start".to_owned(),
            chat_id: CHAT.to_owned(),
            client_request_id: cause.to_owned(),
            payload: Opaque::from_value(json!({})),
            turn_id: Some(RUN.to_owned()),
            entry_id: None,
        })
        .await
        .unwrap()
    else {
        panic!("new command receipt must be accepted");
    };
    let command = AcceptedExecutionCommand {
        key: record.key,
        chat_id: record.chat_id,
        client_request_id: record.client_request_id,
        turn_id: record.turn_id,
        entry_id: None,
    };
    let executor_provider = integration.execution.clone();
    let run = execution.run_initial_input(AcceptedDirectInput {
        command,
        content: "synthetic".into(),
        options: RunAgentTurnOptions {
            client_request_id: Some(cause.to_owned()),
            turn_id: Some(RUN.to_owned()),
            ..Default::default()
        },
        settlement: Rc::new(ChatCommandSettlement::new(ledger.clone())),
        preparation: None,
        dispatch: Some(Box::new({
            let execution = execution.clone();
            move |admission| {
                Box::pin(async move {
                    if shell {
                        previous_shell_launch(executor_provider.as_ref(), &request).await;
                    }
                    let mut launch = std::pin::pin!(executor_provider.start_with_admission(
                        request,
                        None,
                        Some(admission)
                    ));
                    if shell {
                        assert!(futures::poll!(launch.as_mut()).is_pending());
                        interrupt(&execution, cause).await;
                    }
                    launch.await.map(|_| ())
                })
            }
        })),
        user_message_presentation: None,
        admission_deadline: None,
    });
    let mut run = std::pin::pin!(run);
    if !shell {
        tokio::select! {
            result = &mut run => panic!("{provider} {cause} launch did not block: {result:?}"),
            () = wait_for_marker(root, "input-blocked") => {}
        }
        interrupt(&execution, cause).await;
        wait_for_marker(root, "input-terminated").await;
        fs::write(root.join("read-input"), "").await.unwrap();
    }
    let _ = run.await.unwrap_err();
    let record = ledger.get_turn_record(CHAT, RUN).await.unwrap();
    assert_eq!(record.status, CommandLedgerStatus::Failed);
    let record = serde_json::to_value(record).unwrap();
    handles.unsubscribe();
    handles.manager.dispose().await.unwrap();
    json!({
        "provider": provider, "cause": cause, "error": record["error"], "errorCode": record["errorCode"],
    })
}

async fn interrupt(execution: &ChatExecutionCoordinator, cause: &str) {
    match cause {
        "stop" => {
            execution.stop_active_turn(CHAT).await.unwrap();
        }
        "shutdown" => {
            execution.begin_shutdown();
            execution.abort_for_shutdown(CHAT).await.unwrap();
        }
        "deletion" => {
            execution.delete_chat_queue_file(CHAT).await.unwrap();
        }
        _ => unreachable!(),
    }
}

async fn previous_shell_launch(shell: &dyn AgentExecutionV5, request: &AgentStartRequestV5) {
    let previous = CancellationToken::new();
    let mut prior = request.clone();
    prior.context.run_id = "previous".to_owned();
    shell
        .start(
            prior,
            Some(ExecutorCallOptions {
                signal: Some(previous.clone()),
                timeout_ms: None,
                dispatch_deadline: None,
            }),
        )
        .await
        .unwrap();
    previous.cancel();
}

#[tokio::test]
async fn provider_admission_receipts_for_stop_shutdown_and_deletion_match_bun() {
    LocalSet::new()
        .run_until(async {
            let scratch = tempfile::tempdir().unwrap();
            let binary = scratch.path().join("blocked-provider.ts");
            let support = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/support");
            fs::copy(support.join("blocked-admission.ts"), &binary)
                .await
                .unwrap();
            fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o700))
                .await
                .unwrap();
            let original = timeout(
                Duration::from_secs(60),
                Command::new("bun")
                    .arg(support.join("provider-admission-reasons.ts"))
                    .arg(&binary)
                    .arg(scratch.path())
                    .kill_on_drop(true)
                    .output(),
            )
            .await
            .unwrap()
            .unwrap();
            assert!(
                original.status.success(),
                "{}",
                String::from_utf8_lossy(&original.stderr)
            );
            let expected: [Value; 9] = garcon_js::json::from_slice(&original.stdout).unwrap();
            let mut actual = Vec::new();
            for cause in ["stop", "shutdown", "deletion"] {
                for provider in ["shell", "amp", "factory"] {
                    let fixture = tempfile::tempdir_in(scratch.path()).unwrap();
                    actual.push(
                        timeout(DEADLINE, receipt(fixture.path(), &binary, provider, cause))
                            .await
                            .unwrap_or_else(|_| panic!("receipt timed out: {provider} {cause}")),
                    );
                }
            }
            assert_eq!(actual, expected);
        })
        .await;
}
