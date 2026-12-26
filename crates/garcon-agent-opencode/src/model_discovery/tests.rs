use std::collections::VecDeque;

use async_trait::async_trait;
use garcon_interface::abort_signal::AbortSignal;
use garcon_js::ManualClock;
use serde_json::Value;
use tokio::task::LocalSet;

use super::*;
use crate::errors::error;
use crate::{
    endpoint_coordinator::OpenCodeEndpointCoordinatorOptions, instance_lifecycle::OpenCodeInstance,
    sdk_client::OpenCodeEnvelopes, sdk_result::OpenCodeSdkResult,
};
use garcon_test_doubles::RecordingLogger;

struct CatalogClient {
    activating: Cell<bool>,
    configured: bool,
    requests: RefCell<Vec<OpenCodeRequest>>,
    replies: RefCell<VecDeque<Option<OpenCodeSdkResult>>>,
}

#[async_trait(?Send)]
impl OpenCodeClient for CatalogClient {
    async fn request(
        &self,
        request: OpenCodeRequest,
        _: Map<String, Value>,
        signal: &AbortSignal,
    ) -> ExecutorResult<OpenCodeSdkResult> {
        if request == OpenCodeRequest::Plugins {
            return Ok(OpenCodeSdkResult::success(
                if self.activating.get() {
                    json!([])
                } else {
                    json!([{"id":"fixture"}])
                },
                200,
            ));
        }
        self.requests.borrow_mut().push(request);
        let reply = self
            .replies
            .borrow_mut()
            .pop_front()
            .expect("fixture reply");
        if let Some(payload) = reply {
            return Ok(payload);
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
        activating: Cell::new(false),
        configured,
        requests: RefCell::default(),
        replies: RefCell::new(
            replies
                .into_iter()
                .map(|reply| reply.map(|data| OpenCodeSdkResult::success(data, 200)))
                .collect(),
        ),
    });
    let instance = Rc::new(OpenCodeInstance {
        applied_proxy: Default::default(),
        client: client.clone(),
        base_url: None,
        server: None,
        close: None,
    });
    let endpoint = OpenCodeEndpointCoordinator::new(OpenCodeEndpointCoordinatorOptions {
        assert_available: Rc::new(|| Box::pin(std::future::ready(Ok(())))),
        ensure_unlocked: Rc::new(move |_| {
            let instance = instance.clone();
            async { Ok(instance) }.boxed_local()
        }),
        logger: Rc::new(RecordingLogger::default()),
        on_activity: Rc::new(|| {}),
    });
    let clock = Rc::new(ManualClock::new(500));
    let host = Rc::new(Host::default());
    let discovery = OpenCodeModelDiscovery::new(OpenCodeModelDiscoveryOptions {
        cache_ttl: Some(Duration::from_millis(20)),
        discovery_timeout: Some(Duration::from_millis(10)),
        logger: Rc::new(RecordingLogger::default()),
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

#[tokio::test(start_paused = true)]
async fn a_partial_catalog_cannot_authorize_an_unknown_variant_or_hide_the_loaded_model() {
    LocalSet::new()
        .run_until(async {
            let Fixture {
                discovery,
                client,
                host,
                ..
            } = fixture(
                true,
                [
                    Some(json!([{"providerID":"builtin","id":"default"}])),
                    Some(json!([{"providerID":"fixture","id":"a","variants":[{"id":"low"}]}])),
                ],
            );
            client.activating.set(true);
            assert_eq!(
                discovery
                    .resolve_thinking_variant_for_turn(Some("fixture/a"), Some(ThinkingMode::High))
                    .await,
                None
            );
            assert!(!discovery.cache_is_fresh());
            assert!(host.cooldown.borrow().is_empty());
            client.activating.set(false);
            assert_eq!(
                discovery
                    .resolve_thinking_variant_for_turn(Some("fixture/a"), Some(ThinkingMode::High))
                    .await
                    .as_deref(),
                Some("low")
            );
            assert!(discovery.cache_is_fresh());
            assert_eq!(client.requests.borrow().len(), 2);
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn default_discovery_waits_for_a_slow_plugin_before_selecting_effort() {
    let Fixture {
        client,
        host: _host,
        ..
    } = fixture(true, [Some(catalog())]);
    client.activating.set(true);
    let signal = AbortSignal::new();
    let (catalog, ()) = tokio::join!(
        read_catalog(
            client.as_ref(),
            OpenCodeRequest::ConfigProviders,
            crate::runtime_options::normalize_open_code_runtime_options(
                &Default::default(),
                &tokio_util::task::TaskTracker::new(),
            )
            .model_discovery_timeout,
            &signal
        ),
        async {
            tokio::time::sleep(Duration::from_secs(3)).await;
            client.activating.set(false);
        }
    );
    let (_, ready) = catalog.unwrap();
    assert!(ready);
    assert_eq!(client.requests.borrow().len(), 1);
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

#[tokio::test(start_paused = true)]
async fn failed_catalog_responses_preserve_stale_models_and_start_cooldown() {
    LocalSet::new()
        .run_until(async {
            for failure in [
                OpenCodeSdkResult::failure(json!({"message":"Unavailable"}), 503),
                OpenCodeSdkResult::thrown(json!({"message":"Disconnected"})),
            ] {
                let Fixture {
                    discovery,
                    client,
                    clock,
                    host,
                } = fixture(true, [Some(catalog())]);
                let models = discovery.get_models().await;
                clock.advance(21);
                client.replies.borrow_mut().push_back(Some(failure));
                assert_eq!(discovery.get_models().await, models);
                assert_eq!(host.cooldown.borrow().len(), 1);
                assert!(!discovery.cache_is_fresh());
                assert_eq!(discovery.declared_thinking_modes("fixture/new").await, None);
            }
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn a_warming_refresh_preserves_the_catalog_but_does_not_guess_effort() {
    LocalSet::new()
        .run_until(async {
            let partial = json!([{"providerID":"fixture","id":"new","variants":[{"id":"low"}]}]);
            let Fixture {
                discovery,
                client,
                clock,
                host: _host,
            } = fixture(
                true,
                [
                    Some(catalog()),
                    Some(partial.clone()),
                    Some(partial),
                    Some(catalog()),
                ],
            );
            assert_eq!(discovery.get_models().await.len(), 1);
            clock.advance(21);
            client.activating.set(true);
            assert_eq!(
                discovery
                    .resolve_thinking_variant_for_turn(
                        Some("fixture/missing"),
                        Some(ThinkingMode::High)
                    )
                    .await,
                None
            );
            assert!(!discovery.cache_is_fresh());
            assert_eq!(
                discovery
                    .resolve_thinking_variant_for_turn(
                        Some("fixture/new"),
                        Some(ThinkingMode::High)
                    )
                    .await
                    .as_deref(),
                Some("low")
            );
            assert_eq!(discovery.models().len(), 2);
            assert!(
                discovery
                    .models()
                    .iter()
                    .any(|entry| entry.value == "fixture/a")
            );
            client.activating.set(false);
            assert_eq!(discovery.get_models().await.len(), 1);
            assert!(discovery.cache_is_fresh());
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn explicit_none_tracks_the_current_catalog_after_retirement_and_warmup() {
    LocalSet::new()
        .run_until(async {
            let none = json!([{"providerID":"fixture","id":"a","variants":[{"id":"none"}]}]);
            let Fixture {
                discovery,
                client,
                host: _host,
                ..
            } = fixture(
                true,
                [
                    Some(none.clone()),
                    Some(json!([])),
                    Some(none),
                    Some(catalog()),
                ],
            );
            let resolve = || {
                discovery
                    .resolve_thinking_variant_for_turn(Some("fixture/a"), Some(ThinkingMode::None))
            };
            assert_eq!(resolve().await, None);
            assert!(client.requests.borrow().is_empty());
            discovery.get_models().await;
            assert_eq!(resolve().await.as_deref(), Some("none"));
            discovery.invalidate();
            client.activating.set(true);
            discovery.get_models().await;
            client.activating.set(false);
            assert_eq!(resolve().await.as_deref(), Some("none"));
            discovery.invalidate();
            assert_eq!(resolve().await, None);
            assert_eq!(client.requests.borrow().len(), 4);
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn v2_catalog_recognizes_mime_image_inputs() {
    LocalSet::new()
        .run_until(async {
            let payload = json!([
                {"providerID":"fixture","id":"a","capabilities":{"input":["text","image/png"]}},
                {"providerID":"fixture","id":"b","capabilities":{"input":["text"]}}
            ]);
            let fixture = fixture(true, [Some(payload)]);
            let models = fixture.discovery.get_models().await;
            assert_eq!(models[0].supports_images, Some(true));
            assert_eq!(models[1].supports_images, Some(false));
        })
        .await;
}
