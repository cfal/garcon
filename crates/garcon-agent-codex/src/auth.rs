use std::{cell::RefCell, ffi::OsStr, io, process::Stdio, rc::Rc, time::Duration};

use crate::app_server::cli_process::spawn_codex_command;
use base64::{
    Engine, alphabet,
    engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig},
};
use garcon_agents_common::shared::shared_probe::{
    InFlightProbes, SharedProbe, shared_probe, wait_unless_aborted,
};
use garcon_agents_common::spawn_failure::spawn_failure_in_async;
use garcon_interface::{
    errors::{AgentIntegrationError, AgentIntegrationErrorCode as Code},
    resources::ExecutorResult,
};
use garcon_js::{
    json::{Opaque, from_slice, from_str},
    path::native as path,
    trim,
};
use indexmap::IndexMap;
use serde::Serialize;
use tokio_util::{sync::CancellationToken, task::TaskTracker};

use crate::{
    app_server::cli::{CODEX_CLI_NOT_FOUND, resolve_codex_cli},
    config::CodexConfig,
    history_profile::check_aborted,
};

const AUTH_STATUS_TIMEOUT: Duration = Duration::from_secs(10);
const AUTH_STATUS_ERROR_OUTPUT_LIMIT: usize = 1_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum CodexAuthKind {
    ApiKey,
    Chatgpt,
    External,
    Unknown,
    None,
}

impl CodexAuthKind {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::ApiKey => "api-key",
            Self::Chatgpt => "chatgpt",
            Self::External => "external",
            Self::Unknown => "unknown",
            Self::None => "none",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CodexAuthStatus {
    pub authenticated: bool,
    pub can_reauth: bool,
    pub label: String,
    pub kind: CodexAuthKind,
}

impl CodexAuthStatus {
    fn new(kind: CodexAuthKind, label: String) -> Self {
        Self {
            authenticated: kind != CodexAuthKind::None,
            can_reauth: !matches!(kind, CodexAuthKind::ApiKey | CodexAuthKind::External),
            label,
            kind,
        }
    }
}

type ProcessEnvironment = Rc<dyn Fn() -> IndexMap<String, String>>;

pub(crate) struct CodexAuthStatusResolver {
    config: CodexConfig,
    probe_timeout: Duration,
    environment: ProcessEnvironment,
    generation: RefCell<Rc<AuthProbeGeneration>>,
    lifetime: RefCell<CancellationToken>,
    pending: TaskTracker,
}

#[derive(Default)]
struct AuthProbeGeneration {
    in_flight: InFlightProbes<CodexAuthStatus>,
    cached: RefCell<Option<CodexAuthStatus>>,
    timed_out: RefCell<Option<AgentIntegrationError>>,
}

impl CodexAuthStatusResolver {
    pub(crate) fn new(config: CodexConfig, probe_timeout: Option<Duration>) -> Self {
        Self::with_environment(
            config,
            probe_timeout,
            Rc::new(super::app_server::cli_process::process_environment),
        )
    }

    fn with_environment(
        config: CodexConfig,
        probe_timeout: Option<Duration>,
        environment: ProcessEnvironment,
    ) -> Self {
        Self {
            config,
            probe_timeout: probe_timeout.unwrap_or(AUTH_STATUS_TIMEOUT),
            environment,
            generation: RefCell::default(),
            lifetime: RefCell::default(),
            pending: TaskTracker::new(),
        }
    }

    pub(crate) fn start(&self) -> ExecutorResult<()> {
        if self.pending.is_closed() {
            if !self.pending.is_empty() {
                return Err("Codex authentication probes are still shutting down.".into());
            }
            self.lifetime.take();
            self.pending.reopen();
        }
        Ok(())
    }

    pub(crate) async fn stop(&self) {
        self.lifetime.borrow().cancel();
        self.invalidate();
        self.pending.close();
        self.pending.wait().await;
    }

    fn check_open(&self, signal: &CancellationToken) -> ExecutorResult<()> {
        check_aborted(signal)?;
        check_aborted(&self.lifetime.borrow())
    }

    pub(crate) async fn current(
        &self,
        signal: &CancellationToken,
    ) -> ExecutorResult<CodexAuthStatus> {
        self.check_open(signal)?;
        let generation = self.generation.borrow().clone();
        if let Some(status) = generation.cached.borrow().clone() {
            return Ok(status);
        }
        wait_unless_aborted(self.probe(&generation), Some(signal)).await
    }

    pub(crate) async fn refresh(
        &self,
        signal: &CancellationToken,
    ) -> ExecutorResult<CodexAuthStatus> {
        self.check_open(signal)?;
        let generation = self.generation.borrow().clone();
        let probe = self.probe(&generation);
        if let Some(error) = generation.timed_out.borrow().clone() {
            return Err(error.into());
        }
        wait_unless_aborted(probe, Some(signal)).await
    }

    pub(crate) fn invalidate(&self) {
        self.generation.take();
    }

    pub(crate) async fn for_exec(
        &self,
        signal: &CancellationToken,
    ) -> ExecutorResult<CodexAuthStatus> {
        self.check_open(signal)?;
        if self.config.codex_api_key()?.is_some() {
            return Ok(CodexAuthStatus::new(CodexAuthKind::ApiKey, String::new()));
        }
        self.current(signal).await
    }

    fn probe(&self, generation: &Rc<AuthProbeGeneration>) -> SharedProbe<CodexAuthStatus> {
        shared_probe(&generation.in_flight, "login status", || {
            generation.cached.take();
            let config = self.config.clone();
            let timeout = self.probe_timeout;
            let environment = self.environment.clone();
            let generation = generation.clone();
            let lifetime = self.lifetime.borrow().clone();
            let pending = self.pending.clone();
            Box::pin(self.pending.track_future(async move {
                let operation =
                    get_auth_status_with_environment(&config, timeout, &pending, || environment());
                let result = wait_unless_aborted(operation, Some(&lifetime)).await;
                let timed_out = result
                    .as_ref()
                    .err()
                    .and_then(|error| error.downcast_ref::<AgentIntegrationError>())
                    .filter(|error| error.code == Code::TIMEOUT)
                    .cloned();
                generation.timed_out.replace(timed_out);
                generation.cached.replace(result.as_ref().ok().cloned());
                result
            }))
        })
    }
}

async fn get_auth_status_with_environment(
    config: &CodexConfig,
    timeout: Duration,
    pending: &TaskTracker,
    environment: impl FnOnce() -> IndexMap<String, String>,
) -> ExecutorResult<CodexAuthStatus> {
    tokio::select! {
        biased;
        () = tokio::time::sleep(timeout) => Err(AgentIntegrationError::new(
            Code::TIMEOUT, format!("Codex authentication check timed out after {}ms.", timeout.as_millis()), true, None,
        ).into()),
        status = resolve_codex_auth_status(config, pending, environment) => status,
    }
}

async fn resolve_codex_auth_status(
    config: &CodexConfig,
    pending: &TaskTracker,
    environment: impl FnOnce() -> IndexMap<String, String>,
) -> ExecutorResult<CodexAuthStatus> {
    use CodexAuthKind as Kind;
    let empty = |kind| CodexAuthStatus::new(kind, String::new());
    if config.openai_base_url()?.is_some() {
        return Ok(empty(Kind::External));
    }
    let configured_key = config.openai_api_key()?.is_some();
    let (code, output) = run_codex_login_status(config, pending, environment)
        .await
        .map_err(|error| {
            if error.is::<AgentIntegrationError>() {
                return error;
            }
            AgentIntegrationError::new(
                Code::PROVIDER_FAILURE,
                format!("Codex login status check failed: {error}"),
                true,
                None,
            )
            .into()
        })?;
    let normalized = output.to_lowercase();
    if code != 0 {
        if normalized.contains("not logged in") {
            return Ok(empty(if configured_key {
                Kind::ApiKey
            } else {
                Kind::None
            }));
        }
        let detail = String::from_utf16_lossy(
            &output
                .encode_utf16()
                .take(AUTH_STATUS_ERROR_OUTPUT_LIMIT)
                .collect::<Vec<_>>(),
        );
        let detail = if detail.is_empty() {
            ".".into()
        } else {
            format!(": {detail}")
        };
        return Err(AgentIntegrationError::new(
            Code::PROVIDER_FAILURE,
            format!("Codex login status exited with code {code}{detail}"),
            true,
            None,
        )
        .into());
    }
    if normalized.contains("logged in using an api key") {
        return Ok(empty(Kind::ApiKey));
    }
    if normalized.contains("logged in using chatgpt") {
        return Ok(CodexAuthStatus::new(
            Kind::Chatgpt,
            read_auth_label(config, pending).await,
        ));
    }
    if configured_key {
        return Ok(empty(Kind::ApiKey));
    }
    Ok(CodexAuthStatus::new(
        Kind::Unknown,
        read_auth_label(config, pending).await,
    ))
}

async fn run_codex_login_status(
    config: &CodexConfig,
    pending: &TaskTracker,
    environment: impl FnOnce() -> IndexMap<String, String>,
) -> ExecutorResult<(i32, String)> {
    let home = config.home()?;
    pending
        .spawn_blocking(move || {
            garcon_base::private_file::directory_builder()
                .recursive(true)
                .create(home)
        })
        .await??;
    let env = effective_codex_environment(config, environment())?;
    let resolved = resolve_codex_cli(env.get("GARCON_CODEX_CLI").map(String::as_str))?;
    login_status_output(&resolved.command, &env, ["login", "status"], pending).await
}

async fn login_status_output(
    binary: &str,
    env: &IndexMap<String, String>,
    args: impl IntoIterator<Item = impl AsRef<OsStr>>,
    pending: &TaskTracker,
) -> ExecutorResult<(i32, String)> {
    let path = env.get("PATH").map(OsStr::new);
    let child = match spawn_codex_command(binary, path, None, |command| {
        command
            .args(args)
            .env_clear()
            .envs(env)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        #[cfg(unix)]
        command.process_group(0);
    })
    .await
    {
        Ok(child) => child,
        Err(error) => {
            let diagnostic_path = path.or_else(|| env.get("Path").map(OsStr::new));
            let error = spawn_failure_in_async(binary, diagnostic_path, error).await;
            return if error.kind() == io::ErrorKind::NotFound {
                Err(AgentIntegrationError::new(
                    Code::PROVIDER_FAILURE,
                    CODEX_CLI_NOT_FOUND,
                    false,
                    None,
                )
                .into())
            } else {
                Err(error.into())
            };
        }
    };
    let (stdout, stderr, code) =
        super::app_server::cli_process::collect_tracked_codex_command(child, pending).await?;
    let output = [trim(&stdout), trim(&stderr)]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("\n");
    Ok((code, output))
}

fn effective_codex_environment(
    config: &CodexConfig,
    mut env: IndexMap<String, String>,
) -> ExecutorResult<IndexMap<String, String>> {
    let api_key = config.openai_api_key()?;
    let base_url = config.openai_base_url()?;
    let codex_api_key = config.codex_api_key()?;
    env.extend(
        [
            ("CODEX_API_KEY", codex_api_key),
            ("OPENAI_API_KEY", api_key),
            ("OPENAI_BASE_URL", base_url),
            ("CODEX_HOME", config.explicit_home()?),
        ]
        .into_iter()
        .filter_map(|(key, value)| Some((key.into(), value?))),
    );
    Ok(env)
}

async fn read_auth_label(config: &CodexConfig, pending: &TaskTracker) -> String {
    let read = async {
        let path = path::join(&[&config.home().ok()?, "auth.json"]);
        let content = pending
            .spawn_blocking(move || std::fs::read(path))
            .await
            .ok()?
            .ok()?;
        let auth: Opaque = from_str(&String::from_utf8_lossy(&content)).ok()?;
        let token = auth["tokens"]["id_token"].as_str()?;
        let payload = token.split('.').nth(1)?.split('=').next()?;
        let mut encoded = payload
            .bytes()
            .filter_map(|byte| match byte {
                b'-' | b'+' => Some(b'-'),
                b'_' | b'/' => Some(b'_'),
                byte if byte.is_ascii_alphanumeric() => Some(byte),
                _ => None,
            })
            .collect::<Vec<_>>();
        if encoded.len() % 4 == 1 {
            encoded.pop();
        }
        const BASE64URL: GeneralPurpose = GeneralPurpose::new(
            &alphabet::URL_SAFE,
            GeneralPurposeConfig::new()
                .with_decode_padding_mode(DecodePaddingMode::Indifferent)
                .with_decode_allow_trailing_bits(true),
        );
        let payload: Opaque = from_slice(&BASE64URL.decode(encoded).ok()?).ok()?;
        payload["email"]
            .as_str()
            .or_else(|| payload["user"].as_str())
            .map(str::to_owned)
    };
    read.await.unwrap_or_default()
}

#[cfg(all(test, unix))]
mod tests;

#[cfg(windows)]
#[tokio::test]
async fn login_status_exit_sweeps_descendants() {
    use garcon_test_doubles::process_tree::TreeProbe;
    let Some(probe) = TreeProbe::bind("auth::login_status_exit_sweeps_descendants").await else {
        return;
    };
    tokio::time::timeout(std::time::Duration::from_secs(25), async {
        let binary = std::env::current_exe()
            .unwrap()
            .into_os_string()
            .into_string()
            .unwrap();

        let env = IndexMap::from(probe.cli_environment());
        let pending = TaskTracker::new();
        let launch = login_status_output(&binary, &env, probe.args(), &pending);

        let result = tokio::task::LocalSet::new()
            .run_until(probe.observe_cli(launch))
            .await;
        assert_eq!(result.unwrap().0, 0);
    })
    .await
    .unwrap();
}

#[cfg(test)]
mod environment_tests {
    use std::rc::Rc;

    use garcon_test_doubles::TestEnvironment;

    use super::*;

    #[test]
    fn passes_codex_home_to_login_environment_only_if_it_is_set() {
        let unset = CodexConfig::new(Rc::new(TestEnvironment::default()));
        assert_eq!(
            effective_codex_environment(&unset, IndexMap::new())
                .unwrap()
                .get("CODEX_HOME"),
            None,
        );

        let spaced_value = "/synthetic/codex auth home ";
        let spaced = CodexConfig::new(Rc::new(TestEnvironment::new([(
            "CODEX_HOME",
            spaced_value,
        )])));
        assert_eq!(
            effective_codex_environment(&spaced, IndexMap::new())
                .unwrap()
                .get("CODEX_HOME")
                .map(String::as_str),
            Some(spaced_value),
        );

        let empty = CodexConfig::new(Rc::new(TestEnvironment::new([("CODEX_HOME", "")])));
        assert_eq!(
            effective_codex_environment(&empty, IndexMap::new())
                .unwrap()
                .get("CODEX_HOME")
                .map(String::as_str),
            Some(""),
        );
    }
}
