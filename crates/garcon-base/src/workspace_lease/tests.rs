use super::*;
use garcon_js::ManualClock;
use std::cell::RefCell;
use std::sync::Barrier;

#[test]
fn lease_timing_preserves_whole_millisecond_limits() {
    for (stale, update, expected_stale, expected_update) in [
        (None, None, 30_000, 5_000),
        (Some(0), Some(0), 2_000, 1_000),
        (Some(3_001), None, 3_001, 1_500),
        (Some(20_000), Some(3_456), 20_000, 3_456),
        (Some(u64::MAX), Some(u64::MAX), u64::MAX, u64::MAX / 2),
    ] {
        let timing = WorkspaceLeaseOptions {
            stale_after: stale.map(Duration::from_millis),
            update_interval: update.map(Duration::from_millis),
            ..Default::default()
        }
        .timing();
        assert_eq!(timing.stale_after, Duration::from_millis(expected_stale));
        assert_eq!(
            timing.update_interval,
            Duration::from_millis(expected_update)
        );
    }
}

#[test]
fn lease_options_normalize_to_the_millisecond_clock_range() {
    let timing = WorkspaceLeaseOptions {
        stale_after: Some(Duration::MAX),
        update_interval: Some(Duration::from_micros(1_234_999)),
        ..Default::default()
    }
    .timing();
    assert_eq!(timing.stale_after, Duration::from_millis(u64::MAX));
    assert_eq!(timing.update_interval, Duration::from_millis(1_234));
}

#[test]
fn staleness_requires_forward_time_strictly_beyond_the_threshold() {
    let threshold = Duration::from_secs(2);
    assert!(!older_than(3_000, 0, threshold));
    assert!(!older_than(-1_000, 1_000, threshold));
    assert!(older_than(-1_000, 1_001, threshold));
    assert!(!older_than(
        i64::MIN,
        i64::MAX,
        Duration::from_millis(u64::MAX)
    ));
    assert!(older_than(i64::MIN, i64::MAX, threshold));
}

#[test]
fn two_threads_can_claim_only_one_lease_cleanup() {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<WorkspaceLease>();

    for _ in 0..32 {
        let ownership = LeaseOwnership::new(Ownership::Held);
        let race = Barrier::new(2);
        let claims = std::thread::scope(|scope| {
            let claim = || {
                race.wait();
                ownership.claim_release()
            };
            let first = scope.spawn(claim);
            let second = scope.spawn(claim);
            [first.join().unwrap(), second.join().unwrap()]
        });
        assert_ne!(claims[0], claims[1]);
        assert!(ownership.is(Ownership::Released));
    }
}

#[tokio::test]
async fn old_drop_cannot_remove_an_acquired_successor_after_heartbeat_cleanup() {
    let root = tempfile::tempdir().unwrap();
    let lock = root.path().join(WORKSPACE_LOCK_NAME);
    task::LocalSet::new()
        .run_until(async {
            let options = || WorkspaceLeaseOptions {
                retries: Some(0),
                ..Default::default()
            };
            let old = Arc::new(
                acquire_workspace_lease(root.path(), options())
                    .await
                    .unwrap(),
            );
            task::spawn_blocking({
                let old = old.clone();
                move || futures::executor::block_on(old.release())
            })
            .await
            .unwrap()
            .unwrap();
            assert!(!lock.exists());

            let successor = acquire_workspace_lease(root.path(), options())
                .await
                .unwrap();
            task::spawn_blocking(move || drop(old)).await.unwrap();
            assert!(lock.is_dir());
            assert!(matches!(
                acquire_workspace_lease(root.path(), options()).await,
                Err(AcquireWorkspaceLeaseError::InUse(_))
            ));
            successor.release().await.unwrap();
            assert!(!lock.exists());
        })
        .await;
}

#[tokio::test]
async fn release_waiter_cancellation_preserves_the_pending_heartbeat_join() {
    let root = tempfile::tempdir().unwrap();
    let lock_path = root.path().join(WORKSPACE_LOCK_NAME);
    std::fs::create_dir(&lock_path).unwrap();
    let (finish, held) = tokio::sync::oneshot::channel();
    let ownership = Arc::new(LeaseOwnership::new(Ownership::Held));
    let heartbeat = tokio::spawn({
        let lock_path = lock_path.clone();
        let ownership = ownership.clone();
        async move {
            held.await.unwrap();
            assert!(ownership.claim_release());
            std::fs::remove_dir(lock_path).unwrap();
            Ok(())
        }
    });
    let lease = WorkspaceLease {
        workspace_dir: root.path().into(),
        lock_path: lock_path.clone(),
        ownership,
        stop: CancellationToken::new(),
        heartbeat: Mutex::new(Some(heartbeat)),
    };
    let mut first = Box::pin(lease.release());
    assert!(futures::poll!(&mut first).is_pending());
    assert!(lease.stop.is_cancelled());
    drop(first);

    let mut second = Box::pin(lease.release());
    assert!(
        futures::poll!(&mut second).is_pending(),
        "retry skipped the heartbeat join"
    );
    assert!(lock_path.is_dir());
    finish.send(()).unwrap();
    second.await.unwrap();
    assert!(!lock_path.exists());
    assert!(lease.heartbeat.lock().await.is_none());
}

#[tokio::test(start_paused = true)]
async fn heartbeat_panic_reports_compromise_without_releasing_the_lock() {
    let root = tempfile::tempdir().unwrap();
    task::LocalSet::new()
        .run_until(async {
            let (report, compromised) = tokio::sync::oneshot::channel();
            let _fault = test_fault::arm_once("workspace_lease.heartbeat");
            let lease = acquire_workspace_lease(
                root.path(),
                WorkspaceLeaseOptions {
                    update_interval: Some(Duration::from_secs(1)),
                    retries: Some(0),
                    on_compromised: Some(Box::new(move |error| {
                        let _ = report.send(error.to_string());
                    })),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
            assert_eq!(
                time::timeout(Duration::from_secs(3), compromised)
                    .await
                    .unwrap()
                    .unwrap(),
                "Workspace lease heartbeat stopped unexpectedly",
            );
            let blocked = acquire_workspace_lease(
                root.path(),
                WorkspaceLeaseOptions {
                    retries: Some(0),
                    ..Default::default()
                },
            )
            .await;
            assert!(matches!(blocked, Err(AcquireWorkspaceLeaseError::InUse(_))));
            assert!(matches!(
                lease.release().await,
                Err(ReleaseWorkspaceLeaseError::AlreadyReleased)
            ));
        })
        .await;
    assert!(root.path().join(WORKSPACE_LOCK_NAME).is_dir());
}

#[tokio::test(start_paused = true)]
async fn heartbeat_panic_without_a_handler_logs_the_report_then_exits_non_zero() {
    const CHILD: &str = "GARCON_TEST_LEASE_HEARTBEAT_ROOT";
    let Some(root) = std::env::var_os(CHILD) else {
        let root = tempfile::tempdir().unwrap();
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "workspace_lease::tests::heartbeat_panic_without_a_handler_logs_the_report_then_exits_non_zero",
                "--nocapture",
            ])
            .env(CHILD, root.path())
            .env(crate::log::LOG_LEVEL_VARIABLE, "error")
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(1), "{stderr}");
        let report = stderr
            .find(r#"[workspace-lease] Heartbeat panicked {"error":"workspace_lease.heartbeat panicked: test fault at workspace_lease.heartbeat","location":"#)
            .expect(&stderr);
        let cause = stderr
            .find("Workspace lease heartbeat stopped unexpectedly")
            .expect(&stderr);
        assert!(report < cause, "{stderr}");
        return;
    };

    task::LocalSet::new()
        .run_until(async {
            let _fault = test_fault::arm_once("workspace_lease.heartbeat");
            let _lease = acquire_workspace_lease(
                Path::new(&root),
                WorkspaceLeaseOptions {
                    update_interval: Some(Duration::from_secs(1)),
                    retries: Some(0),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
            time::sleep(Duration::from_secs(30)).await;
        })
        .await;
    unreachable!("a heartbeat panic without a handler exits the process");
}

#[tokio::test]
async fn a_heartbeat_that_ends_without_a_stop_request_reports_compromise() {
    let root = tempfile::tempdir().unwrap();
    let reported = Rc::new(RefCell::new(None));
    let ownership = Arc::new(LeaseOwnership::new(Ownership::Released));
    let result = run_heartbeat(
        Heartbeat {
            path: root.path().join(WORKSPACE_LOCK_NAME),
            ownership: ownership.clone(),
            timing: WorkspaceLeaseOptions::default().timing(),
            mtime: 0,
            precision: MtimePrecision::Milliseconds,
            last_update: 0,
            next_update: time::Instant::now(),
            clock: Rc::new(SystemClock),
            stop: CancellationToken::new(),
        },
        Some(Box::new({
            let reported = reported.clone();
            move |error| *reported.borrow_mut() = Some(error.to_string())
        })),
    )
    .await;
    assert!(result.is_ok());
    assert!(ownership.is(Ownership::Compromised));
    assert_eq!(
        reported.borrow().as_deref(),
        Some("Workspace lease heartbeat stopped unexpectedly")
    );
}

#[test]
fn dropping_a_running_heartbeat_reports_compromise_and_keeps_the_lock() {
    let root = tempfile::tempdir().unwrap();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let local = task::LocalSet::new();
    let reported = Rc::new(RefCell::new(None));
    let lease = local.block_on(&runtime, async {
        let lease = acquire_workspace_lease(
            root.path(),
            WorkspaceLeaseOptions {
                retries: Some(0),
                on_compromised: Some(Box::new({
                    let reported = reported.clone();
                    move |error| *reported.borrow_mut() = Some(error.to_string())
                })),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        time::sleep(Duration::from_millis(20)).await;
        lease
    });
    assert!(reported.borrow().is_none());
    drop(local);
    assert_eq!(
        reported.borrow().as_deref(),
        Some("Workspace lease heartbeat stopped unexpectedly")
    );
    let lock = lease.workspace_dir.join(WORKSPACE_LOCK_NAME);
    drop(lease);
    assert!(lock.is_dir());
}

#[tokio::test]
async fn a_failed_lock_removal_returns_its_error_without_reporting_compromise() {
    let root = tempfile::tempdir().unwrap();
    task::LocalSet::new()
        .run_until(async {
            let reported = Rc::new(Cell::new(false));
            let lease = acquire_workspace_lease(
                root.path(),
                WorkspaceLeaseOptions {
                    retries: Some(0),
                    on_compromised: Some(Box::new({
                        let reported = reported.clone();
                        move |_| reported.set(true)
                    })),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
            std::fs::write(
                lease
                    .workspace_dir
                    .join(WORKSPACE_LOCK_NAME)
                    .join("blocker"),
                "",
            )
            .unwrap();
            assert!(matches!(
                lease.release().await,
                Err(ReleaseWorkspaceLeaseError::Io(_))
            ));
            assert!(!reported.get());
        })
        .await;
}

#[tokio::test]
async fn dropping_a_lease_before_the_local_set_ends_removes_the_lock() {
    let root = tempfile::tempdir().unwrap();
    let lock = root.path().join(WORKSPACE_LOCK_NAME);
    task::LocalSet::new()
        .run_until(async {
            let _lease = acquire_workspace_lease(
                root.path(),
                WorkspaceLeaseOptions {
                    retries: Some(0),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
            assert!(lock.is_dir());
        })
        .await;
    assert!(!lock.exists());
}

#[tokio::test]
async fn dropping_a_compromised_lease_leaves_the_directory_alone() {
    let root = tempfile::tempdir().unwrap();
    let lock = root.path().join(WORKSPACE_LOCK_NAME);
    task::LocalSet::new()
        .run_until(async {
            let (report, compromised) = tokio::sync::oneshot::channel();
            let lease = acquire_workspace_lease(
                root.path(),
                WorkspaceLeaseOptions {
                    retries: Some(0),
                    update_interval: Some(Duration::from_secs(1)),
                    on_compromised: Some(Box::new(move |_| report.send(()).unwrap())),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
            set_times(&lock, 3_000).await.unwrap();
            time::timeout(Duration::from_secs(10), compromised)
                .await
                .unwrap()
                .unwrap();
            drop(lease);
            assert!(lock.is_dir());
        })
        .await;
    assert!(lock.is_dir());
    assert_eq!(modified_ms(&lock).await.unwrap(), 3_000);
}

#[tokio::test]
async fn each_lock_directory_gets_its_own_timestamp_probe() {
    let root = tempfile::tempdir().unwrap();
    let clock = ManualClock::new(1_700_000_000_000);
    let stale = Duration::from_secs(30);
    let first = root.path().join("first");
    let second = root.path().join("second");
    let (initial, _) = acquire_lock(&first, stale, &clock).await.unwrap();
    clock.advance(60_000);
    let (later, _) = acquire_lock(&second, stale, &clock).await.unwrap();
    assert_eq!(later - initial, 60_000);
    assert_eq!(modified_ms(&first).await.unwrap(), initial);
    assert_eq!(modified_ms(&second).await.unwrap(), later);
}

#[tokio::test]
async fn retries_stale_lock_creation_but_leaves_nonempty_directories_alone() {
    let root = tempfile::tempdir().unwrap();
    let lock = root.path().join(WORKSPACE_LOCK_NAME);
    let clock = ManualClock::new(5_000);
    fs::create_dir(&lock).await.unwrap();
    set_times(&lock, 3_000).await.unwrap();
    let error = acquire_lock(&lock, Duration::from_secs(2), &clock)
        .await
        .unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
    clock.advance(1);
    acquire_lock(&lock, Duration::from_secs(2), &clock)
        .await
        .unwrap();

    fs::write(lock.join("synthetic"), b"untouched")
        .await
        .unwrap();
    set_times(&lock, 3_000).await.unwrap();
    let error = acquire_lock(&lock, Duration::from_secs(2), &clock)
        .await
        .unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::DirectoryNotEmpty);
    assert_eq!(
        fs::read(lock.join("synthetic")).await.unwrap(),
        b"untouched"
    );
}

#[tokio::test]
async fn a_changed_mtime_compromises_the_lease_without_removing_it() {
    task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let lock = root.path().join(WORKSPACE_LOCK_NAME);
            let (report, compromised) = tokio::sync::oneshot::channel();
            let lease = acquire_workspace_lease(
                root.path(),
                WorkspaceLeaseOptions {
                    retries: Some(0),
                    update_interval: Some(Duration::from_secs(1)),
                    on_compromised: Some(Box::new(move |error| {
                        report.send(error.to_string()).unwrap()
                    })),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
            set_times(&lock, 3_000).await.unwrap();
            assert_eq!(
                time::timeout(Duration::from_secs(10), compromised)
                    .await
                    .unwrap()
                    .unwrap(),
                "Unable to update lock within the stale threshold"
            );
            assert!(matches!(
                lease.release().await,
                Err(ReleaseWorkspaceLeaseError::AlreadyReleased)
            ));
            assert!(lock.is_dir());
        })
        .await;
}
