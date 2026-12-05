use garcon_js::json::Opaque;
use rusqlite::{
    Connection,
    hooks::{AuthAction, AuthContext, Authorization, TransactionOperation},
};

use super::*;
use crate::{
    contracts::{LedgerNoticeDetail, LedgerRowData, transcript_view_id},
    errors::safe_fence_diagnostic,
    sqlite_operations::get_transaction_rollback_failure,
    store::TranscriptLedgerStoreOptions,
};

#[tokio::test]
async fn unmanaged_seed_port_refuses_managed_before_creating_a_ledger() {
    let root = tempfile::tempdir().unwrap();
    let store = Rc::new(
        TranscriptLedgerStore::new_managed(
            root.path().to_str().unwrap(),
            TranscriptLedgerStoreOptions::default(),
        )
        .unwrap(),
    );
    store.register_chat_key("ledger").unwrap();
    let input = || InitializeViewInput {
        view_id: None,
        content_start_ordinal: 1,
        rows: &[],
    };

    let unmanaged = store
        .seed_current_view_unmanaged("ledger", input())
        .await
        .unwrap_err();
    assert_eq!(
        unmanaged.downcast_ref(),
        Some(&LedgerAdmissionError::SeedUnavailable)
    );
    assert!(!root.path().join("ledger").exists());
}

fn managed_row(id: usize) -> LedgerRowDraft {
    let at = "2026-01-01T00:00:00.000Z";
    LedgerRowDraft {
        at: at.into(),
        provider_meta: None,
        data: LedgerRowData::UserInput {
            detail: crate::input_submission::input_detail(
                garcon_contract::chat_types::UserMessage {
                    timestamp: at.into(),
                    content: format!("input {id}"),
                    images: None,
                    metadata: None,
                    presentation: None,
                },
                Vec::new(),
                Some(format!("client-{id}")),
                false,
            ),
        },
    }
}

#[tokio::test(flavor = "current_thread")]
async fn managed_seed_keeps_order_and_deduplicates_across_batches() {
    fn seed(rows: &[LedgerRowDraft]) -> InitializeViewInput<'_> {
        InitializeViewInput {
            view_id: None,
            content_start_ordinal: 1,
            rows,
        }
    }
    tokio::task::LocalSet::new().run_until(async {
        let root = tempfile::tempdir().unwrap();
        let store = Rc::new(TranscriptLedgerStore::new_managed(
            root.path().to_str().unwrap(), Default::default(),
        ).unwrap());
        let key = store.register_chat_key("ledger").unwrap();
        let mut rows: Vec<_> = (0..501).map(managed_row).collect();
        rows.push(rows[0].clone());
        assert!(matches!(
            store.seed_current_view(&key, seed(&rows)).await.unwrap_err().downcast_ref(),
            Some(LedgerError::Schema(message)) if message.contains("duplicate client message IDs")
        ));
        assert_eq!(store.existing_current_view("ledger").unwrap(), None);
        rows.pop();
        let view = store.seed_current_view(&key, seed(&rows)).await.unwrap();
        let db = Connection::open(root.path().join("ledger/ledger.sqlite")).unwrap();
        let mut query = db.prepare("SELECT ordinal,client_message_id FROM transcript_rows WHERE view_id = ? ORDER BY ordinal").unwrap();
        let persisted = query.query_map([view.view_id.as_str()], |row| Ok((row.get::<_, usize>(0)?, row.get::<_, String>(1)?)))
            .unwrap().collect::<rusqlite::Result<Vec<_>>>().unwrap();
        assert_eq!(persisted, (0..501).map(|id| (id + 1, format!("client-{id}"))).collect::<Vec<_>>());
        let invalid = [managed_row(0), managed_row(0)];
        assert!(store.seed_current_view(&key, seed(&invalid)).await.is_err());
        let invalid_boundary = InitializeViewInput { content_start_ordinal: 3, ..seed(&[]) };
        assert!(store.seed_current_view(&key, invalid_boundary).await.is_err());
        assert_eq!(store.existing_current_view("ledger").unwrap(), Some(view));
        drop(query);
        drop(db);
        store.close_managed_for_shutdown().await.unwrap();
    }).await;
}

#[tokio::test(flavor = "current_thread")]
async fn managed_stage_sql_failure_keeps_its_typed_cause_and_the_old_view() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let store = Rc::new(
                TranscriptLedgerStore::new_managed(
                    root.path().to_str().unwrap(),
                    Default::default(),
                )
                .unwrap(),
            );
            let key = store.register_chat_key("ledger").unwrap();
            let old = store
                .seed_current_view(
                    &key,
                    InitializeViewInput {
                        view_id: None,
                        content_start_ordinal: 1,
                        rows: &[managed_row(1)],
                    },
                )
                .await
                .unwrap();
            let pin = store.pin_installed(&key).unwrap();
            store
                .read("ledger", |entry| {
                    entry
                        .db
                        .authorizer(Some(|context: AuthContext<'_>| match context.action {
                            AuthAction::Transaction {
                                operation: TransactionOperation::Commit,
                            } => Authorization::Deny,
                            _ => Authorization::Allow,
                        }))?;
                    Ok(())
                })
                .unwrap();
            drop(pin);
            let result = store
                .stage_view_for_key(
                    &key,
                    &old.view_id,
                    StageViewInput {
                        view_id: transcript_view_id("replacement").unwrap(),
                        content_start_ordinal: 1,
                        rows: &[managed_row(2)],
                    },
                    None,
                )
                .await;
            let error = result
                .err()
                .expect("SQL failure must survive the worker return");
            assert!(matches!(
                error.downcast_ref(),
                Some(LedgerError::Fenced { .. })
            ));
            assert_eq!(
                safe_fence_diagnostic(error.as_ref()).cause_code,
                "SQLITE_AUTH"
            );
            assert_eq!(
                store.existing_current_view("ledger").unwrap(),
                Some(old.clone())
            );
            let pin = store.pin_installed(&key).unwrap();
            assert_eq!(store.current_rows("ledger").unwrap().len(), 1);
            assert_eq!(store.current_view_for_pin(&key, &pin).unwrap(), Some(old));
            drop(pin);
            store.close_managed_for_shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn staging_and_seed_commit_failures_preserve_visibility_with_or_without_a_rollback() {
    for seed in [false, true] {
        for fail_rollback in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let store = TranscriptLedgerStore::new(
                root.path().to_str().unwrap(),
                TranscriptLedgerStoreOptions::default(),
            )
            .unwrap();
            let view = if seed {
                store.current_view("ledger").unwrap()
            } else {
                Some(
                    store
                        .initialize_current_view(
                            "ledger",
                            InitializeViewInput {
                                view_id: Some(transcript_view_id("authoritative").unwrap()),
                                content_start_ordinal: 1,
                                rows: &[],
                            },
                        )
                        .unwrap(),
                )
            };
            let fail_at = if seed { 4 } else { 2 };
            store
                .read("ledger", |entry| {
                    let mut commits = 0;
                    entry.db.authorizer(Some(move |context: AuthContext<'_>| {
                        let AuthAction::Transaction { operation } = context.action else {
                            return Authorization::Allow;
                        };
                        match operation {
                            TransactionOperation::Begin => Authorization::Allow,
                            TransactionOperation::Rollback if fail_rollback => Authorization::Deny,
                            TransactionOperation::Rollback => Authorization::Allow,
                            // The TRANSACTION action has only BEGIN, ROLLBACK, and COMMIT;
                            // rusqlite does not expose COMMIT as a named operation.
                            _ => {
                                commits += 1;
                                if commits == fail_at {
                                    Authorization::Deny
                                } else {
                                    Authorization::Allow
                                }
                            }
                        }
                    }))?;
                    Ok(())
                })
                .unwrap();

            let work = transcript_view_id("failed-stage").unwrap();
            let rows = vec![
                LedgerRowDraft {
                    at: "2026-11-28T09:00:00.000Z".into(),
                    provider_meta: None,
                    data: LedgerRowData::Notice {
                        message: "synthetic".into(),
                        detail: LedgerNoticeDetail::Other(Opaque::from(serde_json::json!({}))),
                    },
                };
                1200
            ];
            let failure = if seed {
                store
                    .seed_current_view_unmanaged(
                        "ledger",
                        InitializeViewInput {
                            view_id: Some(work),
                            content_start_ordinal: 1,
                            rows: &rows,
                        },
                    )
                    .await
                    .unwrap_err()
            } else {
                store
                    .stage_view(
                        "ledger",
                        StageViewInput {
                            view_id: work,
                            content_start_ordinal: 1,
                            rows: &rows,
                        },
                    )
                    .await
                    .unwrap_err()
            };
            assert_eq!(
                safe_fence_diagnostic(failure.as_ref()).cause_code,
                "SQLITE_AUTH"
            );
            let cause = failure.source().unwrap().source().unwrap();
            assert_eq!(
                get_transaction_rollback_failure(cause).is_some(),
                fail_rollback
            );
            let db = Connection::open(root.path().join("ledger/ledger.sqlite")).unwrap();
            let mut statement = db
                .prepare("SELECT view_id FROM transcript_views WHERE status = 'current'")
                .unwrap();
            let current = statement
                .query_map([], |row| row.get::<_, String>(0))
                .unwrap()
                .collect::<rusqlite::Result<Vec<_>>>()
                .unwrap();
            assert_eq!(
                current,
                view.iter()
                    .map(|view| view.view_id.to_string())
                    .collect::<Vec<_>>()
            );
            if fail_rollback {
                assert!(store.current_view("ledger").is_err());
            } else {
                assert_eq!(store.current_view("ledger").unwrap(), view);
            }
            assert!(
                store
                    .initialize_current_view(
                        "ledger",
                        InitializeViewInput {
                            view_id: None,
                            content_start_ordinal: 1,
                            rows: &[],
                        }
                    )
                    .is_err()
            );
            store.close().unwrap();
        }
    }
}
