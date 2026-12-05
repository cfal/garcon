use garcon_contract::chat_message_coercion::ChatContentMode;
use rusqlite::{Connection, Row, params};
use std::collections::{HashSet, VecDeque};

use crate::{
    codec::decode_stored_ledger_row,
    connection_entry::ConnectionEntry,
    contracts::{
        LedgerRow, LedgerRowData, RunOutcome, TranscriptViewId, is_presentation_only_provider_row,
    },
    sqlite_operations::{LedgerResult, as_error, bind_ordinal, read_stored_row, run_query},
};

const RECENT_STOP_WINDOWS: usize = 8;

#[derive(Debug, Default)]
pub(crate) struct ResendCache {
    view: Option<TranscriptViewId>,
    active: Option<ResendWindow>,
    history: VecDeque<ResendWindow>,
}

#[derive(Debug)]
struct ResendWindow {
    floor: u64,
    through: u64,
    rows: Vec<LedgerRow>,
}

impl ResendCache {
    pub(crate) fn new_view(view: &TranscriptViewId) -> Self {
        Self {
            view: Some(view.clone()),
            active: Some(ResendWindow {
                floor: 0,
                through: 0,
                rows: Vec::new(),
            }),
            history: VecDeque::new(),
        }
    }

    pub(crate) fn load(db: &Connection, view: &TranscriptViewId, tip: u64) -> LedgerResult<Self> {
        Ok(Self {
            view: Some(view.clone()),
            active: Some(scan(db, view, tip)?),
            history: VecDeque::new(),
        })
    }

    pub(crate) fn record(&mut self, view: &TranscriptViewId, rows: &[LedgerRow]) {
        if self.view.as_ref() != Some(view) {
            *self = Self {
                view: Some(view.clone()),
                ..Self::default()
            };
        }
        for row in rows {
            if self
                .active
                .as_ref()
                .is_some_and(|tail| tail.through + 1 != row.ordinal)
            {
                self.active = None;
                self.history.clear();
            }
            match classify(row) {
                ResendRow::Stop => {
                    if let Some(previous) = self.active.take() {
                        if self.history.len() == RECENT_STOP_WINDOWS {
                            self.history.pop_front();
                        }
                        self.history.push_back(previous);
                    }
                    self.active = Some(ResendWindow {
                        floor: row.ordinal,
                        through: row.ordinal,
                        rows: Vec::new(),
                    });
                }
                kind => {
                    if let Some(tail) = &mut self.active {
                        if kind == ResendRow::Input {
                            tail.rows.push(row.clone());
                        }
                        tail.through = row.ordinal;
                    }
                }
            }
        }
    }

    fn candidates(&self, view: &TranscriptViewId, through: u64) -> Option<&[LedgerRow]> {
        if self.view.as_ref() != Some(view) {
            return None;
        }
        let window = self
            .active
            .iter()
            .chain(self.history.iter().rev())
            .find(|tail| (tail.floor..=tail.through).contains(&through))?;
        let end = window.rows.partition_point(|row| row.ordinal <= through);
        Some(&window.rows[..end])
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ResendRow {
    Stop,
    Input,
    Skip,
}

fn classify(row: &LedgerRow) -> ResendRow {
    match &row.data {
        LedgerRowData::UserInput { detail }
            if detail
                .message
                .metadata
                .as_ref()
                .and_then(|metadata| metadata.content_mode)
                != Some(ChatContentMode::Literal) =>
        {
            ResendRow::Input
        }
        LedgerRowData::RunEnded {
            outcome: RunOutcome::Interrupted,
            ..
        } => ResendRow::Skip,
        LedgerRowData::ProviderRow { .. } if is_presentation_only_provider_row(row) => {
            ResendRow::Skip
        }
        LedgerRowData::ProviderRow { .. }
        | LedgerRowData::PermissionRequested { .. }
        | LedgerRowData::RunEnded { .. } => ResendRow::Stop,
        _ => ResendRow::Skip,
    }
}

pub fn read_resend_candidates(
    entry: &ConnectionEntry,
    view_id: &TranscriptViewId,
    through_ordinal: Option<u64>,
) -> LedgerResult<Vec<LedgerRow>> {
    let tip = entry.next_ordinal - 1;
    let through = through_ordinal.map_or(tip, |ordinal| ordinal.min(tip));
    let (rows, scanned) = candidates(entry, view_id, through, None)?;
    if through == tip
        && let Some(cache) = scanned
    {
        *entry.resend.borrow_mut() = cache;
    }
    Ok(rows)
}

pub(crate) fn compose_input_prompt(
    entry: &ConnectionEntry,
    view_id: &TranscriptViewId,
    current: &LedgerRow,
    excluded_ordinals: Option<&HashSet<u64>>,
) -> LedgerResult<(Vec<LedgerRow>, Option<ResendCache>)> {
    run_query(|| -> LedgerResult<_> {
        // Any preamble notice in the uncommitted append is already validated and
        // does not change the tail. Cache only the previously committed prefix.
        let through = (current.ordinal - 1).min(entry.next_ordinal - 1);
        let (mut prompt, scanned) = candidates(entry, view_id, through, excluded_ordinals)?;
        prompt.push(current.clone());
        Ok((prompt, scanned))
    })
}

fn candidates(
    entry: &ConnectionEntry,
    view: &TranscriptViewId,
    through: u64,
    excluded_ordinals: Option<&HashSet<u64>>,
) -> LedgerResult<(Vec<LedgerRow>, Option<ResendCache>)> {
    let select = |rows: &[LedgerRow]| {
        rows.iter()
            .filter(|row| {
                !excluded_ordinals.is_some_and(|ordinals| ordinals.contains(&row.ordinal))
            })
            .cloned()
            .collect()
    };
    if let Some(rows) = entry.resend.borrow().candidates(view, through) {
        return Ok((select(rows), None));
    }
    let scanned = ResendCache::load(&entry.db, view, through)?;
    let result = select(
        scanned
            .active
            .as_ref()
            .map_or(&[], |tail| tail.rows.as_slice()),
    );
    Ok((result, Some(scanned)))
}

fn scan(db: &Connection, view: &TranscriptViewId, through: u64) -> LedgerResult<ResendWindow> {
    let mut statement = db
        .prepare(
            "SELECT view_id, ordinal, kind, at, client_message_id, payload_json
         FROM transcript_rows WHERE view_id = ? AND ordinal <= ? ORDER BY ordinal DESC",
        )
        .map_err(as_error)?;
    let mut rows = statement
        .query(params![view.as_str(), bind_ordinal(through)])
        .map_err(as_error)?;
    let mut result = ResendWindow {
        floor: 0,
        through,
        rows: Vec::new(),
    };
    while let Some(row) = rows.next().map_err(as_error)? {
        #[cfg(test)]
        ROWS_VISITED.with(|count| count.set(count.get() + 1));
        let row = decode_candidate(row)?;
        match classify(&row) {
            ResendRow::Input => result.rows.push(row),
            ResendRow::Skip => {}
            ResendRow::Stop => {
                result.floor = row.ordinal;
                break;
            }
        }
    }
    result.rows.reverse();
    Ok(result)
}

#[cfg(test)]
thread_local! {
    static ROWS_VISITED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
pub(crate) fn take_rows_visited() -> usize {
    ROWS_VISITED.with(|count| count.replace(0))
}

fn decode_candidate(row: &Row<'_>) -> LedgerResult<LedgerRow> {
    Ok(decode_stored_ledger_row(
        &read_stored_row(row).map_err(as_error)?,
    )?)
}

#[cfg(test)]
mod tests;
