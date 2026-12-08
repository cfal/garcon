use std::future::{Future, ready};

use futures::{Stream, TryStreamExt, stream::try_unfold};
use garcon_base::{errors::error_metadata, event_loop::yield_to_event_loop};
use garcon_js::is_safe_integer;
use rusqlite::{Connection, params};

use crate::{
    codec::{StoredLedgerRow, decode_stored_ledger_row},
    contracts::{LedgerRow, TranscriptViewId},
    errors::{LedgerError, UNDECODABLE_LEDGER_ROW, UndecodableLedgerRowError},
    sqlite_operations::{LedgerResult, as_error, bind_ordinal, read_stored_row},
    staging_views::{BoundedPage, read_bounded_page, read_bounded_stored_page},
};

use super::{
    TranscriptLedgerStore,
    anchors::{TranscriptReadSignal, TranscriptWatermark},
    assert_current, type_error,
};

#[cfg(feature = "test-support")]
use crate::storage_gate::{TailScanObservation, TailScanObserver, TailScanPage};

pub(super) const STORED_COLUMNS: &str =
    "view_id, ordinal, kind, at, client_message_id, payload_json";

pub(super) fn validate_page_limit(limit: u64) -> LedgerResult<()> {
    if !(1..=1000).contains(&limit) {
        return Err(type_error(
            "Transcript page limit must be between 1 and 1000",
        ));
    }
    Ok(())
}

impl TranscriptLedgerStore {
    #[cfg(feature = "test-support")]
    pub fn observe_next_tail_scan_for_test(
        &self,
        chat_id: &str,
        held: bool,
    ) -> LedgerResult<TailScanObservation> {
        let mut armed = self.tail_scan_observer.borrow_mut();
        if armed.as_ref().is_some_and(TailScanObserver::is_armed) {
            return Err("A tail scan is already armed".into());
        }
        let (observer, observation) = TailScanObserver::new(chat_id, held);
        *armed = Some(observer);
        Ok(observation)
    }

    /// Independent-connection tests need to see commits made by another store,
    /// without clipping the read to this connection's cached head.
    #[cfg(feature = "test-support")]
    pub fn rows_after(
        &self,
        chat_id: &str,
        view_id: &TranscriptViewId,
        after: u64,
        kind: Option<&str>,
    ) -> LedgerResult<Vec<LedgerRow>> {
        validate_replay_cursor(after)?;
        self.read(chat_id, |entry| {
            assert_current(entry, view_id)?;
            let sql = format!(
                "SELECT {STORED_COLUMNS} FROM transcript_rows
                 WHERE view_id = ? AND ordinal > ? AND (? IS NULL OR kind = ?) ORDER BY ordinal"
            );
            read_rows(
                &entry.db,
                &sql,
                params![view_id.as_str(), bind_ordinal(after), kind, kind],
            )
        })
    }

    /// Decodes the captured tail in bounded pages and validates that it still
    /// describes the live ledger before returning to the caller's decision.
    pub async fn scan_rows_after(
        &self,
        chat_id: &str,
        view_id: &TranscriptViewId,
        mut after: u64,
        mut visit: impl FnMut(LedgerRow),
    ) -> LedgerResult<()> {
        validate_replay_cursor(after)?;
        let epoch = self.anchor_read_epoch.get();
        let generation = self.staging.generation(chat_id);
        let abandoned = || LedgerError::BulkOperationAbandoned {
            chat_id: chat_id.into(),
        };
        let check_incarnation = || -> LedgerResult<()> {
            if epoch != self.anchor_read_epoch.get() {
                return Err(abandoned().into());
            }
            self.staging.assert_generation(chat_id, generation)?;
            if self.existing_current_view(chat_id)?.is_none() {
                return Err(LedgerError::ViewNotInitialized {
                    chat_id: chat_id.into(),
                }
                .into());
            }
            Ok(())
        };
        check_incarnation()?;
        let through = self.read(chat_id, |entry| {
            assert_current(entry, view_id)?;
            if after >= entry.next_ordinal {
                return Err(type_error(
                    "Transcript replay cursor is ahead of the current view",
                ));
            }
            Ok(entry.next_ordinal - 1)
        })?;
        #[cfg(feature = "test-support")]
        let mut observer = self
            .tail_scan_observer
            .borrow_mut()
            .take_if(|probe| probe.chat_id == chat_id);
        while after < through {
            #[cfg(feature = "test-support")]
            let mut first_page = None;
            let page = self.read(chat_id, |entry| {
                assert_current(entry, view_id)?;
                #[cfg(feature = "test-support")]
                let started = observer.as_mut().and_then(|probe| probe.start_page(after));
                let page = read_bounded_page(&entry.db, view_id, after, through)?;
                #[cfg(feature = "test-support")]
                if let Some((started, entered_on_loop)) = started
                    && let Some(last) = page.rows.last()
                {
                    first_page = Some(TailScanPage {
                        started,
                        completed: std::time::Instant::now(),
                        entered_on_loop,
                        rows: page.rows.len(),
                        after_ordinal: after,
                        last_ordinal: last.ordinal,
                        through_ordinal: through,
                    });
                }
                Ok(page)
            })?;
            let exhausted = page.exhausted;
            for row in page.rows {
                after = row.ordinal;
                visit(row);
            }
            if exhausted || after == through {
                break;
            }
            #[cfg(feature = "test-support")]
            if let (Some(probe), Some(page)) = (&mut observer, first_page) {
                probe.between_pages(page).await;
            }
            yield_to_event_loop().await;
            #[cfg(feature = "test-support")]
            if let Some(probe) = &mut observer {
                probe.resumed_after_yield();
            }
            check_incarnation()?;
        }
        check_incarnation()?;
        self.read(chat_id, |entry| {
            assert_current(entry, view_id)?;
            if entry.next_ordinal - 1 != through {
                return Err(abandoned().into());
            }
            Ok(())
        })
    }

    pub fn replay_rows(
        &self,
        chat_id: &str,
        view_id: &TranscriptViewId,
        after: u64,
        through: u64,
        limit: u64,
    ) -> LedgerResult<Vec<LedgerRow>> {
        self.replay_page(chat_id, view_id, after, through, limit, None)
    }

    /// Caps stored payload bytes as well as rows, admitting one oversized row
    /// so callers can advance the ordinal cursor.
    pub fn replay_rows_bounded(
        &self,
        chat_id: &str,
        view_id: &TranscriptViewId,
        after: u64,
        through: u64,
        limit: u64,
        payload_bytes: usize,
    ) -> LedgerResult<Vec<LedgerRow>> {
        self.replay_page(chat_id, view_id, after, through, limit, Some(payload_bytes))
    }

    fn replay_page(
        &self,
        chat_id: &str,
        view_id: &TranscriptViewId,
        after: u64,
        through: u64,
        limit: u64,
        payload_bytes: Option<usize>,
    ) -> LedgerResult<Vec<LedgerRow>> {
        validate_replay_cursor(after)?;
        if !is_safe_integer(through as f64) || through < after {
            return Err(type_error(
                "Transcript replay watermark must not precede its cursor",
            ));
        }
        validate_page_limit(limit)?;
        let rows = self.read(chat_id, |entry| {
            assert_current(entry, view_id)?;
            if through >= entry.next_ordinal {
                return Err(type_error(
                    "Transcript replay watermark is ahead of the current view",
                ));
            }
            let sql = format!(
                "SELECT {STORED_COLUMNS} FROM transcript_rows
                WHERE view_id = ? AND ordinal > ? AND ordinal <= ? ORDER BY ordinal LIMIT ?"
            );
            read_rows_with_budget(
                &entry.db,
                &sql,
                params![
                    view_id.as_str(),
                    bind_ordinal(after),
                    bind_ordinal(through),
                    bind_ordinal(limit)
                ],
                payload_bytes,
            )
        })?;
        #[cfg(feature = "test-support")]
        self.replayed_rows
            .set(self.replayed_rows.get() + rows.len() as u64);
        Ok(rows)
    }

    /// Rows `replay_rows` has returned, so a test can bound what a consumer read.
    #[cfg(feature = "test-support")]
    pub fn replayed_rows(&self) -> u64 {
        self.replayed_rows.get()
    }

    pub(crate) fn notice_rows_in_range(
        &self,
        chat_id: &str,
        view_id: &TranscriptViewId,
        after: u64,
        through: u64,
    ) -> LedgerResult<Vec<LedgerRow>> {
        self.read(chat_id, |entry| {
            assert_current(entry, view_id)?;
            let sql = format!(
                "SELECT {STORED_COLUMNS} FROM transcript_rows
                WHERE view_id = ? AND ordinal > ? AND ordinal <= ? AND kind = 'notice' ORDER BY ordinal"
            );
            read_rows(&entry.db, &sql, params![view_id.as_str(), bind_ordinal(after), bind_ordinal(through)])
        })
    }

    pub fn row_pages_through<'a>(
        &'a self,
        chat_id: &'a str,
        watermark: &'a TranscriptWatermark,
        from: u64,
        signal: Option<TranscriptReadSignal<'a>>,
    ) -> impl Stream<Item = LedgerResult<Vec<LedgerRow>>> + 'a {
        self.stream_pages(chat_id, watermark, from, signal, read_bounded_page, |row| {
            row.ordinal
        })
    }

    pub async fn rows_through(
        &self,
        chat_id: &str,
        watermark: &TranscriptWatermark,
    ) -> LedgerResult<Vec<LedgerRow>> {
        self.row_pages_through(chat_id, watermark, 1, None)
            .try_fold(Vec::new(), |mut rows, page| {
                rows.extend(page);
                ready(Ok(rows))
            })
            .await
    }

    pub async fn with_stored_rows_through<T, Work>(
        &self,
        chat_id: &str,
        watermark: &TranscriptWatermark,
        work: impl FnOnce(Vec<StoredLedgerRow>) -> Work,
        signal: Option<TranscriptReadSignal<'_>>,
    ) -> LedgerResult<T>
    where
        Work: Future<Output = LedgerResult<T>>,
    {
        let rows = self
            .stream_pages(
                chat_id,
                watermark,
                1,
                signal,
                read_bounded_stored_page,
                |row| row.ordinal.0 as u64,
            )
            .try_fold(Vec::new(), |mut rows, page| {
                rows.extend(page);
                ready(Ok(rows))
            })
            .await?;
        if let Some(signal) = signal {
            signal.check()?;
        }
        match work(rows).await {
            Err(error)
                if error.is::<UndecodableLedgerRowError>()
                    || error_metadata(error.as_ref()).code == Some(UNDECODABLE_LEDGER_ROW) =>
            {
                self.read(chat_id, |entry| {
                    assert_current(entry, &watermark.view_id)?;
                    Err(error)
                })
            }
            result => result,
        }
    }

    fn stream_pages<'a, Row: 'a>(
        &'a self,
        chat_id: &'a str,
        watermark: &'a TranscriptWatermark,
        from: u64,
        signal: Option<TranscriptReadSignal<'a>>,
        read_page: fn(&Connection, &TranscriptViewId, u64, u64) -> LedgerResult<BoundedPage<Row>>,
        ordinal: fn(&Row) -> u64,
    ) -> impl Stream<Item = LedgerResult<Vec<Row>>> + 'a {
        try_unfold(None::<(u64, bool)>, move |prior| async move {
            let check_signal = || signal.map_or(Ok(()), TranscriptReadSignal::check);
            let after = if let Some((previous, exhausted)) = prior {
                check_signal()?;
                if exhausted {
                    self.read(chat_id, |entry| {
                        assert_current(entry, &watermark.view_id).map(|_| ())
                    })?;
                    return Ok(None);
                }
                yield_to_event_loop().await;
                previous
            } else {
                if !is_safe_integer(watermark.ordinal as f64) {
                    return Err(type_error("Transcript watermark ordinal is invalid"));
                }
                if from == 0 || !is_safe_integer(from as f64) {
                    return Err(type_error("Transcript starting ordinal is invalid"));
                }
                from - 1
            };
            check_signal()?;
            let page = self.read(chat_id, |entry| {
                assert_current(entry, &watermark.view_id)?;
                read_page(&entry.db, &watermark.view_id, after, watermark.ordinal)
            })?;
            // A page can be non-exhausted only after gathering at least one row.
            let next = page.rows.last().map_or(after, ordinal);
            Ok(Some((page.rows, Some((next, page.exhausted)))))
        })
    }
}

fn validate_replay_cursor(after: u64) -> LedgerResult<()> {
    if !is_safe_integer(after as f64) {
        return Err(type_error(
            "Transcript replay cursor must be a non-negative integer",
        ));
    }
    Ok(())
}

pub(super) fn read_rows(
    db: &Connection,
    sql: &str,
    args: impl rusqlite::Params,
) -> LedgerResult<Vec<LedgerRow>> {
    read_rows_with_budget(db, sql, args, None)
}

fn read_rows_with_budget(
    db: &Connection,
    sql: &str,
    args: impl rusqlite::Params,
    payload_bytes: Option<usize>,
) -> LedgerResult<Vec<LedgerRow>> {
    let mut statement = db.prepare_cached(sql).map_err(as_error)?;
    let mut result = Vec::new();
    let mut bytes = 0_usize;
    for row in statement
        .query_map(args, read_stored_row)
        .map_err(as_error)?
    {
        let row = row.map_err(as_error)?;
        bytes = bytes.saturating_add(row.payload_json.len());
        if !result.is_empty() && payload_bytes.is_some_and(|limit| bytes > limit) {
            break;
        }
        result.push(decode_stored_ledger_row(&row)?);
        if payload_bytes.is_some_and(|limit| bytes >= limit) {
            break;
        }
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use super::*;
    use crate::{
        contracts::{LedgerNoticeDetail, LedgerRowData, LedgerRowDraft},
        store::InitializeViewInput,
    };

    #[tokio::test]
    async fn bounded_replay_counts_utf8_payload_bytes_and_advances_past_oversized_rows() {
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
                let _pin = store.pin_chat_for_test("chat").await.unwrap();
                let draft = |content: String| LedgerRowDraft {
                    at: "2026-01-01T00:00:00.000Z".into(),
                    provider_meta: None,
                    data: LedgerRowData::Notice {
                        message: content,
                        detail: LedgerNoticeDetail::Other(serde_json::json!({}).into()),
                    },
                };
                let rows = [
                    draft("first".into()),
                    draft("\u{1f642}".repeat(128)),
                    draft("third".into()),
                ];
                let view = store
                    .initialize_current_view(
                        "chat",
                        InitializeViewInput {
                            view_id: None,
                            content_start_ordinal: 1,
                            rows: &rows,
                        },
                    )
                    .unwrap()
                    .view_id;
                for after in 0..3 {
                    let page = store
                        .replay_rows_bounded("chat", &view, after, 3, 512, 400)
                        .unwrap();
                    assert_eq!(page.len(), 1);
                    assert_eq!(page[0].ordinal, after + 1);
                }
            })
            .await;
    }
}
