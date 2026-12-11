use std::{error::Error, path::PathBuf};

use garcon_interface::{host::AgentScopedStorage, resources::ExecutorResult};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::{fs, task::spawn_blocking};

use crate::cli::clip;

use super::history::{
    FX_PAGE_UPDATES, FxHistoryPage, FxHistoryProblem, decode_spooled_page,
};

pub const MAX_PAGE_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_HISTORY_PAGES: usize = 4096;
const MAX_HISTORY_BYTES: usize = 256 * 1024 * 1024;

#[derive(Clone, Debug)]
pub struct FxSpooledPage {
    path: PathBuf,
    pub continues: bool,
}

pub struct FxHistorySpool {
    directory: Option<TempDir>,
    pages: Vec<FxSpooledPage>,
    bytes: usize,
}

impl FxHistorySpool {
    pub async fn create(storage: &dyn AgentScopedStorage) -> ExecutorResult<Self> {
        let root = storage.directory("fx-history-spool").await?;
        let directory = spawn_blocking(move || {
            tempfile::Builder::new()
                .prefix("import-")
                .tempdir_in(root)
        })
        .await
        .map_err(|error| spool_failure("create", error))?
        .map_err(|error| spool_failure("create", error))?;
        Ok(Self {
            directory: Some(directory),
            pages: Vec::new(),
            bytes: 0,
        })
    }

    pub fn page_count(&self) -> usize {
        self.pages.len()
    }

    pub fn page_from_oldest(&self, index: usize) -> Option<FxSpooledPage> {
        self.pages
            .len()
            .checked_sub(index + 1)
            .and_then(|newest_index| self.pages.get(newest_index))
            .cloned()
    }

    pub async fn append(&mut self, page: FxHistoryPage) -> ExecutorResult<()> {
        if self.pages.len() >= MAX_HISTORY_PAGES {
            return Err(FxHistoryProblem::Limit("pages").into());
        }
        if page.updates.len() > FX_PAGE_UPDATES {
            return Err(FxHistoryProblem::Limit("page-updates").into());
        }
        let continues = page.continues;
        let stored = json!({"updates": page.updates, "continues": continues});
        let encoded = spawn_blocking(move || garcon_js::json::to_string(&stored))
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
        let directory = self
            .directory
            .as_ref()
            .ok_or(FxHistoryProblem::Interrupted("spool is closed".to_owned()))?
            .path();
        let path = directory.join(format!("page-{:08}.json", self.pages.len()));
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .await
            .map_err(|error| spool_failure("write", error))?;
        tokio::io::AsyncWriteExt::write_all(&mut file, encoded.as_bytes())
            .await
            .map_err(|error| spool_failure("write", error))?;
        tokio::io::AsyncWriteExt::flush(&mut file)
            .await
            .map_err(|error| spool_failure("write", error))?;
        drop(file);
        self.pages.push(FxSpooledPage { path, continues });
        Ok(())
    }

    pub async fn read(&self, page: &FxSpooledPage, session_id: &str) -> ExecutorResult<FxHistoryPage> {
        let bytes = fs::read(&page.path)
            .await
            .map_err(|error| spool_failure("read", error))?;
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
        decoded.map_err(Into::into)
    }

    pub async fn close(mut self) -> ExecutorResult<()> {
        self.pages.clear();
        let Some(directory) = self.directory.take() else {
            return Ok(());
        };
        spawn_blocking(move || directory.close())
            .await
            .map_err(|error| spool_failure("remove", error))?
            .map_err(|error| spool_failure("remove", error))?;
        Ok(())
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
    use async_trait::async_trait;
    use garcon_interface::host::AgentLegacyDirectoryClaim;
    use serde_json::Map;

    use super::*;
    use crate::native::history::history_reason_of;

    struct Storage(String);

    #[async_trait(?Send)]
    impl AgentScopedStorage for Storage {
        fn root_directory(&self) -> &str {
            &self.0
        }

        async fn directory(&self, namespace: &str) -> ExecutorResult<String> {
            let path = PathBuf::from(&self.0).join(namespace);
            fs::create_dir_all(&path).await?;
            Ok(path.to_string_lossy().into_owned())
        }

        async fn claim_legacy_workspace_directory(
            &self,
            _name: &str,
        ) -> ExecutorResult<AgentLegacyDirectoryClaim> {
            Err("not used".into())
        }
    }

    fn update(session_id: &str, id: &str, text: &str) -> Map<String, Value> {
        json!({
            "sessionId": session_id,
            "update": {
                "sessionUpdate": "user_message_chunk",
                "messageId": id,
                "content": {"type": "text", "text": text},
            }
        })
        .as_object()
        .cloned()
        .unwrap()
    }

    fn page(updates: Vec<Map<String, Value>>, continues: bool) -> FxHistoryPage {
        FxHistoryPage {
            updates,
            cursor: None,
            continues,
        }
    }

    #[tokio::test]
    async fn stores_pages_on_disk_and_reads_them_oldest_first_without_collecting_them() {
        let root = tempfile::tempdir().unwrap();
        let sentinel = root.path().join("keep");
        fs::write(&sentinel, b"unrelated").await.unwrap();
        let storage = Storage(root.path().to_string_lossy().into_owned());
        let mut spool = FxHistorySpool::create(&storage).await.unwrap();
        let operation = spool.directory.as_ref().unwrap().path().to_owned();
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

        let oldest = spool.page_from_oldest(0).unwrap();
        assert!(oldest.continues);
        let oldest = spool.read(&oldest, "session").await.unwrap();
        assert_eq!(oldest.updates[0]["update"]["messageId"], "old");
        assert!(oldest.continues);
        let newest = spool.page_from_oldest(1).unwrap();
        let newest = spool.read(&newest, "session").await.unwrap();
        assert_eq!(newest.updates[0]["update"]["messageId"], "new");
        assert!(!newest.continues);
        assert!(spool.page_from_oldest(2).is_none());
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
        let mut spool = FxHistorySpool::create(&storage).await.unwrap();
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
        let stored = spool.page_from_oldest(0).unwrap();
        fs::write(&stored.path, b"{}").await.unwrap();
        let error = spool.read(&stored, "session").await.unwrap_err();
        assert_eq!(history_reason_of(error.as_ref()), Some("invalid-page"));
    }

    #[tokio::test]
    async fn drop_cleans_only_the_operation_directory() {
        let root = tempfile::tempdir().unwrap();
        let sentinel = root.path().join("keep");
        fs::write(&sentinel, b"unrelated").await.unwrap();
        let storage = Storage(root.path().to_string_lossy().into_owned());
        let mut spool = FxHistorySpool::create(&storage).await.unwrap();
        let operation = spool.directory.as_ref().unwrap().path().to_owned();
        spool.append(page(vec![], false)).await.unwrap();
        assert!(operation.exists());
        drop(spool);
        assert!(!operation.exists());
        assert_eq!(fs::read(&sentinel).await.unwrap(), b"unrelated");
    }
}
