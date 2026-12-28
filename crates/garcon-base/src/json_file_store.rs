use std::cell::Cell;
use std::error::Error;
use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};

use futures::future::LocalBoxFuture;
use garcon_js::clock::{Clock, InvalidTimeValue, SystemClock, to_iso_string};
use garcon_js::json::Opaque;
use serde::Serialize;
use tokio::fs;
use tokio::io::AsyncWriteExt;
use tokio::time::Instant;
use uuid::Uuid;

use crate::errors::{DiagnosticError, ErrorMetadata, INVALID_TIME_VALUE_NAME, io_error_metadata};
use crate::log::{Logger, create_logger};
use crate::private_file::{self, OwnerOnly};
use crate::stored_json::parse_stored_json;

pub const QUARANTINE_INFIX: &str = ".corrupt-";

type BoxError = Box<dyn Error>;

#[derive(Debug, thiserror::Error)]
#[error("{message}")]
pub struct CorruptStateFileError {
    pub file_path: String,
    pub quarantine_path: Option<String>,
    message: String,
    #[source]
    cause: BoxError,
}

impl CorruptStateFileError {
    fn new(file_path: &Path, quarantine_path: Option<PathBuf>, cause: BoxError) -> Self {
        let basename = file_name_text(file_path);
        let message = if quarantine_path.is_some() {
            format!(
                "State file {basename} is corrupt. Restore a valid state file before starting; keep the quarantine."
            )
        } else {
            format!("State file {basename} is corrupt and could not be quarantined.")
        };
        Self {
            file_path: file_path.display().to_string(),
            quarantine_path: quarantine_path.map(|path| path.display().to_string()),
            message,
            cause,
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ReadJsonStateError {
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error(transparent)]
    Corrupt(#[from] CorruptStateFileError),
    #[error(transparent)]
    Clock(#[from] InvalidTimeValue),
}

pub fn as_corrupt_state_file_error<'a>(
    error: &'a (dyn Error + 'static),
) -> Option<&'a CorruptStateFileError> {
    match error.downcast_ref::<ReadJsonStateError>() {
        Some(ReadJsonStateError::Corrupt(corrupt)) => Some(corrupt),
        Some(ReadJsonStateError::Io(_) | ReadJsonStateError::Clock(_)) => None,
        None => error.downcast_ref::<CorruptStateFileError>(),
    }
}

#[derive(Debug, thiserror::Error)]
#[error("{message}")]
pub struct AtomicJsonWriteError {
    pub renamed: bool,
    message: String,
    #[source]
    cause: io::Error,
}

#[derive(Debug, thiserror::Error)]
pub enum WriteFileError {
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error(transparent)]
    Atomic(#[from] AtomicJsonWriteError),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
}

#[derive(Debug, thiserror::Error)]
#[error("{cause}")]
pub struct AtomicWriteFailure {
    pub renamed: bool,
    #[source]
    pub cause: BoxError,
}

impl AtomicWriteFailure {
    pub fn new(renamed: bool, cause: BoxError) -> Self {
        Self { renamed, cause }
    }

    pub fn from_write_error(error: WriteFileError) -> Self {
        Self {
            renamed: matches!(&error, WriteFileError::Atomic(atomic) if atomic.renamed),
            cause: Box::new(error),
        }
    }
}

pub trait AtomicJsonWriter<T: ?Sized> {
    fn write_json<'life0, 'life1, 'life2, 'async_trait>(
        &'life0 self,
        path: &'life1 Path,
        value: &'life2 T,
    ) -> LocalBoxFuture<'async_trait, Result<(), AtomicWriteFailure>>
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        'life2: 'async_trait,
        Self: 'async_trait;
}

pub trait AtomicBytesWriter {
    fn write_bytes<'life0, 'life1, 'life2, 'async_trait>(
        &'life0 self,
        path: &'life1 Path,
        payload: &'life2 [u8],
    ) -> LocalBoxFuture<'async_trait, Result<(), AtomicWriteFailure>>
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        'life2: 'async_trait,
        Self: 'async_trait;
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum FileAccess {
    #[default]
    ProcessDefault,
    OwnerOnly,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct JsonWriteOptions {
    pub access: FileAccess,
    pub trailing_newline: Option<bool>,
}

const PRIVATE_JSON: JsonWriteOptions = JsonWriteOptions {
    access: FileAccess::OwnerOnly,
    trailing_newline: None,
};

#[derive(Clone, Copy)]
enum AtomicWriteStage {
    Serialize,
    CandidateSetup,
    CandidateSync,
    Rename,
    DirectorySync,
    CandidateCleanup,
}

#[derive(Default)]
pub struct AtomicWriteProgress(Cell<Option<(AtomicWriteStage, Instant)>>);

impl AtomicWriteProgress {
    fn mark(&self, stage: AtomicWriteStage) {
        self.0.set(Some((stage, Instant::now())));
    }

    pub fn current(&self) -> Option<(&'static str, Instant)> {
        self.0.get().map(|(stage, since)| {
            let stage = match stage {
                AtomicWriteStage::Serialize => "serialize",
                AtomicWriteStage::CandidateSetup => "candidate_setup",
                AtomicWriteStage::CandidateSync => "candidate_sync",
                AtomicWriteStage::Rename => "rename_wait",
                AtomicWriteStage::DirectorySync => "directory_durability",
                AtomicWriteStage::CandidateCleanup => "candidate_cleanup",
            };
            (stage, since)
        })
    }
}

pub struct JsonFileStore<C = SystemClock, G = fn() -> Uuid> {
    clock: C,
    uuid: G,
}

impl Default for JsonFileStore {
    fn default() -> Self {
        Self::new(SystemClock, Uuid::new_v4)
    }
}

pub fn temporary_file_base(name: &str) -> Option<&str> {
    let mut parts = name
        .strip_prefix('.')?
        .strip_suffix(".tmp")?
        .rsplitn(3, '.');
    let id = Uuid::parse_str(parts.next()?).ok()?;
    let pid = parts.next()?.parse::<u32>().ok()?;
    let base = parts.next()?;
    (temporary_file_name(base, pid, id) == name).then_some(base)
}

fn temporary_file_name(base: &str, pid: u32, id: Uuid) -> String {
    format!(".{base}.{pid}.{id}.tmp")
}

impl<C: Clock, G: Fn() -> Uuid> JsonFileStore<C, G> {
    pub fn new(clock: C, uuid: G) -> Self {
        Self { clock, uuid }
    }

    pub async fn read_json_state_file<T>(
        &self,
        file_path: &Path,
        empty: impl FnOnce() -> T,
        normalize: impl FnOnce(Opaque) -> Result<T, BoxError>,
    ) -> Result<T, ReadJsonStateError> {
        let raw = match fs::read(file_path).await {
            Ok(raw) => raw,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                if let Some(quarantine) = newest_quarantine_path(file_path).await? {
                    return Err(CorruptStateFileError::new(
                        file_path,
                        Some(quarantine),
                        error.into(),
                    )
                    .into());
                }
                return Ok(empty());
            }
            Err(error) => return Err(error.into()),
        };

        let parsed = parse_stored_json(&String::from_utf8_lossy(&raw), &file_name_text(file_path))
            .map_err(BoxError::from)
            .and_then(normalize);
        match parsed {
            Ok(state) => Ok(state),
            Err(cause) => Err(self.quarantine_state_file(file_path, cause).await),
        }
    }

    async fn quarantine_state_file(&self, file_path: &Path, cause: BoxError) -> ReadJsonStateError {
        let logger = create_logger("json-file-store");
        let dir = containing_dir(file_path);
        let timestamp = match to_iso_string(self.clock.now_ms()) {
            Ok(timestamp) => timestamp.replace(['-', ':', '.'], ""),
            Err(error) => return error.into(),
        };
        let uuid = (self.uuid)().simple().to_string();
        let path = with_suffix(
            file_path,
            &format!("{QUARANTINE_INFIX}{timestamp}-{}", &uuid[..8]),
        );
        if let Err(error) = fs::rename(file_path, &path).await {
            if error.kind() == io::ErrorKind::NotFound {
                match newest_quarantine_path(file_path).await {
                    Ok(Some(existing)) => {
                        return CorruptStateFileError::new(file_path, Some(existing), error.into())
                            .into();
                    }
                    Ok(None) => {}
                    Err(lookup) => {
                        logger.error(&format!("State file {} is corrupt and its quarantine could not be located. {lookup}", file_path.display()));
                        return CorruptStateFileError::new(file_path, None, lookup.into()).into();
                    }
                }
            }
            logger.error(&format!(
                "State file {} is corrupt and could not be quarantined. {error}",
                file_path.display()
            ));
            return CorruptStateFileError::new(file_path, None, error.into()).into();
        }
        if let Err(error) = sync_directory(dir).await {
            logger.error(&format!(
                "State file {} was quarantined to {}, but the directory sync failed. {error}",
                file_path.display(),
                path.display()
            ));
            return CorruptStateFileError::new(file_path, Some(path), error.into()).into();
        }
        logger.error(&format!("State file {} is corrupt and was quarantined to {}. Restore a valid state file before starting; keep the quarantine. {cause}", file_path.display(), path.display()));
        CorruptStateFileError::new(file_path, Some(path), cause).into()
    }

    pub async fn write_json_file_atomic(
        &self,
        file_path: &Path,
        value: &(impl Serialize + ?Sized),
        options: JsonWriteOptions,
    ) -> Result<(), WriteFileError> {
        self.write_json_file(file_path, value, options, &|_| {})
            .await
    }

    pub async fn write_private_json_with_progress(
        &self,
        file_path: &Path,
        value: &(impl Serialize + ?Sized),
        progress: &AtomicWriteProgress,
    ) -> Result<(), AtomicWriteFailure> {
        self.write_json_file(file_path, value, PRIVATE_JSON, &|stage| {
            progress.mark(stage)
        })
        .await
        .map_err(AtomicWriteFailure::from_write_error)
    }

    async fn write_json_file(
        &self,
        file_path: &Path,
        value: &(impl Serialize + ?Sized),
        options: JsonWriteOptions,
        mark: &impl Fn(AtomicWriteStage),
    ) -> Result<(), WriteFileError> {
        mark(AtomicWriteStage::Serialize);
        let mut payload = serde_json::to_vec_pretty(value)?;
        if options.trailing_newline != Some(false) {
            payload.push(b'\n');
        }
        self.write_file(file_path, &payload, options.access, mark)
            .await
    }

    pub async fn write_file_atomic(
        &self,
        file_path: &Path,
        payload: &[u8],
        access: FileAccess,
    ) -> Result<(), WriteFileError> {
        self.write_file(file_path, payload, access, &|_| {}).await
    }

    async fn write_file(
        &self,
        file_path: &Path,
        payload: &[u8],
        access: FileAccess,
        mark: &impl Fn(AtomicWriteStage),
    ) -> Result<(), WriteFileError> {
        mark(AtomicWriteStage::CandidateSetup);
        fs::create_dir_all(containing_dir(file_path)).await?;
        self.write_existing(file_path, payload, access, mark).await
    }
    pub async fn write_file_atomic_in_existing_directory(
        &self,
        file_path: impl AsRef<Path>,
        payload: &[u8],
        access: FileAccess,
    ) -> Result<(), WriteFileError> {
        self.write_existing(file_path.as_ref(), payload, access, &|_| {})
            .await
    }
    async fn write_existing(
        &self,
        file_path: &Path,
        payload: &[u8],
        access: FileAccess,
        mark: &impl Fn(AtomicWriteStage),
    ) -> Result<(), WriteFileError> {
        let dir = containing_dir(file_path);
        let base = file_name_text(file_path);
        let temporary_name = temporary_file_name(&base, std::process::id(), (self.uuid)());
        let temporary_path = file_path.with_file_name(&temporary_name);

        let result = write_candidate(
            &temporary_path,
            file_path,
            dir,
            &base,
            payload,
            access,
            mark,
        )
        .await;
        if result.is_err() {
            mark(AtomicWriteStage::CandidateCleanup);
            let _ = fs::remove_file(&temporary_path).await;
        }
        result
    }
}

impl<C: Clock, G: Fn() -> Uuid, T: Serialize + ?Sized> AtomicJsonWriter<T> for JsonFileStore<C, G> {
    fn write_json<'life0, 'life1, 'life2, 'async_trait>(
        &'life0 self,
        path: &'life1 Path,
        value: &'life2 T,
    ) -> LocalBoxFuture<'async_trait, Result<(), AtomicWriteFailure>>
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        'life2: 'async_trait,
        Self: 'async_trait,
    {
        Box::pin(async move {
            self.write_json_file_atomic(path, value, PRIVATE_JSON)
                .await
                .map_err(AtomicWriteFailure::from_write_error)
        })
    }
}

impl<C: Clock, G: Fn() -> Uuid> AtomicBytesWriter for JsonFileStore<C, G> {
    fn write_bytes<'life0, 'life1, 'life2, 'async_trait>(
        &'life0 self,
        path: &'life1 Path,
        payload: &'life2 [u8],
    ) -> LocalBoxFuture<'async_trait, Result<(), AtomicWriteFailure>>
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        'life2: 'async_trait,
        Self: 'async_trait,
    {
        Box::pin(async move {
            self.write_file_atomic(path, payload, FileAccess::OwnerOnly)
                .await
                .map_err(AtomicWriteFailure::from_write_error)
        })
    }
}

pub async fn repair_private_permissions(
    path: impl AsRef<Path>,
    logger: &dyn Logger,
    prefix: &str,
    description: &str,
) {
    if let Err(error) = OwnerOnly::File.restrict_async(path).await {
        logger.warn(&format!(
            "{prefix}: failed to repair {description} permissions: {error}"
        ));
    }
}

async fn newest_quarantine_path(file_path: &Path) -> io::Result<Option<PathBuf>> {
    let dir = containing_dir(file_path);
    let mut prefix = file_path.file_name().unwrap_or_default().to_os_string();
    prefix.push(QUARANTINE_INFIX);
    let prefix = prefix.as_encoded_bytes();
    let mut entries = match fs::read_dir(dir).await {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let mut newest = None;
    while let Some(entry) = entries.next_entry().await? {
        let name = entry.file_name();
        if name.as_encoded_bytes().starts_with(prefix)
            && newest.as_ref().is_none_or(|prev| prev < &name)
        {
            newest = Some(name);
        }
    }
    Ok(newest.map(|entry| file_path.with_file_name(entry)))
}

pub fn containing_dir(file_path: &Path) -> &Path {
    file_path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
}

pub fn file_name_text(file_path: &Path) -> String {
    file_path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn with_suffix(file_path: &Path, suffix: &str) -> PathBuf {
    let mut path = OsString::from(file_path.as_os_str());
    path.push(suffix);
    PathBuf::from(path)
}

async fn write_candidate(
    temporary_path: &Path,
    file_path: &Path,
    dir: &Path,
    base: &str,
    payload: &[u8],
    access: FileAccess,
    mark: &impl Fn(AtomicWriteStage),
) -> Result<(), WriteFileError> {
    let mut options = match access {
        FileAccess::ProcessDefault => fs::OpenOptions::new(),
        FileAccess::OwnerOnly => private_file::async_file_options(),
    };
    options.write(true).create(true).truncate(true);
    let mut file = options.open(temporary_path).await?;
    file.write_all(payload).await?;
    file.flush().await?;
    mark(AtomicWriteStage::CandidateSync);
    file.sync_all().await?;
    drop(file);

    mark(AtomicWriteStage::Rename);
    async {
        #[cfg(feature = "test-support")]
        testing::before_rename(file_path).await?;
        fs::rename(temporary_path, file_path).await
    }
    .await
    .map_err(|cause| AtomicJsonWriteError {
        renamed: false,
        message: format!("Atomic write of {base} failed before rename: {cause}"),
        cause,
    })?;
    #[cfg(all(unix, feature = "test-support"))]
    crate::process_test_gate::hold_at(file_path, "after-rename");
    mark(AtomicWriteStage::DirectorySync);
    sync_directory(dir).await.map_err(|cause| AtomicJsonWriteError {
        renamed: true,
        message: format!("Atomic write of {base} renamed the candidate but could not confirm directory durability: {cause}"),
        cause,
    })?;
    Ok(())
}

pub fn sync_directory_blocking(dir: impl AsRef<Path>) -> io::Result<()> {
    match std::fs::File::open(dir).and_then(|file| file.sync_all()) {
        Err(error) if is_unsupported_directory_sync_error(&error) => Ok(()),
        result => result,
    }
}

pub async fn sync_directory(dir: impl AsRef<Path>) -> io::Result<()> {
    let result = async {
        #[cfg(feature = "test-support")]
        testing::check_directory_sync(dir.as_ref())?;
        let directory = fs::File::open(dir).await?;
        directory.sync_all().await
    }
    .await;
    match result {
        Err(error) if is_unsupported_directory_sync_error(&error) => Ok(()),
        result => result,
    }
}

impl DiagnosticError for CorruptStateFileError {
    fn diagnostic_metadata(&self) -> ErrorMetadata<'_> {
        ErrorMetadata::named("CorruptStateFileError")
    }
}

impl DiagnosticError for AtomicJsonWriteError {
    fn diagnostic_metadata(&self) -> ErrorMetadata<'_> {
        ErrorMetadata::named("AtomicJsonWriteError")
    }
}

impl DiagnosticError for ReadJsonStateError {
    fn diagnostic_metadata(&self) -> ErrorMetadata<'_> {
        match self {
            Self::Io(error) => io_error_metadata(error),
            Self::Corrupt(error) => error.diagnostic_metadata(),
            Self::Clock(_) => ErrorMetadata::named(INVALID_TIME_VALUE_NAME),
        }
    }
}

impl DiagnosticError for WriteFileError {
    fn diagnostic_metadata(&self) -> ErrorMetadata<'_> {
        match self {
            Self::Io(error) => io_error_metadata(error),
            Self::Atomic(error) => error.diagnostic_metadata(),
            Self::Json(_) => ErrorMetadata::named("TypeError"),
        }
    }
}

#[cfg(test)]
mod tests;

#[cfg(feature = "test-support")]
pub mod testing {
    use std::{
        cell::{Cell, RefCell},
        collections::{HashMap, HashSet},
        io,
        path::{Path, PathBuf},
    };

    use tokio::sync::oneshot;

    use crate::subscription::Subscription;

    thread_local! {
        static NEXT_FAILED_SYNCS: RefCell<HashSet<PathBuf>> = RefCell::default();
        static FAILED_SYNCS: RefCell<HashSet<PathBuf>> = RefCell::default();
        static RENAME_GATES: RefCell<HashMap<PathBuf, PendingRename>> = RefCell::default();
        static RENAME_GATE_ID: Cell<u64> = const { Cell::new(0) };
    }

    struct PendingRename {
        id: u64,
        skip: usize,
        entered: oneshot::Sender<()>,
        released: oneshot::Receiver<io::Result<()>>,
    }

    pub struct RenameGate {
        pub entered: oneshot::Receiver<()>,
        pub release: oneshot::Sender<io::Result<()>>,
        _scope: Subscription,
    }

    pub fn hold_rename(file: &Path, skip: usize) -> RenameGate {
        let (entered, reached) = oneshot::channel();
        let (release, released) = oneshot::channel();
        let path = file.to_owned();
        let id = RENAME_GATE_ID.with(|id| id.replace(id.get() + 1));
        RENAME_GATES.with_borrow_mut(|gates| {
            assert!(!gates.contains_key(&path), "rename is already held");
            gates.insert(
                path.clone(),
                PendingRename {
                    id,
                    skip,
                    entered,
                    released,
                },
            );
        });
        RenameGate {
            entered: reached,
            release,
            _scope: Subscription::new(move || {
                RENAME_GATES.with_borrow_mut(|gates| {
                    if gates.get(&path).is_some_and(|gate| gate.id == id) {
                        gates.remove(&path);
                    }
                });
            }),
        }
    }

    pub(super) async fn before_rename(file: &Path) -> io::Result<()> {
        #[cfg(unix)]
        crate::process_test_gate::hold_at(file, "before-rename");
        let gate = RENAME_GATES.with_borrow_mut(|gates| {
            let gate = gates.get_mut(file)?;
            if gate.skip != 0 {
                gate.skip -= 1;
                return None;
            }
            gates.remove(file)
        });
        if let Some(gate) = gate {
            let _ = gate.entered.send(());
            return gate
                .released
                .await
                .unwrap_or_else(|_| Err(io::Error::other("Synthetic rename was not released")));
        }
        Ok(())
    }

    pub fn fail_next_directory_sync(directory: &Path) -> Subscription {
        let path = directory.to_owned();
        assert!(NEXT_FAILED_SYNCS.with_borrow_mut(|paths| paths.insert(path.clone())));
        Subscription::new(move || {
            NEXT_FAILED_SYNCS.with_borrow_mut(|paths| paths.remove(&path));
        })
    }

    pub fn fail_directory_sync(directory: &Path) -> Subscription {
        let path = directory.to_owned();
        assert!(FAILED_SYNCS.with_borrow_mut(|paths| paths.insert(path.clone())));
        Subscription::new(move || {
            FAILED_SYNCS.with_borrow_mut(|paths| paths.remove(&path));
        })
    }

    pub(super) fn check_directory_sync(directory: &Path) -> io::Result<()> {
        if NEXT_FAILED_SYNCS.with_borrow_mut(|paths| paths.remove(directory))
            || FAILED_SYNCS.with_borrow(|paths| paths.contains(directory))
        {
            Err(io::Error::other("Injected directory sync failure"))
        } else {
            Ok(())
        }
    }
}

#[cfg(unix)]
fn is_unsupported_directory_sync_error(error: &io::Error) -> bool {
    matches!(
        error.raw_os_error(),
        Some(libc::EISDIR | libc::EINVAL | libc::EPERM | libc::ENOTSUP)
    )
}

#[cfg(windows)]
fn is_unsupported_directory_sync_error(error: &io::Error) -> bool {
    const ERROR_INVALID_FUNCTION: i32 = 1;
    const ERROR_ACCESS_DENIED: i32 = 5;
    const ERROR_NOT_SUPPORTED: i32 = 50;
    const ERROR_INVALID_PARAMETER: i32 = 87;
    const ERROR_DIRECTORY: i32 = 267;
    matches!(
        error.raw_os_error(),
        Some(
            ERROR_INVALID_FUNCTION
                | ERROR_ACCESS_DENIED
                | ERROR_NOT_SUPPORTED
                | ERROR_INVALID_PARAMETER
                | ERROR_DIRECTORY
        ),
    )
}
