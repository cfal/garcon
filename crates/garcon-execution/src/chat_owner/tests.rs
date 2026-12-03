use std::future::ready;

use async_trait::async_trait;
use futures::future::{FutureExt, LocalBoxFuture};
use garcon_base::{domain_error::as_domain_error, log::create_logger};
use garcon_contract::chat_row_contracts::parse_add_chat_row_request;
use garcon_js::ManualClock;
use garcon_ledger::{
    contracts::TranscriptView,
    service::{TranscriptLedgerService, TranscriptLedgerServiceOptions},
    store::{InitializeViewInput, TranscriptLedgerStore},
};
use serde_json::json;

use super::*;
use garcon_chats::agent_ownership_journal::{
    OwnershipAgent, OwnershipAgentDirectory, OwnershipLedger,
};
use garcon_chats::chat_row_service::ChatRowService;
use garcon_contract::chat_row_contracts::AddChatRowStatus;

const CHAT: &str = "1000000000000001";

struct ExistingFixtureView(TranscriptView);

impl TranscriptViewAdoption for ExistingFixtureView {
    fn ensure<'a>(
        &'a self,
        chat_id: &'a str,
        _signal: Option<TranscriptReadSignal<'a>>,
    ) -> LocalBoxFuture<'a, ExecutorResult<TranscriptView>> {
        assert_eq!(chat_id, CHAT);
        ready(Ok(self.0.clone())).boxed_local()
    }
}

struct UnusedOwnershipPorts;

impl OwnershipAgentDirectory for UnusedOwnershipPorts {
    fn get(&self, _: &str, _: Option<&str>) -> Option<OwnershipAgent> {
        panic!("appending a row must not reach an executor");
    }
}

#[async_trait(?Send)]
impl OwnershipLedger for UnusedOwnershipPorts {
    async fn delete_chat(&self, _: &str) -> ExecutorResult<()> {
        panic!("appending a row must not delete its ledger");
    }
}

#[tokio::test]
async fn duplicate_rows_reuse_the_durable_ordinal_and_stale_or_conflicting_writes_do_not_append() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let directory = tempfile::tempdir().unwrap();
            let session = json!({
                "agentId":"shell","agentOwnershipEpoch":"fixture-epoch","agentSettingsById":{},
                "projectPath":"/srv/seeded-project","carryOverSegments":[],"nativeSeedReceipt":null,
                "carryOverMigrationQuarantine":null,"parentChatId":null,"lineage":null,
            });
            std::fs::write(
                directory.path().join("chats.json"),
                json!({
                    "version":6,"sessions":{(CHAT):session},
                })
                .to_string(),
            )
            .unwrap();
            let registry = ChatRegistry::open(directory.path()).await.unwrap();
            let store = Rc::new(
                TranscriptLedgerStore::new(
                    &directory
                        .path()
                        .join("transcript-ledgers")
                        .to_string_lossy(),
                    Default::default(),
                )
                .unwrap(),
            );
            let current_view = store
                .initialize_current_view(
                    CHAT,
                    InitializeViewInput {
                        view_id: Some(transcript_view_id("fixture-view").unwrap()),
                        content_start_ordinal: 1,
                        rows: &[],
                    },
                )
                .unwrap();
            let clock = Rc::new(ManualClock::new(1000));
            let journal = AgentOwnershipJournal::open(
                directory.path(),
                registry.clone(),
                Rc::new(UnusedOwnershipPorts),
                Rc::new(UnusedOwnershipPorts),
                Rc::new(|_| true),
                Default::default(),
            )
            .await
            .unwrap();
            let adoption = Rc::new(ExistingFixtureView(current_view));
            let ledger = Rc::new(TranscriptLedgerService::new(
                store.clone(),
                TranscriptLedgerServiceOptions {
                    clock: Some(clock.clone()),
                    ..Default::default()
                },
            ));
            let service = ChatRowService {
                registry: registry.clone(),
                adoption: adoption.clone(),
                admission: Rc::new(ChatSupervisor::new(
                    registry,
                    adoption,
                    journal,
                    Rc::default(),
                    ledger.take_ledger_writer().unwrap(),
                )),
                logger: Rc::new(create_logger("chat-row-test")),
            };
            let signal = CancellationToken::new();
            assert_eq!(
                service
                    .target(CHAT, &signal)
                    .await
                    .unwrap()
                    .transcript_view_id,
                "fixture-view"
            );
            let input = parse_add_chat_row_request(&json!({
                "chatId":CHAT,"transcriptViewId":"fixture-view","clientRequestId":"first",
                "clientMessageId":"stable","presentation":{"style":"notice"},
                "format":"plain","disclosure":"expanded","content":"Synthetic row",
            }))
            .unwrap();
            let first = service.add(input.clone(), &signal).await.unwrap();
            assert_eq!(first.status, AddChatRowStatus::Appended);
            assert_eq!(first.ordinal, 1);
            clock.advance(1000);
            let mut next = input.clone();
            next.client_request_id = "duplicate".into();
            let second = service.add(next.clone(), &signal).await.unwrap();
            assert_eq!(second.status, AddChatRowStatus::Duplicate);
            assert_eq!(second.client_request_id, "duplicate");
            assert_eq!(second.ordinal, first.ordinal);
            assert_eq!(second.timestamp, first.timestamp);
            next.content = "Different row".into();
            let conflict = service.add(next, &signal).await.unwrap_err();
            let conflict = as_domain_error(conflict.as_ref()).unwrap();
            assert_eq!(conflict.code, ErrorCode::IDEMPOTENCY_CONFLICT);
            assert_eq!(
                conflict.message,
                "The row identity was already used for different content."
            );
            let mut stale = input.clone();
            stale.transcript_view_id = "stale".into();
            let error = service.add(stale, &signal).await.unwrap_err();
            let stale = as_domain_error(error.as_ref()).unwrap();
            assert_eq!(stale.code, ErrorCode::STALE_TRANSCRIPT_VIEW);
            assert_eq!(
                stale.message,
                "The transcript changed before the row was added."
            );
            signal.cancel();
            let mut cancelled = input;
            cancelled.client_message_id = "would-append".into();
            assert!(
                service
                    .add(cancelled, &signal)
                    .await
                    .unwrap_err()
                    .is::<LockAborted>()
            );
            assert_eq!(store.high_watermark(CHAT).unwrap().ordinal, 1);
        })
        .await;
}
