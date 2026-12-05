use std::{
    collections::HashSet,
    fs, io,
    path::{Path, PathBuf},
    rc::Rc,
};

use garcon_base::{event_loop::EventLoopSteps, log::Logger};

use crate::{
    directories::private_directory_builder, errors::LedgerError, sqlite_operations::LedgerResult,
};

use super::{
    LOGGER, LedgerKey, TranscriptLedgerStore, is_chat_directory_name, validate_chat_directory_name,
};

const TRASH_DIRECTORY: &str = ".trash";

impl TranscriptLedgerStore {
    /// Runs at startup before chat mutations are admitted. `None` means the
    /// registry did not load from disk, not that it loaded an empty chat list.
    pub async fn remove_unregistered_chat_directories(
        &self,
        registered_chat_ids: Option<&HashSet<String>>,
    ) -> LedgerResult<Vec<String>> {
        let root = PathBuf::from(&self.state.borrow().connections.root_directory);
        let mut entries = match tokio::fs::read_dir(&root).await {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error.into()),
        };
        let Some(registered) = registered_chat_ids else {
            if entries.next_entry().await?.is_some() {
                return Err("Missing chats.json with existing transcript ledgers; restore the registry before starting Garcon".into());
            }
            return Ok(Vec::new());
        };

        let result = async {
            let mut removed = Vec::new();
            let mut steps = EventLoopSteps::new("ledger orphan cleanup");
            let mut candidates = Vec::new();
            while let Some(entry) = entries.next_entry().await? {
                let basename = entry.file_name();
                if let Some(name) = basename.to_str()
                    && is_chat_directory_name(name)
                    && !registered.contains(name)
                {
                    candidates.push(name.to_owned());
                }
                steps.next().await;
            }
            for name in candidates {
                let path = root.join(&name);
                if let Some(kind) = entry_type(&path)? {
                    if kind.is_dir() {
                        self.move_chat_to_trash(&root, &name)?;
                        removed.push(name);
                    } else if kind.is_symlink() {
                        ignore_missing(unlink_non_directory(&path, kind))?;
                        removed.push(name);
                    }
                }
                steps.next().await;
            }
            Ok(removed)
        }
        .await;
        // One blocking sweep also picks up directories left by an interrupted deletion.
        let pending = self.trash_removals.token();
        let sweep = tokio::task::spawn_blocking(move || {
            let _pending = pending;
            sweep_trash(&root.join(TRASH_DIRECTORY));
        });
        if result.is_err() {
            // The caller cannot retain the store when startup fails here.
            let _ = sweep.await;
        }
        result
    }

    pub async fn delete_chat(self: &Rc<Self>, key: &LedgerKey) -> LedgerResult<()> {
        self.delete_chat_unmanaged(key.chat_id())
    }

    pub fn delete_chat_unmanaged(&self, chat_id: &str) -> LedgerResult<()> {
        if self.uses_managed_residency() {
            return Err(
                LedgerError::Ledger("Managed ledger deletion is unavailable".into()).into(),
            );
        }
        self.require_open()?;
        validate_chat_directory_name(chat_id)?;
        let root = PathBuf::from(&self.state.borrow().connections.root_directory);
        if let Some(target) = self.move_chat_to_trash(&root, chat_id)? {
            let pending = self.trash_removals.token();
            tokio::task::spawn_blocking(move || {
                let _pending = pending;
                remove_deleted(&target);
            });
        }
        Ok(())
    }

    pub(crate) async fn wait_for_trash_removals(&self) {
        self.trash_removals.wait().await;
    }

    fn move_chat_to_trash(&self, root: &Path, chat_id: &str) -> LedgerResult<Option<PathBuf>> {
        self.close_chat(chat_id)?;
        {
            let mut state = self.state.borrow_mut();
            state.connections.open_failures.shift_remove(chat_id);
            state.fences.delete(chat_id);
        }
        let trash = root.join(TRASH_DIRECTORY);
        match entry_type(&trash)? {
            Some(kind) if kind.is_dir() => {}
            other => {
                if let Some(kind) = other {
                    ignore_missing(unlink_non_directory(&trash, kind))?;
                }
                private_directory_builder().create(&trash)?;
            }
        }
        let target = trash.join(format!("{chat_id}-{}", uuid::Uuid::new_v4()));
        match fs::rename(root.join(chat_id), &target) {
            Ok(()) => Ok(Some(target)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error.into()),
        }
    }
}

fn sweep_trash(trash: &Path) {
    if let Ok(Some(kind)) = entry_type(trash)
        && kind.is_dir()
        && let Ok(entries) = fs::read_dir(trash)
    {
        for entry in entries.flatten() {
            remove_deleted(&entry.path());
        }
    }
}

fn remove_deleted(path: &Path) {
    let result = entry_type(path).and_then(|kind| match kind {
        Some(kind) if kind.is_dir() => fs::remove_dir_all(path),
        Some(kind) => unlink_non_directory(path, kind),
        None => Ok(()),
    });
    if let Err(error) = ignore_missing(result) {
        LOGGER.warn(&format!(
            "Deleted transcript ledger removal failed; it is retried on the next start: {error}"
        ));
    }
}

#[cfg(test)]
pub(super) fn probe_removal_warning(root: &Path) {
    // The filesystem rejects this component before permissions can affect the outcome.
    remove_deleted(&root.join(format!("synthetic-private-target-{}", "x".repeat(512))));
}

fn entry_type(path: &Path) -> io::Result<Option<fs::FileType>> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => Ok(Some(metadata.file_type())),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn unlink_non_directory(path: &Path, _kind: fs::FileType) -> io::Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::FileTypeExt;
        if _kind.is_symlink_dir() {
            return fs::remove_dir(path);
        }
    }
    fs::remove_file(path)
}

fn ignore_missing(result: io::Result<()>) -> io::Result<()> {
    result.or_else(|error| {
        if error.kind() == io::ErrorKind::NotFound {
            Ok(())
        } else {
            Err(error)
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::TranscriptLedgerStoreOptions;

    #[tokio::test]
    async fn missing_cleanup_root_is_empty_but_an_unreadable_root_is_an_error() {
        let workspace = tempfile::tempdir().unwrap();
        let root = workspace.path().join("ledgers");
        let store = TranscriptLedgerStore::new(
            root.to_str().unwrap(),
            TranscriptLedgerStoreOptions::default(),
        )
        .unwrap();
        fs::remove_dir(&root).unwrap();
        assert!(
            store
                .remove_unregistered_chat_directories(Some(&HashSet::new()))
                .await
                .unwrap()
                .is_empty()
        );

        fs::write(&root, "not a directory").unwrap();
        let expected = fs::read_dir(&root).unwrap_err().kind();
        assert_ne!(expected, io::ErrorKind::NotFound);
        let failure = store
            .remove_unregistered_chat_directories(Some(&HashSet::new()))
            .await
            .unwrap_err();
        assert_eq!(
            failure.downcast_ref::<io::Error>().unwrap().kind(),
            expected
        );
        assert_eq!(fs::read(&root).unwrap(), b"not a directory");
    }

    #[test]
    fn sweeps_regular_trash_entries_as_files_and_directories_as_trees() {
        let root = tempfile::tempdir().unwrap();
        fs::write(root.path().join("file"), "old").unwrap();
        let directory = root.path().join("directory");
        fs::create_dir(&directory).unwrap();
        fs::write(directory.join("ledger.sqlite"), "old").unwrap();
        sweep_trash(root.path());
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 0);
    }

    #[cfg(unix)]
    #[test]
    fn metadata_and_unlink_only_suppress_not_found() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("missing");
        assert!(entry_type(&path).unwrap().is_none());
        ignore_missing(fs::remove_file(&path)).unwrap();

        fs::write(&path, "not a directory").unwrap();
        let invalid = path.join("child");
        let metadata_failure = fs::symlink_metadata(&invalid).unwrap_err();
        assert_ne!(metadata_failure.kind(), io::ErrorKind::NotFound);
        assert_eq!(
            entry_type(&invalid).unwrap_err().kind(),
            metadata_failure.kind()
        );
        let remove_failure = fs::remove_file(&invalid).unwrap_err();
        assert_ne!(remove_failure.kind(), io::ErrorKind::NotFound);
        let expected = remove_failure.kind();
        assert_eq!(
            ignore_missing(Err(remove_failure)).unwrap_err().kind(),
            expected
        );
    }
}
