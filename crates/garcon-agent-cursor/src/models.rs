use std::{
    cell::{Cell, RefCell},
    collections::HashSet,
    rc::Rc,
    sync::LazyLock,
    time::Duration,
};

use futures::{FutureExt, future::LocalBoxFuture};
use garcon_agents_acp::shutdown::AcpShutdown;
use garcon_agents_common::{
    execution::admission::check_signal,
    lifecycle::command_runner::check_exit,
    shared::shared_probe::{InFlightProbes, SharedProbe, shared_probe, wait_unless_aborted},
};
use garcon_base::log::AgentLogger;
use garcon_contract::agents::AgentModelOption;
use garcon_interface::{diagnostics::is_abort_error, resources::ExecutorResult};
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
    check_exit(
        output.exit,
        &output.stdout,
        &output.stderr,
        "Cursor model discovery",
    )?;
    Ok(output.stdout)
}

type RunCursorModels = dyn Fn() -> LocalBoxFuture<'static, ExecutorResult<String>>;

#[derive(Clone)]
struct CachedModels {
    models: Vec<AgentModelOption>,
    fetched_at: i64,
}

#[derive(Clone)]
enum DiscoveryOutcome {
    Healthy(Vec<AgentModelOption>),
    Unavailable(String),
}

fn discovery_failure(message: String, logger: &dyn AgentLogger) -> DiscoveryOutcome {
    logger.warn(
        "Cursor model discovery failed",
        Some(&IndexMap::from([(
            "error".into(),
            json!(message.clone()).into(),
        )])),
    );
    DiscoveryOutcome::Unavailable(message)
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
    shutdown: Option<AcpShutdown>,
    clock: Rc<dyn Clock>,
    run: Rc<RunCursorModels>,
    logger: Rc<dyn AgentLogger>,
    cached: RefCell<Option<CachedModels>>,
    failure_retry_at: Cell<Option<i64>>,
    probes: InFlightProbes<DiscoveryOutcome>,
}

impl State {
    fn store_outcome(&self, outcome: &DiscoveryOutcome) {
        if let DiscoveryOutcome::Healthy(models) = outcome {
            self.cached.replace(Some(CachedModels {
                models: models.clone(),
                fetched_at: self.clock.now_ms(),
            }));
            self.failure_retry_at.set(None);
        } else {
            self.failure_retry_at.set(Some(
                self.clock.now_ms().saturating_add(FAILURE_COOLDOWN_MS),
            ));
        }
    }
    fn cached_within(&self, max_age_ms: i64) -> Option<CachedModels> {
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

    fn fallback_models(&self) -> Vec<AgentModelOption> {
        self.cached_within(MAX_STALE_AGE_MS)
            .map_or_else(Vec::new, |cached| cached.models)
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
        Self::with_runner(clock, logger, run, config.shutdown.clone())
    }

    fn with_runner(
        clock: Rc<dyn Clock>,
        logger: Rc<dyn AgentLogger>,
        run: Rc<RunCursorModels>,
        shutdown: Option<AcpShutdown>,
    ) -> Self {
        Self(Rc::new(State {
            shutdown,
            clock,
            run,
            logger,
            cached: RefCell::default(),
            failure_retry_at: Cell::default(),
            probes: Rc::default(),
        }))
    }

    fn refresh(&self) -> SharedProbe<DiscoveryOutcome> {
        let state = self.0.clone();
        shared_probe(&self.0.probes, DISCOVERY, || {
            let stopping = state.shutdown.as_ref().map(AcpShutdown::signal);
            async move {
                if let Some(shutdown) = state.shutdown.as_ref() {
                    shutdown.assert_open()?;
                }
                let result = wait_unless_aborted((state.run)(), stopping.as_ref()).await;
                if state
                    .shutdown
                    .as_ref()
                    .is_some_and(|shutdown| shutdown.signal().is_cancelled())
                {
                    return Err("ACP integration is shutting down.".into());
                }
                let outcome = match result {
                    Err(error) if is_abort_error(error.as_ref()) => return Err(error),
                    result => discover_models(result, state.logger.as_ref()),
                };
                state.store_outcome(&outcome);
                Ok(outcome)
            }
            .boxed_local()
        })
    }

    pub(crate) async fn drain_pending(&self) {
        let pending = self.0.probes.borrow().get(DISCOVERY).cloned();
        if let Some(pending) = pending {
            let _ = pending.await;
        }
    }

    pub async fn get_models_with_policy(
        &self,
        strict: bool,
        require_native_discovery: bool,
        signal: Option<&CancellationToken>,
    ) -> ExecutorResult<Vec<AgentModelOption>> {
        check_signal(signal)?;
        let allow_stale = !strict && !require_native_discovery;
        if allow_stale {
            if let Some(cached) = self.0.cached_within(MODEL_CACHE_TTL_MS) {
                return Ok(cached.models);
            }
            let fallback = self.0.fallback_models();
            if self.0.failure_retry_at.get().is_some() || !fallback.is_empty() {
                if !self.0.cooling_down() {
                    drop(self.refresh());
                }
                return Ok(fallback);
            }
        }
        match wait_unless_aborted(self.refresh(), signal).await? {
            DiscoveryOutcome::Healthy(models) => Ok(models),
            DiscoveryOutcome::Unavailable(error) if require_native_discovery => Err(error.into()),
            DiscoveryOutcome::Unavailable(_) if strict => Ok(Vec::new()),
            _ => Ok(self.0.fallback_models()),
        }
    }
}

#[cfg(test)]
mod tests;
