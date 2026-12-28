use std::time::Duration;

use garcon_base::panic_containment::test_fault;
use tokio::time::{advance, timeout};

use super::{
    abort::{Published, assistant_event, completion, connect, prompt_part, response, stream_for},
    *,
};
use garcon_test_doubles::{LogLevel, RecordingLogger};

const SESSION: &str = "new-session";
const ABORTED: Option<(&str, &str)> = Some(("MessageAbortedError", "Aborted"));
const INTERRUPTED: &str = "OpenCode interrupted the turn";

pub(super) struct IdleRuntime {
    pub(super) runtime: Rc<OpenCodeRuntime>,
    clock: Rc<ManualClock>,
    interval_ms: u64,
}

impl IdleRuntime {
    fn start(endpoints: &[&ScriptedEndpoint], grace_ms: Option<u64>, interval_ms: u64) -> Self {
        let fixtures = endpoints
            .iter()
            .map(|endpoint| &endpoint.instance)
            .collect::<Vec<_>>();
        Self::start_instances(&fixtures, grace_ms, interval_ms)
    }

    pub(super) fn start_instances(
        fixtures: &[&InstanceFixture],
        grace_ms: Option<u64>,
        interval_ms: u64,
    ) -> Self {
        let clock = Rc::new(ManualClock::new(0));
        let runtime = runtime_with_options(
            fixtures,
            OpenCodeRuntimeOptions {
                clock: Some(clock.clone()),
                sse_heartbeat_timeout: Some(Duration::from_secs(10_000)),
                idle_retirement_delay: grace_ms.map(Duration::from_millis),
                idle_retirement_check_interval: Some(Duration::from_millis(interval_ms)),
                ..Default::default()
            },
        );
        runtime.start_purge_timer();
        Self {
            runtime,
            clock,
            interval_ms,
        }
    }

    pub(super) async fn check_at(&self, now_ms: i64) {
        self.clock.set(now_ms);
        advance(Duration::from_millis(self.interval_ms)).await;
        tokio::task::yield_now().await;
        self.runtime
            .endpoint
            .run_transition(|| async { Ok(()) })
            .await
            .unwrap();
    }
}

async fn refresh_model(
    runtime: &Rc<OpenCodeRuntime>,
    endpoint: &mut ScriptedEndpoint,
    model: &str,
) {
    let models = spawn_local({
        let runtime = runtime.clone();
        async move { runtime.get_models().await }
    });
    endpoint.request(OpenCodeRequest::ProviderList).await.success(json!({
        "connected":["openai"], "all":[{"id":"openai","name":"OpenAI","models":{(model):{"id":model,"name":model}}}]
    }));
    let _stale = models.await.unwrap();
    timeout(Duration::from_secs(1), async {
        while runtime.models.is_refreshing() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("model refresh did not settle");
    let models = runtime.get_models().await;
    let [entry] = models.as_slice() else {
        panic!("expected one discovered model")
    };
    assert_eq!(entry.value, format!("openai/{model}"));
    assert_eq!(entry.label, format!("OpenAI: {model}"));
}

#[tokio::test(start_paused = true)]
async fn retires_each_instance_30_seconds_after_a_catalog_refresh_becomes_idle() {
    LocalSet::new()
        .run_until(async {
            let mut first = ScriptedEndpoint::new();
            let mut second = ScriptedEndpoint::new();
            let idle = IdleRuntime::start(&[&first, &second], None, 5000);
            refresh_model(&idle.runtime, &mut first, "model-a").await;
            idle.check_at(29_999).await;
            assert_eq!(first.instance.closed.get(), 0);
            idle.check_at(30_000).await;
            assert_eq!(first.instance.closed.get(), 1);

            let models = spawn_local({
                let runtime = idle.runtime.clone();
                async move { runtime.get_models().await }
            });
            let request = second.request(OpenCodeRequest::ProviderList).await;
            idle.check_at(60_000).await;
            assert_eq!(second.instance.closed.get(), 0);
            request.success(json!({
                "connected":["openai"], "all":[{"id":"openai","name":"OpenAI","models":{"model-b":{"id":"model-b","name":"model-b"}}}]
            }));
            let refreshed = models.await.unwrap();
            assert_eq!(refreshed[0].value, "openai/model-b");
            timeout(Duration::from_secs(1), async {
                while idle.runtime.models.is_refreshing() {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .expect("background model refresh did not settle");
            let refreshed = idle.runtime.get_models().await;
            assert_eq!(refreshed[0].value, "openai/model-b");
            idle.check_at(89_999).await;
            assert_eq!(second.instance.closed.get(), 0);
            idle.check_at(90_000).await;
            assert_eq!(second.instance.closed.get(), 1);
            idle.runtime.shutdown().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn starts_the_idle_grace_period_after_the_last_client_lease_finishes() {
    LocalSet::new()
        .run_until(async {
            let endpoint = ScriptedEndpoint::new();
            let idle = IdleRuntime::start(&[&endpoint], Some(100), 10);
            let (entered, wait_entered) = oneshot::channel();
            let (release, wait_release) = oneshot::channel();
            let lease = spawn_local({
                let runtime = idle.runtime.clone();
                async move {
                    runtime
                        .with_client_lease(
                            |_| async {
                                entered.send(()).unwrap();
                                wait_release.await?;
                                Ok(())
                            },
                            None,
                        )
                        .await
                }
            });
            wait_entered.await.unwrap();
            idle.check_at(1000).await;
            assert_eq!(endpoint.instance.closed.get(), 0);
            release.send(()).unwrap();
            lease.await.unwrap().unwrap();
            idle.check_at(1099).await;
            assert_eq!(endpoint.instance.closed.get(), 0);
            idle.check_at(1100).await;
            assert_eq!(endpoint.instance.closed.get(), 1);
            idle.runtime.shutdown().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn does_not_retire_while_session_creation_is_being_admitted() {
    LocalSet::new()
        .run_until(async {
            let mut endpoint = ScriptedEndpoint::new();
            let idle = IdleRuntime::start(&[&endpoint], Some(100), 10);
            let creating = spawn_local({
                let runtime = idle.runtime.clone();
                async move { runtime.start_session(request(|_| {})).await }
            });
            let create = endpoint.request(OpenCodeRequest::SessionCreate).await;
            idle.check_at(1000).await;
            assert_eq!(endpoint.instance.closed.get(), 0);
            create.success(json!({}));
            assert_eq!(
                creating.await.unwrap().unwrap_err().to_string(),
                "Failed to create OpenCode session: missing session id"
            );
            idle.check_at(1099).await;
            assert_eq!(endpoint.instance.closed.get(), 0);
            idle.check_at(1100).await;
            assert_eq!(endpoint.instance.closed.get(), 1);
            idle.runtime.shutdown().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn does_not_retire_an_instance_with_an_active_turn() {
    LocalSet::new()
        .run_until(async {
            let mut endpoint = ScriptedEndpoint::new();
            let idle = IdleRuntime::start(&[&endpoint], Some(100), 10);
            let published = Published::default();
            let turn = published.resume(&idle.runtime, "run");
            let prompt = endpoint.resumed_prompt().await;
            idle.check_at(5000).await;
            assert_eq!(endpoint.instance.closed.get(), 0);
            assert!(idle.runtime.is_running(SESSION));
            assert!(!turn.is_finished());
            prompt.success(response(&completion("assistant", "user", None)));
            turn.await.unwrap().unwrap();
            idle.runtime.shutdown().await;
        })
        .await;
}

async fn assert_retires_after_settlement(idle: &IdleRuntime, endpoint: &ScriptedEndpoint) {
    assert!(!idle.runtime.is_running(SESSION));
    idle.check_at(99).await;
    assert_eq!(endpoint.instance.closed.get(), 0);
    idle.check_at(100).await;
    assert_eq!(endpoint.instance.closed.get(), 1);
    idle.runtime.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn retires_after_an_unexpectedly_aborted_turn_settles() {
    LocalSet::new()
        .run_until(async {
            let mut endpoint = ScriptedEndpoint::new();
            let idle = IdleRuntime::start(&[&endpoint], Some(100), 10);
            let published = Published::default();
            let turn = published.resume(&idle.runtime, "run");
            endpoint
                .resumed_prompt()
                .await
                .success(response(&completion("aborted", "user", ABORTED)));
            assert_eq!(turn.await.unwrap().unwrap_err().to_string(), INTERRUPTED);
            published.assert_terminal("run", Some(INTERRUPTED));
            assert_retires_after_settlement(&idle, &endpoint).await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn retires_after_a_rejected_prompt_request_settles_the_turn() {
    LocalSet::new()
        .run_until(async {
            let mut endpoint = ScriptedEndpoint::new();
            let idle = IdleRuntime::start(&[&endpoint], Some(100), 10);
            let published = Published::default();
            let turn = published.resume(&idle.runtime, "run");
            endpoint
                .resumed_prompt()
                .await
                .settle(Err(error("Error", "prompt transport closed")));
            assert_eq!(
                turn.await.unwrap().unwrap_err().to_string(),
                "prompt transport closed"
            );
            published.assert_terminal("run", Some("prompt transport closed"));
            assert_retires_after_settlement(&idle, &endpoint).await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn retires_after_an_acknowledged_stop() {
    LocalSet::new()
        .run_until(async {
            let mut endpoint = ScriptedEndpoint::new();
            let idle = IdleRuntime::start(&[&endpoint], Some(100), 10);
            let published = Published::default();
            let turn = published.resume(&idle.runtime, "run");
            let prompt = endpoint.resumed_prompt().await;
            let stop = idle.runtime.abort(SESSION);
            endpoint
                .request(OpenCodeRequest::SessionAbort)
                .await
                .success(json!(true));
            assert!(stop.await);
            assert!(prompt.signal.aborted());
            prompt.settle(Err(error("Error", "prompt stopped")));
            tokio::task::yield_now().await;
            assert!(idle.runtime.endpoint.idle());
            assert!(turn.await.unwrap().is_err());
            published.assert_terminal("run", None);
            assert_retires_after_settlement(&idle, &endpoint).await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn retires_after_a_rejected_stop_settles_a_completed_aborted_prompt() {
    LocalSet::new()
        .run_until(async {
            let mut endpoint = ScriptedEndpoint::new();
            let idle = IdleRuntime::start(&[&endpoint], Some(100), 10);
            let published = Published::default();
            let turn = published.resume(&idle.runtime, "run");
            let prompt = endpoint.resumed_prompt().await;
            let stop = idle.runtime.abort(SESSION);
            let abort = endpoint.request(OpenCodeRequest::SessionAbort).await;
            prompt.success(response(&completion("aborted", "user", ABORTED)));
            tokio::task::yield_now().await;
            assert!(!turn.is_finished());
            abort.fail("abort rejected");
            assert!(!stop.await);
            assert_eq!(turn.await.unwrap().unwrap_err().to_string(), INTERRUPTED);
            published.assert_terminal("run", Some(INTERRUPTED));
            assert_retires_after_settlement(&idle, &endpoint).await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn retires_after_a_rejected_stop_releases_a_deferred_terminal_from_a_failed_prompt() {
    LocalSet::new()
        .run_until(async {
            let mut endpoint = ScriptedEndpoint::new();
            let provider = stream_for(&endpoint.instance);
            connect(&provider);
            let idle = IdleRuntime::start(&[&endpoint], Some(100), 10);
            let published = Published::default();
            let turn = published.resume(&idle.runtime, "run");
            let prompt = endpoint.resumed_prompt().await;
            provider
                .send(prompt_part(&prompt.parameters, "user"))
                .unwrap();
            let stop = idle.runtime.abort(SESSION);
            let abort = endpoint.request(OpenCodeRequest::SessionAbort).await;
            let observed = idle.runtime.listener.wait_for_event(
                Rc::new(|event| event.id.as_deref() == Some("aborted-terminal")),
                None,
            );
            provider
                .send(assistant_event(&completion("aborted", "user", ABORTED)))
                .unwrap();
            timeout(Duration::from_secs(2), observed)
                .await
                .unwrap()
                .unwrap();
            prompt.settle(Err(error("Error", "prompt transport closed")));
            tokio::task::yield_now().await;
            assert!(!turn.is_finished());
            abort.fail("abort rejected");
            assert!(!stop.await);
            assert_eq!(turn.await.unwrap().unwrap_err().to_string(), INTERRUPTED);
            published.assert_terminal("run", Some(INTERRUPTED));
            assert_retires_after_settlement(&idle, &endpoint).await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn retains_a_settled_session_until_its_pending_steering_revert_is_applied() {
    LocalSet::new()
        .run_until(async {
            let mut endpoint = ScriptedEndpoint::new();
            let idle = IdleRuntime::start(&[&endpoint], None, 5000);
            for id in [SESSION, "other-session"] {
                let turn = spawn_local({
                    let runtime = idle.runtime.clone();
                    async move {
                        runtime
                            .run_turn(OpenCodeResumeRequest {
                                agent_session_id: id.to_owned(),
                                start: request(|_| {}),
                            })
                            .await
                    }
                });
                endpoint
                    .resumed_prompt()
                    .await
                    .success(response(&completion("assistant", "user", None)));
                turn.await.unwrap().unwrap();
            }
            let session = idle.runtime.session(SESSION).unwrap();
            session.borrow_mut().pending_steering_revert_message_id = Some("user-steer".to_owned());
            idle.clock.set(31 * 60 * 1000);
            advance(Duration::from_secs(5 * 60)).await;
            tokio::task::yield_now().await;
            assert!(idle.runtime.session("other-session").is_none());
            assert!(idle.runtime.session(SESSION).is_some());

            session.borrow_mut().pending_steering_revert_message_id = None;
            advance(Duration::from_secs(5 * 60)).await;
            tokio::task::yield_now().await;
            assert!(idle.runtime.session(SESSION).is_none());
            idle.runtime.shutdown().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn a_panicking_retirement_check_is_logged_and_the_next_tick_still_retires() {
    LocalSet::new()
        .run_until(async {
            let mut endpoint = ScriptedEndpoint::new();
            let log = Rc::new(RecordingLogger::default());
            let clock = Rc::new(ManualClock::new(0));
            let runtime = runtime_with_options(
                &[&endpoint.instance],
                OpenCodeRuntimeOptions {
                    clock: Some(clock.clone()),
                    logger: Some(log.clone()),
                    sse_heartbeat_timeout: Some(Duration::from_secs(10_000)),
                    idle_retirement_check_interval: Some(Duration::from_secs(5)),
                    ..Default::default()
                },
            );
            runtime.start_purge_timer();
            let idle = IdleRuntime {
                runtime,
                clock,
                interval_ms: 5000,
            };
            refresh_model(&idle.runtime, &mut endpoint, "model-a").await;
            {
                let _fault = test_fault::arm_once("opencode.idle_retirement");
                idle.check_at(30_000).await;
            }
            assert_eq!(endpoint.instance.closed.get(), 0);
            assert_eq!(
                error_entries(&log),
                ["OpenCode idle retirement check panicked"]
            );
            idle.check_at(35_000).await;
            assert_eq!(endpoint.instance.closed.get(), 1);
            idle.runtime.shutdown().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn a_panic_after_a_retirement_check_settles_does_not_stop_later_ticks() {
    LocalSet::new()
        .run_until(async {
            let mut endpoint = ScriptedEndpoint::new();
            let idle = IdleRuntime::start(&[&endpoint], None, 5000);
            refresh_model(&idle.runtime, &mut endpoint, "model-a").await;
            let _fault = test_fault::arm_once("opencode.idle_retirement.settled");
            idle.check_at(10_000).await;
            assert_eq!(endpoint.instance.closed.get(), 0);
            idle.check_at(30_000).await;
            assert_eq!(endpoint.instance.closed.get(), 1);
            idle.runtime.shutdown().await;
        })
        .await;
}

fn error_entries(logger: &RecordingLogger) -> Vec<String> {
    logger
        .calls()
        .into_iter()
        .filter(|(level, _, _)| *level == LogLevel::Error)
        .map(|(_, message, fields)| {
            if fields.get("backtrace").is_some() {
                message
            } else {
                format!("{message} (without a backtrace)")
            }
        })
        .collect()
}
