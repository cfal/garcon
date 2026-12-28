use std::{
    cell::{Cell, RefCell},
    rc::{Rc, Weak},
    time::Duration,
};

use async_trait::async_trait;
use futures::{
    FutureExt,
    future::{LocalBoxFuture, Shared},
};
use garcon_agents_common::{
    execution::admission::check_signal, shared::shared_probe::wait_unless_aborted,
};
use garcon_base::{
    log::AgentLogger,
    panic_containment::{defer, test_fault},
};
use garcon_contract::chat_modes::ThinkingMode;
use garcon_interface::resources::ExecutorResult;
use garcon_js::Clock;
use serde_json::{Map, json};
use tokio::{sync::oneshot, task::spawn_local};
use tokio_util::sync::CancellationToken;

use super::{
    endpoint_coordinator::OpenCodeEndpointCoordinator,
    model_catalog::{
        OpenCodeModelOption, configured_providers_from_result,
        connected_providers_from_list_result, models_from_providers,
    },
    request_control::with_abortable_timeout,
    sdk_client::{OpenCodeClient, OpenCodeRequest},
    thinking_variant::resolve_open_code_thinking_variant,
};
use crate::logging::log_fields;

const DEFAULT_CACHE_TTL: Duration = Duration::from_secs(5 * 60);
const MAX_STALE_AGE: Duration = Duration::from_secs(15 * 60);
const DEFAULT_DISCOVERY_TIMEOUT: Duration = Duration::from_secs(10);

#[async_trait(?Send)]
pub trait OpenCodeModelDiscoveryHost {
    async fn is_available(&self) -> bool;
    fn is_temporarily_unavailable(&self) -> bool;
    fn instance_generation(&self) -> u64;
    fn mark_available(&self, generation: u64);
    fn mark_temporarily_unavailable(&self, reason: String, generation: u64) -> bool;
}

pub struct OpenCodeModelDiscoveryOptions {
    pub cache_ttl: Option<Duration>,
    pub discovery_timeout: Option<Duration>,
    pub logger: Rc<dyn AgentLogger>,
    pub endpoint: Rc<OpenCodeEndpointCoordinator>,
    pub host: Weak<dyn OpenCodeModelDiscoveryHost>,
    pub clock: Rc<dyn Clock>,
}

struct OpenCodeModelCache {
    models: Vec<OpenCodeModelOption>,
    fetched_at: Option<i64>,
}

#[derive(Clone, Default)]
struct DiscoveryResult {
    models: Vec<OpenCodeModelOption>,
    refreshed: bool,
}

type PendingModels = Shared<LocalBoxFuture<'static, DiscoveryResult>>;

pub struct OpenCodeModelDiscovery {
    options: OpenCodeModelDiscoveryOptions,
    cache: RefCell<Option<OpenCodeModelCache>>,
    pending: RefCell<Option<PendingModels>>,
}

impl OpenCodeModelDiscovery {
    pub fn new(options: OpenCodeModelDiscoveryOptions) -> Rc<Self> {
        Rc::new(Self {
            options,
            cache: RefCell::default(),
            pending: RefCell::default(),
        })
    }

    pub fn models(&self) -> Vec<OpenCodeModelOption> {
        self.cache
            .borrow()
            .as_ref()
            .map_or_else(Vec::new, |cache| cache.models.clone())
    }

    pub fn invalidate(&self) {
        if let Some(cache) = self.cache.borrow_mut().as_mut() {
            cache.fetched_at = None;
        }
    }

    pub async fn get_models(self: &Rc<Self>) -> Vec<OpenCodeModelOption> {
        self.get_models_with_signal(None).await.unwrap_or_default()
    }

    pub async fn get_models_with_signal(
        self: &Rc<Self>,
        signal: Option<&CancellationToken>,
    ) -> ExecutorResult<Vec<OpenCodeModelOption>> {
        self.get_models_with_stale_policy(signal, true).await
    }

    pub(crate) async fn get_models_fresh_with_signal(
        self: &Rc<Self>,
        signal: Option<&CancellationToken>,
    ) -> ExecutorResult<Vec<OpenCodeModelOption>> {
        self.get_models_with_stale_policy(signal, false).await
    }

    async fn get_models_with_stale_policy(
        self: &Rc<Self>,
        signal: Option<&CancellationToken>,
        allow_stale: bool,
    ) -> ExecutorResult<Vec<OpenCodeModelOption>> {
        check_signal(signal)?;
        let available = wait_unless_aborted(
            async {
                Ok::<_, Box<dyn std::error::Error>>(match self.host() {
                    Some(host) => host.is_available().await,
                    None => false,
                })
            },
            signal,
        )
        .await?;
        if !available {
            return Ok(Vec::new());
        }
        if self.cache_is_fresh() {
            return Ok(self.models());
        }
        if self
            .host()
            .is_some_and(|host| host.is_temporarily_unavailable())
        {
            return Ok(if allow_stale {
                self.models()
            } else {
                Vec::new()
            });
        }
        check_signal(signal)?;
        let has_warm_catalog = allow_stale && self.cache_can_revalidate();
        let pending = self.start_refresh();
        if has_warm_catalog {
            drop(pending);
            return Ok(self.models());
        }
        let result = wait_unless_aborted(
            async move { Ok::<_, Box<dyn std::error::Error>>(pending.await) },
            signal,
        )
        .await?;
        Ok(if allow_stale || result.refreshed {
            result.models
        } else {
            Vec::new()
        })
    }

    fn start_refresh(self: &Rc<Self>) -> PendingModels {
        let pending = self.pending.borrow().clone();
        pending.unwrap_or_else(|| {
            let (send, receive) = oneshot::channel();
            let pending = async move { receive.await.unwrap_or_default() }
                .boxed_local()
                .shared();
            self.pending.replace(Some(pending.clone()));
            let release = defer({
                let discovery = self.clone();
                move || {
                    discovery.pending.take();
                }
            });
            spawn_local({
                let discovery = self.clone();
                async move {
                    test_fault::maybe_panic("opencode.model_discovery");
                    let models = discovery.load().await;
                    release.run_now();
                    let _ = send.send(models);
                }
            });
            pending
        })
    }

    pub async fn declared_thinking_modes(
        self: &Rc<Self>,
        model: &str,
    ) -> Option<Vec<ThinkingMode>> {
        let cached = self.cached_modes(model);
        if cached.is_some() || self.cache_is_fresh() {
            return cached;
        }
        self.get_models_fresh_with_signal(None)
            .await
            .unwrap_or_default();
        self.cached_modes(model)
    }

    fn cached_modes(&self, model: &str) -> Option<Vec<ThinkingMode>> {
        self.cache
            .borrow()
            .as_ref()?
            .models
            .iter()
            .find(|entry| entry.value == model)?
            .thinking_modes
            .clone()
    }

    pub fn resolve_thinking_variant(
        &self,
        model: Option<&str>,
        thinking_mode: Option<ThinkingMode>,
    ) -> Option<String> {
        let declared = model
            .filter(|model| !model.is_empty())
            .and_then(|model| self.cached_modes(model));
        resolve_variant(thinking_mode, declared)
    }

    pub async fn resolve_thinking_variant_for_turn(
        self: &Rc<Self>,
        model: Option<&str>,
        thinking_mode: Option<ThinkingMode>,
    ) -> Option<String> {
        let Some(model) = model.filter(|model| !model.is_empty()) else {
            return self.resolve_thinking_variant(model, thinking_mode);
        };
        if thinking_mode.is_none_or(|mode| mode == ThinkingMode::None) {
            return self.resolve_thinking_variant(Some(model), thinking_mode);
        }
        resolve_variant(thinking_mode, self.declared_thinking_modes(model).await)
    }

    fn host(&self) -> Option<Rc<dyn OpenCodeModelDiscoveryHost>> {
        self.options.host.upgrade()
    }

    fn instance_generation(&self) -> Option<u64> {
        self.host().map(|host| host.instance_generation())
    }

    fn cache_age(&self) -> Option<Duration> {
        let now = self.options.clock.now_ms();
        self.cache
            .borrow()
            .as_ref()
            .and_then(|cache| cache.fetched_at)
            .map(|fetched_at| {
                Duration::from_millis(u64::try_from(now.saturating_sub(fetched_at)).unwrap_or(0))
            })
    }

    fn cache_is_fresh(&self) -> bool {
        let ttl = self.options.cache_ttl.unwrap_or(DEFAULT_CACHE_TTL);
        self.cache_age().is_some_and(|age| age < ttl)
    }

    fn cache_can_revalidate(&self) -> bool {
        self.cache_age().is_some_and(|age| age < MAX_STALE_AGE)
            && self
                .cache
                .borrow()
                .as_ref()
                .is_some_and(|cache| !cache.models.is_empty())
    }

    async fn load(self: &Rc<Self>) -> DiscoveryResult {
        let generation = Cell::new(None);
        let result = self
            .options
            .endpoint
            .acquire_lease(
                |client| {
                    generation.set(self.instance_generation());
                    self.discover(client)
                },
                None,
                crate::endpoint_coordinator::Acquisition::Discovery,
            )
            .await;
        let generation = generation.get().or_else(|| self.instance_generation());
        match result {
            Ok(models) => {
                self.cache.replace(Some(OpenCodeModelCache {
                    models: models.clone(),
                    fetched_at: Some(self.options.clock.now_ms()),
                }));
                if let Some((host, generation)) = self.host().zip(generation) {
                    host.mark_available(generation);
                }
                DiscoveryResult {
                    models,
                    refreshed: true,
                }
            }
            Err(failure) => {
                let reason = failure.to_string();
                if self
                    .host()
                    .zip(generation)
                    .is_some_and(|(host, generation)| {
                        host.mark_temporarily_unavailable(reason.clone(), generation)
                    })
                {
                    self.options.logger.warn(
                        "OpenCode model discovery is unavailable",
                        Some(&log_fields([("reason", json!(reason))])),
                    );
                }
                let models = if self.cache_can_revalidate() {
                    self.models()
                } else {
                    Vec::new()
                };
                DiscoveryResult {
                    models,
                    refreshed: false,
                }
            }
        }
    }

    async fn discover(
        &self,
        client: Rc<dyn OpenCodeClient>,
    ) -> ExecutorResult<Vec<OpenCodeModelOption>> {
        let configured = client.supports_config_providers();
        let (operation, label) = if configured {
            (OpenCodeRequest::ConfigProviders, "OpenCode model discovery")
        } else {
            (OpenCodeRequest::ProviderList, "OpenCode provider list")
        };
        let result = with_abortable_timeout(
            |signal| async move { client.request(operation, Map::new(), &signal).await },
            Some(
                self.options
                    .discovery_timeout
                    .unwrap_or(DEFAULT_DISCOVERY_TIMEOUT),
            ),
            label,
            None,
        )
        .await?;
        let providers: Vec<_> = if configured {
            configured_providers_from_result(&result).iter().collect()
        } else {
            connected_providers_from_list_result(&result)
        };
        Ok(models_from_providers(&providers))
    }
}

fn resolve_variant(
    thinking_mode: Option<ThinkingMode>,
    declared: Option<Vec<ThinkingMode>>,
) -> Option<String> {
    let declared = declared.map(|modes| {
        modes
            .into_iter()
            .map(|mode| mode.as_str().to_owned())
            .collect::<Vec<_>>()
    });
    resolve_open_code_thinking_variant(thinking_mode.map(ThinkingMode::as_str), declared.as_deref())
}

#[cfg(test)]
mod tests;
