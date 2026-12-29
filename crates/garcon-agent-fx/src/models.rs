use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    rc::Rc,
    time::Duration,
};

use futures::{FutureExt, future::LocalBoxFuture};
use garcon_agents_common::{
    catalog::model_catalog::ModelCatalog,
    shared::shared_probe::{InFlightProbes, SharedProbe, shared_probe, wait_unless_aborted},
};
use garcon_base::log::AgentLogger;
use garcon_contract::{agents::AgentModelOption, chat_modes::ThinkingMode};
use garcon_interface::{
    errors::{AgentIntegrationError, AgentIntegrationErrorCode as Code},
    resources::ExecutorResult,
};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::{
    cli::{FxCommand, parse_object, run_fx, unreadable},
    status::{FxProbes, FxStatus},
};

const DEFAULT_MODEL: &str = "default";
const MODEL_LISTING_REUSE: Duration = Duration::from_secs(5 * 60);
const MODEL_LISTING_MAX_STALE: Duration = Duration::from_secs(15 * 60);
const MODEL_LISTING_FAILURE_COOLDOWN: Duration = Duration::from_secs(15);
pub(crate) const FX_THINKING_MODES: &[ThinkingMode] = &[
    ThinkingMode::None,
    ThinkingMode::Low,
    ThinkingMode::Medium,
    ThinkingMode::High,
    ThinkingMode::Xhigh,
    ThinkingMode::Max,
];

fn thinking_mode(effort: &str) -> Option<ThinkingMode> {
    FX_THINKING_MODES
        .iter()
        .copied()
        .find(|mode| *mode != ThinkingMode::None && mode.as_str() == effort)
}

fn thinking_modes(detail: Option<&Value>) -> Vec<ThinkingMode> {
    let mut modes = vec![ThinkingMode::None];
    if let Some(Value::Array(efforts)) = detail.and_then(|detail| detail.get("efforts")) {
        for effort in efforts {
            if let Some(mode) = effort.as_str().and_then(thinking_mode)
                && !modes.contains(&mode)
            {
                modes.push(mode);
            }
        }
    }
    modes
}

fn model(value: &str, label: &str, thinking_modes: Option<Vec<ThinkingMode>>) -> AgentModelOption {
    AgentModelOption {
        value: value.to_owned(),
        label: label.to_owned(),
        supports_images: None,
        thinking_modes,
        is_local: None,
        api_provider_id: None,
        endpoint_id: None,
        raw_model: None,
        protocol: None,
    }
}

fn parse_fx_models(stdout: &str) -> Result<Vec<AgentModelOption>, AgentIntegrationError> {
    let value = parse_object(stdout).ok_or_else(|| unreadable(FxCommand::Models))?;
    let complete = value
        .get("more_count")
        .is_none_or(|more| garcon_js::json::as_number(more) == Some(0.0));
    if !complete || value.get("kind").and_then(Value::as_str) != Some("models") {
        return Err(unreadable(FxCommand::Models));
    }
    let Some(Value::Array(ids)) = value.get("ids") else {
        return Err(unreadable(FxCommand::Models));
    };
    let mut details_by_id = HashMap::new();
    if let Some(Value::Array(details)) = value.get("models") {
        for detail in details {
            if let Some(id) = detail.get("id").and_then(Value::as_str) {
                details_by_id.entry(id).or_insert(detail);
            }
        }
    }
    let mut seen = HashSet::new();
    let mut options = Vec::new();
    for id in ids {
        let id = id
            .as_str()
            .filter(|id| !garcon_js::trim(id).is_empty())
            .ok_or_else(|| unreadable(FxCommand::Models))?;
        if !seen.insert(id) {
            continue;
        }
        let detail = details_by_id.get(id).copied();
        let name = detail
            .and_then(|detail| detail.get("name"))
            .and_then(Value::as_str)
            .filter(|name| !name.is_empty());
        options.push(model(id, name.unwrap_or(id), Some(thinking_modes(detail))));
    }
    Ok(options)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ListingRead {
    Ordinary,
    Strict,
    NativeConfirmation,
}

#[derive(Clone)]
struct Listing {
    result: Result<Vec<AgentModelOption>, AgentIntegrationError>,
    listed_at: i64,
}

impl Listing {
    fn from_refresh(result: &ExecutorResult<Vec<AgentModelOption>>, now: i64) -> Option<Self> {
        let result = match result {
            Ok(models) => Ok(models.clone()),
            Err(error) => Err(error.downcast_ref::<AgentIntegrationError>()?.clone()),
        };
        Some(Self {
            result,
            listed_at: now,
        })
    }

    fn recent(&self, now: i64) -> bool {
        let limit = if self.result.is_ok() {
            MODEL_LISTING_REUSE
        } else {
            MODEL_LISTING_FAILURE_COOLDOWN
        };
        now.saturating_sub(self.listed_at) < limit.as_millis() as i64
    }

    fn can_revalidate(&self, now: i64) -> bool {
        self.result.is_ok()
            && now.saturating_sub(self.listed_at) < MODEL_LISTING_MAX_STALE.as_millis() as i64
    }
}

fn listing_key(binary: &str, status: &FxStatus) -> ExecutorResult<String> {
    Ok(serde_json::to_string(&(
        binary,
        &status.auth,
        &status.build_revision,
        &status.model_source,
        &status.provider_endpoint,
        &status.team,
    ))?)
}

fn probe_key(incarnation: u64, key: &str) -> String {
    format!("{incarnation}:{key}")
}

#[derive(Default)]
struct ListingCache {
    key: String,
    latest_observed: u64,
    incarnation: u64,
    strict_incarnation: u64,
    listing: Option<Listing>,
}

enum SelectOutcome {
    Selected {
        cached: Option<Listing>,
        incarnation: u64,
    },
    Superseded,
}

impl ListingCache {
    fn select(
        &mut self,
        key: &str,
        observed: u64,
        read: ListingRead,
        now: i64,
        has_in_flight: impl FnOnce(u64) -> bool,
    ) -> SelectOutcome {
        if self.key != key {
            if observed < self.latest_observed {
                return SelectOutcome::Superseded;
            }
            self.key = key.to_owned();
            self.latest_observed = observed;
            self.incarnation += 1;
            self.strict_incarnation = if read == ListingRead::Strict {
                self.incarnation
            } else {
                0
            };
            self.listing = None;
        } else {
            self.latest_observed = self.latest_observed.max(observed);
            if read == ListingRead::NativeConfirmation {
                self.incarnation += 1;
                self.strict_incarnation = 0;
            } else if read == ListingRead::Strict
                && !self
                    .listing
                    .as_ref()
                    .is_some_and(|listing| listing.recent(now))
                && !(self.strict_incarnation == self.incarnation && has_in_flight(self.incarnation))
            {
                self.incarnation += 1;
                self.strict_incarnation = self.incarnation;
            }
        }
        SelectOutcome::Selected {
            cached: self.listing.clone(),
            incarnation: self.incarnation,
        }
    }

    fn publish(&mut self, key: &str, incarnation: u64, listing: Option<Listing>) {
        if self.key == key && self.incarnation == incarnation {
            self.listing = listing;
        }
    }
}

type RunModels = dyn Fn(String) -> LocalBoxFuture<'static, ExecutorResult<Vec<AgentModelOption>>>;

struct ModelListings {
    probes: Rc<FxProbes>,
    in_flight: InFlightProbes<Vec<AgentModelOption>>,
    cached: Rc<RefCell<ListingCache>>,
    run_models: Rc<RunModels>,
    clock: Rc<dyn garcon_js::Clock>,
}

impl ModelListings {
    fn new(probes: Rc<FxProbes>) -> Self {
        let config = probes.config.clone();
        let run_models = Rc::new(move |binary: String| {
            let config = config.clone();
            async move { get_models(&config, &binary).await }.boxed_local()
        });
        Self::with_models_and_clock(probes, run_models, Rc::new(garcon_js::SystemClock))
    }

    fn with_models_and_clock(
        probes: Rc<FxProbes>,
        run_models: Rc<RunModels>,
        clock: Rc<dyn garcon_js::Clock>,
    ) -> Self {
        Self {
            probes,
            in_flight: Rc::default(),
            cached: Rc::default(),
            run_models,
            clock,
        }
    }

    async fn list(&self, signal: &CancellationToken) -> ExecutorResult<Vec<AgentModelOption>> {
        self.list_models(ListingRead::Ordinary, signal).await
    }

    async fn list_strict(
        &self,
        signal: &CancellationToken,
        force_models: bool,
    ) -> ExecutorResult<Vec<AgentModelOption>> {
        let read = if force_models {
            ListingRead::NativeConfirmation
        } else {
            ListingRead::Strict
        };
        self.list_models(read, signal).await
    }

    async fn list_models(
        &self,
        read: ListingRead,
        signal: &CancellationToken,
    ) -> ExecutorResult<Vec<AgentModelOption>> {
        let snapshot = if read == ListingRead::Ordinary {
            self.probes.cached_status(Some(signal)).await?
        } else {
            self.probes.status(Some(signal)).await?
        };
        let key = listing_key(&snapshot.binary, &snapshot.status)?;
        let now = self.clock.now_ms();
        let selected =
            self.cached
                .borrow_mut()
                .select(&key, snapshot.generation, read, now, |incarnation| {
                    self.in_flight
                        .borrow()
                        .contains_key(&probe_key(incarnation, &key))
                });
        match selected {
            SelectOutcome::Superseded => {
                let binary = self.probes.version_checked_binary(Some(signal)).await?;
                wait_unless_aborted((self.run_models)(binary), Some(signal)).await
            }
            SelectOutcome::Selected {
                cached,
                incarnation,
            } => {
                if read != ListingRead::NativeConfirmation
                    && let Some(cached) = cached.as_ref().filter(|listing| listing.recent(now))
                {
                    return cached.result.clone().map_err(Into::into);
                }
                if read == ListingRead::Ordinary
                    && let Some(cached) = cached.filter(|listing| listing.can_revalidate(now))
                {
                    drop(self.refresh(snapshot.binary, &key, incarnation));
                    return cached.result.map_err(Into::into);
                }
                wait_unless_aborted(
                    self.refresh(snapshot.binary, &key, incarnation),
                    Some(signal),
                )
                .await
            }
        }
    }

    fn refresh(
        &self,
        binary: String,
        key: &str,
        incarnation: u64,
    ) -> SharedProbe<Vec<AgentModelOption>> {
        let probe_key = probe_key(incarnation, key);
        let cached = self.cached.clone();
        let key = key.to_owned();
        let run_models = self.run_models.clone();
        let clock = self.clock.clone();
        shared_probe(&self.in_flight, &probe_key, || {
            Box::pin(async move {
                let result = run_models(binary).await;
                cached.borrow_mut().publish(
                    &key,
                    incarnation,
                    Listing::from_refresh(&result, clock.now_ms()),
                );
                result
            })
        })
    }
}

async fn parse_models_off_loop(stdout: String) -> ExecutorResult<Vec<AgentModelOption>> {
    tokio::task::spawn_blocking(move || parse_fx_models(&stdout))
        .await
        .map_err(|error| {
            AgentIntegrationError::new(
                Code::UNAVAILABLE,
                format!("Vercel fx model catalog parsing failed: {error}"),
                true,
                None,
            )
        })?
        .map_err(Into::into)
}

async fn get_models(
    config: &crate::config::FxConfig,
    binary: &str,
) -> ExecutorResult<Vec<AgentModelOption>> {
    let stdout = run_fx(config, binary, FxCommand::Models).await?;
    let mut models = vec![model(DEFAULT_MODEL, "Default", None)];
    models.extend(parse_models_off_loop(stdout).await?);
    Ok(models)
}

pub(crate) fn create_fx_catalog(probes: Rc<FxProbes>, logger: Rc<dyn AgentLogger>) -> ModelCatalog {
    let listings = Rc::new(ModelListings::new(probes));
    ModelCatalog {
        logger,
        default_model: DEFAULT_MODEL.to_owned(),
        fallback_models: Vec::new(),
        requires_strict_model_discovery: true,
        generation: None,
        discover: Some(Box::new(move |request| {
            let listings = Rc::clone(&listings);
            Box::pin(async move {
                if request.strict || request.require_native_discovery.is_some() {
                    listings
                        .list_strict(&request.signal, request.require_native_discovery.is_some())
                        .await
                } else {
                    listings.list(&request.signal).await
                }
            })
        })),
    }
}

#[cfg(test)]
mod tests;
