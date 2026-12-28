use std::{cell::RefCell, io, process::Stdio, rc::Rc, sync::LazyLock, time::Duration};

use futures::{FutureExt, future::LocalBoxFuture};
#[cfg(unix)]
use garcon_agents_common::lifecycle::process_control::{TerminationSignal, signal_group};
use garcon_agents_common::{
    execution::admission::check_signal,
    lifecycle::process_group::{ProcessGroupChild, warn_sweep_failure},
    shared::shared_probe::{InFlightProbes, SharedProbe, shared_probe, wait_unless_aborted},
};
use garcon_base::event_loop::microtask_hop;
use garcon_contract::{agents::AgentModelOption, models::FACTORY_MODELS};
use garcon_interface::resources::ExecutorResult;
use garcon_js::{Clock, trim};
use indexmap::IndexMap;
use regex::Regex;
#[cfg(unix)]
use std::cell::Cell;
use tokio::{io::AsyncReadExt, process::Command, time::sleep};
use tokio_util::sync::CancellationToken;

use crate::{
    config::FactoryConfig, env::build_factory_cli_env,
    model_id::infer_factory_model_supports_images,
};

const MODEL_CACHE_TTL_MS: i64 = 5 * 60 * 1000;
const MAX_STALE_AGE_MS: i64 = 15 * 60 * 1000;
const FAILURE_COOLDOWN_MS: i64 = 15_000;
const FACTORY_HELP_TIMEOUT: Duration = Duration::from_secs(10);
#[cfg(unix)]
const FACTORY_HELP_TERM_GRACE: Duration = Duration::from_millis(500);
const FACTORY_HELP_REAP_TIMEOUT: Duration = Duration::from_secs(1);
const DISCOVERY: &str = "catalog";

#[derive(Clone)]
pub struct FactoryModelMetadata {
    pub supports_images: bool,
    pub reasoning_efforts: Option<Vec<String>>,
}

#[derive(Clone)]
pub struct FactoryModelCatalog {
    pub default_model: String,
    pub metadata: IndexMap<String, FactoryModelMetadata>,
    pub options: Vec<AgentModelOption>,
}

struct FactoryHelpCatalog {
    default_model: String,
    options: Vec<(String, String)>,
    reasoning_by_label: IndexMap<String, Vec<String>>,
}

fn model_option(value: String, label: String, supports_images: Option<bool>) -> AgentModelOption {
    AgentModelOption {
        value,
        label,
        supports_images,
        thinking_modes: None,
        is_local: None,
        api_provider_id: None,
        endpoint_id: None,
        raw_model: None,
        protocol: None,
    }
}

fn build_fallback_catalog() -> FactoryModelCatalog {
    let mut metadata = IndexMap::new();
    let options = FACTORY_MODELS
        .options
        .iter()
        .map(|option| {
            metadata.insert(
                option.value.to_owned(),
                FactoryModelMetadata {
                    supports_images: option.supports_images.unwrap_or(false),
                    reasoning_efforts: None,
                },
            );
            model_option(
                option.value.to_owned(),
                option.label.to_owned(),
                option.supports_images,
            )
        })
        .collect();
    FactoryModelCatalog {
        default_model: FACTORY_MODELS.default.to_owned(),
        metadata,
        options,
    }
}

async fn read_factory_help_output(
    config: &FactoryConfig,
    timeout: Duration,
) -> ExecutorResult<String> {
    let mut command = Command::new(config.binary()?);
    command
        .args(["exec", "--help"])
        .env_clear()
        .envs(build_factory_cli_env(false, None))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(unix)]
    command.kill_on_drop(true);
    let mut child = ProcessGroupChild::spawn(command).await?;
    #[cfg(unix)]
    let pid = Cell::new(Some(child.pid()));
    #[cfg(windows)]
    let kill_on_timeout = child.unwind_guard();
    let mut stdout = child
        .take_stdout()
        .ok_or_else(|| io::Error::other("Factory help stdout pipe is unavailable"))?;
    let mut stderr = child
        .take_stderr()
        .ok_or_else(|| io::Error::other("Factory help stderr pipe is unavailable"))?;
    let mut out = Vec::new();
    let mut err = Vec::new();
    #[cfg(unix)]
    let completed_pid = &pid;
    let completion = async move {
        tokio::try_join!(
            async {
                let status = child.reap(warn_sweep_failure).await;
                #[cfg(unix)]
                completed_pid.set(None);
                status
            },
            stdout.read_to_end(&mut out),
            stderr.read_to_end(&mut err),
        )
        .map(|(status, _, _)| (status, out, err))
    };
    tokio::pin!(completion);
    let (status, out, err) = tokio::select! {
        biased;
        result = &mut completion => result?,
        _ = sleep(timeout) => {
            #[cfg(unix)]
            {
                signal_factory_help(&pid, TerminationSignal::Sigterm);
                tokio::select! {
                    biased;
                    _ = &mut completion => {}
                    _ = sleep(FACTORY_HELP_TERM_GRACE) => {
                        signal_factory_help(&pid, TerminationSignal::Sigkill);
                        let _ = tokio::time::timeout(FACTORY_HELP_REAP_TIMEOUT, &mut completion).await;
                    }
                }
            }
            #[cfg(windows)]
            {
                drop(kill_on_timeout);
                let _ = tokio::time::timeout(FACTORY_HELP_REAP_TIMEOUT, &mut completion).await;
            }
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                format!("Factory help timed out after {} ms", timeout.as_millis()),
            ).into());
        }
    };
    let stdout = String::from_utf8_lossy(&out);
    let stdout = stdout.strip_prefix('\u{feff}').unwrap_or(&stdout);
    if !status.success() {
        let stderr = String::from_utf8_lossy(&err);
        let stderr = stderr.strip_prefix('\u{feff}').unwrap_or(&stderr);
        let details = trim(if stderr.is_empty() { stdout } else { stderr });
        let code = exit_code(status);
        return Err(if details.is_empty() {
            format!("Factory help failed with code {code}")
        } else {
            format!("Factory help failed with code {code}: {details}")
        }
        .into());
    }
    Ok(stdout.to_owned())
}

#[cfg(unix)]
fn signal_factory_help(pid: &Cell<Option<u32>>, signal: TerminationSignal) {
    if let Some(pid) = pid.get().and_then(|pid| i32::try_from(pid).ok()) {
        let _ = signal_group(pid, signal);
    }
}

fn exit_code(status: std::process::ExitStatus) -> i32 {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(signal) = status.signal() {
            return 128 + signal;
        }
    }
    status.code().unwrap_or(1)
}

static MODEL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"^[\s\x{FEFF}--\x{85}]{2}([^\s\x{FEFF}--\x{85}]+)[\s\x{FEFF}--\x{85}]{2,}",
        r"([^\n\r\x{2028}\x{2029}]+?)[\s\x{FEFF}--\x{85}]*$",
    ))
    .expect("model listing pattern")
});
static DETAILS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"^[\s\x{FEFF}--\x{85}]{2}- ([^\n\r\x{2028}\x{2029}]+?): supports reasoning: (Yes|No); ",
        r"supported: \[([^\n\r\x{2028}\x{2029}]*?)\]; default: ([^\n\r\x{2028}\x{2029}]+)",
        r"[\s\x{FEFF}--\x{85}]*$",
    ))
    .expect("model details pattern")
});
static DEFAULT_TAG: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\((?i-u:default)\)[\s\x{FEFF}--\x{85}]*$").expect("model default pattern")
});
static LABEL_DEFAULT_TAG: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"[\s\x{FEFF}--\x{85}]+\((?i-u:default)\)[\s\x{FEFF}--\x{85}]*$")
        .expect("labeled default pattern")
});

enum Section {
    Models,
    Details,
}

fn parse_factory_help_output(raw: &str) -> FactoryHelpCatalog {
    let mut options = Vec::new();
    let mut reasoning_by_label = IndexMap::new();
    let mut default_model = FACTORY_MODELS.default.to_owned();
    let mut section = None;
    for line in raw.split('\n') {
        if line.starts_with("Available Models:") || line.starts_with("Custom Models:") {
            section = Some(Section::Models);
            continue;
        }
        if line.starts_with("Model details:") {
            section = Some(Section::Details);
            continue;
        }
        match section {
            Some(Section::Models) => {
                let fields = MODEL
                    .captures(line)
                    .and_then(|entry| Some((entry.get(1)?.as_str(), entry.get(2)?.as_str())));
                if let Some((value, raw_label)) = fields {
                    let label = LABEL_DEFAULT_TAG
                        .find(raw_label)
                        .map_or(raw_label, |tag| &raw_label[..tag.start()]);
                    if DEFAULT_TAG.is_match(raw_label) {
                        default_model = value.to_owned();
                    }
                    options.push((value.to_owned(), trim(label).to_owned()));
                } else if !options.is_empty() && trim(line).is_empty() {
                    section = None;
                }
            }
            Some(Section::Details) => {
                let fields = DETAILS
                    .captures(line)
                    .and_then(|entry| Some((entry.get(1)?.as_str(), entry.get(3)?.as_str())));
                if let Some((label, supported)) = fields {
                    reasoning_by_label.insert(
                        trim(label).to_owned(),
                        supported
                            .split(',')
                            .map(trim)
                            .filter(|effort| !effort.is_empty())
                            .map(str::to_owned)
                            .collect(),
                    );
                } else if !reasoning_by_label.is_empty() && trim(line).is_empty() {
                    section = None;
                }
            }
            None => {}
        }
    }
    if options.is_empty() {
        options.extend(
            FACTORY_MODELS
                .options
                .iter()
                .map(|entry| (entry.value.to_owned(), entry.label.to_owned())),
        );
    }
    FactoryHelpCatalog {
        default_model,
        options,
        reasoning_by_label,
    }
}

fn merge_factory_models(help: FactoryHelpCatalog) -> FactoryModelCatalog {
    let mut metadata = IndexMap::new();
    let options: Vec<_> = help
        .options
        .into_iter()
        .map(|(value, label)| {
            let supports_images = FACTORY_MODELS
                .options
                .iter()
                .find(|entry| entry.value == value)
                .map_or_else(
                    || infer_factory_model_supports_images(&value),
                    |entry| entry.supports_images.unwrap_or(false),
                );
            metadata.insert(
                value.clone(),
                FactoryModelMetadata {
                    supports_images,
                    reasoning_efforts: Some(
                        help.reasoning_by_label
                            .get(&label)
                            .cloned()
                            .unwrap_or_default(),
                    ),
                },
            );
            model_option(value, label, Some(supports_images))
        })
        .collect();
    let default_model = if options
        .iter()
        .any(|option| option.value == help.default_model)
    {
        help.default_model
    } else {
        FACTORY_MODELS.default.to_owned()
    };
    FactoryModelCatalog {
        default_model,
        metadata,
        options,
    }
}

type ReadFactoryHelp = dyn Fn() -> LocalBoxFuture<'static, ExecutorResult<String>>;

#[derive(Clone)]
struct CachedCatalog {
    catalog: FactoryModelCatalog,
    fetched_at: i64,
}

#[derive(Clone)]
enum DiscoveryOutcome {
    Healthy(FactoryModelCatalog),
    Unavailable,
}

struct State {
    clock: Rc<dyn Clock>,
    read_help: Rc<ReadFactoryHelp>,
    cached: RefCell<Option<CachedCatalog>>,
    failure_retry_at: RefCell<Option<i64>>,
    probes: InFlightProbes<DiscoveryOutcome>,
}

pub struct FactoryModelCatalogService(Rc<State>);

impl FactoryModelCatalogService {
    pub fn new(config: Rc<FactoryConfig>, clock: Rc<dyn Clock>) -> Self {
        let read_help = Rc::new(move || {
            let config = config.clone();
            async move { read_factory_help_output(&config, FACTORY_HELP_TIMEOUT).await }
                .boxed_local()
        });
        Self::with_read_help(clock, read_help)
    }

    fn with_read_help(clock: Rc<dyn Clock>, read_help: Rc<ReadFactoryHelp>) -> Self {
        Self(Rc::new(State {
            clock,
            read_help,
            cached: RefCell::default(),
            failure_retry_at: RefCell::default(),
            probes: Rc::default(),
        }))
    }

    fn refresh(&self) -> SharedProbe<DiscoveryOutcome> {
        let state = self.0.clone();
        shared_probe(&self.0.probes, DISCOVERY, || {
            async move {
                let loaded = (state.read_help)().await;
                microtask_hop().await;
                let outcome = match loaded {
                    Ok(output) => {
                        let catalog = merge_factory_models(parse_factory_help_output(&output));
                        state.cached.replace(Some(CachedCatalog {
                            catalog: catalog.clone(),
                            fetched_at: state.clock.now_ms(),
                        }));
                        state.failure_retry_at.replace(None);
                        DiscoveryOutcome::Healthy(catalog)
                    }
                    Err(_) => {
                        state.failure_retry_at.replace(Some(
                            state.clock.now_ms().saturating_add(FAILURE_COOLDOWN_MS),
                        ));
                        DiscoveryOutcome::Unavailable
                    }
                };
                Ok(outcome)
            }
            .boxed_local()
        })
    }

    fn available_catalog(&self, outcome: DiscoveryOutcome) -> FactoryModelCatalog {
        match outcome {
            DiscoveryOutcome::Healthy(catalog) => catalog,
            DiscoveryOutcome::Unavailable => self
                .0
                .cached
                .borrow()
                .as_ref()
                .filter(|cached| {
                    self.0.clock.now_ms().saturating_sub(cached.fetched_at) < MAX_STALE_AGE_MS
                })
                .map_or_else(build_fallback_catalog, |cached| cached.catalog.clone()),
        }
    }

    pub async fn get_catalog(&self, force_refresh: bool) -> ExecutorResult<FactoryModelCatalog> {
        self.get_catalog_with_signal(force_refresh, None).await
    }

    pub async fn get_catalog_with_signal(
        &self,
        force_refresh: bool,
        signal: Option<&CancellationToken>,
    ) -> ExecutorResult<FactoryModelCatalog> {
        check_signal(signal)?;
        let now = self.0.clock.now_ms();
        let cached = self.0.cached.borrow().clone();
        if !force_refresh {
            if let Some(cached) = cached
                .as_ref()
                .filter(|cached| now.saturating_sub(cached.fetched_at) < MODEL_CACHE_TTL_MS)
            {
                return Ok(cached.catalog.clone());
            }
            let cooling_down = self
                .0
                .failure_retry_at
                .borrow()
                .as_ref()
                .is_some_and(|retry_at| now < *retry_at);
            if cooling_down {
                return Ok(cached
                    .filter(|cached| now.saturating_sub(cached.fetched_at) < MAX_STALE_AGE_MS)
                    .map_or_else(build_fallback_catalog, |cached| cached.catalog));
            }
            let refreshing = self.refresh();
            if let Some(cached) =
                cached.filter(|cached| now.saturating_sub(cached.fetched_at) < MAX_STALE_AGE_MS)
            {
                drop(refreshing);
                return Ok(cached.catalog);
            }
            let outcome = wait_unless_aborted(refreshing, signal).await?;
            return Ok(self.available_catalog(outcome));
        }
        match wait_unless_aborted(self.refresh(), signal).await? {
            DiscoveryOutcome::Healthy(catalog) => Ok(catalog),
            DiscoveryOutcome::Unavailable => Ok(build_fallback_catalog()),
        }
    }

    pub async fn get_models_with_signal(
        &self,
        force_refresh: bool,
        signal: Option<&CancellationToken>,
    ) -> ExecutorResult<Vec<AgentModelOption>> {
        Ok(self
            .get_catalog_with_signal(force_refresh, signal)
            .await?
            .options)
    }

    pub async fn get_model_metadata(
        &self,
        model: &str,
    ) -> ExecutorResult<Option<FactoryModelMetadata>> {
        if model.is_empty() {
            return Ok(None);
        }
        let now = self.0.clock.now_ms();
        if let Some(cached) = self
            .0
            .cached
            .borrow()
            .as_ref()
            .filter(|cached| now.saturating_sub(cached.fetched_at) < MODEL_CACHE_TTL_MS)
        {
            return Ok(cached.catalog.metadata.get(model).cloned());
        }
        let cooling_down = self
            .0
            .failure_retry_at
            .borrow()
            .as_ref()
            .is_some_and(|retry_at| now < *retry_at);
        if cooling_down {
            return Ok(self
                .available_catalog(DiscoveryOutcome::Unavailable)
                .metadata
                .shift_remove(model));
        }
        let outcome = wait_unless_aborted(self.refresh(), None).await?;
        Ok(self.available_catalog(outcome).metadata.shift_remove(model))
    }
}

#[cfg(test)]
mod tests;
