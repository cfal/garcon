//! The ledger must commit the notice and publish it through its subscription.

use garcon_contract::transcript_notice_details::TranscriptNoticeDetail;
use garcon_ledger::contracts::TranscriptViewId;

use crate::types::ExecutionOperationResult;

pub struct TranscriptNoticeInput<'a> {
    pub title: Option<&'a str>,
    pub content: &'a str,
    pub detail: Option<&'a TranscriptNoticeDetail>,
    pub at: Option<&'a str>,
}

pub trait AppendTranscriptNotice {
    fn append_notice(
        &self,
        chat_id: &str,
        view_id: &TranscriptViewId,
        input: TranscriptNoticeInput<'_>,
    ) -> ExecutionOperationResult<()>;
}
