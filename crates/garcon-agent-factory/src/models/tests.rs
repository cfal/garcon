use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    rc::Rc,
    time::Duration,
};

use futures::FutureExt;
use garcon_interface::diagnostics::error_metadata;
use garcon_js::ManualClock;
use tokio::{sync::oneshot, task::LocalSet};
use tokio_util::sync::CancellationToken;

use super::*;

fn help(model: &str) -> String {
    format!("Available Models:\n  {model}  Synthetic (default)\n")
}

fn scripted_service(
    clock: Rc<ManualClock>,
    results: impl IntoIterator<Item = ExecutorResult<String>>,
) -> (FactoryModelCatalogService, Rc<Cell<usize>>) {
    let results = Rc::new(RefCell::new(results.into_iter().collect::<VecDeque<_>>()));
    let calls = Rc::new(Cell::new(0));
    let read_help: Rc<ReadFactoryHelp> = Rc::new({
        let results = results.clone();
        let calls = calls.clone();
        move || {
            calls.set(calls.get() + 1);
            let result = results
                .borrow_mut()
                .pop_front()
                .unwrap_or_else(|| Err("unexpected Factory discovery".into()));
            async move { result }.boxed_local()
        }
    });
    (
        FactoryModelCatalogService::with_read_help(clock, read_help),
        calls,
    )
}

fn running(service: &FactoryModelCatalogService) -> SharedProbe<DiscoveryOutcome> {
    service.0.probes.borrow().get(DISCOVERY).cloned().unwrap()
}

#[test]
fn reads_model_listings_with_ecmascript_white_space_and_ascii_case() {
    let catalog = parse_factory_help_output(
        "Available Models:\n\u{FEFF}\u{FEFF}gpt-5\u{FEFF}\u{FEFF}GPT 5 (DEFAULT)\u{FEFF}\n\u{85}\u{85}gpt-6  Six\n",
    );
    assert_eq!(catalog.default_model, "gpt-5");
    assert_eq!(catalog.options, [("gpt-5".to_owned(), "GPT 5".to_owned())]);
}

#[tokio::test(start_paused = true)]
async fn warm_stale_reads_refresh_once_and_failures_cool_down_without_replacing_healthy_models() {
    LocalSet::new()
        .run_until(async {
            let clock = Rc::new(ManualClock::new(0));
            let (service, calls) = scripted_service(
                clock.clone(),
                [
                    Ok(help("first")),
                    Err("temporarily unavailable".into()),
                    Ok(help("recovered")),
                ],
            );
            assert_eq!(
                service.get_catalog(false).await.unwrap().default_model,
                "first"
            );
            clock.set(MODEL_CACHE_TTL_MS - 1);
            assert_eq!(
                service.get_catalog(false).await.unwrap().default_model,
                "first"
            );
            assert_eq!(calls.get(), 1);

            clock.set(MODEL_CACHE_TTL_MS);
            assert_eq!(
                service.get_catalog(false).await.unwrap().default_model,
                "first"
            );
            assert_eq!(
                service.get_catalog(false).await.unwrap().default_model,
                "first"
            );
            assert_eq!(calls.get(), 2);
            assert!(matches!(
                running(&service).await.unwrap(),
                DiscoveryOutcome::Unavailable
            ));
            assert_eq!(
                service.get_catalog(false).await.unwrap().default_model,
                "first"
            );
            assert_eq!(calls.get(), 2);

            clock.set(MODEL_CACHE_TTL_MS + FAILURE_COOLDOWN_MS);
            assert_eq!(
                service.get_catalog(false).await.unwrap().default_model,
                "first"
            );
            assert!(matches!(
                running(&service).await.unwrap(),
                DiscoveryOutcome::Healthy(_)
            ));
            assert_eq!(
                service.get_catalog(false).await.unwrap().default_model,
                "recovered"
            );
            assert_eq!(calls.get(), 3);
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn a_cold_failure_uses_the_short_cooldown_and_then_populates_a_healthy_cache() {
    LocalSet::new()
        .run_until(async {
            let clock = Rc::new(ManualClock::new(0));
            let (service, calls) = scripted_service(
                clock.clone(),
                [Err("missing droid".into()), Ok(help("recovered"))],
            );
            let fallback = FACTORY_MODELS.default;
            assert_eq!(
                service.get_catalog(false).await.unwrap().default_model,
                fallback
            );
            assert_eq!(
                service.get_catalog(false).await.unwrap().default_model,
                fallback
            );
            clock.set(FAILURE_COOLDOWN_MS - 1);
            assert_eq!(
                service.get_catalog(false).await.unwrap().default_model,
                fallback
            );
            assert_eq!(calls.get(), 1);
            clock.set(FAILURE_COOLDOWN_MS);
            assert_eq!(
                service.get_catalog(false).await.unwrap().default_model,
                "recovered"
            );
            assert_eq!(calls.get(), 2);
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn cancelling_a_cold_waiter_leaves_the_shared_probe_to_populate_the_cache() {
    LocalSet::new()
        .run_until(async {
            let (release, hold) = oneshot::channel();
            let hold = Rc::new(RefCell::new(Some(hold)));
            let read_help: Rc<ReadFactoryHelp> = Rc::new(move || {
                let hold = hold.borrow_mut().take().unwrap();
                async move {
                    hold.await?;
                    Ok(help("cached-after-abort"))
                }
                .boxed_local()
            });
            let service =
                FactoryModelCatalogService::with_read_help(Rc::new(ManualClock::new(0)), read_help);
            let caller = CancellationToken::new();
            let pending = service.get_catalog_with_signal(false, Some(&caller));
            tokio::pin!(pending);
            assert!(futures::poll!(pending.as_mut()).is_pending());
            caller.cancel();
            assert_eq!(
                error_metadata(
                    pending
                        .await
                        .err()
                        .expect("cold Factory waiter must abort")
                        .as_ref(),
                )
                .name,
                "AbortError"
            );
            assert_eq!(service.0.probes.borrow().len(), 1);
            let refreshed = running(&service);
            release.send(()).unwrap();
            assert!(matches!(
                refreshed.await.unwrap(),
                DiscoveryOutcome::Healthy(_)
            ));
            assert_eq!(
                service.get_catalog(false).await.unwrap().default_model,
                "cached-after-abort"
            );
        })
        .await;
}

#[cfg(target_os = "linux")]
#[tokio::test(start_paused = true)]
async fn a_hung_help_probe_kills_and_reaps_its_group_and_allows_identity_safe_recovery() {
    use garcon_cases::fixtures::write_executable;
    use garcon_test_doubles::TestEnvironment;

    use crate::config::create_factory_config;

    LocalSet::new()
        .run_until(async {
            let directory = tempfile::tempdir().unwrap();
            let binary = directory.path().join("droid");
            write_executable(
                &binary,
                br#"#!/bin/sh
trap '' TERM
(trap '' TERM; : > "$0.ready"; exec sleep 30) &
printf '%s\n' "$!" > "$0.child"
printf '%s\n' "$$" > "$0.leader"
wait
"#,
                0o700,
            )
            .unwrap();
            let config = Rc::new(create_factory_config(Rc::new(TestEnvironment::new([
                ("FACTORY_BINARY", binary.to_str().unwrap()),
                (
                    "FACTORY_HOME_OVERRIDE",
                    directory.path().to_str().unwrap(),
                ),
            ]))));
            let read_config = config.clone();
            let read_help: Rc<ReadFactoryHelp> = Rc::new(move || {
                let config = read_config.clone();
                async move {
                    read_factory_help_output(&config, Duration::from_secs(5)).await
                }
                .boxed_local()
            });
            let clock = Rc::new(ManualClock::new(0));
            let service = FactoryModelCatalogService::with_read_help(clock.clone(), read_help);
            let pending = service.get_catalog(false);
            tokio::pin!(pending);
            assert!(futures::poll!(pending.as_mut()).is_pending());
            let mut pids = (None, None);
            let mut polls = 0;
            while pids.0.is_none() || pids.1.is_none() || !binary.with_extension("ready").exists() {
                pids = (
                    std::fs::read_to_string(binary.with_extension("leader"))
                        .ok()
                        .and_then(|pid| pid.trim().parse::<i32>().ok()),
                    std::fs::read_to_string(binary.with_extension("child"))
                        .ok()
                        .and_then(|pid| pid.trim().parse::<i32>().ok()),
                );
                if pids.0.is_none() || pids.1.is_none() || !binary.with_extension("ready").exists() {
                    polls += 1;
                    assert!(polls < 10_000, "Factory fixture did not start");
                    tokio::task::yield_now().await;
                }
            }
            tokio::time::advance(Duration::from_secs(5)).await;
            assert!(futures::poll!(pending.as_mut()).is_pending());
            tokio::time::advance(FACTORY_HELP_TERM_GRACE).await;
            let catalog = {
                let mut reaps = 0;
                loop {
                    if let std::task::Poll::Ready(result) = futures::poll!(pending.as_mut()) {
                        break result.unwrap();
                    }
                    reaps += 1;
                    assert!(reaps < 10_000, "Factory process group was not reaped");
                    tokio::task::yield_now().await;
                }
            };
            assert_eq!(catalog.default_model, FACTORY_MODELS.default);
            assert!(service.0.probes.borrow().is_empty());
            for pid in [pids.0.unwrap(), pids.1.unwrap()] {
                let gone = match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
                    Ok(stat) => stat
                        .rsplit_once(") ")
                        .is_some_and(|(_, fields)| fields.starts_with('Z')),
                    Err(_) => true,
                };
                assert!(gone, "Factory process {pid} survived discovery cleanup");
            }

            write_executable(
                &binary,
                b"#!/bin/sh\nprintf '%s\\n' 'Available Models:' '  recovered  Synthetic (default)'\n",
                0o700,
            )
            .unwrap();
            clock.set(FAILURE_COOLDOWN_MS);
            assert_eq!(service.get_catalog(false).await.unwrap().default_model, "recovered");
        })
        .await;
}
