use std::ffi::OsStr;
use std::io;
use std::os::fd::AsRawFd;

use tokio::fs::{File, OpenOptions, read_link};

use super::file_revision::close_file;

pub(super) struct PinnedDirectory {
    handle: File,
    path: String,
}

impl PinnedDirectory {
    pub(super) async fn open(descriptor_paths: &str, directory: &str) -> io::Result<Self> {
        let mut open = OpenOptions::new();
        open.read(true)
            .custom_flags(libc::O_PATH | libc::O_DIRECTORY | libc::O_NOFOLLOW);
        let handle = open.open(directory).await?;
        let path = format!("{descriptor_paths}/{}", handle.as_raw_fd());
        Ok(Self { handle, path })
    }

    pub(super) async fn is_at(&self, directory: &str) -> io::Result<bool> {
        Ok(read_link(&self.path).await?.as_os_str() == OsStr::new(directory))
    }

    pub(super) fn child(&self, name: &str) -> String {
        format!("{}/{name}", self.path)
    }

    pub(super) async fn close(self) -> io::Result<()> {
        close_file(self.handle).await
    }
}
