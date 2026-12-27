use std::cell::Cell;
use std::error::Error;
use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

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
use crate::private_file::{
    self, OwnerOnly,
    secure_directory::{PrivateFileName, SecureDirectory},
};
use crate::sensitive::SensitiveBytes;
use crate::stored_json::{parse_stored_json, parse_unambiguous_stored_json};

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
    #[error(transparent)]
    Refused(#[from] ReplacementRefusal),
}

#[derive(Debug, thiserror::Error)]
pub enum ReplacementRefusal {
    #[error("{0} changed outside Garcon, so nothing was saved. Restart to reload it.")]
    Superseded(String),
    #[error(
        "The credential directory was moved, replaced or opened to other accounts, so nothing was saved. Restart after checking configuration."
    )]
    CredentialsDisplaced,
    #[error(
        "A credential staged for this change was removed or altered, so nothing was saved. Try again."
    )]
    CredentialsAltered,
    #[error(
        "{0} has other hard links, which would keep its plaintext credentials. Remove them before starting."
    )]
    PlaintextLinked(String),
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

    pub fn refusal(&self) -> Option<&ReplacementRefusal> {
        match self.cause.downcast_ref::<WriteFileError>() {
            Some(WriteFileError::Refused(refusal)) => Some(refusal),
            _ => None,
        }
    }
}

#[derive(Debug)]
pub struct StoredContents(Arc<SensitiveBytes>);

impl StoredContents {
    pub fn of_private_json(value: &(impl Serialize + ?Sized)) -> Result<Self, serde_json::Error> {
        json_payload(value, PRIVATE_JSON)
            .map(|payload| Self(Arc::new(SensitiveBytes::new(payload))))
    }

    pub async fn matches(&self, file_path: &Path) -> bool {
        match private_file::read_regular_file(file_path).await {
            Ok(contents) => self.equals(SensitiveBytes::new(contents)).await,
            Err(_) => false,
        }
    }

    async fn equals(&self, contents: SensitiveBytes) -> bool {
        let committed = self.0.clone();
        tokio::task::spawn_blocking(move || same_json(&contents, &committed))
            .await
            .unwrap_or(false)
    }
}

fn same_json(left: &SensitiveBytes, right: &SensitiveBytes) -> bool {
    if left.expose() == right.expose() {
        return true;
    }
    let parse = |bytes: &SensitiveBytes| {
        garcon_js::json::parse_unambiguous(std::str::from_utf8(bytes.expose()).ok()?).ok()
    };
    parse(left).is_some_and(|left| parse(right).as_ref() == Some(&left))
}

pub struct StagedFile {
    name: PrivateFileName,
    contents: SensitiveBytes,
}

impl StagedFile {
    pub fn new(name: PrivateFileName, contents: SensitiveBytes) -> Self {
        Self { name, contents }
    }

    async fn is_stored_in(&self, directory: &SecureDirectory) -> bool {
        let expected = self.contents.expose();
        directory
            .read(&self.name, expected.len() as u64)
            .await
            .is_ok_and(|stored| stored.expose() == expected)
    }
}

pub struct ReplacementCheck<'a> {
    contents: &'a StoredContents,
    credentials: &'a SecureDirectory,
    staged: Vec<&'a StagedFile>,
    plaintext: bool,
}

impl<'a> ReplacementCheck<'a> {
    pub fn new(
        contents: &'a StoredContents,
        credentials: &'a SecureDirectory,
        staged: Vec<&'a StagedFile>,
    ) -> Self {
        Self {
            contents,
            credentials,
            staged,
            plaintext: false,
        }
    }

    pub fn removing_plaintext(self) -> Self {
        Self {
            plaintext: true,
            ..self
        }
    }

    async fn verify(&self, file_path: &Path) -> Result<(), ReplacementRefusal> {
        if self.credentials.assert_in_place().await.is_err() {
            return Err(ReplacementRefusal::CredentialsDisplaced);
        }
        for staged in &self.staged {
            if !staged.is_stored_in(self.credentials).await {
                return Err(ReplacementRefusal::CredentialsAltered);
            }
        }
        let superseded = || ReplacementRefusal::Superseded(file_name_text(file_path));
        let (contents, links) = private_file::read_regular_file_and_links(file_path)
            .await
            .map_err(|_| superseded())?;
        if !self.contents.equals(SensitiveBytes::new(contents)).await {
            return Err(superseded());
        }
        if self.plaintext && links != 1 {
            return Err(ReplacementRefusal::PlaintextLinked(file_name_text(
                file_path,
            )));
        }
        Ok(())
    }
}

pub trait StoredJsonWriter<T: ?Sized> {
    fn replace_json<'life0, 'life1, 'life2, 'life3, 'life4, 'async_trait>(
        &'life0 self,
        path: &'life1 Path,
        value: &'life2 T,
        check: &'life3 ReplacementCheck<'life4>,
    ) -> LocalBoxFuture<'async_trait, Result<(), AtomicWriteFailure>>
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        'life2: 'async_trait,
        'life3: 'async_trait,
        'life4: 'async_trait,
        Self: 'async_trait;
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

fn decode_lossy(raw: &[u8], subject: &str) -> Result<Opaque, BoxError> {
    Ok(parse_stored_json(&String::from_utf8_lossy(raw), subject)?)
}

fn decode_exact(raw: &[u8], subject: &str) -> Result<Opaque, BoxError> {
    Ok(parse_unambiguous_stored_json(
        std::str::from_utf8(raw)?,
        subject,
    )?)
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
        let read = async |path: &Path| fs::read(path).await;
        self.read_state_file_with(file_path, read, decode_lossy, empty, |value, _| {
            normalize(value)
        })
        .await
    }

    pub async fn read_regular_json_state_file<T>(
        &self,
        file_path: &Path,
        empty: impl FnOnce() -> T,
        normalize: impl FnOnce(Opaque, StoredContents) -> Result<T, BoxError>,
    ) -> Result<T, ReadJsonStateError> {
        let read = async |path: &Path| private_file::read_regular_file(path).await;
        self.read_state_file_with(file_path, read, decode_exact, empty, |value, raw| {
            normalize(
                value,
                StoredContents(Arc::new(SensitiveBytes::new(raw.to_vec()))),
            )
        })
        .await
    }

    async fn read_state_file_with<T>(
        &self,
        file_path: &Path,
        read: impl AsyncFn(&Path) -> io::Result<Vec<u8>>,
        decode: fn(&[u8], &str) -> Result<Opaque, BoxError>,
        empty: impl FnOnce() -> T,
        normalize: impl FnOnce(Opaque, &[u8]) -> Result<T, BoxError>,
    ) -> Result<T, ReadJsonStateError> {
        let raw = match read_state_bytes(file_path, &read, entry_kind).await? {
            StateBytes::Present(raw) => raw,
            StateBytes::Missing(error) => {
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
        };

        let parsed =
            decode(&raw, &file_name_text(file_path)).and_then(|value| normalize(value, &raw));
        let cause = match parsed {
            Ok(state) => return Ok(state),
            Err(cause) => cause,
        };
        let unchanged = match read(file_path).await {
            Ok(current) => current == raw,
            Err(error) => error.kind() == io::ErrorKind::NotFound,
        };
        if !unchanged {
            return Err(io::Error::other(format!(
                "State file {} was replaced while it was read. Restart to load it.",
                file_path.display()
            ))
            .into());
        }
        Err(self.quarantine_state_file(file_path, cause).await)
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
        self.write_json_file(file_path, value, options, Placement::Replace, &|_| {})
            .await
    }

    pub async fn write_private_json_with_progress(
        &self,
        file_path: &Path,
        value: &(impl Serialize + ?Sized),
        progress: &AtomicWriteProgress,
    ) -> Result<(), AtomicWriteFailure> {
        self.write_json_file(
            file_path,
            value,
            PRIVATE_JSON,
            Placement::Replace,
            &|stage| progress.mark(stage),
        )
        .await
        .map_err(AtomicWriteFailure::from_write_error)
    }

    pub async fn create_private_json(
        &self,
        file_path: &Path,
        value: &(impl Serialize + ?Sized),
        admit: impl AsyncFnOnce() -> io::Result<()>,
    ) -> Result<bool, WriteFileError> {
        let payload = json_payload(value, PRIVATE_JSON)?;
        let dir = containing_dir(file_path);
        fs::create_dir_all(dir).await?;
        let temporary_path = self
            .reserve_candidate(file_path, &payload, FileAccess::OwnerOnly, &|_| {})
            .await?;
        let created = place_new(&temporary_path, file_path, async || {
            assert_candidate(&temporary_path, &payload).await?;
            admit().await
        })
        .await;
        let removed = fs::remove_file(&temporary_path).await;
        let created = created?;
        if let Err(error) = removed
            && error.kind() != io::ErrorKind::NotFound
        {
            return Err(error.into());
        }
        if created {
            sync_directory(dir).await?;
        }
        Ok(created)
    }

    async fn write_json_file(
        &self,
        file_path: &Path,
        value: &(impl Serialize + ?Sized),
        options: JsonWriteOptions,
        placement: Placement<'_>,
        mark: &impl Fn(AtomicWriteStage),
    ) -> Result<(), WriteFileError> {
        mark(AtomicWriteStage::Serialize);
        let payload = json_payload(value, options)?;
        self.write_file(file_path, &payload, options.access, placement, mark)
            .await
    }

    pub async fn write_file_atomic(
        &self,
        file_path: &Path,
        payload: &[u8],
        access: FileAccess,
    ) -> Result<(), WriteFileError> {
        self.write_file(file_path, payload, access, Placement::Replace, &|_| {})
            .await
    }

    async fn write_file(
        &self,
        file_path: &Path,
        payload: &[u8],
        access: FileAccess,
        placement: Placement<'_>,
        mark: &impl Fn(AtomicWriteStage),
    ) -> Result<(), WriteFileError> {
        mark(AtomicWriteStage::CandidateSetup);
        fs::create_dir_all(containing_dir(file_path)).await?;
        self.write_existing(file_path, payload, access, placement, mark)
            .await
    }
    pub async fn write_file_atomic_in_existing_directory(
        &self,
        file_path: impl AsRef<Path>,
        payload: &[u8],
        access: FileAccess,
    ) -> Result<(), WriteFileError> {
        self.write_existing(
            file_path.as_ref(),
            payload,
            access,
            Placement::Replace,
            &|_| {},
        )
        .await
    }
    async fn write_existing(
        &self,
        file_path: &Path,
        payload: &[u8],
        access: FileAccess,
        placement: Placement<'_>,
        mark: &impl Fn(AtomicWriteStage),
    ) -> Result<(), WriteFileError> {
        let dir = containing_dir(file_path);
        let base = file_name_text(file_path);
        let temporary_path = self
            .reserve_candidate(file_path, payload, access, mark)
            .await?;
        let result = write_candidate(
            &temporary_path,
            payload,
            file_path,
            dir,
            &base,
            placement,
            mark,
        )
        .await;
        if let Err(error) = &result
            && !matches!(error, WriteFileError::Atomic(atomic) if atomic.renamed)
        {
            mark(AtomicWriteStage::CandidateCleanup);
            let _ = fs::remove_file(&temporary_path).await;
        }
        result
    }

    async fn reserve_candidate(
        &self,
        file_path: &Path,
        payload: &[u8],
        access: FileAccess,
        mark: &impl Fn(AtomicWriteStage),
    ) -> io::Result<PathBuf> {
        let base = file_name_text(file_path);
        for _ in 0..CANDIDATE_ATTEMPTS {
            let temporary_path = file_path.with_file_name(format!(
                ".{base}.{}.{}.tmp",
                std::process::id(),
                (self.uuid)()
            ));
            match write_temporary(&temporary_path, payload, access, mark).await {
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                result => return result.map(|()| temporary_path),
            }
        }
        Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!("Could not reserve a unique temporary file for {base}"),
        ))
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

impl<C: Clock, G: Fn() -> Uuid, T: Serialize + ?Sized> StoredJsonWriter<T> for JsonFileStore<C, G> {
    fn replace_json<'life0, 'life1, 'life2, 'life3, 'life4, 'async_trait>(
        &'life0 self,
        path: &'life1 Path,
        value: &'life2 T,
        check: &'life3 ReplacementCheck<'life4>,
    ) -> LocalBoxFuture<'async_trait, Result<(), AtomicWriteFailure>>
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        'life2: 'async_trait,
        'life3: 'async_trait,
        'life4: 'async_trait,
        Self: 'async_trait,
    {
        Box::pin(async move {
            self.write_json_file(
                path,
                value,
                PRIVATE_JSON,
                Placement::ReplaceStored(check),
                &|_| {},
            )
            .await
            .map_err(AtomicWriteFailure::from_write_error)
        })
    }
}

fn json_payload(
    value: &(impl Serialize + ?Sized),
    options: JsonWriteOptions,
) -> Result<Vec<u8>, serde_json::Error> {
    let mut payload = serde_json::to_vec_pretty(value)?;
    if options.trailing_newline != Some(false) {
        payload.push(b'\n');
    }
    Ok(payload)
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

async fn write_temporary(
    temporary_path: &Path,
    payload: &[u8],
    access: FileAccess,
    mark: &impl Fn(AtomicWriteStage),
) -> io::Result<()> {
    let mut options = match access {
        FileAccess::ProcessDefault => fs::OpenOptions::new(),
        FileAccess::OwnerOnly => private_file::async_file_options(),
    };
    options.write(true).create_new(true);
    let mut file = options.open(temporary_path).await?;
    let written = async {
        #[cfg(unix)]
        if matches!(access, FileAccess::OwnerOnly) {
            use std::os::unix::fs::PermissionsExt;
            file.set_permissions(std::fs::Permissions::from_mode(0o600))
                .await?;
        }
        file.write_all(payload).await?;
        file.flush().await?;
        mark(AtomicWriteStage::CandidateSync);
        file.sync_all().await
    }
    .await;
    if written.is_err() {
        drop(file);
        let _ = fs::remove_file(temporary_path).await;
    }
    written
}

const CANDIDATE_ATTEMPTS: usize = 3;

const STATE_READ_ATTEMPTS: usize = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EntryKind {
    SymbolicLink,
    Other,
}

#[derive(Debug)]
enum StateBytes {
    Present(Vec<u8>),
    Missing(io::Error),
}

async fn entry_kind(path: &Path) -> io::Result<EntryKind> {
    let metadata = fs::symlink_metadata(path).await?;
    Ok(if metadata.file_type().is_symlink() {
        EntryKind::SymbolicLink
    } else {
        EntryKind::Other
    })
}

async fn read_state_bytes(
    file_path: &Path,
    read: impl AsyncFn(&Path) -> io::Result<Vec<u8>>,
    entry: impl AsyncFn(&Path) -> io::Result<EntryKind>,
) -> Result<StateBytes, ReadJsonStateError> {
    for _ in 0..STATE_READ_ATTEMPTS {
        let missing = match read(file_path).await {
            Ok(raw) => return Ok(StateBytes::Present(raw)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => error,
            Err(error) => return Err(error.into()),
        };
        match entry(file_path).await {
            Ok(EntryKind::SymbolicLink) => {
                return Err(io::Error::other(format!(
                    "State file {} is a symbolic link to a missing target. Restore its target before starting.",
                    file_path.display()
                ))
                .into());
            }
            Ok(EntryKind::Other) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Ok(StateBytes::Missing(missing));
            }
            Err(error) => return Err(error.into()),
        }
    }
    Err(io::Error::other(format!(
        "State file {} kept changing while it was read. Restart once it is stable.",
        file_path.display()
    ))
    .into())
}

#[derive(Clone, Copy)]
enum Placement<'a> {
    Replace,
    ReplaceStored(&'a ReplacementCheck<'a>),
}

async fn admit_placement<E: From<io::Error>>(
    file_path: &Path,
    admit: impl AsyncFnOnce(&Path) -> Result<(), E>,
) -> Result<(), E> {
    #[cfg(feature = "test-support")]
    testing::before_rename(file_path).await?;
    admit(file_path).await
}

async fn place_new(
    temporary_path: &Path,
    file_path: &Path,
    admit: impl AsyncFnOnce() -> io::Result<()>,
) -> io::Result<bool> {
    if let Err(error) = admit_placement(file_path, async |_| admit().await).await {
        return match fs::symlink_metadata(file_path).await {
            Ok(_) => Ok(false),
            Err(_) => Err(error),
        };
    }
    match fs::hard_link(temporary_path, file_path).await {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(false),
        Err(error) => Err(error),
    }
}

async fn assert_candidate(temporary_path: &Path, payload: &[u8]) -> io::Result<()> {
    let contents = SensitiveBytes::new(private_file::read_regular_file(temporary_path).await?);
    if contents.expose() != payload {
        return Err(io::Error::other(
            "The staged file was altered before it was published",
        ));
    }
    Ok(())
}

async fn place(
    temporary_path: &Path,
    payload: &[u8],
    file_path: &Path,
    placement: Placement<'_>,
) -> Result<(), WriteFileError> {
    admit_placement(file_path, async |file_path| -> Result<(), WriteFileError> {
        if let Placement::ReplaceStored(check) = placement {
            assert_candidate(temporary_path, payload).await?;
            check.verify(file_path).await?;
        }
        Ok(())
    })
    .await?;
    fs::rename(temporary_path, file_path).await?;
    Ok(())
}

async fn write_candidate(
    temporary_path: &Path,
    payload: &[u8],
    file_path: &Path,
    dir: &Path,
    base: &str,
    placement: Placement<'_>,
    mark: &impl Fn(AtomicWriteStage),
) -> Result<(), WriteFileError> {
    mark(AtomicWriteStage::Rename);
    place(temporary_path, payload, file_path, placement)
        .await
        .map_err(|error| match error {
            WriteFileError::Io(cause) => AtomicJsonWriteError {
                renamed: false,
                message: format!("Atomic write of {base} failed before rename: {cause}"),
                cause,
            }
            .into(),
            error => error,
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
            Self::Refused(_) => ErrorMetadata::named("Error"),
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

    pub async fn change_before_rename(mut gate: RenameGate, change: impl FnOnce()) {
        (&mut gate.entered).await.unwrap();
        change();
        gate.release.send(Ok(())).unwrap();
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
pub(crate) fn is_unsupported_directory_sync_error(error: &io::Error) -> bool {
    matches!(
        error.raw_os_error(),
        Some(libc::EISDIR | libc::EINVAL | libc::EPERM | libc::ENOTSUP)
    )
}

#[cfg(windows)]
pub(crate) fn is_unsupported_directory_sync_error(error: &io::Error) -> bool {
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
