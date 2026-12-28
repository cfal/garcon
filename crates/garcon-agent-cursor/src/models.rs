use std::{
    cell::{Cell, RefCell},
    collections::HashSet,
    rc::Rc,
    sync::LazyLock,
    time::Duration,
};

use futures::{FutureExt, future::LocalBoxFuture};
use garcon_agents_common::{
    execution::admission::check_signal,
    shared::shared_probe::{InFlightProbes, SharedProbe, shared_probe, wait_unless_aborted},
};
use garcon_base::log::AgentLogger;
use garcon_contract::agents::AgentModelOption;
use garcon_interface::resources::ExecutorResult;
use garcon_js::{Clock, trim};
use indexmap::IndexMap;
use regex::Regex;
use serde_json::json;
use tokio_util::sync::CancellationToken;

use crate::{cli_process, config::CursorConfig};

const MODEL_CACHE_TTL_MS: i64 = 5 * 60 * 1000;
const MAX_STALE_AGE_MS: i64 = 15 * 60 * 1000;
const FAILURE_COOLDOWN_MS: i64 = 15_000;
const DISCOVERY: &str = "catalog";
const DISCOVERY_TIMEOUT: Duration = Duration::from_secs(10);

fn title_case(value: &str) -> String {
    if value == "auto" {
        return "Auto".into();
    }
    value
        .split(['-', '_', '/'])
        .filter(|part| !part.is_empty())
        .map(|part| {
            let mut characters = part.chars();
            characters.next().map_or_else(String::new, |first| {
                first.to_uppercase().chain(characters).collect()
            })
        })
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn parse_cursor_models_output(output: &str) -> Vec<AgentModelOption> {
    static BULLET: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^[-*][\s\x{FEFF}--\x{85}]+").expect("valid constant model bullet pattern")
    });
    static MODEL: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"^([a-zA-Z0-9][a-zA-Z0-9._:/+-]*)(?:[\s\x{FEFF}--\x{85}]+[-\x{2013}\x{2014}]",
            r"[\s\x{FEFF}--\x{85}]+([^\n\r\x{2028}\x{2029}]+)",
            r"|[\s\x{FEFF}--\x{85}]+\(([^\n\r\x{2028}\x{2029}]+)\))?$",
        ))
        .expect("valid constant model line pattern")
    });
    let mut seen = HashSet::new();
    output
        .split('\n')
        .filter_map(|line| {
            let line = trim(line);
            if line.is_empty() || line.to_ascii_lowercase().contains("no models available") {
                return None;
            }
            let line = BULLET
                .find(line)
                .map_or(line, |bullet| &line[bullet.end()..]);
            let model = MODEL.captures(line)?;
            let value = model.get(1)?.as_str();
            if ["model", "models", "available"]
                .iter()
                .any(|heading| value.eq_ignore_ascii_case(heading))
                || !seen.insert(value)
            {
                return None;
            }
            let label = model
                .get(2)
                .or_else(|| model.get(3))
                .map_or_else(|| title_case(value), |label| trim(label.as_str()).into());
            Some(AgentModelOption {
                value: value.into(),
                label,
                supports_images: Some(false),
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

async fn run_cursor_models(config: &CursorConfig) -> ExecutorResult<String> {
    let output = cli_process::output(config, &["models"], DISCOVERY_TIMEOUT).await?;
    let code = output.exit?;
    if code != 0 {
        let detail = trim(if output.stderr.is_empty() {
            &output.stdout
        } else {
            &output.stderr
        });
        let detail = if detail.is_empty() {
            String::new()
        } else {
            format!(": {detail}")
        };
        return Err(format!("Cursor model discovery failed with code {code}{detail}").into());
    }
    Ok(output.stdout)
}

type RunCursorModels = dyn Fn() -> LocalBoxFuture<'static, ExecutorResult<String>>;
type EnsureCursorBinary = dyn Fn() -> LocalBoxFuture<'static, ExecutorResult<()>>;

#[derive(Clone)]
struct CachedModels {
    models: Vec<AgentModelOption>,
    fetched_at: i64,
}

#[derive(Clone, Debug)]
struct CursorDiscoveryError(String);

impl std::fmt::Display for CursorDiscoveryError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for CursorDiscoveryError {}

#[derive(Clone)]
enum DiscoveryOutcome {
    Healthy(Vec<AgentModelOption>),
    Unavailable(CursorDiscoveryError),
}

fn discovery_failure(message: String, logger: &dyn AgentLogger) -> DiscoveryOutcome {
    logger.warn(
        "Cursor model discovery failed",
        Some(&IndexMap::from([(
            "error".into(),
            json!(message.clone()).into(),
        )])),
    );
    DiscoveryOutcome::Unavailable(CursorDiscoveryError(message))
}

fn discover_models(result: ExecutorResult<String>, logger: &dyn AgentLogger) -> DiscoveryOutcome {
    match result {
        Ok(output) => {
            let models = parse_cursor_models_output(&output);
            if models.is_empty() {
                discovery_failure(
                    "Cursor model discovery returned no models".to_owned(),
                    logger,
                )
            } else {
                DiscoveryOutcome::Healthy(models)
            }
        }
        Err(error) => discovery_failure(error.to_string(), logger),
    }
}

struct State {
    ensure: Rc<EnsureCursorBinary>,
    validation_timeout: Cell<Duration>,
    clock: Rc<dyn Clock>,
    run: Rc<RunCursorModels>,
    logger: Rc<dyn AgentLogger>,
    cached: RefCell<Option<CachedModels>>,
    failure_retry_at: RefCell<Option<i64>>,
    probes: InFlightProbes<DiscoveryOutcome>,
}

impl State {
    fn store_outcome(&self, outcome: &DiscoveryOutcome) {
        if let DiscoveryOutcome::Healthy(models) = outcome {
            self.cached.replace(Some(CachedModels {
                models: models.clone(),
                fetched_at: self.clock.now_ms(),
            }));
            self.failure_retry_at.replace(None);
        } else {
            self.failure_retry_at.replace(Some(
                self.clock.now_ms().saturating_add(FAILURE_COOLDOWN_MS),
            ));
        }
    }
}

pub struct CursorModelCatalogService(Rc<State>);

impl CursorModelCatalogService {
    pub fn new(config: CursorConfig, logger: Rc<dyn AgentLogger>, clock: Rc<dyn Clock>) -> Self {
        let run_config = config.clone();
        let run = Rc::new(move || {
            let config = run_config.clone();
            async move { run_cursor_models(&config).await }.boxed_local()
        });
        let ensure_config = config.clone();
        let ensure = Rc::new(move || {
            let config = ensure_config.clone();
            async move { cli_process::ensure_binary(&config).await }.boxed_local()
        });
        Self::with_runner_and_ensure(clock, logger, run, ensure)
    }

    fn with_runner_and_ensure(
        clock: Rc<dyn Clock>,
        logger: Rc<dyn AgentLogger>,
        run: Rc<RunCursorModels>,
        ensure: Rc<EnsureCursorBinary>,
    ) -> Self {
        Self(Rc::new(State {
            ensure,
            validation_timeout: Cell::new(DISCOVERY_TIMEOUT),
            clock,
            run,
            logger,
            cached: RefCell::default(),
            failure_retry_at: RefCell::default(),
            probes: Rc::default(),
        }))
    }

    fn refresh(&self) -> SharedProbe<DiscoveryOutcome> {
        let state = self.0.clone();
        shared_probe(&self.0.probes, DISCOVERY, || {
            async move {
                let outcome = discover_models((state.run)().await, state.logger.as_ref());
                state.store_outcome(&outcome);
                Ok(outcome)
            }
            .boxed_local()
        })
    }

    fn refresh_with_binary_check(&self) -> SharedProbe<DiscoveryOutcome> {
        let state = self.0.clone();
        shared_probe(&self.0.probes, DISCOVERY, || {
            async move {
                let validated =
                    tokio::time::timeout(state.validation_timeout.get(), (state.ensure)()).await;
                let outcome = match validated {
                    Ok(Ok(())) => discover_models((state.run)().await, state.logger.as_ref()),
                    Ok(Err(error)) => discover_models(Err(error), state.logger.as_ref()),
                    Err(_) => discovery_failure(
                        format!(
                            "Cursor binary validation timed out after {} ms",
                            state.validation_timeout.get().as_millis()
                        ),
                        state.logger.as_ref(),
                    ),
                };
                state.store_outcome(&outcome);
                Ok(outcome)
            }
            .boxed_local()
        })
    }

    async fn ensure_binary(&self, signal: Option<&CancellationToken>) -> ExecutorResult<()> {
        wait_unless_aborted((self.0.ensure)(), signal).await
    }

    fn available_models(&self, outcome: DiscoveryOutcome) -> Vec<AgentModelOption> {
        match outcome {
            DiscoveryOutcome::Healthy(models) => models,
            DiscoveryOutcome::Unavailable(_) => self
                .0
                .cached
                .borrow()
                .as_ref()
                .filter(|cached| {
                    self.0.clock.now_ms().saturating_sub(cached.fetched_at) < MAX_STALE_AGE_MS
                })
                .map_or_else(Vec::new, |cached| cached.models.clone()),
        }
    }

    pub async fn get_models_with_signal(
        &self,
        force_refresh: bool,
        signal: Option<&CancellationToken>,
    ) -> ExecutorResult<Vec<AgentModelOption>> {
        self.get_models_with_policy(force_refresh, force_refresh, signal)
            .await
    }

    pub async fn get_models_with_policy(
        &self,
        strict: bool,
        require_native_discovery: bool,
        signal: Option<&CancellationToken>,
    ) -> ExecutorResult<Vec<AgentModelOption>> {
        check_signal(signal)?;
        let allow_stale = !strict && !require_native_discovery;
        let now = self.0.clock.now_ms();
        let cached = self.0.cached.borrow().clone();
        if allow_stale {
            if let Some(cached) = cached
                .as_ref()
                .filter(|cached| now.saturating_sub(cached.fetched_at) < MODEL_CACHE_TTL_MS)
            {
                return Ok(cached.models.clone());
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
                    .map_or_else(Vec::new, |cached| cached.models));
            }
            if let Some(cached) = cached.filter(|cached| {
                now.saturating_sub(cached.fetched_at) < MAX_STALE_AGE_MS
                    && !cached.models.is_empty()
            }) {
                drop(self.refresh_with_binary_check());
                return Ok(cached.models);
            }
        }
        if let Err(error) = self.ensure_binary(signal).await {
            check_signal(signal)?;
            let outcome = discover_models(Err(error), self.0.logger.as_ref());
            self.0.store_outcome(&outcome);
            return match outcome {
                DiscoveryOutcome::Healthy(models) => Ok(models),
                DiscoveryOutcome::Unavailable(error) if require_native_discovery => {
                    Err(error.into())
                }
                DiscoveryOutcome::Unavailable(_) if strict => Ok(Vec::new()),
                outcome => Ok(self.available_models(outcome)),
            };
        }
        match wait_unless_aborted(self.refresh(), signal).await? {
            DiscoveryOutcome::Healthy(models) => Ok(models),
            DiscoveryOutcome::Unavailable(error) if require_native_discovery => Err(error.into()),
            DiscoveryOutcome::Unavailable(_) if strict => Ok(Vec::new()),
            outcome => Ok(self.available_models(outcome)),
        }
    }
}

#[cfg(test)]
mod tests;
