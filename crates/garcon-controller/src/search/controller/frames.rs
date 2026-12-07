//! Paged ledger replay frames projected for historical search indexing.

use super::*;

const LEDGER_PAGE_ROWS: u64 = 512;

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
                    .replay_rows(
                        &self.chat_id,
                        &self.view,
                        self.cursor,
                        self.through,
                        LEDGER_PAGE_ROWS,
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
                self.cursor = page.last().ok_or("SEARCH_INDEX_GAP")?.ordinal;
                Ok::<_, Box<dyn Error>>(TranscriptSearchSyncFrame {
                    rows: searchable_rows(page),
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

pub(super) fn searchable_rows(page: Vec<LedgerRow>) -> Vec<HistoricalSearchMessageRow> {
    page.into_iter()
        .filter_map(|row| {
            let message = match row.data {
                LedgerRowData::UserInput { detail } => ChatMessage::User(detail.message),
                LedgerRowData::ProviderRow { message } => message,
                _ => return None,
            };
            Some(HistoricalSearchMessageRow {
                ordinal: row.ordinal,
                row: project_search_message(&message)?,
            })
        })
        .collect()
}
