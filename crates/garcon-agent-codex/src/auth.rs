use std::{
    cell::{Cell, RefCell},
    error::Error,
    ffi::OsStr,
    io,
    process::Stdio,
    rc::Rc,
    time::Duration,
};

use crate::app_server::cli_process::spawn_codex_command;
use base64::{
    Engine, alphabet,
    engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig},
};
use garcon_agents_common::shared::shared_probe::{shared_probe, wait_unless_aborted, InFlightProbes};
use garcon_base::event_loop::spawn_started;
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
use tokio_util::sync::CancellationToken;

use crate::{
    app_server::cli::{CODEX_CLI_NOT_FOUND, resolve_codex_cli},
    config::CodexConfig,
    history_profile::check_aborted,
};

const AUTH_STATUS_TIMEOUT: Duration = Duration::from_secs(10);
const AUTH_STATUS_ERROR_OUTPUT_LIMIT: usize = 1_000;
const AUTH_PROBE: &str = "codex-auth";

type ProbeEnvironment = Rc<dyn Fn() -> IndexMap<String, String>>;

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

struct AuthProbeState {
    config: CodexConfig,
    cached: RefCell<Option<CodexAuthStatus>>,
    generation: Cell<u64>,
    probe_timeout: Duration,
    environment: ProbeEnvironment,
    inflight: InFlightProbes<CodexAuthStatus>,
    /// A probe already waited out `probe_timeout`. Later reads return that
    /// timeout at once while at most one probe keeps retrying.
    timed_out: Cell<bool>,
}

pub(crate) struct CodexAuthStatusResolver {
    state: Rc<AuthProbeState>,
}

impl CodexAuthStatusResolver {
    pub(crate) fn new(config: CodexConfig, probe_timeout: Option<Duration>) -> Self {
        Self::with_environment(config, probe_timeout, Rc::new(super::app_server::cli_process::process_environment))
    }

    pub(crate) fn with_environment(
        config: CodexConfig,
        probe_timeout: Option<Duration>,
        environment: ProbeEnvironment,
    ) -> Self {
        Self {
            state: Rc::new(AuthProbeState {
                config,
                cached: RefCell::default(),
                generation: Cell::new(0),
                probe_timeout: probe_timeout.unwrap_or(AUTH_STATUS_TIMEOUT),
                environment,
                inflight: Rc::default(),
                timed_out: Cell::new(false),
            }),
        }
    }

    pub(crate) async fn current(
        &self,
        signal: &CancellationToken,
    ) -> ExecutorResult<CodexAuthStatus> {
        check_aborted(signal)?;
        self.current_or_load(signal).await
    }

    async fn current_or_load(&self, signal: &CancellationToken) -> ExecutorResult<CodexAuthStatus> {
        let cached = self.state.cached.borrow().clone();
        match cached {
            Some(status) => Ok(status),
            None => self.load(signal).await,
        }
    }

    pub(crate) async fn refresh(
        &self,
        signal: &CancellationToken,
    ) -> ExecutorResult<CodexAuthStatus> {
        self.invalidate();
        self.load(signal).await
    }

    pub(crate) fn invalidate(&self) {
        self.state.cached.take();
        self.state.generation.set(self.state.generation.get() + 1);
        self.state.timed_out.set(false);
    }

    pub(crate) async fn for_exec(
        &self,
        signal: &CancellationToken,
    ) -> ExecutorResult<CodexAuthStatus> {
        check_aborted(signal)?;
        if self.state.config.codex_api_key()?.is_some() {
            return Ok(CodexAuthStatus::new(CodexAuthKind::ApiKey, String::new()));
        }
        self.current_or_load(signal).await
    }

    async fn load(&self, signal: &CancellationToken) -> ExecutorResult<CodexAuthStatus> {
        if self.state.timed_out.get() {
            kick_auth_retry(&self.state);
            return Err(auth_timeout(self.state.probe_timeout).into());
        }
        let generation = self.state.generation.get();
        let status = auth_probe(&self.state, Some(signal)).await;
        match &status {
            Ok(status) => {
                self.state.timed_out.set(false);
                if self.state.generation.get() == generation {
                    self.state.cached.replace(Some(status.clone()));
                }
            }
            Err(error) if is_auth_timeout(error.as_ref()) && self.state.generation.get() == generation => {
                self.state.timed_out.set(true);
                kick_auth_retry(&self.state);
            }
            Err(_) => {}
        }
        status
    }
}

fn auth_timeout(timeout: Duration) -> AgentIntegrationError {
    AgentIntegrationError::new(
        Code::TIMEOUT,
        format!(
            "Codex authentication check timed out after {}ms.",
            timeout.as_millis()
        ),
        true,
        None,
    )
}

fn is_auth_timeout(error: &(dyn Error + 'static)) -> bool {
    error
        .downcast_ref::<AgentIntegrationError>()
        .is_some_and(|error| error.code == Code::TIMEOUT)
}

fn probe_key(generation: u64) -> String {
    format!("{AUTH_PROBE}-{generation}")
}

fn auth_probe(
    state: &Rc<AuthProbeState>,
    signal: Option<&CancellationToken>,
) -> impl std::future::Future<Output = ExecutorResult<CodexAuthStatus>> {
    let config = state.config.clone();
    let timeout = state.probe_timeout;
    let environment = Rc::clone(&state.environment);
    let signal = signal.cloned();
    let key = probe_key(state.generation.get());
    shared_probe(&state.inflight, &key, move || {
        Box::pin(async move {
            get_auth_status_with_environment(&config, signal.as_ref(), timeout, || environment())
                .await
        })
    })
}

/// One follow-up probe after a timeout. Callers do not wait for it. A result
/// from an older generation (an `invalidate` in between) is dropped.
fn kick_auth_retry(state: &Rc<AuthProbeState>) {
    let generation = state.generation.get();
    if state.inflight.borrow().contains_key(&probe_key(generation)) {
        return;
    }
    let state = Rc::clone(state);
    let probe = auth_probe(&state, None);
    spawn_started(async move {
        match probe.await {
            Ok(status) if state.generation.get() == generation => {
                state.timed_out.set(false);
                state.cached.replace(Some(status));
            }
            Err(error) if is_auth_timeout(error.as_ref()) && state.generation.get() == generation => {
                state.timed_out.set(true);
            }
            Err(_) if state.generation.get() == generation => {
                state.timed_out.set(false);
            }
            _ => {}
        }
    });
}

pub(crate) async fn get_codex_auth_status(
    config: &CodexConfig,
    signal: Option<&CancellationToken>,
    timeout: Duration,
) -> ExecutorResult<CodexAuthStatus> {
    get_auth_status_with_environment(
        config,
        signal,
        timeout,
        super::app_server::cli_process::process_environment,
    )
    .await
}

async fn get_auth_status_with_environment(
    config: &CodexConfig,
    signal: Option<&CancellationToken>,
    timeout: Duration,
    environment: impl FnOnce() -> IndexMap<String, String>,
) -> ExecutorResult<CodexAuthStatus> {
    let read = async {
        tokio::select! {
            biased;
            () = tokio::time::sleep(timeout) => Err(AgentIntegrationError::new(
                Code::TIMEOUT, format!("Codex authentication check timed out after {}ms.", timeout.as_millis()), true, None,
            ).into()),
            status = resolve_codex_auth_status(config, environment) => status,
        }
    };
    wait_unless_aborted(read, signal).await
}

async fn resolve_codex_auth_status(
    config: &CodexConfig,
    environment: impl FnOnce() -> IndexMap<String, String>,
) -> ExecutorResult<CodexAuthStatus> {
    use CodexAuthKind as Kind;
    let empty = |kind| CodexAuthStatus::new(kind, String::new());
    if config.openai_base_url()?.is_some() {
        return Ok(empty(Kind::External));
    }
    let configured_key = config.openai_api_key()?.is_some();
    let (code, output) = run_codex_login_status(config, environment)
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
            read_auth_label(config).await,
        ));
    }
    if configured_key {
        return Ok(empty(Kind::ApiKey));
    }
    Ok(CodexAuthStatus::new(
        Kind::Unknown,
        read_auth_label(config).await,
    ))
}

async fn run_codex_login_status(
    config: &CodexConfig,
    environment: impl FnOnce() -> IndexMap<String, String>,
) -> ExecutorResult<(i32, String)> {
    garcon_base::private_file::async_directory_builder()
        .recursive(true)
        .create(config.home()?)
        .await?;
    let env = effective_codex_environment(config, environment())?;
    let resolved = resolve_codex_cli(env.get("GARCON_CODEX_CLI").map(String::as_str))?;
    login_status_output(&resolved.command, &env, ["login", "status"]).await
}

async fn login_status_output(
    binary: &str,
    env: &IndexMap<String, String>,
    args: impl IntoIterator<Item = impl AsRef<OsStr>>,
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
        super::app_server::cli_process::collect_codex_command(child).await?;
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
            ("CODEX_HOME", Some(config.home()?)),
        ]
        .into_iter()
        .filter_map(|(key, value)| Some((key.into(), value?))),
    );
    Ok(env)
}

async fn read_auth_label(config: &CodexConfig) -> String {
    let read = async {
        let path = path::join(&[&config.home().ok()?, "auth.json"]);
        let content = tokio::fs::read(&path).await.ok()?;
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
        let launch = login_status_output(&binary, &env, probe.args());

        let result = probe.observe_cli(launch).await;
        assert_eq!(result.unwrap().0, 0);
    })
    .await
    .unwrap();
}
