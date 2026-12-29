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

enum ListingPlan {
    Cached(ExecutorResult<Vec<AgentModelOption>>),
    Revalidate {
        result: ExecutorResult<Vec<AgentModelOption>>,
        epoch: u64,
    },
    Refresh(u64),
    Uncached,
}

#[derive(Default)]
struct ListingCache {
    key: String,
    status_generation: u64,
    epoch: u64,
    listing: Option<Listing>,
}

impl ListingCache {
    fn plan(
        &mut self,
        key: &str,
        status_generation: u64,
        read: ListingRead,
        now: i64,
    ) -> ListingPlan {
        if status_generation < self.status_generation
            && (read == ListingRead::NativeConfirmation
                || (!self.key.is_empty() && self.key != key))
        {
            return ListingPlan::Uncached;
        }
        self.status_generation = self.status_generation.max(status_generation);
        if self.key != key {
            self.key.clear();
            self.key.push_str(key);
            self.epoch += 1;
            self.listing = None;
            return ListingPlan::Refresh(self.epoch);
        }
        if read == ListingRead::NativeConfirmation {
            self.epoch += 1;
            return ListingPlan::Refresh(self.epoch);
        }
        if let Some(listing) = self.listing.as_ref() {
            if listing.recent(now) {
                return ListingPlan::Cached(listing.result.clone().map_err(Into::into));
            }
            if read == ListingRead::Ordinary && listing.can_revalidate(now) {
                return ListingPlan::Revalidate {
                    result: listing.result.clone().map_err(Into::into),
                    epoch: self.epoch,
                };
            }
        }
        ListingPlan::Refresh(self.epoch)
    }

    fn publish(&mut self, epoch: u64, listing: Option<Listing>) {
        if self.epoch == epoch {
            self.listing = listing;
        }
    }
}

type RunModels = dyn Fn(String) -> LocalBoxFuture<'static, ExecutorResult<Vec<AgentModelOption>>>;

fn start_refresh(
    in_flight: &InFlightProbes<Vec<AgentModelOption>>,
    probes: Rc<FxProbes>,
    cached: Rc<RefCell<ListingCache>>,
    run_models: Rc<RunModels>,
    clock: Rc<dyn garcon_js::Clock>,
    binary: String,
    epoch: u64,
) -> SharedProbe<Vec<AgentModelOption>> {
    shared_probe(in_flight, &epoch.to_string(), || {
        Box::pin(async move {
            let result = run_models(binary.clone()).await;
            if probes.is_current_binary(&binary) {
                cached
                    .borrow_mut()
                    .publish(epoch, Listing::from_refresh(&result, clock.now_ms()));
            }
            result
        })
    })
}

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

    async fn list(
        &self,
        read: ListingRead,
        signal: &CancellationToken,
    ) -> ExecutorResult<Vec<AgentModelOption>> {
        let snapshot = if read == ListingRead::Ordinary {
            self.probes.cached_status(Some(signal)).await?
        } else {
            self.probes.status(Some(signal)).await?
        };
        if !self.probes.is_current_binary(&snapshot.binary) {
            return self.run_uncached(signal).await;
        }
        let key = listing_key(&snapshot.binary, &snapshot.status)?;
        if !self
            .probes
            .is_current_status(&snapshot.binary, snapshot.generation)
            && self
                .probes
                .current_cached_status(&snapshot.binary)
                .is_some_and(|current| {
                    listing_key(&snapshot.binary, &current).ok().as_deref() != Some(key.as_str())
                })
        {
            return self.run_uncached(signal).await;
        }
        let plan =
            self.cached
                .borrow_mut()
                .plan(&key, snapshot.generation, read, self.clock.now_ms());
        match plan {
            ListingPlan::Cached(result) => result,
            ListingPlan::Uncached => self.run_uncached(signal).await,
            ListingPlan::Revalidate { result, epoch } => {
                if snapshot.cached {
                    let status_refresh = snapshot.refresh.unwrap_or_else(|| {
                        self.probes
                            .revalidate_status(&snapshot.binary, snapshot.generation)
                    });
                    self.revalidate_after_status(
                        snapshot.binary,
                        snapshot.generation,
                        status_refresh,
                    );
                } else {
                    drop(self.refresh(snapshot.binary, epoch));
                }
                result
            }
            ListingPlan::Refresh(epoch) => {
                let epoch = if snapshot.cached {
                    let status_refresh = snapshot.refresh.unwrap_or_else(|| {
                        self.probes
                            .revalidate_status(&snapshot.binary, snapshot.generation)
                    });
                    let fresh = wait_unless_aborted(status_refresh, Some(signal)).await?;
                    if !self
                        .probes
                        .is_current_status(&snapshot.binary, snapshot.generation)
                    {
                        return self.run_uncached(signal).await;
                    }
                    let fresh_key = listing_key(&snapshot.binary, &fresh)?;
                    let fresh_plan = self.cached.borrow_mut().plan(
                        &fresh_key,
                        snapshot.generation,
                        read,
                        self.clock.now_ms(),
                    );
                    match fresh_plan {
                        ListingPlan::Cached(result) => return result,
                        ListingPlan::Uncached => return self.run_uncached(signal).await,
                        ListingPlan::Revalidate { epoch, .. } | ListingPlan::Refresh(epoch) => {
                            epoch
                        }
                    }
                } else {
                    epoch
                };
                wait_unless_aborted(self.refresh(snapshot.binary, epoch), Some(signal)).await
            }
        }
    }

    async fn run_uncached(
        &self,
        signal: &CancellationToken,
    ) -> ExecutorResult<Vec<AgentModelOption>> {
        let binary = self.probes.version_checked_binary(Some(signal)).await?;
        wait_unless_aborted((self.run_models)(binary), Some(signal)).await
    }

    fn revalidate_after_status(
        &self,
        binary: String,
        generation: u64,
        status_refresh: SharedProbe<FxStatus>,
    ) {
        let probes = self.probes.clone();
        let cached = self.cached.clone();
        let in_flight = self.in_flight.clone();
        let run_models = self.run_models.clone();
        let clock = self.clock.clone();
        tokio::task::spawn_local(async move {
            let Ok(status) = status_refresh.await else {
                return;
            };
            if !probes.is_current_status(&binary, generation) {
                return;
            }
            let Ok(key) = listing_key(&binary, &status) else {
                return;
            };
            let epoch = match cached.borrow_mut().plan(
                &key,
                generation,
                ListingRead::Ordinary,
                clock.now_ms(),
            ) {
                ListingPlan::Cached(_) | ListingPlan::Uncached => return,
                ListingPlan::Revalidate { epoch, .. } | ListingPlan::Refresh(epoch) => epoch,
            };
            drop(start_refresh(
                &in_flight, probes, cached, run_models, clock, binary, epoch,
            ));
        });
    }

    fn refresh(&self, binary: String, epoch: u64) -> SharedProbe<Vec<AgentModelOption>> {
        start_refresh(
            &self.in_flight,
            self.probes.clone(),
            self.cached.clone(),
            self.run_models.clone(),
            self.clock.clone(),
            binary,
            epoch,
        )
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
                let read = if request.require_native_discovery.is_some() {
                    ListingRead::NativeConfirmation
                } else if request.strict {
                    ListingRead::Strict
                } else {
                    ListingRead::Ordinary
                };
                listings.list(read, &request.signal).await
            })
        })),
    }
}

#[cfg(test)]
mod tests;
