use garcon_contract::chat_message_coercion::ChatContentMode;
use rusqlite::{Connection, params};
use std::{
    collections::{HashSet, VecDeque},
    ops::ControlFlow,
};

use crate::{
    codec::{StoredLedgerRow, decode_stored_ledger_row},
    connection_entry::{ConnectionEntry, LedgerDatabase},
    contracts::{
        LedgerRow, LedgerRowData, RunOutcome, TranscriptViewId, is_presentation_only_provider_row,
    },
    directories::LedgerFormat,
    ledger_v4::ViewRows,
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

    pub(crate) fn load(
        database: LedgerDatabase<'_>,
        view: &TranscriptViewId,
        tip: u64,
    ) -> LedgerResult<Self> {
        let mut window = scan(database, view, Some(tip))?;
        window.through = tip;
        Ok(Self::from_window(view, window))
    }

    fn from_window(view: &TranscriptViewId, window: ResendWindow) -> Self {
        Self {
            view: Some(view.clone()),
            active: Some(window),
            history: VecDeque::new(),
        }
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

    pub(crate) fn covers_tip(&self, view: &TranscriptViewId, tip: u64) -> bool {
        self.candidates(view, tip).is_some()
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

pub(crate) fn read_resend_candidates(
    entry: &ConnectionEntry,
    view_id: &TranscriptViewId,
    through_ordinal: Option<u64>,
) -> LedgerResult<Vec<LedgerRow>> {
    let (rows, scanned) = candidates(entry, view_id, through_ordinal, None)?;
    if let Some(cache) = scanned {
        *entry.memory.resend.borrow_mut() = cache;
    }
    Ok(rows)
}

pub(crate) fn compose_input_prompt(
    entry: &ConnectionEntry,
    view_id: &TranscriptViewId,
    current: &LedgerRow,
    excluded_ordinals: Option<&HashSet<u64>>,
) -> LedgerResult<(Vec<LedgerRow>, Option<ResendCache>)> {
    run_query(&entry.db, |_| -> LedgerResult<_> {
        let through = (current.ordinal - 1).min(entry.next_ordinal - 1);
        let (mut prompt, scanned) = candidates(entry, view_id, Some(through), excluded_ordinals)?;
        prompt.push(current.clone());
        Ok((prompt, scanned))
    })
}

fn candidates(
    entry: &ConnectionEntry,
    view: &TranscriptViewId,
    through: Option<u64>,
    excluded_ordinals: Option<&HashSet<u64>>,
) -> LedgerResult<(Vec<LedgerRow>, Option<ResendCache>)> {
    let include = |row: &LedgerRow| {
        !excluded_ordinals.is_some_and(|ordinals| ordinals.contains(&row.ordinal))
    };
    let select = |rows: &[LedgerRow]| rows.iter().filter(|row| include(row)).cloned().collect();
    let tip = entry.next_ordinal - 1;
    let cached_through = through.map_or(tip, |ordinal| ordinal.min(tip));
    if let Some(rows) = entry
        .memory
        .resend
        .borrow()
        .candidates(view, cached_through)
    {
        return Ok((select(rows), None));
    }
    let mut scanned = scan(entry.database(), view, through)?;
    if cached_through == tip && scanned.through <= tip {
        let rows = select(&scanned.rows);
        scanned.through = tip;
        return Ok((rows, Some(ResendCache::from_window(view, scanned))));
    }
    scanned.rows.retain(include);
    Ok((scanned.rows, None))
}

fn scan(
    database: LedgerDatabase<'_>,
    view: &TranscriptViewId,
    through: Option<u64>,
) -> LedgerResult<ResendWindow> {
    let mut window = ScanWindow::default();
    match database.format {
        LedgerFormat::Legacy => scan_legacy(database.db, view, through, &mut window)?,
        LedgerFormat::V4 => {
            if let Some(rows) = ViewRows::open(database.db, view.as_str())? {
                rows.descending(
                    through.map_or(u64::MAX, |ordinal| ordinal.saturating_add(1)),
                    &mut |row| window.visit(row),
                )?;
            }
        }
    }
    let mut result = window.0;
    result.rows.reverse();
    Ok(result)
}

fn scan_legacy(
    db: &Connection,
    view: &TranscriptViewId,
    through: Option<u64>,
    window: &mut ScanWindow,
) -> LedgerResult<()> {
    let mut statement = db
        .prepare(if through.is_some() {
            "SELECT view_id, ordinal, kind, at, client_message_id, payload_json
         FROM transcript_rows WHERE view_id = ? AND ordinal <= ? ORDER BY ordinal DESC"
        } else {
            "SELECT view_id, ordinal, kind, at, client_message_id, payload_json
         FROM transcript_rows WHERE view_id = ? ORDER BY ordinal DESC"
        })
        .map_err(as_error)?;
    let mut rows = match through {
        Some(ordinal) => statement.query(params![view.as_str(), bind_ordinal(ordinal)]),
        None => statement.query([view.as_str()]),
    }
    .map_err(as_error)?;
    while let Some(row) = rows.next().map_err(as_error)? {
        if window
            .visit(read_stored_row(row).map_err(as_error)?)?
            .is_break()
        {
            break;
        }
    }
    Ok(())
}

struct ScanWindow(ResendWindow);

impl Default for ScanWindow {
    fn default() -> Self {
        Self(ResendWindow {
            floor: 0,
            through: 0,
            rows: Vec::new(),
        })
    }
}

impl ScanWindow {
    fn visit(&mut self, stored: StoredLedgerRow) -> LedgerResult<ControlFlow<()>> {
        #[cfg(test)]
        ROWS_VISITED.with(|count| count.set(count.get() + 1));
        let row = decode_stored_ledger_row(&stored)?;
        let result = &mut self.0;
        result.through = result.through.max(row.ordinal);
        match classify(&row) {
            ResendRow::Input => result.rows.push(row),
            ResendRow::Skip => {}
            ResendRow::Stop => {
                result.floor = row.ordinal;
                return Ok(ControlFlow::Break(()));
            }
        }
        Ok(ControlFlow::Continue(()))
    }
}

#[cfg(test)]
thread_local! {
    static ROWS_VISITED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
pub(crate) fn take_rows_visited() -> usize {
    ROWS_VISITED.with(|count| count.replace(0))
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod measurement {
    #[tokio::test]
    #[ignore = "measures cached and original SQL scans on an otherwise idle host"]
    async fn measure_literal_history_scans() {
        super::tests::measure_on_managed_writer().await;
    }
}
