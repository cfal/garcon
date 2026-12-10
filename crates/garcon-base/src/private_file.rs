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
        #[cfg(not(unix))]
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
        #[cfg(not(unix))]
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
    fn permissions(self) -> fs::Permissions {
        use std::os::unix::fs::PermissionsExt;
        fs::Permissions::from_mode(self.mode())
    }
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
