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
use garcon_base::{
    log::AgentLogger,
    panic_containment::{defer, test_fault},
};
use garcon_contract::chat_modes::ThinkingMode;
use garcon_interface::abort_signal::AbortSignal;
use garcon_interface::resources::ExecutorResult;
use garcon_js::Clock;
use serde_json::{Map, Value, json};
use tokio::{sync::oneshot, task::spawn_local};

use super::{
    endpoint_coordinator::OpenCodeEndpointCoordinator,
    model_catalog::{
        OpenCodeModelOption, configured_providers_from_result,
        connected_providers_from_list_result, models_from_providers,
    },
    request_control::with_abortable_timeout,
    sdk_client::{OpenCodeClient, OpenCodeRequest},
    sdk_result::{OpenCodeSdkResult, throw_open_code_result_error},
    thinking_variant::resolve_open_code_thinking_variant,
};
use crate::{errors::error_of, logging::log_fields, runtime::UnsupportedServiceProxy};

const DEFAULT_CACHE_TTL: Duration = Duration::from_secs(5 * 60);
const PLUGIN_WARMUP_LIMIT: Duration = Duration::from_secs(5);
pub(super) const DEFAULT_DISCOVERY_TIMEOUT: Duration =
    PLUGIN_WARMUP_LIMIT.saturating_add(Duration::from_secs(3));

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
    freshness: CatalogFreshness,
}

#[derive(Clone, Copy)]
enum CatalogFreshness {
    Warming,
    Invalidated,
    Ready(i64),
}

type PendingModels = Shared<LocalBoxFuture<'static, Vec<OpenCodeModelOption>>>;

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
        if let Some(cache) = self.cache.borrow_mut().as_mut()
            && matches!(cache.freshness, CatalogFreshness::Ready(_))
        {
            cache.freshness = CatalogFreshness::Invalidated;
        }
    }

    pub async fn get_models(self: &Rc<Self>) -> Vec<OpenCodeModelOption> {
        let available = match self.host() {
            Some(host) => host.is_available().await,
            None => false,
        };
        if !available {
            return Vec::new();
        }
        if self
            .host()
            .is_some_and(|host| host.is_temporarily_unavailable())
            || self.cache_is_fresh()
        {
            return self.models();
        }
        let pending = self.pending.borrow().clone();
        let pending = pending.unwrap_or_else(|| {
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
        });
        pending.await
    }

    pub async fn declared_thinking_modes(
        self: &Rc<Self>,
        model: &str,
    ) -> Option<Vec<ThinkingMode>> {
        if !self.cache_is_fresh() {
            self.get_models().await;
        }
        self.cached_modes(model).or_else(|| {
            self.cache.borrow().as_ref().and_then(|cache| {
                matches!(cache.freshness, CatalogFreshness::Warming).then(Vec::new)
            })
        })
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

    pub async fn resolve_thinking_variant_for_turn(
        self: &Rc<Self>,
        model: Option<&str>,
        thinking_mode: Option<ThinkingMode>,
    ) -> Option<String> {
        let mode = thinking_mode?;
        if mode == ThinkingMode::None && self.cache.borrow().is_none() {
            return None;
        }
        let declared = match model.filter(|model| !model.is_empty()) {
            Some(model) => self.declared_thinking_modes(model).await,
            None => None,
        };
        resolve_variant(Some(mode), declared)
    }

    fn host(&self) -> Option<Rc<dyn OpenCodeModelDiscoveryHost>> {
        self.options.host.upgrade()
    }

    fn instance_generation(&self) -> Option<u64> {
        self.host().map(|host| host.instance_generation())
    }

    fn cache_is_fresh(&self) -> bool {
        let ttl = self.options.cache_ttl.unwrap_or(DEFAULT_CACHE_TTL);
        let now = self.options.clock.now_ms();
        self.cache.borrow().as_ref().is_some_and(|cache| {
            let CatalogFreshness::Ready(fetched_at) = cache.freshness else {
                return false;
            };
            Duration::from_millis(u64::try_from(now.saturating_sub(fetched_at)).unwrap_or(0)) < ttl
        })
    }

    async fn load(self: &Rc<Self>) -> Vec<OpenCodeModelOption> {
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
            Ok(mut catalog) => {
                if matches!(catalog.freshness, CatalogFreshness::Warming)
                    && let Some(previous) = self.cache.take()
                {
                    let mut merged = indexmap::IndexMap::new();
                    for mut entry in previous.models {
                        entry.thinking_modes = None;
                        merged.insert(entry.value.clone(), entry);
                    }
                    for entry in catalog.models {
                        merged.insert(entry.value.clone(), entry);
                    }
                    catalog.models = merged.into_values().collect();
                }
                self.cache.replace(Some(catalog));
                if let Some((host, generation)) = self.host().zip(generation) {
                    host.mark_available(generation);
                }
                self.models()
            }
            Err(failure) if error_of::<UnsupportedServiceProxy>(failure.as_ref()).is_some() => {
                self.models()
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
                self.models()
            }
        }
    }

    async fn discover(&self, client: Rc<dyn OpenCodeClient>) -> ExecutorResult<OpenCodeModelCache> {
        let configured = client.supports_config_providers();
        let (operation, label) = if configured {
            (OpenCodeRequest::ConfigProviders, "OpenCode model discovery")
        } else {
            (OpenCodeRequest::ProviderList, "OpenCode provider list")
        };
        let timeout = self
            .options
            .discovery_timeout
            .unwrap_or(DEFAULT_DISCOVERY_TIMEOUT);
        let (result, ready) = with_abortable_timeout(
            |signal| async move { read_catalog(client.as_ref(), operation, timeout, &signal).await },
            Some(timeout),
            label,
            None,
        )
        .await?;
        throw_open_code_result_error(&result, label)?;
        let freshness = if ready {
            CatalogFreshness::Ready(self.options.clock.now_ms())
        } else {
            CatalogFreshness::Warming
        };
        let models = if let Some(models) = result["data"].as_array() {
            models
                .iter()
                .filter(|model| model["enabled"] != false)
                .filter_map(|model| {
                    let provider = model["providerID"].as_str()?;
                    let id = model["id"].as_str()?;
                    let name = model["name"].as_str().unwrap_or(id);
                    let variants = Value::Object(Map::from_iter(
                        model["variants"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter_map(|v| Some((v["id"].as_str()?.to_owned(), json!({})))),
                    ));
                    Some(OpenCodeModelOption {
                        value: format!("{provider}/{id}"),
                        label: format!("{provider}: {name}"),
                        supports_images: model["capabilities"]["input"].as_array().map(|types| {
                            types
                                .iter()
                                .filter_map(Value::as_str)
                                .any(|kind| kind.starts_with("image"))
                        }),
                        thinking_modes: crate::thinking_variant::thinking_modes_from_variants(
                            &variants,
                        )
                        .or_else(|| Some(Vec::new())),
                    })
                })
                .collect()
        } else {
            let providers: Vec<_> = if configured {
                configured_providers_from_result(&result).iter().collect()
            } else {
                connected_providers_from_list_result(&result)
            };
            models_from_providers(&providers)
        };
        Ok(OpenCodeModelCache { models, freshness })
    }
}

pub(super) async fn read_catalog(
    client: &dyn OpenCodeClient,
    operation: OpenCodeRequest,
    timeout: Duration,
    signal: &AbortSignal,
) -> ExecutorResult<(OpenCodeSdkResult, bool)> {
    let warmup = async {
        loop {
            let plugins = client
                .request(OpenCodeRequest::Plugins, Map::new(), signal)
                .await?;
            throw_open_code_result_error(&plugins, "OpenCode plugin discovery")?;
            if plugins["data"]
                .as_array()
                .is_some_and(|plugins| !plugins.is_empty())
            {
                return Ok::<_, Box<dyn std::error::Error>>(());
            }
            tokio::select! {
                biased;
                () = signal.token().cancelled() => return Err(signal.abort_reason().into()),
                () = tokio::time::sleep(Duration::from_millis(25)) => {}
            }
        }
    };
    let budget = (timeout - timeout / 3).min(PLUGIN_WARMUP_LIMIT);
    let ready = match tokio::time::timeout(budget, warmup).await {
        Ok(result) => {
            result?;
            true
        }
        Err(_) => false,
    };
    signal.throw_if_aborted()?;
    let result = client.request(operation, Map::new(), signal).await?;
    Ok((result, ready))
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
