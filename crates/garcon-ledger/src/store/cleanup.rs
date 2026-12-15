use std::{
    collections::HashSet,
    error::Error,
    fs, io,
    path::{Path, PathBuf},
    rc::Rc,
};

use garcon_base::{
    event_loop::EventLoopSteps,
    log::Logger,
    panic_containment::test_fault::{self, Reached},
    private_file,
};

use crate::{
    directories::is_chat_directory_name, errors::LedgerCodecError, fault_points,
    sqlite_operations::LedgerResult,
};

use super::{
    LOGGER, LedgerKey, TranscriptLedgerStore,
    residency::{CheckoutReason, checkout::CheckoutTakeFailure},
    validate_chat_directory_name,
};

const TRASH_DIRECTORY: &str = ".trash";

#[derive(Debug, thiserror::Error)]
enum PhysicalRetirementFailure {
    #[error("Ledger writer close failed: {0}")]
    Close(#[source] Box<dyn Error>),
    #[error("Ledger trash rename failed: {0}")]
    Rename(#[source] Box<dyn Error>),
}

#[derive(Debug)]
pub enum StartupCleanupError {
    MissingRegistry,
    UnretiredPath,
    InvalidChatId(LedgerCodecError),
    Io(io::Error),
    Lost(tokio::task::JoinError),
}

impl std::fmt::Display for StartupCleanupError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::MissingRegistry => formatter.write_str("Missing chats.json with existing transcript ledgers; restore the registry before starting Garcon"),
            Self::UnretiredPath => formatter.write_str("Startup delete replay found an unretired ledger path"),
            Self::InvalidChatId(error) => error.fmt(formatter),
            Self::Io(error) => error.fmt(formatter),
            Self::Lost(error) => error.fmt(formatter),
        }
    }
}

impl From<io::Error> for StartupCleanupError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

impl From<StartupCleanupError> for Box<dyn Error> {
    fn from(error: StartupCleanupError) -> Self {
        match error {
            StartupCleanupError::MissingRegistry | StartupCleanupError::UnretiredPath => {
                error.to_string().into()
            }
            StartupCleanupError::InvalidChatId(error) => error.into(),
            StartupCleanupError::Io(error) => error.into(),
            StartupCleanupError::Lost(error) => error.into(),
        }
    }
}

impl TranscriptLedgerStore {
    pub async fn remove_unregistered_chat_directories(
        &self,
        registered_chat_ids: Option<&HashSet<String>>,
    ) -> Result<Vec<String>, StartupCleanupError> {
        let root = PathBuf::from(&self.state.borrow().connections.root_directory);
        let mut entries = match tokio::fs::read_dir(&root).await {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error.into()),
        };
        let Some(registered) = registered_chat_ids else {
            if entries.next_entry().await?.is_some() {
                return Err(StartupCleanupError::MissingRegistry);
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
                let pending = self.trash_removals.token();
                let (root, chat) = (root.clone(), name.clone());
                if tokio::task::spawn_blocking(move || {
                    let _pending = pending;
                    move_orphan_to_trash(&root, &chat)
                })
                .await
                .map_err(StartupCleanupError::Lost)??
                {
                    removed.push(name);
                }
                steps.next().await;
            }
            Ok(removed)
        }
        .await;
        let pending = self.trash_removals.token();
        let sweep = tokio::task::spawn_blocking(move || {
            let _pending = pending;
            sweep_trash(&root.join(TRASH_DIRECTORY));
        });
        let _ = sweep.await;
        result
    }

    pub async fn delete_chat(self: &Rc<Self>, key: &LedgerKey) -> LedgerResult<()> {
        let opener = self.opener();
        let chat = key.chat_id().to_owned();
        validate_chat_directory_name(&chat)?;
        self.release_legacy_upgrade(&chat).await;
        let root = PathBuf::from(&self.state.borrow().connections.root_directory);
        let ticket = self.begin_checkout(key, CheckoutReason::Delete)?;
        let (store, key) = (self.clone(), key.clone());
        self.lifecycle_tasks()
            .spawn_local(async move {
                let _passive = store.retire_passive_checkpoints(&chat).await;
                let _readers = store.retire_activity_readers(&chat).await;
                let (ticket, entry) = store
                    .take_reserved_writer_classified(ticket)
                    .await
                    .map_err(|failure| -> Box<dyn Error> {
                        match failure {
                            CheckoutTakeFailure::Custody(error) => {
                                PhysicalRetirementFailure::Close(error.into()).into()
                            }
                            CheckoutTakeFailure::Other(error) => error.into(),
                        }
                    })?;
                store
                    .close_taken_writer(
                        &opener,
                        key,
                        &ticket,
                        entry,
                        crate::connection_setup::CloseStaging::Preserve,
                    )
                    .await
                    .map_err(PhysicalRetirementFailure::Close)?;
                store.staging.abandon(&chat);
                let result = async {
                    let inline =
                        test_fault::reach_blocking_with(fault_points::TRASH_RENAME_INLINE, || {
                            root.join(&chat)
                        }) == Reached::Fail;
                    let rename = move || rename_chat_to_trash(&root, &chat);
                    let renamed = if inline {
                        rename()
                    } else {
                        tokio::task::spawn_blocking(rename).await?
                    };
                    if let Some(target) = renamed? {
                        store.remove_trash_in_background(target);
                    }
                    Ok(())
                }
                .await;
                store.finish_delete(
                    ticket,
                    result.map_err(|error| PhysicalRetirementFailure::Rename(error).into()),
                )
            })
            .await?
    }

    pub async fn confirm_startup_delete_absent(
        &self,
        chat_id: &str,
    ) -> Result<(), StartupCleanupError> {
        validate_chat_directory_name(chat_id).map_err(StartupCleanupError::InvalidChatId)?;
        let path = Path::new(&self.state.borrow().connections.root_directory).join(chat_id);
        match tokio::fs::symlink_metadata(path).await {
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error.into()),
            Ok(_) => Err(StartupCleanupError::UnretiredPath),
        }
    }

    pub(crate) async fn wait_for_trash_removals(&self) {
        self.trash_removals.wait().await;
    }

    pub(crate) async fn remove_empty_trash_after_shutdown(&self) {
        let trash =
            Path::new(&self.state.borrow().connections.root_directory).join(TRASH_DIRECTORY);
        let _ = tokio::task::spawn_blocking(move || remove_empty_trash(&trash)).await;
    }

    fn remove_trash_in_background(&self, target: PathBuf) {
        let pending = self.trash_removals.token();
        tokio::task::spawn_blocking(move || {
            let _pending = pending;
            remove_deleted(&target);
        });
    }
}

fn move_orphan_to_trash(root: &Path, chat_id: &str) -> io::Result<bool> {
    let path = root.join(chat_id);
    let Some(kind) = entry_type(&path)? else {
        return Ok(false);
    };
    if kind.is_dir() {
        return Ok(rename_chat_to_trash(root, chat_id)?.is_some());
    } else if kind.is_symlink() {
        ignore_missing(unlink_non_directory(&path, kind))?;
    } else {
        return Ok(false);
    }
    Ok(true)
}

fn rename_chat_to_trash(root: &Path, chat_id: &str) -> io::Result<Option<PathBuf>> {
    let trash = root.join(TRASH_DIRECTORY);
    match entry_type(&trash)? {
        Some(kind) if kind.is_dir() => {}
        other => {
            if let Some(kind) = other {
                ignore_missing(unlink_non_directory(&trash, kind))?;
            }
            match private_file::directory_builder().create(&trash) {
                Err(error)
                    if error.kind() == io::ErrorKind::AlreadyExists
                        && entry_type(&trash)?.is_some_and(|kind| kind.is_dir()) => {}
                result => result?,
            }
        }
    }
    let target = trash.join(format!("{chat_id}-{}", uuid::Uuid::new_v4()));
    let source = root.join(chat_id);
    #[cfg(feature = "test-support")]
    let operation =
        crate::storage_gate::enter_io(crate::storage_gate::IoKind::TrashRename, &source);
    let renamed = fs::rename(&source, &target);
    #[cfg(feature = "test-support")]
    operation.finish(renamed.is_ok());
    match renamed {
        Ok(()) => Ok(Some(target)),
        Err(error) if error.kind() == io::ErrorKind::NotFound && entry_type(&source)?.is_none() => {
            Ok(None)
        }
        Err(error) => Err(error),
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
        remove_empty_trash(trash);
    }
}

fn remove_empty_trash(trash: &Path) {
    if let Err(error) = ignore_missing(fs::remove_dir(trash))
        && !matches!(
            error.kind(),
            io::ErrorKind::DirectoryNotEmpty | io::ErrorKind::NotADirectory
        )
    {
        LOGGER.warn(&format!("Could not remove empty ledger trash: {error}"));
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
    use crate::store::{LedgerAdmissionError, LedgerKeyError, TranscriptLedgerStoreOptions};

    #[tokio::test]
    async fn startup_delete_proves_only_exact_path_absence_without_a_ledger_key() {
        let root = tempfile::tempdir().unwrap();
        let transcript_root = root.path().join("ledgers");
        let store = TranscriptLedgerStore::new_managed(
            transcript_root.to_str().unwrap(),
            TranscriptLedgerStoreOptions::default(),
        )
        .unwrap();
        assert!(matches!(
            store.confirm_startup_delete_absent("../other").await,
            Err(StartupCleanupError::InvalidChatId(_))
        ));
        let chat = "startup-orphan";
        store.confirm_startup_delete_absent(chat).await.unwrap();
        assert!(!transcript_root.join(chat).exists());
        assert!(matches!(
            store.capture_chat_key(chat),
            Err(LedgerKeyError::Admission(LedgerAdmissionError::UnknownChat))
        ));

        let path = transcript_root.join(chat);
        fs::write(&path, b"synthetic conflicting entry").unwrap();
        assert!(matches!(
            store.confirm_startup_delete_absent(chat).await,
            Err(StartupCleanupError::UnretiredPath)
        ));
        fs::remove_file(&path).unwrap();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(root.path().join("missing"), &path).unwrap();
            assert!(matches!(
                store.confirm_startup_delete_absent(chat).await,
                Err(StartupCleanupError::UnretiredPath)
            ));
            fs::remove_file(&path).unwrap();
            fs::remove_dir(&transcript_root).unwrap();
            fs::write(&transcript_root, b"not a directory").unwrap();
            let error = store.confirm_startup_delete_absent(chat).await.unwrap_err();
            assert!(matches!(error, StartupCleanupError::Io(_)));
        }
        assert!(matches!(
            store.capture_chat_key(chat),
            Err(LedgerKeyError::Admission(LedgerAdmissionError::UnknownChat))
        ));
    }

    #[tokio::test]
    async fn missing_cleanup_root_is_empty_but_an_unreadable_root_is_an_error() {
        let workspace = tempfile::tempdir().unwrap();
        let root = workspace.path().join("ledgers");
        let store = TranscriptLedgerStore::new_managed(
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
        assert!(matches!(&failure, StartupCleanupError::Io(error) if error.kind() == expected));
        let erased: Box<dyn Error> = failure.into();
        assert_eq!(erased.downcast_ref::<io::Error>().unwrap().kind(), expected);
        assert_eq!(fs::read(&root).unwrap(), b"not a directory");
    }

    #[test]
    fn sweeps_regular_trash_entries_as_files_and_directories_as_trees() {
        let root = tempfile::tempdir().unwrap();
        fs::write(root.path().join("file"), "old").unwrap();
        let directory = root.path().join("directory");
        fs::create_dir(&directory).unwrap();
        fs::write(directory.join("ledger-v4.sqlite"), "old").unwrap();
        sweep_trash(root.path());
        assert!(!root.path().exists());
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
