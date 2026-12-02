//! Durable share index and immutable snapshot artifacts.

mod snapshot;
mod store;

use std::path::PathBuf;

use garcon_base::task_worker::TaskWorkerResult;
use garcon_ledger::codec::StoredLedgerRow;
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

#[async_trait::async_trait(?Send)]
pub trait ShareRendering {
    async fn render_share_snapshot(
        &self,
        header: ShareSnapshotHeader,
        content_start_ordinal: u64,
        rows: Vec<StoredLedgerRow>,
        signal: Option<&CancellationToken>,
    ) -> TaskWorkerResult<RenderedShareSnapshot>;

    async fn upgrade_share_snapshot(
        &self,
        token: String,
        format: ShareSnapshotFormat,
        path: PathBuf,
    ) -> TaskWorkerResult<Option<RenderedShareSnapshot>>;
}
