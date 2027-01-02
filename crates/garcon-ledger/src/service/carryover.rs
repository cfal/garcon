use std::collections::HashSet;

use futures::{TryStreamExt, pin_mut};
use garcon_contract::{
    chat_types::{ChatMessage, TranscriptNoticeMessage},
    transcript_notice_details::{TranscriptNoticeDetail, is_publication_gap_notice_detail},
};

use super::TranscriptLedgerService;
use crate::{
    contracts::{LedgerNoticeDetail, LedgerRowData},
    projection::message_for_carryover_row,
    sqlite_operations::LedgerResult,
    store::TranscriptReadSignal,
};

impl TranscriptLedgerService {
    pub async fn carryover_messages(
        &self,
        chat_id: &str,
        excluded_ordinals: &HashSet<u64>,
        signal: Option<TranscriptReadSignal<'_>>,
    ) -> LedgerResult<Vec<ChatMessage>> {
        if let Some(signal) = signal {
            signal.check()?;
        }
        let watermark = self.store.high_watermark(chat_id)?;
        let pages = self.store.row_pages_through(chat_id, &watermark, 1, signal);
        pin_mut!(pages);
        let mut messages = Vec::new();
        let result = async {
            while let Some(page) = pages.try_next().await? {
                for row in page {
                    if let LedgerRowData::Notice {
                        message,
                        detail: LedgerNoticeDetail::Other(detail),
                    } = &row.data
                        && is_publication_gap_notice_detail(detail.as_value())
                    {
                        messages.push(ChatMessage::Notice(TranscriptNoticeMessage {
                            timestamp: row.at,
                            content: message.clone(),
                            detail: Some(TranscriptNoticeDetail::PublicationGap),
                            title: None,
                        }));
                    } else if !excluded_ordinals.contains(&row.ordinal)
                        && let Some(message) = message_for_carryover_row(chat_id, &row)
                    {
                        messages.push(message);
                    }
                }
            }
            Ok(())
        }
        .await;
        match result {
            Ok(()) => Ok(messages),
            Err(error) => {
                tokio::task::spawn_blocking(move || drop(messages));
                Err(error)
            }
        }
    }
}
