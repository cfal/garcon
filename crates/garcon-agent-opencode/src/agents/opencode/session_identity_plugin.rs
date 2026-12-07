//! Ports `server-agents/opencode/src/agents/opencode/session-identity-plugin.ts` (TypeScript reference)
//! and the pre-main module that prepares the plugin for a compiled build.

use std::error::Error;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use garcon_base::errors::NamedError;
use tokio::{sync::Mutex, task::spawn_blocking};
use uuid::Uuid;

/// The plugin OpenCode loads, which gives each shell invocation its session
/// identity. It stays JavaScript because it runs inside OpenCode.
pub const GARCON_SESSION_IDENTITY_PLUGIN: &str = include_str!("garcon-session-identity.mjs");

const PLUGIN_DIRECTORY_PREFIX: &str = "garcon-opencode-session-identity-";
const PLUGIN_FILE_NAME: &str = "garcon-session-identity.mjs";

struct PluginDirectory(Option<PathBuf>);

impl Drop for PluginDirectory {
    fn drop(&mut self) {
        if let Some(path) = self.0.take() {
            // The last process can release custody as its executor stops.
            let _ = std::thread::Builder::new().spawn(move || std::fs::remove_dir_all(path));
        }
    }
}

#[cfg(test)]
type WriteObserver = Arc<dyn Fn(&Path) + Send + Sync>;

#[derive(Clone, Default)]
pub(super) struct SessionIdentityPlugin {
    directory: Arc<Mutex<Option<PluginDirectory>>>,
    #[cfg(test)]
    pub(super) before_write: Option<WriteObserver>,
    #[cfg(test)]
    pub(super) attempted_spawn: Option<Arc<std::sync::atomic::AtomicBool>>,
}

type BlockingResult<T> = Result<T, Box<dyn Error + Send + Sync>>;

impl SessionIdentityPlugin {
    pub(super) async fn resolve(&self) -> Result<String, Box<dyn Error>> {
        let mut directory = self.directory.clone().lock_owned().await;
        #[cfg(test)]
        let before_write = self.before_write.clone();
        // The blocking job holds the lock through installation even if its waiter leaves.
        spawn_blocking(move || -> BlockingResult<String> {
            let plugin_path = match directory.as_ref().and_then(|entry| entry.0.as_ref()) {
                Some(directory) => directory.join(PLUGIN_FILE_NAME),
                None => {
                    let root = create_private_directory()?;
                    let plugin_path = root.join(PLUGIN_FILE_NAME);
                    #[cfg(test)]
                    if let Some(before_write) = before_write {
                        before_write(&plugin_path);
                    }
                    if let Err(error) = write_plugin(&plugin_path) {
                        let _ = std::fs::remove_dir_all(root);
                        return Err(error.into());
                    }
                    *directory = Some(PluginDirectory(Some(root)));
                    plugin_path
                }
            };
            if !plugin_path.is_file() {
                return Err(plugin_error(format!(
                    "Garcon's bundled OpenCode session identity plugin is missing: {}",
                    plugin_path.display()
                )));
            }
            Ok(path_to_file_url(&plugin_path.to_string_lossy()))
        })
        .await?
        .map_err(|error| error as Box<dyn Error>)
    }

    pub(super) async fn close(&self) {
        let directory = self.directory.lock().await.take();
        if let Some(mut directory) = directory {
            let _ = spawn_blocking(move || {
                if let Some(path) = directory.0.take() {
                    let _ = std::fs::remove_dir_all(path);
                }
            })
            .await;
        }
    }
}

fn plugin_error(message: impl Into<String>) -> Box<dyn Error + Send + Sync> {
    NamedError {
        name: "Error".into(),
        message: message.into(),
        code: None,
    }
    .into()
}

fn write_plugin(path: &Path) -> std::io::Result<()> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut output = options.open(path)?;
    output.write_all(GARCON_SESSION_IDENTITY_PLUGIN.as_bytes())
}

// A directory that exists for this process alone, as `mkdtemp` makes one.
#[cfg(unix)]
fn create_private_directory() -> BlockingResult<PathBuf> {
    use std::os::unix::fs::DirBuilderExt;

    for _ in 0..3 {
        let directory = temporary_directory().join(format!(
            "{PLUGIN_DIRECTORY_PREFIX}{}",
            Uuid::new_v4().simple()
        ));
        match std::fs::DirBuilder::new().mode(0o700).create(&directory) {
            Ok(()) => return Ok(directory),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error.into()),
        }
    }
    Err(plugin_error(
        "Could not create a private directory for the OpenCode session identity plugin",
    ))
}

#[cfg(windows)]
fn create_private_directory() -> BlockingResult<PathBuf> {
    let directory = temporary_directory().join(format!(
        "{PLUGIN_DIRECTORY_PREFIX}{}",
        Uuid::new_v4().simple()
    ));
    std::fs::create_dir(&directory)?;
    Ok(directory)
}

// `os.tmpdir()`: the first of TMPDIR, TMP, and TEMP that is set to a
// non-blank value.
fn temporary_directory() -> PathBuf {
    for name in ["TMPDIR", "TMP", "TEMP"] {
        if let Some(value) = std::env::var_os(name)
            && !value.is_empty()
        {
            return PathBuf::from(value);
        }
    }
    std::env::temp_dir()
}

// `pathToFileURL(path).href`: the absolute path as a `file:` URL whose
// pathname keeps what the URL path set leaves alone.
#[cfg(unix)]
pub fn path_to_file_url(path: &str) -> String {
    let cwd = std::env::current_dir()
        .map(|cwd| cwd.to_string_lossy().into_owned())
        .unwrap_or_default();
    let resolved = garcon_js::path::posix::resolve(&cwd, &[path]);
    let mut url = String::from("file://");
    for byte in resolved.bytes() {
        match byte {
            b'%' => url.push_str("%25"),
            b'\\' => url.push_str("%5C"),
            b'\n' => url.push_str("%0A"),
            b'\r' => url.push_str("%0D"),
            b'\t' => url.push_str("%09"),
            // Bun also encodes brackets, caret, pipe, and tilde in file URL paths.
            0x00..=0x20
            | 0x22
            | 0x23
            | 0x3C
            | 0x3E
            | 0x3F
            | 0x5B
            | 0x5D
            | 0x5E
            | 0x60
            | 0x7B..=0xFF => {
                const HEX: &[u8; 16] = b"0123456789ABCDEF";
                url.push('%');
                url.push(HEX[usize::from(byte >> 4)] as char);
                url.push(HEX[usize::from(byte & 0x0F)] as char);
            }
            _ => url.push(byte as char),
        }
    }
    url
}

#[cfg(windows)]
pub fn path_to_file_url(path: &str) -> String {
    let cwd = std::env::current_dir()
        .map(|cwd| cwd.to_string_lossy().into_owned())
        .unwrap_or_default();
    windows_path_to_file_url(&cwd, path)
}

#[cfg(any(windows, test))]
fn windows_path_to_file_url(cwd: &str, path: &str) -> String {
    let resolved = garcon_js::path::win32::resolve(cwd, &[path]);
    let (host, rest) = resolved
        .strip_prefix(r"\\")
        .and_then(|rest| rest.split_once('\\'))
        .unwrap_or(("", resolved.as_str()));
    let mut url = format!("file://{host}/");
    for byte in rest.bytes() {
        match byte {
            b'\\' => url.push('/'),
            0x00..=0x20
            | 0x22
            | 0x23
            | 0x25
            | 0x3C
            | 0x3E
            | 0x3F
            | 0x5B
            | 0x5D
            | 0x5E
            | 0x60
            | 0x7B..=0xFF => {
                url.push_str(&format!("%{byte:02X}"));
            }
            _ => url.push(byte as char),
        }
    }
    url
}

#[cfg(test)]
mod tests {
    use std::{
        sync::atomic::{AtomicUsize, Ordering},
        time::Duration,
    };

    use super::*;

    #[tokio::test]
    async fn resolves_the_plugin_through_an_absolute_file_url() {
        let writes = Arc::new(AtomicUsize::new(0));
        let plugin = SessionIdentityPlugin {
            before_write: Some(Arc::new({
                let writes = writes.clone();
                move |_| {
                    writes.fetch_add(1, Ordering::Relaxed);
                }
            })),
            ..Default::default()
        };
        let (first, second) = tokio::join!(plugin.resolve(), plugin.resolve());
        let url = first.unwrap();
        assert!(url.starts_with("file://"));
        assert_eq!(second.unwrap(), url);
        assert_eq!(writes.load(Ordering::Relaxed), 1);
        let entry = plugin.directory.lock().await;
        let dir = entry.as_ref().unwrap().0.as_ref().unwrap().clone();
        drop(entry);
        let path = dir.join(PLUGIN_FILE_NAME);
        assert_eq!(url, path_to_file_url(&path.to_string_lossy()));
        assert_eq!(
            tokio::fs::read_to_string(&path).await.unwrap(),
            GARCON_SESSION_IDENTITY_PLUGIN
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                tokio::fs::metadata(&dir)
                    .await
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o700
            );
            assert_eq!(
                tokio::fs::metadata(&path)
                    .await
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o600
            );
        }
        tokio::fs::remove_file(&path).await.unwrap();
        assert_eq!(
            plugin.resolve().await.unwrap_err().to_string(),
            format!(
                "Garcon's bundled OpenCode session identity plugin is missing: {}",
                path.display()
            ),
        );
        assert_eq!(writes.load(Ordering::Relaxed), 1);
        plugin.close().await;
        assert!(!dir.exists());
    }

    #[tokio::test]
    async fn removes_the_private_plugin_directory_when_the_last_owner_exits() {
        let plugin = SessionIdentityPlugin::default();
        plugin.resolve().await.unwrap();
        let dir = plugin
            .directory
            .lock()
            .await
            .as_ref()
            .unwrap()
            .0
            .as_ref()
            .unwrap()
            .clone();
        let child_owner = plugin.clone();
        drop(plugin);
        assert!(dir.join(PLUGIN_FILE_NAME).is_file());
        drop(child_owner);
        tokio::time::timeout(Duration::from_secs(5), async {
            while tokio::fs::try_exists(&dir).await.unwrap() {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        })
        .await
        .unwrap();
    }

    #[test]
    fn windows_unc_plugin_url_uses_the_server_as_its_host() {
        assert_eq!(
            windows_path_to_file_url(r"C:\fixture", r"\\server\share\plugin.mjs"),
            "file://server/share/plugin.mjs"
        );
    }

    #[test]
    fn windows_drive_plugin_url_preserves_the_drive_and_escapes_the_path() {
        assert_eq!(
            windows_path_to_file_url(r"C:\fixture", r"C:\Garcon plugins\100% session #1.mjs"),
            "file:///C:/Garcon%20plugins/100%25%20session%20%231.mjs"
        );
    }
}
