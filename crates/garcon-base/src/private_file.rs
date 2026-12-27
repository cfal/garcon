use std::fs;
use std::io;
use std::path::Path;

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
    metadata.is_file() && !is_reparse_point(metadata)
}

pub fn is_directory(metadata: &fs::Metadata) -> bool {
    metadata.is_dir() && !is_reparse_point(metadata)
}

fn is_reparse_point(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    {
        let _ = metadata;
        false
    }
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
