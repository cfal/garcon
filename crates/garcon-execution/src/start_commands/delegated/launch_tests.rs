use std::{cell::Cell, pin::pin, task::Poll, time::Duration};

use garcon_base::domain_error::DomainError;
use garcon_interface::producer::AgentRunFailureDetail;
use garcon_ledger::{
    contracts::{LedgerRowData, RunOutcome, transcript_view_id},
    service::{TranscriptCommitEvent, TranscriptCommitWork},
    store::InitializeViewInput,
};
use tokio::{task::LocalSet, time::timeout};

use super::*;

#[tokio::test]
async fn delegated_failure_notice_waits_for_the_terminal_behind_starting_progress() {
    const CHAT: &str = "1000000000000001";
    const TURN: &str = "synthetic-turn";
    const DIAGNOSTIC: &str = "Synthetic compaction diagnostic";
    const GENERIC: &str = "Agent startup failed. The chat and task have been retained.";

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
            let pin = store.pin_chat_for_test(CHAT).await.unwrap();
            store
                .initialize_current_view(
                    CHAT,
                    InitializeViewInput {
                        view_id: Some(transcript_view_id("synthetic-view").unwrap()),
                        content_start_ordinal: 1,
                        rows: &[],
                    },
                )
                .unwrap();
            let ledger = Rc::new(TranscriptLedgerService::new(
                store.clone(),
                Default::default(),
            ));
            let progress = AgentStartProgress::new(
                Rc::new(AgentCommandLedgerNotices {
                    store: store.clone(),
                    service: ledger.clone(),
                }),
                &ledger,
                CHAT,
                TURN,
                CancellationToken::new(),
                TaskTracker::new(),
            )
            .unwrap();
            let dispatched = Rc::new(Cell::new(0));
            let _subscription = ledger.subscribe(Rc::new({
                let dispatched = dispatched.clone();
                move |event| {
                    match (dispatched.get(), event.as_ref()) {
                        (0, TranscriptCommitEvent::Rows { .. })
                        | (1, TranscriptCommitEvent::RunEnded { .. }) => {
                            dispatched.set(dispatched.get() + 1);
                        }
                        (2, TranscriptCommitEvent::Rows { .. }) => {}
                        _ => panic!("unexpected commit dispatch order"),
                    }
                    TranscriptCommitWork::Complete(Ok(()))
                }
            }));
            let _lease = ledger.open_producer(CHAT, "test").unwrap();
            ledger.begin_run(CHAT, Some(TURN)).unwrap();
            let mut settlement = pin!(settle_launch(&ledger, CHAT, &progress, async {
                progress
                    .report(AgentStartProgressPhase::StartingAgent, None)
                    .unwrap();
                let code = ErrorCode::CARRYOVER_COMPACTION_FAILED;
                ledger
                    .fail_run(
                        CHAT,
                        TURN,
                        Some(AgentRunFailureDetail {
                            code: code.to_string(),
                            message: Some(DIAGNOSTIC.into()),
                        }),
                    )
                    .unwrap()
                    .unwrap();
                Err(DomainError::new(code, DIAGNOSTIC, 422, false).into())
            }));

            // Re-poll the rejected launch while both commit dispatches are held.
            assert!(futures::poll!(settlement.as_mut()).is_pending());
            assert_eq!(dispatched.get(), 0);
            let result = match futures::poll!(settlement.as_mut()) {
                Poll::Ready(result) => result,
                Poll::Pending => timeout(Duration::from_secs(5), settlement).await.unwrap(),
            };
            assert_eq!(result.unwrap_err().to_string(), DIAGNOSTIC);
            ledger.drain_commit_notifications().await;
            assert_eq!(dispatched.get(), 2);

            let rows = store.current_rows(CHAT).unwrap();
            let [starting, terminal, failure] = rows.as_slice() else {
                panic!("expected starting progress, terminal, and failure notice");
            };
            assert!(matches!(starting.data, LedgerRowData::Notice { .. }));
            assert!(matches!(&terminal.data, LedgerRowData::RunEnded {
                outcome: RunOutcome::Failed, error: Some(error), ..
            } if error.message.as_deref() == Some(DIAGNOSTIC)));
            let LedgerRowData::Notice { message, .. } = &failure.data else {
                panic!("expected startup failure notice after the terminal");
            };
            assert_eq!(message, GENERIC);
            drop(pin);
            ledger.drain_managed_for_shutdown().await.unwrap();
        })
        .await;
}
