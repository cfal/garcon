pub(crate) mod document_page;
pub use document_page::DocumentPageRequest;
use garcon_contract::script::ScriptExportChatResult;
use std::{cell::OnceCell, path::PathBuf};

use garcon_base::task_worker::{TaskFailure, TaskWorker, TaskWorkerResult};
use garcon_ledger::codec::StoredLedgerRow;
use garcon_stores::persistence::Persistence;
use garcon_stores::shares::{
    RenderShareRows, RenderedShareSnapshot, ShareRendering, ShareSnapshotFormat,
    ShareSnapshotHeader,
};
use tokio_util::{sync::CancellationToken, task::TaskTracker};

use crate::transcript_export::{
    TranscriptExportDocumentRequest, render_export_response, render_stored_export,
};
use crate::{diagnostics::transcript_work_busy, shares::upgrade_share};

pub(crate) use garcon_contract::user_message_presentation::cli_presentation;

pub struct TranscriptRenderingWorker {
    worker: TaskWorker<RenderTask, StoredLedgerRow, Rendered>,
    share_reads: TaskTracker,
    share_persistence: OnceCell<Persistence>,
}

enum RenderTask {
    File(TranscriptExportDocumentRequest),
    Page(DocumentPageRequest, TranscriptExportDocumentRequest),
    Export(TranscriptExportDocumentRequest),
    Share(ShareSnapshotHeader, u64, RenderShareRows),
    Upgrade(String, ShareSnapshotFormat, Vec<u8>),
}

enum Rendered {
    File(String),
    Page(Option<ScriptExportChatResult>),
    Export(Vec<u8>),
    Share(Option<Box<RenderedShareSnapshot>>),
}

fn render(
    task: RenderTask,
    rows: Vec<StoredLedgerRow>,
    stop: &CancellationToken,
) -> Result<Rendered, TaskFailure> {
    match task {
        RenderTask::File(request) => Ok(Rendered::File(
            render_export_response(request, rows, stop)?.document,
        )),
        RenderTask::Page(page, request) => {
            let response = render_export_response(request, rows, stop)?;
            page.extract(response.into(), stop).map(Rendered::Page)
        }
        RenderTask::Export(request) => {
            render_stored_export(request, rows, stop).map(Rendered::Export)
        }
        RenderTask::Share(header, start, render) => {
            render(header, start, stop).map(|share| Rendered::Share(Some(Box::new(share))))
        }
        RenderTask::Upgrade(token, format, bytes) => upgrade_share(&token, format, &bytes, stop)
            .map(|share| Rendered::Share(share.map(Box::new))),
    }
}

impl TranscriptRenderingWorker {
    pub fn new() -> Self {
        Self {
            worker: TaskWorker::new(
                "garcon-transcript-rendering",
                "Transcript rendering",
                transcript_work_busy,
                render,
            ),
            share_reads: TaskTracker::new(),
            share_persistence: OnceCell::new(),
        }
    }

    pub fn close(&self) {
        self.share_reads.close();
        self.worker.close();
    }

    pub async fn close_and_join(&self) {
        self.drain_share_reads().await;
        self.worker.close_and_join().await;
    }

    async fn drain_share_reads(&self) {
        self.share_reads.close();
        self.share_reads.wait().await;
    }

    pub fn bind_share_persistence(&self, persistence: Persistence) {
        let _ = self.share_persistence.set(persistence);
    }

    pub(crate) async fn document_file(
        &self,
        request: TranscriptExportDocumentRequest,
        rows: Vec<StoredLedgerRow>,
        signal: &CancellationToken,
    ) -> TaskWorkerResult<String> {
        match self
            .worker
            .run(RenderTask::File(request), rows, Some(signal))
            .await?
        {
            Rendered::File(text) => Ok(text),
            _ => Err("Transcript rendering worker sent an invalid result".into()),
        }
    }

    pub(crate) async fn document_page(
        &self,
        page: DocumentPageRequest,
        request: TranscriptExportDocumentRequest,
        rows: Vec<StoredLedgerRow>,
        signal: &CancellationToken,
    ) -> TaskWorkerResult<ScriptExportChatResult> {
        match self
            .worker
            .run(RenderTask::Page(page, request), rows, Some(signal))
            .await?
        {
            Rendered::Page(page) => page.ok_or_else(|| document_page::stale_document().into()),
            _ => Err("Transcript rendering worker sent an invalid result".into()),
        }
    }

    pub async fn render_transcript_export(
        &self,
        request: TranscriptExportDocumentRequest,
        rows: Vec<StoredLedgerRow>,
        signal: Option<&CancellationToken>,
    ) -> TaskWorkerResult<Vec<u8>> {
        match self
            .worker
            .run(RenderTask::Export(request), rows, signal)
            .await?
        {
            Rendered::Export(bytes) => Ok(bytes),
            _ => Err("Transcript rendering worker sent an invalid result".into()),
        }
    }
}

impl Default for TranscriptRenderingWorker {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait::async_trait(?Send)]
impl ShareRendering for TranscriptRenderingWorker {
    async fn render_share_snapshot(
        &self,
        header: ShareSnapshotHeader,
        content_start_ordinal: u64,
        render: RenderShareRows,
        signal: Option<&CancellationToken>,
    ) -> TaskWorkerResult<RenderedShareSnapshot> {
        match self
            .worker
            .run(
                RenderTask::Share(header, content_start_ordinal, render),
                Vec::new(),
                signal,
            )
            .await?
        {
            Rendered::Share(Some(share)) => Ok(*share),
            _ => Err("Transcript rendering worker sent an invalid result".into()),
        }
    }

    async fn upgrade_share_snapshot(
        &self,
        token: String,
        format: ShareSnapshotFormat,
        path: PathBuf,
    ) -> TaskWorkerResult<Option<RenderedShareSnapshot>> {
        if self.share_reads.is_closed() {
            return Err(garcon_base::keyed_lock::LockAborted.into());
        }
        let read = self.share_reads.token();
        let owner = self
            .share_persistence
            .get()
            .map(Persistence::enter)
            .transpose()?;
        let bytes = tokio::task::spawn_blocking(move || {
            let (_read, _owner) = (read, owner);
            std::fs::read(path)
        })
        .await??;
        match self
            .worker
            .run(RenderTask::Upgrade(token, format, bytes), Vec::new(), None)
            .await?
        {
            Rendered::Share(share) => Ok(share.map(|share| *share)),
            _ => Err("Transcript rendering worker sent an invalid result".into()),
        }
    }
}
