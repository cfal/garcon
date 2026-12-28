use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    rc::Rc,
    time::Duration,
};

use futures::FutureExt;
use garcon_interface::diagnostics::error_metadata;
use garcon_js::ManualClock;
use garcon_test_doubles::RecordingLogger;
use tokio::{sync::oneshot, task::LocalSet};
use tokio_util::sync::CancellationToken;

use super::*;

fn scripted_service(
    results: impl IntoIterator<Item = ExecutorResult<String>>,
) -> (
    CursorModelCatalogService,
    Rc<ManualClock>,
    Rc<Cell<usize>>,
    Rc<RecordingLogger>,
) {
    let results = Rc::new(RefCell::new(results.into_iter().collect::<VecDeque<_>>()));
    let calls = Rc::new(Cell::new(0));
    let run: Rc<RunCursorModels> = Rc::new({
        let results = results.clone();
        let calls = calls.clone();
        move || {
            calls.set(calls.get() + 1);
            let result = results
                .borrow_mut()
                .pop_front()
                .unwrap_or_else(|| Err("unexpected Cursor discovery".into()));
            async move { result }.boxed_local()
        }
    });
    let clock = Rc::new(ManualClock::new(0));
    let logger = Rc::new(RecordingLogger::default());
    (
        CursorModelCatalogService::with_runner_and_ensure(
            clock.clone(),
            logger.clone(),
            run,
            Rc::new(|| async { Ok(()) }.boxed_local()),
        ),
        clock,
        calls,
        logger,
    )
}

fn running(service: &CursorModelCatalogService) -> SharedProbe<DiscoveryOutcome> {
    service.0.probes.borrow().get(DISCOVERY).cloned().unwrap()
}

fn values(models: &[AgentModelOption]) -> Vec<&str> {
    models.iter().map(|model| model.value.as_str()).collect()
}

#[test]
fn reads_model_lines_with_ecmascript_white_space() {
    let models =
        parse_cursor_models_output("- gpt-5\u{FEFF}\u{2014}\u{FEFF}GPT Five\ngpt-6\u{85}- Six\n");
    let models: Vec<_> = models
        .iter()
        .map(|model| (model.value.as_str(), model.label.as_str()))
        .collect();
    assert_eq!(models, [("gpt-5", "GPT Five")]);
}

#[tokio::test(start_paused = true)]
async fn warm_stale_reads_refresh_once_and_failed_refreshes_keep_healthy_models() {
    LocalSet::new()
        .run_until(async {
            let (service, clock, calls, _) = scripted_service([
                Ok("first\n".into()),
                Err("temporary failure".into()),
                Ok("recovered\n".into()),
            ]);
            assert_eq!(
                values(&service.get_models_with_signal(false, None).await.unwrap()),
                ["first"]
            );
            clock.set(MODEL_CACHE_TTL_MS);
            assert_eq!(
                values(&service.get_models_with_signal(false, None).await.unwrap()),
                ["first"]
            );
            assert_eq!(
                values(&service.get_models_with_signal(false, None).await.unwrap()),
                ["first"]
            );
            assert_eq!(calls.get(), 2);
            assert!(matches!(
                running(&service).await.unwrap(),
                DiscoveryOutcome::Unavailable(_)
            ));
            assert_eq!(
                values(&service.get_models_with_signal(false, None).await.unwrap()),
                ["first"]
            );
            assert_eq!(calls.get(), 2);

            clock.set(MODEL_CACHE_TTL_MS + FAILURE_COOLDOWN_MS);
            assert_eq!(
                values(&service.get_models_with_signal(false, None).await.unwrap()),
                ["first"]
            );
            assert!(matches!(
                running(&service).await.unwrap(),
                DiscoveryOutcome::Healthy(_)
            ));
            assert_eq!(
                values(&service.get_models_with_signal(false, None).await.unwrap()),
                ["recovered"]
            );
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn cold_failures_cool_down_for_fifteen_seconds_and_forced_reads_stay_fresh() {
    LocalSet::new()
        .run_until(async {
            let (service, clock, calls, logger) = scripted_service([
                Err("missing cursor".into()),
                Ok("first\n".into()),
                Ok("forced\n".into()),
            ]);
            assert!(
                service
                    .get_models_with_signal(false, None)
                    .await
                    .unwrap()
                    .is_empty()
            );
            assert!(
                service
                    .get_models_with_signal(false, None)
                    .await
                    .unwrap()
                    .is_empty()
            );
            clock.set(FAILURE_COOLDOWN_MS - 1);
            assert!(
                service
                    .get_models_with_signal(false, None)
                    .await
                    .unwrap()
                    .is_empty()
            );
            assert_eq!(calls.get(), 1);
            assert_eq!(logger.warnings().len(), 1);

            clock.set(FAILURE_COOLDOWN_MS);
            assert_eq!(
                values(&service.get_models_with_signal(false, None).await.unwrap()),
                ["first"]
            );
            assert_eq!(
                values(&service.get_models_with_signal(true, None).await.unwrap()),
                ["forced"]
            );
            assert_eq!(calls.get(), 3);
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn empty_results_use_failure_cooldown_and_never_replace_healthy_models() {
    LocalSet::new()
        .run_until(async {
            let (service, clock, calls, _) = scripted_service([
                Ok("first\n".into()),
                Ok(String::new()),
                Ok("populated\n".into()),
            ]);
            assert_eq!(
                values(&service.get_models_with_signal(false, None).await.unwrap()),
                ["first"]
            );
            clock.set(MODEL_CACHE_TTL_MS);
            assert_eq!(
                values(&service.get_models_with_signal(false, None).await.unwrap()),
                ["first"]
            );
            assert!(matches!(
                running(&service).await.unwrap(),
                DiscoveryOutcome::Unavailable(_)
            ));
            assert_eq!(
                values(&service.get_models_with_signal(false, None).await.unwrap()),
                ["first"]
            );
            assert_eq!(calls.get(), 2);
            clock.set(MODEL_CACHE_TTL_MS + FAILURE_COOLDOWN_MS);
            assert_eq!(
                values(&service.get_models_with_signal(false, None).await.unwrap()),
                ["first"]
            );
            assert!(matches!(
                running(&service).await.unwrap(),
                DiscoveryOutcome::Healthy(_)
            ));
            assert_eq!(
                values(&service.get_models_with_signal(false, None).await.unwrap()),
                ["populated"]
            );
            assert_eq!(calls.get(), 3);
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn strict_failures_and_long_idle_reads_do_not_return_stale_success() {
    LocalSet::new()
        .run_until(async {
            let (service, clock, calls, _) = scripted_service([
                Ok("first\n".into()),
                Err("strict failure".into()),
                Ok("long-idle\n".into()),
            ]);
            service.get_models_with_signal(false, None).await.unwrap();
            clock.set(MODEL_CACHE_TTL_MS);
            assert!(service.get_models_with_signal(true, None).await.is_err());
            clock.set(MODEL_CACHE_TTL_MS + MAX_STALE_AGE_MS);
            assert_eq!(
                values(&service.get_models_with_signal(false, None).await.unwrap()),
                ["long-idle"]
            );
            assert_eq!(calls.get(), 3);
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn pre_cancelled_reads_do_not_start_discovery() {
    LocalSet::new()
        .run_until(async {
            let (service, _, calls, _) = scripted_service([Ok("unused\n".into())]);
            let caller = CancellationToken::new();
            caller.cancel();
            assert!(
                service
                    .get_models_with_signal(false, Some(&caller))
                    .await
                    .is_err()
            );
            assert_eq!(calls.get(), 0);
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn cancelling_binary_validation_does_not_log_or_install_failure_cooldown() {
    LocalSet::new()
        .run_until(async {
            let (_release, hold) = oneshot::channel();
            let hold = Rc::new(RefCell::new(Some(hold)));
            let ensure_calls = Rc::new(Cell::new(0));
            let ensure: Rc<EnsureCursorBinary> = Rc::new({
                let ensure_calls = ensure_calls.clone();
                move || {
                    let attempt = ensure_calls.replace(ensure_calls.get() + 1);
                    let hold = if attempt == 0 {
                        hold.borrow_mut().take()
                    } else {
                        None
                    };
                    async move {
                        if attempt == 0 {
                            hold.unwrap().await?;
                        }
                        Ok(())
                    }
                    .boxed_local()
                }
            });
            let run: Rc<RunCursorModels> =
                Rc::new(|| async { Ok("recovered\n".to_owned()) }.boxed_local());
            let logger = Rc::new(RecordingLogger::default());
            let service = CursorModelCatalogService::with_runner_and_ensure(
                Rc::new(ManualClock::new(0)),
                logger.clone(),
                run,
                ensure,
            );
            let caller = CancellationToken::new();
            let pending = service.get_models_with_policy(false, false, Some(&caller));
            tokio::pin!(pending);
            assert!(futures::poll!(pending.as_mut()).is_pending());
            caller.cancel();
            assert_eq!(
                error_metadata(pending.await.unwrap_err().as_ref()).name,
                "AbortError"
            );
            assert!(logger.warnings().is_empty());
            assert!(service.0.failure_retry_at.borrow().is_none());
            assert_eq!(
                values(
                    &service
                        .get_models_with_policy(false, false, None)
                        .await
                        .unwrap()
                ),
                ["recovered"]
            );
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn warm_stale_reads_do_not_wait_for_the_shared_background_binary_lookup() {
    LocalSet::new()
        .run_until(async {
            let (release, hold) = oneshot::channel();
            let hold = Rc::new(RefCell::new(Some(hold)));
            let ensure_calls = Rc::new(Cell::new(0));
            let ensure: Rc<EnsureCursorBinary> = Rc::new({
                let ensure_calls = ensure_calls.clone();
                move || {
                    let attempt = ensure_calls.replace(ensure_calls.get() + 1);
                    let hold = if attempt == 1 {
                        hold.borrow_mut().take()
                    } else {
                        None
                    };
                    async move {
                        if attempt == 1 {
                            hold.unwrap().await?;
                        }
                        Ok(())
                    }
                    .boxed_local()
                }
            });
            let run_calls = Rc::new(Cell::new(0));
            let run: Rc<RunCursorModels> = Rc::new({
                let run_calls = run_calls.clone();
                move || {
                    let attempt = run_calls.replace(run_calls.get() + 1);
                    async move {
                        if attempt == 0 {
                            Ok("first\n".to_owned())
                        } else {
                            Ok("fresh\n".to_owned())
                        }
                    }
                    .boxed_local()
                }
            });
            let clock = Rc::new(ManualClock::new(0));
            let service = CursorModelCatalogService::with_runner_and_ensure(
                clock.clone(),
                Rc::new(RecordingLogger::default()),
                run,
                ensure,
            );
            service
                .get_models_with_policy(false, false, None)
                .await
                .unwrap();
            clock.set(MODEL_CACHE_TTL_MS);
            assert_eq!(
                values(
                    &service
                        .get_models_with_policy(false, false, None)
                        .await
                        .unwrap()
                ),
                ["first"]
            );
            assert_eq!(
                values(
                    &service
                        .get_models_with_policy(false, false, None)
                        .await
                        .unwrap()
                ),
                ["first"]
            );
            assert_eq!(ensure_calls.get(), 2);
            assert_eq!(run_calls.get(), 1);
            release.send(()).unwrap();
            assert!(matches!(
                running(&service).await.unwrap(),
                DiscoveryOutcome::Healthy(_)
            ));
            assert_eq!(
                values(
                    &service
                        .get_models_with_policy(false, false, None)
                        .await
                        .unwrap()
                ),
                ["fresh"]
            );
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn stalled_background_binary_lookup_times_out_and_releases_the_shared_probe() {
    LocalSet::new()
        .run_until(async {
            let ensure_calls = Rc::new(Cell::new(0));
            let ensure: Rc<EnsureCursorBinary> = Rc::new({
                let ensure_calls = ensure_calls.clone();
                move || {
                    let attempt = ensure_calls.replace(ensure_calls.get() + 1);
                    async move {
                        if attempt == 1 {
                            std::future::pending::<()>().await;
                        }
                        Ok(())
                    }
                    .boxed_local()
                }
            });
            let run_calls = Rc::new(Cell::new(0));
            let run: Rc<RunCursorModels> = Rc::new({
                let run_calls = run_calls.clone();
                move || {
                    let attempt = run_calls.replace(run_calls.get() + 1);
                    async move {
                        if attempt == 0 {
                            Ok("first\n".to_owned())
                        } else {
                            Ok("fresh\n".to_owned())
                        }
                    }
                    .boxed_local()
                }
            });
            let clock = Rc::new(ManualClock::new(0));
            let service = CursorModelCatalogService::with_runner_and_ensure(
                clock.clone(),
                Rc::new(RecordingLogger::default()),
                run,
                ensure,
            );
            service.0.validation_timeout.set(Duration::from_millis(5));
            service
                .get_models_with_policy(false, false, None)
                .await
                .unwrap();
            clock.set(MODEL_CACHE_TTL_MS);
            assert_eq!(
                values(
                    &service
                        .get_models_with_policy(false, false, None)
                        .await
                        .unwrap()
                ),
                ["first"]
            );
            assert!(matches!(
                running(&service).await.unwrap(),
                DiscoveryOutcome::Unavailable(_)
            ));
            assert!(service.0.probes.borrow().is_empty());
            assert_eq!(
                values(
                    &service
                        .get_models_with_policy(false, false, None)
                        .await
                        .unwrap()
                ),
                ["first"]
            );
            assert_eq!(ensure_calls.get(), 2);
            assert_eq!(run_calls.get(), 1);
            clock.set(MODEL_CACHE_TTL_MS + FAILURE_COOLDOWN_MS);
            assert_eq!(
                values(
                    &service
                        .get_models_with_policy(true, false, None)
                        .await
                        .unwrap()
                ),
                ["fresh"]
            );
            assert_eq!(ensure_calls.get(), 3);
            assert_eq!(run_calls.get(), 2);
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn strict_failure_returns_empty_while_native_confirmation_returns_error() {
    LocalSet::new()
        .run_until(async {
            let (service, _, calls, _) = scripted_service([
                Ok("first\n".into()),
                Err("strict failure".into()),
                Err("native failure".into()),
            ]);
            service
                .get_models_with_policy(false, false, None)
                .await
                .unwrap();
            assert!(
                service
                    .get_models_with_policy(true, false, None)
                    .await
                    .unwrap()
                    .is_empty()
            );
            assert!(
                service
                    .get_models_with_policy(true, true, None)
                    .await
                    .is_err()
            );
            assert_eq!(calls.get(), 3);
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn cancelling_a_cold_waiter_leaves_the_shared_probe_to_populate_the_cache() {
    LocalSet::new()
        .run_until(async {
            let (release, hold) = oneshot::channel();
            let hold = Rc::new(RefCell::new(Some(hold)));
            let run: Rc<RunCursorModels> = Rc::new(move || {
                let hold = hold.borrow_mut().take().unwrap();
                async move {
                    hold.await?;
                    Ok("cached-after-abort\n".to_owned())
                }
                .boxed_local()
            });
            let service = CursorModelCatalogService::with_runner_and_ensure(
                Rc::new(ManualClock::new(0)),
                Rc::new(RecordingLogger::default()),
                run,
                Rc::new(|| async { Ok(()) }.boxed_local()),
            );
            let caller = CancellationToken::new();
            let pending = service.get_models_with_signal(false, Some(&caller));
            tokio::pin!(pending);
            assert!(futures::poll!(pending.as_mut()).is_pending());
            caller.cancel();
            assert_eq!(
                error_metadata(pending.await.unwrap_err().as_ref()).name,
                "AbortError"
            );
            let refreshed = running(&service);
            release.send(()).unwrap();
            assert!(matches!(
                refreshed.await.unwrap(),
                DiscoveryOutcome::Healthy(_)
            ));
            assert_eq!(
                values(&service.get_models_with_signal(false, None).await.unwrap()),
                ["cached-after-abort"]
            );
        })
        .await;
}
