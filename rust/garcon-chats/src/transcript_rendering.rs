//! Typed controller client for whole-transcript rendering. The controller
//! moves stored rows into the worker and receives the encoded response bytes.

use garcon_base::task_worker::{TaskWorker, TaskWorkerResult};
use garcon_ledger::codec::StoredLedgerRow;
use tokio_util::sync::CancellationToken;

use crate::transcript_export::{TranscriptExportDocumentRequest, render_stored_export};

#[async_trait::async_trait(?Send)]
pub trait TranscriptRendering {
    async fn render_transcript_export(
        &self,
        request: TranscriptExportDocumentRequest,
        rows: Vec<StoredLedgerRow>,
        signal: Option<&CancellationToken>,
    ) -> TaskWorkerResult<Vec<u8>>;
}

pub struct TranscriptRenderingWorker(
    TaskWorker<TranscriptExportDocumentRequest, StoredLedgerRow, Vec<u8>>,
);

impl TranscriptRenderingWorker {
    pub fn new() -> Self {
        Self(TaskWorker::new(
            "garcon-transcript-rendering",
            "Transcript rendering",
            render_stored_export,
        ))
    }

    pub fn close(&self) {
        self.0.close();
    }
}

impl Default for TranscriptRenderingWorker {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait::async_trait(?Send)]
impl TranscriptRendering for TranscriptRenderingWorker {
    async fn render_transcript_export(
        &self,
        request: TranscriptExportDocumentRequest,
        rows: Vec<StoredLedgerRow>,
        signal: Option<&CancellationToken>,
    ) -> TaskWorkerResult<Vec<u8>> {
        self.0.run(request, rows, signal).await
    }
}
