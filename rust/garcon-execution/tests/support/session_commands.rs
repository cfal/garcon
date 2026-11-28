use std::rc::Rc;

use async_trait::async_trait;
use garcon_base::keyed_lock::KeyedLock;
use garcon_chats::chat_tag_mutation_service::{
    ChatTagMutationService, TagArchiveState, TagBoardCatalog, TagCatalogLease,
};
use garcon_contract::{
    agents::AgentModelOption,
    chat_command_contracts::{CommandStatus, parse_agent_run_command_request},
    chat_id::parse_chat_id,
    error_codes::ErrorCode,
};
use garcon_execution::{
    catalog_service::{AgentCatalogService, CatalogEndpointResolver, ModelImageSupport},
    command_ledger::CommandLedger,
    command_support::CommandSupport,
    directory::AgentDirectory,
    session_commands::{CommandExecutionControlError, SessionCommands},
    turn_terminal_settlement::AgentTurnSettlementOutcome,
    types::{ChatExecutionCommands, ExecutionOperationResult},
};
use garcon_js::clock::ManualClock;
use garcon_ledger::store::TranscriptLedgerStore;
use serde_json::json;
use tokio::task::LocalSet;

use super::{
    fixture,
    queue_commands::{CHAT, Offline, Transcript, chat_registry},
    turn,
};

struct Unused;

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

#[tokio::test]
async fn retries_unpublished_admission_failure_without_dispatching_a_duplicate() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let chats = chat_registry(root.path()).await.unwrap();
            let lock = Rc::new(KeyedLock::new());
            let (queue, ports) = fixture("receipt");
            let directory = Rc::new(AgentDirectory::new(Rc::new(Offline)));
            let commands = Rc::new(SessionCommands {
                support: CommandSupport {
                    chats: chats.clone(),
                    adoption: Rc::new(Transcript),
                    chat_mutation_lock: lock.clone(),
                    now: Rc::new(|| 0.0),
                },
                queue: queue.clone(),
                ledger: Rc::new(
                    CommandLedger::new(Default::default(), Rc::new(ManualClock::new(60_123)))
                        .unwrap(),
                ),
                catalog: Rc::new(AgentCatalogService::new(directory.clone(), Rc::new(Unused))),
                directory,
                tags: ChatTagMutationService::new(chats, lock, Rc::new(Unused), Rc::new(Unused)),
                transcripts: Rc::new(
                    TranscriptLedgerStore::new(root.path().to_str().unwrap(), Default::default())
                        .unwrap(),
                ),
                new_id: Rc::new(|| "turn-command".into()),
            });
            let input = parse_agent_run_command_request(&json!({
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
