use std::{io, path::Path};

use garcon_base::json_file_store::JsonFileStore;
use garcon_chats::{
    registry_contracts::ChatRegistrySnapshot,
    store::{
        ChatRegistry, ChatRegistryOptions, ChatRegistryPatch, NewChatRegistryEntry,
        RegistryDurability, RegistryEvent, RegistryWriteFailure, RegistryWriter,
    },
};
use garcon_contract::{
    chat_id::ChatId, command_output::CommandWorkingDirectory, preambles::ChatPreambleSelection,
    project_resolution::ProjectResolution, ws_events::ChatProjectPathUpdatedPayload,
};
use garcon_execution::{
    turn_terminal_settlement::{ProducerLeaseState, TurnExecutionSnapshot},
    working_directory_settlement::{
        WorkingDirectoryBinding, WorkingDirectoryPorts, WorkingDirectorySettler,
    },
};
use garcon_interface::resources::ExecutorCallOptions;
use garcon_js::OptionalNullable;
use garcon_ledger::contracts::{TranscriptViewId, transcript_view_id};

use super::*;

const CHAT_ID: &str = "1783725900000200";
const READ_AT: &str = "2026-01-01T00:00:00.000Z";

#[derive(Default)]
struct RenameFailure {
    armed: Cell<bool>,
    entered: Notify,
    release: Notify,
}

#[async_trait(?Send)]
impl RegistryWriter for RenameFailure {
    async fn write(
        &self,
        path: &Path,
        snapshot: &ChatRegistrySnapshot,
    ) -> Result<(), RegistryWriteFailure> {
        if self.armed.replace(false) {
            self.entered.notify_one();
            self.release.notified().await;
            return Err(RegistryWriteFailure {
                renamed: false,
                cause: Box::new(io::Error::other("Synthetic disk failure")),
            });
        }
        RegistryWriter::write(&JsonFileStore::default(), path, snapshot).await
    }
}

struct DirectoryPorts(Rc<ChatRegistry>);

#[async_trait(?Send)]
impl WorkingDirectoryPorts for DirectoryPorts {
    fn get_chat(&self, chat: &str) -> Option<WorkingDirectoryBinding> {
        self.0.get_chat(chat).map(|entry| WorkingDirectoryBinding {
            agent_id: entry.agent_id,
            executor_id: entry.executor_id.as_option().cloned(),
            epoch: entry.agent_ownership_epoch,
            project_path: entry.project_path,
        })
    }

    fn existing_view_id(&self, _: &str) -> ExecutionOperationResult<Option<TranscriptViewId>> {
        Ok(Some(transcript_view_id(VIEW)?))
    }

    async fn inspect(
        &self,
        path: &str,
        _: &str,
        _: ExecutorCallOptions,
    ) -> ExecutionOperationResult<ProjectResolution> {
        Ok(ProjectResolution::Available {
            effective_project_key: path.into(),
        })
    }

    async fn update_observed_path(
        &self,
        chat: &str,
        update: ChatProjectPathUpdatedPayload,
    ) -> ExecutionOperationResult<bool> {
        Ok(self
            .0
            .update_observed_project_path(chat, update)
            .await?
            .is_some_and(|result| result.durability == RegistryDurability::Durable))
    }

    fn append_failure_notice(
        &self,
        _: &str,
        _: &TranscriptViewId,
        _: &str,
        _: &str,
    ) -> ExecutionOperationResult<()> {
        Ok(())
    }
}

struct OpenLease;

impl ProducerLeaseState for OpenLease {
    fn closed(&self) -> bool {
        false
    }
}

#[tokio::test]
async fn pauses_queued_work_when_a_cwd_write_fails_alongside_a_read_receipt() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let writer = Rc::new(RenameFailure::default());
            let registry = ChatRegistry::open_with_options(
                root.path(),
                ChatRegistryOptions {
                    save_delay: Duration::from_secs(60),
                    writer: writer.clone(),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
            let mut chat = NewChatRegistryEntry::new(
                ChatId::parse_str(CHAT_ID).unwrap(),
                "literal-test".into(),
                "test".into(),
                "/project".into(),
                ChatPreambleSelection {
                    revision: 0,
                    ordered_preamble_ids: vec![],
                },
            );
            chat.entry.agent_ownership_epoch = "epoch-1".into();
            registry.add_chat(chat).unwrap();
            registry.flush().await.unwrap();
            let published = Rc::new(Cell::new(false));
            let _path_listener = registry.subscribe(Rc::new({
                let published = published.clone();
                move |event| {
                    if matches!(event, RegistryEvent::ChatProjectPathUpdated(_)) {
                        published.set(true);
                    }
                    Ok(())
                }
            }));

            let settler = Rc::new(WorkingDirectorySettler::new(
                Rc::new(DirectoryPorts(registry.clone())),
                Rc::default(),
            ));
            let (execution, ports) =
                fixture_with_settlement("literal-cwd-disk", || "queue-id".into(), Some(settler));
            let reserved = execution
                .reserve_direct_turn(&crate::fixture_chat_id(CHAT_ID), &identity("first"))
                .unwrap();
            ports.released.notify_one();
            run(&execution, reserved).await.unwrap();
            execution
                .create_chat_queue_entry(CHAT_ID, "pending".into(), None)
                .await
                .unwrap();
            execution.mark_run_terminal_committed(CHAT_ID, "first");

            let terminal = TurnEventMetadata {
                agent_ownership_epoch: Some("epoch-1".into()),
                working_directory: Some(CommandWorkingDirectory::Reported {
                    path: "/project/next".into(),
                }),
                execution_snapshot: Some(TurnExecutionSnapshot {
                    agent_id: "literal-test".into(),
                    executor_id: "local".into(),
                    project_path: "/project".into(),
                    transcript_view_id: VIEW.into(),
                    producer_lease: Rc::new(OpenLease),
                }),
                ..turn("first")
            };
            writer.armed.set(true);
            let mark_read_during_write = async {
                writer.entered.notified().await;
                assert_eq!(registry.get_chat(CHAT_ID).unwrap().project_path, "/project");
                registry
                    .update_chat(
                        CHAT_ID,
                        ChatRegistryPatch {
                            last_read_at: Some(OptionalNullable::some(READ_AT.into())),
                            ..Default::default()
                        },
                    )
                    .unwrap();
                writer.release.notify_one();
            };
            let (settled, ()) = tokio::time::timeout(Duration::from_secs(3), async {
                tokio::join!(
                    execution.on_agent_turn_terminal(
                        CHAT_ID,
                        Some(&terminal),
                        AgentTurnSettlementOutcome::Finished
                    ),
                    mark_read_during_write,
                )
            })
            .await
            .unwrap();
            assert!(matches!(
                settled.unwrap(),
                WorkingDirectorySettlement::Failed { message } if message.contains("Synthetic disk failure")
            ));
            assert_paused_literal_turn(&execution, &ports, CHAT_ID).await;
            tokio::time::timeout(Duration::from_secs(3), execution.check_chat_idle(CHAT_ID))
                .await
                .expect("the paused queue must not launch another provider turn")
                .unwrap();
            let live = registry.get_chat(CHAT_ID).unwrap();
            assert_eq!(live.project_path, "/project");
            assert_eq!(live.last_read_at.as_deref(), Some(READ_AT));
            let path = root.path().join("chats.json");
            let stored: Value = garcon_js::json::from_slice(&tokio::fs::read(&path).await.unwrap()).unwrap();
            assert_eq!(stored["sessions"][CHAT_ID]["projectPath"], "/project");
            registry.flush().await.unwrap();
            let stored: Value = garcon_js::json::from_slice(&tokio::fs::read(&path).await.unwrap()).unwrap();
            assert_eq!(stored["sessions"][CHAT_ID]["projectPath"], "/project");
            assert_eq!(stored["sessions"][CHAT_ID]["lastReadAt"], READ_AT);
            assert!(!published.get(), "the rejected path must not be published");
        })
        .await;
}
