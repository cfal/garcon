//! The ledger must commit the notice and publish it through its subscription.

use garcon_ledger::{contracts::TranscriptViewId, service::TranscriptLedgerService};

pub use garcon_ledger::service::TranscriptNoticeInput;

use crate::types::ExecutionOperationResult;

pub trait AppendTranscriptNotice {
    fn append_notice(
        &self,
        chat_id: &str,
        view_id: &TranscriptViewId,
        input: TranscriptNoticeInput<'_>,
    ) -> ExecutionOperationResult<()>;
}

impl AppendTranscriptNotice for TranscriptLedgerService {
    fn append_notice(
        &self,
        chat_id: &str,
        view_id: &TranscriptViewId,
        input: TranscriptNoticeInput<'_>,
    ) -> ExecutionOperationResult<()> {
        TranscriptLedgerService::append_notice(self, chat_id, view_id, input).map(|_| ())
    }
}
