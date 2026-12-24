use std::cell::RefCell;
use std::collections::HashMap;
use std::io::{self, Read};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::SystemTime;

use bytes::Bytes;

use crate::compression::Encoding;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FileVersion {
    pub path: PathBuf,
    pub len: u64,
    pub modified: Option<SystemTime>,
}

impl FileVersion {
    pub(crate) fn of(path: PathBuf, metadata: &std::fs::Metadata) -> Self {
        Self {
            path,
            len: metadata.len(),
            modified: metadata.modified().ok(),
        }
    }
}

struct Entry {
    version: FileVersion,
    contents: Bytes,
    encodings: Vec<(Encoding, Bytes)>,
    last_used: u64,
}

impl Entry {
    fn encoded(&self, encoding: Encoding) -> Option<&Bytes> {
        self.encodings
            .iter()
            .find(|(cached, _)| *cached == encoding)
            .map(|(_, body)| body)
    }

    fn size(&self) -> usize {
        self.contents.len()
            + self
                .encodings
                .iter()
                .map(|(_, body)| body.len())
                .sum::<usize>()
    }
}

#[derive(Default)]
struct Entries {
    by_path: HashMap<PathBuf, Entry>,
    used: usize,
    clock: u64,
}

impl Entries {
    fn tick(&mut self) -> u64 {
        self.clock += 1;
        self.clock
    }

    fn current(&mut self, version: &FileVersion) -> Option<&mut Entry> {
        let now = self.tick();
        let entry = self
            .by_path
            .get_mut(&version.path)
            .filter(|entry| entry.version == *version)?;
        entry.last_used = now;
        Some(entry)
    }

    fn make_room(&mut self, needed: usize, budget: usize, keep: &PathBuf) -> bool {
        while self.used + needed > budget {
            let Some(oldest) = self
                .by_path
                .iter()
                .filter(|(path, _)| *path != keep)
                .min_by_key(|(_, entry)| entry.last_used)
                .map(|(path, _)| path.clone())
            else {
                return false;
            };
            if let Some(evicted) = self.by_path.remove(&oldest) {
                self.used -= evicted.size();
            }
        }
        true
    }
}

pub(crate) struct AssetCache {
    entries: RefCell<Entries>,
    budget: usize,
}

pub(crate) const ASSET_CACHE_BUDGET: usize = 128 * 1024 * 1024;

pub struct CachedAsset {
    pub(crate) cache: Rc<AssetCache>,
    pub(crate) version: FileVersion,
}

pub(crate) async fn compress_off_runtime(encoding: Encoding, body: Bytes) -> io::Result<Bytes> {
    tokio::task::spawn_blocking(move || encoding.compress(&body)).await?
}

impl AssetCache {
    pub(crate) fn new(budget: usize) -> Self {
        Self {
            entries: RefCell::new(Entries::default()),
            budget,
        }
    }

    pub(crate) fn contents(&self, version: &FileVersion) -> Option<Bytes> {
        let mut entries = self.entries.borrow_mut();
        entries.current(version).map(|entry| entry.contents.clone())
    }

    pub(crate) fn store_contents(&self, version: &FileVersion, contents: &Bytes) {
        let mut entries = self.entries.borrow_mut();
        if entries.current(version).is_some() {
            return;
        }
        if let Some(stale) = entries.by_path.remove(&version.path) {
            entries.used -= stale.size();
        }
        if !entries.make_room(contents.len(), self.budget, &version.path) {
            return;
        }
        entries.used += contents.len();
        let last_used = entries.tick();
        entries.by_path.insert(
            version.path.clone(),
            Entry {
                version: version.clone(),
                contents: contents.clone(),
                encodings: Vec::new(),
                last_used,
            },
        );
    }

    pub(crate) async fn read_contents(
        &self,
        version: &FileVersion,
        span: Option<&crate::file_response::ArchiveSpan>,
    ) -> io::Result<Option<Bytes>> {
        if version.len > self.budget as u64 {
            return Ok(None);
        }
        if let Some(contents) = self.contents(version) {
            return Ok(Some(contents));
        }
        if let Some(span) = span {
            let bytes = span.read(0, span.length).await?;
            self.store_contents(version, &bytes);
            return Ok(Some(bytes));
        }
        let path = version.path.clone();
        let limit = version.len.saturating_add(1);
        let contents = tokio::task::spawn_blocking(move || {
            let mut contents = Vec::new();
            std::fs::File::open(path)?
                .take(limit)
                .read_to_end(&mut contents)?;
            Ok::<_, io::Error>(Bytes::from(contents))
        })
        .await??;
        if contents.len() as u64 != version.len {
            return Ok(None);
        }
        self.store_contents(version, &contents);
        Ok(Some(contents))
    }

    pub(crate) async fn encode(
        &self,
        version: &FileVersion,
        encoding: Encoding,
        body: Bytes,
    ) -> io::Result<Bytes> {
        let cached = self
            .entries
            .borrow_mut()
            .current(version)
            .and_then(|entry| entry.encoded(encoding).cloned());
        if let Some(encoded) = cached {
            return Ok(encoded);
        }
        let encoded = compress_off_runtime(encoding, body).await?;
        let mut entries = self.entries.borrow_mut();
        let cacheable = entries
            .current(version)
            .is_some_and(|entry| entry.encoded(encoding).is_none());
        if cacheable && entries.make_room(encoded.len(), self.budget, &version.path) {
            entries.used += encoded.len();
            if let Some(entry) = entries.by_path.get_mut(&version.path) {
                entry.encodings.push((encoding, encoded.clone()));
            }
        }
        Ok(encoded)
    }
}

#[cfg(test)]
pub(crate) async fn occupy_only_blocking_thread() -> std::sync::mpsc::Sender<()> {
    let (release, hold) = std::sync::mpsc::channel();
    let (started, ready) = tokio::sync::oneshot::channel();
    tokio::task::spawn_blocking(move || {
        let _ = started.send(());
        let _ = hold.recv();
    });
    ready.await.unwrap();
    release
}

#[cfg(test)]
mod tests {
    use super::*;

    fn version(len: u64) -> FileVersion {
        FileVersion {
            path: PathBuf::from("/build/app.js"),
            len,
            modified: None,
        }
    }

    #[test]
    fn serves_a_version_until_the_file_changes() {
        let cache = AssetCache::new(1 << 20);
        cache.store_contents(&version(5), &Bytes::from_static(b"first"));
        assert_eq!(
            cache.contents(&version(5)),
            Some(Bytes::from_static(b"first"))
        );
        assert_eq!(cache.contents(&version(6)), None);
        cache.store_contents(&version(6), &Bytes::from_static(b"second"));
        assert_eq!(cache.contents(&version(5)), None);
        assert_eq!(
            cache.contents(&version(6)),
            Some(Bytes::from_static(b"second"))
        );
    }

    #[tokio::test]
    async fn compresses_each_encoding_once_per_version() {
        let cache = AssetCache::new(1 << 20);
        let body = Bytes::from(vec![b'a'; 10_000]);
        cache.store_contents(&version(10_000), &body);
        let first = cache
            .encode(&version(10_000), Encoding::Gzip, body.clone())
            .await
            .unwrap();
        let second = cache
            .encode(&version(10_000), Encoding::Gzip, body.clone())
            .await
            .unwrap();
        assert_eq!(
            first.as_ptr(),
            second.as_ptr(),
            "the second request reuses the cached encoding"
        );
        assert_eq!(cache.entries.borrow().used, body.len() + first.len());
    }

    #[test]
    fn in_flight_compression_does_not_block_or_overwrite_a_replacement() {
        tokio::runtime::Builder::new_current_thread()
            .max_blocking_threads(1)
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                let release = occupy_only_blocking_thread().await;
                let cache = AssetCache::new(1 << 20);
                let body = Bytes::from(vec![b'a'; 10_000]);
                let old = version(10_000);
                let new = version(10_001);
                let replacement = Bytes::from(vec![b'b'; 10_001]);
                cache.store_contents(&old, &body);
                let mut encode = std::pin::pin!(cache.encode(&old, Encoding::Gzip, body.clone()));
                assert!(futures::poll!(encode.as_mut()).is_pending());
                assert_eq!(cache.contents(&old), Some(body.clone()));
                cache.store_contents(&new, &replacement);
                assert_eq!(cache.contents(&new), Some(replacement.clone()));
                tokio::spawn(async {}).await.unwrap();
                drop(release);
                assert_eq!(
                    Encoding::Gzip
                        .decode(&encode.await.unwrap())
                        .unwrap()
                        .as_slice(),
                    body.as_ref()
                );
                assert!(cache.contents(&old).is_none());
                assert_eq!(cache.entries.borrow().used, replacement.len());
                let encoded = cache
                    .encode(&new, Encoding::Gzip, replacement.clone())
                    .await
                    .unwrap();
                assert_eq!(
                    Encoding::Gzip.decode(&encoded).unwrap().as_slice(),
                    replacement.as_ref()
                );
            });
    }

    #[test]
    fn evicts_the_least_recently_used_file_to_cache_a_new_one() {
        let file = |name: &str| FileVersion {
            path: PathBuf::from(name),
            len: 4,
            modified: None,
        };
        let cache = AssetCache::new(8);
        cache.store_contents(&file("/old-build.js"), &Bytes::from_static(b"old!"));
        cache.store_contents(&file("/kept.js"), &Bytes::from_static(b"kept"));
        assert!(cache.contents(&file("/kept.js")).is_some());
        cache.store_contents(&file("/new-build.js"), &Bytes::from_static(b"new!"));
        assert_eq!(cache.contents(&file("/old-build.js")), None);
        assert!(cache.contents(&file("/kept.js")).is_some());
        assert!(cache.contents(&file("/new-build.js")).is_some());
        assert_eq!(cache.entries.borrow().used, 8);
    }

    #[tokio::test]
    async fn serves_files_beyond_its_budget_uncached() {
        let cache = AssetCache::new(4);
        cache.store_contents(&version(5), &Bytes::from_static(b"large"));
        assert_eq!(cache.contents(&version(5)), None);
        let encoded = cache
            .encode(&version(5), Encoding::Gzip, Bytes::from_static(b"large"))
            .await
            .unwrap();
        assert!(!encoded.is_empty());
        assert_eq!(cache.entries.borrow().used, 0);
    }
}
