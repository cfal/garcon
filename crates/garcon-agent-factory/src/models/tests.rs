use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    rc::Rc,
};

use futures::FutureExt;
use garcon_interface::diagnostics::error_metadata;
use garcon_js::ManualClock;
#[cfg(target_os = "linux")]
use std::time::Duration;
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
async fn strict_and_long_idle_reads_wait_for_fresh_discovery() {
    LocalSet::new()
        .run_until(async {
            let clock = Rc::new(ManualClock::new(0));
            let (service, calls) = scripted_service(
                clock.clone(),
                [Ok(help("first")), Ok(help("strict")), Ok(help("long-idle"))],
            );
            assert_eq!(
                service.get_catalog(false).await.unwrap().default_model,
                "first"
            );
            clock.set(MODEL_CACHE_TTL_MS);
            assert_eq!(
                service.get_catalog(true).await.unwrap().default_model,
                "strict"
            );
            clock.set(MODEL_CACHE_TTL_MS + MAX_STALE_AGE_MS);
            assert_eq!(
                service.get_catalog(false).await.unwrap().default_model,
                "long-idle"
            );
            assert_eq!(calls.get(), 3);
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn expired_or_missing_launch_metadata_forces_a_fresh_probe() {
    LocalSet::new()
        .run_until(async {
            let clock = Rc::new(ManualClock::new(0));
            let (service, calls) =
                scripted_service(clock.clone(), [Ok(help("first")), Ok(help("fresh"))]);
            service.get_catalog(false).await.unwrap();
            clock.set(MODEL_CACHE_TTL_MS);
            assert!(
                service
                    .get_model_metadata("missing")
                    .await
                    .unwrap()
                    .is_none()
            );
            assert_eq!(calls.get(), 2);
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn fresh_unlisted_metadata_does_not_respawn_discovery() {
    LocalSet::new()
        .run_until(async {
            let clock = Rc::new(ManualClock::new(0));
            let (service, calls) = scripted_service(clock, [Ok(help("first"))]);
            service.get_catalog(false).await.unwrap();
            assert!(
                service
                    .get_model_metadata("unlisted")
                    .await
                    .unwrap()
                    .is_none()
            );
            assert_eq!(calls.get(), 1);
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn metadata_reads_honor_cold_failure_cooldown() {
    LocalSet::new()
        .run_until(async {
            let clock = Rc::new(ManualClock::new(0));
            let (service, calls) = scripted_service(
                clock.clone(),
                [Err("missing droid".into()), Ok(help("fresh"))],
            );
            let model = FACTORY_MODELS.default;
            service.get_model_metadata(model).await.unwrap();
            service.get_model_metadata(model).await.unwrap();
            assert_eq!(calls.get(), 1);
            clock.set(FAILURE_COOLDOWN_MS);
            service.get_model_metadata(model).await.unwrap();
            assert_eq!(calls.get(), 2);
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn expired_metadata_refresh_failure_returns_cached_reasoning_efforts() {
    LocalSet::new()
        .run_until(async {
            let clock = Rc::new(ManualClock::new(0));
            let (service, calls) = scripted_service(
                clock.clone(),
                [
                    Ok("Available Models:\n  first  First (default)\n\nModel details:\n  - First: supports reasoning: Yes; supported: [low, high]; default: high\n".to_owned()),
                    Err("temporary failure".into()),
                ],
            );
            let expected = service
                .get_model_metadata("first")
                .await
                .unwrap()
                .unwrap()
                .reasoning_efforts;
            clock.set(MODEL_CACHE_TTL_MS);
            let actual = service
                .get_model_metadata("first")
                .await
                .unwrap()
                .unwrap()
                .reasoning_efforts;
            assert_eq!(
                actual,
                Some(vec!["low".to_owned(), "high".to_owned()])
            );
            assert_eq!(actual, expected);
            clock.set(MODEL_CACHE_TTL_MS + FAILURE_COOLDOWN_MS - 1);
            let during_cooldown = service
                .get_model_metadata("first")
                .await
                .unwrap()
                .unwrap()
                .reasoning_efforts;
            assert_eq!(during_cooldown, expected);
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
#[tokio::test]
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
                    read_factory_help_output(&config, Duration::from_millis(300)).await
                }
                .boxed_local()
            });
            let clock = Rc::new(ManualClock::new(0));
            let service = FactoryModelCatalogService::with_read_help(clock.clone(), read_help);
            let pending = service.get_catalog(false);
            tokio::pin!(pending);
            assert!(futures::poll!(pending.as_mut()).is_pending());
            let pids = wait_for_factory_processes(&binary).await;
            let catalog = tokio::time::timeout(Duration::from_secs(5), pending)
                .await
                .expect("Factory discovery cleanup exceeded its real-time bound")
                .unwrap();
            assert_eq!(catalog.default_model, FACTORY_MODELS.default);
            assert!(service.0.probes.borrow().is_empty());
            wait_for_factory_exit(pids.0).await;
            wait_for_factory_exit(pids.1).await;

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

#[cfg(target_os = "linux")]
fn factory_pid(path: &std::path::Path) -> Option<i32> {
    std::fs::read_to_string(path)
        .ok()?
        .strip_suffix('\n')?
        .parse()
        .ok()
}

#[cfg(target_os = "linux")]
async fn wait_for_factory_processes(binary: &std::path::Path) -> (i32, i32) {
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        let leader = factory_pid(&binary.with_extension("leader"));
        let child = factory_pid(&binary.with_extension("child"));
        if let (Some(leader), Some(child)) = (leader, child)
            && binary.with_extension("ready").exists()
        {
            return (leader, child);
        }
        assert!(
            std::time::Instant::now() < deadline,
            "Factory fixture did not start"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[cfg(target_os = "linux")]
async fn wait_for_factory_exit(pid: i32) {
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return,
            Err(error) => panic!("could not inspect Factory process {pid}: {error}"),
            Ok(_) => {}
        }
        assert!(
            std::time::Instant::now() < deadline,
            "Factory process {pid} was not reaped"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[cfg(target_os = "linux")]
async fn kill_factory_process(pid: i32) {
    tokio::process::Command::new("kill")
        .args(["-KILL", &pid.to_string()])
        .output()
        .await
        .unwrap();
    wait_for_factory_exit(pid).await;
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn dropping_a_help_probe_kills_and_reaps_its_process_group() {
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
                ("FACTORY_HOME_OVERRIDE", directory.path().to_str().unwrap()),
            ]))));
            let mut pending = Box::pin(read_factory_help_output(&config, Duration::from_secs(30)));
            assert!(futures::poll!(pending.as_mut()).is_pending());
            let (leader, child) = wait_for_factory_processes(&binary).await;
            drop(pending);
            wait_for_factory_exit(leader).await;
            wait_for_factory_exit(child).await;
        })
        .await;
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_reaped_leader_disables_group_signaling_while_detached_pipes_are_bounded() {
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
setsid sh -c 'trap "" TERM; : > "$1.ready"; exec sleep 30' sh "$0" &
printf '%s\n' "$!" > "$0.child"
printf '%s\n' "$$" > "$0.leader"
printf '%s\n' 'Available Models:' '  detached  Detached (default)'
"#,
                0o700,
            )
            .unwrap();
            let config = Rc::new(create_factory_config(Rc::new(TestEnvironment::new([
                ("FACTORY_BINARY", binary.to_str().unwrap()),
                ("FACTORY_HOME_OVERRIDE", directory.path().to_str().unwrap()),
            ]))));
            let pending = read_factory_help_output(&config, Duration::from_millis(300));
            tokio::pin!(pending);
            assert!(futures::poll!(pending.as_mut()).is_pending());
            let (leader, child) = wait_for_factory_processes(&binary).await;
            let error = tokio::time::timeout(Duration::from_secs(5), pending)
                .await
                .expect("detached Factory pipes were not bounded")
                .unwrap_err();
            assert_eq!(
                error.downcast_ref::<std::io::Error>().unwrap().kind(),
                std::io::ErrorKind::TimedOut
            );
            wait_for_factory_exit(leader).await;
            assert!(std::fs::metadata(format!("/proc/{child}/stat")).is_ok());
            kill_factory_process(child).await;
        })
        .await;
}
