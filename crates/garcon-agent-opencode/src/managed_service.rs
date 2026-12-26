use std::{
    ffi::OsStr,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};

use base64::{Engine, engine::general_purpose::STANDARD};
use garcon_agents_common::lifecycle::process_control::spawn_in_own_session;
use garcon_interface::{abort_signal::AbortSignal, resources::ExecutorResult};
use garcon_outbound::provider_http::{self, Method, header};
use serde::Deserialize;
use tokio::io::AsyncReadExt;
use tokio::process::Command;
use tokio_util::sync::CancellationToken;
use url::Url;

use crate::errors::error;

#[derive(Deserialize, PartialEq, Eq)]
struct Registration {
    id: String,
    pid: u32,
    url: String,
    version: String,
    password: String,
}

#[derive(Deserialize)]
struct ServerInfo {
    pid: u32,
    version: String,
}

enum Readiness {
    Ready,
    Waiting,
}

pub(crate) struct ManagedService {
    pub(crate) base_url: String,
    pub(crate) disconnected: CancellationToken,
    pub(crate) authorization: header::HeaderValue,
    path: PathBuf,
    registration: Registration,
}

impl ManagedService {
    pub(crate) async fn connect(
        executable: &OsStr,
        version: &str,
        signal: &AbortSignal,
    ) -> ExecutorResult<Self> {
        let version_output = cli(executable, &["--version"], signal).await?;
        if version_output != format!("opencode v{version}") {
            return Err(error(
                "Error",
                format!("Garcon requires OpenCode {version} on this executor."),
            ));
        }
        if cli(executable, &["service", "get", "disabled"], signal).await? != "false" {
            return Err(error(
                "Error",
                "The OpenCode background service is disabled. Enable it to use OpenCode with Garcon.",
            ));
        }
        let state = PathBuf::from(cli(executable, &["debug", "paths", "state"], signal).await?);
        if !state.is_absolute() {
            return Err(error(
                "Error",
                "OpenCode reported an invalid state directory",
            ));
        }
        let path = state.join("service.json");
        let mut current = discover(&path).await?;
        if current.is_none() {
            signal.throw_if_aborted()?;
            start_contender(executable, &path, signal).await?;
            current = discover(&path).await?;
        }
        let mut replacements = 0;
        for _ in 0..40 {
            signal.throw_if_aborted()?;
            if let Some(record) = current {
                let service = Self::from_registration(path.clone(), record, version)?;
                let reason = match tokio::time::timeout(
                    Duration::from_secs(4),
                    service.verify_identity(signal),
                )
                .await
                {
                    Ok(Ok(Readiness::Ready)) => return Ok(service),
                    Ok(Ok(Readiness::Waiting)) => None,
                    Ok(Err(cause)) => Some(cause.to_string()),
                    Err(_) => Some("did not respond in time".to_owned()),
                };
                signal.throw_if_aborted()?;
                current = discover(&path).await?;
                if current.as_ref() != Some(&service.registration) {
                    replacements += 1;
                    if replacements >= 4 {
                        break;
                    }
                    continue;
                }
                if let Some(reason) = reason {
                    return Err(error(
                        "Error",
                        format!(
                            "OpenCode service unavailable: {reason}. Check the service in OpenCode Desktop and retry."
                        ),
                    ));
                }
            }
            tokio::select! {
                () = signal.token().cancelled() => return Err(signal.abort_reason().into()),
                () = tokio::time::sleep(Duration::from_millis(200)) => {}
            }
            current = discover(&path).await?;
        }
        Err(error(
            "Error",
            "OpenCode service is not ready. Wait for Desktop to finish restarting and retry.",
        ))
    }

    fn from_registration(
        path: PathBuf,
        registration: Registration,
        version: &str,
    ) -> ExecutorResult<Self> {
        if registration.version != version {
            return Err(error(
                "Error",
                format!(
                    "The running OpenCode service must be version {version}. Restart it with the required version."
                ),
            ));
        }
        if registration.id.is_empty() || registration.pid <= 1 || registration.password.is_empty() {
            return Err(error("Error", "Invalid OpenCode service registration"));
        }
        let base_url = service_origin(&registration.url)?;
        let mut authorization = header::HeaderValue::from_str(&format!(
            "Basic {}",
            STANDARD.encode(format!("opencode:{}", registration.password))
        ))?;
        authorization.set_sensitive(true);
        Ok(Self {
            path,
            registration,
            base_url,
            authorization,
            disconnected: CancellationToken::new(),
        })
    }

    pub(crate) async fn verify(&self, signal: &AbortSignal) -> ExecutorResult<()> {
        let result = self
            .verify_identity(signal)
            .await
            .and_then(|state| match state {
                Readiness::Ready => Ok(()),
                Readiness::Waiting => Err(error("Error", "OpenCode service is restarting")),
            });
        if result.is_err() && !signal.aborted() {
            self.disconnected.cancel();
        }
        result
    }

    async fn verify_identity(&self, signal: &AbortSignal) -> ExecutorResult<Readiness> {
        signal.throw_if_aborted()?;
        self.check_registration().await?;
        let mut headers = header::HeaderMap::new();
        headers.insert(header::AUTHORIZATION, self.authorization.clone());
        let url = format!("{}/api/info", self.base_url);
        let response = tokio::select! {
            biased;
            () = signal.token().cancelled() => return Err(signal.abort_reason().into()),
            response = provider_http::send_direct_without_redirects(
                Method::GET, &url, headers, None,
            ) => response?,
        };
        let waiting = response.status() == provider_http::StatusCode::SERVICE_UNAVAILABLE;
        if !waiting && !response.status().is_success() {
            return Err(error("Error", "OpenCode service identity check failed"));
        }
        let body = tokio::select! {
            biased;
            () = signal.token().cancelled() => return Err(signal.abort_reason().into()),
            body = response.bytes() => body?,
        };
        let info: ServerInfo = garcon_js::json::from_slice(&body)
            .map_err(|_| error("Error", "Invalid OpenCode service identity"))?;
        if self.registration.pid != info.pid || self.registration.version != info.version {
            return Err(error(
                "Error",
                "OpenCode service identity does not match its registration",
            ));
        }
        self.check_registration().await?;
        signal.throw_if_aborted()?;
        Ok(if waiting {
            Readiness::Waiting
        } else {
            Readiness::Ready
        })
    }

    pub(crate) async fn check_registration(&self) -> ExecutorResult<()> {
        if self.disconnected.is_cancelled()
            || !registration(&self.path)
                .await
                .is_ok_and(|current| current == self.registration)
        {
            self.disconnected.cancel();
            return Err(error("Error", "OpenCode service registration changed"));
        }
        Ok(())
    }
}

async fn cli(executable: &OsStr, args: &[&str], signal: &AbortSignal) -> ExecutorResult<String> {
    signal.throw_if_aborted()?;
    let mut command = Command::new(executable);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    let output = tokio::select! {
        biased;
        () = signal.token().cancelled() => return Err(signal.abort_reason().into()),
        output = command.output() => output?,
    };
    if !output.status.success() {
        return Err(error(
            "Error",
            format!("OpenCode {} failed ({})", args.join(" "), output.status),
        ));
    }
    Ok(String::from_utf8(output.stdout)?.trim().to_owned())
}

async fn discover(path: &Path) -> ExecutorResult<Option<Registration>> {
    let record = match registration(path).await {
        Ok(record) => record,
        Err(failure)
            if failure
                .downcast_ref::<std::io::Error>()
                .is_some_and(|err| err.kind() == std::io::ErrorKind::NotFound) =>
        {
            return Ok(None);
        }
        Err(failure) => return Err(failure),
    };
    if record.pid <= 1 {
        return Err(error(
            "Error",
            "Invalid OpenCode service PID. Check the registration in Desktop.",
        ));
    }
    Ok(process_present(record.pid)?.then_some(record))
}

#[cfg(unix)]
fn process_present(pid: u32) -> ExecutorResult<bool> {
    use rustix::{
        io::Errno,
        process::{Pid, test_kill_process},
    };
    let pid =
        Pid::from_raw(i32::try_from(pid)?).ok_or_else(|| error("Error", "Invalid OpenCode PID"))?;
    match test_kill_process(pid) {
        Ok(()) => Ok(true),
        Err(Errno::SRCH) => Ok(false),
        Err(_) => Err(error(
            "Error",
            "Cannot verify the OpenCode service owner. Run OpenCode as the executor user.",
        )),
    }
}

#[cfg(windows)]
fn process_present(pid: u32) -> ExecutorResult<bool> {
    use windows_sys::Win32::{
        Foundation::{CloseHandle, ERROR_INVALID_PARAMETER, WAIT_OBJECT_0, WAIT_TIMEOUT},
        System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject},
    };
    // SAFETY: OpenProcess receives a numeric PID and requests only synchronization rights.
    let handle = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, pid) };
    if handle.is_null() {
        if std::io::Error::last_os_error().raw_os_error() == Some(ERROR_INVALID_PARAMETER as i32) {
            return Ok(false);
        }
        return Err(error(
            "Error",
            "Cannot verify the OpenCode service owner. Run OpenCode as the executor user.",
        ));
    }
    // SAFETY: The handle is owned here and closed once after the nonblocking wait.
    let status = unsafe {
        let status = WaitForSingleObject(handle, 0);
        CloseHandle(handle);
        status
    };
    match status {
        WAIT_OBJECT_0 => Ok(false),
        WAIT_TIMEOUT => Ok(true),
        _ => Err(error(
            "Error",
            "Cannot verify OpenCode service. Check Desktop and retry.",
        )),
    }
}

async fn registration(path: &Path) -> ExecutorResult<Registration> {
    let file = tokio::fs::File::open(path).await?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if file.metadata().await?.uid() != rustix::process::geteuid().as_raw() {
            return Err(error(
                "Error",
                "OpenCode registration belongs to another user. Run OpenCode as the executor user.",
            ));
        }
    }
    const MAX_REGISTRATION_BYTES: u64 = 64 * 1024;
    let mut bytes = Vec::new();
    file.take(MAX_REGISTRATION_BYTES + 1)
        .read_to_end(&mut bytes)
        .await?;
    if bytes.len() as u64 > MAX_REGISTRATION_BYTES {
        return Err(error(
            "Error",
            "Unexpectedly large OpenCode registration. Check Desktop and retry.",
        ));
    }
    garcon_js::json::from_slice(&bytes).map_err(|_| {
        error(
            "Error",
            "Invalid OpenCode service registration. Check Desktop and retry.",
        )
    })
}

async fn handoff_pending(path: &Path) -> ExecutorResult<bool> {
    let bytes = match tokio::fs::read(path.with_extension("json.pty-handoff")).await {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(err) => return Err(err.into()),
    };
    let Ok(record) = garcon_js::json::from_slice::<serde_json::Value>(&bytes) else {
        return Ok(false);
    };
    let now = garcon_js::Clock::now_ms(&garcon_js::SystemClock);
    let ticket = &record["handoff"];
    Ok(record["expiresAt"]
        .as_i64()
        .is_some_and(|expiry| expiry > now)
        && ticket["expiresAt"]
            .as_i64()
            .is_some_and(|expiry| expiry > now)
        && ticket["ticket"].is_string()
        && ticket["directory"].is_string()
        && ticket["instanceID"].is_string())
}

async fn desktop_registered(path: &Path, signal: &AbortSignal) -> ExecutorResult<bool> {
    let deadline = tokio::time::sleep(Duration::from_secs(10));
    tokio::pin!(deadline);
    while handoff_pending(path).await? {
        if discover(path).await?.is_some() {
            return Ok(true);
        }
        tokio::select! {
            () = signal.token().cancelled() => return Err(signal.abort_reason().into()),
            () = &mut deadline => return Err(error("Error", "OpenCode Desktop is handing over terminals. Wait for its restart to finish and retry.")),
            () = tokio::time::sleep(Duration::from_millis(100)) => {}
        }
    }
    Ok(discover(path).await?.is_some())
}

async fn start_contender(
    executable: &OsStr,
    path: &Path,
    signal: &AbortSignal,
) -> ExecutorResult<()> {
    let hostname = cli(executable, &["service", "get", "hostname"], signal).await?;
    if !hostname.is_empty()
        && hostname != "localhost"
        && !hostname
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback() || ip.is_unspecified())
    {
        return Err(error(
            "Error",
            "OpenCode service hostname is not local. Configure a loopback address in OpenCode before starting it.",
        ));
    }
    let saved = cli(executable, &["service", "get", "env"], signal).await?;
    let mut environment =
        garcon_js::json::from_str::<std::collections::BTreeMap<String, String>>(&saved)
            .map_err(|_| error("Error", "Invalid saved OpenCode service environment."))?;
    environment.retain(|key, _| {
        !key.eq_ignore_ascii_case("XDG_STATE_HOME")
            && !key.eq_ignore_ascii_case("OPENCODE_PTY_HANDOFF")
    });
    if desktop_registered(path, signal).await? {
        return Ok(());
    }
    signal.throw_if_aborted()?;
    let mut command = Command::new(executable);
    command
        .args(["serve", "--service"])
        .envs(&environment)
        .env_remove("OPENCODE_PTY_HANDOFF")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    command.creation_flags(windows_sys::Win32::System::Threading::DETACHED_PROCESS);
    let mut child = spawn_in_own_session(&mut command)?;
    let mut stderr = child.stderr.take().ok_or("Missing OpenCode error stream")?;
    let diagnostics = tokio::spawn(async move {
        let mut prefix = Vec::new();
        let _ = (&mut stderr).take(1024).read_to_end(&mut prefix).await;
        let _ = tokio::io::copy(&mut stderr, &mut tokio::io::sink()).await;
        prefix
    });
    let deadline = tokio::time::sleep(Duration::from_secs(10));
    tokio::pin!(deadline);
    loop {
        if discover(path).await?.is_some() {
            return Ok(());
        }
        tokio::select! {
            () = signal.token().cancelled() => return Err(signal.abort_reason().into()),
            () = &mut deadline => return Err(error("Error","OpenCode did not register in time. Check Desktop and retry.")),
            status = child.wait() => {
                let status = status?;
                if discover(path).await?.is_some() { return Ok(()); }
                let bytes = tokio::time::timeout(Duration::from_millis(250), diagnostics)
                    .await.ok().and_then(Result::ok).unwrap_or_default();
                if !environment.is_empty() {
                    return Err(error("Error", format!("OpenCode serve --service exited ({status}). Garcon hides the output because it may contain saved settings. Run `opencode serve --service` in a terminal to see the error.")));
                }
                let detail = String::from_utf8_lossy(&bytes).replace(char::is_control, " ");
                return Err(error("Error", format!("OpenCode serve --service exited ({status}): {}", detail.trim())));
            }
            () = tokio::time::sleep(Duration::from_millis(50)) => {}
        }
    }
}

fn service_origin(value: &str) -> ExecutorResult<String> {
    let invalid = || {
        error(
            "Error",
            "OpenCode service must use a local HTTP address. Check the hostname and port in OpenCode Desktop.",
        )
    };
    let url = Url::parse(value).map_err(|_| invalid())?;
    if url.scheme() != "http"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.path() != "/"
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(invalid());
    }
    let host = match url.host() {
        Some(url::Host::Ipv4(ip)) if ip.is_loopback() || ip.is_unspecified() => {
            if ip.is_unspecified() {
                "127.0.0.1".into()
            } else {
                ip.to_string()
            }
        }
        Some(url::Host::Ipv6(ip)) if ip.is_loopback() || ip.is_unspecified() => "[::1]".to_owned(),
        Some(url::Host::Domain("localhost")) => "127.0.0.1".to_owned(),
        _ => return Err(invalid()),
    };
    let port = url
        .port_or_known_default()
        .filter(|port| *port > 0)
        .ok_or_else(invalid)?;
    Ok(format!("http://{host}:{port}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    impl ManagedService {
        pub(crate) async fn attach(
            path: PathBuf,
            url: &str,
            version: &str,
            signal: &AbortSignal,
        ) -> ExecutorResult<Self> {
            let registration = registration(&path).await?;
            signal.throw_if_aborted()?;
            if registration.url != url {
                return Err(error("Error", "OpenCode service registration changed"));
            }
            let service = Self::from_registration(path, registration, version)?;
            service.verify(signal).await?;
            Ok(service)
        }
    }

    #[test]
    fn service_origins_keep_credentials_on_loopback() {
        for (input, expected) in [
            ("http://0.0.0.0:4096", "http://127.0.0.1:4096"),
            ("http://127.0.0.1:4900", "http://127.0.0.1:4900"),
            ("http://[::]:4096", "http://[::1]:4096"),
            ("http://localhost:9123", "http://127.0.0.1:9123"),
        ] {
            assert_eq!(service_origin(input).unwrap(), expected);
        }
        for input in [
            "http://example.com:4096",
            "http://user@127.0.0.1",
            "http://localhost:0",
            "http://localhost/path",
            "https://localhost:4096",
            "http://127.0.0.1?key=x",
        ] {
            assert!(service_origin(input).is_err(), "{input}");
        }
    }
}

#[cfg(all(test, unix))]
mod connection_tests;
