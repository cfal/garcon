use futures::future::LocalBoxFuture;
use garcon_contract::transcript_notice_details::TranscriptNoticeDetail;
use garcon_ledger::{
    contracts::TranscriptViewId,
    sqlite_operations::LedgerResult,
    store::{LedgerKey, LedgerKeyError, LedgerPin, WritablePinError},
};
use serde::Serialize;

pub struct AgentCommandNotice {
    pub title: String,
    pub content: String,
    pub detail: TranscriptNoticeDetail,
    pub at: Option<String>,
}

pub trait AgentCommandNotices {
    fn capture_chat_key(&self, _chat_id: &str) -> Result<Option<LedgerKey>, LedgerKeyError> {
        Ok(None)
    }

    fn probe_existing_pinned<'a>(
        &'a self,
        key: &'a LedgerKey,
    ) -> LocalBoxFuture<'a, Result<Option<LedgerPin>, WritablePinError>>;

    fn existing_current_view(&self, chat_id: &str) -> LedgerResult<Option<TranscriptViewId>>;
    fn append_notice(
        &self,
        chat_id: &str,
        view_id: &TranscriptViewId,
        notice: AgentCommandNotice,
    ) -> LedgerResult<()>;
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerControlInput {
    pub content: String,
    pub transcript_view_id: TranscriptViewId,
    pub created_at: String,
    pub receipt: Option<ServerControlReceipt>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ServerControlReceipt {
    pub title: String,
    pub content: String,
    pub detail: Box<TranscriptNoticeDetail>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServerControlDisposition {
    Delivered,
    Queued,
}

pub(crate) struct ReplyPin {
    _pin: Option<LedgerPin>,
}

pub(crate) fn original_chat(
    notices: &dyn AgentCommandNotices,
    chat_id: &str,
    key: Option<&LedgerKey>,
) -> LedgerResult<bool> {
    match notices.capture_chat_key(chat_id) {
        Ok(current) => Ok(current.as_ref() == key),
        Err(error) if error.chat_is_gone() => Ok(false),
        Err(error) => Err(error.into()),
    }
}

pub(crate) async fn pin_captured_chat(
    notices: &dyn AgentCommandNotices,
    key: Option<&LedgerKey>,
) -> LedgerResult<Option<ReplyPin>> {
    let pin = match key {
        Some(key) => match notices.probe_existing_pinned(key).await {
            Ok(Some(pin)) => Some(pin),
            Ok(None) => return Ok(None),
            Err(error) if error.chat_is_gone() => return Ok(None),
            Err(error) => return Err(error.into()),
        },
        None => None,
    };
    Ok(Some(ReplyPin { _pin: pin }))
}

#[cfg(test)]
mod tests;
