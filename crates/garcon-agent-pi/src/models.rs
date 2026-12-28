use std::{
    cell::{Cell, RefCell},
    ffi::OsStr,
    io,
    process::{ExitStatus, Stdio},
    rc::Rc,
    time::Duration,
};

use futures::{FutureExt, future::LocalBoxFuture};
#[cfg(unix)]
use garcon_agents_common::lifecycle::process_control::{
    TerminationSignal, signal_group, spawn_with_child_path,
};
#[cfg(windows)]
use garcon_agents_common::lifecycle::process_group::{ProcessGroupChild, warn_sweep_failure};
use garcon_agents_common::{
    execution::admission::check_signal,
    lifecycle::process_control::probe_executable_async,
    shared::shared_probe::{InFlightProbes, SharedProbe, shared_probe, wait_unless_aborted},
    spawn_failure::spawn_failure_async,
};
use garcon_base::errors::{ErrorInput, abort_error};
use garcon_contract::agents::AgentModelOption;
use garcon_interface::{
    diagnostics::{has_node_error_code, is_timeout_error},
    model_discovery_error::ModelDiscoveryUnavailableError,
    resources::ExecutorResult,
};
use garcon_js::{Clock, SystemClock, trim, trim_end, utf16};
use indexmap::IndexMap;
#[cfg(unix)]
use tokio::process::Child;
use tokio::{
    io::{AsyncRead, AsyncReadExt},
    time::sleep,
};
use tokio_util::sync::CancellationToken;

use crate::{cli::build_pi_cli_env, config::PiConfig, process_lifecycle::exit_code};

const EMPTY_BANNER: &str = "No models available. Use /login ";
const TABLE_COLUMNS: [&str; 6] = [
    "provider", "model", "context", "max-out", "thinking", "images",
];
const MODEL_CACHE_TTL_MS: i64 = 5 * 60 * 1000;
const MAX_STALE_AGE_MS: i64 = 15 * 60 * 1000;
const DISCOVERY_TIMEOUT_MS: u64 = 20_000;
const DISCOVERY_RETRY_DELAYS_MS: [u64; 3] = [0, 75, 250];
const FAILURE_COOLDOWN_MS: i64 = 15_000;
const MAX_OUTPUT_BYTES: u64 = 4 * 1024 * 1024;
const DISCOVERY: &str = "discovery";

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum PiModelListingError {
    #[error("Unexpected Pi --list-models output. Check the installed Pi CLI version.")]
    Unexpected,
    #[error("Malformed row in Pi --list-models output.")]
    Malformed,
    #[error("Pi reported discovery errors. Check pi --list-models on this executor.")]
    Diagnostics,
}

fn is_table_header(line: &str) -> bool {
    !line.starts_with(' ')
        && !line.ends_with(' ')
        && line
            .split(' ')
            .filter(|word| !word.is_empty())
            .eq(TABLE_COLUMNS)
}

pub fn parse_pi_model_listing(
    stdout: &str,
    stderr: &str,
) -> Result<Vec<AgentModelOption>, PiModelListingError> {
    let mut lines = trim_end(stdout)
        .split('\n')
        .map(|line| line.strip_suffix('\r').unwrap_or(line));
    let header = lines
        .find(|line| is_table_header(line) || line.starts_with(EMPTY_BANNER))
        .ok_or(PiModelListingError::Unexpected)?;
    let rows: Vec<_> = lines.collect();
    if header.starts_with(EMPTY_BANNER)
        && let [provider_help, model_help] = &rows[..]
        && trim_end(provider_help).ends_with("providers.md")
        && trim_end(model_help).ends_with("models.md")
    {
        let diagnostics = stderr.replace("\r\n", "\n");
        let diagnostics = trim(&diagnostics);
        if !diagnostics.is_empty()
            && diagnostics != format!("Warning: {header}\n{provider_help}\n{model_help}")
        {
            return Err(PiModelListingError::Diagnostics);
        }
        return Ok(Vec::new());
    }
    if rows.is_empty() || !is_table_header(header) {
        return Err(PiModelListingError::Unexpected);
    }
    let model_start = header
        .find("model")
        .ok_or(PiModelListingError::Unexpected)? as isize;
    let context_start = header
        .find("context")
        .ok_or(PiModelListingError::Unexpected)? as isize;
    let images_start = header
        .find("images")
        .ok_or(PiModelListingError::Unexpected)? as isize;
    rows.into_iter()
        .map(|row| {
            let provider = trim(utf16::slice(row, 0, Some(model_start)));
            let id = trim(utf16::slice(row, model_start, Some(context_start)));
            let images = trim(utf16::slice(row, images_start, None));
            if provider.is_empty() || id.is_empty() || !matches!(images, "yes" | "no") {
                return Err(PiModelListingError::Malformed);
            }
            let short_id = id.rsplit('/').find(|part| !part.is_empty()).unwrap_or(id);
            Ok(AgentModelOption {
                value: format!("{provider}/{id}"),
                label: format!("{provider}: {short_id}"),
                supports_images: Some(images == "yes"),
                thinking_modes: None,
                is_local: None,
                api_provider_id: None,
                endpoint_id: None,
                raw_model: None,
                protocol: None,
            })
        })
        .collect()
}

pub async fn get_pi_available_models(
    binary: &str,
    signal: &CancellationToken,
) -> ExecutorResult<Vec<AgentModelOption>> {
    check_signal(Some(signal))?;
    let mut env = build_pi_cli_env(Some(&IndexMap::from_iter([(
        "NO_COLOR".to_owned(),
        "1".to_owned(),
    )])));
    env.shift_remove("FORCE_COLOR");
    let path = env.get("PATH").map(OsStr::new);
    wait_unless_aborted(
        async {
            if let Err(error) = probe_executable_async(binary, path).await {
                return Err(spawn_failure_async(binary, error).await);
            }
            Ok(())
        },
        Some(signal),
    )
    .await?;
    check_signal(Some(signal))?;
    discover_models(binary, signal, &env, ["--list-models"]).await
}

async fn discover_models(
    binary: &str,
    signal: &CancellationToken,
    env: &IndexMap<String, String>,
    args: impl IntoIterator<Item = impl AsRef<OsStr>>,
) -> ExecutorResult<Vec<AgentModelOption>> {
    let path = env.get("PATH").map(OsStr::new);
    let configure = |command: &mut tokio::process::Command| {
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
    };
    #[cfg(unix)]
    let launched = spawn_with_child_path(binary, path, configure);
    #[cfg(windows)]
    let launched = match ProcessGroupChild::prepare_with_child_path(binary, path, configure).await {
        Ok(prepared) => {
            check_signal(Some(signal))?;
            prepared.activate().await
        }
        Err(error) => Err(error),
    };
    let mut child = match launched {
        Ok(child) => child,
        Err(error) => {
            return wait_unless_aborted(
                async { Err(spawn_failure_async(binary, error).await) },
                Some(signal),
            )
            .await;
        }
    };
    #[cfg(unix)]
    let (pid, mut stdout, mut stderr, stopped) = (
        child.id(),
        child.stdout.take(),
        child.stderr.take(),
        Cell::new(false),
    );
    #[cfg(windows)]
    let (mut stdout, mut stderr) = (child.take_stdout(), child.take_stderr());
    let output_limit_reached = Cell::new(false);
    let settle = async {
        #[cfg(unix)]
        let observe = async {
            let status = child.wait().await?;
            stop_discovery_process(&mut child, pid, &stopped).await?;
            Ok::<ExitStatus, io::Error>(status)
        };
        #[cfg(windows)]
        let observe = child.reap(warn_sweep_failure);
        tokio::try_join!(
            read_discovery_output(stdout.as_mut(), &output_limit_reached),
            read_discovery_output(stderr.as_mut(), &output_limit_reached),
            observe
        )
    };
    let result: ExecutorResult<(String, String, ExitStatus)> = tokio::select! {
        biased;
        _ = signal.cancelled() => Err(abort_error()),
        settled = settle => settled.map_err(Into::into),
    };
    #[cfg(unix)]
    stop_discovery_process(&mut child, pid, &stopped).await?;
    #[cfg(windows)]
    if result.is_err() {
        child.start_kill()?;
        child.reap(warn_sweep_failure).await?;
    }
    if output_limit_reached.get() {
        check_signal(Some(signal))?;
        #[cfg(unix)]
        let status = child.wait().await?;
        #[cfg(windows)]
        let status = child.reap(warn_sweep_failure).await?;
        return Err(discovery_exit_error(exit_code(status)));
    }
    let (stdout, stderr, status) = result?;
    check_signal(Some(signal))?;
    let code = exit_code(status);
    if code != 0 {
        return Err(discovery_exit_error(code));
    }
    Ok(parse_pi_model_listing(&stdout, &stderr)?)
}

fn discovery_exit_error(code: i32) -> Box<dyn std::error::Error> {
    format!("Pi model discovery failed (exit {code}). Check pi --list-models on this executor.")
        .into()
}

async fn read_discovery_output(
    pipe: Option<impl AsyncRead + Unpin>,
    output_limit_reached: &Cell<bool>,
) -> io::Result<String> {
    let Some(pipe) = pipe else {
        return Ok(String::new());
    };
    let mut bytes = Vec::new();
    pipe.take(MAX_OUTPUT_BYTES + 1)
        .read_to_end(&mut bytes)
        .await?;
    if bytes.len() as u64 > MAX_OUTPUT_BYTES {
        output_limit_reached.set(true);
        return Err(io::Error::other(
            "Pi model discovery output exceeded 4194304 bytes",
        ));
    }
    let text = String::from_utf8_lossy(&bytes);
    Ok(text.strip_prefix('\u{feff}').unwrap_or(&text).to_owned())
}

#[cfg(unix)]
async fn stop_discovery_process(
    child: &mut Child,
    pid: Option<u32>,
    stopped: &Cell<bool>,
) -> io::Result<()> {
    if stopped.replace(true) {
        return Ok(());
    }
    let result = stop_discovery_group(child, pid).await;
    if child.try_wait()?.is_none() {
        child.start_kill()?;
    }
    child.wait().await?;
    result
}

#[cfg(unix)]
async fn stop_discovery_group(_child: &mut Child, pid: Option<u32>) -> io::Result<()> {
    if let Some(pid) = pid.and_then(|pid| i32::try_from(pid).ok())
        && let Err(error) = signal_group(pid, TerminationSignal::Sigkill)
    {
        let input = ErrorInput::Error(&error);
        if !has_node_error_code(input, "ESRCH") && !has_node_error_code(input, "ENOENT") {
            return Err(error);
        }
    }
    Ok(())
}

type DiscoverModels =
    dyn Fn(CancellationToken) -> LocalBoxFuture<'static, ExecutorResult<Vec<AgentModelOption>>>;

#[derive(Clone)]
enum DiscoveryOutcome {
    Models(Vec<AgentModelOption>),
    Unavailable(ModelDiscoveryUnavailableError),
    Aborted,
}

struct State {
    clock: Rc<dyn Clock>,
    discover: Rc<DiscoverModels>,
    cache: RefCell<Option<(i64, Vec<AgentModelOption>)>>,
    failure: RefCell<Option<(i64, ModelDiscoveryUnavailableError)>>,
    inflight: InFlightProbes<DiscoveryOutcome>,
    lifetime: RefCell<CancellationToken>,
}

pub struct PiModelCatalogService(Rc<State>);

impl PiModelCatalogService {
    pub fn new(config: Rc<PiConfig>) -> Self {
        Self::with_discover(
            Rc::new(SystemClock),
            Rc::new(move |signal| {
                let config = config.clone();
                async move { get_pi_available_models(&config.binary()?, &signal).await }
                    .boxed_local()
            }),
        )
    }

    pub fn with_discover(clock: Rc<dyn Clock>, discover: Rc<DiscoverModels>) -> Self {
        Self(Rc::new(State {
            clock,
            discover,
            cache: RefCell::default(),
            failure: RefCell::default(),
            inflight: Rc::default(),
            lifetime: RefCell::default(),
        }))
    }

    fn refresh(&self, lifetime: CancellationToken) -> SharedProbe<DiscoveryOutcome> {
        let state = self.0.clone();
        shared_probe(&self.0.inflight, DISCOVERY, || {
            async move { Ok(state.discover_with_retry(lifetime).await) }.boxed_local()
        })
    }

    pub async fn get_models_strict(
        &self,
        signal: Option<&CancellationToken>,
    ) -> ExecutorResult<Vec<AgentModelOption>> {
        if let Some(signal) = signal {
            check_signal(Some(signal))?;
        }
        let lifetime = self.0.lifetime.borrow().clone();
        check_signal(Some(&lifetime))?;
        let now = self.0.clock.now_ms();
        if let Some((until, models)) = &*self.0.cache.borrow()
            && now < *until
        {
            return Ok(models.clone());
        }
        if let Some((until, error)) = &*self.0.failure.borrow()
            && now < *until
        {
            return Err(error.clone().into());
        }
        let pending = self.refresh(lifetime);
        match wait_unless_aborted(pending, signal).await? {
            DiscoveryOutcome::Models(models) => Ok(models),
            DiscoveryOutcome::Unavailable(error) => Err(error.into()),
            DiscoveryOutcome::Aborted => Err(abort_error()),
        }
    }

    pub async fn get_models(
        &self,
        signal: Option<&CancellationToken>,
    ) -> ExecutorResult<Vec<AgentModelOption>> {
        if let Some(signal) = signal {
            check_signal(Some(signal))?;
        }
        let lifetime = self.0.lifetime.borrow().clone();
        check_signal(Some(&lifetime))?;
        let now = self.0.clock.now_ms();
        let stale = self
            .0
            .cache
            .borrow()
            .as_ref()
            .filter(|(until, models)| {
                now >= *until
                    && now.saturating_sub(*until) < MAX_STALE_AGE_MS - MODEL_CACHE_TTL_MS
                    && !models.is_empty()
            })
            .map(|(_, models)| models.clone());
        if let Some(models) = stale {
            let cooling_down = self
                .0
                .failure
                .borrow()
                .as_ref()
                .is_some_and(|(until, _)| now < *until);
            if !cooling_down {
                drop(self.refresh(lifetime));
            }
            return Ok(models);
        }
        match self.get_models_strict(signal).await {
            Ok(models) => Ok(models),
            Err(error) => {
                if let Some(signal) = signal {
                    check_signal(Some(signal))?;
                }
                check_signal(Some(&self.0.lifetime.borrow()))?;
                Ok(error
                    .downcast_ref::<ModelDiscoveryUnavailableError>()
                    .map_or_else(|| self.0.stale_models(), |error| error.stale_models.clone()))
            }
        }
    }

    pub fn start(&self) {
        if self.0.lifetime.borrow().is_cancelled() {
            self.0.lifetime.replace(CancellationToken::new());
        }
    }

    pub async fn stop(&self) {
        self.0.lifetime.borrow().cancel();
        let running = self.0.inflight.borrow().get(DISCOVERY).cloned();
        if let Some(running) = running {
            let _ = running.await;
        }
        self.0.cache.replace(None);
        self.0.failure.replace(None);
    }
}

impl State {
    fn stale_models(&self) -> Vec<AgentModelOption> {
        let now = self.clock.now_ms();
        self.cache
            .borrow()
            .as_ref()
            .filter(|(until, models)| {
                now.saturating_sub(*until) < MAX_STALE_AGE_MS - MODEL_CACHE_TTL_MS
                    && !models.is_empty()
            })
            .map_or_else(Vec::new, |(_, models)| models.clone())
    }

    async fn discover_with_retry(&self, lifetime: CancellationToken) -> DiscoveryOutcome {
        let signal = lifetime.child_token();
        let timed_out = Cell::new(false);
        let discover = self.attempt_discovery(&signal, &lifetime, &timed_out);
        tokio::pin!(discover);
        tokio::select! {
            result = &mut discover => result,
            _ = sleep(Duration::from_millis(DISCOVERY_TIMEOUT_MS)) => {
                timed_out.set(true);
                signal.cancel();
                discover.await
            }
        }
    }

    async fn attempt_discovery(
        &self,
        signal: &CancellationToken,
        lifetime: &CancellationToken,
        timed_out: &Cell<bool>,
    ) -> DiscoveryOutcome {
        let mut last_error = "undefined".to_owned();
        let mut missing = false;
        for delay in DISCOVERY_RETRY_DELAYS_MS {
            if delay > 0 {
                tokio::select! {
                    _ = signal.cancelled() => (),
                    _ = sleep(Duration::from_millis(delay)) => (),
                }
            }
            let result = match check_signal(Some(signal)) {
                Ok(()) => (self.discover)(signal.clone()).await,
                Err(error) => Err(error),
            };
            if lifetime.is_cancelled() {
                return DiscoveryOutcome::Aborted;
            }
            if timed_out.get() {
                return self.unavailable("The operation timed out.".to_owned(), true);
            }
            match result {
                Ok(models) => {
                    self.cache.replace(Some((
                        self.clock.now_ms().saturating_add(MODEL_CACHE_TTL_MS),
                        models.clone(),
                    )));
                    self.failure.replace(None);
                    return DiscoveryOutcome::Models(models);
                }
                Err(error) => {
                    missing = has_node_error_code(ErrorInput::Error(error.as_ref()), "ENOENT");
                    let invalid_listing = matches!(
                        error.downcast_ref::<PiModelListingError>(),
                        Some(PiModelListingError::Unexpected | PiModelListingError::Malformed)
                    );
                    let timeout_error = is_timeout_error(error.as_ref());
                    last_error = error.to_string();
                    if missing || invalid_listing || timeout_error {
                        break;
                    }
                }
            }
        }
        self.unavailable(last_error, !missing)
    }

    fn unavailable(&self, message: String, cache: bool) -> DiscoveryOutcome {
        let error = ModelDiscoveryUnavailableError::new(message, self.stale_models())
            .with_diagnostic(
                "PiModelDiscoveryUnavailableError",
                "PI_MODEL_DISCOVERY_UNAVAILABLE",
            );
        if cache {
            self.failure.replace(Some((
                self.clock.now_ms().saturating_add(FAILURE_COOLDOWN_MS),
                error.clone(),
            )));
        }
        DiscoveryOutcome::Unavailable(error)
    }
}

#[cfg(windows)]
#[tokio::test]
async fn model_discovery_exit_sweeps_descendants() {
    use garcon_test_doubles::process_tree::TreeProbe;
    let Some(probe) = TreeProbe::bind("models::model_discovery_exit_sweeps_descendants").await
    else {
        return;
    };
    tokio::time::timeout(std::time::Duration::from_secs(25), async {
        let binary = std::env::current_exe()
            .unwrap()
            .into_os_string()
            .into_string()
            .unwrap();

        let env = IndexMap::from(probe.cli_environment());
        let signal = CancellationToken::new();
        let launch = discover_models(&binary, &signal, &env, probe.args());

        let result = probe.observe_cli(launch).await;
        assert!(matches!(
            result.unwrap_err().downcast_ref::<PiModelListingError>(),
            Some(PiModelListingError::Unexpected)
        ));
    })
    .await
    .unwrap();
}
