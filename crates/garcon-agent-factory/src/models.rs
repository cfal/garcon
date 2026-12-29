use std::{
    cell::{Cell, RefCell},
    process::Stdio,
    rc::Rc,
    sync::LazyLock,
    time::Duration,
};

use futures::{FutureExt, future::LocalBoxFuture};
use garcon_agents_common::{
    execution::admission::check_signal,
    lifecycle::{
        command_runner::{decode_output, exit_code},
        process_group::{ProcessGroupChild, warn_sweep_failure},
    },
    shared::shared_probe::{InFlightProbes, SharedProbe, shared_probe, wait_unless_aborted},
};
use garcon_base::event_loop::microtask_hop;
use garcon_contract::{agents::AgentModelOption, models::FACTORY_MODELS};
use garcon_interface::resources::ExecutorResult;
use garcon_js::{Clock, trim};
use indexmap::IndexMap;
use regex::Regex;
use tokio::process::Command;
use tokio_util::sync::CancellationToken;

use crate::{
    config::FactoryConfig, env::build_factory_cli_env,
    model_id::infer_factory_model_supports_images,
};

const MODEL_CACHE_TTL_MS: i64 = 5 * 60 * 1000;
const MAX_STALE_AGE_MS: i64 = 15 * 60 * 1000;
const FAILURE_COOLDOWN_MS: i64 = 15_000;
const FACTORY_HELP_TIMEOUT: Duration = Duration::from_secs(10);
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
    let output = ProcessGroupChild::spawn(command)
        .await?
        .wait_with_output_timeout(
            timeout,
            FACTORY_HELP_TERM_GRACE,
            FACTORY_HELP_REAP_TIMEOUT,
            warn_sweep_failure,
        )
        .await?;
    Ok(decode_output(
        exit_code(output.status),
        &output.stdout,
        &output.stderr,
        "Factory help",
    )?)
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

fn parse_factory_help_output(raw: &str) -> Option<FactoryHelpCatalog> {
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
        return None;
    }
    Some(FactoryHelpCatalog {
        default_model,
        options,
        reasoning_by_label,
    })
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

#[derive(Clone, Copy, PartialEq, Eq)]
enum LoadPolicy {
    Ordinary,
    Forced,
    Metadata,
}

struct State {
    clock: Rc<dyn Clock>,
    read_help: Rc<ReadFactoryHelp>,
    cached: RefCell<Option<CachedCatalog>>,
    failure_retry_at: Cell<Option<i64>>,
    probes: InFlightProbes<DiscoveryOutcome>,
}

impl State {
    fn cached_within(&self, max_age_ms: i64) -> Option<CachedCatalog> {
        let now = self.clock.now_ms();
        self.cached
            .borrow()
            .as_ref()
            .filter(|cached| now.saturating_sub(cached.fetched_at) < max_age_ms)
            .cloned()
    }

    fn cooling_down(&self) -> bool {
        self.failure_retry_at
            .get()
            .is_some_and(|retry_at| self.clock.now_ms() < retry_at)
    }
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
            failure_retry_at: Cell::default(),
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
                    Ok(output) => match parse_factory_help_output(&output) {
                        Some(help) => {
                            let catalog = merge_factory_models(help);
                            state.cached.replace(Some(CachedCatalog {
                                catalog: catalog.clone(),
                                fetched_at: state.clock.now_ms(),
                            }));
                            state.failure_retry_at.set(None);
                            DiscoveryOutcome::Healthy(catalog)
                        }
                        None => {
                            state.failure_retry_at.set(Some(
                                state.clock.now_ms().saturating_add(FAILURE_COOLDOWN_MS),
                            ));
                            DiscoveryOutcome::Unavailable
                        }
                    },
                    Err(_) => {
                        state.failure_retry_at.set(Some(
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

    async fn load_catalog(
        &self,
        policy: LoadPolicy,
        signal: Option<&CancellationToken>,
    ) -> ExecutorResult<FactoryModelCatalog> {
        check_signal(signal)?;
        if policy != LoadPolicy::Forced {
            if let Some(cached) = self.0.cached_within(MODEL_CACHE_TTL_MS) {
                return Ok(cached.catalog);
            }
            if self.0.cooling_down() {
                return Ok(self.available_catalog(DiscoveryOutcome::Unavailable));
            }
            if policy == LoadPolicy::Ordinary
                && let Some(cached) = self.0.cached_within(MAX_STALE_AGE_MS)
            {
                drop(self.refresh());
                return Ok(cached.catalog);
            }
        }
        match wait_unless_aborted(self.refresh(), signal).await? {
            DiscoveryOutcome::Healthy(catalog) => Ok(catalog),
            DiscoveryOutcome::Unavailable if policy == LoadPolicy::Forced => {
                Ok(build_fallback_catalog())
            }
            DiscoveryOutcome::Unavailable => {
                Ok(self.available_catalog(DiscoveryOutcome::Unavailable))
            }
        }
    }

    pub async fn get_catalog_with_signal(
        &self,
        force_refresh: bool,
        signal: Option<&CancellationToken>,
    ) -> ExecutorResult<FactoryModelCatalog> {
        self.load_catalog(
            if force_refresh {
                LoadPolicy::Forced
            } else {
                LoadPolicy::Ordinary
            },
            signal,
        )
        .await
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
        Ok(self
            .load_catalog(LoadPolicy::Metadata, None)
            .await?
            .metadata
            .shift_remove(model))
    }
}

#[cfg(test)]
mod tests;
