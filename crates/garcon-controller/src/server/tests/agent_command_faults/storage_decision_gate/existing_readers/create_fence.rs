use garcon_base::interactive_deadline::interactive_deadline_at;
use garcon_chats::agent_start_controller::{
    AcceptedAgentStart, AgentStartFailure, AgentStartRequest, AgentStartSnapshot,
};
use garcon_contract::{
    chat_modes::{PermissionMode, ThinkingMode},
    error_codes::ErrorCode,
    start_selection::{ResolvedModelSelection, ResolvedStartSelection},
};
use garcon_execution::command_ledger::command_ledger_key;
use garcon_interface::domain_error::DomainError;
use tokio_util::task::TaskTracker;

use super::{
    super::{
        super::http_runs,
        physical_lifecycle::{fail_delete_at_trash_rename, seed_writer},
    },
    *,
};

const REQUEST: &str = "pending-delete-create";
const MESSAGE: &str = "pending-delete-message";

#[derive(Clone, Copy)]
enum Create {
    Plain,
    Snapshot,
    Fork,
    ForkRun,
}

impl Create {
    fn command_type(self) -> &'static str {
        match self {
            Self::Plain | Self::Snapshot => "chat-start",
            Self::Fork => "fork",
            Self::ForkRun => "fork-run",
        }
    }

    fn http_request(self, root: &Path) -> (&'static str, Value) {
        match self {
            Self::Plain => (
                "start",
                json!({
                    "origin": "interactive", "clientRequestId": REQUEST, "clientMessageId": MESSAGE,
                    "chatId": TARGET, "agentId": AGENT, "model": MODEL, "projectPath": root,
                    "agentSettings": settings(), "command": "Synthetic start after deletion",
                }),
            ),
            Self::Fork => (
                "fork",
                json!({
                    "sourceChatId": HEALTHY_CHAT, "chatId": TARGET, "clientRequestId": REQUEST,
                    "allowHandoffFork": true,
                }),
            ),
            Self::ForkRun => (
                "fork-run",
                json!({
                    "sourceChatId": HEALTHY_CHAT, "chatId": TARGET, "clientRequestId": REQUEST,
                    "clientMessageId": MESSAGE, "command": "Synthetic fork after deletion",
                    "allowHandoffFork": true,
                }),
            ),
            Self::Snapshot => unreachable!(),
        }
    }
}

async fn submit_snapshot(
    controller: &Controller,
    root: &Path,
    view: &TranscriptViewId,
) -> Result<AcceptedAgentStart, AgentStartFailure> {
    let commands = &controller.chats().execution.start_commands;
    let request = AgentStartRequest {
        selection: ResolvedStartSelection {
            model_selection: ResolvedModelSelection {
                model: MODEL.into(),
                api_provider_id: None,
                model_endpoint_id: None,
                model_protocol: None,
            },
            permission_mode: PermissionMode::Default,
            thinking_mode: ThinkingMode::None,
            agent_settings: settings(),
        },
        agent_id: AGENT,
        executor_id: "local",
        chat_id: TARGET,
        parent_chat_id: HEALTHY_CHAT,
        source_view_id: view,
        client_request_id: REQUEST.into(),
        client_message_id: MESSAGE.into(),
        command: "Synthetic snapshot after deletion",
        project_path: root.to_str().unwrap(),
        title: None,
        transcript_snapshot: Some(AgentStartSnapshot {
            source_chat_id: HEALTHY_CHAT,
            view_id: view,
            ordinal: 1,
        }),
    };
    let target = format!("chat:{TARGET}");
    let source = format!("chat:{HEALTHY_CHAT}");
    let signal = CancellationToken::new();
    commands
        .support
        .chat_mutation_lock
        .run_exclusive_many(&[&source, &target], || async {
            let deadline = interactive_deadline_at((commands.support.now)());
            commands
                .submit_script_start_locked(
                    request,
                    garcon_execution::start_commands::ApprovedScriptStart {
                        permissions: Default::default(),
                        guard: ScriptControlCheck::new(|| true),
                        preambles: Vec::new(),
                        reference: None,
                        exact_target_approval: false,
                    },
                    &signal,
                    deadline,
                    TaskTracker::new(),
                )
                .await
        })
        .await
}

fn assert_pending_reply(status: u16, reply: &Value) {
    assert_eq!(status, 409, "{reply}");
    assert_eq!(reply["errorCode"], "OWNERSHIP_TRANSFER_PENDING");
    assert_eq!(reply["retryable"], true);
}

async fn assert_unaccepted(controller: &Controller, create: Create) {
    let commands = &controller.chats().execution.start_commands;
    assert!(!controller.chats().registry().has_chat(TARGET));
    let key = command_ledger_key(create.command_type(), TARGET, REQUEST);
    assert!(commands.ledger.get_record(&key).await.is_none());
}

async fn exercise_create_gate(create: Create) {
    let root = tempfile::tempdir().unwrap();
    let recorder = Recorder::install(root.path());
    let _marker = recorder.mark_controller_loop();
    let controller = start_managed_controller(root.path(), 10).await;
    let gate = serving_gate(&controller, root.path()).await;
    let (_, source_view) = seed_writer(&gate, HEALTHY_CHAT).await;
    seed_writer(&gate, TARGET).await;
    let old_path = gate.database(TARGET).parent().unwrap().to_owned();
    fail_delete_at_trash_rename(&gate, TARGET).await;
    if matches!(create, Create::Plain) {
        let (route, body) = create.http_request(root.path());
        let (status, reply) = gate
            .client
            .exchange("POST", &format!("chats/{route}"), body)
            .await;
        assert_pending_reply(status, &reply);
        assert_unaccepted(&controller, create).await;
    }
    controller.shutdown().await.unwrap();

    tokio::fs::remove_dir_all(&old_path).await.unwrap();
    tokio::fs::write(&old_path, b"synthetic retained path")
        .await
        .unwrap();
    let provider = Rc::new(Provider::default());
    let controller = start_managed_test_controller(root.path(), &provider).await;
    assert!(controller.chats().ownership.has_pending(TARGET));
    let store = &controller.chats().execution.start_commands.transcript_store;
    assert!(matches!(
        store.capture_chat_key(TARGET),
        Err(LedgerKeyError::Admission(LedgerAdmissionError::UnknownChat))
    ));
    if matches!(create, Create::Snapshot) {
        let Err(failure) = submit_snapshot(&controller, root.path(), &source_view).await else {
            panic!("Snapshot start accepted a target with pending deletion");
        };
        assert_eq!(
            failure.cause.downcast_ref::<DomainError>().unwrap().code,
            ErrorCode::OWNERSHIP_TRANSFER_PENDING
        );
    } else {
        let (route, body) = create.http_request(root.path());
        let (status, _, reply) = http_runs::request(&controller, "POST", route, body).await;
        assert_pending_reply(status, &reply);
    }
    assert_unaccepted(&controller, create).await;
    assert_eq!(
        tokio::fs::read(&old_path).await.unwrap(),
        b"synthetic retained path"
    );
    controller.shutdown().await.unwrap();

    tokio::fs::remove_file(&old_path).await.unwrap();
    let controller = start_managed_test_controller(root.path(), &provider).await;
    controller
        .chats()
        .ownership
        .wait_for_provider_cleanup()
        .await;
    assert!(!controller.chats().ownership.has_pending(TARGET));
    assert!(!old_path.exists());
    let (started, launch) = oneshot::channel();
    if !matches!(create, Create::Fork) {
        provider.start.set(Some(started));
    }
    if matches!(create, Create::Snapshot) {
        let accepted = submit_snapshot(&controller, root.path(), &source_view)
            .await
            .unwrap_or_else(|failure| {
                panic!(
                    "Snapshot start refused after settlement: {:?}",
                    failure.cause
                )
            });
        (accepted.start)();
    } else {
        let (route, body) = create.http_request(root.path());
        let (status, _, reply) = http_runs::request(&controller, "POST", route, body).await;
        assert_eq!(
            status,
            if matches!(create, Create::Fork) {
                200
            } else {
                202
            },
            "{reply}"
        );
    }
    if !matches!(create, Create::Fork) {
        assert_eq!(timeout(WAIT, launch).await.unwrap().unwrap().chat, TARGET);
    }
    let commands = &controller.chats().execution.start_commands;
    assert!(
        commands
            .ledger
            .get_record(&command_ledger_key(create.command_type(), TARGET, REQUEST))
            .await
            .is_some()
    );
    assert!(controller.chats().registry().has_chat(TARGET));
    assert!(
        commands
            .transcript_store
            .existing_current_view(TARGET)
            .unwrap()
            .is_some()
    );
    controller.shutdown().await.unwrap();
}

#[tokio::test]
async fn plain_start_refuses_a_pending_delete_before_acceptance() {
    LocalSet::new()
        .run_until(exercise_create_gate(Create::Plain))
        .await;
}

#[tokio::test]
async fn snapshot_start_refuses_a_pending_delete_before_acceptance() {
    LocalSet::new()
        .run_until(exercise_create_gate(Create::Snapshot))
        .await;
}

#[tokio::test]
async fn fork_refuses_a_pending_delete_before_acceptance() {
    LocalSet::new()
        .run_until(exercise_create_gate(Create::Fork))
        .await;
}

#[tokio::test]
async fn fork_run_refuses_a_pending_delete_before_acceptance() {
    LocalSet::new()
        .run_until(exercise_create_gate(Create::ForkRun))
        .await;
}
