use std::fs;
use std::io;
use std::path::Path;

use crate::path_boundary::{ProtectedRoots, SecretFileFamily};

pub mod secure_directory;
#[cfg(windows)]
pub mod windows_security;

pub const CREDENTIALS_DIRECTORY: &str = "credentials";
pub const EXECUTOR_CONFIGURATION_FILE: &str = "executors.json";
pub const LISTENER_SECRET_FILE: &str = "executor-secret.json";
pub const PROVIDER_SETTINGS_FILE: &str = "api-providers.json";
pub const NOTIFICATION_SETTINGS_FILE: &str = "notifications.json";

const SECRET_FILES: [SecretFileFamily; 4] = [
    SecretFileFamily {
        name: EXECUTOR_CONFIGURATION_FILE,
    },
    SecretFileFamily {
        name: LISTENER_SECRET_FILE,
    },
    SecretFileFamily {
        name: PROVIDER_SETTINGS_FILE,
    },
    SecretFileFamily {
        name: NOTIFICATION_SETTINGS_FILE,
    },
];

pub fn credentials_root(config_dir: &str) -> String {
    garcon_js::path::native::join(&[config_dir, CREDENTIALS_DIRECTORY])
}

pub fn host_protected_paths(config_dir: &str, workspace_dir: Option<&str>) -> ProtectedRoots {
    ProtectedRoots::new([credentials_root(config_dir)]).with_secret_files(
        std::iter::once(config_dir.to_owned()).chain(workspace_dir.map(str::to_owned)),
        &SECRET_FILES,
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OwnerOnly {
    File,
    Directory,
}

impl OwnerOnly {
    pub fn restrict(self, path: impl AsRef<Path>) -> io::Result<()> {
        #[cfg(unix)]
        {
            fs::set_permissions(path, self.permissions())
        }
        #[cfg(windows)]
        {
            match self {
                Self::File => clear_read_only(path.as_ref()),
                Self::Directory => Ok(()),
            }
        }
        #[cfg(not(any(unix, windows)))]
        {
            let _ = path;
            Ok(())
        }
    }

    pub async fn restrict_async(self, path: impl AsRef<Path>) -> io::Result<()> {
        #[cfg(unix)]
        {
            tokio::fs::set_permissions(path, self.permissions()).await
        }
        #[cfg(windows)]
        {
            match self {
                Self::File => {
                    let path = path.as_ref().to_owned();
                    tokio::task::spawn_blocking(move || clear_read_only(&path)).await?
                }
                Self::Directory => Ok(()),
            }
        }
        #[cfg(not(any(unix, windows)))]
        {
            let _ = path;
            Ok(())
        }
    }

    #[cfg(unix)]
    const fn mode(self) -> u32 {
        match self {
            Self::File => 0o600,
            Self::Directory => 0o700,
        }
    }

    #[cfg(unix)]
    pub fn permissions(self) -> fs::Permissions {
        use std::os::unix::fs::PermissionsExt;
        fs::Permissions::from_mode(self.mode())
    }
}

pub fn repair_read_only(path: impl AsRef<Path>) -> io::Result<()> {
    #[cfg(windows)]
    {
        let (file, metadata) = match attribute_handle(path.as_ref()) {
            Ok(opened) => opened,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error),
        };
        if is_regular_file(&metadata) {
            clear_read_only_on(&file, &metadata)?;
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        Ok(())
    }
}

pub fn is_regular_file(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return false;
        }
    }
    metadata.is_file()
}

#[cfg(windows)]
fn clear_read_only(path: &Path) -> io::Result<()> {
    let (file, metadata) = attribute_handle(path)?;
    if !is_regular_file(&metadata) {
        return Err(io::Error::other("Private file path is not a regular file"));
    }
    clear_read_only_on(&file, &metadata)
}

#[cfg(windows)]
fn attribute_handle(path: &Path) -> io::Result<(fs::File, fs::Metadata)> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES,
        FILE_WRITE_ATTRIBUTES,
    };
    let file = fs::OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES | FILE_WRITE_ATTRIBUTES)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)?;
    let metadata = file.metadata()?;
    Ok((file, metadata))
}

#[cfg(windows)]
#[expect(
    clippy::permissions_set_readonly_false,
    reason = "On Windows this clears only the read-only attribute, as Node's chmod(0o600) does"
)]
fn clear_read_only_on(file: &fs::File, metadata: &fs::Metadata) -> io::Result<()> {
    let mut permissions = metadata.permissions();
    if permissions.readonly() {
        permissions.set_readonly(false);
        file.set_permissions(permissions)?;
    }
    Ok(())
}

pub fn restrict_open_file(file: &fs::File) -> io::Result<()> {
    #[cfg(unix)]
    {
        file.set_permissions(OwnerOnly::File.permissions())
    }
    #[cfg(not(unix))]
    {
        let _ = file;
        Ok(())
    }
}

pub fn directory_builder() -> fs::DirBuilder {
    let builder = fs::DirBuilder::new();
    #[cfg(unix)]
    let builder = {
        use std::os::unix::fs::DirBuilderExt;
        let mut builder = builder;
        builder.mode(OwnerOnly::Directory.mode());
        builder
    };
    builder
}

pub fn async_directory_builder() -> tokio::fs::DirBuilder {
    let builder = tokio::fs::DirBuilder::new();
    #[cfg(unix)]
    let builder = {
        let mut builder = builder;
        builder.mode(OwnerOnly::Directory.mode());
        builder
    };
    builder
}

pub fn file_options() -> fs::OpenOptions {
    let options = fs::OpenOptions::new();
    #[cfg(unix)]
    let options = {
        use std::os::unix::fs::OpenOptionsExt;
        let mut options = options;
        options.mode(OwnerOnly::File.mode());
        options
    };
    options
}

pub fn async_file_options() -> tokio::fs::OpenOptions {
    let options = tokio::fs::OpenOptions::new();
    #[cfg(unix)]
    let options = {
        let mut options = options;
        options.mode(OwnerOnly::File.mode());
        options
    };
    options
}

pub async fn read_regular_file(path: &Path) -> io::Result<Vec<u8>> {
    let path = path.to_owned();
    tokio::task::spawn_blocking(move || Ok(read_regular_file_blocking(&path)?.0)).await?
}

pub(crate) async fn read_regular_file_and_links(path: &Path) -> io::Result<(Vec<u8>, u64)> {
    let path = path.to_owned();
    tokio::task::spawn_blocking(move || {
        let (contents, file) = read_regular_file_blocking(&path)?;
        Ok((contents, link_count(&file)?))
    })
    .await?
}

fn read_regular_file_blocking(path: &Path) -> io::Result<(Vec<u8>, fs::File)> {
    use std::io::Read;
    let mut file = regular_read_options().open(path).map_err(|error| {
        if is_link_refusal(&error) {
            io::Error::other(format!("{} is a link", path.display()))
        } else {
            error
        }
    })?;
    if !is_regular_file(&file.metadata()?) {
        return Err(io::Error::other(format!(
            "{} is not a regular file",
            path.display()
        )));
    }
    let mut contents = Vec::new();
    file.read_to_end(&mut contents)?;
    Ok((contents, file))
}

pub async fn assert_single_link(path: &Path) -> io::Result<()> {
    let path = path.to_owned();
    tokio::task::spawn_blocking(move || {
        if link_count(&regular_read_options().open(&path)?)? == 1 {
            return Ok(());
        }
        Err(io::Error::other(format!(
            "{} has other hard links, which would keep its plaintext credentials. Remove them before starting.",
            path.display()
        )))
    })
    .await?
}

#[cfg(unix)]
fn link_count(file: &fs::File) -> io::Result<u64> {
    use std::os::unix::fs::MetadataExt;
    Ok(file.metadata()?.nlink())
}

#[cfg(windows)]
fn link_count(file: &fs::File) -> io::Result<u64> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
    };
    let mut information = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: The handle is live and the output structure is writable.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut information) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(information.nNumberOfLinks.into())
}

fn regular_read_options() -> fs::OpenOptions {
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT);
    }
    options
}

fn is_link_refusal(error: &io::Error) -> bool {
    #[cfg(unix)]
    {
        error.raw_os_error() == Some(libc::ELOOP)
    }
    #[cfg(not(unix))]
    {
        let _ = error;
        false
    }
}

pub async fn assert_private_file(file_path: impl AsRef<Path>) -> io::Result<()> {
    match tokio::fs::metadata(file_path).await {
        Ok(_details) => {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                if _details.permissions().mode() & 0o077 != 0 {
                    return Err(io::Error::other(
                        "Credential file must be accessible only to its OS account",
                    ));
                }
            }
            Ok(())
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

#[cfg(all(test, unix))]
mod tests;

#[cfg(all(test, windows))]
mod windows_tests;
