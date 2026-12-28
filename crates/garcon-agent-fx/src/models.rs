use std::{
    cell::{Cell, RefCell},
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
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use crate::{
    cli::{FxCommand, parse_object, run_fx, unreadable},
    status::{FxProbes, FxStatus},
};

const DEFAULT_MODEL: &str = "default";
const MODEL_LISTING_REUSE: Duration = Duration::from_secs(5 * 60);
const MODEL_LISTING_MAX_STALE: Duration = Duration::from_secs(15 * 60);
const MODEL_LISTING_FAILURE_COOLDOWN: Duration = Duration::from_secs(15);
const STATUS_GENERATION_ATTEMPTS: usize = 3;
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

#[derive(Clone)]
struct Listing {
    result: Result<Vec<AgentModelOption>, AgentIntegrationError>,
    listed_at: Instant,
}

impl Listing {
    fn from_refresh(result: &ExecutorResult<Vec<AgentModelOption>>) -> Option<Self> {
        let result = match result {
            Ok(models) => Ok(models.clone()),
            Err(error) => Err(error.downcast_ref::<AgentIntegrationError>()?.clone()),
        };
        Some(Self {
            result,
            listed_at: Instant::now(),
        })
    }

    fn recent(&self) -> bool {
        let limit = if self.result.is_ok() {
            MODEL_LISTING_REUSE
        } else {
            MODEL_LISTING_FAILURE_COOLDOWN
        };
        self.listed_at.elapsed() < limit
    }
    fn can_revalidate(&self) -> bool {
        self.result.is_ok() && self.listed_at.elapsed() < MODEL_LISTING_MAX_STALE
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

#[derive(Default)]
struct ListingCache {
    key: String,
    listing: Option<Listing>,
}

impl ListingCache {
    fn select(&mut self, key: &str) -> Option<Listing> {
        if self.key != key {
            key.clone_into(&mut self.key);
            self.listing = None;
        }
        self.listing.clone()
    }

    fn publish(&mut self, key: &str, listing: Option<Listing>) {
        if self.key == key {
            self.listing = listing;
        }
    }
}

type RunModels = dyn Fn(String) -> LocalBoxFuture<'static, ExecutorResult<Vec<AgentModelOption>>>;

struct ModelListings {
    probes: Rc<FxProbes>,
    in_flight: InFlightProbes<Vec<AgentModelOption>>,
    cached: Rc<RefCell<ListingCache>>,
    generation: Rc<Cell<u64>>,
    strict_listing: Rc<RefCell<Option<(u64, String, u64)>>>,
    run_models: Rc<RunModels>,
}

impl ModelListings {
    fn new(probes: Rc<FxProbes>) -> Self {
        let config = probes.config.clone();
        let run_models = Rc::new(move |binary: String| {
            let config = config.clone();
            async move { get_models(&config, &binary).await }.boxed_local()
        });
        Self::with_models(probes, run_models)
    }

    fn with_models(probes: Rc<FxProbes>, run_models: Rc<RunModels>) -> Self {
        Self {
            probes,
            in_flight: Rc::default(),
            cached: Rc::default(),
            generation: Rc::default(),
            strict_listing: Rc::default(),
            run_models,
        }
    }

    async fn list(&self, signal: &CancellationToken) -> ExecutorResult<Vec<AgentModelOption>> {
        let mut attempt = 0;
        let mut observation = self.probes.cached_status(Some(signal)).await?;
        loop {
            let (binary, status, status_generation) = observation;
            if status_generation == self.probes.current_status_generation() {
                return self.list_current(binary, status, signal).await;
            }
            attempt += 1;
            if attempt == STATUS_GENERATION_ATTEMPTS {
                let binary = self.probes.version_checked_binary(Some(signal)).await?;
                return wait_unless_aborted((self.run_models)(binary), Some(signal)).await;
            }
            observation = self.probes.cached_status(Some(signal)).await?;
        }
    }

    async fn list_current(
        &self,
        binary: String,
        status: FxStatus,
        signal: &CancellationToken,
    ) -> ExecutorResult<Vec<AgentModelOption>> {
        let key = listing_key(&binary, &status)?;
        self.select_key(&key);
        let cached = self.cached.borrow_mut().select(&key);
        if let Some(cached) = cached {
            if cached.recent() {
                return cached.result.map_err(Into::into);
            }
            if cached.can_revalidate() {
                drop(self.refresh(binary, &key, self.generation.get()));
                return cached.result.map_err(Into::into);
            }
        }
        wait_unless_aborted(
            self.refresh(binary, &key, self.generation.get()),
            Some(signal),
        )
        .await
    }

    async fn list_strict(
        &self,
        signal: &CancellationToken,
        force_models: bool,
    ) -> ExecutorResult<Vec<AgentModelOption>> {
        let mut attempt = 0;
        let mut observation = self.probes.status(Some(signal)).await?;
        loop {
            let (binary, status, status_generation) = observation;
            if status_generation == self.probes.current_status_generation() {
                return self
                    .list_strict_current(binary, status, status_generation, signal, force_models)
                    .await;
            }
            attempt += 1;
            if attempt == STATUS_GENERATION_ATTEMPTS {
                let binary = self.probes.version_checked_binary(Some(signal)).await?;
                return wait_unless_aborted((self.run_models)(binary), Some(signal)).await;
            }
            observation = self.probes.cached_status(Some(signal)).await?;
        }
    }

    async fn list_strict_current(
        &self,
        binary: String,
        status: FxStatus,
        status_generation: u64,
        signal: &CancellationToken,
        force_models: bool,
    ) -> ExecutorResult<Vec<AgentModelOption>> {
        let key = listing_key(&binary, &status)?;
        let cached = self.cached.borrow_mut().select(&key);
        if !force_models && let Some(cached) = cached.as_ref().filter(|cached| cached.recent()) {
            return cached.result.clone().map_err(Into::into);
        }
        let generation = if force_models {
            let generation = self.advance_generation();
            self.strict_listing
                .replace(Some((status_generation, key.clone(), generation)));
            generation
        } else {
            let active = self.strict_listing.borrow().clone();
            match active {
                Some((active_status, active_key, generation))
                    if active_status == status_generation && active_key == key =>
                {
                    generation
                }
                _ => {
                    let generation = self.advance_generation();
                    self.strict_listing
                        .replace(Some((status_generation, key.clone(), generation)));
                    generation
                }
            }
        };
        wait_unless_aborted(self.refresh(binary, &key, generation), Some(signal)).await
    }

    fn select_key(&self, key: &str) {
        if self.cached.borrow().key != key {
            self.advance_generation();
        }
    }

    fn advance_generation(&self) -> u64 {
        let generation = self.generation.get().wrapping_add(1);
        self.generation.set(generation);
        generation
    }

    fn refresh(
        &self,
        binary: String,
        key: &str,
        generation: u64,
    ) -> SharedProbe<Vec<AgentModelOption>> {
        let current_generation = self.generation.clone();
        let strict_listing = self.strict_listing.clone();
        let run_models = self.run_models.clone();
        shared_probe(&self.in_flight, &format!("{generation}:{key}"), || {
            let cached = Rc::clone(&self.cached);
            let key = key.to_owned();
            Box::pin(async move {
                let result = run_models(binary).await;
                if current_generation.get() == generation {
                    cached
                        .borrow_mut()
                        .publish(&key, Listing::from_refresh(&result));
                }
                let active_generation = strict_listing
                    .borrow()
                    .as_ref()
                    .map(|(_, _, active_generation)| *active_generation);
                if active_generation == Some(generation) {
                    strict_listing.take();
                }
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
mod tests {
    use super::*;

    #[test]
    fn a_late_refresh_cannot_replace_or_clear_another_connections_listing() {
        let mut cache = ListingCache::default();
        let listing = |value| Listing {
            result: Ok(vec![model(value, value, None)]),
            listed_at: Instant::now(),
        };
        assert!(cache.select("a").is_none());
        cache.publish("a", Some(listing("old")));
        assert!(cache.select("b").is_none());
        cache.publish("b", Some(listing("current")));
        cache.publish("a", Some(listing("late")));
        cache.publish("a", None);
        assert_eq!(
            cache.select("b").unwrap().result.unwrap()[0].value,
            "current"
        );
    }

    #[test]
    fn listing_identity_tracks_the_executable_and_connection() {
        let mut status = crate::status::parse_fx_status(
            r#"{"kind":"status","permission_mode":"ask","auth":"fx login","model_source":"first"}"#,
        )
        .unwrap();
        let key = listing_key("/first/fx", &status).unwrap();
        assert_ne!(key, listing_key("/second/fx", &status).unwrap());
        status.model_source = Some("second".to_owned());
        assert_ne!(key, listing_key("/first/fx", &status).unwrap());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn fresh_listings_are_reused_stale_successes_refresh_and_failures_cool_down() {
        use crate::config::{FX_BINARY_VARIABLE, FxConfig};
        use garcon_test_doubles::TestEnvironment;
        use std::{fs, os::unix::fs::PermissionsExt};

        tokio::task::LocalSet::new()
            .run_until(async {
                let directory = tempfile::tempdir().unwrap();
                let binary = directory.path().join("fx");
                let calls = directory.path().join("fx.calls");
                let fail = directory.path().join("fx.fail");
                fs::write(
                    &binary,
                    r#"#!/bin/sh
case "$1" in
  --version) echo 0.0.20 ;;
  status) echo '{"kind":"status","permission_mode":"ask","auth":"fx login"}' ;;
  models)
    printf x >> "$0.calls"
    test ! -e "$0.fail" || exit 1
    echo '{"kind":"models","ids":["synthetic"]}' ;;
esac
"#,
                )
                .unwrap();
                fs::set_permissions(&binary, fs::Permissions::from_mode(0o700)).unwrap();
                let environment = TestEnvironment::new([(
                    FX_BINARY_VARIABLE,
                    binary.to_string_lossy().into_owned(),
                )]);
                let config = FxConfig::new(Rc::new(environment));
                let listings = ModelListings::new(Rc::new(FxProbes::new(config)));
                let signal = CancellationToken::new();
                let first = listings.list(&signal).await.unwrap();
                assert_eq!(listings.list(&signal).await.unwrap(), first);
                assert!(listings.in_flight.borrow().is_empty());
                assert_eq!(fs::read_to_string(&calls).unwrap(), "x");
                listings
                    .cached
                    .borrow_mut()
                    .listing
                    .as_mut()
                    .unwrap()
                    .listed_at -= MODEL_LISTING_REUSE;
                fs::write(&fail, "").unwrap();
                assert_eq!(listings.list(&signal).await.unwrap(), first);
                let refreshing = listings.in_flight.borrow().values().next().unwrap().clone();
                assert!(refreshing.await.is_err());
                fs::remove_file(&fail).unwrap();
                assert!(listings.list_strict(&signal, false).await.is_err());
                assert_eq!(fs::read_to_string(&calls).unwrap(), "xx");
                assert!(listings.list(&signal).await.is_err());
                assert_eq!(fs::read_to_string(&calls).unwrap(), "xx");
                listings
                    .cached
                    .borrow_mut()
                    .listing
                    .as_mut()
                    .unwrap()
                    .listed_at -= MODEL_LISTING_FAILURE_COOLDOWN;
                assert_eq!(listings.list(&signal).await.unwrap(), first);
                assert_eq!(fs::read_to_string(&calls).unwrap(), "xxx");
                listings
                    .cached
                    .borrow_mut()
                    .listing
                    .as_mut()
                    .unwrap()
                    .listed_at -= MODEL_LISTING_MAX_STALE;
                assert_eq!(listings.list(&signal).await.unwrap(), first);
                assert_eq!(fs::read_to_string(&calls).unwrap(), "xxxx");
            })
            .await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn strict_listing_refreshes_status_and_selects_the_new_connection_key() {
        use crate::config::{FX_BINARY_VARIABLE, FxConfig};
        use garcon_test_doubles::TestEnvironment;
        use std::{fs, os::unix::fs::PermissionsExt};

        tokio::task::LocalSet::new()
            .run_until(async {
                let directory = tempfile::tempdir().unwrap();
                let binary = directory.path().join("fx");
                let model_calls = directory.path().join("fx.model-calls");
                let status_calls = directory.path().join("fx.status-calls");
                let source = directory.path().join("fx.source");
                let listed = directory.path().join("fx.listed");
                fs::write(
                    &binary,
                    r#"#!/bin/sh
case "$1" in
  --version) echo 0.0.20 ;;
  status)
    printf x >> "$0.status-calls"
    printf '{"kind":"status","permission_mode":"ask","auth":"fx login","model_source":"'
    cat "$0.source"
    printf '"}\n'
    ;;
  models)
    printf x >> "$0.model-calls"
    printf '{"kind":"models","ids":["'
    cat "$0.listed"
    printf '"]}\n'
    ;;
esac
"#,
                )
                .unwrap();
                fs::set_permissions(&binary, fs::Permissions::from_mode(0o700)).unwrap();
                fs::write(&source, "first").unwrap();
                fs::write(&listed, "first").unwrap();
                let environment = TestEnvironment::new([(
                    FX_BINARY_VARIABLE,
                    binary.to_string_lossy().into_owned(),
                )]);
                let config = FxConfig::new(Rc::new(environment));
                let listings = ModelListings::new(Rc::new(FxProbes::new(config)));
                let signal = CancellationToken::new();
                assert_eq!(listings.list(&signal).await.unwrap()[1].value, "first");
                assert_eq!(
                    listings.list_strict(&signal, false).await.unwrap()[1].value,
                    "first"
                );
                assert_eq!(fs::read_to_string(&model_calls).unwrap(), "x");
                fs::write(&source, "second").unwrap();
                fs::write(&listed, "second").unwrap();
                assert_eq!(
                    listings.list_strict(&signal, false).await.unwrap()[1].value,
                    "second"
                );
                assert_eq!(
                    listings.list_strict(&signal, true).await.unwrap()[1].value,
                    "second"
                );
                assert_eq!(listings.list(&signal).await.unwrap()[1].value, "second");
                assert_eq!(fs::read_to_string(&model_calls).unwrap(), "xxx");
                assert_eq!(fs::read_to_string(&status_calls).unwrap(), "xxxx");
            })
            .await;
    }

    #[cfg(unix)]
    #[derive(Default)]
    struct BinaryEnvironment(RefCell<String>);

    #[cfg(unix)]
    impl garcon_interface::host::AgentEnvironmentReader for BinaryEnvironment {
        fn get(&self, name: &str) -> ExecutorResult<Option<String>> {
            if name == crate::config::FX_BINARY_VARIABLE {
                return Ok(Some(self.0.borrow().clone()));
            }
            Ok(None)
        }
    }

    #[cfg(unix)]
    fn test_status(auth: &str) -> FxStatus {
        FxStatus {
            auth: auth.to_owned(),
            auth_help: None,
            build_revision: None,
            model_source: None,
            provider_endpoint: None,
            team: None,
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn old_status_cannot_evict_a_newer_strict_listing_key() {
        use crate::config::{FX_BINARY_VARIABLE, FxConfig};
        use crate::status::RunFxStatus;
        use garcon_test_doubles::TestEnvironment;
        use std::{fs, os::unix::fs::PermissionsExt};
        use tokio::sync::oneshot;

        tokio::task::LocalSet::new()
            .run_until(async {
                let directory = tempfile::tempdir().unwrap();
                let binary = directory.path().join("fx");
                fs::write(&binary, "#!/bin/sh\necho 0.0.20\n").unwrap();
                fs::set_permissions(&binary, fs::Permissions::from_mode(0o700)).unwrap();
                let environment = TestEnvironment::new([(
                    FX_BINARY_VARIABLE,
                    binary.to_string_lossy().into_owned(),
                )]);
                let config = FxConfig::new(Rc::new(environment));
                let (release, held) = oneshot::channel();
                let (started, running) = oneshot::channel();
                let held = Rc::new(RefCell::new(Some(held)));
                let started = Rc::new(RefCell::new(Some(started)));
                let calls = Rc::new(Cell::new(0));
                let runner: Rc<RunFxStatus> = Rc::new({
                    let calls = calls.clone();
                    move |_| {
                        let attempt = calls.replace(calls.get() + 1);
                        let held = if attempt == 0 {
                            held.borrow_mut().take()
                        } else {
                            None
                        };
                        let started = if attempt == 0 {
                            started.borrow_mut().take()
                        } else {
                            None
                        };
                        async move {
                            if attempt == 0 {
                                if let Some(started) = started {
                                    let _ = started.send(());
                                }
                                return Ok(held.unwrap().await?);
                            }
                            Ok(test_status("new"))
                        }
                        .boxed_local()
                    }
                });
                let probes = Rc::new(FxProbes::with_status_runner(config, runner));
                let run_models: Rc<RunModels> = Rc::new(|_| {
                    async move { panic!("strict cached key must not run fx models") }.boxed_local()
                });
                let listings = Rc::new(ModelListings::with_models(probes.clone(), run_models));
                let signal = CancellationToken::new();
                let ordinary = tokio::task::spawn_local({
                    let listings = listings.clone();
                    let signal = signal.clone();
                    async move { listings.list(&signal).await }
                });
                running.await.unwrap();
                let (binary, strict, _) = probes.status(None).await.unwrap();
                let key_b = listing_key(&binary, &strict).unwrap();
                listings.cached.borrow_mut().select(&key_b);
                listings.cached.borrow_mut().publish(
                    &key_b,
                    Some(Listing {
                        result: Ok(vec![model("b", "B", None)]),
                        listed_at: Instant::now(),
                    }),
                );
                release.send(test_status("old")).unwrap();
                let models = ordinary.await.unwrap().unwrap();
                assert_eq!(models[0].value, "b");
                assert_eq!(listings.cached.borrow().key, key_b);
                assert_eq!(calls.get(), 2);
            })
            .await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn superseded_strict_status_cannot_evict_a_newer_strict_key() {
        use crate::config::{FX_BINARY_VARIABLE, FxConfig};
        use crate::status::RunFxStatus;
        use garcon_test_doubles::TestEnvironment;
        use std::{fs, os::unix::fs::PermissionsExt};
        use tokio::sync::oneshot;

        tokio::task::LocalSet::new()
            .run_until(async {
                let directory = tempfile::tempdir().unwrap();
                let binary = directory.path().join("fx");
                fs::write(&binary, "#!/bin/sh\necho 0.0.20\n").unwrap();
                fs::set_permissions(&binary, fs::Permissions::from_mode(0o700)).unwrap();
                let environment = TestEnvironment::new([(
                    FX_BINARY_VARIABLE,
                    binary.to_string_lossy().into_owned(),
                )]);
                let config = FxConfig::new(Rc::new(environment));
                let (release_a, held_a) = oneshot::channel();
                let (release_b, held_b) = oneshot::channel();
                let (started_a, running_a) = oneshot::channel();
                let (started_b, running_b) = oneshot::channel();
                let held_a = Rc::new(RefCell::new(Some(held_a)));
                let held_b = Rc::new(RefCell::new(Some(held_b)));
                let started_a = Rc::new(RefCell::new(Some(started_a)));
                let started_b = Rc::new(RefCell::new(Some(started_b)));
                let calls = Rc::new(Cell::new(0));
                let runner: Rc<RunFxStatus> = Rc::new({
                    let calls = calls.clone();
                    move |_| {
                        let attempt = calls.replace(calls.get() + 1);
                        let held = if attempt == 0 {
                            held_a.borrow_mut().take()
                        } else if attempt == 1 {
                            held_b.borrow_mut().take()
                        } else {
                            None
                        };
                        let started = if attempt == 0 {
                            started_a.borrow_mut().take()
                        } else if attempt == 1 {
                            started_b.borrow_mut().take()
                        } else {
                            None
                        };
                        async move {
                            if let Some(started) = started {
                                let _ = started.send(());
                            }
                            if attempt < 2 {
                                return Ok(held.unwrap().await?);
                            }
                            Ok(test_status("new"))
                        }
                        .boxed_local()
                    }
                });
                let probes = Rc::new(FxProbes::with_status_runner(config, runner));
                let model_calls = Rc::new(Cell::new(0));
                let (release_models, held_models) = oneshot::channel();
                let (models_started, running_models) = oneshot::channel();
                let held_models = Rc::new(RefCell::new(Some(held_models)));
                let models_started = Rc::new(RefCell::new(Some(models_started)));
                let run_models: Rc<RunModels> = Rc::new({
                    let model_calls = model_calls.clone();
                    move |_| {
                        model_calls.set(model_calls.get() + 1);
                        let held = held_models.borrow_mut().take();
                        let started = models_started.borrow_mut().take();
                        async move {
                            if let Some(started) = started {
                                let _ = started.send(());
                            }
                            held.expect("one shared model probe").await?;
                            Ok(vec![model("b", "B", None)])
                        }
                        .boxed_local()
                    }
                });
                let listings = Rc::new(ModelListings::with_models(probes, run_models));
                let signal = CancellationToken::new();
                let older = tokio::task::spawn_local({
                    let listings = listings.clone();
                    let signal = signal.clone();
                    async move { listings.list_strict(&signal, false).await }
                });
                running_a.await.unwrap();
                let newer = tokio::task::spawn_local({
                    let listings = listings.clone();
                    let signal = signal.clone();
                    async move { listings.list_strict(&signal, false).await }
                });
                running_b.await.unwrap();
                release_a.send(test_status("old")).unwrap();
                tokio::task::yield_now().await;
                release_b.send(test_status("new")).unwrap();
                running_models.await.unwrap();
                let mut attachment_polls = 0;
                loop {
                    let attached = listings
                        .in_flight
                        .borrow()
                        .values()
                        .next()
                        .map(|probe| probe.handles());
                    if attached == Some(3) {
                        break;
                    }
                    attachment_polls += 1;
                    assert!(attachment_polls < 100, "strict readers did not coalesce");
                    tokio::task::yield_now().await;
                }
                release_models.send(()).unwrap();
                assert_eq!(newer.await.unwrap().unwrap()[0].value, "b");
                assert_eq!(older.await.unwrap().unwrap()[0].value, "b");
                assert_eq!(calls.get(), 2);
                assert_eq!(
                    listings.list_strict(&signal, false).await.unwrap()[0].value,
                    "b"
                );
                let key_b = listing_key(&binary.to_string_lossy(), &test_status("new")).unwrap();
                assert_eq!(listings.cached.borrow().key, key_b);
                assert_eq!(model_calls.get(), 1);
                assert_eq!(calls.get(), 3);
            })
            .await;
    }

    #[cfg(unix)]
    async fn assert_generation_fallback_uses_current_binary_without_cache_mutation(strict: bool) {
        use crate::config::FxConfig;
        use crate::status::RunFxStatus;
        use std::{fs, os::unix::fs::PermissionsExt};

        tokio::task::LocalSet::new()
            .run_until(async {
                let directory = tempfile::tempdir().unwrap();
                let binary_a = directory.path().join("fx-a");
                let binary_b = directory.path().join("fx-b");
                for binary in [&binary_a, &binary_b] {
                    fs::write(binary, "#!/bin/sh\necho 0.0.20\n").unwrap();
                    fs::set_permissions(binary, fs::Permissions::from_mode(0o700)).unwrap();
                }
                let environment = Rc::new(BinaryEnvironment::default());
                environment
                    .0
                    .replace(binary_a.to_string_lossy().into_owned());
                let config = FxConfig::new(environment.clone());
                let owner = Rc::new(RefCell::new(None::<Rc<FxProbes>>));
                let calls = Rc::new(Cell::new(0));
                let runner: Rc<RunFxStatus> = Rc::new({
                    let owner = owner.clone();
                    let calls = calls.clone();
                    let environment = environment.clone();
                    let binary_b = binary_b.clone();
                    move |_| {
                        let attempt = calls.replace(calls.get() + 1);
                        let probes = owner.borrow().as_ref().unwrap().clone();
                        probes.advance_status_generation();
                        if attempt == 2 {
                            environment
                                .0
                                .replace(binary_b.to_string_lossy().into_owned());
                        }
                        async { Ok(test_status("same")) }.boxed_local()
                    }
                });
                let probes = Rc::new(FxProbes::with_status_runner(config, runner));
                owner.replace(Some(probes.clone()));
                let model_calls = Rc::new(Cell::new(0));
                let model_binaries = Rc::new(RefCell::new(Vec::new()));
                let run_models: Rc<RunModels> = Rc::new({
                    let model_calls = model_calls.clone();
                    let model_binaries = model_binaries.clone();
                    move |binary| {
                        model_calls.set(model_calls.get() + 1);
                        model_binaries.borrow_mut().push(binary);
                        async { Ok(vec![model("b", "B", None)]) }.boxed_local()
                    }
                });
                let listings = ModelListings::with_models(probes.clone(), run_models);
                let key_b = listing_key(&binary_b.to_string_lossy(), &test_status("same")).unwrap();
                listings.cached.borrow_mut().select(&key_b);
                listings.cached.borrow_mut().publish(
                    &key_b,
                    Some(Listing {
                        result: Ok(vec![model("cached-sentinel", "Cached Sentinel", None)]),
                        listed_at: Instant::now(),
                    }),
                );
                let signal = CancellationToken::new();
                let models = if strict {
                    listings.list_strict(&signal, false).await.unwrap()
                } else {
                    listings.list(&signal).await.unwrap()
                };
                assert_eq!(models[0].value, "b");
                assert_eq!(calls.get(), STATUS_GENERATION_ATTEMPTS);
                assert_eq!(model_calls.get(), 1);
                assert_eq!(
                    model_binaries.borrow().as_slice(),
                    &[binary_b.to_string_lossy().into_owned()]
                );
                assert_eq!(listings.cached.borrow().key, key_b);
                assert_eq!(
                    listings
                        .cached
                        .borrow()
                        .listing
                        .as_ref()
                        .unwrap()
                        .result
                        .as_ref()
                        .unwrap()[0]
                        .value,
                    "cached-sentinel"
                );
            })
            .await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn ordinary_generation_changes_fall_back_without_mutating_listing_cache() {
        assert_generation_fallback_uses_current_binary_without_cache_mutation(false).await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn strict_generation_changes_fall_back_without_mutating_listing_cache() {
        assert_generation_fallback_uses_current_binary_without_cache_mutation(true).await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn strict_listing_does_not_join_an_expired_background_swr_probe() {
        use crate::config::{FX_BINARY_VARIABLE, FxConfig};
        use crate::status::RunFxStatus;
        use garcon_test_doubles::TestEnvironment;
        use std::{fs, os::unix::fs::PermissionsExt};
        use tokio::sync::oneshot;

        tokio::task::LocalSet::new()
            .run_until(async {
                let directory = tempfile::tempdir().unwrap();
                let binary = directory.path().join("fx");
                fs::write(&binary, "#!/bin/sh\necho 0.0.20\n").unwrap();
                fs::set_permissions(&binary, fs::Permissions::from_mode(0o700)).unwrap();
                let environment = TestEnvironment::new([(
                    FX_BINARY_VARIABLE,
                    binary.to_string_lossy().into_owned(),
                )]);
                let config = FxConfig::new(Rc::new(environment));
                let status_runner: Rc<RunFxStatus> =
                    Rc::new(|_| async { Ok(test_status("same")) }.boxed_local());
                let probes = Rc::new(FxProbes::with_status_runner(config, status_runner));
                let (release, held) = oneshot::channel();
                let (started, running) = oneshot::channel();
                let held = Rc::new(RefCell::new(Some(held)));
                let started = Rc::new(RefCell::new(Some(started)));
                let calls = Rc::new(Cell::new(0));
                let runner: Rc<RunModels> = Rc::new({
                    let calls = calls.clone();
                    move |_| {
                        let attempt = calls.replace(calls.get() + 1);
                        let held = if attempt == 1 {
                            held.borrow_mut().take()
                        } else {
                            None
                        };
                        let started = if attempt == 1 {
                            started.borrow_mut().take()
                        } else {
                            None
                        };
                        async move {
                            match attempt {
                                0 => Ok(vec![model("old", "Old", None)]),
                                1 => {
                                    if let Some(started) = started {
                                        let _ = started.send(());
                                    }
                                    Ok(held.unwrap().await?)
                                }
                                _ => Ok(vec![model("fresh", "Fresh", None)]),
                            }
                        }
                        .boxed_local()
                    }
                });
                let listings = ModelListings::with_models(probes, runner);
                let signal = CancellationToken::new();
                assert_eq!(listings.list(&signal).await.unwrap()[0].value, "old");
                listings
                    .cached
                    .borrow_mut()
                    .listing
                    .as_mut()
                    .unwrap()
                    .listed_at -= MODEL_LISTING_REUSE;
                assert_eq!(listings.list(&signal).await.unwrap()[0].value, "old");
                running.await.unwrap();
                assert_eq!(
                    listings.list_strict(&signal, false).await.unwrap()[0].value,
                    "fresh"
                );
                release
                    .send(vec![model("old-swr", "Old SWR", None)])
                    .unwrap();
                let old = listings
                    .in_flight
                    .borrow()
                    .values()
                    .next()
                    .cloned()
                    .unwrap();
                assert_eq!(old.await.unwrap()[0].value, "old-swr");
                assert_eq!(listings.list(&signal).await.unwrap()[0].value, "fresh");
                assert_eq!(calls.get(), 3);
            })
            .await;
    }

    const CATALOG: &str = concat!(
        "{\"kind\":\"models\",\"count\":3,\"shown_count\":3,\"more_count\":0,\"private_models_hidden\":true,",
        "\"ids\":[\"synthetic/ladder\",\"synthetic/plain\",\"synthetic/ladder\"],",
        "\"models\":[",
        "{\"id\":\"synthetic/ladder\",\"name\":\"Synthetic Ladder\",\"efforts\":[\"low\",\"medium\",\"high\",\"xhigh\",\"max\",\"instant\"],\"fast\":true,\"ultrafast\":false},",
        "{\"id\":\"synthetic/plain\",\"name\":\"\",\"efforts\":[],\"fast\":false,\"ultrafast\":false}],",
        "\"connections\":[{\"name\":\"other\",\"source\":\"settings\",\"ids\":[\"other/hidden\"]}]}"
    );

    #[test]
    fn offers_the_listed_connection_once_with_only_mapped_efforts() {
        let options = parse_fx_models(CATALOG).unwrap();
        assert_eq!(
            options
                .iter()
                .map(|option| (option.value.as_str(), option.label.as_str()))
                .collect::<Vec<_>>(),
            [
                ("synthetic/ladder", "Synthetic Ladder"),
                ("synthetic/plain", "synthetic/plain"),
            ],
            "other connections and repeated ids stay out of the catalog"
        );
        assert_eq!(
            options[0].thinking_modes,
            Some(vec![
                ThinkingMode::None,
                ThinkingMode::Low,
                ThinkingMode::Medium,
                ThinkingMode::High,
                ThinkingMode::Xhigh,
                ThinkingMode::Max,
            ]),
            "fx auto stays the default and unmapped efforts are not offered"
        );
        assert_eq!(options[1].thinking_modes, Some(vec![ThinkingMode::None]));
        assert!(
            options
                .iter()
                .all(|option| option.supports_images.is_none())
        );
    }

    #[test]
    fn accepts_a_connection_without_details_and_an_empty_catalog() {
        let options =
            parse_fx_models("{\"kind\":\"models\",\"count\":1,\"ids\":[\"synthetic/only\"]}")
                .unwrap();
        assert_eq!(options[0].label, "synthetic/only");
        assert_eq!(options[0].thinking_modes, Some(vec![ThinkingMode::None]));
        assert!(
            parse_fx_models("{\"kind\":\"models\",\"count\":0,\"ids\":[]}")
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn refuses_output_that_is_not_a_complete_fx_catalog() {
        for (name, output) in [
            ("empty", String::new()),
            ("not json", "synthetic/model".to_owned()),
            ("another kind", "{\"kind\":\"status\",\"ids\":[]}".to_owned()),
            ("no ids", "{\"kind\":\"models\",\"count\":1}".to_owned()),
            ("blank id", "{\"kind\":\"models\",\"ids\":[\" \"]}".to_owned()),
            (
                "truncated",
                "{\"kind\":\"models\",\"more_count\":2,\"ids\":[\"synthetic/a\"]}".to_owned(),
            ),
            (
                "transport failure",
                "{\"kind\":\"models\",\"error\":\"could not list models: Unavailable\",\"code\":\"Unavailable\"}".to_owned(),
            ),
        ] {
            let error = parse_fx_models(&output).unwrap_err();
            assert_eq!(
                error.code,
                Code::UNAVAILABLE,
                "{name}"
            );
        }
    }

    #[test]
    fn reads_a_complete_catalog_from_the_javascript_number_wire_parser() {
        let options = parse_fx_models(
            "{\"kind\":\"models\",\"more_count\":0.0,\"ids\":[\"synthetic/model\"]}",
        )
        .unwrap();
        assert_eq!(options.len(), 1);
        for more_count in ["0.5", "-1", "null", "\"0\""] {
            let output = format!(
                "{{\"kind\":\"models\",\"more_count\":{more_count},\"ids\":[\"synthetic/model\"]}}"
            );
            assert!(parse_fx_models(&output).is_err(), "{more_count}");
        }
    }

    #[test]
    fn maps_only_the_effort_ladder() {
        for effort in ["low", "medium", "high", "xhigh", "max"] {
            assert_eq!(
                thinking_mode(effort).map(|mode| mode.as_str()),
                Some(effort)
            );
        }
        for effort in ["auto", "none", "minimal", "instant", "ultra", "High", ""] {
            assert_eq!(thinking_mode(effort), None, "{effort}");
        }
    }
}
