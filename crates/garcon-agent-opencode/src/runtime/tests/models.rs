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
        create_instance: Some(Rc::new(move |signal| {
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
