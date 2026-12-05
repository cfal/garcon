use async_trait::async_trait;
use garcon_contract::{
    command_output::CommandWorkingDirectory,
    project_resolution::{ProjectResolution, ProjectUnavailableReason},
    ws_events::ChatProjectPathUpdatedPayload,
};
use garcon_execution::{
    turn_terminal_settlement::{
        TurnEventMetadata, TurnExecutionSnapshot, WorkingDirectorySettlement,
        WorkingDirectorySettlementPort,
    },
    types::ExecutionOperationResult,
    working_directory_settlement::{
        WorkingDirectoryBinding, WorkingDirectoryPorts, WorkingDirectorySettler,
    },
};
use garcon_interface::resources::ExecutorCallOptions;
use garcon_ledger::storage_gate::Recorder;
use rusqlite::{Connection, OpenFlags};

use super::*;

struct CwdPorts {
    store: Rc<TranscriptLedgerStore>,
    ledger: Rc<TranscriptLedgerService>,
    chats: Rc<garcon_chats::store::ChatRegistry>,
    entered: Cell<Option<oneshot::Sender<()>>>,
    proceed: Cell<Option<oneshot::Receiver<()>>>,
}

#[async_trait(?Send)]
impl WorkingDirectoryPorts for CwdPorts {
    fn get_chat(&self, chat: &str) -> Option<WorkingDirectoryBinding> {
        self.chats.get_chat(chat).map(|chat| WorkingDirectoryBinding {
            agent_id: chat.agent_id,
            executor_id: chat.executor_id.as_option().cloned(),
            epoch: chat.agent_ownership_epoch,
            project_path: chat.project_path,
        })
    }

    fn existing_view_id(&self, chat: &str) -> ExecutionOperationResult<Option<TranscriptViewId>> {
        Ok(self.store.existing_current_view(chat)?.map(|view| view.view_id))
    }

    async fn inspect(
        &self,
        _: &str,
        _: &str,
        _: ExecutorCallOptions,
    ) -> ExecutionOperationResult<ProjectResolution> {
        self.entered.take().unwrap().send(()).unwrap();
        self.proceed.take().unwrap().await?;
        Ok(ProjectResolution::Unavailable {
            reason: ProjectUnavailableReason::NotFound,
        })
    }

    async fn update_observed_path(
        &self,
        _: &str,
        _: ChatProjectPathUpdatedPayload,
    ) -> ExecutionOperationResult<bool> {
        panic!("an unavailable path must not be saved");
    }

    fn append_failure_notice(
        &self,
        chat: &str,
        view: &TranscriptViewId,
        title: &str,
        content: &str,
    ) -> ExecutionOperationResult<()> {
        self.ledger.append_notice(chat, view, TranscriptNoticeInput {
            title: Some(title),
            content,
            detail: None,
            at: None,
        })?;
        Ok(())
    }
}

#[tokio::test]
#[ignore = "uses the exclusive storage gate recorder"]
async fn closed_producer_settlement_does_not_reopen_or_append() {
    LocalSet::new()
        .run_until(async {
            let recorder = Recorder::install();
            let _controller_loop = recorder.mark_controller_loop();
            let f = Fixture::open(true).await;
            let (entered, inspecting) = oneshot::channel();
            let (release, proceed) = oneshot::channel();
            let ports = Rc::new(CwdPorts {
                store: f.store.clone(),
                ledger: f.ledger.clone(),
                chats: f.controller.chats().registry(),
                entered: Cell::new(Some(entered)),
                proceed: Cell::new(Some(proceed)),
            });
            let chat = ports.get_chat(CHAT).unwrap();
            let lease = f.ledger.open_producer(CHAT, AGENT).unwrap();
            let turn = TurnEventMetadata {
                agent_ownership_epoch: Some(chat.epoch),
                working_directory: Some(CommandWorkingDirectory::Reported {
                    path: "/missing/project".into(),
                }),
                execution_snapshot: Some(TurnExecutionSnapshot {
                    agent_id: chat.agent_id,
                    executor_id: "local".into(),
                    project_path: chat.project_path,
                    transcript_view_id: f.view.to_string(),
                    producer_lease: lease.clone(),
                }),
                ..Default::default()
            };
            let settle = tokio::task::spawn_local(async move {
                WorkingDirectorySettler::new(ports, Rc::default())
                    .settle(CHAT, &turn, &|| true)
                    .await
                    .unwrap()
            });
            timeout(WAIT, inspecting).await.unwrap().unwrap();
            let expected = f.store.high_watermark(CHAT).unwrap().ordinal;
            lease.close().unwrap();
            let key = f.ledger.capture_chat_key(CHAT).unwrap();
            f.store.evict_if_idle(&key).await.unwrap();
            assert!(f.ledger.pin_installed(&key).is_err());

            let before = recorder.loop_io();
            release.send(()).unwrap();
            assert!(matches!(
                timeout(WAIT, settle).await.unwrap().unwrap(),
                WorkingDirectorySettlement::Settled
            ));
            let after = recorder.loop_io();
            assert_eq!(after.opens_on_loop, before.opens_on_loop);
            assert_eq!(after.closes_on_loop, before.closes_on_loop);
            assert_eq!(after.opens_in_callback, before.opens_in_callback);
            assert_eq!(after.closes_in_callback, before.closes_in_callback);
            assert_eq!(after.handle_drops_on_loop, before.handle_drops_on_loop);
            let db = Connection::open_with_flags(&f.db, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
            let actual: u64 = db
                .query_row(
                    "SELECT max(ordinal) FROM transcript_rows WHERE view_id = ?",
                    [f.view.as_str()],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(actual, expected);
            db.close().unwrap();
            f.close().await;
        })
        .await;
}
