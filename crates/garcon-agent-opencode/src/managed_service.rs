use std::{
    ffi::OsStr,
    path::{Path, PathBuf},
    process::Stdio,
};

use base64::{Engine, engine::general_purpose::STANDARD};
use garcon_contract::provider_proxy::ProviderProxyPolicy;
use garcon_interface::{abort_signal::AbortSignal, resources::ExecutorResult};
use garcon_outbound::provider_http::{self, Method, header};
use serde::Deserialize;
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
        let url = cli(executable, &["service", "start"], signal).await?;
        Self::attach(path, &url, version, signal).await
    }

    pub(crate) async fn attach(
        path: PathBuf,
        url: &str,
        version: &str,
        signal: &AbortSignal,
    ) -> ExecutorResult<Self> {
        let registration = registration(&path).await?;
        signal.throw_if_aborted()?;
        if registration.version != version {
            return Err(error(
                "Error",
                format!(
                    "The running OpenCode service must be version {version}. Restart it with the required version."
                ),
            ));
        }
        if registration.url != url
            || registration.id.is_empty()
            || registration.pid <= 1
            || registration.password.is_empty()
        {
            return Err(error("Error", "Invalid OpenCode service registration"));
        }
        let base_url = service_origin(url)?;
        let mut authorization = header::HeaderValue::from_str(&format!(
            "Basic {}",
            STANDARD.encode(format!("opencode:{}", registration.password))
        ))?;
        authorization.set_sensitive(true);
        let service = Self {
            path,
            registration,
            base_url,
            authorization,
            disconnected: CancellationToken::new(),
        };
        service.verify(signal).await?;
        Ok(service)
    }

    pub(crate) async fn verify(&self, signal: &AbortSignal) -> ExecutorResult<()> {
        signal.throw_if_aborted()?;
        let mut headers = header::HeaderMap::new();
        headers.insert(header::AUTHORIZATION, self.authorization.clone());
        let url = format!("{}/api/info", self.base_url);
        let response = tokio::select! {
            biased;
            () = signal.token().cancelled() => return Err(signal.abort_reason().into()),
            response = provider_http::send_with_proxy(
                &ProviderProxyPolicy::Direct, Method::GET, &url, headers, None,
            ) => response?,
        };
        if !response.status().is_success() {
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
        signal.throw_if_aborted()
    }

    pub(crate) async fn check_registration(&self) -> ExecutorResult<()> {
        let current = registration(&self.path).await;
        if self.disconnected.is_cancelled()
            || !current.is_ok_and(|current| current == self.registration)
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

async fn registration(path: &Path) -> ExecutorResult<Registration> {
    let bytes = tokio::fs::read(path).await?;
    garcon_js::json::from_slice(&bytes)
        .map_err(|_| error("Error", "Invalid OpenCode service registration"))
}

fn service_origin(value: &str) -> ExecutorResult<String> {
    let invalid = || error("Error", "OpenCode service must use a local HTTP address");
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
