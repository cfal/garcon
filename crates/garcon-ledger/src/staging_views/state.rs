use std::{
    cell::{OnceCell, RefCell},
    collections::{HashMap, HashSet},
    rc::Rc,
    sync::LazyLock,
};

use garcon_base::{
    event_loop::yield_to_event_loop,
    log::{Logger, ScopedLogger, create_logger},
};
use garcon_js::utf16;
use indexmap::IndexMap;
use rusqlite::params;
use serde::Serialize;
use tokio::sync::Notify;

use crate::{
    connection_setup::view_record,
    contracts::{LedgerRowDraft, TranscriptViewId},
    errors::{LedgerError, transcript_failure_metadata},
    sqlite_operations::{
        LedgerResult, as_error, bind_ordinal, run_timed_transaction, run_transaction,
    },
    store::TranscriptLedgerStore,
    write_timings::{WritePhase, measure_ledger_write},
};

use super::{encode_draft, insert_encoded_rows, materialize_rows};

pub(super) const BULK_WRITE_ROWS: usize = 500;
pub(super) const BULK_WRITE_BYTES: usize = 2 * 1024 * 1024;
pub(super) const BULK_DELETE_ROWS: usize = 2000;
static LOGGER: LazyLock<ScopedLogger> = LazyLock::new(|| create_logger("ledger:staging"));

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct StagingWriteContext<'a> {
    chat_id: &'a str,
    view_id: &'a TranscriptViewId,
    first_ordinal: u64,
    rows: usize,
    payload_code_units: usize,
}

impl StagingWriteContext<'_> {
    fn record_encoded_row(&mut self, payload_json: &str) {
        self.payload_code_units += utf16::len(payload_json);
        self.rows += 1;
    }
}

#[derive(Default)]
pub(crate) struct StagingViews {
    active: RefCell<IndexMap<String, HashSet<String>>>,
    generations: RefCell<HashMap<String, u64>>,
    idle_trim: OnceCell<Rc<Notify>>,
}

pub(crate) struct StagingRetention<'a> {
    staging: &'a StagingViews,
    chat_id: &'a str,
    view_id: &'a TranscriptViewId,
    generation: u64,
    armed: bool,
}

impl StagingRetention<'_> {
    pub fn disarm(mut self) {
        self.armed = false;
    }
}

impl Drop for StagingRetention<'_> {
    fn drop(&mut self) {
        if self.armed && self.staging.generation(self.chat_id) == self.generation {
            self.staging.release(self.chat_id, self.view_id);
        }
    }
}

impl StagingViews {
    pub fn notify_trim_when_released(&self, trim: Rc<Notify>) {
        let _ = self.idle_trim.set(trim);
    }

    pub fn has_retained(&self, chat_id: &str) -> bool {
        self.active.borrow().contains_key(chat_id)
    }

    pub fn fits_one_transaction(&self, drafts: &[LedgerRowDraft]) -> bool {
        drafts.len() <= BULK_WRITE_ROWS
    }

    pub fn retained(&self, chat_id: &str) -> HashSet<String> {
        self.active
            .borrow()
            .get(chat_id)
            .cloned()
            .unwrap_or_default()
    }

    pub fn generation(&self, chat_id: &str) -> u64 {
        self.generations.borrow().get(chat_id).copied().unwrap_or(0)
    }

    pub fn abandon(&self, chat_id: &str) {
        self.abandon_retained_chat(chat_id);
    }

    pub fn abandon_retained_chat(&self, chat_id: &str) -> bool {
        *self
            .generations
            .borrow_mut()
            .entry(chat_id.into())
            .or_default() += 1;
        self.active.borrow_mut().shift_remove(chat_id).is_some()
    }

    pub fn abandon_all(&self) {
        self.abandon_all_retained_chats();
    }

    pub fn abandon_all_retained_chats(&self) -> HashSet<String> {
        let active = std::mem::take(&mut *self.active.borrow_mut());
        for chat_id in active.keys() {
            self.abandon(chat_id);
        }
        active.into_keys().collect()
    }

    pub fn retain(&self, chat_id: &str, view_id: &TranscriptViewId) {
        self.active
            .borrow_mut()
            .entry(chat_id.into())
            .or_default()
            .insert(view_id.to_string());
    }

    pub fn release(&self, chat_id: &str, view_id: &TranscriptViewId) {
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

    pub fn release_on_drop<'a>(
        &'a self,
        chat_id: &'a str,
        view_id: &'a TranscriptViewId,
    ) -> StagingRetention<'a> {
        StagingRetention {
            staging: self,
            chat_id,
            view_id,
            generation: self.generation(chat_id),
            armed: true,
        }
    }

    pub fn begin(
        &self,
        store: &TranscriptLedgerStore,
        chat_id: &str,
        view_id: &TranscriptViewId,
        content_start_ordinal: u64,
        created_at: &str,
    ) -> LedgerResult<()> {
        store.write(chat_id, |entry| {
            entry
                .db
                .prepare_cached(
                    "
        INSERT INTO transcript_views(view_id, status, created_at, content_start_ordinal)
        VALUES (?, 'staging', ?, ?)
      ",
                )
                .map_err(as_error)?
                .execute(params![
                    view_id.as_str(),
                    created_at,
                    bind_ordinal(content_start_ordinal)
                ])
                .map_err(as_error)?;
            TranscriptLedgerStore::record_checkpoint_commit(entry, || 0);
            Ok(())
        })?;
        self.retain(chat_id, view_id);
        Ok(())
    }

    pub async fn insert_rows(
        &self,
        store: &TranscriptLedgerStore,
        chat_id: &str,
        view_id: &TranscriptViewId,
        drafts: &[LedgerRowDraft],
        generation: u64,
    ) -> LedgerResult<()> {
        let mut client_message_ids = HashSet::new();
        let mut index = 0;
        while index < drafts.len() {
            if index > 0 {
                yield_to_event_loop().await;
            }
            self.assert_generation(chat_id, generation)?;
            let first_ordinal = index as u64 + 1;
            let context = StagingWriteContext {
                chat_id,
                view_id,
                first_ordinal,
                rows: 0,
                payload_code_units: 0,
            };
            let tracker = store.activity_tracker();
            measure_ledger_write(
                "ledger staging batch",
                context,
                tracker.as_ref(),
                |timings, context| {
                    let mut batch = Vec::new();
                    timings.phase(WritePhase::Encode);
                    while index < drafts.len()
                        && batch.len() < BULK_WRITE_ROWS
                        && context.payload_code_units < BULK_WRITE_BYTES
                    {
                        let encoded = encode_draft(&drafts[index], &mut client_message_ids)?;
                        context.record_encoded_row(&encoded.encoded.payload_json);
                        batch.push(encoded);
                        index += 1;
                    }
                    timings.phase(WritePhase::Validate);
                    materialize_rows(view_id, &batch, first_ordinal)?;
                    timings.phase(WritePhase::Write);
                    store.write(chat_id, |entry| {
                        if view_record(&entry.db, view_id, "staging")?.is_none() {
                            return Err(LedgerError::Schema(
                                "Transcript staging view was discarded".into(),
                            )
                            .into());
                        }
                        run_timed_transaction(
                            &entry.db,
                            || insert_encoded_rows(&entry.db, view_id, &batch, first_ordinal),
                            timings,
                        )
                    })
                },
            )?;
        }
        Ok(())
    }

    pub async fn discard(
        &self,
        store: &TranscriptLedgerStore,
        chat_id: &str,
        view_id: &TranscriptViewId,
        generation: u64,
    ) {
        while self.discard_step(store, chat_id, view_id, generation) {
            yield_to_event_loop().await;
        }
    }

    pub fn start_discard(
        self: &Rc<Self>,
        store: Rc<TranscriptLedgerStore>,
        chat_id: String,
        view_id: TranscriptViewId,
    ) {
        let generation = self.generation(&chat_id);
        if self.discard_step(&store, &chat_id, &view_id, generation) {
            let staging = self.clone();
            tokio::task::spawn_local(async move {
                yield_to_event_loop().await;
                staging
                    .discard(&store, &chat_id, &view_id, generation)
                    .await;
            });
        }
    }

    fn discard_step(
        &self,
        store: &TranscriptLedgerStore,
        chat_id: &str,
        view_id: &TranscriptViewId,
        generation: u64,
    ) -> bool {
        let result = self
            .assert_generation(chat_id, generation)
            .and_then(|()| self.delete_batch(store, chat_id, view_id));
        if let Err(error) = &result
            && !matches!(
                error.downcast_ref::<LedgerError>(),
                Some(LedgerError::BulkOperationAbandoned { .. })
            )
        {
            warn_discard_failure(&*LOGGER, chat_id, view_id, error.as_ref());
        }
        if matches!(result, Ok(false)) {
            return true;
        }
        if self.generation(chat_id) == generation {
            self.release(chat_id, view_id);
        }
        false
    }

    fn delete_batch(
        &self,
        store: &TranscriptLedgerStore,
        chat_id: &str,
        view_id: &TranscriptViewId,
    ) -> LedgerResult<bool> {
        let tracker = store.activity_tracker();
        let finish = tracker
            .as_ref()
            .map(|tracker| tracker.track_activity("ledger view discard"));
        let result = store.write(chat_id, |entry| {
            if view_record(&entry.db, view_id, "staging")?.is_none() {
                return Ok(true);
            }
            run_transaction(&entry.db, || {
                let deleted = entry
                    .db
                    .prepare_cached(
                        "
            DELETE FROM transcript_rows
            WHERE view_id = ? AND ordinal IN (
              SELECT ordinal FROM transcript_rows WHERE view_id = ? ORDER BY ordinal LIMIT ?
            )
          ",
                    )?
                    .execute(params![
                        view_id.as_str(),
                        view_id.as_str(),
                        BULK_DELETE_ROWS as i64
                    ])?;
                if deleted >= BULK_DELETE_ROWS {
                    return Ok(false);
                }
                entry
                    .db
                    .prepare_cached(
                        "DELETE FROM transcript_views WHERE status = 'staging' AND view_id = ?",
                    )?
                    .execute([view_id.as_str()])?;
                Ok(true)
            })
        });
        if let Some(finish) = finish {
            finish();
        }
        result
    }

    pub fn assert_generation(&self, chat_id: &str, expected: u64) -> LedgerResult<()> {
        if self.generation(chat_id) == expected {
            Ok(())
        } else {
            Err(LedgerError::BulkOperationAbandoned {
                chat_id: chat_id.into(),
            }
            .into())
        }
    }
}

fn warn_discard_failure(
    logger: &dyn Logger,
    chat_id: &str,
    view_id: &TranscriptViewId,
    error: &(dyn std::error::Error + 'static),
) {
    let metadata = transcript_failure_metadata(error);
    logger.warn(&format!(
        "Transcript staging view cleanup failed; it is removed on the next open: chatId={chat_id} viewId={} class={} code={}",
        view_id.as_str(),
        metadata.name,
        metadata.code.unwrap_or("UNKNOWN"),
    ));
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use rusqlite::Connection;
    use serde_json::json;

    use super::*;
    use crate::{
        contracts::{LedgerNoticeDetail, LedgerRowData, transcript_view_id},
        store::{InitializeViewInput, StageViewInput, TranscriptLedgerStoreOptions},
        write_timings::LedgerWriteTimings,
    };

    #[test]
    fn staging_batch_diagnostics_count_each_encoded_row_and_its_utf16_units() {
        let view_id = transcript_view_id("staging").unwrap();
        let mut context = StagingWriteContext {
            chat_id: "synthetic",
            view_id: &view_id,
            first_ordinal: 501,
            rows: 0,
            payload_code_units: 0,
        };
        let mut message_ids = HashSet::new();
        let empty_draft = notice(String::new());
        let unicode_draft = notice("\u{754c}\u{1f600}".into());
        let empty = encode_draft(&empty_draft, &mut message_ids).unwrap();
        let unicode = encode_draft(&unicode_draft, &mut message_ids).unwrap();
        let overhead = empty.encoded.payload_json.len();

        for row in [empty, unicode] {
            context.record_encoded_row(&row.encoded.payload_json);
        }
        let report = garcon_js::json::to_value(&context).unwrap();
        assert_eq!(report["firstOrdinal"], 501);
        assert_eq!(report["rows"], 2);
        assert_eq!(report["payloadCodeUnits"], 2 * overhead + 3);
    }

    #[test]
    fn a_slow_staging_warning_contains_the_address_and_counts_but_no_row_content() {
        let view_id = transcript_view_id("staging").unwrap();
        let mut context = StagingWriteContext {
            chat_id: "synthetic",
            view_id: &view_id,
            first_ordinal: 501,
            rows: 0,
            payload_code_units: 0,
        };
        let draft = notice("synthetic private content".into());
        let row = encode_draft(&draft, &mut HashSet::new()).unwrap();
        context.record_encoded_row(&row.encoded.payload_json);
        let wall = Cell::new(0.0);
        let wall_ms = || wall.get();
        let timings = LedgerWriteTimings::new("ledger staging batch", None, &wall_ms, &|| 0);
        wall.set(50.0);
        let mut report = None;
        timings.finish(&context, |line| {
            report = Some(garcon_js::json::from_str::<serde_json::Value>(line).unwrap());
        });
        assert_eq!(
            report.unwrap(),
            json!({
                "operation": "ledger staging batch",
                "chatId": "synthetic",
                "viewId": "staging",
                "firstOrdinal": 501,
                "rows": 1,
                "payloadCodeUnits": utf16::len(&row.encoded.payload_json),
                "wallMs": 50,
                "phases": { "prepare": { "wallMs": 50, "processCpuMs": 0 } },
            })
        );
    }

    #[test]
    fn staging_cleanup_warning_excludes_nested_error_details() {
        use garcon_base::{
            domain_error::DomainError,
            log::{LogLevel, LogMethod, ScopedLogger, Sink},
        };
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
        warn_discard_failure(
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
        let workspace = tempfile::tempdir().unwrap();
        let store = TranscriptLedgerStore::new(
            workspace.path().to_str().unwrap(),
            TranscriptLedgerStoreOptions::default(),
        )
        .unwrap();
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
        let empty = notice(String::new());
        let overhead = utf16::len(
            &encode_draft(&empty, &mut HashSet::new())
                .unwrap()
                .encoded
                .payload_json,
        );
        let half_budget = notice("x".repeat(BULK_WRITE_BYTES / 2 - overhead));
        let rows = [half_budget.clone(), half_budget, notice("next".into())];
        let view_id = transcript_view_id("staging").unwrap();
        let mut staging = std::pin::pin!(store.stage_view(
            "chat",
            StageViewInput {
                view_id,
                content_start_ordinal: 1,
                rows: &rows
            }
        ));
        assert!(futures::poll!(&mut staging).is_pending());
        let db = Connection::open(workspace.path().join("chat/ledger.sqlite")).unwrap();
        let committed: i64 = db
            .query_row(
                "SELECT count(*) FROM transcript_rows WHERE view_id = 'staging'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(committed, 2);
        staging.await.unwrap();
    }

    #[test]
    fn a_stale_discard_cannot_release_retention_of_the_same_view_in_a_new_generation() {
        let workspace = tempfile::tempdir().unwrap();
        let store = TranscriptLedgerStore::new(
            workspace.path().to_str().unwrap(),
            TranscriptLedgerStoreOptions::default(),
        )
        .unwrap();
        let staging = StagingViews::default();
        let view_id = transcript_view_id("same-view").unwrap();
        staging.retain("chat", &view_id);
        let old = staging.generation("chat");
        staging.abandon("chat");
        staging.retain("chat", &view_id);

        assert!(!staging.discard_step(&store, "chat", &view_id, old));
        assert!(staging.retained("chat").contains(view_id.as_str()));
        assert!(!staging.discard_step(&store, "chat", &view_id, staging.generation("chat")));
        assert!(staging.retained("chat").is_empty());
    }

    #[tokio::test]
    async fn an_abandoned_staging_discard_does_not_warn_about_a_cleanup_failure() {
        let mut child = tokio::process::Command::new(std::env::current_exe().unwrap());
        child
            .args([
                "--exact",
                concat!(module_path!(), "::a_stale_discard_cannot_release_retention_of_the_same_view_in_a_new_generation")
                    .strip_prefix(concat!(env!("CARGO_CRATE_NAME"), "::"))
                    .unwrap(),
                "--nocapture",
            ])
            .env(garcon_base::log::LOG_LEVEL_VARIABLE, "warn");
        let output = garcon_cases::child_test::run_passing_child_test(child).await;
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            !stderr.contains("Transcript staging view cleanup failed"),
            "{stderr}"
        );
    }
}
