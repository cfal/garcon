use std::rc::Rc;

use garcon_ledger::{
    service::TranscriptLedgerService,
    store::{InitializeViewInput, TranscriptLedgerStore},
};
use tokio::task::LocalSet;

use super::*;
use crate::agent_command_composition::AgentCommandLedgerNotices;

const DELETED: &str = "1000000000000011";
const UNKNOWN: &str = "1000000000000012";

async fn captured_pin(
    notices: &AgentCommandLedgerNotices,
    key: &LedgerKey,
) -> Result<bool, String> {
    pin_captured_chat(notices, Some(key))
        .await
        .map(|pin| pin.is_some())
        .map_err(|error| error.to_string())
}

fn is_original(
    notices: &AgentCommandLedgerNotices,
    chat_id: &str,
    key: Option<&LedgerKey>,
) -> Result<bool, String> {
    original_chat(notices, chat_id, key).map_err(|error| error.to_string())
}

#[tokio::test]
async fn a_chat_gone_from_the_ledger_is_not_the_original_chat_and_has_no_captured_pin() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let store = Rc::new(
                TranscriptLedgerStore::new_managed(
                    root.path().to_str().unwrap(),
                    Default::default(),
                )
                .unwrap(),
            );
            let service = Rc::new(TranscriptLedgerService::new(
                store.clone(),
                Default::default(),
            ));
            let notices = AgentCommandLedgerNotices {
                store: store.clone(),
                service: service.clone(),
            };
            store
                .seed_view_for_test(
                    DELETED,
                    InitializeViewInput {
                        view_id: None,
                        content_start_ordinal: 1,
                        rows: &[],
                    },
                )
                .await
                .unwrap();
            let key = store.capture_chat_key(DELETED).unwrap();
            assert_eq!(
                (
                    is_original(&notices, DELETED, Some(&key)),
                    captured_pin(&notices, &key).await,
                ),
                (Ok(true), Ok(true)),
            );

            store.delete_chat_for_test(DELETED).await.unwrap();
            assert_eq!(
                (
                    is_original(&notices, UNKNOWN, None),
                    is_original(&notices, DELETED, Some(&key)),
                    captured_pin(&notices, &key).await,
                ),
                (Ok(false), Ok(false), Ok(false)),
            );

            service.drain_managed_for_shutdown().await.unwrap();
        })
        .await;
}
