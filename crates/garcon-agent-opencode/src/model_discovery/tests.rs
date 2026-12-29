use std::collections::VecDeque;

use async_trait::async_trait;
use garcon_interface::{abort_signal::AbortSignal, diagnostics::error_metadata};
use garcon_js::ManualClock;
use serde_json::Value;
use tokio::{sync::oneshot, task::LocalSet};
use tokio_util::sync::CancellationToken;

use super::*;
use crate::errors::error;
use crate::{
    endpoint_coordinator::OpenCodeEndpointCoordinatorOptions, instance_lifecycle::OpenCodeInstance,
    sdk_client::OpenCodeEnvelopes, sdk_result::OpenCodeSdkResult,
};
use garcon_test_doubles::RecordingLogger;

struct CatalogClient {
    configured: bool,
    requests: RefCell<Vec<OpenCodeRequest>>,
    replies: RefCell<VecDeque<Option<Value>>>,
    release: RefCell<Option<oneshot::Receiver<Value>>>,
    started: RefCell<Option<oneshot::Sender<()>>>,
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
        let started = self.started.borrow_mut().take();
        if let Some(started) = started {
            let _ = started.send(());
        }
        let release = self.release.borrow_mut().take();
        if let Some(release) = release {
            return Ok(OpenCodeSdkResult::success(release.await?, 200));
        }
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

#[derive(Default)]
struct Host {
    cooldown: RefCell<Vec<(String, u64)>>,
    availability: RefCell<Option<oneshot::Receiver<bool>>>,
}

#[async_trait(?Send)]
impl OpenCodeModelDiscoveryHost for Host {
    async fn is_available(&self) -> bool {
        let availability = self.availability.borrow_mut().take();
        if let Some(availability) = availability {
            return availability.await.unwrap_or(false);
        }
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
        release: RefCell::default(),
        started: RefCell::default(),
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

fn catalog() -> Value {
    json!({"providers":[{"id":"fixture","models":{"a":{"variants":{"high":{}}}}}]})
}

async fn settle_refresh(discovery: &Rc<OpenCodeModelDiscovery>) {
    let pending = discovery.pending.borrow().clone();
    if let Some(pending) = pending {
        pending.await;
    }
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
            assert_eq!(discovery.get_models().await, expected);
            settle_refresh(&discovery).await;
            assert!(!host.cooldown.borrow().is_empty());
            assert_eq!(discovery.get_models().await, expected);
            assert_eq!(client.requests.borrow().len(), 2);
            host.cooldown.borrow_mut().clear();
            assert_eq!(discovery.get_models().await, expected);
            settle_refresh(&discovery).await;
            assert_eq!(client.requests.borrow().len(), 3);
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn held_warm_refresh_is_deduplicated_and_publishes_distinct_models() {
    LocalSet::new()
        .run_until(async {
            let Fixture {
                discovery,
                client,
                clock,
                host: _host,
            } = fixture(true, [Some(catalog())]);
            let expected = discovery.get_models().await;
            let (release, hold) = oneshot::channel();
            let (started, request_started) = oneshot::channel();
            client.release.replace(Some(hold));
            client.started.replace(Some(started));
            clock.advance(21);
            let mut first = Box::pin(discovery.get_models());
            let std::task::Poll::Ready(first) = futures::poll!(first.as_mut()) else {
                panic!("warm stale read waited for the held refresh");
            };
            assert_eq!(first, expected);
            let mut second = Box::pin(discovery.get_models());
            let std::task::Poll::Ready(second) = futures::poll!(second.as_mut()) else {
                panic!("second warm stale read waited for the held refresh");
            };
            assert_eq!(second, expected);
            assert!(discovery.pending.borrow().is_some());
            request_started.await.unwrap();
            assert_eq!(client.requests.borrow().len(), 2);
            release
                .send(json!({"providers":[{"id":"fixture","models":{"b":{}}}]}))
                .unwrap();
            settle_refresh(&discovery).await;
            assert_eq!(discovery.models()[0].value, "fixture/b");
            assert_eq!(client.requests.borrow().len(), 2);
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn long_idle_failure_and_cooldown_reads_return_last_known_models() {
    LocalSet::new()
        .run_until(async {
            let Fixture {
                discovery,
                client,
                clock,
                host,
            } = fixture(true, [Some(catalog()), None]);
            let expected = discovery.get_models().await;
            clock.advance(i64::try_from(MAX_STALE_AGE.as_millis()).unwrap());
            assert_eq!(discovery.get_models().await, expected);
            assert_eq!(discovery.get_models().await, expected);
            assert_eq!(
                discovery.get_models_for_catalog(false, None).await.unwrap(),
                expected
            );
            assert!(!host.cooldown.borrow().is_empty());
            assert_eq!(client.requests.borrow().len(), 2);
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn invalidated_and_empty_catalogs_wait_for_fresh_discovery() {
    LocalSet::new()
        .run_until(async {
            let Fixture {
                discovery,
                host: _host,
                ..
            } = fixture(
                true,
                [
                    Some(catalog()),
                    Some(json!({"providers":[{"id":"fixture","models":{"b":{}}}]})),
                ],
            );
            assert_eq!(discovery.get_models().await[0].value, "fixture/a");
            discovery.invalidate();
            assert_eq!(discovery.get_models().await[0].value, "fixture/b");

            let Fixture {
                discovery,
                clock,
                host: _empty_host,
                ..
            } = fixture(true, [Some(json!({"providers":[]})), Some(catalog())]);
            assert!(discovery.get_models().await.is_empty());
            clock.advance(21);
            assert_eq!(discovery.get_models().await[0].value, "fixture/a");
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
            settle_refresh(&discovery).await;
            assert_eq!(client.requests.borrow().len(), 2);
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn strict_and_long_idle_reads_wait_for_fresh_models() {
    LocalSet::new()
        .run_until(async {
            let Fixture {
                discovery,
                clock,
                host: _host,
                ..
            } = fixture(
                true,
                [
                    Some(catalog()),
                    Some(json!({"providers":[{"id":"fixture","models":{"b":{}}}]})),
                ],
            );
            discovery.get_models().await;
            clock.advance(21);
            let fresh = discovery.get_models_for_catalog(false, None).await.unwrap();
            assert_eq!(fresh[0].value, "fixture/b");

            let Fixture {
                discovery,
                clock,
                host: _idle_host,
                ..
            } = fixture(
                true,
                [
                    Some(catalog()),
                    Some(json!({"providers":[{"id":"fixture","models":{"b":{}}}]})),
                ],
            );
            discovery.get_models().await;
            clock.advance(i64::try_from(MAX_STALE_AGE.as_millis()).unwrap());
            assert_eq!(discovery.get_models().await[0].value, "fixture/b");
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn thinking_modes_for_a_new_model_refresh_an_expired_catalog() {
    LocalSet::new()
        .run_until(async {
            let Fixture {
                discovery,
                clock,
                host: _host,
                client,
            } = fixture(true, [
                Some(catalog()),
                Some(json!({"providers":[{"id":"fixture","models":{"b":{"variants":{"high":{}}}}}]})),
            ]);
            discovery.get_models().await;
            clock.advance(21);
            assert_eq!(
                discovery.declared_thinking_modes("fixture/b").await,
                Some(vec![ThinkingMode::High])
            );
            assert_eq!(client.requests.borrow().len(), 2);
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn cancellation_during_availability_never_starts_refresh_work() {
    LocalSet::new()
        .run_until(async {
            let Fixture {
                discovery,
                client,
                host,
                ..
            } = fixture(true, [Some(catalog())]);
            let (_release, availability) = oneshot::channel();
            host.availability.replace(Some(availability));
            let caller = CancellationToken::new();
            let pending = discovery.get_models_for_catalog(true, Some(&caller));
            tokio::pin!(pending);
            assert!(futures::poll!(pending.as_mut()).is_pending());
            caller.cancel();
            assert_eq!(
                error_metadata(pending.await.unwrap_err().as_ref()).name,
                "AbortError"
            );
            assert!(client.requests.borrow().is_empty());
            assert!(discovery.pending.borrow().is_none());
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn cold_waiter_cancellation_does_not_cancel_discovery_or_warm_the_server_at_startup() {
    LocalSet::new()
        .run_until(async {
            let Fixture {
                discovery,
                client,
                host: _host,
                ..
            } = fixture(true, [Some(catalog())]);
            let (release, hold) = oneshot::channel();
            client.release.replace(Some(hold));
            tokio::task::yield_now().await;
            assert!(client.requests.borrow().is_empty());
            let caller = CancellationToken::new();
            let pending = discovery.get_models_for_catalog(true, Some(&caller));
            tokio::pin!(pending);
            assert!(futures::poll!(pending.as_mut()).is_pending());
            caller.cancel();
            assert_eq!(
                error_metadata(pending.await.unwrap_err().as_ref()).name,
                "AbortError"
            );
            release.send(catalog()).unwrap();
            settle_refresh(&discovery).await;
            assert_eq!(discovery.models()[0].value, "fixture/a");
            assert_eq!(client.requests.borrow().len(), 1);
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
