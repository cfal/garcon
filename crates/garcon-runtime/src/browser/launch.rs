use std::cell::RefCell;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use serde_json::json;

use super::cdp::CdpConnection;
use crate::ChildEnvironment;

pub(super) const EXECUTABLE_VARIABLE: &str = "GARCON_BROWSER_EXECUTABLE";
pub(super) const NO_SANDBOX_VARIABLE: &str = "GARCON_BROWSER_NO_SANDBOX";
const STARTUP_TIMEOUT: Duration = Duration::from_secs(20);
const STDERR_TAIL_BYTES: usize = 4096;

const PATH_CANDIDATES: &[&str] = &[
    "chrome-headless-shell",
    "chromium-headless-shell",
    "chromium",
    "chromium-browser",
    "google-chrome-stable",
    "google-chrome",
];

const MACOS_CANDIDATES: &[&str] = &[
    "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
    "/Applications/Chromium.app/Contents/MacOS/Chromium",
];

pub(super) const NOT_FOUND: &str = "No Chromium was found on this executor. Install chromium or chrome-headless-shell, or set GARCON_BROWSER_EXECUTABLE to its path, then open the tab again.";

pub(super) fn variable(environment: Option<&ChildEnvironment>, name: &str) -> Option<OsString> {
    match environment {
        Some(environment) => environment
            .iter()
            .find(|(key, _)| key == OsStr::new(name))
            .map(|(_, value)| value.clone()),
        None => std::env::var_os(name),
    }
}

pub(super) async fn discover(environment: Option<ChildEnvironment>) -> Result<PathBuf, String> {
    let configured = variable(environment.as_ref(), EXECUTABLE_VARIABLE);
    let search_path = variable(environment.as_ref(), "PATH");
    tokio::task::spawn_blocking(move || discover_blocking(configured, search_path))
        .await
        .unwrap_or_else(|_| Err(NOT_FOUND.to_owned()))
}

fn discover_blocking(
    configured: Option<OsString>,
    search_path: Option<OsString>,
) -> Result<PathBuf, String> {
    if let Some(configured) = configured.filter(|value| !value.is_empty()) {
        let path = PathBuf::from(&configured);
        return if is_executable_file(&path) {
            Ok(path)
        } else {
            Err(format!(
                "{EXECUTABLE_VARIABLE} is set to {}, which is not an executable file.",
                path.display()
            ))
        };
    }
    if let Some(search_path) = search_path.as_deref() {
        for directory in std::env::split_paths(search_path) {
            if !directory.is_absolute() {
                continue;
            }
            for name in PATH_CANDIDATES {
                let candidate = directory.join(name);
                if is_executable_file(&candidate) {
                    return Ok(candidate);
                }
            }
        }
    }
    MACOS_CANDIDATES
        .iter()
        .map(PathBuf::from)
        .find(|candidate| cfg!(target_os = "macos") && is_executable_file(candidate))
        .ok_or_else(|| NOT_FOUND.to_owned())
}

#[cfg(unix)]
fn is_executable_file(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path)
        .is_ok_and(|metadata| metadata.is_file() && metadata.permissions().mode() & 0o111 != 0)
}

#[cfg(not(unix))]
fn is_executable_file(path: &Path) -> bool {
    path.is_file()
}

pub(super) struct LaunchOptions {
    pub executable: PathBuf,
    pub user_data_dir: PathBuf,
    pub no_sandbox: bool,
    pub environment: Option<ChildEnvironment>,
}

pub(super) struct BrowserProcess {
    pid: i32,
}

impl Drop for BrowserProcess {
    fn drop(&mut self) {
        self.terminate();
    }
}

impl BrowserProcess {
    pub(super) fn terminate(&self) {
        #[cfg(unix)]
        {
            use rustix::process::{Pid, Signal, kill_process_group};
            if let Some(pid) = Pid::from_raw(self.pid) {
                let _ = kill_process_group(pid, Signal::KILL);
            }
        }
    }
}

pub(super) fn launch_arguments(options: &LaunchOptions) -> Vec<OsString> {
    let mut user_data_dir = OsString::from("--user-data-dir=");
    user_data_dir.push(options.user_data_dir.as_os_str());
    let mut arguments: Vec<OsString> = [
        "--headless=new",
        "--remote-debugging-pipe",
        "--no-first-run",
        "--no-default-browser-check",
        "--disable-gpu",
        "--mute-audio",
        "--disable-background-networking",
        "--disable-component-update",
        "--disable-default-apps",
        "--disable-extensions",
        "--disable-sync",
        "--disable-features=Translate,MediaRouter,OptimizationHints",
        "--password-store=basic",
        "--use-mock-keychain",
        "--force-color-profile=srgb",
    ]
    .into_iter()
    .map(OsString::from)
    .collect();
    arguments.push(user_data_dir);
    if options.no_sandbox {
        arguments.push("--no-sandbox".into());
    }
    arguments.push("about:blank".into());
    arguments
}

#[cfg(unix)]
pub(super) async fn launch(
    options: LaunchOptions,
    on_exit: Box<dyn FnOnce()>,
) -> Result<(Rc<CdpConnection>, BrowserProcess), String> {
    use std::os::fd::AsRawFd;
    use std::process::Stdio;

    use rustix::io::{FdFlags, fcntl_dupfd_cloexec, fcntl_setfd};
    use tokio::io::AsyncReadExt;
    use tokio::net::unix::pipe;

    let failure =
        |stage: &str, error: std::io::Error| format!("Could not {stage} Chromium: {error}");
    let pair = || -> std::io::Result<_> {
        let (read, write) = rustix::pipe::pipe()?;
        fcntl_setfd(&read, FdFlags::CLOEXEC)?;
        fcntl_setfd(&write, FdFlags::CLOEXEC)?;
        Ok((read, write))
    };
    let (browser_reads, we_write) = pair().map_err(|error| failure("start", error))?;
    let (we_read, browser_writes) = pair().map_err(|error| failure("start", error))?;
    let child_input =
        fcntl_dupfd_cloexec(&browser_reads, 10).map_err(|error| failure("start", error.into()))?;
    let child_output =
        fcntl_dupfd_cloexec(&browser_writes, 10).map_err(|error| failure("start", error.into()))?;
    drop((browser_reads, browser_writes));
    let input_fd = child_input.as_raw_fd();
    let output_fd = child_output.as_raw_fd();

    let mut command = tokio::process::Command::new(&options.executable);
    command
        .args(launch_arguments(&options))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .process_group(0)
        .kill_on_drop(true);
    if let Some(environment) = &options.environment {
        command.env_clear().envs(environment.iter().cloned());
    }
    // SAFETY: dup2 is async-signal-safe and this callback runs only in the
    // forked child, before exec, on descriptors the parent keeps open.
    unsafe {
        command.pre_exec(move || {
            if libc::dup2(input_fd, 3) < 0 || libc::dup2(output_fd, 4) < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut child = command.spawn().map_err(|error| failure("start", error))?;
    drop((child_input, child_output));
    let pid = child
        .id()
        .and_then(|pid| i32::try_from(pid).ok())
        .ok_or_else(|| "Chromium exited during startup.".to_owned())?;
    let process = BrowserProcess { pid };

    let stderr_tail = Rc::new(RefCell::new(String::new()));
    if let Some(mut stderr) = child.stderr.take() {
        let tail = Rc::clone(&stderr_tail);
        tokio::task::spawn_local(async move {
            let mut chunk = vec![0; 4096];
            while let Ok(read) = stderr.read(&mut chunk).await {
                if read == 0 {
                    break;
                }
                let mut tail = tail.borrow_mut();
                if tail.len() < STDERR_TAIL_BYTES {
                    tail.push_str(&String::from_utf8_lossy(&chunk[..read]));
                }
            }
        });
    }
    tokio::task::spawn_local(async move {
        let _ = child.wait().await;
        on_exit();
    });

    let writer =
        pipe::Sender::from_owned_fd(we_write).map_err(|error| failure("connect to", error))?;
    let reader =
        pipe::Receiver::from_owned_fd(we_read).map_err(|error| failure("connect to", error))?;
    let connection = CdpConnection::start(reader, writer);
    match connection
        .call_with_timeout(None, "Browser.getVersion", json!({}), STARTUP_TIMEOUT)
        .await
    {
        Ok(_) => Ok((connection, process)),
        Err(error) => {
            process.terminate();
            let detail = startup_detail(&stderr_tail.borrow());
            Err(format!("Chromium did not start: {error}{detail}"))
        }
    }
}

#[cfg(not(unix))]
pub(super) async fn launch(
    _options: LaunchOptions,
    _on_exit: Box<dyn FnOnce()>,
) -> Result<(Rc<CdpConnection>, BrowserProcess), String> {
    Err("Browser tabs require a Linux or macOS executor.".to_owned())
}

fn startup_detail(stderr: &str) -> String {
    let line = stderr
        .lines()
        .map(str::trim)
        .find(|line| {
            let lower = line.to_ascii_lowercase();
            lower.contains("sandbox") || lower.contains("error while loading shared libraries")
        })
        .or_else(|| stderr.lines().map(str::trim).find(|line| !line.is_empty()));
    match line {
        Some(line) if line.to_ascii_lowercase().contains("sandbox") => format!(
            " ({line}). If the executor cannot provide a Chromium sandbox, set {NO_SANDBOX_VARIABLE}=1."
        ),
        Some(line) => format!(" ({line})"),
        None => String::new(),
    }
}

pub(super) fn sandbox_disabled(environment: Option<&ChildEnvironment>) -> bool {
    let configured = variable(environment, NO_SANDBOX_VARIABLE).is_some_and(|value| value == "1");
    #[cfg(unix)]
    let root = rustix::process::geteuid().is_root();
    #[cfg(not(unix))]
    let root = false;
    configured || root
}

#[cfg(test)]
pub(super) mod testing {
    use super::BrowserProcess;

    pub(in crate::browser) fn detached_process() -> BrowserProcess {
        BrowserProcess { pid: 0 }
    }
}
