use std::{
    fs::File,
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::Arc,
};

use garcon_agents_acp::shutdown::AcpShutdown;
use garcon_agents_common::shared::private_temp_dir::PrivateTempDir;
use garcon_interface::{host::AgentScopedStorage, resources::ExecutorResult};
use serde_json::{Value, json};
use tokio::task::spawn_blocking;

use crate::cli::clip;

use super::history::{FX_PAGE_UPDATES, FxHistoryPage, FxHistoryProblem, decode_spooled_page};

pub(crate) const MAX_PAGE_BYTES: usize = 16 * 1024 * 1024;
pub(crate) const MAX_HISTORY_PAGES: usize = 4096;
const MAX_HISTORY_BYTES: usize = 256 * 1024 * 1024;

struct FxSpooledPage {
    path: PathBuf,
    continues: bool,
}

pub(crate) struct FxHistorySpool {
    directory: Arc<PrivateTempDir>,
    pages: Vec<FxSpooledPage>,
    bytes: usize,
}

impl FxHistorySpool {
    pub(crate) async fn create(
        storage: &dyn AgentScopedStorage,
        shutdown: &AcpShutdown,
    ) -> ExecutorResult<Self> {
        let admission = shutdown.admit()?;
        let root = storage.directory("fx-history-spool").await?;
        let directory = PrivateTempDir::create_in("import-", root, Some(admission.task_tracker()))
            .await
            .map_err(|error| spool_failure("create", error))?;
        Ok(Self {
            directory: Arc::new(directory),
            pages: Vec::new(),
            bytes: 0,
        })
    }

    pub(crate) fn page_count(&self) -> usize {
        self.pages.len()
    }

    pub(crate) async fn append(&mut self, page: FxHistoryPage) -> ExecutorResult<()> {
        if self.page_count() >= MAX_HISTORY_PAGES {
            return Err(FxHistoryProblem::Limit("pages").into());
        }
        if page.updates.len() > FX_PAGE_UPDATES {
            return Err(FxHistoryProblem::Limit("page-updates").into());
        }
        let continues = page.continues;
        let index = self.page_count();
        let remaining = MAX_HISTORY_BYTES - self.bytes;
        let (path, bytes) = self
            .page_io(move |directory| {
                let stored = json!({"updates": page.updates, "continues": continues});
                let encoded = garcon_js::json::to_string(&stored)
                    .map_err(|error| spool_failure("encode", error))?;
                let bytes = encoded.len();
                if bytes > MAX_PAGE_BYTES {
                    return Err(FxHistoryProblem::Limit("page-bytes"));
                }
                if bytes > remaining {
                    return Err(FxHistoryProblem::Limit("bytes"));
                }
                let path = directory.join(format!("page-{index:08}.json"));
                File::create_new(&path)
                    .and_then(|mut file| file.write_all(encoded.as_bytes()))
                    .map_err(|error| spool_failure("write", error))?;
                Ok((path, bytes))
            })
            .await?;
        self.bytes += bytes;
        self.pages.push(FxSpooledPage { path, continues });
        Ok(())
    }

    pub(crate) async fn read_oldest(
        &mut self,
        session_id: &str,
    ) -> ExecutorResult<Option<FxHistoryPage>> {
        let Some(page) = self.pages.pop() else {
            return Ok(None);
        };
        let session_id = session_id.to_owned();
        self.page_io(move |_| {
            let mut bytes = Vec::new();
            File::open(&page.path)
                .and_then(|file| file.take(MAX_PAGE_BYTES as u64 + 1).read_to_end(&mut bytes))
                .map_err(|error| spool_failure("read", error))?;
            if bytes.len() > MAX_PAGE_BYTES {
                return Err(FxHistoryProblem::Limit("page-bytes"));
            }
            let value: Value = garcon_js::json::from_slice(&bytes)
                .map_err(|_| FxHistoryProblem::Malformed("spool-json"))?;
            let decoded = decode_spooled_page(value, &session_id)?;
            if decoded.continues != page.continues {
                return Err(FxHistoryProblem::Malformed("spool-continuation"));
            }
            Ok(Some(decoded))
        })
        .await
    }

    async fn page_io<T: Send + 'static>(
        &self,
        operation: impl FnOnce(&Path) -> Result<T, FxHistoryProblem> + Send + 'static,
    ) -> ExecutorResult<T> {
        let directory = Arc::clone(&self.directory);
        spawn_blocking(move || operation(directory.path()))
            .await
            .map_err(|error| spool_failure("worker", error))?
            .map_err(Into::into)
    }

    pub(crate) async fn close(self) -> ExecutorResult<()> {
        Arc::try_unwrap(self.directory)
            .map_err(|_| spool_failure("remove", "page operation still running"))?
            .cleanup()
            .await
            .map_err(|error| spool_failure("remove", error).into())
    }
}

fn spool_failure(operation: &'static str, error: impl std::fmt::Display) -> FxHistoryProblem {
    FxHistoryProblem::Interrupted(format!(
        "history spool {operation}: {}",
        clip(&error.to_string())
    ))
}

#[cfg(test)]
mod tests {
    use serde_json::Map;
    use tokio::fs;

    use super::*;
    use crate::native::fixtures::{self, Storage, page};
    use crate::native::history::tests::history_reason_of;

    fn update(session_id: &str, id: &str, text: &str) -> Map<String, Value> {
        fixtures::update(session_id, "user_message_chunk", id, text)
    }

    #[tokio::test]
    async fn stores_pages_on_disk_and_reads_them_oldest_first_without_collecting_them() {
        let root = tempfile::tempdir().unwrap();
        let sentinel = root.path().join("keep");
        fs::write(&sentinel, b"unrelated").await.unwrap();
        let storage = Storage(root.path().to_string_lossy().into_owned());
        let shutdown = AcpShutdown::default();
        let mut spool = FxHistorySpool::create(&storage, &shutdown).await.unwrap();
        let operation = spool.directory.path().to_owned();
        spool
            .append(page(vec![update("session", "new", "newest")], false))
            .await
            .unwrap();
        spool
            .append(page(vec![update("session", "old", "oldest")], true))
            .await
            .unwrap();
        assert_eq!(spool.page_count(), 2);
        assert!(operation.join("page-00000000.json").exists());

        assert!(spool.pages.last().unwrap().continues);
        let oldest = spool.read_oldest("session").await.unwrap().unwrap();
        assert_eq!(oldest.updates[0]["update"]["messageId"], "old");
        assert!(oldest.continues);
        let newest = spool.read_oldest("session").await.unwrap().unwrap();
        assert_eq!(newest.updates[0]["update"]["messageId"], "new");
        assert!(!newest.continues);
        assert!(spool.read_oldest("session").await.unwrap().is_none());
        assert!(operation.join("page-00000000.json").exists());
        assert_eq!(fs::read(&sentinel).await.unwrap(), b"unrelated");

        spool.close().await.unwrap();
        assert!(!operation.exists());
        assert_eq!(fs::read(&sentinel).await.unwrap(), b"unrelated");
    }

    #[tokio::test]
    async fn rejects_overwide_pages_and_never_reads_a_damaged_spool_as_empty() {
        let root = tempfile::tempdir().unwrap();
        let storage = Storage(root.path().to_string_lossy().into_owned());
        let mut spool = FxHistorySpool::create(&storage, &AcpShutdown::default())
            .await
            .unwrap();
        let updates = (0..=FX_PAGE_UPDATES)
            .map(|index| update("session", "message", &format!("update {index}")))
            .collect();
        let error = spool.append(page(updates, false)).await.unwrap_err();
        assert_eq!(history_reason_of(error.as_ref()), Some("limit"));
        assert_eq!(spool.page_count(), 0);

        spool
            .append(page(vec![update("session", "old", "oldest")], false))
            .await
            .unwrap();
        let stored = spool.pages.last().unwrap();
        fs::write(&stored.path, b"{}").await.unwrap();
        let error = spool.read_oldest("session").await.unwrap_err();
        assert_eq!(history_reason_of(error.as_ref()), Some("invalid-page"));
    }

    #[tokio::test]
    async fn dropped_page_io_holds_the_directory_until_the_worker_returns() {
        let root = tempfile::tempdir().unwrap();
        let storage = Storage(root.path().to_string_lossy().into_owned());
        let shutdown = AcpShutdown::default();
        let spool = FxHistorySpool::create(&storage, &shutdown).await.unwrap();
        let operation = spool.directory.path().to_owned();
        let cleanup = shutdown.admit().unwrap().task_tracker().clone();
        let (started, running) = tokio::sync::oneshot::channel();
        let (finish, release) = tokio::sync::oneshot::channel();
        let (completed, wrote) = tokio::sync::oneshot::channel();
        let mut pending = Box::pin(spool.page_io(move |directory| {
            started.send(()).unwrap();
            release.blocking_recv().unwrap();
            completed
                .send(std::fs::write(directory.join("page"), b"contents"))
                .unwrap();
            Ok(())
        }));
        assert!(futures::poll!(&mut pending).is_pending());
        running.await.unwrap();
        drop(pending);
        drop(spool);
        cleanup.close();
        assert!(futures::poll!(Box::pin(cleanup.wait())).is_pending());
        finish.send(()).unwrap();
        wrote.await.unwrap().unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(5), cleanup.wait())
            .await
            .unwrap();
        assert!(!operation.exists());
    }

    #[tokio::test]
    async fn suspended_owner_drop_schedules_tracked_cleanup_and_preserves_unrelated_files() {
        let root = tempfile::tempdir().unwrap();
        let sentinel = root.path().join("keep");
        fs::write(&sentinel, b"unrelated").await.unwrap();
        let storage = Storage(root.path().to_string_lossy().into_owned());
        let shutdown = AcpShutdown::default();
        let mut spool = FxHistorySpool::create(&storage, &shutdown).await.unwrap();
        let operation = spool.directory.path().to_owned();
        for index in 0..32 {
            spool
                .append(page(
                    vec![update("session", "message", &format!("update {index}"))],
                    false,
                ))
                .await
                .unwrap();
        }
        assert!(operation.exists());
        let cleanup = shutdown.admit().unwrap().task_tracker().clone();
        drop(spool);
        cleanup.close();
        tokio::time::timeout(std::time::Duration::from_secs(5), cleanup.wait())
            .await
            .unwrap();
        assert!(!operation.exists());
        assert_eq!(fs::read(&sentinel).await.unwrap(), b"unrelated");
    }
}
