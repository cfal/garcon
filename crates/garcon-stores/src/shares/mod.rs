//! Durable share index and immutable snapshot artifacts.

mod snapshot;
mod store;

use std::path::PathBuf;

use garcon_base::task_worker::{TaskFailure, TaskWorkerResult};
use tokio_util::sync::CancellationToken;

pub use snapshot::*;
pub use store::*;

#[derive(Debug, Clone, Copy)]
pub enum ShareSnapshotFormat {
    Document,
    Lines,
}

pub struct RenderedShareSnapshot {
    pub header: ShareSnapshotHeader,
    pub snapshot: Vec<u8>,
    pub text: Vec<u8>,
}

/// Caller-owned snapshot rendering, dispatched by the rendering worker.
pub type RenderShareRows = Box<
    dyn FnOnce(
            ShareSnapshotHeader,
            u64,
            &CancellationToken,
        ) -> Result<RenderedShareSnapshot, TaskFailure>
        + Send,
>;

#[async_trait::async_trait(?Send)]
pub trait ShareRendering {
    async fn render_share_snapshot(
        &self,
        header: ShareSnapshotHeader,
        content_start_ordinal: u64,
        render: RenderShareRows,
        signal: Option<&CancellationToken>,
    ) -> TaskWorkerResult<RenderedShareSnapshot>;

    async fn upgrade_share_snapshot(
        &self,
        token: String,
        format: ShareSnapshotFormat,
        path: PathBuf,
    ) -> TaskWorkerResult<Option<RenderedShareSnapshot>>;
}
