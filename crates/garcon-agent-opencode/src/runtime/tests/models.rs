use std::{future::pending, time::Duration};

use super::{abort::wait_for, *};

struct HeldFactory {
    runtime: Rc<OpenCodeRuntime>,
    entering: oneshot::Receiver<AbortSignal>,
    release: oneshot::Sender<Rc<OpenCodeInstance>>,
}

fn held_factory(options: OpenCodeRuntimeOptions) -> HeldFactory {
    let (started, entering) = oneshot::channel();
    let (release, held) = oneshot::channel();
    let pair = Cell::new(Some((started, held)));
    let runtime = OpenCodeRuntime::new(OpenCodeRuntimeOptions {
        create_instance: Some(Rc::new(move |launch| {
            let signal = launch.signal;
            let (started, held) = pair.take().unwrap();
            async move {
                assert!(started.send(signal).is_ok());
                Ok(held.await?)
            }
            .boxed_local()
        })),
        ..options
    });
    HeldFactory {
        runtime,
        entering,
        release,
    }
}

#[tokio::test(start_paused = true)]
async fn retries_model_discovery_after_the_cooldown_expires() {
    LocalSet::new().run_until(async {
        let mut first = ScriptedEndpoint::new();
        let mut replacement = ScriptedEndpoint::new();
        first.instance.client.config_providers.set(true);
        replacement.instance.client.config_providers.set(true);
        let clock = Rc::new(ManualClock::new(1000));
        let runtime = runtime_with_options(
            &[&first.instance, &replacement.instance],
            OpenCodeRuntimeOptions {
                clock: Some(clock.clone()),
                model_discovery_timeout: Some(Duration::from_millis(5)),
                ..Default::default()
            },
        );
        let discovery = spawn_local({
            let runtime = runtime.clone();
            async move { runtime.get_models().await }
        });
        let hung = first.request(OpenCodeRequest::ConfigProviders).await;
        assert!(discovery.await.unwrap().is_empty());
        assert!(runtime.is_temporarily_unavailable());
        assert!(runtime.get_models().await.is_empty());
        assert!(first.requests.try_recv().is_err());
        assert!(replacement.requests.try_recv().is_err());
        assert!(hung.signal.aborted());
        clock.advance(1_001);

        let discovery = spawn_local({
            let runtime = runtime.clone();
            async move { runtime.get_models().await }
        });
        replacement.request(OpenCodeRequest::ConfigProviders).await.success(json!({
            "providers": [
                {"id":"openai", "name":"OpenAI", "source":"env", "models":{"gpt-5.5":{"name":"GPT-5.5"}}},
                {"id":"local-router", "name":"Local Router", "source":"config", "models":{"local":{"name":"Local Model"}}},
            ],
        }));
        let models = discovery.await.unwrap();
        let models = models.iter().map(|model| (model.value.as_str(), model.label.as_str())).collect::<Vec<_>>();
        assert_eq!(models, [
            ("openai/gpt-5.5", "OpenAI: GPT-5.5"),
            ("local-router/local", "Local Router: Local Model"),
        ]);
        assert!(!runtime.is_temporarily_unavailable());
        assert_eq!(first.instance.closed.get(), 1);
        runtime.shutdown().await;
    }).await;
}

#[tokio::test(start_paused = true)]
async fn marks_startup_failures_unavailable_and_skips_immediate_retries() {
    LocalSet::new()
        .run_until(async {
            let attempts = Rc::new(Cell::new(0));
            let runtime = OpenCodeRuntime::new(OpenCodeRuntimeOptions {
                startup_timeout: Some(Duration::from_millis(5)),
                unavailable_retry: Some(Duration::from_secs(1)),
                create_instance: Some(Rc::new({
                    let attempts = attempts.clone();
                    move |_| {
                        attempts.set(attempts.get() + 1);
                        pending().boxed_local()
                    }
                })),
                ..Default::default()
            });
            assert_eq!(
                runtime.get_client().await.err().unwrap().to_string(),
                "OpenCode startup timed out after 5ms",
            );
            assert!(runtime.is_temporarily_unavailable());
            assert_eq!(attempts.get(), 1);
            assert!(
                runtime
                    .get_client()
                    .await
                    .err()
                    .unwrap()
                    .to_string()
                    .contains("OpenCode is temporarily unavailable")
            );
            assert_eq!(attempts.get(), 1);
            runtime.shutdown().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn closes_the_sdk_v2_server_during_shutdown() {
    LocalSet::new()
        .run_until(async {
            let fixture = InstanceFixture::new(true);
            let runtime = runtime(&[&fixture]);
            runtime.get_client().await.unwrap();
            assert!(runtime.get_client_if_initialized().is_some());
            assert_eq!(fixture.closed.get(), 0);
            runtime.shutdown().await;
            assert_eq!(fixture.closed.get(), 1);
            assert!(runtime.get_client_if_initialized().is_none());
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn closes_an_instance_that_resolves_after_startup_timed_out() {
    LocalSet::new()
        .run_until(async {
            let fixture = InstanceFixture::new(true);
            let HeldFactory {
                runtime,
                entering,
                release,
            } = held_factory(OpenCodeRuntimeOptions {
                startup_timeout: Some(Duration::from_millis(5)),
                ..Default::default()
            });
            let starting = spawn_local({
                let runtime = runtime.clone();
                async move { runtime.get_client().await }
            });
            let signal = entering.await.unwrap();
            let failure = starting.await.unwrap().err().unwrap();
            assert_eq!(failure.to_string(), "OpenCode startup timed out after 5ms");
            assert!(signal.aborted());
            assert!(release.send(fixture.instance.clone()).is_ok());
            wait_for(|| fixture.closed.get() == 1).await;
            assert!(runtime.get_client_if_initialized().is_none());
            runtime.shutdown().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn waits_for_and_closes_an_instance_that_resolves_during_the_shutdown_grace_window() {
    LocalSet::new()
        .run_until(async {
            let fixture = InstanceFixture::new(true);
            let HeldFactory {
                runtime,
                entering,
                release,
            } = held_factory(OpenCodeRuntimeOptions {
                shutdown_startup_grace: Some(Duration::from_millis(100)),
                ..Default::default()
            });
            let starting = spawn_local({
                let runtime = runtime.clone();
                async move { runtime.get_client().await }
            });
            let signal = entering.await.unwrap();
            let shutdown = spawn_local({
                let runtime = runtime.clone();
                async move { runtime.shutdown().await }
            });
            signal.token().cancelled().await;
            assert!(!shutdown.is_finished());
            assert_eq!(fixture.closed.get(), 0);
            assert!(release.send(fixture.instance.clone()).is_ok());
            shutdown.await.unwrap();
            assert!(starting.await.unwrap().is_err());
            assert_eq!(fixture.closed.get(), 1);
            assert!(runtime.get_client_if_initialized().is_none());
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn closing_the_instance_during_a_startup_keeps_the_startup_and_binds_its_instance() {
    LocalSet::new()
        .run_until(async {
            let fixture = InstanceFixture::new(true);
            let HeldFactory {
                runtime,
                entering,
                release,
            } = held_factory(OpenCodeRuntimeOptions::default());
            let starting = spawn_local({
                let runtime = runtime.clone();
                async move { runtime.get_client().await }
            });
            let signal = entering.await.unwrap();
            let generation = runtime.generation();
            runtime.close_instance();
            assert!(runtime.has_server_work());
            assert!(!signal.aborted());
            assert!(release.send(fixture.instance.clone()).is_ok());
            assert!(starting.await.unwrap().is_ok());
            assert!(!runtime.has_server_work());
            assert!(runtime.get_client_if_initialized().is_some());
            assert_eq!(runtime.generation(), generation + 2);
            runtime.shutdown().await;
            assert_eq!(fixture.closed.get(), 1);
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn bounds_shutdown_when_an_instance_factory_ignores_abort_indefinitely() {
    LocalSet::new()
        .run_until(async {
            let fixture = InstanceFixture::new(true);
            let attempts = Rc::new(Cell::new(0u32));
            let (release, held) = oneshot::channel();
            let held = Cell::new(Some(held));
            let runtime = OpenCodeRuntime::new(OpenCodeRuntimeOptions {
                shutdown_startup_grace: Some(Duration::from_millis(5)),
                create_instance: Some(Rc::new({
                    let attempts = attempts.clone();
                    move |_| {
                        attempts.set(attempts.get() + 1);
                        let held = held.take().unwrap();
                        async move { Ok(held.await.unwrap()) }.boxed_local()
                    }
                })),
                ..Default::default()
            });
            let starting = spawn_local({
                let runtime = runtime.clone();
                async move { runtime.get_client().await }
            });
            wait_for(|| attempts.get() == 1).await;
            tokio::time::timeout(Duration::from_millis(7), runtime.shutdown())
                .await
                .unwrap();
            assert!(starting.await.unwrap().is_err());
            assert_eq!(fixture.closed.get(), 0);
            assert!(release.send(fixture.instance.clone()).is_ok());
            wait_for(|| fixture.closed.get() == 1).await;
            assert!(runtime.get_client_if_initialized().is_none());
            assert!(
                runtime
                    .get_client()
                    .await
                    .err()
                    .unwrap()
                    .to_string()
                    .contains("OpenCode runtime is shutting down")
            );
            assert_eq!(attempts.get(), 1);
        })
        .await;
}

type Lookup = oneshot::Sender<ProviderProxyPolicy>;
struct ProxyReader(mpsc::UnboundedSender<Lookup>);

#[async_trait(?Send)]
impl garcon_interface::host::AgentProxyReader for ProxyReader {
    async fn resolve(&self, signal: CancellationToken) -> ExecutorResult<ProviderProxyPolicy> {
        let (send, receive) = oneshot::channel();
        self.0.send(send).unwrap();
        tokio::select! {
            _ = signal.cancelled() => Err(closed()),
            result = receive => Ok(result?),
        }
    }
}

fn proxy_runtime(
    first: &InstanceFixture,
    next: &InstanceFixture,
) -> (Rc<OpenCodeRuntime>, mpsc::UnboundedReceiver<Lookup>) {
    let (send, receive) = mpsc::unbounded_channel();
    let runtime = runtime_with_options(
        &[first, next],
        OpenCodeRuntimeOptions {
            proxy: Some(Rc::new(ProxyReader(send))),
            ..Default::default()
        },
    );
    (runtime, receive)
}

#[tokio::test(start_paused = true)]
async fn shared_service_rejects_explicit_proxies_before_launch_and_on_cached_admission() {
    LocalSet::new()
        .run_until(async {
            let first = InstanceFixture::new(true);
            let next = InstanceFixture::new(true);
            let (runtime, mut reads) = proxy_runtime(&first, &next);
            for policy in [
                ProviderProxyPolicy::Direct,
                ProviderProxyPolicy::Custom {
                    http_proxy: Some("http://proxy.example".into()),
                    https_proxy: None,
                    no_proxy: String::new(),
                },
            ] {
                let (result, ()) = tokio::join!(
                    runtime.ensure(Acquisition::Turn(AbortSignal::new())),
                    async { reads.recv().await.unwrap().send(policy).unwrap() }
                );
                assert!(result.err().unwrap().to_string().contains("Inherit"));
                assert!(runtime.instance().is_none());
                assert!(!runtime.is_temporarily_unavailable());
            }
            let (client, ()) = tokio::join!(runtime.get_client(), async {
                reads
                    .recv()
                    .await
                    .unwrap()
                    .send(Default::default())
                    .unwrap();
            });
            assert!(Rc::ptr_eq(&client.unwrap(), &first.instance.client));
            runtime.endpoint.request_started();
            let (result, ()) = tokio::join!(
                runtime.ensure(Acquisition::Turn(AbortSignal::new())),
                async {
                    reads
                        .recv()
                        .await
                        .unwrap()
                        .send(ProviderProxyPolicy::Direct)
                        .unwrap()
                }
            );
            runtime.endpoint.request_finished();
            assert!(result.err().unwrap().to_string().contains("Inherit"));
            assert!(Rc::ptr_eq(&runtime.instance().unwrap(), &first.instance));
            assert_eq!(first.closed.get(), 0);
            runtime.shutdown().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn cancelled_or_failed_lookup_preserves_server_and_death_discards_stale_policy() {
    LocalSet::new()
        .run_until(async {
            let first = InstanceFixture::new(true);
            let next = InstanceFixture::new(true);
            let (runtime, mut reads) = proxy_runtime(&first, &next);
            let (started, ()) = tokio::join!(runtime.get_client(), async {
                reads
                    .recv()
                    .await
                    .unwrap()
                    .send(Default::default())
                    .unwrap();
            });
            started.unwrap();
            let signal = AbortSignal::new();
            let (cancelled, ()) =
                tokio::join!(runtime.ensure(Acquisition::Query(signal.clone())), async {
                    let _lookup = reads.recv().await.unwrap();
                    signal.token().cancel();
                });
            assert!(cancelled.is_err());
            let (failed, ()) = tokio::join!(runtime.ensure(Acquisition::Discovery), async {
                drop(reads.recv().await.unwrap());
            });
            assert!(failed.is_err());
            assert_eq!(first.closed.get(), 0);
            let (replacement, ()) = tokio::join!(runtime.ensure(Acquisition::Discovery), async {
                let lookup = reads.recv().await.unwrap();
                first.terminate.send(()).unwrap();
                first.observed.await.unwrap();
                lookup.send(ProviderProxyPolicy::Direct).unwrap();
                reads
                    .recv()
                    .await
                    .unwrap()
                    .send(Default::default())
                    .unwrap();
            });
            assert!(Rc::ptr_eq(&replacement.unwrap(), &next.instance));
            runtime.shutdown().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn cancelling_first_query_does_not_cancel_shared_launch_lookup() {
    LocalSet::new()
        .run_until(async {
            let (send, mut reads) = mpsc::unbounded_channel();
            let fixture = InstanceFixture::new(true);
            let instance = fixture.instance.clone();
            let runtime = OpenCodeRuntime::new(OpenCodeRuntimeOptions {
                proxy: Some(Rc::new(ProxyReader(send))),
                create_instance: Some(Rc::new(move |launch| {
                    assert_eq!(launch.proxy, ProviderProxyPolicy::Inherit);
                    let instance = instance.clone();
                    async move { Ok(instance) }.boxed_local()
                })),
                ..Default::default()
            });
            let signal = AbortSignal::new();
            let query = spawn_local({
                let runtime = runtime.clone();
                let signal = signal.clone();
                async move {
                    runtime
                        .endpoint
                        .acquire_lease(
                            |_| async { Ok(()) },
                            Some(signal.clone()),
                            Acquisition::Query(signal),
                        )
                        .await
                }
            });
            let lookup = reads.recv().await.unwrap();
            let waiter = spawn_local({
                let runtime = runtime.clone();
                async move { runtime.get_client().await }
            });
            signal.token().cancel();
            assert!(query.await.unwrap().is_err());
            lookup.send(ProviderProxyPolicy::Inherit).unwrap();
            assert!(Rc::ptr_eq(
                &waiter.await.unwrap().unwrap(),
                &fixture.instance.client
            ));
            assert!(reads.try_recv().is_err());
            runtime.shutdown().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn discovery_proxy_refusal_preserves_availability_and_idle_service() {
    LocalSet::new()
        .run_until(async {
            let first = InstanceFixture::new(true);
            let next = InstanceFixture::new(true);
            let (runtime, mut reads) = proxy_runtime(&first, &next);
            for cached in [false, true] {
                for policy in [
                    ProviderProxyPolicy::Direct,
                    ProviderProxyPolicy::Custom {
                        http_proxy: Some("http://proxy.example".into()),
                        https_proxy: None,
                        no_proxy: String::new(),
                    },
                ] {
                    let (models, ()) = tokio::join!(runtime.get_models(), async {
                        reads.recv().await.unwrap().send(policy).unwrap();
                    });
                    assert!(models.is_empty());
                    assert!(!runtime.is_temporarily_unavailable());
                    assert_eq!(runtime.instance().is_some(), cached);
                    assert_eq!(first.closed.get(), 0);
                }
                let (result, ()) = tokio::join!(
                    runtime.ensure(Acquisition::Turn(AbortSignal::new())),
                    async {
                        reads
                            .recv()
                            .await
                            .unwrap()
                            .send(Default::default())
                            .unwrap();
                    }
                );
                assert!(Rc::ptr_eq(&result.unwrap(), &first.instance));
            }
            runtime.shutdown().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn control_replaces_a_terminated_service_before_its_watcher_runs() {
    LocalSet::new()
        .run_until(async {
            let first = InstanceFixture::new(true);
            let next = InstanceFixture::new(true);
            let runtime = runtime(&[&first, &next]);
            runtime.get_client().await.unwrap();
            first.terminate.send(()).unwrap();
            let replacement = runtime.ensure_unlocked(Acquisition::Control).await.unwrap();
            assert!(Rc::ptr_eq(&replacement, &next.instance));
            runtime.shutdown().await;
        })
        .await;
}
