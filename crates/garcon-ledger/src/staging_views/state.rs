use std::{
    cell::{OnceCell, RefCell},
    collections::{HashMap, HashSet},
    error::Error,
    rc::Rc,
};

use garcon_base::log::Logger;
use indexmap::IndexMap;
use rusqlite::params;
use tokio::sync::Notify;

use crate::{
    contracts::{LedgerRowDraft, TranscriptViewId},
    errors::{LedgerError, transcript_failure_metadata},
    failure_fences::StoreAccessError,
    ledger_v4,
    sqlite_operations::{StorageError, bind_ordinal, run_transaction},
    store::TranscriptLedgerStore,
};

pub(super) const BULK_WRITE_ROWS: usize = 500;
pub(super) const BULK_WRITE_BYTES: usize = 2 * 1024 * 1024;

#[derive(Debug)]
pub(crate) struct StagingAbandoned {
    pub(crate) chat_id: String,
}

impl From<StagingAbandoned> for Box<dyn Error> {
    fn from(abandoned: StagingAbandoned) -> Self {
        LedgerError::BulkOperationAbandoned {
            chat_id: abandoned.chat_id,
        }
        .into()
    }
}

#[derive(Default)]
pub(crate) struct StagingViews {
    active: RefCell<IndexMap<String, HashSet<String>>>,
    generations: RefCell<HashMap<String, u64>>,
    idle_trim: OnceCell<Rc<Notify>>,
}

impl StagingViews {
    pub(crate) fn notify_trim_when_released(&self, trim: Rc<Notify>) {
        let _ = self.idle_trim.set(trim);
    }

    pub(crate) fn has_retained(&self, chat_id: &str) -> bool {
        self.active.borrow().contains_key(chat_id)
    }

    pub(crate) fn fits_one_transaction(&self, drafts: &[LedgerRowDraft]) -> bool {
        drafts.len() <= BULK_WRITE_ROWS
    }

    pub(crate) fn retained(&self, chat_id: &str) -> HashSet<String> {
        self.active
            .borrow()
            .get(chat_id)
            .cloned()
            .unwrap_or_default()
    }

    pub(crate) fn generation(&self, chat_id: &str) -> u64 {
        self.generations.borrow().get(chat_id).copied().unwrap_or(0)
    }

    pub(crate) fn abandon(&self, chat_id: &str) {
        self.abandon_retained_chat(chat_id);
    }

    pub(crate) fn abandon_retained_chat(&self, chat_id: &str) -> bool {
        *self
            .generations
            .borrow_mut()
            .entry(chat_id.into())
            .or_default() += 1;
        self.active.borrow_mut().shift_remove(chat_id).is_some()
    }

    pub(crate) fn abandon_all(&self) {
        self.abandon_all_retained_chats();
    }

    pub(crate) fn abandon_all_retained_chats(&self) -> HashSet<String> {
        let active = std::mem::take(&mut *self.active.borrow_mut());
        for chat_id in active.keys() {
            self.abandon(chat_id);
        }
        active.into_keys().collect()
    }

    pub(crate) fn retain(&self, chat_id: &str, view_id: &TranscriptViewId) {
        self.active
            .borrow_mut()
            .entry(chat_id.into())
            .or_default()
            .insert(view_id.to_string());
    }

    pub(crate) fn release(&self, chat_id: &str, view_id: &TranscriptViewId) {
        let mut active = self.active.borrow_mut();
        let Some(views) = active.get_mut(chat_id) else {
            return;
        };
        views.remove(view_id.as_str());
        if views.is_empty() {
            active.shift_remove(chat_id);
            if let Some(trim) = self.idle_trim.get() {
                trim.notify_one();
            }
        }
    }

    pub(crate) fn begin(
        &self,
        store: &TranscriptLedgerStore,
        chat_id: &str,
        view_id: &TranscriptViewId,
        content_start_ordinal: u64,
        created_at: &str,
    ) -> Result<(), StoreAccessError<StorageError>> {
        store.write_classified(chat_id, |entry| {
            run_transaction(&entry.db, || -> Result<(), StorageError> {
                entry
                    .db
                    .prepare_cached(
                        "
        INSERT INTO transcript_views(view_id, status, created_at, content_start_ordinal)
        VALUES (?, 'staging', ?, ?)
      ",
                    )
                    .map_err(StorageError::sqlite)?
                    .execute(params![
                        view_id.as_str(),
                        created_at,
                        bind_ordinal(content_start_ordinal)
                    ])
                    .map_err(StorageError::sqlite)?;
                ledger_v4::require_unoccupied_view(&entry.db, view_id.as_str())?;
                Ok(())
            })?;
            TranscriptLedgerStore::record_checkpoint_commit(entry, || 0);
            Ok(())
        })?;
        self.retain(chat_id, view_id);
        Ok(())
    }

    pub(crate) fn assert_generation(
        &self,
        chat_id: &str,
        expected: u64,
    ) -> Result<(), StagingAbandoned> {
        if self.generation(chat_id) == expected {
            Ok(())
        } else {
            Err(StagingAbandoned {
                chat_id: chat_id.into(),
            })
        }
    }
}

pub(crate) fn warn_staging_cleanup_deferred(
    logger: &dyn Logger,
    chat_id: &str,
    view_id: &TranscriptViewId,
    error: &(dyn std::error::Error + 'static),
) {
    let metadata = transcript_failure_metadata(error);
    logger.warn(&format!(
        "Transcript staging cleanup deferred until reopen: chatId={chat_id} viewId={} class={} code={}",
        view_id.as_str(),
        metadata.name,
        metadata.code.unwrap_or("UNKNOWN"),
    ));
}

#[cfg(test)]
mod tests {
    use rusqlite::Connection;
    use serde_json::json;

    use super::*;
    use crate::{
        contracts::{LedgerNoticeDetail, LedgerRowData, transcript_view_id},
        staging_views::encode_draft,
        store::{InitializeViewInput, StageViewInput},
    };

    #[test]
    fn staging_cleanup_warning_excludes_nested_error_details() {
        use garcon_base::log::{LogLevel, LogMethod, ScopedLogger, Sink};
        use garcon_interface::domain_error::DomainError;
        use std::{cell::RefCell, io};

        #[derive(Default)]
        struct Logs(RefCell<Vec<String>>);
        impl Sink for Logs {
            fn write(&self, level: LogMethod, line: &str) {
                assert_eq!(level, LogMethod::Warn);
                self.0.borrow_mut().push(line.into());
            }
        }

        let logs = Logs::default();
        let logger = ScopedLogger::with_sink("ledger", LogLevel::Warn, &logs);
        let error = DomainError::new_validation("synthetic-private-row")
            .with_cause(io::Error::other("synthetic-private-staging-source").into());
        warn_staging_cleanup_deferred(
            &logger,
            "synthetic-chat",
            &transcript_view_id("synthetic-view").unwrap(),
            &error,
        );
        let lines = logs.0.borrow();
        assert_eq!(lines.len(), 1);
        assert!(lines[0].contains("chatId=synthetic-chat viewId=synthetic-view class=ValidationDomainError code=VALIDATION_FAILED"));
        assert!(!lines[0].contains("synthetic-private"));
    }

    fn notice(message: String) -> LedgerRowDraft {
        LedgerRowDraft {
            at: "2026-01-01T00:00:00.000Z".into(),
            provider_meta: None,
            data: LedgerRowData::Notice {
                message,
                detail: LedgerNoticeDetail::Other(json!({"type":"ordinary-notice"}).into()),
            },
        }
    }

    #[test]
    fn seeds_through_the_atomic_path_up_to_the_single_batch_row_limit() {
        let staging = StagingViews::default();
        let rows = vec![notice("synthetic".into()); BULK_WRITE_ROWS + 1];
        assert!(staging.fits_one_transaction(&rows[..BULK_WRITE_ROWS]));
        assert!(!staging.fits_one_transaction(&rows));
    }

    #[tokio::test]
    async fn staging_yields_before_the_next_row_at_the_exact_payload_budget() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let workspace = tempfile::tempdir().unwrap();
                let store = Rc::new(
                    TranscriptLedgerStore::new_managed(
                        workspace.path().to_str().unwrap(),
                        Default::default(),
                    )
                    .unwrap(),
                );
                let pin = store.pin_chat_for_test("chat").await.unwrap();
                store
                    .initialize_current_view(
                        "chat",
                        InitializeViewInput {
                            view_id: None,
                            content_start_ordinal: 1,
                            rows: &[],
                        },
                    )
                    .unwrap();
                drop(pin);
                let empty = notice(String::new());
                let overhead = encode_draft(&empty, &mut HashSet::new())
                    .unwrap()
                    .encoded
                    .payload_json
                    .len();
                let half_budget = notice("x".repeat(BULK_WRITE_BYTES / 2 - overhead));
                let rows = [half_budget.clone(), half_budget, notice("next".into())];
                let mut staging = std::pin::pin!(store.stage_view_for_test(
                    "chat",
                    StageViewInput {
                        view_id: transcript_view_id("staging").unwrap(),
                        content_start_ordinal: 1,
                        rows: &rows,
                    }
                ));
                assert!(futures::poll!(staging.as_mut()).is_pending());
                let committed = || -> i64 {
                    crate::ledger_v4::test_support::view_row_count(
                        &Connection::open(workspace.path().join("chat/ledger-v4.sqlite")).unwrap(),
                        "staging",
                    )
                };
                let pin = store.pin_chat_for_test("chat").await.unwrap();
                assert_eq!(committed(), 2);
                drop(pin);
                let staged = staging.await.unwrap();
                assert_eq!(committed(), 3);
                store.discard_managed_staging_view(staged).await;
                store.close_for_test().await.unwrap();
            })
            .await;
    }
}
