use garcon_base::event_loop::EventLoopSteps;
use garcon_contract::transcript_anchor_page::{
    TranscriptAnchorDirection, TranscriptAnchorPageStatus, is_transcript_anchor,
};
use std::ops::ControlFlow;

use rusqlite::params;
use serde::Serialize;

use crate::{
    codec::{StoredLedgerRow, decode_stored_ledger_row},
    connection_entry::LedgerDatabase,
    contracts::{LedgerRow, LedgerRowData, TranscriptViewId},
    directories::LedgerFormat,
    ledger_v4::ViewRows,
    sqlite_operations::{LedgerResult, as_error, bind_ordinal, read_stored_row},
};

const ANCHOR_SCAN_BATCH_ROWS: usize = 200;

#[derive(Debug, Clone, Copy)]
pub struct AnchorScanInput {
    pub direction: TranscriptAnchorDirection,
    pub cursor_ordinal: u64,
    pub watermark_ordinal: u64,
    pub anchors_remaining: u64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AnchorScanResult {
    pub rows: Vec<LedgerRow>,
    pub start_ordinal: u64,
    pub end_ordinal: u64,
    pub anchors_remaining: u64,
    pub page_status: TranscriptAnchorPageStatus,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AnchorScanProgress {
    pub cursor_ordinal: u64,
    pub anchors_remaining: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum AnchorBatchStop {
    Yield,
    Complete,
    Exhausted,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AnchorBatchResult {
    pub rows: Vec<LedgerRow>,
    pub progress: AnchorScanProgress,
    pub stop: AnchorBatchStop,
}

pub(crate) async fn read_anchor_page_in_steps(
    input: &AnchorScanInput,
    mut read: impl FnMut(AnchorScanProgress, &dyn Fn() -> bool) -> LedgerResult<AnchorBatchResult>,
    validate_current_read: impl FnOnce() -> LedgerResult<()>,
    mut steps: EventLoopSteps,
) -> LedgerResult<AnchorScanResult> {
    let mut rows = Vec::new();
    let mut progress = AnchorScanProgress {
        cursor_ordinal: input.cursor_ordinal,
        anchors_remaining: input.anchors_remaining,
    };
    loop {
        let batch = read(progress, &|| steps.due())?;
        rows.extend(batch.rows);
        progress = batch.progress;
        steps.next().await;
        let page_status = match batch.stop {
            AnchorBatchStop::Yield => continue,
            AnchorBatchStop::Complete => TranscriptAnchorPageStatus::Complete,
            AnchorBatchStop::Exhausted => TranscriptAnchorPageStatus::Exhausted,
        };
        validate_current_read()?;
        let backward = input.direction == TranscriptAnchorDirection::Backward;
        let (start_ordinal, end_ordinal) = if backward {
            rows.reverse();
            (progress.cursor_ordinal, input.cursor_ordinal)
        } else {
            (input.cursor_ordinal + 1, progress.cursor_ordinal + 1)
        };
        return Ok(AnchorScanResult {
            rows,
            start_ordinal,
            end_ordinal,
            anchors_remaining: progress.anchors_remaining,
            page_status,
        });
    }
}

pub fn read_anchor_batch(
    database: LedgerDatabase<'_>,
    view_id: &TranscriptViewId,
    input: &AnchorScanInput,
    progress: AnchorScanProgress,
    should_yield: impl FnMut() -> bool,
) -> LedgerResult<AnchorBatchResult> {
    let backward = input.direction == TranscriptAnchorDirection::Backward;
    let mut batch = AnchorBatch {
        input,
        backward,
        progress,
        rows: Vec::new(),
        visited: 0,
        stop: None,
        should_yield,
    };
    if batch.at_edge() {
        return Ok(batch.finish(AnchorBatchStop::Exhausted));
    }
    match database.format {
        LedgerFormat::Legacy => {
            let (comparison, direction) = if backward {
                ("<", "DESC")
            } else {
                (">", "ASC")
            };
            let mut statement = database
                .db
                .prepare(&format!(
                    "
    SELECT view_id, ordinal, kind, at, client_message_id, payload_json
    FROM transcript_rows
    WHERE view_id = ? AND ordinal {comparison} ? AND ordinal <= ?
    ORDER BY ordinal {direction} LIMIT ?
  "
                ))
                .map_err(as_error)?;
            let selected = statement
                .query_map(
                    params![
                        view_id.as_str(),
                        bind_ordinal(batch.progress.cursor_ordinal),
                        bind_ordinal(input.watermark_ordinal),
                        ANCHOR_SCAN_BATCH_ROWS as i64,
                    ],
                    read_stored_row,
                )
                .map_err(as_error)?;
            for stored in selected {
                if batch.accept(stored.map_err(as_error)?)?.is_break() {
                    break;
                }
            }
        }
        LedgerFormat::V4 => {
            if let Some(view) = ViewRows::open(database.db, view_id.as_str())? {
                let cursor = batch.progress.cursor_ordinal;
                let mut visit = |stored: StoredLedgerRow| batch.accept(stored);
                if backward {
                    view.descending(
                        cursor.min(input.watermark_ordinal.saturating_add(1)),
                        &mut visit,
                    )?;
                } else {
                    view.ascending(cursor, input.watermark_ordinal, &mut visit)?;
                }
            }
        }
    }
    if let Some(stop) = batch.stop {
        return Ok(batch.finish(stop));
    }
    if batch.rows.len() == ANCHOR_SCAN_BATCH_ROWS {
        return Ok(batch.finish(AnchorBatchStop::Yield));
    }
    Err(std::io::Error::other("Transcript anchor scan ended before its fixed history edge").into())
}

struct AnchorBatch<'a, Yield> {
    input: &'a AnchorScanInput,
    backward: bool,
    progress: AnchorScanProgress,
    rows: Vec<LedgerRow>,
    visited: usize,
    stop: Option<AnchorBatchStop>,
    should_yield: Yield,
}

impl<Yield: FnMut() -> bool> AnchorBatch<'_, Yield> {
    fn at_edge(&self) -> bool {
        self.progress.cursor_ordinal
            == if self.backward {
                1
            } else {
                self.input.watermark_ordinal
            }
    }

    fn finish(self, stop: AnchorBatchStop) -> AnchorBatchResult {
        AnchorBatchResult {
            rows: self.rows,
            progress: self.progress,
            stop,
        }
    }

    fn accept(&mut self, stored: StoredLedgerRow) -> LedgerResult<ControlFlow<()>> {
        if self.visited == ANCHOR_SCAN_BATCH_ROWS {
            return Ok(ControlFlow::Break(()));
        }
        self.visited += 1;
        let delta = if self.backward { -1.0 } else { 1.0 };
        if stored.ordinal.0 != self.progress.cursor_ordinal as f64 + delta {
            return Err(std::io::Error::other(
                "Transcript anchor scan encountered a noncontiguous raw interval",
            )
            .into());
        }
        let row = decode_stored_ledger_row(&stored)?;
        let anchor = match &row.data {
            LedgerRowData::UserInput { .. } => true,
            LedgerRowData::ProviderRow { message } => is_transcript_anchor(message),
            _ => false,
        };
        if anchor && self.progress.anchors_remaining == 0 {
            return Ok(self.stop(AnchorBatchStop::Complete));
        }
        self.progress.cursor_ordinal = row.ordinal;
        self.rows.push(row);
        if anchor {
            self.progress.anchors_remaining -= 1;
        }
        if self.at_edge() {
            return Ok(self.stop(AnchorBatchStop::Exhausted));
        }
        if (self.should_yield)() || self.visited == ANCHOR_SCAN_BATCH_ROWS {
            return Ok(self.stop(AnchorBatchStop::Yield));
        }
        Ok(ControlFlow::Continue(()))
    }

    fn stop(&mut self, stop: AnchorBatchStop) -> ControlFlow<()> {
        self.stop = Some(stop);
        ControlFlow::Break(())
    }
}
