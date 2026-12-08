//! The gate that decides whether a chat's resend candidates are read.

use garcon_chats::store::NewChatRegistryEntry;
use garcon_contract::{
    chat_id::ChatId, executors::AgentExecutionTarget, preambles::ChatPreambleSelection,
};
use garcon_execution::types::ExecutionOperationResult;
use garcon_interface::integration::AgentIntegration;
use garcon_remote_client::directory::ExecutionIntegrationDirectory;

use super::{read_resend_candidates, reads_resend_candidates, *};

const REGISTERED_CHAT: &str = "1000000000000001";
const ABSENT_CHAT: &str = "1000000000000002";

struct NoIntegrations;

impl ExecutionIntegrationDirectory for NoIntegrations {
    fn require_integration(
        &self,
        _: &AgentExecutionTarget,
    ) -> ExecutionOperationResult<Rc<AgentIntegration>> {
        Err("This directory has no integrations".into())
    }

    fn known_integration(&self, _: &AgentExecutionTarget) -> Option<Rc<AgentIntegration>> {
        None
    }

    fn integrations_for(&self, _: &str) -> ExecutionOperationResult<Vec<Rc<AgentIntegration>>> {
        Ok(vec![])
    }

    fn is_ready(&self, _: &str) -> bool {
        true
    }
}

#[tokio::test]
async fn chats_without_a_non_literal_integration_read_no_resend_candidates() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let workspace = tempfile::tempdir().unwrap();
            let registry = ChatRegistry::open(workspace.path()).await.unwrap();
            registry
                .add_chat(NewChatRegistryEntry::new(
                    ChatId::parse_str(REGISTERED_CHAT).unwrap(),
                    "synthetic-agent".into(),
                    "synthetic-model".into(),
                    workspace.path().to_string_lossy().into_owned(),
                    ChatPreambleSelection {
                        revision: 0,
                        ordered_preamble_ids: vec![],
                    },
                ))
                .unwrap();
            let directory = AgentDirectory::new(Rc::new(NoIntegrations));
            let store = Rc::new(
                TranscriptLedgerStore::new_managed(
                    &workspace.path().join("ledgers").to_string_lossy(),
                    Default::default(),
                )
                .unwrap(),
            );
            TranscriptLedgerService::new(store.clone(), Default::default())
                .drain_managed_for_shutdown()
                .await
                .unwrap();
            let watermark = TranscriptWatermark {
                view_id: transcript_view_id("synthetic-view").unwrap(),
                ordinal: 4,
            };

            // The sealed ledger fails every read, so an empty successful read
            // can only come from the gate. A literal-execution integration
            // takes the same branch of that one gate; building one needs a
            // whole agent integration, which this crate has no double for.
            assert!(store.resend_candidates(REGISTERED_CHAT).is_err());
            for chat in [ABSENT_CHAT, REGISTERED_CHAT] {
                assert!(
                    !reads_resend_candidates(&registry, &directory, chat),
                    "{chat}"
                );
                for through in [None, Some(&watermark)] {
                    let read = read_resend_candidates(&registry, &directory, &store, chat, through);
                    assert!(
                        read.is_ok_and(|candidates| candidates.is_empty()),
                        "{chat} through {through:?}"
                    );
                }
            }
        })
        .await;
}
