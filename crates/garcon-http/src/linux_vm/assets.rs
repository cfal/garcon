//! A verified local copy of each release asset, downloaded on first use.
//!
//! Upstream release downloads redirect to a host without CORS, and the guest
//! reads its disk with range requests, so the controller serves the files
//! itself. Each file is checked against its pinned size and SHA-256 before it
//! is renamed into place, so a present file is a verified one.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use futures::future::{LocalBoxFuture, Shared};
use futures::{FutureExt, StreamExt};
use garcon_outbound::provider_http::get_public_file;
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;
use tokio_util::task::TaskTracker;

use super::release::ReleaseAsset;

const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(15 * 60);

type Download = Shared<LocalBoxFuture<'static, Result<PathBuf, Rc<str>>>>;

pub(crate) struct LinuxVmAssets {
    dir: PathBuf,
    downloads: Rc<RefCell<HashMap<&'static str, Download>>>,
    tasks: TaskTracker,
}

impl LinuxVmAssets {
    pub(crate) fn new(dir: PathBuf) -> Self {
        Self {
            dir,
            downloads: Rc::default(),
            tasks: TaskTracker::new(),
        }
    }

    /// Waits for downloads in progress, which outlive the requests that began them.
    pub(crate) async fn close(&self) {
        self.tasks.close();
        self.tasks.wait().await;
    }

    /// Returns the verified file, downloading it once for concurrent callers.
    pub(crate) async fn path(&self, asset: &'static ReleaseAsset) -> Result<PathBuf, Rc<str>> {
        let path = self.dir.join(asset.file);
        if tokio::fs::metadata(&path)
            .await
            .is_ok_and(|metadata| metadata.is_file() && metadata.len() == asset.size)
        {
            return Ok(path);
        }
        let download = self
            .downloads
            .borrow_mut()
            .entry(asset.file)
            .or_insert_with(|| {
                let (dir, downloads) = (self.dir.clone(), Rc::downgrade(&self.downloads));
                // A disconnected caller must not abandon a half-written file.
                let task = self.tasks.spawn_local(async move {
                    let result = download(&dir, asset, &asset.url()).await;
                    if let Some(downloads) = downloads.upgrade() {
                        downloads.borrow_mut().remove(asset.file);
                    }
                    result.map_err(|error| Rc::from(error.as_str()))
                });
                async move {
                    task.await
                        .unwrap_or_else(|_| Err(Rc::from("The Linux VM image download stopped")))
                }
                .boxed_local()
                .shared()
            })
            .clone();
        download.await
    }
}

async fn download(dir: &Path, asset: &ReleaseAsset, url: &str) -> Result<PathBuf, String> {
    tokio::fs::create_dir_all(dir)
        .await
        .map_err(|error| format!("Could not prepare the Linux VM image cache: {error}"))?;
    remove_partial_files(dir, asset.file).await;
    let partial = dir.join(format!("{}.{}.partial", asset.file, uuid::Uuid::new_v4()));
    let result = fetch_verified(asset, url, &partial).await;
    let target = dir.join(asset.file);
    match result {
        Ok(()) => tokio::fs::rename(&partial, &target)
            .await
            .map(|()| target)
            .map_err(|error| format!("Could not store {}: {error}", asset.file)),
        Err(error) => {
            let _ = tokio::fs::remove_file(&partial).await;
            Err(error)
        }
    }
}

/// Removes what an interrupted process left of this file's earlier downloads.
async fn remove_partial_files(dir: &Path, file: &str) {
    let Ok(mut entries) = tokio::fs::read_dir(dir).await else {
        return;
    };
    let prefix = format!("{file}.");
    while let Ok(Some(entry)) = entries.next_entry().await {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with(&prefix) && name.ends_with(".partial") {
            let _ = tokio::fs::remove_file(entry.path()).await;
        }
    }
}

async fn fetch_verified(asset: &ReleaseAsset, url: &str, partial: &Path) -> Result<(), String> {
    let failed =
        |error: &dyn std::fmt::Display| format!("Could not download {}: {error}", asset.file);
    let response = get_public_file(url, DOWNLOAD_TIMEOUT)
        .await
        .map_err(|error| failed(&error))?;
    if !response.status().is_success() {
        return Err(failed(&response.status()));
    }
    let mut file = tokio::fs::File::create(partial)
        .await
        .map_err(|error| failed(&error))?;
    let mut hasher = Sha256::new();
    let mut size = 0u64;
    let mut body = response.bytes_stream();
    while let Some(chunk) = body.next().await {
        let chunk = chunk.map_err(|error| failed(&error))?;
        size += chunk.len() as u64;
        if size > asset.size {
            return Err(failed(&"the file is larger than the release lists"));
        }
        hasher.update(&chunk);
        file.write_all(&chunk)
            .await
            .map_err(|error| failed(&error))?;
    }
    file.sync_all().await.map_err(|error| failed(&error))?;
    let digest: String = hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    if size != asset.size || digest != asset.sha256 {
        return Err(failed(&"the file does not match the pinned release"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn serves_a_present_file_of_the_pinned_size_without_downloading() {
        let dir = tempfile::tempdir().unwrap();
        let asset = super::super::release::release_asset("alpine.erofs").unwrap();
        let file = tokio::fs::File::create(dir.path().join(asset.file))
            .await
            .unwrap();
        file.set_len(asset.size).await.unwrap();
        let assets = LinuxVmAssets::new(dir.path().to_path_buf());
        assert_eq!(
            assets.path(asset).await.unwrap(),
            dir.path().join(asset.file)
        );
    }

    #[tokio::test]
    async fn removes_a_partial_file_that_fails_to_download() {
        let dir = tempfile::tempdir().unwrap();
        let asset = super::super::release::release_asset("alpine.erofs").unwrap();
        let error = download(dir.path(), asset, "http://127.0.0.1:1/alpine.erofs")
            .await
            .unwrap_err();
        assert!(
            error.starts_with("Could not download alpine.erofs"),
            "{error}"
        );
        let mut entries = tokio::fs::read_dir(dir.path()).await.unwrap();
        assert!(entries.next_entry().await.unwrap().is_none());
    }
}
