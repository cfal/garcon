use std::{cell::RefCell, rc::Rc, time::Duration};

use garcon_chats::store::{ChatRegistry, NewChatRegistryEntry};
use garcon_contract::{
    chat_id::parse_chat_id, command_output::CommandWorkingDirectory,
    preambles::ChatPreambleSelection, ws_events::ChatProjectPathUpdatedPayload,
};
use garcon_execution::{
    registered_working_directory::RegisteredWorkingDirectory,
    transcript_notice_writer::{AppendTranscriptNotice, TranscriptNoticeInput},
    turn_terminal_settlement::{
        ProducerLeaseState, TurnEventMetadata, TurnExecutionSnapshot, WorkingDirectorySettlement,
        WorkingDirectorySettlementPort,
    },
    types::ExecutionOperationResult,
    working_directory_settlement::{WorkingDirectoryPorts, WorkingDirectorySettler},
};
use garcon_ledger::{
    contracts::{TranscriptViewId, transcript_view_id},
    store::{InitializeViewInput, TranscriptLedgerStore},
};

use garcon_remote_client::executor_manager_fixture::fixture;
use serde_json::{Value, json};
use tokio::{task::LocalSet, time::timeout};

#[derive(Default)]
struct Notices(RefCell<Vec<Value>>);

impl AppendTranscriptNotice for Notices {
    fn append_notice(
        &self,
        chat: &str,
        view: &TranscriptViewId,
        input: TranscriptNoticeInput<'_>,
    ) -> ExecutionOperationResult<()> {
        self.0
            .borrow_mut()
            .push(json!([chat, view, input.title, input.content, input.at]));
        assert!(input.detail.is_none());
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
async fn working_directory_adapter_persists_confirmed_paths_and_reports_to_the_bound_view() {
    LocalSet::new().run_until(async {
        const CHAT: &str = "1783725900000200";
        let (root, manager, _remote) = fixture().await;
        let chats = ChatRegistry::open(root.path()).await.unwrap();
        let mut chat = NewChatRegistryEntry::new(parse_chat_id(&json!(CHAT)).unwrap(), "test".into(), "model".into(), "/original".into(),
            ChatPreambleSelection { revision: 0, ordered_preamble_ids: vec![] });
        chat.entry.agent_ownership_epoch = "owner".into();
        chats.add_chat(chat).unwrap();
        let ledger_root = root.path().join("ledger");
        let ledger = Rc::new(TranscriptLedgerStore::new_managed(ledger_root.to_str().unwrap(), Default::default()).unwrap());
        let view = ledger.seed_view_for_test(CHAT, InitializeViewInput {
            view_id: Some(transcript_view_id("working-directory-view").unwrap()), content_start_ordinal: 1, rows: &[],
        }).await.unwrap();
        let notices = Rc::new(Notices::default());
        let ports = Rc::new(RegisteredWorkingDirectory { chats: chats.clone(), executors: manager.clone(), ledger: ledger.clone(), notices: notices.clone() });
        assert!(ports.update_observed_path(CHAT, ChatProjectPathUpdatedPayload {
            chat_id: CHAT.into(), project_path: "/confirmed".into(), effective_project_key: "/confirmed".into(), previous_project_path: "/original".into(),
        }).await.unwrap());
        let settler = WorkingDirectorySettler::new(ports, Rc::default());
        let turn = TurnEventMetadata {
            agent_ownership_epoch: Some("owner".into()), working_directory: Some(CommandWorkingDirectory::Reported { path: "/unavailable".into() }),
            execution_snapshot: Some(TurnExecutionSnapshot {
                agent_id: "test".into(), executor_id: "local".into(), project_path: "/confirmed".into(), transcript_view_id: view.view_id.to_string(), producer_lease: Rc::new(OpenLease),
            }),
            ..Default::default()
        };
        let result = settler.settle(CHAT, &turn, &|| true).await.unwrap();
        let message = "Command completed, but its working directory could not be synchronized: Error: unexpected project service request";
        assert_eq!(result, WorkingDirectorySettlement::Failed { message: message.into() });
        assert_eq!(*notices.0.borrow(), [json!([CHAT, "working-directory-view", "Working directory not saved", message, null])]);
        assert_eq!(chats.get_chat(CHAT).unwrap().project_path, "/confirmed");
        chats.flush().await.unwrap();
        ledger.close_for_test().await.unwrap();
        manager.dispose().await.unwrap();
    }).await;
}

#[tokio::test]
async fn working_directory_adapter_has_no_notice_writer_for_a_chat_deleted_during_its_writer_probe()
{
    LocalSet::new()
        .run_until(async {
            const CHAT: &str = "1783725900000201";
            const WAIT: Duration = Duration::from_secs(5);
            let (root, manager, _remote) = fixture().await;
            let chats = ChatRegistry::open(root.path()).await.unwrap();
            let ledger_root = root.path().join("ledger");
            let ledger = Rc::new(
                TranscriptLedgerStore::new_managed(
                    ledger_root.to_str().unwrap(),
                    Default::default(),
                )
                .unwrap(),
            );
            ledger
                .seed_view_for_test(
                    CHAT,
                    InitializeViewInput {
                        view_id: None,
                        content_start_ordinal: 1,
                        rows: &[],
                    },
                )
                .await
                .unwrap();
            ledger.close_chat_for_test(CHAT).await.unwrap();
            let ports = RegisteredWorkingDirectory {
                chats,
                executors: manager.clone(),
                ledger: ledger.clone(),
                notices: Rc::new(Notices::default()),
            };
            let mut open = ledger.hold_next_cold_open_for_test(CHAT).unwrap();
            let mut probe = ports.pin_notice_writer(CHAT);
            assert!(futures::poll!(probe.as_mut()).is_pending());
            timeout(WAIT, open.entered()).await.unwrap().unwrap();
            let mut delete = std::pin::pin!(ledger.delete_chat_for_test(CHAT));
            assert!(futures::poll!(delete.as_mut()).is_pending());
            open.release();
            match timeout(WAIT, probe).await.unwrap() {
                Ok(None) => {}
                Ok(Some(_)) => {
                    panic!("a chat deleted during its writer probe has no notice writer")
                }
                Err(error) => panic!("a chat deleted during its writer probe is gone: {error}"),
            }
            timeout(WAIT, delete).await.unwrap().unwrap();
            ledger.close_for_test().await.unwrap();
            manager.dispose().await.unwrap();
        })
        .await;
}
