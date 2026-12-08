use std::{
    io,
    path::{Path, PathBuf},
};

use tokio::{runtime::Handle, task::spawn_blocking};
use tokio_util::task::{TaskTracker, task_tracker::TaskTrackerToken};

pub struct PrivateTempDir {
    path: PathBuf,
    cleanup: Option<Cleanup>,
}

struct Cleanup {
    path: PathBuf,
    _tracked: Option<TaskTrackerToken>,
}

impl Cleanup {
    fn run(self) -> io::Result<()> {
        match std::fs::remove_dir_all(&self.path) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            result => result,
        }
    }
}

impl PrivateTempDir {
    pub async fn create(prefix: impl Into<String>) -> io::Result<Self> {
        Self::create_in(prefix, std::env::temp_dir(), None).await
    }

    pub async fn create_in(
        prefix: impl Into<String>,
        root: impl Into<PathBuf>,
        tracker: Option<&TaskTracker>,
    ) -> io::Result<Self> {
        let prefix = prefix.into();
        let root = root.into();
        let tracked = tracker.map(TaskTracker::token);
        spawn_blocking(move || {
            let mut builder = tempfile::Builder::new();
            builder.prefix(&prefix);
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                builder.permissions(std::fs::Permissions::from_mode(0o700));
            }
            let path = builder.tempdir_in(root)?.keep();
            Ok(Self {
                path: path.clone(),
                cleanup: Some(Cleanup {
                    path,
                    _tracked: tracked,
                }),
            })
        })
        .await
        .map_err(io::Error::other)?
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub async fn cleanup(mut self) -> io::Result<()> {
        if let Some(cleanup) = self.cleanup.take() {
            spawn_blocking(move || cleanup.run())
                .await
                .map_err(io::Error::other)?
        } else {
            Ok(())
        }
    }
}

impl Drop for PrivateTempDir {
    fn drop(&mut self) {
        if let Some(cleanup) = self.cleanup.take() {
            if let Ok(runtime) = Handle::try_current() {
                runtime.spawn_blocking(move || cleanup.run());
            } else {
                let _ = std::thread::Builder::new().spawn(move || cleanup.run());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn drains_cleanup_after_the_directory_owner_is_cancelled() {
        let parent = tempfile::tempdir().unwrap();
        let tracker = TaskTracker::new();
        let dir = PrivateTempDir::create_in("test-", parent.path(), Some(&tracker))
            .await
            .unwrap();
        let path = dir.path().to_owned();
        tokio::fs::write(path.join("data"), "synthetic contents")
            .await
            .unwrap();
        let owner = tokio::spawn(async move {
            let _dir = dir;
            std::future::pending::<()>().await;
        });
        owner.abort();
        tracker.close();
        tracker.wait().await;
        assert!(!path.exists());
    }
}
