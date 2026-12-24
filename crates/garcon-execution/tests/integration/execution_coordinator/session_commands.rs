use std::{cell::Cell, path::Path, rc::Rc};

use async_trait::async_trait;
use garcon_base::keyed_lock::KeyedLock;
use garcon_chats::{
    chat_tag_mutation_service::{
        ChatTagMutationService, TagArchiveState, TagBoardCatalog, TagCatalogLease,
    },
    store::{ChatRegistry, ChatRegistryPatch},
};
use garcon_contract::{
    agents::AgentModelOption,
    chat_command_contracts::{AgentRunCommandRequest, CommandStatus},
    chat_id::parse_chat_id,
    chat_modes::PermissionMode,
    error_codes::ErrorCode,
};
use garcon_execution::{
    agent_run_command_input::agent_run_command_payload,
    catalog_service::{AgentCatalogService, CatalogEndpointResolver, ModelImageSupport},
    command_ledger::{
        CommandLedger, CommandLedgerChange, CommandLedgerStatus, LedgerAcceptInput,
        LedgerAcceptResult, command_ledger_key,
    },
    command_support::CommandSupport,
    command_validation_error::CommandValidationError,
    session_commands::{
        ChatDeletionGuard, CommandExecutionControlError, ScheduleAcceptedHttpRun, SessionCommands,
    },
    session_types::RunAgentTurnOptions,
    turn_identity::TurnCommandType,
    turn_terminal_settlement::AgentTurnSettlementOutcome,
    types::{
        ChatExecutionCommands, DirectInputPreparation, DirectInputPreparationContext,
        DirectInputPreparationOperation, ExecutionOperationResult,
    },
};
use garcon_interface::domain_error::{AssertAuthority, DomainError};
use garcon_js::{clock::ManualClock, json::Opaque};
use garcon_ledger::store::TranscriptLedgerStore;
use garcon_remote_client::directory::AgentDirectory;
use garcon_stores::api_providers::{
    access::ApiProviderAccess, assignments::ApiProviderAssignmentStore,
    endpoint_resolver::ApiProviderEndpointResolver, store::ApiProviderStore,
};
use serde_json::json;
use tokio::task::LocalSet;

use super::{
    ChatExecutionCoordinator, fixture,
    queue_commands::{CHAT, Offline, Transcript, chat_registry},
    turn,
};

mod browser_run_dispatch;

pub(super) struct Unused;

impl CatalogEndpointResolver for Unused {
    fn model_supports_images(&self, _: ModelImageSupport<'_>) -> ExecutionOperationResult<bool> {
        Err("unexpected model lookup".into())
    }

    fn get_model_options(
        &self,
        _: &str,
        _: &str,
    ) -> ExecutionOperationResult<Vec<AgentModelOption>> {
        Err("unexpected catalog lookup".into())
    }
}

#[async_trait(?Send)]
impl TagBoardCatalog for Unused {
    async fn acquire_revision(
        &self,
        _: u64,
    ) -> ExecutionOperationResult<Box<dyn TagCatalogLease + '_>> {
        Err("unexpected board lookup".into())
    }
}

#[async_trait(?Send)]
impl TagArchiveState for Unused {
    async fn confirm_archive_state(&self, _: &str) -> ExecutionOperationResult<bool> {
        Err("unexpected archive lookup".into())
    }
}

pub(super) async fn test_endpoints(root: &Path) -> Rc<ApiProviderEndpointResolver> {
    let path = root.to_str().unwrap();
    ApiProviderAssignmentStore::initialize_fresh_workspace(root)
        .await
        .unwrap();
    Rc::new(ApiProviderEndpointResolver::new(
        ApiProviderAccess::new(
            ApiProviderStore::open(path, Rc::new(ManualClock::new(60_123)))
                .await
                .unwrap(),
            ApiProviderAssignmentStore::open(path).await.unwrap(),
            Rc::new(|id| id == "local"),
        ),
        Rc::new(|_, _| Ok(vec![])),
    ))
}

pub(super) async fn commands(
    root: &Path,
    queue: Rc<ChatExecutionCoordinator>,
) -> Rc<SessionCommands> {
    commands_with_deletion_guard(root, queue, Rc::new(|_| Ok(()))).await
}

pub(super) async fn commands_with_deletion_guard(
    root: &Path,
    queue: Rc<ChatExecutionCoordinator>,
    deletion_guard: Rc<ChatDeletionGuard>,
) -> Rc<SessionCommands> {
    let chats = chat_registry(root).await.unwrap();
    let directory = Rc::new(AgentDirectory::new(Rc::new(Offline)));
    let endpoints = test_endpoints(root).await;
    commands_with(root, queue, chats, directory, endpoints, deletion_guard).await
}

pub(super) async fn commands_with(
    root: &Path,
    queue: Rc<ChatExecutionCoordinator>,
    chats: Rc<ChatRegistry>,
    directory: Rc<AgentDirectory>,
    endpoints: Rc<ApiProviderEndpointResolver>,
    deletion_guard: Rc<ChatDeletionGuard>,
) -> Rc<SessionCommands> {
    let lock = Rc::new(KeyedLock::new());
    let transcripts = Rc::new(
        TranscriptLedgerStore::new_managed(root.to_str().unwrap(), Default::default()).unwrap(),
    );
    transcripts.register_chat_key(CHAT).unwrap();
    Rc::new(SessionCommands {
        support: CommandSupport {
            chats: chats.clone(),
            adoption: Rc::new(Transcript),
            transcripts: transcripts.clone(),
            chat_mutation_lock: lock.clone(),
            now: Rc::new(|| 0.0),
            tasks: Default::default(),
        },
        queue,
        ledger: Rc::new(
            CommandLedger::new(Default::default(), Rc::new(ManualClock::new(60_123))).unwrap(),
        ),
        catalog: Rc::new(AgentCatalogService::new(directory.clone(), Rc::new(Unused))),
        endpoints,
        directory,
        tags: ChatTagMutationService::new(chats, lock, Rc::new(Unused), Rc::new(Unused)),
        transcripts,
        new_id: Rc::new(|| "turn-command".into()),
        ownership_transfer_pending: Rc::new(|_| false),
        deletion_guard,
    })
}

#[tokio::test]
async fn retries_unpublished_admission_failure_without_dispatching_a_duplicate() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let (queue, ports) = fixture("receipt");
            let commands = commands(root.path(), queue.clone()).await;
            let input: AgentRunCommandRequest = serde_json::from_value(json!({
                "chatId": CHAT, "transcriptViewId": "view-1", "command": "synthetic prompt",
                "clientRequestId": "a", "clientMessageId": "message", "tagsToAdd": ["synthetic"],
            }))
            .unwrap();
            let reservation = queue.reserve_transcript_snapshot(CHAT).unwrap();
            let error = commands.submit_direct_run(input.clone()).await.unwrap_err();
            let busy = error
                .downcast_ref::<CommandExecutionControlError>()
                .unwrap();
            assert_eq!(busy.validation.code, ErrorCode::SESSION_BUSY);
            assert_eq!(busy.control.version, 0);
            queue
                .release_transcript_snapshot(&reservation)
                .await
                .unwrap();
            let accepted = commands.submit_direct_run(input.clone()).await.unwrap();
            assert_eq!(accepted.accepted.status, CommandStatus::Accepted);
            assert!(accepted.accepted.tag_mutation.is_some());
            let duplicate = commands.submit_direct_run(input).await.unwrap();
            assert_eq!(duplicate.accepted.status, CommandStatus::Duplicate);
            assert_eq!(duplicate.accepted.turn_id, accepted.accepted.turn_id);
            assert_eq!(
                duplicate.accepted.chat_id,
                parse_chat_id(&json!(CHAT)).unwrap()
            );
            ports.launched.notified().await;
            queue
                .on_agent_turn_terminal(
                    CHAT,
                    Some(&turn("turn-command")),
                    AgentTurnSettlementOutcome::Finished,
                )
                .await
                .unwrap();
            ports.released.notify_one();
            queue.wait_for_dispatches().await.unwrap();
            assert_eq!(
                ports
                    .effects
                    .borrow()
                    .iter()
                    .filter(|effect| effect[0] == "run")
                    .count(),
                1
            );
        })
        .await;
}

#[tokio::test]
async fn forwarded_direct_run_reports_owned_execution_before_inherited_bypass_denial() {
    for mode in [
        PermissionMode::BypassPermissions,
        PermissionMode::ManualBypass,
    ] {
        assert_forwarded_bypass_precedence(mode).await;
    }
}

async fn assert_forwarded_bypass_precedence(mode: PermissionMode) {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let (queue, ports) = fixture("receipt");
            let commands = commands(root.path(), queue.clone()).await;
            commands
                .support
                .chats
                .update_chat_flushed(
                    CHAT,
                    ChatRegistryPatch {
                        permission_mode: Some(mode),
                        ..Default::default()
                    },
                )
                .await
                .unwrap()
                .unwrap();
            let input: AgentRunCommandRequest = serde_json::from_value(json!({
                "chatId": CHAT, "transcriptViewId": "view-1", "command": "synthetic prompt",
                "clientRequestId": "fresh-request", "clientMessageId": "fresh-message",
                "permissionFallbackPolicy": "require-explicit-bypass",
            }))
            .unwrap();
            let submit = |input: AgentRunCommandRequest, check: AssertAuthority| {
                let commands = commands.clone();
                async move {
                    let chat_id = input.chat_id.clone();
                    commands
                        .support
                        .with_chat_mutation_locks(&[chat_id], {
                            let commands = commands.clone();
                            move |deadline| async move {
                                commands
                                    .submit_cli_run_locked(input, deadline, &check)
                                    .await
                            }
                        })
                        .await
                }
            };
            let allow: AssertAuthority = Rc::new(|| Ok(()));
            let reservation = queue.reserve_transcript_snapshot(CHAT).unwrap();
            let busy = submit(input.clone(), allow.clone()).await.unwrap_err();
            let busy = busy.downcast_ref::<DomainError>().unwrap();
            assert_eq!(
                (busy.status, busy.code, busy.retryable),
                (409, ErrorCode::SESSION_BUSY, true)
            );

            let revoked = submit(
                input.clone(),
                Rc::new({
                    let first = Cell::new(true);
                    move || {
                        if first.replace(false) {
                            Ok(())
                        } else {
                            Err(DomainError::new(
                                ErrorCode::CLI_ACCESS_DENIED,
                                "Synthetic revocation",
                                403,
                                false,
                            ))
                        }
                    }
                }),
            )
            .await
            .unwrap_err();
            assert_eq!(
                revoked.downcast_ref::<DomainError>().unwrap().code,
                ErrorCode::CLI_ACCESS_DENIED
            );

            let prior = AgentRunCommandRequest {
                client_request_id: "original-request".into(),
                client_message_id: "original-message".into(),
                ..input.clone()
            };
            let LedgerAcceptResult::Accepted { record } = commands
                .ledger
                .accept(&LedgerAcceptInput {
                    command_type: "agent-run".into(),
                    chat_id: CHAT.into(),
                    client_request_id: prior.client_request_id.clone(),
                    payload: agent_run_command_payload(&prior, &prior.client_message_id).unwrap(),
                    turn_id: Some("original-turn".into()),
                    entry_id: None,
                })
                .await
                .unwrap()
            else {
                panic!("fresh acceptance expected");
            };
            commands
                .ledger
                .update(
                    &record.key,
                    [CommandLedgerChange::Status(CommandLedgerStatus::Scheduled)],
                )
                .await
                .unwrap()
                .unwrap();
            let duplicate = submit(prior.clone(), allow.clone()).await.unwrap();
            assert_eq!(duplicate.accepted.status, CommandStatus::Duplicate);
            assert_eq!(duplicate.accepted.turn_id, "original-turn");
            for changed in [
                AgentRunCommandRequest {
                    permission_fallback_policy: None,
                    ..prior.clone()
                },
                AgentRunCommandRequest {
                    command: "different prompt".into(),
                    ..prior
                },
            ] {
                let conflict = submit(changed, allow.clone()).await.unwrap_err();
                assert_eq!(
                    conflict
                        .downcast_ref::<CommandValidationError>()
                        .unwrap()
                        .code,
                    ErrorCode::IDEMPOTENCY_CONFLICT
                );
            }

            queue
                .release_transcript_snapshot(&reservation)
                .await
                .unwrap();
            let idle = submit(input.clone(), allow).await.unwrap_err();
            let idle = idle.downcast_ref::<CommandValidationError>().unwrap();
            assert_eq!(
                (idle.status, idle.code, idle.retryable),
                (422, ErrorCode::EXPLICIT_BYPASS_REQUIRED, false)
            );
            assert!(
                commands
                    .ledger
                    .get_record(&command_ledger_key(
                        "agent-run",
                        CHAT,
                        &input.client_request_id
                    ))
                    .await
                    .is_none()
            );
            assert!(ports.effects.borrow().is_empty());
        })
        .await;
}

#[tokio::test]
async fn forwarded_cli_run_inherits_saved_bypass_modes_without_strict_fallback_policy() {
    LocalSet::new()
        .run_until(async {
            let allow: AssertAuthority = Rc::new(|| Ok(()));
            for mode in [
                PermissionMode::BypassPermissions,
                PermissionMode::ManualBypass,
            ] {
                let root = tempfile::tempdir().unwrap();
                let (queue, ports) = fixture("receipt");
                let commands = commands(root.path(), queue.clone()).await;
                commands
                    .support
                    .chats
                    .update_chat_flushed(
                        CHAT,
                        ChatRegistryPatch {
                            permission_mode: Some(mode),
                            ..Default::default()
                        },
                    )
                    .await
                    .unwrap()
                    .unwrap();
                let strict: AgentRunCommandRequest = serde_json::from_value(json!({
                    "chatId": CHAT, "transcriptViewId": "view-1", "command": "strict prompt",
                    "clientRequestId": "strict-request", "clientMessageId": "strict-message",
                    "permissionFallbackPolicy": "require-explicit-bypass",
                }))
                .unwrap();
                let strict_err = commands
                    .support
                    .with_chat_mutation_locks(std::slice::from_ref(&strict.chat_id), {
                        let commands = commands.clone();
                        let allow = allow.clone();
                        let strict = strict.clone();
                        move |deadline| async move {
                            commands
                                .submit_cli_run_locked(strict, deadline, &allow)
                                .await
                        }
                    })
                    .await
                    .unwrap_err();
                let strict_err = strict_err.downcast_ref::<CommandValidationError>().unwrap();
                assert_eq!(
                    (strict_err.status, strict_err.code, strict_err.retryable),
                    (422, ErrorCode::EXPLICIT_BYPASS_REQUIRED, false)
                );
                assert!(ports.effects.borrow().is_empty());

                let inherit: AgentRunCommandRequest = serde_json::from_value(json!({
                    "chatId": CHAT, "transcriptViewId": "view-1", "command": "inherit prompt",
                    "clientRequestId": "inherit-request", "clientMessageId": "inherit-message",
                }))
                .unwrap();
                let accepted = commands
                    .support
                    .with_chat_mutation_locks(std::slice::from_ref(&inherit.chat_id), {
                        let commands = commands.clone();
                        let allow = allow.clone();
                        let inherit = inherit.clone();
                        move |deadline| async move {
                            commands
                                .submit_cli_run_locked(inherit, deadline, &allow)
                                .await
                        }
                    })
                    .await
                    .unwrap();
                assert_eq!(accepted.accepted.status, CommandStatus::Accepted);
                ports.launched.notified().await;
                queue
                    .on_agent_turn_terminal(
                        CHAT,
                        Some(&turn("turn-command")),
                        AgentTurnSettlementOutcome::Finished,
                    )
                    .await
                    .unwrap();
                ports.released.notify_one();
                queue.wait_for_dispatches().await.unwrap();
                assert_eq!(
                    ports
                        .effects
                        .borrow()
                        .iter()
                        .filter(|effect| effect[0] == "run")
                        .count(),
                    1
                );
            }
        })
        .await;
}

#[tokio::test]
async fn lock_held_http_admission_retains_the_original_scheduled_retry_policy() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let (queue, ports) = fixture("receipt");
            let commands = commands(root.path(), queue).await;
            let input: AgentRunCommandRequest = serde_json::from_value(json!({
                "chatId": CHAT, "transcriptViewId": "view-1", "command": "synthetic prompt",
                "clientRequestId": "scheduled-request", "clientMessageId": "scheduled-input",
            }))
            .unwrap();
            let LedgerAcceptResult::Accepted { record } = commands
                .ledger
                .accept(&LedgerAcceptInput {
                    command_type: "agent-run".into(),
                    chat_id: CHAT.into(),
                    client_request_id: input.client_request_id.clone(),
                    payload: agent_run_command_payload(&input, &input.client_message_id).unwrap(),
                    turn_id: Some("rejected-turn".into()),
                    entry_id: None,
                })
                .await
                .unwrap()
            else {
                panic!("fresh acceptance expected");
            };
            commands
                .ledger
                .update(
                    &record.key,
                    [CommandLedgerChange::Status(CommandLedgerStatus::Rejected)],
                )
                .await
                .unwrap();
            let retry =
                commands
                    .support
                    .with_chat_mutation_locks(std::slice::from_ref(&input.chat_id), {
                        let (commands, input) = (commands.clone(), input.clone());
                        move |deadline| async move {
                            commands
                                .submit_http_run_locked(&input, Some(deadline))
                                .await
                        }
                    });
            let accepted = tokio::time::timeout(std::time::Duration::from_secs(1), retry)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(accepted.status, CommandStatus::Duplicate);
            assert_eq!(accepted.turn_id, "rejected-turn");
            let browser_failure = commands.submit_direct_run(input).await.unwrap_err();
            assert_eq!(
                browser_failure
                    .downcast_ref::<CommandValidationError>()
                    .unwrap()
                    .code,
                ErrorCode::INTERNAL_ERROR,
            );
            assert!(ports.effects.borrow().is_empty());
        })
        .await;
}

struct ForkPreparation {
    calls: Cell<u32>,
    lock: Rc<KeyedLock>,
    keys: [String; 2],
}

#[async_trait(?Send)]
impl DirectInputPreparation for ForkPreparation {
    fn operation(&self) -> DirectInputPreparationOperation {
        DirectInputPreparationOperation::ForkRun
    }

    async fn prepare(
        &self,
        context: DirectInputPreparationContext<'_>,
    ) -> ExecutionOperationResult<garcon_execution::types::DirectInputPreparationOutcome> {
        (context.assert_admission_active)()?;
        for key in &self.keys {
            let mut waiter = std::pin::pin!(self.lock.run_exclusive(key, || async {}, None));
            assert!(futures::poll!(&mut waiter).is_pending());
        }
        self.calls.set(self.calls.get() + 1);
        Ok(Default::default())
    }

    async fn compensate(&self) -> ExecutionOperationResult<()> {
        Err("unexpected fork compensation".into())
    }
}

#[tokio::test]
async fn schedules_an_accepted_fork_with_preparation_under_both_mutation_locks() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let (queue, ports) = fixture("receipt");
            let commands = commands(root.path(), queue.clone()).await;
            let target = parse_chat_id(&json!(CHAT)).unwrap();
            let source = parse_chat_id(&json!("1783725900000001")).unwrap();
            let preparation = Rc::new(ForkPreparation {
                calls: Cell::new(0),
                lock: commands.support.chat_mutation_lock.clone(),
                keys: [format!("chat:{source}"), format!("chat:{target}")],
            });
            let accepted = commands
                .support
                .with_chat_mutation_locks(&[source, target], {
                    let commands = commands.clone();
                    let preparation = preparation.clone();
                    move |deadline| async move {
                        let record = commands
                            .ledger
                            .accept(&LedgerAcceptInput {
                                command_type: "fork-run".into(),
                                chat_id: CHAT.into(),
                                client_request_id: "fork-request".into(),
                                payload: Opaque::from_value(json!({"command":"synthetic prompt"})),
                                turn_id: Some("fork-turn".into()),
                                entry_id: None,
                            })
                            .await?;
                        commands
                            .schedule_accepted_http_run_locked(
                                record,
                                ScheduleAcceptedHttpRun {
                                    content: "synthetic prompt".into(),
                                    client_message_id: "fork-message".into(),
                                    options: RunAgentTurnOptions {
                                        command_type: Some(TurnCommandType::ForkRun),
                                        ..Default::default()
                                    },
                                    user_message_presentation: None,
                                    admission_deadline: Some(deadline),
                                    preparation: Some(preparation),
                                    handoff: false,
                                },
                            )
                            .await
                    }
                })
                .await
                .unwrap();
            assert_eq!(preparation.calls.get(), 1);
            assert_eq!(accepted.command_type, "fork-run");
            assert_eq!(accepted.turn_id, "fork-turn");
            assert_eq!(accepted.status, CommandStatus::Accepted);
            ports.launched.notified().await;
            ports.released.notify_one();
            queue.wait_for_dispatches().await.unwrap();
        })
        .await;
}
