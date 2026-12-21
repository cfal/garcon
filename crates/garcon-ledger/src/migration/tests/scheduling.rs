use std::{
    cell::{Cell, RefCell},
    fs,
    path::{Path, PathBuf},
    rc::{Rc, Weak},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use futures::future::LocalBoxFuture;
use rusqlite::Connection;

use super::*;
use crate::{
    migration::{
        CustodyGate, CustodyPhase, LedgerMigration, LedgerMigrationOptions, LedgerMigrationPorts,
        builder::{BuildRequest, BuiltLedger, LegacyLedgerBuilder, MigrationBuilder},
        control::BuildControl,
        coordinator::{Item, Placement, Queue},
        failure::{FailureKind, MigrationFailure},
        files::ChatFiles,
        scan::ItemKind,
    },
    store::LedgerPin,
};

fn item(chat_id: &str, urgent: bool) -> Item {
    Item {
        chat_id: chat_id.into(),
        kind: ItemKind::Migrate,
        urgent,
    }
}

fn drain(queue: &mut Queue) -> Vec<(String, bool)> {
    std::iter::from_fn(|| queue.pop_front())
        .map(|item| (item.chat_id, item.urgent))
        .collect()
}

#[test]
fn the_queue_keeps_urgent_items_ahead_of_background_items() {
    let mut queue = Queue::default();
    queue.insert(item("a", false), Placement::Back);
    queue.insert(item("b", false), Placement::Back);
    queue.insert(item("u1", true), Placement::Back);
    queue.insert(item("c", false), Placement::Front);
    queue.insert(item("u2", true), Placement::Back);
    queue.insert(item("u3", true), Placement::Front);
    queue.insert(item("a", true), Placement::Back);
    queue.insert(item("u1", false), Placement::Front);
    let order = drain(&mut queue);
    assert_eq!(
        order,
        [
            ("u1".into(), true),
            ("u3".into(), true),
            ("u2".into(), true),
            ("a".into(), true),
            ("c".into(), false),
            ("b".into(), false),
        ]
    );
    let mut low_disk = Queue::default();
    low_disk.insert(item("urgent", true), Placement::Back);
    low_disk.insert(item("paused", false), Placement::Front);
    assert_eq!(drain(&mut low_disk)[0], ("urgent".into(), true));
}

struct Held {
    started: Arc<AtomicBool>,
    release: Arc<AtomicBool>,
    first: AtomicBool,
}

impl Held {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            started: Arc::new(AtomicBool::new(false)),
            release: Arc::new(AtomicBool::new(false)),
            first: AtomicBool::new(true),
        })
    }
}

impl MigrationBuilder for Held {
    fn build(
        &self,
        request: &BuildRequest,
        control: &BuildControl,
    ) -> Result<BuiltLedger, MigrationFailure> {
        let built = LegacyLedgerBuilder.build(request, control)?;
        if self.first.swap(false, Ordering::AcqRel) {
            self.started.store(true, Ordering::Release);
            while !self.release.load(Ordering::Acquire) {
                std::thread::sleep(Duration::from_millis(2));
            }
            let db = Connection::open(request.files.legacy()).unwrap();
            db.execute_batch(
                "CREATE TABLE IF NOT EXISTS synthetic_touch(id INTEGER); INSERT INTO synthetic_touch VALUES (1)",
            )
            .unwrap();
            db.close().unwrap();
        }
        Ok(built)
    }
}

#[tokio::test]
async fn joining_a_running_background_item_keeps_it_urgent_through_a_retry() {
    run_local(async {
        let root = tempfile::tempdir().unwrap();
        write_legacy(
            root.path(),
            "joined",
            "joined-view",
            &transcript("joined-view", 4),
        );
        let store = new_store(root.path());
        registered(&store, &["joined"]);
        let busy = Rc::new(Cell::new(false));
        let held = Held::new();
        let migration = LedgerMigration::start(
            &store,
            LedgerMigrationPorts {
                chat_busy: {
                    let busy = busy.clone();
                    Rc::new(move |_| busy.get())
                },
                ..Default::default()
            },
            LedgerMigrationOptions {
                startup_delay: Duration::from_secs(3600),
                builder: held.clone(),
                ..quick_options()
            },
        );
        migration.prioritize_chat("joined");
        until("the background build", || {
            held.started.load(Ordering::Acquire)
        })
        .await;
        busy.set(true);
        let waiting = {
            let migration = migration.clone();
            tokio::task::spawn_local(async move { migration.ensure_migrated("joined").await })
        };
        tokio::task::yield_now().await;
        assert!(migration.is_urgent("joined"));
        held.release.store(true, Ordering::Release);
        tokio::time::timeout(WAIT, waiting)
            .await
            .expect("an on-demand writer waited on a background item that lost its urgency")
            .unwrap()
            .unwrap();
        assert!(
            root.path()
                .join("joined")
                .join(V4_LEDGER_FILENAME)
                .is_file()
        );
        migration.close().await;
        store.close_for_test().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn low_disk_on_one_item_never_delays_queued_urgent_work() {
    run_local(async {
        let root = tempfile::tempdir().unwrap();
        write_legacy(
            root.path(),
            "tight",
            "tight-view",
            &transcript("tight-view", 4),
        );
        write_legacy(
            root.path(),
            "roomy",
            "roomy-view",
            &transcript("roomy-view", 2),
        );
        let store = new_store(root.path());
        registered(&store, &["tight", "roomy"]);
        let entered = Arc::new(AtomicBool::new(false));
        let release = Arc::new(AtomicBool::new(false));
        let probe = {
            let (entered, release) = (entered.clone(), release.clone());
            move |path: &Path| {
                if path.ends_with("tight") {
                    entered.store(true, Ordering::Release);
                    while !release.load(Ordering::Acquire) {
                        std::thread::sleep(Duration::from_millis(2));
                    }
                    return Ok(0);
                }
                Ok(u64::MAX)
            }
        };
        let migration = LedgerMigration::start(
            &store,
            Default::default(),
            LedgerMigrationOptions {
                startup_delay: Duration::from_secs(3600),
                low_disk_pause: Duration::from_secs(3600),
                free_space: Arc::new(probe),
                ..quick_options()
            },
        );
        let tight = {
            let migration = migration.clone();
            tokio::task::spawn_local(async move { migration.ensure_migrated("tight").await })
        };
        until("the low-disk probe", || entered.load(Ordering::Acquire)).await;
        let roomy = {
            let migration = migration.clone();
            tokio::task::spawn_local(async move { migration.ensure_migrated("roomy").await })
        };
        tokio::task::yield_now().await;
        release.store(true, Ordering::Release);
        assert!(tight.await.unwrap().is_err());
        tokio::time::timeout(WAIT, roomy)
            .await
            .expect("urgent work waited behind a paused background item")
            .unwrap()
            .unwrap();
        assert!(migration.is_paused());
        assert!(
            root.path()
                .join("tight")
                .join(LEGACY_LEDGER_FILENAME)
                .is_file()
        );
        migration.close().await;
        store.close_for_test().await.unwrap();
    })
    .await;
}

struct FailsAfterCancel {
    kind: FailureKind,
    started: Arc<AtomicBool>,
}

impl MigrationBuilder for FailsAfterCancel {
    fn build(
        &self,
        request: &BuildRequest,
        control: &BuildControl,
    ) -> Result<BuiltLedger, MigrationFailure> {
        self.started.store(true, Ordering::Release);
        while !control.is_cancelled() {
            std::thread::sleep(Duration::from_millis(2));
        }
        let _ = request;
        Err(MigrationFailure::new(
            self.kind,
            "SYNTHETIC",
            "synthetic failure observed after cancellation",
        ))
    }
}

#[tokio::test]
async fn release_resolves_for_failures_that_race_cancellation_and_never_requeues() {
    run_local(async {
        for kind in [
            FailureKind::SourceChanged,
            FailureKind::Transient,
            FailureKind::LowDisk,
        ] {
            let root = tempfile::tempdir().unwrap();
            write_legacy(
                root.path(),
                "doomed",
                "doomed-view",
                &transcript("doomed-view", 2),
            );
            let store = new_store(root.path());
            registered(&store, &["doomed"]);
            let started = Arc::new(AtomicBool::new(false));
            let migration = LedgerMigration::start(
                &store,
                Default::default(),
                LedgerMigrationOptions {
                    startup_delay: Duration::from_secs(3600),
                    builder: Arc::new(FailsAfterCancel {
                        kind,
                        started: started.clone(),
                    }),
                    ..quick_options()
                },
            );
            migration.prioritize_chat("doomed");
            until("the build", || started.load(Ordering::Acquire)).await;
            let began = Instant::now();
            tokio::time::timeout(WAIT, migration.release_chat("doomed"))
                .await
                .unwrap_or_else(|_| panic!("release waited after a {kind:?} outcome"));
            assert!(began.elapsed() < Duration::from_secs(2), "{kind:?}");
            until("the item to settle", || !migration.is_worker_running()).await;
            assert!(!migration.is_queued("doomed"), "{kind:?}");
            assert!(!migration.is_paused(), "{kind:?}");
            migration.close().await;
            store.close_for_test().await.unwrap();
        }
    })
    .await;
}

#[tokio::test]
async fn release_resolves_for_busy_recovery_cutover_and_withdrawn_targets() {
    run_local(async {
        for case in ["busy", "cutover", "withdrawn"] {
            let root = tempfile::tempdir().unwrap();
            write_legacy(
                root.path(),
                "doomed",
                "doomed-view",
                &transcript("doomed-view", 2),
            );
            let directory = root.path().join("doomed");
            if case != "cutover" {
                publish_dual_file(&directory);
            }
            let store = new_store(root.path());
            registered(&store, &["doomed"]);
            let key = store.capture_chat_key("doomed").unwrap();
            if case == "busy" {
                drop(store.probe_existing_pinned(&key).await.unwrap());
            }
            let handle: Rc<RefCell<Option<Weak<LedgerMigration>>>> = Rc::default();
            let released = Rc::new(Cell::new(false));
            let pins: Rc<RefCell<Vec<LedgerPin>>> = Rc::default();
            let wanted = match case {
                "busy" => CustodyPhase::RecoveryAdmission,
                "withdrawn" => CustodyPhase::Recovery,
                _ => CustodyPhase::Cutover,
            };
            let fired = Rc::new(Cell::new(false));
            let gate: CustodyGate = {
                let (handle, released, pins) = (handle.clone(), released.clone(), pins.clone());
                let (store, key, directory) = (store.clone(), key.clone(), directory.clone());
                Rc::new(move |chat: &str, phase| {
                    let fire = phase == wanted && !fired.replace(true);
                    let (handle, released, pins) = (handle.clone(), released.clone(), pins.clone());
                    let (store, key, directory) = (store.clone(), key.clone(), directory.clone());
                    let chat = chat.to_owned();
                    Box::pin(async move {
                        if !fire {
                            return;
                        }
                        match case {
                            "busy" => {
                                let pin = store.probe_existing_pinned(&key).await.unwrap().unwrap();
                                pins.borrow_mut().push(pin);
                            }
                            "withdrawn" => fs::rename(
                                directory.join(V4_LEDGER_FILENAME),
                                directory.with_extension("withdrawn"),
                            )
                            .unwrap(),
                            _ => {}
                        }
                        let migration = handle.borrow().as_ref().and_then(Weak::upgrade).unwrap();
                        tokio::task::spawn_local(async move {
                            migration.release_chat(&chat).await;
                            released.set(true);
                        });
                        for _ in 0..10 {
                            tokio::task::yield_now().await;
                        }
                    }) as LocalBoxFuture<'static, ()>
                })
            };
            let migration = LedgerMigration::start(
                &store,
                Default::default(),
                LedgerMigrationOptions {
                    startup_delay: Duration::from_secs(3600),
                    before_custody: Some(gate),
                    ..quick_options()
                },
            );
            *handle.borrow_mut() = Some(Rc::downgrade(&migration));
            migration.prioritize_chat("doomed");
            until("the release", || released.get()).await;
            until("the item to settle", || !migration.is_worker_running()).await;
            tokio::task::yield_now().await;
            assert!(!migration.is_queued("doomed"), "{case}");
            if case == "withdrawn" {
                assert!(!directory.join(V4_LEDGER_FILENAME).exists());
                assert!(directory.join(LEGACY_LEDGER_FILENAME).is_file());
            }
            pins.borrow_mut().clear();
            migration.close().await;
            store.close_for_test().await.unwrap();
        }
    })
    .await;
}

#[tokio::test]
async fn prioritize_moves_a_chat_ahead_of_queued_background_work() {
    run_local(async {
        let root = tempfile::tempdir().unwrap();
        for chat in ["first", "second", "third"] {
            write_legacy(
                root.path(),
                chat,
                &format!("{chat}-view"),
                &transcript(&format!("{chat}-view"), 2),
            );
        }
        let store = new_store(root.path());
        registered(&store, &["first", "second", "third"]);
        let recorder = Arc::new(Recorder::default());
        let migration = LedgerMigration::start(
            &store,
            Default::default(),
            LedgerMigrationOptions {
                startup_delay: Duration::from_secs(3600),
                builder: recorder.clone(),
                ..quick_options()
            },
        );
        migration.prioritize_chat("first");
        migration.prioritize_chat("second");
        migration.prioritize_chat("third");
        until("the prioritized chats", || recorder.built().len() == 3).await;
        assert_eq!(recorder.built(), ["third", "second", "first"]);
        migration.close().await;
        store.close_for_test().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn background_migration_waits_while_turns_are_live() {
    run_local(async {
        let root = tempfile::tempdir().unwrap();
        write_legacy(
            root.path(),
            "quiet",
            "quiet-view",
            &transcript("quiet-view", 2),
        );
        let store = new_store(root.path());
        registered(&store, &["quiet"]);
        let live = Rc::new(Cell::new(true));
        let migration = LedgerMigration::start(
            &store,
            LedgerMigrationPorts {
                has_live_turns: {
                    let live = live.clone();
                    Rc::new(move || live.get())
                },
                ..Default::default()
            },
            quick_options(),
        );
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(migration.worker_starts(), 0);
        assert!(migration.is_queued("quiet"));
        live.set(false);
        until("migration", || migration.is_idle()).await;
        assert!(root.path().join("quiet").join(V4_LEDGER_FILENAME).is_file());
        migration.close().await;
        store.close_for_test().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn an_on_demand_request_preempts_a_paced_background_build() {
    run_local(async {
        let root = tempfile::tempdir().unwrap();
        write_legacy(
            root.path(),
            "large",
            "large-view",
            &transcript("large-view", 6_000),
        );
        write_legacy(
            root.path(),
            "small",
            "small-view",
            &transcript("small-view", 2),
        );
        let store = new_store(root.path());
        registered(&store, &["large", "small"]);
        let recorder = Arc::new(Recorder::default());
        let migration = LedgerMigration::start(
            &store,
            Default::default(),
            LedgerMigrationOptions {
                startup_delay: Duration::from_secs(3600),
                duty_cycle_percent: 5,
                builder: recorder.clone(),
                ..quick_options()
            },
        );
        migration.prioritize_chat("large");
        let large: PathBuf = root.path().join("large");
        until("the background build", || {
            ChatFiles::new(&large)
                .generated_temporary_files()
                .is_ok_and(|found| !found.is_empty())
        })
        .await;
        tokio::time::timeout(WAIT, migration.ensure_migrated("small"))
            .await
            .expect("the on-demand request waited for the background build")
            .unwrap();
        assert_eq!(recorder.built()[..2], ["large", "small"]);
        assert!(large.join(LEGACY_LEDGER_FILENAME).is_file());
        migration.close().await;
        store.close_for_test().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn close_and_release_abandon_a_custody_wait_behind_a_busy_checkout() {
    use garcon_base::panic_containment::test_fault;

    run_local(async {
        for ending in ["close", "release"] {
            let root = tempfile::tempdir().unwrap();
            let directory = root.path().join("busy");
            write_legacy(
                root.path(),
                "busy",
                "busy-view",
                &transcript("busy-view", 2),
            );
            let store = new_store(root.path());
            registered(&store, &["busy"]);
            let key = store.capture_chat_key("busy").unwrap();
            drop(store.probe_existing_pinned(&key).await.unwrap());
            let mut held_close = test_fault::hold(crate::fault_points::CLOSE, &directory);
            let closing = tokio::task::spawn_local({
                let (store, key) = (store.clone(), key.clone());
                async move { store.close_managed_chat(&key).await }
            });
            held_close.entered().await;
            assert!(!store.has_migration_checkout_slot(&key), "{ending}");
            let migration = LedgerMigration::start(
                &store,
                Default::default(),
                LedgerMigrationOptions {
                    startup_delay: Duration::from_secs(3600),
                    ..quick_options()
                },
            );
            let on_demand = tokio::task::spawn_local({
                let migration = migration.clone();
                async move { migration.ensure_migrated("busy").await }
            });
            until("the on-demand item to wait for custody", || {
                migration.is_urgent("busy") && !migration.is_queued("busy")
            })
            .await;
            tokio::time::sleep(Duration::from_millis(100)).await;

            let began = Instant::now();
            match ending {
                "close" => migration.close().await,
                _ => migration.release_chat("busy").await,
            }
            assert!(began.elapsed() < Duration::from_secs(2), "{ending}");
            tokio::time::timeout(WAIT, on_demand)
                .await
                .unwrap_or_else(|_| panic!("the on-demand waiter outlived {ending}"))
                .unwrap()
                .unwrap_err();
            assert!(directory.join(LEGACY_LEDGER_FILENAME).is_file(), "{ending}");
            assert!(!directory.join(V4_LEDGER_FILENAME).exists(), "{ending}");

            held_close.release();
            closing.await.unwrap().unwrap();
            migration.close().await;
            store.close_for_test().await.unwrap();
        }
    })
    .await;
}

#[derive(Default)]
struct SteppingVerifier {
    steps: std::sync::atomic::AtomicUsize,
    finish: AtomicBool,
}

impl SteppingVerifier {
    fn steps(&self) -> usize {
        self.steps.load(Ordering::Acquire)
    }
}

impl crate::migration::MigrationVerifier for SteppingVerifier {
    fn verify(
        &self,
        request: &BuildRequest,
        built: &BuiltLedger,
        control: &BuildControl,
    ) -> Result<(), MigrationFailure> {
        while !self.finish.load(Ordering::Acquire) {
            control.check()?;
            control.pace(Duration::from_millis(1));
            self.steps.fetch_add(1, Ordering::AcqRel);
            std::thread::sleep(Duration::from_millis(1));
        }
        crate::migration::IndependentVerifier.verify(request, built, control)
    }
}

#[tokio::test]
async fn a_live_turn_pauses_background_verification_until_it_ends() {
    run_local(async {
        let root = tempfile::tempdir().unwrap();
        write_legacy(
            root.path(),
            "quiet",
            "quiet-view",
            &transcript("quiet-view", 2),
        );
        let store = new_store(root.path());
        registered(&store, &["quiet"]);
        let live = Rc::new(Cell::new(false));
        let verifier = Arc::new(SteppingVerifier::default());
        let migration = LedgerMigration::start(
            &store,
            LedgerMigrationPorts {
                has_live_turns: {
                    let live = live.clone();
                    Rc::new(move || live.get())
                },
                ..Default::default()
            },
            LedgerMigrationOptions {
                verifier: verifier.clone(),
                ..quick_options()
            },
        );
        until("verification to start", || verifier.steps() > 0).await;

        live.set(true);
        tokio::time::sleep(Duration::from_millis(600)).await;
        let paused_at = verifier.steps();
        tokio::time::sleep(Duration::from_millis(400)).await;
        assert!(
            verifier.steps() <= paused_at + 1,
            "verification kept running during a live turn"
        );
        assert!(!root.path().join("quiet").join(V4_LEDGER_FILENAME).exists());

        live.set(false);
        until("verification to resume", || {
            verifier.steps() > paused_at + 1
        })
        .await;
        verifier.finish.store(true, Ordering::Release);
        until("migration", || migration.is_idle()).await;
        assert!(root.path().join("quiet").join(V4_LEDGER_FILENAME).is_file());
        migration.close().await;
        store.close_for_test().await.unwrap();
    })
    .await;
}
