//! Typed controller client for whole-transcript rendering. The controller
//! moves stored rows into the worker and receives the encoded response bytes.

use std::path::PathBuf;

use garcon_base::task_worker::{TaskFailure, TaskWorker, TaskWorkerResult};
use garcon_ledger::codec::StoredLedgerRow;
use garcon_stores::shares::{
    RenderedShareSnapshot, ShareRendering, ShareSnapshotFormat, ShareSnapshotHeader,
};
use tokio_util::sync::CancellationToken;

use crate::shares::{render_stored_share, upgrade_share};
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

pub struct TranscriptRenderingWorker(TaskWorker<RenderTask, StoredLedgerRow, Rendered>);

enum RenderTask {
    Export(TranscriptExportDocumentRequest),
    Share(ShareSnapshotHeader, u64),
    Upgrade(String, ShareSnapshotFormat, PathBuf),
}

enum Rendered {
    Export(Vec<u8>),
    Share(Option<Box<RenderedShareSnapshot>>),
}

fn render(
    task: RenderTask,
    rows: Vec<StoredLedgerRow>,
    stop: &CancellationToken,
) -> Result<Rendered, TaskFailure> {
    match task {
        RenderTask::Export(request) => {
            render_stored_export(request, rows, stop).map(Rendered::Export)
        }
        RenderTask::Share(header, start) => render_stored_share(header, start, rows, stop)
            .map(|share| Rendered::Share(Some(Box::new(share)))),
        RenderTask::Upgrade(token, format, path) => upgrade_share(&token, format, &path, stop)
            .map(|share| Rendered::Share(share.map(Box::new))),
    }
}

impl TranscriptRenderingWorker {
    pub fn new() -> Self {
        Self(TaskWorker::new(
            "garcon-transcript-rendering",
            "Transcript rendering",
            render,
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
        match self
            .0
            .run(RenderTask::Export(request), rows, signal)
            .await?
        {
            Rendered::Export(bytes) => Ok(bytes),
            _ => Err("Transcript rendering worker sent an invalid result".into()),
        }
    }
}

#[async_trait::async_trait(?Send)]
impl ShareRendering for TranscriptRenderingWorker {
    async fn render_share_snapshot(
        &self,
        header: ShareSnapshotHeader,
        content_start_ordinal: u64,
        rows: Vec<StoredLedgerRow>,
        signal: Option<&CancellationToken>,
    ) -> TaskWorkerResult<RenderedShareSnapshot> {
        match self
            .0
            .run(
                RenderTask::Share(header, content_start_ordinal),
                rows,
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
        match self
            .0
            .run(RenderTask::Upgrade(token, format, path), Vec::new(), None)
            .await?
        {
            Rendered::Share(share) => Ok(share.map(|share| *share)),
            _ => Err("Transcript rendering worker sent an invalid result".into()),
        }
    }
}
