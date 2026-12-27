use std::io;

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use garcon_base::file_stat;
use garcon_contract::error_codes::ErrorCode;
use garcon_contract::file_contracts::{FileRevision, MAX_FILE_VIEW_BYTES};
use garcon_interface::{domain_error::DomainError, resources::ExecutorResult};
use sha2::{Digest, Sha256};
use tokio::fs::{File, OpenOptions};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use super::errors::is_missing;

pub const FILE_CHANGED_DURING_READ: ErrorCode = ErrorCode::FILE_CHANGED_DURING_READ;
pub const FILE_PATH_MUST_IDENTIFY_FILE: ErrorCode = ErrorCode::FILE_PATH_MUST_IDENTIFY_FILE;
pub const FILE_TOO_LARGE: ErrorCode = ErrorCode::FILE_TOO_LARGE;

fn file_changed_during_read() -> DomainError {
    DomainError::new(
        FILE_CHANGED_DURING_READ,
        "File changed repeatedly while it was being read",
        409,
        true,
    )
}

fn file_path_must_identify_file() -> DomainError {
    DomainError::new(
        FILE_PATH_MUST_IDENTIFY_FILE,
        "File path must identify a file",
        400,
        false,
    )
}

pub(super) fn file_too_large(max_bytes: usize) -> DomainError {
    let limit = garcon_js::number_to_string(max_bytes as f64 / (1024.0 * 1024.0));
    DomainError::new(
        FILE_TOO_LARGE,
        format!("File exceeds the {limit} MB viewer limit"),
        413,
        false,
    )
}

pub use garcon_base::file_stat::FileIdentity as RevisionStat;

pub fn revision_from_stat(stat: RevisionStat) -> FileRevision {
    let source = format!(
        "{}:{}:{}:{}:{}",
        stat.dev, stat.ino, stat.size, stat.mtime_ns, stat.ctime_ns
    );
    format!("v1:{}", URL_SAFE_NO_PAD.encode(Sha256::digest(source)))
}

pub(crate) struct FileStat {
    pub revision: RevisionStat,
    pub is_file: bool,
}

impl From<file_stat::FileStat> for FileStat {
    fn from(stat: file_stat::FileStat) -> Self {
        Self {
            revision: stat.identity,
            is_file: stat.is_file,
        }
    }
}

fn revision_for_file_stat(stat: &FileStat) -> Result<FileRevision, DomainError> {
    if !stat.is_file {
        return Err(file_path_must_identify_file());
    }
    Ok(revision_from_stat(stat.revision))
}

pub async fn get_file_revision(file_path: &str) -> ExecutorResult<FileRevision> {
    Ok(revision_for_file_stat(&stat_path(file_path).await?)?)
}

pub async fn get_file_revision_or_missing(file_path: &str) -> ExecutorResult<Option<FileRevision>> {
    match get_file_revision(file_path).await {
        Ok(revision) => Ok(Some(revision)),
        Err(error) if is_missing(error.as_ref()) => Ok(None),
        Err(error) => Err(error),
    }
}

pub async fn get_file_lock_key(file_path: &str) -> ExecutorResult<String> {
    match stat_path(file_path).await {
        Ok(stat) => {
            revision_for_file_stat(&stat)?;
            Ok(format!("inode:{}:{}", stat.revision.dev, stat.revision.ino))
        }
        Err(error) if is_missing(&error) => Ok(format!("path:{file_path}")),
        Err(error) => Err(error.into()),
    }
}

#[derive(Debug, Clone, Copy)]
pub struct VersionedReadOptions {
    pub max_attempts: usize,
    pub max_bytes: usize,
}

impl Default for VersionedReadOptions {
    fn default() -> Self {
        Self {
            max_attempts: 3,
            max_bytes: MAX_FILE_VIEW_BYTES,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct VersionedFile {
    pub bytes: Vec<u8>,
    pub revision: FileRevision,
}

pub async fn write_versioned_text_file(
    descriptor_paths: Option<&str>,
    file_path: &str,
    content: &str,
) -> ExecutorResult<FileRevision> {
    write_versioned_text(
        open_text_for_write(descriptor_paths, file_path),
        content,
        std::future::ready(Ok(())),
    )
    .await
}

async fn open_text_for_write(descriptor_paths: Option<&str>, file_path: &str) -> io::Result<File> {
    let mut open = OpenOptions::new();
    open.write(true).create(true);
    #[cfg(unix)]
    open.mode(0o666).custom_flags(libc::O_NOFOLLOW);
    #[cfg(windows)]
    open.custom_flags(windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT);
    open_admitted(descriptor_paths, &open, file_path).await
}

async fn open_admitted(
    descriptor_paths: Option<&str>,
    open: &OpenOptions,
    file_path: &str,
) -> io::Result<File> {
    if let Some(descriptor_paths) = descriptor_paths
        && let Some((parent, name)) = parent_and_name(file_path)
    {
        return open_in_parent(descriptor_paths, parent, name, async |path| {
            open.open(path).await
        })
        .await;
    }
    let handle = open.open(file_path).await?;
    if let Err(error) = verify_opened(file_path, &handle).await {
        close_file(handle).await?;
        return Err(error);
    }
    Ok(handle)
}

fn parent_and_name(file_path: &str) -> Option<(&str, &str)> {
    let path = std::path::Path::new(file_path);
    Some((path.parent()?.to_str()?, path.file_name()?.to_str()?))
}

#[cfg(target_os = "linux")]
async fn open_in_parent(
    descriptor_paths: &str,
    parent: &str,
    name: &str,
    open: impl AsyncFnOnce(String) -> io::Result<File>,
) -> io::Result<File> {
    let pinned = super::pinned_directory::PinnedDirectory::open(descriptor_paths, parent).await?;
    let opened = async {
        if !pinned.is_at(parent).await? {
            return Err(path_mismatch());
        }
        open(pinned.child(name)).await
    }
    .await;
    pinned.close().await?;
    opened
}

#[cfg(not(target_os = "linux"))]
async fn open_in_parent(
    _: &str,
    _: &str,
    _: &str,
    _: impl AsyncFnOnce(String) -> io::Result<File>,
) -> io::Result<File> {
    Err(io::ErrorKind::Unsupported.into())
}

fn path_mismatch() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "The opened file does not match the requested path",
    )
}

async fn verify_opened(file_path: &str, handle: &File) -> io::Result<()> {
    let real = garcon_base::path_boundary::realpath(file_path).await?;
    let opened = stat_handle(handle).await?;
    let current = stat_path(file_path).await?;
    if real.to_string_lossy() != file_path
        || opened.revision.dev != current.revision.dev
        || opened.revision.ino != current.revision.ino
    {
        return Err(path_mismatch());
    }
    Ok(())
}

async fn write_versioned_text(
    open: impl Future<Output = io::Result<File>>,
    content: &str,
    after_write: impl Future<Output = io::Result<()>>,
) -> ExecutorResult<FileRevision> {
    let mut handle = open.await?;
    #[cfg(windows)]
    if handle.metadata().await?.is_symlink() {
        return Err(io::Error::from_raw_os_error(1921).into());
    }
    let result: ExecutorResult<_> = async {
        handle.set_len(0).await?;
        handle.write_all(content.as_bytes()).await?;
        handle.flush().await?;
        after_write.await?;
        Ok(revision_for_file_stat(&stat_handle(&handle).await?)?)
    }
    .await;
    let close = close_file(handle).await;
    close.map_err(Into::into).and(result).map_err(|error| {
        DomainError::new(
            ErrorCode::FILE_SAVE_OUTCOME_UNKNOWN,
            "Save could not be confirmed. Reload the file before saving again.",
            503,
            false,
        )
        .with_cause(error)
        .into()
    })
}

pub async fn read_versioned_file(
    descriptor_paths: Option<&str>,
    file_path: &str,
    options: VersionedReadOptions,
) -> ExecutorResult<VersionedFile> {
    read_versioned(
        descriptor_paths,
        file_path,
        options,
        || std::future::ready(Ok(())),
        || std::future::ready(Ok(())),
    )
    .await
}

async fn read_versioned<B, F>(
    descriptor_paths: Option<&str>,
    file_path: &str,
    options: VersionedReadOptions,
    mut before_open: impl FnMut() -> B,
    mut after_read: impl FnMut() -> F,
) -> ExecutorResult<VersionedFile>
where
    B: Future<Output = io::Result<()>>,
    F: Future<Output = io::Result<()>>,
{
    for _ in 0..options.max_attempts {
        let mut open = OpenOptions::new();
        open.read(true);
        #[cfg(unix)]
        open.custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW);
        before_open().await?;
        let mut handle = open_admitted(descriptor_paths, &open, file_path).await?;
        let result: ExecutorResult<_> = async {
            let before_stat = stat_handle(&handle).await?;
            let before = revision_for_file_stat(&before_stat)?;
            if before_stat.revision.size > options.max_bytes as i128 {
                return Err(file_too_large(options.max_bytes).into());
            }
            let bytes = read_content(&mut handle, options.max_bytes).await?;
            after_read().await?;
            let after = revision_for_file_stat(&stat_handle(&handle).await?)?;
            Ok((before == after).then_some(VersionedFile {
                bytes,
                revision: after,
            }))
        }
        .await;
        close_file(handle).await?;
        if let Some(stable) = result? {
            return Ok(stable);
        }
    }
    Err(file_changed_during_read().into())
}

async fn read_content(handle: &mut File, limit: usize) -> ExecutorResult<Vec<u8>> {
    let mut bytes = Vec::new();
    let mut chunk = vec![0; 64 * 1024];
    loop {
        let capacity = chunk.len().min((limit - bytes.len()).saturating_add(1));
        let count = handle.read(&mut chunk[..capacity]).await?;
        if count == 0 {
            return Ok(bytes);
        }
        if count > limit - bytes.len() {
            return Err(file_too_large(limit).into());
        }
        bytes.extend_from_slice(&chunk[..count]);
    }
}

#[cfg(unix)]
pub(crate) async fn stat_path(path: &str) -> io::Result<FileStat> {
    Ok(file_stat::stat_from_metadata(tokio::fs::metadata(path).await?).into())
}

pub(crate) async fn stat_handle(handle: &File) -> io::Result<FileStat> {
    Ok(file_stat::stat_handle(handle).await?.into())
}

#[cfg(unix)]
pub(crate) async fn close_file(file: File) -> io::Result<()> {
    use std::os::fd::IntoRawFd;
    let file = file.into_std().await;
    tokio::task::spawn_blocking(move || {
        let descriptor = file.into_raw_fd();
        // SAFETY: into_raw_fd transfers ownership and this call consumes it.
        unsafe { rustix::io::try_close(descriptor) }.map_err(io::Error::from)
    })
    .await?
}

#[cfg(windows)]
pub(crate) async fn close_file(file: File) -> io::Result<()> {
    use std::os::windows::io::IntoRawHandle;
    use windows_sys::Win32::Foundation::CloseHandle;
    let file = file.into_std().await;
    tokio::task::spawn_blocking(move || {
        let handle = file.into_raw_handle();
        // SAFETY: into_raw_handle transfers ownership and this call consumes it.
        if unsafe { CloseHandle(handle) } == 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    })
    .await?
}

#[cfg(windows)]
pub(crate) async fn stat_path(path: &str) -> io::Result<FileStat> {
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_BACKUP_SEMANTICS, FILE_READ_ATTRIBUTES,
    };
    let handle = OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)
        .await?;
    stat_handle(&handle).await
}

#[cfg(test)]
mod tests {
    use garcon_interface::domain_error::as_domain_error;

    use super::super::directory_creation::descriptor_paths_directory;
    use super::*;

    struct Canonical {
        _temp: tempfile::TempDir,
        root: std::path::PathBuf,
    }

    impl Canonical {
        fn path(&self) -> &std::path::Path {
            &self.root
        }
    }

    async fn tempdir() -> Canonical {
        let temp = tempfile::tempdir().unwrap();
        let root = garcon_base::path_boundary::realpath(temp.path())
            .await
            .unwrap();
        Canonical { _temp: temp, root }
    }

    #[cfg(unix)]
    const CANARY: &str = "synthetic-substitution-canary-b84e";

    #[cfg(unix)]
    async fn substitution_fixture() -> (Canonical, std::path::PathBuf, std::path::PathBuf) {
        let fixture = tempdir().await;
        let public = fixture.path().join("public");
        let secret = fixture.path().join("secret");
        tokio::fs::create_dir(&public).await.unwrap();
        tokio::fs::create_dir(&secret).await.unwrap();
        tokio::fs::write(public.join("file"), "public")
            .await
            .unwrap();
        tokio::fs::write(secret.join("file"), CANARY).await.unwrap();
        (fixture, public, secret)
    }

    #[cfg(unix)]
    async fn substitute(
        public: &std::path::Path,
        secret: &std::path::Path,
        parent: bool,
    ) -> io::Result<()> {
        if parent {
            tokio::fs::rename(public, public.with_extension("moved")).await?;
            tokio::fs::symlink(secret, public).await
        } else {
            tokio::fs::remove_file(public.join("file")).await?;
            tokio::fs::symlink(secret.join("file"), public.join("file")).await
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_path_substituted_after_admission_is_never_read_or_written() {
        for (descriptor_paths, parent) in [None, descriptor_paths_directory()]
            .into_iter()
            .flat_map(|paths| [(paths, true), (paths, false)])
        {
            let (_fixture, public, secret) = substitution_fixture().await;
            let path = public.join("file");
            let path = path.to_str().unwrap();
            let substituted = std::cell::Cell::new(false);
            let error = read_versioned(
                descriptor_paths,
                path,
                VersionedReadOptions::default(),
                || {
                    let first = !substituted.replace(true);
                    let (public, secret) = (public.clone(), secret.clone());
                    async move {
                        if first {
                            substitute(&public, &secret, parent).await?;
                        }
                        Ok(())
                    }
                },
                || std::future::ready(Ok(())),
            )
            .await
            .unwrap_err();
            assert!(!error.to_string().contains(CANARY), "{error}");
            let (_fixture, public, secret) = substitution_fixture().await;
            let path = public.join("file");
            let path = path.to_str().unwrap();
            let written = write_versioned_text(
                async {
                    substitute(&public, &secret, parent).await?;
                    open_text_for_write(descriptor_paths, path).await
                },
                "overwritten",
                std::future::ready(Ok(())),
            )
            .await;
            assert!(written.is_err());
            assert_eq!(
                tokio::fs::read_to_string(secret.join("file"))
                    .await
                    .unwrap(),
                CANARY
            );
        }
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_parent_substituted_while_a_file_opens_is_never_followed_or_created_in() {
        let descriptor_paths = descriptor_paths_directory().unwrap();
        let mut create = OpenOptions::new();
        create.write(true).create(true);
        for name in ["file", "absent"] {
            let (_fixture, public, secret) = substitution_fixture().await;
            let mut handle = open_in_parent(
                descriptor_paths,
                public.to_str().unwrap(),
                name,
                async |path| {
                    substitute(&public, &secret, true).await?;
                    create.open(path).await
                },
            )
            .await
            .unwrap();
            handle.write_all(b"admitted").await.unwrap();
            handle.flush().await.unwrap();
            assert_eq!(
                tokio::fs::read(public.with_extension("moved").join(name))
                    .await
                    .unwrap()[..8],
                *b"admitted"
            );
            assert_eq!(
                tokio::fs::read_to_string(secret.join("file"))
                    .await
                    .unwrap(),
                CANARY
            );
            assert!(!secret.join("absent").exists());
        }
        let (fixture, public, secret) = substitution_fixture().await;
        tokio::fs::create_dir(secret.join("nested")).await.unwrap();
        substitute(&public, &secret, true).await.unwrap();
        let absent = fixture.path().join("public/nested/absent");
        open_text_for_write(descriptor_paths_directory(), absent.to_str().unwrap())
            .await
            .unwrap_err();
        assert!(!secret.join("nested/absent").exists());
    }

    #[tokio::test]
    async fn anchors_a_write_revision_to_the_opened_handle() {
        let root = tempdir().await;
        let target = root.path().join("target.txt");
        let replacement = root.path().join("replacement.txt");
        tokio::fs::write(&replacement, "external\n").await.unwrap();
        let path = target.to_str().unwrap();
        let revision = write_versioned_text(
            open_text_for_write(descriptor_paths_directory(), path),
            "submitted\n",
            async { tokio::fs::rename(&replacement, &target).await },
        )
        .await
        .unwrap();
        assert_eq!(
            tokio::fs::read_to_string(&target).await.unwrap(),
            "external\n"
        );
        assert_ne!(revision, get_file_revision(path).await.unwrap());
    }

    #[tokio::test]
    async fn distinguishes_a_denied_open_from_an_uncertain_post_open_write() {
        use super::super::errors::file_operation_error;

        let fixture = tempdir().await;
        let target = fixture.path().join("target.txt");
        tokio::fs::write(&target, "initial").await.unwrap();
        let error = write_versioned_text(
            std::future::ready(Err(io::Error::from(io::ErrorKind::PermissionDenied))),
            "replacement",
            async { panic!("a rejected open cannot reach the write") },
        )
        .await
        .unwrap_err();
        let denied = file_operation_error(error);
        assert_eq!(
            as_domain_error(denied.as_ref()).unwrap().code,
            ErrorCode::FILE_PERMISSION_DENIED
        );
        assert_eq!(tokio::fs::read_to_string(&target).await.unwrap(), "initial");
        let error = write_versioned_text(
            open_text_for_write(descriptor_paths_directory(), target.to_str().unwrap()),
            "replacement",
            std::future::ready(Err(io::Error::from(io::ErrorKind::StorageFull))),
        )
        .await
        .unwrap_err();
        let unknown = file_operation_error(error);
        assert_eq!(
            as_domain_error(unknown.as_ref()).unwrap().code,
            ErrorCode::FILE_SAVE_OUTCOME_UNKNOWN
        );
    }

    #[tokio::test]
    async fn stable_files_share_the_read_and_metadata_revision() {
        let fixture = tempdir().await;
        let target = fixture.path().join("file");
        let path = target.to_str().unwrap();
        tokio::fs::write(path, b"original").await.unwrap();
        let before = get_file_revision(path).await.unwrap();
        let snapshot = read_versioned_file(
            descriptor_paths_directory(),
            path,
            VersionedReadOptions::default(),
        )
        .await
        .unwrap();
        assert_eq!(snapshot.bytes, b"original");
        assert_eq!(snapshot.revision, before);
        let replacement = fixture.path().join("replacement");
        tokio::fs::write(&replacement, b"replaced").await.unwrap();
        tokio::fs::rename(replacement, target).await.unwrap();
        let path = fixture.path().join("file");
        assert_ne!(
            get_file_revision(path.to_str().unwrap()).await.unwrap(),
            before
        );
    }

    #[tokio::test]
    async fn retries_a_changed_read_until_the_returned_bytes_match_the_revision() {
        let fixture = tempdir().await;
        let target = fixture.path().join("file");
        let path = target.to_str().unwrap();
        tokio::fs::write(path, b"one").await.unwrap();
        let mut attempts = 0;
        let stable = read_versioned(
            descriptor_paths_directory(),
            path,
            VersionedReadOptions::default(),
            || std::future::ready(Ok(())),
            || {
                attempts += 1;
                let attempt = attempts;
                async move {
                    if attempt == 1 {
                        tokio::fs::write(path, b"changed").await?;
                    }
                    Ok(())
                }
            },
        )
        .await
        .unwrap();
        assert_eq!(attempts, 2);
        assert_eq!(stable.bytes, b"changed");
        assert_eq!(stable.revision, get_file_revision(path).await.unwrap());
    }

    #[tokio::test]
    async fn repeated_instability_and_oversized_files_produce_distinct_errors() {
        let fixture = tempdir().await;
        let file = fixture.path().join("file");
        let path = file.to_str().unwrap();
        tokio::fs::write(path, b"one").await.unwrap();
        let mut attempts = 0;
        let error = read_versioned(
            descriptor_paths_directory(),
            path,
            VersionedReadOptions::default(),
            || std::future::ready(Ok(())),
            || {
                attempts += 1;
                let length = attempts + 3;
                async move { tokio::fs::write(path, vec![b'a'; length]).await }
            },
        )
        .await
        .unwrap_err();
        let error = as_domain_error(error.as_ref()).unwrap();
        assert_eq!(attempts, 3);
        assert_eq!(error.code, FILE_CHANGED_DURING_READ);
        assert!(error.retryable);
        let error = read_versioned_file(
            descriptor_paths_directory(),
            path,
            VersionedReadOptions {
                max_bytes: 3,
                ..Default::default()
            },
        )
        .await
        .unwrap_err();
        assert_eq!(
            as_domain_error(error.as_ref()).unwrap().code,
            FILE_TOO_LARGE
        );
    }
}
