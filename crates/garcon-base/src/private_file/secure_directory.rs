use std::{
    io,
    path::{Path, PathBuf},
    sync::Arc,
};

use crate::sensitive::SensitiveBytes;

#[cfg(unix)]
use unix as platform;
#[cfg(windows)]
use windows as platform;

pub const MAX_PRIVATE_NAME_LENGTH: usize = 128;

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PrivateFileName(String);

impl PrivateFileName {
    pub fn new(name: &str) -> Option<Self> {
        let valid = !name.is_empty()
            && name.len() <= MAX_PRIVATE_NAME_LENGTH
            && !name.starts_with('.')
            && name.bytes().all(|byte| {
                byte.is_ascii_lowercase() || byte.is_ascii_digit() || b"._-".contains(&byte)
            });
        valid.then(|| Self(name.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

pub struct DirectoryScan {
    entries: platform::Entries,
}

pub struct DirectoryBatch {
    pub names: Vec<PrivateFileName>,
    pub rest: Option<DirectoryScan>,
}

impl DirectoryScan {
    pub async fn next_batch(mut self, entry_limit: usize) -> io::Result<DirectoryBatch> {
        run_blocking(move || {
            let mut names = Vec::new();
            for _ in 0..entry_limit.max(1) {
                match self.entries.next() {
                    Some(entry) => names.extend(entry?),
                    None => return Ok(DirectoryBatch { names, rest: None }),
                }
            }
            Ok(DirectoryBatch {
                names,
                rest: Some(self),
            })
        })
        .await
    }
}

pub struct SecureDirectory {
    path: PathBuf,
    handle: Arc<platform::DirectoryHandle>,
}

impl SecureDirectory {
    pub async fn open(base: &Path, segments: &[PrivateFileName]) -> io::Result<Self> {
        let base = base.to_owned();
        let segments = segments.to_vec();
        run_blocking(move || {
            std::fs::create_dir_all(&base)?;
            let handle = platform::open_private_chain(&base, &segments)?;
            let path = segments
                .iter()
                .fold(base, |path, segment| path.join(segment.as_str()));
            Ok(Self {
                path,
                handle: Arc::new(handle),
            })
        })
        .await
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub async fn assert_in_place(&self) -> io::Result<()> {
        let handle = self.handle.clone();
        run_blocking(move || platform::verify_location(&handle)).await
    }

    pub async fn create_new(
        &self,
        name: &PrivateFileName,
        contents: SensitiveBytes,
    ) -> io::Result<()> {
        let (handle, name) = (self.handle.clone(), name.clone());
        run_blocking(move || platform::create_new(&handle, &name, contents.expose())).await
    }

    pub async fn read(&self, name: &PrivateFileName, limit: u64) -> io::Result<SensitiveBytes> {
        let (handle, name) = (self.handle.clone(), name.clone());
        run_blocking(move || platform::read(&handle, &name, limit)).await
    }

    pub async fn remove(&self, names: Vec<PrivateFileName>) -> io::Result<usize> {
        let handle = self.handle.clone();
        run_blocking(move || {
            platform::verify_location(&handle)?;
            let mut removed = 0;
            let mut failure = None;
            for name in &names {
                match platform::remove(&handle, name) {
                    Ok(()) => removed += 1,
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                    Err(error) => {
                        failure.get_or_insert(error);
                    }
                }
            }
            if removed > 0 {
                platform::sync(&handle)?;
            }
            failure.map_or(Ok(removed), Err)
        })
        .await
    }

    pub async fn scan(&self) -> io::Result<DirectoryScan> {
        let handle = self.handle.clone();
        run_blocking(move || {
            Ok(DirectoryScan {
                entries: platform::entries(&handle)?,
            })
        })
        .await
    }
}

async fn run_blocking<T: Send + 'static>(
    work: impl FnOnce() -> io::Result<T> + Send + 'static,
) -> io::Result<T> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(io::Error::other)?
}

fn insecure(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, message)
}

#[cfg(unix)]
mod unix {
    use std::{
        fs::File,
        io::{self, Read, Write},
        os::{
            fd::OwnedFd,
            unix::fs::{MetadataExt, PermissionsExt},
        },
        path::{Path, PathBuf},
    };

    use rustix::fs::{AtFlags, CWD, Mode, OFlags};

    use super::{PrivateFileName, insecure};
    use crate::{
        json_file_store::is_unsupported_directory_sync_error, private_file::link_count,
        sensitive::SensitiveBytes,
    };

    pub(super) struct DirectoryHandle {
        descriptor: OwnedFd,
        base: PathBuf,
        segments: Vec<PrivateFileName>,
    }

    const DIRECTORY_FLAGS: OFlags = OFlags::RDONLY
        .union(OFlags::DIRECTORY)
        .union(OFlags::NOFOLLOW)
        .union(OFlags::CLOEXEC);

    pub(super) fn open_private_chain(
        base: &Path,
        segments: &[PrivateFileName],
    ) -> io::Result<DirectoryHandle> {
        let mut current = open_base(base)?;
        for segment in segments {
            match rustix::fs::mkdirat(&current, segment.as_str(), Mode::RWXU) {
                Ok(()) => restrict_created(&current, segment.as_str())?,
                Err(rustix::io::Errno::EXIST) => {}
                Err(error) => return Err(error.into()),
            }
            let next = open_private(&current, segment)?;
            sync_entries(&current)?;
            current = next;
        }
        Ok(DirectoryHandle {
            descriptor: current,
            base: base.to_owned(),
            segments: segments.to_vec(),
        })
    }

    fn open_base(base: &Path) -> io::Result<OwnedFd> {
        Ok(rustix::fs::openat(
            CWD,
            base,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
        )?)
    }

    fn open_private(parent: &OwnedFd, segment: &PrivateFileName) -> io::Result<OwnedFd> {
        let directory =
            rustix::fs::openat(parent, segment.as_str(), DIRECTORY_FLAGS, Mode::empty())
                .map_err(directory_refusal)?;
        verify_directory(&directory)?;
        Ok(directory)
    }

    fn directory_refusal(error: rustix::io::Errno) -> io::Error {
        match error {
            rustix::io::Errno::LOOP | rustix::io::Errno::NOTDIR => {
                insecure("Private directory must be a real directory")
            }
            error => error.into(),
        }
    }

    pub(super) fn restrict_created(parent: &OwnedFd, name: &str) -> io::Result<()> {
        match rustix::fs::openat(parent, name, DIRECTORY_FLAGS, Mode::empty()) {
            Ok(created) => {
                assert_created_here(&rustix::fs::fstat(&created)?)?;
                Ok(rustix::fs::fchmod(&created, Mode::RWXU)?)
            }
            Err(rustix::io::Errno::ACCESS) => restrict_unreadable(parent, name),
            Err(error) => Err(directory_refusal(error)),
        }
    }

    #[cfg(any(target_os = "linux", target_os = "android"))]
    fn restrict_unreadable(parent: &OwnedFd, name: &str) -> io::Result<()> {
        use std::os::fd::AsRawFd;
        let flags = OFlags::PATH | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let created =
            rustix::fs::openat(parent, name, flags, Mode::empty()).map_err(directory_refusal)?;
        assert_created_here(&rustix::fs::fstat(&created)?)?;
        let opened = format!("/proc/self/fd/{}", created.as_raw_fd());
        Ok(rustix::fs::chmod(opened, Mode::RWXU)?)
    }

    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    fn restrict_unreadable(parent: &OwnedFd, name: &str) -> io::Result<()> {
        let created = rustix::fs::statat(parent, name, AtFlags::SYMLINK_NOFOLLOW)?;
        assert_created_here(&created)?;
        Ok(rustix::fs::chmodat(
            parent,
            name,
            Mode::RWXU,
            AtFlags::SYMLINK_NOFOLLOW,
        )?)
    }

    fn assert_created_here(metadata: &rustix::fs::Stat) -> io::Result<()> {
        if !rustix::fs::FileType::from_raw_mode(metadata.st_mode).is_dir() {
            return Err(insecure("Private directory must be a real directory"));
        }
        if metadata.st_uid != rustix::process::geteuid().as_raw() || metadata.st_mode & 0o077 != 0 {
            return Err(insecure(
                "Private directory was replaced while it was being created",
            ));
        }
        Ok(())
    }

    pub(super) fn verify_location(directory: &DirectoryHandle) -> io::Result<()> {
        let mut current = open_base(&directory.base)?;
        for segment in &directory.segments {
            current = open_private(&current, segment)?;
        }
        let opened = rustix::fs::fstat(&directory.descriptor)?;
        let configured = rustix::fs::fstat(&current)?;
        if (opened.st_dev, opened.st_ino) != (configured.st_dev, configured.st_ino) {
            return Err(insecure(
                "Private directory was replaced after it was opened",
            ));
        }
        Ok(())
    }

    fn verify_directory(directory: &OwnedFd) -> io::Result<()> {
        let metadata = File::from(directory.try_clone()?).metadata()?;
        if !metadata.is_dir() {
            return Err(insecure("Private directory must be a real directory"));
        }
        if metadata.uid() != rustix::process::geteuid().as_raw() {
            return Err(insecure(
                "Private directory must be owned by this OS account",
            ));
        }
        if metadata.permissions().mode() & 0o777 != 0o700 {
            return Err(insecure(
                "Private directory must be accessible only to its OS account",
            ));
        }
        Ok(())
    }

    fn verify_file(file: &File, limit: u64) -> io::Result<u64> {
        let metadata = file.metadata()?;
        if !metadata.is_file() {
            return Err(insecure("Private file must be a regular file"));
        }
        if link_count(file)? != 1 {
            return Err(insecure("Private file must not have additional links"));
        }
        if metadata.uid() != rustix::process::geteuid().as_raw() {
            return Err(insecure("Private file must be owned by this OS account"));
        }
        if metadata.permissions().mode() & 0o077 != 0 {
            return Err(insecure(
                "Private file must be accessible only to its OS account",
            ));
        }
        if metadata.permissions().mode() & 0o400 == 0 {
            return Err(insecure("Private file must be readable by its OS account"));
        }
        if metadata.len() > limit {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Private file exceeds its size limit",
            ));
        }
        Ok(metadata.len())
    }

    pub(super) fn create_new(
        directory: &DirectoryHandle,
        name: &PrivateFileName,
        contents: &[u8],
    ) -> io::Result<()> {
        verify_location(directory)?;
        let fd = rustix::fs::openat(
            &directory.descriptor,
            name.as_str(),
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::RUSR | Mode::WUSR,
        )?;
        let mut file = File::from(fd);
        let written = rustix::fs::fchmod(&file, Mode::RUSR | Mode::WUSR)
            .map_err(io::Error::from)
            .and_then(|()| file.write_all(contents))
            .and_then(|()| file.sync_all())
            .and_then(|()| verify_file(&file, u64::MAX).map(drop));
        drop(file);
        if let Err(error) = written {
            let _ = rustix::fs::unlinkat(&directory.descriptor, name.as_str(), AtFlags::empty());
            return Err(error);
        }
        sync(directory)
    }

    pub(super) fn read(
        directory: &DirectoryHandle,
        name: &PrivateFileName,
        limit: u64,
    ) -> io::Result<SensitiveBytes> {
        verify_location(directory)?;
        let fd = rustix::fs::openat(
            &directory.descriptor,
            name.as_str(),
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK,
            Mode::empty(),
        )
        .map_err(|error| match error {
            rustix::io::Errno::LOOP => insecure("Private file must be a regular file"),
            error => error.into(),
        })?;
        let file = File::from(fd);
        let length = verify_file(&file, limit)?;
        let mut contents = SensitiveBytes::with_capacity(length);
        let read = file
            .take(limit.saturating_add(1))
            .read_to_end(contents.expose_mut())?;
        if u64::try_from(read).map_or(true, |read| read > limit) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Private file exceeds its size limit",
            ));
        }
        Ok(contents)
    }

    pub(super) fn remove(directory: &DirectoryHandle, name: &PrivateFileName) -> io::Result<()> {
        Ok(rustix::fs::unlinkat(
            &directory.descriptor,
            name.as_str(),
            AtFlags::empty(),
        )?)
    }

    pub(super) fn sync(directory: &DirectoryHandle) -> io::Result<()> {
        sync_entries(&directory.descriptor)
    }

    fn sync_entries(directory: &OwnedFd) -> io::Result<()> {
        match rustix::fs::fsync(directory).map_err(io::Error::from) {
            Err(error) if !is_unsupported_directory_sync_error(&error) => Err(error),
            _ => Ok(()),
        }
    }

    pub(super) struct Entries(rustix::fs::Dir);

    impl Iterator for Entries {
        type Item = io::Result<Option<PrivateFileName>>;

        fn next(&mut self) -> Option<Self::Item> {
            let entry = self.0.next()?;
            Some(entry.map_err(io::Error::from).map(|entry| {
                entry
                    .file_name()
                    .to_str()
                    .ok()
                    .and_then(PrivateFileName::new)
            }))
        }
    }

    pub(super) fn entries(directory: &DirectoryHandle) -> io::Result<Entries> {
        verify_location(directory)?;
        Ok(Entries(rustix::fs::Dir::read_from(&directory.descriptor)?))
    }
}

#[cfg(windows)]
mod windows {
    use std::{
        fs::{File, OpenOptions},
        io::{self, Read, Write},
        os::windows::{
            fs::OpenOptionsExt,
            io::{AsRawHandle, FromRawHandle},
        },
        path::{Path, PathBuf},
        ptr::null_mut,
    };

    use windows_sys::Win32::{
        Foundation::{ERROR_ALREADY_EXISTS, GENERIC_WRITE, INVALID_HANDLE_VALUE},
        Security::SECURITY_ATTRIBUTES,
        Storage::FileSystem::{
            CREATE_NEW, CreateDirectoryW, CreateFileW, FILE_ATTRIBUTE_NORMAL,
            FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_LIST_DIRECTORY,
            FILE_READ_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE, READ_CONTROL,
        },
    };

    use super::{PrivateFileName, insecure};
    use crate::{
        file_stat::stat_std_handle,
        private_file::{
            is_regular_file, link_count,
            windows_security::{OwnerOnlyAccess, owner_only_descriptor, verify_owner_only, wide},
        },
        sensitive::SensitiveBytes,
    };

    pub(super) struct DirectoryHandle {
        path: PathBuf,
        chain: Vec<File>,
    }

    pub(super) fn open_private_chain(
        base: &Path,
        segments: &[PrivateFileName],
    ) -> io::Result<DirectoryHandle> {
        let descriptor = owner_only_descriptor(OwnerOnlyAccess::InheritedByChildren)?;
        let mut path = base.to_owned();
        let mut chain = Vec::with_capacity(segments.len());
        for segment in segments {
            path.push(segment.as_str());
            let name = wide(&path);
            let mut attributes = descriptor.attributes();
            // SAFETY: The path is NUL-terminated and the attributes reference a live descriptor.
            if unsafe {
                CreateDirectoryW(name.as_ptr(), &mut attributes as *mut SECURITY_ATTRIBUTES)
            } == 0
            {
                let error = io::Error::last_os_error();
                if error.raw_os_error() != Some(ERROR_ALREADY_EXISTS as i32) {
                    return Err(error);
                }
            }
            let directory = OpenOptions::new()
                .access_mode(READ_CONTROL | FILE_READ_ATTRIBUTES | FILE_LIST_DIRECTORY)
                .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
                .open(&path)?;
            let metadata = directory.metadata()?;
            if !metadata.is_dir() || metadata.is_symlink() || !is_plain_directory(&metadata) {
                return Err(insecure("Private directory must be a real directory"));
            }
            verify_directory(&directory)?;
            chain.push(directory);
        }
        Ok(DirectoryHandle { path, chain })
    }

    fn verify_directory(directory: &File) -> io::Result<()> {
        verify_owner_only(
            directory.as_raw_handle(),
            OwnerOnlyAccess::InheritedByChildren,
        )
        .map_err(|_| insecure("Private directory must be accessible only to its OS account"))
    }

    fn located(directory: &DirectoryHandle) -> io::Result<&Path> {
        directory.chain.iter().try_for_each(verify_directory)?;
        let opened = directory
            .chain
            .last()
            .ok_or_else(|| insecure("Private directory path is empty"))?;
        let configured = OpenOptions::new()
            .access_mode(FILE_READ_ATTRIBUTES)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(&directory.path)?;
        let (opened, configured) = (
            stat_std_handle(opened)?.identity,
            stat_std_handle(&configured)?.identity,
        );
        if (opened.dev, opened.ino) != (configured.dev, configured.ino) {
            return Err(insecure(
                "Private directory was replaced after it was opened",
            ));
        }
        Ok(&directory.path)
    }

    pub(super) fn verify_location(directory: &DirectoryHandle) -> io::Result<()> {
        located(directory).map(drop)
    }

    fn is_plain_directory(metadata: &std::fs::Metadata) -> bool {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0
    }

    fn verify_file(file: &File, limit: u64) -> io::Result<u64> {
        let metadata = file.metadata()?;
        if !is_regular_file(&metadata) {
            return Err(insecure("Private file must be a regular file"));
        }
        if link_count(file)? != 1 {
            return Err(insecure("Private file must not have additional links"));
        }
        verify_owner_only(file.as_raw_handle(), OwnerOnlyAccess::Exclusive)
            .map_err(|_| insecure("Private file must be accessible only to its OS account"))?;
        if metadata.len() > limit {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Private file exceeds its size limit",
            ));
        }
        Ok(metadata.len())
    }

    pub(super) fn create_new(
        directory: &DirectoryHandle,
        name: &PrivateFileName,
        contents: &[u8],
    ) -> io::Result<()> {
        let path = located(directory)?.join(name.as_str());
        let descriptor = owner_only_descriptor(OwnerOnlyAccess::Exclusive)?;
        let mut attributes = descriptor.attributes();
        let wide_path = wide(&path);
        // SAFETY: The path is NUL-terminated and the attributes reference a live descriptor.
        let raw = unsafe {
            CreateFileW(
                wide_path.as_ptr(),
                GENERIC_WRITE | READ_CONTROL | FILE_READ_ATTRIBUTES,
                0,
                &mut attributes as *mut SECURITY_ATTRIBUTES,
                CREATE_NEW,
                FILE_ATTRIBUTE_NORMAL | FILE_FLAG_OPEN_REPARSE_POINT,
                null_mut(),
            )
        };
        if raw == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: CreateFileW returned a new handle owned by this function.
        let mut file = unsafe { File::from_raw_handle(raw) };
        let written = file
            .write_all(contents)
            .and_then(|()| file.sync_all())
            .and_then(|()| verify_file(&file, u64::MAX).map(drop));
        drop(file);
        if let Err(error) = written {
            let _ = std::fs::remove_file(&path);
            return Err(error);
        }
        Ok(())
    }

    pub(super) fn read(
        directory: &DirectoryHandle,
        name: &PrivateFileName,
        limit: u64,
    ) -> io::Result<SensitiveBytes> {
        let file = OpenOptions::new()
            .read(true)
            .access_mode(windows_sys::Win32::Storage::FileSystem::FILE_GENERIC_READ)
            .share_mode(FILE_SHARE_READ)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(located(directory)?.join(name.as_str()))?;
        let length = verify_file(&file, limit)?;
        let mut contents = SensitiveBytes::with_capacity(length);
        let read = file
            .take(limit.saturating_add(1))
            .read_to_end(contents.expose_mut())?;
        if u64::try_from(read).map_or(true, |read| read > limit) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Private file exceeds its size limit",
            ));
        }
        Ok(contents)
    }

    pub(super) fn remove(directory: &DirectoryHandle, name: &PrivateFileName) -> io::Result<()> {
        std::fs::remove_file(located(directory)?.join(name.as_str()))
    }

    pub(super) fn sync(_directory: &DirectoryHandle) -> io::Result<()> {
        Ok(())
    }

    pub(super) struct Entries(std::fs::ReadDir);

    impl Iterator for Entries {
        type Item = io::Result<Option<PrivateFileName>>;

        fn next(&mut self) -> Option<Self::Item> {
            let entry = self.0.next()?;
            Some(entry.map(|entry| entry.file_name().to_str().and_then(PrivateFileName::new)))
        }
    }

    pub(super) fn entries(directory: &DirectoryHandle) -> io::Result<Entries> {
        Ok(Entries(std::fs::read_dir(located(directory)?)?))
    }
}

#[cfg(all(test, unix))]
mod tests;

#[cfg(all(test, windows))]
mod windows_tests;
