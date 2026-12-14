use std::{
    collections::HashMap,
    fs::File,
    io::{self, Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    rc::Rc,
    sync::Arc,
};

use garcon_base::{
    file_stat::{FileIdentity, stat_std_handle},
    log::{Logger, create_logger},
};
use garcon_js::json::Opaque;
use tokio::sync::Mutex;

use crate::{
    asset_cache::{ASSET_CACHE_BUDGET, AssetCache, CachedAsset, FileVersion},
    file_response::ArchiveSpan,
    static_assets::{RUNTIME_BASE_PATH_TOKEN, resolve},
};

const ARCHIVE_CACHE_BUDGET: usize = 8 * 1024 * 1024;
const MAX_SHELL_BYTES: u64 = 1024 * 1024;
const MAX_MANIFEST_BYTES: u64 = 256 * 1024;

#[derive(Clone)]
pub struct WebBuild(Rc<Source>);

enum Source {
    Directory(PathBuf, Rc<AssetCache>),
    Archive(PathBuf, Box<Mutex<Publication>>),
}

pub(crate) struct Asset {
    pub cached: CachedAsset,
    pub span: Option<ArchiveSpan>,
}

impl WebBuild {
    pub fn directory(path: PathBuf) -> Self {
        Self::directory_with_budget(path, ASSET_CACHE_BUDGET)
    }

    pub(crate) fn directory_with_budget(path: PathBuf, budget: usize) -> Self {
        Self(Rc::new(Source::Directory(
            path,
            Rc::new(AssetCache::new(budget)),
        )))
    }

    pub fn archive(path: PathBuf) -> Self {
        Self(Rc::new(Source::Archive(path, Box::default())))
    }

    pub(crate) async fn lookup(&self, pathname: &str) -> Option<Asset> {
        match self.0.as_ref() {
            Source::Directory(root, cache) => {
                let (path, metadata) = resolve(root, pathname).await?;
                Some(Asset {
                    cached: CachedAsset {
                        cache: cache.clone(),
                        version: FileVersion::of(path, &metadata),
                    },
                    span: None,
                })
            }
            Source::Archive(path, publication) => {
                let observed = identity(path).await;
                let mut publication = publication.lock().await;
                if publication.pending.is_some() || !observed.is_ok_and(|id| publication.known(id))
                {
                    publication.refresh(path).await;
                }
                let (index, cache) = publication.active.as_ref()?;
                let raw = pathname.strip_prefix('/')?;
                if raw.starts_with('/') {
                    return None;
                }
                let normalized;
                let name = if raw.contains("//") {
                    normalized = raw
                        .split('/')
                        .filter(|part| !part.is_empty())
                        .collect::<Vec<_>>()
                        .join("/");
                    normalized.as_str()
                } else {
                    raw.trim_end_matches('/')
                };
                let &(offset, length) = index.entries.get(name)?;
                Some(Asset {
                    cached: CachedAsset {
                        cache: cache.clone(),
                        version: FileVersion {
                            path: name.into(),
                            len: length,
                            modified: None,
                        },
                    },
                    span: Some(ArchiveSpan {
                        file: index.file.clone(),
                        offset,
                        length,
                    }),
                })
            }
        }
    }
}

#[derive(Default)]
struct Publication {
    active: Option<(Index, Rc<AssetCache>)>,
    pending: Option<Reload>,
    rejected: Option<FileIdentity>,
    last_warning: Option<FileIdentity>,
    unavailable: bool,
}

#[cfg(unix)]
async fn identity(path: &Path) -> io::Result<FileIdentity> {
    let metadata = tokio::fs::metadata(path).await?;
    if !metadata.is_file() {
        return Err(invalid("expected a regular archive"));
    }
    Ok(garcon_base::file_stat::stat_from_metadata(metadata).identity)
}

#[cfg(windows)]
async fn identity(path: &Path) -> io::Result<FileIdentity> {
    let path = path.to_owned();
    tokio::task::spawn_blocking(move || Ok(stat_std_handle(&File::open(path)?)?.identity)).await?
}

enum Reload {
    Indexing(FileIdentity, tokio::task::JoinHandle<io::Result<Index>>),
    Indexed(FileIdentity, io::Result<Index>),
}

impl Publication {
    fn known(&self, id: FileIdentity) -> bool {
        !self.unavailable
            && (self
                .active
                .as_ref()
                .is_some_and(|(index, _)| index.identity == id)
                || self.rejected == Some(id))
    }

    fn record_failure(&mut self, id: FileIdentity, error: &io::Error) -> bool {
        if matches!(
            error.kind(),
            io::ErrorKind::InvalidData | io::ErrorKind::UnexpectedEof
        ) {
            self.rejected = Some(id);
        }
        self.last_warning.replace(id) != Some(id)
    }

    async fn refresh(&mut self, path: &Path) {
        loop {
            if self.pending.is_none() {
                let current = match identity(path).await {
                    Ok(current) => current,
                    Err(error) => {
                        if !self.unavailable {
                            warn(path, &error);
                            self.unavailable = true;
                        }
                        return;
                    }
                };
                self.unavailable = false;
                if self.known(current) {
                    return;
                }
                let candidate = path.to_owned();
                let job = tokio::task::spawn_blocking(move || Index::open(&candidate, current));
                self.pending = Some(Reload::Indexing(current, job));
            }
            if let Some(Reload::Indexing(id, job)) = self.pending.as_mut() {
                let result = job
                    .await
                    .map_err(io::Error::other)
                    .and_then(|result| result);
                self.pending = Some(Reload::Indexed(*id, result));
            }
            let observed = identity(path).await;
            let Some(Reload::Indexed(current, result)) = self.pending.take() else {
                return;
            };
            if observed.ok() != Some(current) {
                continue;
            }
            match result {
                Ok(index) => {
                    self.active = Some((index, Rc::new(AssetCache::new(ARCHIVE_CACHE_BUDGET))));
                    self.rejected = None;
                    self.last_warning = None;
                    let filename = path.file_name().unwrap_or_default().to_string_lossy();
                    create_logger("web-build").info(&format!("Loaded {filename}"));
                }
                Err(error) => {
                    if self.record_failure(current, &error) {
                        warn(path, &error);
                    }
                }
            }
            return;
        }
    }
}

fn warn(path: &Path, error: &io::Error) {
    create_logger("web-build").warn(&format!("Cannot load {}: {error}", path.display()));
}

struct Index {
    identity: FileIdentity,
    file: Arc<File>,
    entries: HashMap<String, (u64, u64)>,
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn tar_error(error: io::Error) -> io::Error {
    if error.kind() == io::ErrorKind::Other && error.raw_os_error().is_none() {
        io::Error::new(io::ErrorKind::InvalidData, error)
    } else {
        error
    }
}

impl Index {
    fn open(path: &Path, identity: FileIdentity) -> io::Result<Self> {
        let file = File::open(path)?;
        let stat = stat_std_handle(&file)?;
        if !stat.is_file || stat.identity != identity {
            return Err(io::Error::other("web archive changed while opening"));
        }
        let size = file.metadata()?.len();
        let mut entries = HashMap::new();
        let mut archive = tar::Archive::new(file);
        for entry in archive.entries_with_seek()? {
            let mut entry = entry.map_err(tar_error)?;
            if let Some(extensions) = entry.pax_extensions().map_err(tar_error)? {
                for extension in extensions {
                    let extension = extension.map_err(tar_error)?;
                    let key = extension.key_bytes();
                    if key.starts_with(b"GNU.sparse") || key == b"SCHILY.realsize" {
                        return Err(invalid("sparse web asset"));
                    }
                }
            }
            let bytes = entry.path_bytes();
            let name = std::str::from_utf8(&bytes).map_err(|_| invalid("invalid asset name"))?;
            if name.contains(['\\', ':', '\0'])
                || name.split('/').any(|part| matches!(part, "" | "." | ".."))
            {
                return Err(invalid("unsafe asset path"));
            }
            if !entry.header().entry_type().is_file() || entry.header().link_name_bytes().is_some()
            {
                return Err(invalid("expected a regular asset"));
            }
            let offset = entry.raw_file_position();
            let length = entry.size();
            if offset > size || length > size - offset {
                return Err(invalid("asset extends beyond archive"));
            }
            if entries.insert(name.to_owned(), (offset, length)).is_some() {
                return Err(invalid("duplicate asset path"));
            }
        }
        let mut file = archive.into_inner();
        if !size.is_multiple_of(512) || file.stream_position()? >= size {
            return Err(invalid("truncated archive"));
        }
        let mut end = [0; 512];
        file.read_exact(&mut end)?;
        if end != [0; 512] {
            return Err(invalid("invalid archive terminator"));
        }
        for name in ["index.html", "site.webmanifest", "service-worker.js"] {
            if entries.get(name).is_none_or(|&(_, len)| len == 0) {
                return Err(invalid("missing required web asset"));
            }
        }
        let mut read_template = |name: &str, limit| -> io::Result<String> {
            let (offset, length) = entries[name];
            if length > limit {
                return Err(invalid("web template exceeds size limit"));
            }
            file.seek(SeekFrom::Start(offset))?;
            let mut text = String::new();
            (&mut file).take(length).read_to_string(&mut text)?;
            Ok(text)
        };
        let manifest = read_template("site.webmanifest", MAX_MANIFEST_BYTES)?;
        let manifest = Opaque::parse(manifest.strip_prefix('\u{feff}').unwrap_or(&manifest))
            .map_err(|_| invalid("invalid web manifest"))?;
        if !manifest.is_object() {
            return Err(invalid("expected a web manifest object"));
        }
        let shell = read_template("index.html", MAX_SHELL_BYTES)?;
        if !shell.contains(RUNTIME_BASE_PATH_TOKEN) {
            return Err(invalid("missing runtime shell token"));
        }
        let prefix = format!("{RUNTIME_BASE_PATH_TOKEN}/");
        for url in shell.split(['"', '\'']).skip(1) {
            if let Some(name) = url.strip_prefix(&prefix)
                && name.starts_with("_app/")
                && entries.get(name).is_none_or(|&(_, len)| len == 0)
            {
                return Err(invalid("missing shell asset"));
            }
        }
        Ok(Self {
            identity,
            file: Arc::new(file),
            entries,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        compression::Encoding,
        http_route_types::RouteBody,
        static_assets::{read_text, serve_path},
    };
    use bytes::Bytes;
    use http_body_util::BodyExt;

    const SCRIPT: &str = "/_app/immutable/script.js";
    const LENGTH: usize = 180_000;

    fn archive(shell: &str, marker: u8, extra: Option<(&str, tar::EntryType)>) -> Vec<u8> {
        with_manifest(shell, marker, extra, b"{}")
    }

    fn with_manifest(
        shell: &str,
        marker: u8,
        extra: Option<(&str, tar::EntryType)>,
        manifest: &[u8],
    ) -> Vec<u8> {
        let mut builder = tar::Builder::new(Vec::new());
        let script = vec![marker; LENGTH];
        for (name, contents) in [
            ("index.html", shell.as_bytes()),
            ("site.webmanifest", manifest),
            ("service-worker.js", b"worker".as_slice()),
            (&SCRIPT[1..], script.as_slice()),
        ] {
            let mut header = tar::Header::new_gnu();
            header.set_size(contents.len() as u64);
            builder.append_data(&mut header, name, contents).unwrap();
        }
        if let Some((name, kind)) = extra {
            let mut header = tar::Header::new_gnu();
            header.set_size(0);
            header.set_entry_type(kind);
            header.as_mut_bytes()[..name.len()].copy_from_slice(name.as_bytes());
            header.set_cksum();
            builder.append(&header, io::empty()).unwrap();
        }
        builder.into_inner().unwrap()
    }

    #[tokio::test]
    async fn validates_bom_prefixed_manifest_objects_at_the_workspace_depth_limit() {
        use garcon_js::json::MAX_JSON_DEPTH;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("build.tar");
        for depth in [MAX_JSON_DEPTH, MAX_JSON_DEPTH + 1] {
            let manifest = format!(
                "\u{feff}{}null{}",
                r#"{"child":"#.repeat(depth),
                "}".repeat(depth)
            );
            std::fs::write(
                &path,
                with_manifest(RUNTIME_BASE_PATH_TOKEN, 1, None, manifest.as_bytes()),
            )
            .unwrap();
            let build = WebBuild::archive(path.clone());
            assert_eq!(
                build.lookup(SCRIPT).await.is_some(),
                depth == MAX_JSON_DEPTH
            );
        }
    }

    #[tokio::test]
    async fn rejects_invalid_archives_before_serving_any_asset() {
        use tar::EntryType;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("build.tar");
        let make = |name, kind| archive(RUNTIME_BASE_PATH_TOKEN, 1, Some((name, kind)));
        let mut truncated = archive(RUNTIME_BASE_PATH_TOKEN, 1, None);
        truncated.truncate(4096);
        for data in [
            truncated,
            archive("no token", 1, None),
            archive(
                &format!("import('{RUNTIME_BASE_PATH_TOKEN}/_app/missing.js')"),
                1,
                None,
            ),
            archive(
                &format!(
                    "{RUNTIME_BASE_PATH_TOKEN}{}",
                    "x".repeat(MAX_SHELL_BYTES as usize)
                ),
                1,
                None,
            ),
            with_manifest(RUNTIME_BASE_PATH_TOKEN, 1, None, b"{"),
            with_manifest(RUNTIME_BASE_PATH_TOKEN, 1, None, b"[]"),
            with_manifest(
                RUNTIME_BASE_PATH_TOKEN,
                1,
                None,
                format!("{{}}{}", " ".repeat(MAX_MANIFEST_BYTES as usize)).as_bytes(),
            ),
            make("index.html", EntryType::Regular),
            make("../escape", EntryType::Regular),
            make("/absolute", EntryType::Regular),
            make("link", EntryType::Symlink),
            make("hardlink", EntryType::Link),
            make("sparse", EntryType::GNUSparse),
            vec![0; 1024],
        ] {
            std::fs::write(&path, data).unwrap();
            assert!(
                WebBuild::archive(path.clone())
                    .lookup(SCRIPT)
                    .await
                    .is_none()
            );
        }
    }

    async fn encoded(build: &WebBuild) -> Bytes {
        let RouteBody::Cached(bytes, asset) = serve_path(build, SCRIPT, true).await.into_body()
        else {
            panic!("expected buffered script");
        };
        asset
            .cache
            .encode(&asset.version, Encoding::Gzip, bytes)
            .await
            .unwrap()
    }

    async fn stream(build: &WebBuild, path: &str) -> crate::file_response::FileResponseBody {
        let RouteBody::File(body) = serve_path(build, path, false).await.into_body() else {
            panic!("expected streaming asset");
        };
        body
    }

    #[tokio::test]
    async fn cancelled_waiter_leaves_indexing_for_the_next_request() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("build.tar");
        std::fs::write(&path, archive(RUNTIME_BASE_PATH_TOKEN, b'a', None)).unwrap();
        let id = identity(&path).await.unwrap();
        let candidate = path.clone();
        let (release, hold) = std::sync::mpsc::channel();
        let (started, ready) = tokio::sync::oneshot::channel();
        let job = tokio::task::spawn_blocking(move || {
            let index = Index::open(&candidate, id)?;
            started.send(index.file.clone()).unwrap();
            hold.recv().unwrap();
            Ok(index)
        });
        let mut publication = Publication {
            pending: Some(Reload::Indexing(id, job)),
            ..Default::default()
        };
        let original = ready.await.unwrap();
        {
            let mut first = std::pin::pin!(publication.refresh(&path));
            assert!(futures::poll!(first.as_mut()).is_pending());
        }
        release.send(()).unwrap();
        publication.refresh(&path).await;
        assert!(publication.pending.is_none());
        assert!(Arc::ptr_eq(&original, &publication.active.unwrap().0.file));
    }

    #[tokio::test]
    async fn retries_operational_failures_without_repeating_warnings() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("build.tar");
        std::fs::write(&path, archive(RUNTIME_BASE_PATH_TOKEN, b'a', None)).unwrap();
        let id = identity(&path).await.unwrap();
        let mut publication = Publication::default();
        let error = io::Error::other("file handles exhausted");
        assert!(publication.record_failure(id, &error));
        assert!(!publication.record_failure(id, &error));
        assert!(!publication.known(id));
        publication.refresh(&path).await;
        assert!(publication.active.is_some());

        let staged = dir.path().join("next.tar");
        std::fs::write(&staged, [1; 1024]).unwrap();
        std::fs::rename(staged, &path).unwrap();
        publication.refresh(&path).await;
        assert_eq!(publication.rejected, Some(identity(&path).await.unwrap()));
        assert_eq!(publication.active.unwrap().0.identity, id);
    }

    #[tokio::test]
    async fn normalizes_only_repeated_internal_and_trailing_slashes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("build.tar");
        std::fs::write(&path, archive(RUNTIME_BASE_PATH_TOKEN, b'a', None)).unwrap();
        let build = WebBuild::archive(path);
        for name in ["/_app//immutable/script.js/", "/_app/immutable/script.js/"] {
            let response = serve_path(&build, name, true).await;
            assert_eq!(response.status(), http::StatusCode::OK);
            assert_eq!(
                response.headers()[http::header::CONTENT_TYPE],
                "text/javascript;charset=utf-8"
            );
        }
        for name in [
            "//_app/immutable/script.js",
            "/_app//../_app/immutable/script.js",
            "/_app/immutable/",
        ] {
            assert!(build.lookup(name).await.is_none());
        }
    }

    #[tokio::test]
    async fn keeps_previous_build_when_a_shell_asset_is_missing_or_empty() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("build.tar");
        let shell = format!(r#"<script>import("{RUNTIME_BASE_PATH_TOKEN}{SCRIPT}")</script>"#);
        std::fs::write(&path, archive(&shell, b'a', None)).unwrap();
        let build = WebBuild::archive(path.clone());
        let first = encoded(&build).await;
        let missing = "_app/immutable/bootstrap.css";
        let replacement = format!(r#"{shell}<link href="{RUNTIME_BASE_PATH_TOKEN}/{missing}">"#);
        for extra in [None, Some((missing, tar::EntryType::Regular))] {
            let staged = dir.path().join("next.tar");
            std::fs::write(&staged, archive(&replacement, b'b', extra)).unwrap();
            std::fs::rename(staged, &path).unwrap();
            assert_eq!(read_text(&build, "/index.html").await.unwrap(), shell);
            assert_eq!(encoded(&build).await.as_ptr(), first.as_ptr());
        }
    }

    #[tokio::test]
    async fn concurrent_requests_share_one_publication_and_read_independent_assets() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("build.tar");
        let build = WebBuild::archive(path.clone());
        for marker in *b"ab" {
            let staged = dir.path().join("next.tar");
            std::fs::write(&staged, archive(RUNTIME_BASE_PATH_TOKEN, marker, None)).unwrap();
            std::fs::rename(staged, &path).unwrap();
            let (script, worker) = tokio::join!(
                serve_path(&build, SCRIPT, true),
                serve_path(&build, "/service-worker.js", true)
            );
            let RouteBody::Cached(script, first) = script.into_body() else {
                panic!("missing script")
            };
            let RouteBody::Cached(worker, second) = worker.into_body() else {
                panic!("missing worker")
            };
            assert!(Rc::ptr_eq(&first.cache, &second.cache));
            assert_eq!(script, vec![marker; LENGTH]);
            assert_eq!(worker, "worker");
        }
    }

    #[tokio::test]
    async fn switches_encodings_and_preserves_in_flight_ranges_across_replacements() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("build.tar");
        let modified = std::time::SystemTime::now();
        let replace = |data: Vec<u8>| {
            let staged = dir.path().join("next.tar");
            std::fs::write(&staged, data).unwrap();
            File::options()
                .write(true)
                .open(&staged)
                .unwrap()
                .set_modified(modified)
                .unwrap();
            std::fs::rename(staged, &path).unwrap();
        };
        let publish = |marker| replace(archive(RUNTIME_BASE_PATH_TOKEN, marker, None));
        let build = WebBuild::archive(path.clone());
        publish(b'a');
        let first = encoded(&build).await;
        assert_eq!(first.as_ptr(), encoded(&build.clone()).await.as_ptr());
        let script = stream(&build, SCRIPT).await;
        let worker = stream(&build, "/service-worker.js").await;
        assert_eq!(script.len(), LENGTH as u64);
        assert!(
            stream(&build, SCRIPT)
                .await
                .into_body(1, LENGTH as u64, None)
                .await
                .is_err()
        );
        publish(b'b');
        let second = encoded(&build).await;
        assert_eq!(Encoding::Gzip.decode(&second).unwrap(), vec![b'b'; LENGTH]);
        let left = script
            .into_body(7, 150_000, Some(Encoding::Gzip))
            .await
            .unwrap();
        let right = worker.into_body(1, 3, None).await.unwrap();
        let (left, right) = tokio::join!(left.collect(), right.collect());
        assert_eq!(
            Encoding::Gzip.decode(&left.unwrap().to_bytes()).unwrap(),
            vec![b'a'; 150_000]
        );
        assert_eq!(right.unwrap().to_bytes(), "ork");
        replace(archive("invalid", b'c', None));
        assert_eq!(encoded(&build).await.as_ptr(), second.as_ptr());
        assert_eq!(
            read_text(&build, "/index.html").await.unwrap(),
            RUNTIME_BASE_PATH_TOKEN
        );
        publish(b'a');
        assert_eq!(encoded(&build).await, first);
    }
}
