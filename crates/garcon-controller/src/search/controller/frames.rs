//! Paged ledger replay frames projected for historical search indexing.

use super::*;
use garcon_base::event_loop::EventLoopSteps;

const LEDGER_PAGE_ROWS: u64 = 512;
const LEDGER_PAGE_BYTES: usize = 4 * 1024 * 1024;

pub(super) struct LedgerFrames {
    pub(super) owner: Weak<TranscriptSearchController>,
    pub(super) chat_id: String,
    pub(super) key: Option<LedgerKey>,
    pub(super) view: TranscriptViewId,
    pub(super) through: u64,
    pub(super) cursor: u64,
}

#[async_trait(?Send)]
impl SearchFrameSource for LedgerFrames {
    async fn next(&mut self) -> ExecutorResult<Option<TranscriptSearchSyncFrame>> {
        let owner = self.owner.upgrade().ok_or("SEARCH_VIEW_MISMATCH")?;
        if self.key.is_some() && !owner.key_is_current(&self.chat_id, self.key.as_ref()) {
            return Err("SEARCH_VIEW_MISMATCH".into());
        }
        if self.cursor >= self.through {
            return Ok(None);
        }
        let frame = owner
            .pace("ledger page", async {
                let _pin = if let Some(key) = self.key.as_ref() {
                    Some(
                        owner
                            .deps
                            .store
                            .probe_existing_pinned(key)
                            .await?
                            .ok_or("SEARCH_VIEW_MISMATCH")?,
                    )
                } else {
                    None
                };
                if !owner.key_is_current(&self.chat_id, self.key.as_ref()) {
                    return Err("SEARCH_VIEW_MISMATCH".into());
                }
                let page = owner
                    .deps
                    .store
                    .replay_rows_bounded(
                        &self.chat_id,
                        &self.view,
                        self.cursor,
                        self.through,
                        LEDGER_PAGE_ROWS,
                        LEDGER_PAGE_BYTES,
                    )
                    .map_err(|error| {
                        if matches!(
                            error.downcast_ref::<LedgerError>(),
                            Some(LedgerError::Fenced { .. } | LedgerError::StaleView { .. })
                        ) {
                            "SEARCH_VIEW_MISMATCH".into()
                        } else {
                            error
                        }
                    })?;
                let next = page.last().ok_or("SEARCH_INDEX_GAP")?.ordinal;
                let mut rows = Vec::new();
                EventLoopSteps::new("search-frame-projection")
                    .for_each(page, |row| rows.extend(searchable_row(row)))
                    .await;
                self.cursor = next;
                Ok::<_, Box<dyn Error>>(TranscriptSearchSyncFrame {
                    rows,
                    advance_to: self.cursor.min(self.through),
                })
            })
            .await?;
        if self.key.is_some()
            && (!owner.key_is_current(&self.chat_id, self.key.as_ref())
                || !owner.validate_result_view(&self.chat_id, self.view.as_str())?)
        {
            return Err("SEARCH_VIEW_MISMATCH".into());
        }
        Ok(Some(frame))
    }
}

fn searchable_row(row: LedgerRow) -> Option<HistoricalSearchMessageRow> {
    let message = match row.data {
        LedgerRowData::UserInput { detail } => ChatMessage::User(detail.message),
        LedgerRowData::ProviderRow { message } => message,
        _ => return None,
    };
    Some(HistoricalSearchMessageRow {
        ordinal: row.ordinal,
        row: project_search_message(&message)?,
    })
}

#[cfg(test)]
pub(super) fn searchable_rows(page: Vec<LedgerRow>) -> Vec<HistoricalSearchMessageRow> {
    page.into_iter().filter_map(searchable_row).collect()
}
