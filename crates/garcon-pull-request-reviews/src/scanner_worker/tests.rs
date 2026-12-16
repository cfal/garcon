use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
    time::Duration,
};

use garcon_base::{panic_containment::test_fault, tracked_tasks::TrackedTasks};
use garcon_contract::{
    gh::{ListPullRequestsRequest, PullRequestListResult, PullRequestSummary},
    pull_request_reviews::{
        PullRequestReviewPost, PullRequestReviewPostStatus as Post, PullRequestReviewRepository,
        PullRequestReviewRunState as State, PullRequestReviewScanStatus as ScanStatus,
        PullRequestReviewTrigger,
    },
};
use garcon_js::{
    Clock, Number,
    clock::{ManualClock, to_iso_string},
};
use garcon_stores::pull_request_reviews::store::{
    PullRequestReviewStore, REVIEW_HISTORY_BATCH_SIZE, ReviewSelectionHistory, RunPayload,
    StoredRepository, StoredRun, take_review_json_bytes,
};
use serde_json::json;
use tokio::sync::oneshot;

use super::super::{
    poster_worker::{PostAuthority, PullRequestReviewPoster},
    service_worker::{PullRequestReviewRepositories, PullRequestReviewRepositoriesDeps},
    test_support::*,
};
use super::{
    CancellationToken, DAY_MS, MAX_CONCURRENT_SCANS, NormalPayload, PullRequestReviewScanner,
    PullRequestReviewScannerDeps, ReviewStorage, SCAN_INTERVAL_MS, TICK,
};

impl PullRequestReviewScanner {
    pub(crate) fn is_idle_for_test(&self) -> bool {
        let state = self.state.borrow();
        !self.dispatching.get() && state.scanning.is_empty() && state.maintaining.is_empty()
    }
}

const REPOSITORY: &str = "repository";
const RUN: &str = "run";
const CHAT: &str = "chat";
const SECOND: &str = "second-run";
const NUMBER: Number = Number(7.0);
const MARCH: i64 = 1_772_323_200_000;
const CREATED_AT: &str = "2026-01-01T00:00:00Z";

fn unused<Request, T>() -> Answer<Request, T> {
    Box::new(|_| panic!("unexpected GitHub call"))
}

fn stored_run(id: &str) -> StoredRun {
    StoredRun {
        id: id.into(),
        repository_id: REPOSITORY.into(),
        number: NUMBER,
        head_sha: HEAD.into(),
        state: State::Completed,
        created_at: CREATED_AT.into(),
        payload: RunPayload {
            title: "Synthetic change".into(),
            reviewed_sha: Some(HEAD.into()),
            trigger: PullRequestReviewTrigger::Auto,
            message: None,
            chat_id: Some(CHAT.into()),
            turn_id: Some("turn".into()),
            started_at: Some(CREATED_AT.into()),
            finished_at: Some(CREATED_AT.into()),
            post: PullRequestReviewPost {
                actor: None,
                status: Post::None,
                comment_url: None,
                posted_at: None,
                abandoned_at: None,
                message: None,
            },
            chat_archived: false,
        },
    }
}

fn repositories(
    store: Rc<ReviewStorage>,
    scanner: Rc<PullRequestReviewScanner>,
    clock: Rc<ManualClock>,
) -> PullRequestReviewRepositories {
    let executors = Rc::new(Executors(Rc::new(Gh::new(
        unused(),
        unused(),
        unused(),
        unused(),
    ))));
    let poster = Rc::new(PullRequestReviewPoster::new(
        store.clone(),
        executors.clone(),
        clock.clone(),
    ));
    PullRequestReviewRepositories::new(PullRequestReviewRepositoriesDeps {
        store,
        executors,
        host: Host::new(),
        scanner,
        poster,
        retain_executor_references: None,
        clock,
    })
}

fn scan_pull(head: &str) -> PullRequestSummary {
    pull(json!({"headRefOid": head}))
}

fn scanner(
    store: Rc<ReviewStorage>,
    archive: Rc<Archive>,
    clock: Rc<dyn Clock>,
    read: Answer<ListPullRequestsRequest, PullRequestListResult>,
) -> Rc<PullRequestReviewScanner> {
    Rc::new(PullRequestReviewScanner::new(
        PullRequestReviewScannerDeps {
            store,
            executors: Rc::new(Executors(Rc::new(Gh::new(
                read,
                unused(),
                unused(),
                unused(),
            )))),
            pump: Rc::new(|| {}),
            archive,
            clock,
            tasks: TrackedTasks::default(),
        },
    ))
}

fn seed(workspace: &std::path::Path) -> PullRequestReviewStore {
    let store = PullRequestReviewStore::open(workspace).unwrap();
    store
        .insert_repository(
            &stored_repository(
                REPOSITORY,
                "acme/app",
                "https://github.com/acme/app",
                "/work/app",
                &json!({"autoReview": true, "debounceMinutes": 0}),
            ),
            &scan(None),
            &[scan_pull(HEAD)],
        )
        .unwrap();
    let run = stored_run(RUN);
    store.insert_run(&run).unwrap();
    store
}

struct Fixture {
    store: Rc<ReviewStorage>,
    clock: Rc<ManualClock>,
    archive: Rc<Archive>,
    run: StoredRun,
    root: tempfile::TempDir,
}

impl Fixture {
    async fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        drop(seed(root.path()));
        let store = ReviewStorage::open(root.path(), MARCH).await.unwrap();
        Self {
            root,
            store,
            run: stored_run(RUN),
            clock: Rc::new(ManualClock::new(MARCH)),
            archive: Archive::new(),
        }
    }

    fn scanner(
        &self,
        read: Answer<ListPullRequestsRequest, PullRequestListResult>,
    ) -> Rc<PullRequestReviewScanner> {
        scanner(
            self.store.clone(),
            self.archive.clone(),
            self.clock.clone(),
            read,
        )
    }

    async fn read<T: Send + 'static>(
        &self,
        job: impl FnOnce(&PullRequestReviewStore) -> garcon_stores::error::StoreResult<T>
        + Send
        + 'static,
    ) -> T {
        self.store
            .db()
            .reserve_settlement(NormalPayload::Small)
            .await
            .unwrap()
            .read(job)
            .unwrap()
            .await
            .unwrap()
    }

    async fn write<T: Send + 'static>(
        &self,
        job: impl FnOnce(&PullRequestReviewStore) -> garcon_stores::error::StoreResult<T>
        + Send
        + 'static,
    ) -> T {
        self.store
            .db()
            .reserve_settlement(NormalPayload::Small)
            .await
            .unwrap()
            .write(job)
            .unwrap()
            .await
            .unwrap()
    }

    async fn repository(&self, id: &str) -> PullRequestReviewRepository {
        let id = id.to_owned();
        self.read(move |store| store.get_repository(&id))
            .await
            .unwrap()
    }

    async fn current_run(&self, id: &str) -> Option<StoredRun> {
        let id = id.to_owned();
        self.read(move |store| store.run(&id)).await
    }

    async fn edit(&self, change: impl FnOnce(&mut StoredRun) + Send + 'static) {
        self.write(move |store| {
            store.update_run(
                RUN,
                |mut run| {
                    change(&mut run);
                    Some(run)
                },
                None,
            )
        })
        .await;
    }

    async fn second_run(&self) {
        let mut run = self.run.clone();
        run.id = SECOND.into();
        run.payload.chat_id = Some("second-chat".into());
        self.write(move |store| store.insert_run(&run)).await;
    }

    async fn insert_repository(&self, repository: StoredRepository) {
        let mut pending = scan(None);
        pending.status = ScanStatus::Pending;
        self.write(move |store| store.insert_repository(&repository, &pending, &[]))
            .await;
    }

    async fn head(&self, repository: &str) -> Option<String> {
        let repository = repository.to_owned();
        self.read(move |store| store.pulls(&repository))
            .await
            .first()
            .map(|pull| pull.head_ref_oid.clone())
    }

    async fn close_pull(&self) {
        let at = self.at();
        self.write(move |store| store.record_scan(REPOSITORY, &scan(Some(&at)), Some(&[])))
            .await;
    }

    fn at(&self) -> String {
        to_iso_string(self.clock.now_ms()).unwrap()
    }
}

async fn refresh(scanning: &Rc<PullRequestReviewScanner>, repository: Option<&str>) {
    scanning
        .request_scan(&CancellationToken::new(), || Ok(()), repository)
        .await
        .unwrap();
}

async fn until_async(mut condition: impl AsyncFnMut() -> bool) {
    tokio::time::timeout(Duration::from_secs(15), async {
        let mut attempts = 0usize;
        while !condition().await {
            tokio::task::yield_now().await;
            attempts += 1;
            if attempts >= 32 {
                std::thread::sleep(Duration::from_millis(1));
            }
        }
    })
    .await
    .expect("the review scan condition was not reached");
}

fn list(pulls: Vec<PullRequestSummary>) -> PullRequestListResult {
    list_result(pulls, "acme/app", "https://github.com/acme/app")
}

fn for_checkout(id: &str) -> StoredRepository {
    stored_repository(
        id,
        &format!("acme/{id}"),
        &format!("https://github.com/acme/{id}"),
        &format!("/work/{id}"),
        &json!({}),
    )
}

#[tokio::test]
async fn scans_and_refreshes_a_healthy_repository_while_another_repository_read_is_deferred() {
    on_local_set(async {
        let fixture = Fixture::new().await;
        let healthy = for_checkout("healthy");
        fixture.insert_repository(healthy.clone()).await;
        let (read, pending) = deferred();
        let healthy_reads = Rc::new(Cell::new(0));
        let deferred_reads = Rc::new(Cell::new(0));
        let scanning = fixture.scanner({
            let healthy_reads = healthy_reads.clone();
            let deferred_reads = deferred_reads.clone();
            Box::new(move |request| {
                if request.project_path == "/work/app" {
                    deferred_reads.set(deferred_reads.get() + 1);
                    read(request)
                } else {
                    healthy_reads.set(healthy_reads.get() + 1);
                    let head = if healthy_reads.get() == 1 {
                        HEAD
                    } else {
                        NEXT_HEAD
                    };
                    Box::pin(async move {
                        scoped(list_result(
                            vec![scan_pull(head)],
                            "acme/healthy",
                            "https://github.com/acme/healthy",
                        ))
                    })
                }
            })
        });
        scanning.start();
        until_async(async || fixture.repository(&healthy.id).await.scan.status == ScanStatus::Ok)
            .await;
        assert_eq!(deferred_reads.get(), 1);
        assert!(
            fixture
                .repository(REPOSITORY)
                .await
                .scan
                .scanned_at
                .is_none()
        );
        fixture.clock.advance(1);
        refresh(&scanning, Some(&healthy.id)).await;
        until_async(async || fixture.head(&healthy.id).await.as_deref() == Some(NEXT_HEAD)).await;
        assert_eq!(healthy_reads.get(), 2);
        assert_eq!(deferred_reads.get(), 1);
        scanning.stop();
        pending.release(scoped(list(vec![scan_pull(HEAD)])));
        settle().await;
    })
    .await;
}

#[tokio::test]
async fn rejects_a_checkout_retargeted_to_the_same_owner_and_repository_on_a_different_host() {
    on_local_set(async {
        let fixture = Fixture::new().await;
        let before = fixture.repository(REPOSITORY).await;
        let scanning = fixture.scanner(resolve(list_result(
            vec![scan_pull(NEXT_HEAD)],
            "acme/app",
            "https://git.example.invalid/acme/app",
        )));
        scanning.start();
        until_async(async || {
            fixture.repository(REPOSITORY).await.scan.status == ScanStatus::Failed
                || fixture.repository(REPOSITORY).await.url != before.url
        })
        .await;
        let after = fixture.repository(REPOSITORY).await;
        assert_eq!(after.url, before.url);
        assert_eq!(after.scan.status, ScanStatus::Failed);
        assert_eq!(fixture.head(REPOSITORY).await.as_deref(), Some(HEAD));
        assert_eq!(
            fixture.current_run(RUN).await.unwrap().state,
            State::Completed
        );
        scanning.stop();
    })
    .await;
}

type ScanRelease = oneshot::Sender<Reply<PullRequestListResult>>;

struct PendingReads {
    pending: RefCell<Vec<(String, Option<ScanRelease>)>>,
    reads: RefCell<HashMap<String, usize>>,
    active: Cell<usize>,
    maximum: Cell<usize>,
}

impl PendingReads {
    fn release(&self, index: usize) {
        let mut pending = self.pending.borrow_mut();
        let (name, signal) = &mut pending[index];
        let url = format!("https://github.com/acme/{name}");
        let result = scoped(list_result(
            vec![scan_pull(HEAD)],
            &format!("acme/{name}"),
            &url,
        ));
        if let Some(signal) = signal.take() {
            let _ = signal.send(result);
        }
    }

    fn count(&self, checkout: &str) -> usize {
        self.reads
            .borrow()
            .get(checkout)
            .copied()
            .unwrap_or_default()
    }
}

#[tokio::test]
async fn bounds_repository_scans_and_coalesces_repeated_refreshes_of_an_in_flight_repository() {
    on_local_set(async {
        let fixture = Fixture::new().await;
        for index in 1..6 {
            fixture
                .insert_repository(for_checkout(&format!("app-{index}")))
                .await;
        }
        let reads = Rc::new(PendingReads {
            pending: RefCell::default(),
            reads: RefCell::default(),
            active: Cell::new(0),
            maximum: Cell::new(0),
        });
        let scanning = fixture.scanner({
            let reads = reads.clone();
            Box::new(move |request| {
                let name = request
                    .project_path
                    .strip_prefix("/work/")
                    .unwrap()
                    .to_owned();
                let (send, receive) = oneshot::channel();
                *reads.reads.borrow_mut().entry(name.clone()).or_default() += 1;
                let active = reads.active.get() + 1;
                reads.active.set(active);
                reads.maximum.set(reads.maximum.get().max(active));
                reads.pending.borrow_mut().push((name, Some(send)));
                let reads = reads.clone();
                Box::pin(async move {
                    let result = receive.await.unwrap();
                    reads.active.set(reads.active.get() - 1);
                    result
                })
            })
        });
        scanning.start();
        until(|| reads.pending.borrow().len() == 4).await;
        refresh(&scanning, Some(REPOSITORY)).await;
        refresh(&scanning, Some(REPOSITORY)).await;
        assert_eq!(reads.count("app"), 1);
        assert_eq!(reads.pending.borrow()[0].0, "app");
        reads.release(0);
        until(|| reads.count("app") == 2).await;
        assert_eq!(reads.active.get(), 4);
        assert_eq!(reads.maximum.get(), 4);
        let last = reads
            .pending
            .borrow()
            .iter()
            .rposition(|(key, _)| key == "app")
            .unwrap();
        reads.release(last);
        until(|| reads.pending.borrow().len() == 6).await;
        assert_eq!(reads.count("app"), 2);
        assert_eq!(reads.maximum.get(), 4);
        scanning.stop();
        let queued = reads.pending.borrow().len();
        for index in 0..queued {
            reads.release(index);
        }
        settle().await;
    })
    .await;
}

struct HeldScan {
    scanning: Rc<PullRequestReviewScanner>,
    pending: Rc<Deferred<Reply<PullRequestListResult>>>,
    reads: Rc<Cell<usize>>,
}

fn first_list_held(fixture: &Fixture, following: PullRequestListResult) -> HeldScan {
    let (answer, pending) = deferred();
    let reads = Rc::new(Cell::new(0));
    let scanning = fixture.scanner({
        let reads = reads.clone();
        Box::new(move |request| {
            reads.set(reads.get() + 1);
            if reads.get() == 1 {
                answer(request)
            } else {
                let following = following.clone();
                Box::pin(async move { scoped(following) })
            }
        })
    });
    HeldScan {
        scanning,
        pending,
        reads,
    }
}

async fn archival_started(gate: &Gate) {
    tokio::time::timeout(Duration::from_secs(5), gate.started())
        .await
        .expect("the archive call reached its barrier");
}

#[tokio::test]
async fn captures_the_scan_revision_before_the_caller_edits_a_run() {
    on_local_set(async {
        let fixture = Fixture::new().await;
        let HeldScan {
            scanning,
            pending,
            reads,
        } = first_list_held(&fixture, list(vec![scan_pull(HEAD)]));
        scanning.start();
        tokio::time::timeout(Duration::from_secs(5), pending.started())
            .await
            .unwrap();
        fixture
            .edit(|run| run.payload.message = Some("Changed after scan admission".into()))
            .await;
        pending.release(scoped(list(vec![scan_pull(NEXT_HEAD)])));
        until_async(async || {
            reads.get() == 2 || fixture.head(REPOSITORY).await.as_deref() == Some(NEXT_HEAD)
        })
        .await;
        assert_eq!(
            reads.get(),
            2,
            "the first result must be discarded and read again"
        );
        assert_eq!(fixture.head(REPOSITORY).await.as_deref(), Some(HEAD));
        scanning.stop();
        scanning.deps.tasks.close();
        scanning.deps.tasks.wait().await;
    })
    .await;
}

#[tokio::test]
async fn refills_scan_slots_after_ready_failures_outside_the_eager_scan_poll() {
    on_local_set(async {
        let fixture = Fixture::new().await;
        for index in 0..MAX_CONCURRENT_SCANS {
            fixture
                .insert_repository(for_checkout(&format!("repo-{index}")))
                .await;
        }
        let reads = Rc::new(Cell::new(0));
        let scanning = fixture.scanner({
            let reads = reads.clone();
            Box::new(move |_| {
                reads.set(reads.get() + 1);
                Box::pin(async { Err("Synthetic GitHub read failure".into()) })
            })
        });

        scanning.start();
        until(|| reads.get() == MAX_CONCURRENT_SCANS + 1).await;
        scanning.stop();
        scanning.deps.tasks.close();
        scanning.deps.tasks.wait().await;
    })
    .await;
}

#[tokio::test]
async fn a_panicked_scan_releases_its_slot_and_scans_again_only_on_request() {
    const FAULT: &str = "pull_request_reviews.test.list";
    on_local_set(async {
        let fixture = Fixture::new().await;
        fixture.insert_repository(for_checkout("other")).await;
        let reads = Rc::new(RefCell::new(Vec::<String>::new()));
        let scanning = fixture.scanner({
            let reads = reads.clone();
            Box::new(move |request| {
                reads.borrow_mut().push(request.project_path.clone());
                if request.project_path == "/work/app" {
                    test_fault::maybe_panic(FAULT);
                }
                let name = request
                    .project_path
                    .strip_prefix("/work/")
                    .unwrap()
                    .to_owned();
                Box::pin(async move {
                    scoped(list_result(
                        vec![scan_pull(NEXT_HEAD)],
                        &format!("acme/{name}"),
                        &format!("https://github.com/acme/{name}"),
                    ))
                })
            })
        });
        let _fault = test_fault::arm_once(FAULT);
        scanning.start();
        until(|| reads.borrow().len() == 2 && scanning.state.borrow().scanning.is_empty()).await;
        let mut scanned = reads.borrow().clone();
        scanned.sort();
        assert_eq!(scanned, ["/work/app", "/work/other"]);
        assert_eq!(fixture.head("other").await.as_deref(), Some(NEXT_HEAD));
        assert_eq!(fixture.head(REPOSITORY).await.as_deref(), Some(HEAD));

        refresh(&scanning, Some(REPOSITORY)).await;
        until_async(async || fixture.head(REPOSITORY).await.as_deref() == Some(NEXT_HEAD)).await;
        assert_eq!(reads.borrow().len(), 3);
        scanning.stop();
        scanning.deps.tasks.close();
        scanning.deps.tasks.wait().await;
    })
    .await;
}

fn scanner_with_clock(
    fixture: &Fixture,
    read: Answer<ListPullRequestsRequest, PullRequestListResult>,
    clock: Rc<dyn Clock>,
) -> Rc<PullRequestReviewScanner> {
    scanner(fixture.store.clone(), fixture.archive.clone(), clock, read)
}

#[tokio::test]
async fn a_clock_panic_while_dispatching_does_not_claim_a_scan_slot() {
    struct CountdownClock(Rc<ManualClock>, Cell<u32>);
    impl Clock for CountdownClock {
        fn now_ms(&self) -> i64 {
            match self.1.get() {
                0 => {}
                1 => {
                    self.1.set(0);
                    panic!("Synthetic clock panic");
                }
                remaining => self.1.set(remaining - 1),
            }
            self.0.now_ms()
        }
    }

    on_local_set(async {
        let fixture = Fixture::new().await;
        let reads = Rc::new(Cell::new(0));
        let read: Answer<ListPullRequestsRequest, PullRequestListResult> = {
            let reads = reads.clone();
            Box::new(move |_| {
                reads.set(reads.get() + 1);
                Box::pin(async { scoped(list(vec![scan_pull(HEAD)])) })
            })
        };
        let clock = Rc::new(CountdownClock(fixture.clock.clone(), Cell::new(2)));
        let invoked = clock.clone();
        let scanning = scanner_with_clock(&fixture, read, clock);
        scanning.start();
        until(|| invoked.1.get() == 0 && !scanning.dispatching.get()).await;
        assert!(scanning.state.borrow().scanning.is_empty());
        assert_eq!(reads.get(), 0);
        refresh(&scanning, Some(REPOSITORY)).await;
        until(|| reads.get() == 1 && scanning.state.borrow().scanning.is_empty()).await;
        scanning.stop();
        scanning.deps.tasks.close();
        scanning.deps.tasks.wait().await;
    })
    .await;
}

#[tokio::test]
async fn dropped_scan_and_maintenance_tasks_release_their_claims() {
    let tasks = tokio::task::LocalSet::new();
    let (fixture, scanning) = tasks
        .run_until(async {
            let fixture = Fixture::new().await;
            fixture.second_run().await;
            fixture.close_pull().await;
            let held = fixture.archive.gated(None);
            let (read, pending) = deferred();
            let scanning = fixture.scanner(read);
            scanning.start();
            scanning.request_maintenance(REPOSITORY, fixture.at());
            archival_started(&held).await;
            tokio::time::timeout(Duration::from_secs(5), pending.started())
                .await
                .unwrap();
            (fixture, scanning)
        })
        .await;
    {
        let state = scanning.state.borrow();
        assert!(state.scanning.contains(REPOSITORY));
        assert!(state.maintaining.contains(REPOSITORY));
    }
    drop(tasks);
    assert!(scanning.state.borrow().scanning.is_empty());
    assert!(scanning.state.borrow().maintaining.is_empty());
    fixture.store.close_blocking();
}

async fn advance_time(duration: Duration) {
    tokio::time::pause();
    tokio::time::advance(duration).await;
    tokio::time::resume();
}

#[tokio::test]
async fn a_panicked_tick_keeps_the_timer_dispatching_due_scans() {
    const FAULT: &str = "pull_request_reviews.test.clock";
    struct FaultClock(Rc<ManualClock>, Cell<usize>);
    impl Clock for FaultClock {
        fn now_ms(&self) -> i64 {
            self.1.set(self.1.get() + 1);
            test_fault::maybe_panic(FAULT);
            self.0.now_ms()
        }
    }

    on_local_set(async {
        let fixture = Fixture::new().await;
        let reads = Rc::new(Cell::new(0));
        let read: Answer<ListPullRequestsRequest, PullRequestListResult> = {
            let reads = reads.clone();
            Box::new(move |_| {
                reads.set(reads.get() + 1);
                Box::pin(async { scoped(list(vec![scan_pull(HEAD)])) })
            })
        };
        let clock = Rc::new(FaultClock(fixture.clock.clone(), Cell::new(0)));
        let scanning = scanner_with_clock(&fixture, read, clock.clone());
        assert!(scanning.is_idle_for_test());
        scanning.start();
        until(|| reads.get() == 1 && scanning.is_idle_for_test()).await;
        assert_eq!(reads.get(), 1);

        fixture.clock.advance(SCAN_INTERVAL_MS);
        {
            let calls = clock.1.get();
            let _fault = test_fault::arm_once(FAULT);
            advance_time(TICK).await;
            until(|| clock.1.get() > calls && scanning.is_idle_for_test()).await;
        }
        assert_eq!(reads.get(), 1);
        advance_time(TICK).await;
        until(|| reads.get() == 2).await;
        scanning.stop();
        scanning.deps.tasks.close();
        scanning.deps.tasks.wait().await;
    })
    .await;
}

#[tokio::test]
async fn a_panicked_history_maintenance_releases_the_repository_for_the_next_request() {
    const FAULT: &str = "pull_request_reviews.test.archive";
    on_local_set(async {
        let fixture = Fixture::new().await;
        fixture.archive.once(|_| {
            test_fault::maybe_panic(FAULT);
            Box::pin(async { Ok(()) })
        });
        let retry = fixture.archive.gated(None);
        let scanning = fixture.scanner(resolve(list(Vec::new())));
        let _fault = test_fault::arm_once(FAULT);
        scanning.start();
        until(|| {
            !fixture.archive.calls.borrow().is_empty()
                && scanning.state.borrow().maintaining.is_empty()
        })
        .await;
        assert_eq!(*fixture.archive.calls.borrow(), [CHAT]);
        assert!(
            !fixture
                .current_run(RUN)
                .await
                .unwrap()
                .payload
                .chat_archived
        );
        fixture.clock.advance(31 * DAY_MS);
        refresh(&scanning, None).await;
        archival_started(&retry).await;
        retry.release();
        until_async(async || fixture.current_run(RUN).await.is_none()).await;
        assert_eq!(*fixture.archive.calls.borrow(), [CHAT, CHAT]);
        scanning.stop();
        scanning.deps.tasks.close();
        scanning.deps.tasks.wait().await;
    })
    .await;
}

#[tokio::test]
async fn stops_before_a_second_archive_when_maintenance_is_already_in_flight() {
    on_local_set(async {
        let fixture = Fixture::new().await;
        fixture.second_run().await;
        fixture.close_pull().await;
        let held = fixture.archive.gated(None);
        let scanning = fixture.scanner(unused());
        scanning.state.borrow_mut().timer = Some(tokio_util::sync::CancellationToken::new());
        scanning.request_maintenance(REPOSITORY, fixture.at());
        archival_started(&held).await;
        assert_eq!(*fixture.archive.calls.borrow(), [CHAT]);
        assert!(
            !fixture
                .current_run(RUN)
                .await
                .unwrap()
                .payload
                .chat_archived
        );
        scanning.stop();
        held.release();
        scanning.deps.tasks.close();
        scanning.deps.tasks.wait().await;
        assert_eq!(*fixture.archive.calls.borrow(), [CHAT]);
    })
    .await;
}

#[tokio::test]
async fn discards_a_pending_old_head_list_when_a_review_settles_during_the_read() {
    on_local_set(async {
        let fixture = Fixture::new().await;
        fixture
            .edit(|run| {
                run.state = State::Reviewing;
                run.payload.reviewed_sha = None;
            })
            .await;
        let HeldScan {
            scanning,
            pending,
            reads,
        } = first_list_held(&fixture, list(vec![scan_pull(NEXT_HEAD)]));
        scanning.start();
        until(|| reads.get() == 1).await;
        fixture
            .edit(|run| {
                run.state = State::Completed;
                run.payload.reviewed_sha = Some(NEXT_HEAD.into());
            })
            .await;
        pending.release(scoped(list(vec![scan_pull(HEAD)])));
        until_async(async || {
            fixture.head(REPOSITORY).await.as_deref() == Some(NEXT_HEAD)
                || fixture.current_run(RUN).await.unwrap().state == State::Outdated
        })
        .await;
        assert_eq!(
            fixture.current_run(RUN).await.unwrap().state,
            State::Completed
        );
        assert!(
            fixture
                .read(PullRequestReviewStore::active_runs)
                .await
                .is_empty()
        );
        assert_eq!(reads.get(), 2);
        scanning.stop();
    })
    .await;
}

#[tokio::test]
async fn retains_an_old_review_until_closure_retention_elapses_and_archival_succeeds() {
    on_local_set(async {
        let fixture = Fixture::new().await;
        let first = fixture.archive.gated(Some("Transient archive failure"));
        let retry = fixture.archive.gated(None);
        let scanning = fixture.scanner(resolve(list(Vec::new())));
        scanning.start();
        archival_started(&first).await;
        assert!(
            !fixture
                .current_run(RUN)
                .await
                .unwrap()
                .payload
                .chat_archived
        );
        first.release();
        settle().await;
        fixture.clock.advance(31 * DAY_MS);
        refresh(&scanning, None).await;
        archival_started(&retry).await;
        assert!(
            !fixture
                .current_run(RUN)
                .await
                .unwrap()
                .payload
                .chat_archived
        );
        retry.release();
        until_async(async || fixture.current_run(RUN).await.is_none()).await;
        assert_eq!(*fixture.archive.calls.borrow(), [CHAT, CHAT]);
        scanning.stop();
        fixture.store.close().await;
        let reopened = PullRequestReviewStore::open(fixture.root.path()).unwrap();
        assert!(reopened.get_run(RUN).unwrap().is_none());
    })
    .await;
}

#[tokio::test]
async fn reopening_a_pull_request_resets_its_closure_retention() {
    on_local_set(async {
        let fixture = Fixture::new().await;
        let pulls = Rc::new(RefCell::new(Vec::new()));
        let scanning = fixture.scanner({
            let pulls = pulls.clone();
            Box::new(move |_| {
                let response = list(pulls.borrow().clone());
                Box::pin(async move { scoped(response) })
            })
        });
        scanning.start();
        until_async(async || {
            fixture
                .current_run(RUN)
                .await
                .unwrap()
                .payload
                .chat_archived
        })
        .await;
        fixture.clock.advance(29 * DAY_MS);
        *pulls.borrow_mut() = vec![scan_pull(HEAD)];
        refresh(&scanning, None).await;
        until_async(async || fixture.head(REPOSITORY).await.is_some()).await;
        fixture.clock.advance(2 * DAY_MS);
        pulls.borrow_mut().clear();
        refresh(&scanning, None).await;
        until_async(async || fixture.head(REPOSITORY).await.is_none()).await;
        assert!(fixture.current_run(RUN).await.is_some());
        fixture.clock.advance(29 * DAY_MS);
        refresh(&scanning, None).await;
        until_async(async || {
            fixture
                .repository(REPOSITORY)
                .await
                .scan
                .scanned_at
                .as_deref()
                == Some(fixture.at().as_str())
        })
        .await;
        assert!(fixture.current_run(RUN).await.is_some());
        fixture.clock.advance(2 * DAY_MS);
        refresh(&scanning, None).await;
        until_async(async || fixture.current_run(RUN).await.is_none()).await;
        scanning.stop();
    })
    .await;
}

#[tokio::test]
async fn does_not_continue_a_closed_history_archive_batch_after_shutdown_and_a_pending_failure() {
    on_local_set(async {
        let fixture = Fixture::new().await;
        fixture.second_run().await;
        let pending = fixture
            .archive
            .gated(Some("Archive interrupted during shutdown"));
        let scanning = fixture.scanner(resolve(list(Vec::new())));
        scanning.start();
        archival_started(&pending).await;
        scanning.stop();
        pending.release();
        settle().await;
        assert_eq!(*fixture.archive.calls.borrow(), [CHAT]);
        assert!(
            !fixture
                .current_run(SECOND)
                .await
                .unwrap()
                .payload
                .chat_archived
        );
    })
    .await;
}

#[tokio::test]
async fn does_not_dispatch_remaining_archives_after_reopen_or_disconnect_while_an_admitted_archive_completes()
 {
    on_local_set(async {
        for reopen in [false, true] {
            let fixture = Fixture::new().await;
            fixture.second_run().await;
            let pending = fixture.archive.gated(None);
            let pulls = Rc::new(RefCell::new(Vec::new()));
            let scanning = fixture.scanner({
                let pulls = pulls.clone();
                Box::new(move |_| {
                    let response = list(pulls.borrow().clone());
                    Box::pin(async move { scoped(response) })
                })
            });
            scanning.start();
            archival_started(&pending).await;
            if reopen {
                *pulls.borrow_mut() = vec![scan_pull(HEAD)];
                fixture.clock.advance(1);
                refresh(&scanning, None).await;
                until_async(async || fixture.head(REPOSITORY).await.is_some()).await;
                assert!(
                    fixture
                        .read(|store| store.closed_pulls(REPOSITORY, Number(0.0)))
                        .await
                        .is_empty()
                );
            } else {
                let repositories = repositories(
                    fixture.store.clone(),
                    scanning.clone(),
                    fixture.clock.clone(),
                );
                repositories
                    .remove(
                        &PostAuthority {
                            signal: CancellationToken::new(),
                            assert_current: Rc::new(|| Ok(())),
                        },
                        REPOSITORY,
                    )
                    .await
                    .unwrap();
                scanning.forget(REPOSITORY);
                assert!(
                    fixture
                        .read(|store| store.get_repository(REPOSITORY))
                        .await
                        .is_none()
                );
            }
            pending.release();
            if reopen {
                until_async(async || {
                    fixture
                        .current_run(RUN)
                        .await
                        .unwrap()
                        .payload
                        .chat_archived
                })
                .await;
                assert!(
                    !fixture
                        .current_run(SECOND)
                        .await
                        .unwrap()
                        .payload
                        .chat_archived
                );
            } else {
                settle().await;
                assert!(fixture.current_run(RUN).await.is_none());
                assert!(fixture.current_run(SECOND).await.is_none());
            }
            assert_eq!(*fixture.archive.calls.borrow(), [CHAT]);
            scanning.stop();
        }
    })
    .await;
}

struct Seeded {
    store: PullRequestReviewStore,
    clock: ManualClock,
    run: StoredRun,
    _root: tempfile::TempDir,
}

impl Seeded {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let store = seed(root.path());
        Self {
            store,
            clock: ManualClock::new(MARCH),
            run: stored_run(RUN),
            _root: root,
        }
    }

    fn repository(&self, id: &str) -> PullRequestReviewRepository {
        self.store.get_repository(id).unwrap().unwrap()
    }

    fn at(&self) -> String {
        to_iso_string(self.clock.now_ms()).unwrap()
    }

    fn edit(&self, change: impl FnOnce(&mut StoredRun)) {
        self.store
            .update_run(
                RUN,
                |mut run| {
                    change(&mut run);
                    Some(run)
                },
                None,
            )
            .unwrap();
    }
}

#[test]
fn the_initial_schema_rejects_normalized_duplicate_repository_identities() {
    let fixture = Seeded::new();
    let mut duplicate = StoredRepository::from_repository(fixture.repository(REPOSITORY));
    duplicate.id = "duplicate".into();
    duplicate.name_with_owner = "ACME/APP".into();
    let error = fixture
        .store
        .insert_repository(&duplicate, &scan(None), &[])
        .unwrap_err();
    assert!(error.to_string().contains("already connected"));
    assert_eq!(fixture.store.list_repositories().unwrap().len(), 1);
    assert!(fixture.store.available());
}

#[test]
fn repository_uniqueness_includes_the_normalized_github_host_on_insert_and_update() {
    let fixture = Seeded::new();
    let original = fixture.repository(REPOSITORY);
    let mut enterprise = StoredRepository::from_repository(original.clone());
    enterprise.id = "enterprise".into();
    enterprise.url = "https://git.example.invalid/acme/app".into();
    fixture
        .store
        .insert_repository(&enterprise, &scan(None), &[])
        .unwrap();
    assert_eq!(fixture.store.list_repositories().unwrap().len(), 2);
    let duplicate = StoredRepository {
        id: "duplicate-host".into(),
        name_with_owner: "ACME/APP".into(),
        url: "https://GIT.EXAMPLE.INVALID/ACME/APP".into(),
        ..enterprise.clone()
    };
    let error = fixture
        .store
        .insert_repository(&duplicate, &scan(None), &[])
        .unwrap_err();
    assert!(error.to_string().contains("already connected"));
    let error = fixture
        .store
        .update_repository(&StoredRepository {
            url: original.url,
            ..enterprise.clone()
        })
        .unwrap_err();
    assert!(error.to_string().contains("already connected"));
    assert_eq!(fixture.repository(&enterprise.id).url, enterprise.url);
    assert!(fixture.store.available());
}

#[test]
fn indexed_selection_preserves_head_aliases_attempt_counts_and_active_reviews_after_a_push() {
    let fixture = Seeded::new();
    let mut alias = fixture.run.clone();
    alias.id = "reviewed-alias".into();
    alias.head_sha = NEXT_HEAD.into();
    alias.state = State::Failed;
    alias.created_at = fixture.at();
    alias.payload.started_at = Some(alias.created_at.clone());
    fixture.store.insert_run(&alias).unwrap();
    let mut stopped = fixture.run.clone();
    stopped.id = "manual-stop".into();
    stopped.state = State::Stopped;
    stopped.payload.trigger = PullRequestReviewTrigger::Manual;
    fixture.store.insert_run(&stopped).unwrap();
    let mut queued = fixture.run.clone();
    queued.id = "queued-next-head".into();
    queued.head_sha = NEXT_HEAD.into();
    queued.state = State::Queued;
    queued.payload.reviewed_sha = None;
    queued.payload.started_at = None;
    queued.payload.chat_id = None;
    queued.payload.turn_id = None;
    fixture.store.insert_run(&queued).unwrap();
    fixture
        .store
        .insert_run(&StoredRun {
            id: "unrelated-pull".into(),
            number: Number(8.0),
            state: State::Reviewing,
            ..fixture.run.clone()
        })
        .unwrap();
    assert_eq!(
        fixture
            .store
            .selection_history(REPOSITORY, NUMBER, HEAD)
            .unwrap(),
        ReviewSelectionHistory {
            active: true,
            completed: true,
            stopped: true,
            attempts: 2,
        }
    );
    assert_eq!(
        fixture
            .store
            .selection_history(REPOSITORY, NUMBER, NEXT_HEAD)
            .unwrap(),
        ReviewSelectionHistory {
            active: true,
            completed: false,
            stopped: false,
            attempts: 1,
        }
    );
    assert_eq!(
        fixture
            .store
            .selection_history(REPOSITORY, Number(9.0), HEAD)
            .unwrap(),
        ReviewSelectionHistory::default()
    );
    let yesterday = to_iso_string(fixture.clock.now_ms() - DAY_MS).unwrap();
    assert_eq!(
        fixture
            .store
            .automatic_runs_since(REPOSITORY, &yesterday)
            .unwrap(),
        1
    );
}

#[test]
fn no_op_history_maintenance_keeps_the_snapshot_revision_stable() {
    let fixture = Seeded::new();
    let before = fixture.store.revision().unwrap();
    assert_eq!(
        fixture
            .store
            .mark_outdated(REPOSITORY, NUMBER, HEAD)
            .unwrap(),
        0
    );
    assert_eq!(
        fixture
            .store
            .prune_closed_runs(REPOSITORY, &fixture.at())
            .unwrap(),
        0
    );
    assert_eq!(
        fixture
            .store
            .prune_closed_pulls(REPOSITORY, &fixture.at())
            .unwrap(),
        0
    );
    assert_eq!(fixture.store.revision().unwrap(), before);
}

#[test]
fn retains_unresolved_unknown_and_posted_history_past_closure_retention() {
    for status in [Post::Unknown, Post::Posted] {
        let fixture = Seeded::new();
        fixture.edit(|run| {
            run.payload.chat_archived = true;
            run.payload.post.status = status;
            run.payload.post.message = Some("Posting needs reconciliation.".into());
        });
        fixture
            .store
            .record_scan(REPOSITORY, &scan(Some(&fixture.at())), Some(&[]))
            .unwrap();
        fixture.clock.advance(31 * DAY_MS);
        let cutoff = to_iso_string(fixture.clock.now_ms() - 30 * DAY_MS).unwrap();
        assert_eq!(
            fixture
                .store
                .prune_closed_runs(REPOSITORY, &cutoff)
                .unwrap(),
            0
        );
        assert_eq!(fixture.store.recent_runs(1).unwrap()[0].id, RUN);
        fixture.edit(|run| {
            run.payload.post.status = Post::Posted;
            run.payload.post.message = None;
        });
        assert_eq!(
            fixture
                .store
                .prune_closed_runs(REPOSITORY, &cutoff)
                .unwrap(),
            1
        );
    }
}

#[tokio::test]
async fn a_run_update_during_a_list_read_repeats_the_scan_without_losing_its_posting_result() {
    on_local_set(async {
        let fixture = Fixture::new().await;
        let HeldScan {
            scanning,
            pending,
            reads,
        } = first_list_held(&fixture, list(vec![scan_pull(HEAD)]));
        scanning.start();
        until(|| reads.get() == 1).await;
        const COMMENT: &str = "https://git.example.invalid/comment";
        fixture
            .edit(|run| {
                run.payload.post.status = Post::Posted;
                run.payload.post.comment_url = Some(COMMENT.into());
            })
            .await;
        pending.release(scoped(list(vec![scan_pull(NEXT_HEAD)])));
        until(|| reads.get() == 2).await;
        let run = fixture.current_run(RUN).await.unwrap();
        assert_eq!(run.state, State::Completed);
        assert_eq!(run.payload.post.status, Post::Posted);
        assert_eq!(run.payload.post.comment_url.as_deref(), Some(COMMENT));
        assert_eq!(fixture.head(REPOSITORY).await.as_deref(), Some(HEAD));
        scanning.stop();
    })
    .await;
}

#[tokio::test]
async fn a_stale_first_evaluation_read_does_not_reforce_a_superseded_scan() {
    on_local_set(async {
        let fixture = Fixture::new().await;
        let repository = fixture.repository(REPOSITORY).await;
        let checkpoint = fixture
            .read({
                let version = repository.updated_at.clone();
                move |store| store.prepare_scan(REPOSITORY, version)
            })
            .await
            .unwrap();
        fixture
            .edit(|run| run.payload.message = Some("Intervening run write".into()))
            .await;

        let scanning = fixture.scanner(unused());
        scanning.state.borrow_mut().timer = Some(CancellationToken::new());
        scanning
            .state
            .borrow_mut()
            .scan_generation
            .insert(REPOSITORY.into(), 0);
        scanning.forget(REPOSITORY);
        {
            let mut state = scanning.state.borrow_mut();
            let generation = state.generation;
            state.scan_generation.insert(REPOSITORY.into(), generation);
        }
        let revision = fixture.read(PullRequestReviewStore::revision).await;
        scanning
            .evaluate(&repository, vec![scan_pull(NEXT_HEAD)], checkpoint, 0)
            .await
            .unwrap();
        assert!(scanning.state.borrow().forced.is_empty());
        assert!(scanning.auto_review_status(REPOSITORY, NUMBER).is_none());
        assert_eq!(
            fixture.read(PullRequestReviewStore::revision).await,
            revision
        );
        scanning.stop();
        fixture.store.close().await;
    })
    .await;
}

#[tokio::test]
async fn accepts_a_case_only_repository_rename_and_refreshes_its_display_identity() {
    on_local_set(async {
        let fixture = Fixture::new().await;
        let scanning = fixture.scanner(resolve(list_result(
            vec![scan_pull(HEAD)],
            "Acme/App",
            "https://github.com/Acme/App",
        )));
        scanning.start();
        until_async(async || {
            fixture
                .repository(REPOSITORY)
                .await
                .scan
                .scanned_at
                .is_some()
        })
        .await;
        let repository = fixture.repository(REPOSITORY).await;
        assert_eq!(repository.name_with_owner, "Acme/App");
        assert_eq!(repository.url, "https://github.com/Acme/App");
        assert_eq!(repository.scan.status, ScanStatus::Ok);
        assert_eq!(
            fixture.current_run(RUN).await.unwrap().state,
            State::Completed
        );
        scanning.stop();
    })
    .await;
}

#[tokio::test]
async fn prunes_closed_runs_without_chats_while_preserving_active_work() {
    on_local_set(async {
        let fixture = Fixture::new().await;
        fixture.edit(|run| run.payload.chat_id = None).await;
        let mut active = fixture.run.clone();
        active.id = "active".into();
        active.state = State::Reviewing;
        active.payload.chat_id = None;
        fixture.write(move |store| store.insert_run(&active)).await;
        let scanning = fixture.scanner(resolve(list(Vec::new())));
        scanning.start();
        until_async(async || {
            fixture
                .repository(REPOSITORY)
                .await
                .scan
                .scanned_at
                .is_some()
        })
        .await;
        fixture.clock.advance(31 * DAY_MS);
        refresh(&scanning, None).await;
        until_async(async || fixture.current_run(RUN).await.is_none()).await;
        assert_eq!(
            fixture.current_run("active").await.unwrap().state,
            State::Reviewing
        );
        scanning.stop();
    })
    .await;
}

fn seed_many(fixture: &Fixture, runs: impl IntoIterator<Item = StoredRun>) {
    let mut database =
        rusqlite::Connection::open(fixture.root.path().join("pull-request-reviews.sqlite"))
            .unwrap();
    let transaction = database
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .unwrap();
    {
        let mut insert = transaction.prepare(
            "INSERT INTO review_runs (id, repository_id, number, head_sha, state, created_at, payload_json) VALUES (?, ?, ?, ?, ?, ?, ?)",
        ).unwrap();
        for run in runs {
            let state = serde_json::to_value(run.state).unwrap();
            insert
                .execute(rusqlite::params![
                    run.id,
                    run.repository_id,
                    run.number.0,
                    run.head_sha,
                    state.as_str().unwrap(),
                    run.created_at,
                    serde_json::to_string(&run.payload).unwrap(),
                ])
                .unwrap();
        }
    }
    transaction.commit().unwrap();
}

#[tokio::test]
async fn snapshots_and_scans_read_bounded_payloads_with_a_large_retained_review_history() {
    on_local_set(async {
        let fixture = Fixture::new().await;
        let mut run = fixture.run.clone();
        run.payload.title = format!("Synthetic historical review {}", "x".repeat(512));
        run.payload.chat_id = None;
        run.payload.reviewed_sha = None;
        run.head_sha = NEXT_HEAD.into();
        run.state = State::Failed;
        run.created_at = "2025-01-01T00:00:00Z".into();
        seed_many(
            &fixture,
            (0..12_000).map(|index| StoredRun {
                id: format!("history-{index}"),
                ..run.clone()
            }),
        );
        let scanner = fixture.scanner(resolve(list(vec![scan_pull(HEAD)])));
        fixture.read(|_| Ok(take_review_json_bytes())).await;
        let rows = fixture.read(PullRequestReviewStore::snapshot_rows).await;
        assert_eq!(rows.inbox[0].latest_run.as_ref().unwrap().id, RUN);
        scanner.start();
        until_async(async || {
            fixture
                .repository(REPOSITORY)
                .await
                .scan
                .scanned_at
                .is_some()
        })
        .await;
        assert_eq!(
            fixture.current_run(RUN).await.unwrap().state,
            State::Completed
        );
        until(|| !scanner.dispatching.get() && scanner.state.borrow().scanning.is_empty()).await;
        assert!(fixture.read(|_| Ok(take_review_json_bytes())).await < 512 * 1024);
        scanner.stop();
    })
    .await;
}

#[tokio::test]
async fn large_closed_history_maintenance_yields_during_archival_and_deletion_in_bounded_batches() {
    on_local_set(async {
        let fixture = Fixture::new().await;
        let additional = REVIEW_HISTORY_BATCH_SIZE * 2 + 50;
        let last = format!("closed-{}", additional - 1);
        seed_many(
            &fixture,
            (0..additional).map(|index| {
                let mut run = fixture.run.clone();
                run.id = format!("closed-{index}");
                run.payload.chat_id = Some(format!("closed-chat-{index}"));
                run
            }),
        );
        fixture.close_pull().await;
        fixture.clock.advance(31 * DAY_MS);

        let mut sequence = 0;
        let mut read_sizes = Vec::new();
        loop {
            let batch = fixture
                .read(move |store| store.runs_to_archive(REPOSITORY, NUMBER, sequence))
                .await;
            read_sizes.push(batch.len());
            if batch.len() < REVIEW_HISTORY_BATCH_SIZE {
                break;
            }
            sequence = batch.last().unwrap().1;
        }
        assert_eq!(
            read_sizes,
            [REVIEW_HISTORY_BATCH_SIZE, REVIEW_HISTORY_BATCH_SIZE, 51]
        );

        let archived = Rc::new(Cell::new(0));
        let archival_progress = Rc::new(Cell::new(None));
        for index in 0..=additional {
            fixture.archive.once({
                let archived = archived.clone();
                let progress = archival_progress.clone();
                move |_| {
                    let archived = archived.clone();
                    let progress = progress.clone();
                    Box::pin(async move {
                        archived.set(archived.get() + 1);
                        if index == 0 {
                            tokio::task::spawn_local(async move {
                                progress.set(Some(archived.get()));
                            });
                        }
                        Ok(())
                    })
                }
            });
        }
        let before_deletions = Cell::new(additional + 1);
        let remaining = Rc::new(
            rusqlite::Connection::open(fixture.root.path().join("pull-request-reviews.sqlite"))
                .unwrap(),
        );
        let deletion_progress = Rc::new(Cell::new(false));
        let deleted = Rc::new(RefCell::new(Vec::new()));
        let scanner = fixture.scanner(resolve(list(Vec::new())));
        fixture.store.bind_invalidation(Rc::new({
            let deleted = deleted.clone();
            let progress = deletion_progress.clone();
            let store = fixture.store.clone();
            let last = last.clone();
            move |_| {
                let current: i64 = remaining
                    .query_row("SELECT count(*) FROM review_runs", [], |row| row.get(0))
                    .unwrap();
                let current = usize::try_from(current).unwrap();
                let previous = before_deletions.replace(current);
                if previous > current {
                    let mut deleted = deleted.borrow_mut();
                    deleted.push(previous - current);
                    if deleted.len() == 1 {
                        let store = store.clone();
                        let last = last.clone();
                        let progress = progress.clone();
                        tokio::task::spawn_local(async move {
                            let remaining = store
                                .db()
                                .reserve_settlement(NormalPayload::Small)
                                .await
                                .unwrap()
                                .read(move |db| db.run(&last))
                                .unwrap()
                                .await
                                .unwrap();
                            progress.set(remaining.is_some());
                        });
                    }
                }
                Ok(())
            }
        }));
        scanner.start();
        until_async(async || fixture.current_run(&last).await.is_none()).await;
        assert_eq!(archived.get(), additional + 1);
        assert!(
            matches!(archival_progress.get(), Some(count) if count > 0 && count < additional + 1)
        );
        assert!(deletion_progress.get());
        assert_eq!(
            *deleted.borrow(),
            [REVIEW_HISTORY_BATCH_SIZE, REVIEW_HISTORY_BATCH_SIZE, 51]
        );
        scanner.stop();
    })
    .await;
}
