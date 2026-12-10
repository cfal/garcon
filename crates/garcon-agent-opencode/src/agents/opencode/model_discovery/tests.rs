use std::collections::VecDeque;

use async_trait::async_trait;
use garcon_interface::abort_signal::AbortSignal;
use garcon_js::{ManualClock, json::Opaque};
use indexmap::IndexMap;
use serde_json::Value;
use tokio::task::LocalSet;

use super::*;
use crate::agents::opencode::{
    endpoint_coordinator::OpenCodeEndpointCoordinatorOptions, instance_lifecycle::OpenCodeInstance,
    sdk_client::OpenCodeEnvelopes, sdk_result::OpenCodeSdkResult,
};
use crate::errors::error;

struct CatalogClient {
    configured: bool,
    requests: RefCell<Vec<OpenCodeRequest>>,
    replies: RefCell<VecDeque<Option<Value>>>,
}

#[async_trait(?Send)]
impl OpenCodeClient for CatalogClient {
    async fn request(
        &self,
        request: OpenCodeRequest,
        _: Map<String, Value>,
        signal: &AbortSignal,
    ) -> ExecutorResult<OpenCodeSdkResult> {
        self.requests.borrow_mut().push(request);
        let reply = self
            .replies
            .borrow_mut()
            .pop_front()
            .expect("fixture reply");
        if let Some(payload) = reply {
            return Ok(OpenCodeSdkResult::success(payload, 200));
        }
        signal.token().cancelled().await;
        Err(signal.abort_reason().into())
    }

    async fn global_events(&self, _: &AbortSignal) -> ExecutorResult<OpenCodeEnvelopes> {
        Err(error("Error", "Unexpected global stream"))
    }

    fn supports_config_providers(&self) -> bool {
        self.configured
    }
    fn supports_move_session(&self) -> bool {
        false
    }
}

struct Logger;

impl AgentLogger for Logger {
    fn debug(&self, _: &str, _: Option<&IndexMap<String, Opaque>>) {}
    fn info(&self, _: &str, _: Option<&IndexMap<String, Opaque>>) {}
    fn warn(&self, _: &str, _: Option<&IndexMap<String, Opaque>>) {}
    fn error(&self, _: &str, _: Option<&IndexMap<String, Opaque>>) {}
}

#[derive(Default)]
struct Host {
    cooldown: RefCell<Vec<(String, u64)>>,
}

#[async_trait(?Send)]
impl OpenCodeModelDiscoveryHost for Host {
    async fn is_available(&self) -> bool {
        true
    }
    fn is_temporarily_unavailable(&self) -> bool {
        !self.cooldown.borrow().is_empty()
    }
    fn instance_generation(&self) -> u64 {
        17
    }
    fn mark_available(&self, _: u64) {}
    fn mark_temporarily_unavailable(&self, reason: String, generation: u64) -> bool {
        self.cooldown.borrow_mut().push((reason, generation));
        true
    }
}

struct Fixture {
    discovery: Rc<OpenCodeModelDiscovery>,
    client: Rc<CatalogClient>,
    clock: Rc<ManualClock>,
    host: Rc<Host>,
}

fn fixture(configured: bool, replies: impl IntoIterator<Item = Option<Value>>) -> Fixture {
    let client = Rc::new(CatalogClient {
        configured,
        requests: RefCell::default(),
        replies: RefCell::new(replies.into_iter().collect()),
    });
    let instance = Rc::new(OpenCodeInstance {
        client: client.clone(),
        base_url: None,
        server: None,
        close: None,
    });
    let endpoint = OpenCodeEndpointCoordinator::new(OpenCodeEndpointCoordinatorOptions {
        assert_available: Rc::new(|| Box::pin(std::future::ready(Ok(())))),
        ensure_unlocked: Rc::new(move || {
            let instance = instance.clone();
            async { Ok(instance) }.boxed_local()
        }),
        logger: Rc::new(Logger),
        on_activity: Rc::new(|| {}),
    });
    let clock = Rc::new(ManualClock::new(500));
    let host = Rc::new(Host::default());
    let discovery = OpenCodeModelDiscovery::new(OpenCodeModelDiscoveryOptions {
        cache_ttl: Some(Duration::from_millis(20)),
        discovery_timeout: Some(Duration::from_millis(10)),
        logger: Rc::new(Logger),
        endpoint,
        host: Rc::downgrade(&host) as Weak<dyn OpenCodeModelDiscoveryHost>,
        clock: clock.clone(),
    });
    Fixture {
        discovery,
        client,
        clock,
        host,
    }
}

fn catalog() -> Value {
    json!({"providers":[{"id":"fixture","models":{"a":{"variants":{"high":{}}}}}]})
}

#[tokio::test(start_paused = true)]
async fn deduplicates_hanging_model_discovery_and_suppresses_retries_during_cooldown() {
    LocalSet::new()
        .run_until(async {
            let Fixture {
                discovery,
                client,
                host,
                ..
            } = fixture(true, [None]);
            let (one, two) = futures::join!(discovery.get_models(), discovery.get_models());
            assert!(one.is_empty() && two.is_empty());
            assert_eq!(
                *host.cooldown.borrow(),
                [(
                    "OpenCode model discovery timed out after 10ms".to_owned(),
                    17
                )]
            );
            assert!(discovery.get_models().await.is_empty());
            assert_eq!(
                *client.requests.borrow(),
                [OpenCodeRequest::ConfigProviders]
            );
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn returns_cached_models_when_a_stale_refresh_times_out() {
    LocalSet::new()
        .run_until(async {
            let Fixture {
                discovery,
                client,
                clock,
                host,
            } = fixture(true, [Some(catalog()), None, Some(catalog())]);
            let expected = discovery.get_models().await;
            assert_eq!(expected[0].value, "fixture/a");
            clock.advance(21);
            assert_eq!(discovery.get_models().await, expected);
            assert!(!host.cooldown.borrow().is_empty());
            assert_eq!(discovery.get_models().await, expected);
            assert_eq!(client.requests.borrow().len(), 2);
            host.cooldown.borrow_mut().clear();
            assert_eq!(discovery.get_models().await, expected);
            assert_eq!(client.requests.borrow().len(), 3);
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn refreshes_a_catalog_fetched_at_the_start_of_time_once_the_clock_reaches_its_end() {
    LocalSet::new()
        .run_until(async {
            let Fixture {
                discovery,
                client,
                clock,
                host: _host,
            } = fixture(true, [Some(catalog()), Some(catalog())]);
            clock.set(i64::MIN);
            assert_eq!(discovery.get_models().await[0].value, "fixture/a");
            clock.set(i64::MAX);
            assert_eq!(discovery.get_models().await[0].value, "fixture/a");
            assert_eq!(client.requests.borrow().len(), 2);
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn downgrades_effort_against_a_cold_catalog_by_discovering_once_per_turn() {
    LocalSet::new()
        .run_until(async {
            let Fixture {
                discovery,
                client,
                host: _host,
                ..
            } = fixture(true, [Some(catalog())]);
            assert_eq!(
                discovery
                    .resolve_thinking_variant_for_turn(Some("fixture/a"), Some(ThinkingMode::Max))
                    .await
                    .as_deref(),
                Some("high")
            );
            assert_eq!(
                discovery
                    .resolve_thinking_variant_for_turn(
                        Some("fixture/missing"),
                        Some(ThinkingMode::Xhigh)
                    )
                    .await
                    .as_deref(),
                Some("xhigh")
            );
            assert_eq!(client.requests.borrow().len(), 1);
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn falls_back_to_provider_list_when_the_sdk_has_no_config_providers_method() {
    LocalSet::new().run_until(async {
        let payload = json!({"all":[{"id":"fixture","models":{"a":{}}},{"id":"disabled","models":{"b":{}}}],"connected":["fixture"]});
        let Fixture { discovery, client, host: _host, .. } = fixture(false, [Some(payload)]);
        let models = discovery.get_models().await;
        assert_eq!(models.iter().map(|model| model.value.as_str()).collect::<Vec<_>>(), ["fixture/a"]);
        assert_eq!(*client.requests.borrow(), [OpenCodeRequest::ProviderList]);
    }).await;
}
