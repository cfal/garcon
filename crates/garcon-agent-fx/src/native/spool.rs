use std::{error::Error, path::PathBuf};

use garcon_agents_acp::shutdown::AcpShutdown;

use garcon_agents_common::shared::private_temp_dir::PrivateTempDir;
use garcon_interface::{host::AgentScopedStorage, resources::ExecutorResult};
use serde_json::{Value, json};
use tokio::{
    fs,
    io::{AsyncReadExt, AsyncWriteExt},
    task::spawn_blocking,
};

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
    directory: PrivateTempDir,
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
            directory,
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
        let encoded = spawn_blocking(move || {
            let stored = json!({"updates": page.updates, "continues": continues});
            garcon_js::json::to_string(&stored)
        })
        .await
        .map_err(|error| spool_failure("encode", error))?
        .map_err(|error| spool_failure("encode", error))?;
        let bytes = encoded.len();
        if bytes > MAX_PAGE_BYTES {
            return Err(FxHistoryProblem::Limit("page-bytes").into());
        }
        self.bytes = self
            .bytes
            .checked_add(bytes)
            .filter(|total| *total <= MAX_HISTORY_BYTES)
            .ok_or(FxHistoryProblem::Limit("bytes"))?;
        let path = self
            .directory
            .path()
            .join(format!("page-{:08}.json", self.page_count()));
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .await
            .map_err(|error| spool_failure("write", error))?;
        file.write_all(encoded.as_bytes())
            .await
            .map_err(|error| spool_failure("write", error))?;
        file.flush()
            .await
            .map_err(|error| spool_failure("write", error))?;
        drop(file);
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
        let file = fs::File::open(&page.path)
            .await
            .map_err(|error| spool_failure("read", error))?;
        let mut file = file.take(MAX_PAGE_BYTES as u64 + 1);
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)
            .await
            .map_err(|error| spool_failure("read", error))?;
        if bytes.len() > MAX_PAGE_BYTES {
            return Err(FxHistoryProblem::Limit("page-bytes").into());
        }
        let session_id = session_id.to_owned();
        let expected_continues = page.continues;
        let decoded = spawn_blocking(move || {
            let value: Value = garcon_js::json::from_slice(&bytes)
                .map_err(|_| FxHistoryProblem::Malformed("spool-json"))?;
            let page = decode_spooled_page(value, &session_id)?;
            (page.continues == expected_continues)
                .then_some(page)
                .ok_or(FxHistoryProblem::Malformed("spool-continuation"))
        })
        .await
        .map_err(|error| spool_failure("read", error))?;
        Ok(Some(decoded?))
    }

    pub(crate) async fn close(self) -> ExecutorResult<()> {
        self.directory
            .cleanup()
            .await
            .map_err(|error| spool_failure("remove", error))
    }
}

fn spool_failure(operation: &'static str, error: impl std::fmt::Display) -> Box<dyn Error> {
    FxHistoryProblem::Interrupted(format!(
        "history spool {operation}: {}",
        clip(&error.to_string())
    ))
    .into()
}

#[cfg(test)]
mod tests {
    use serde_json::Map;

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
