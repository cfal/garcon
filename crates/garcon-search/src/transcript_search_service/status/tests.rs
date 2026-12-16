use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    error::Error,
    future::Future,
    io,
};

use async_trait::async_trait;
use garcon_base::{event_loop::spawn_started, log::AgentLogger};
use garcon_js::{clock::ManualClock, json::Opaque};
use indexmap::IndexMap;
use tokio::{
    sync::{mpsc, oneshot},
    task::{LocalSet, yield_now},
    time::timeout,
};

use crate::{
    indexer::IndexerWorker,
    schema::{close_search_database, open_search_database},
    transcript_search_service::{
        SearchFrameSource, TranscriptSearchServiceOptions, TranscriptSearchSyncFrame,
        TranscriptSearchSyncRequest,
        tests::{SearchLogs, directory, eventually, row, search_request, service, sync_request},
    },
    worker_protocol::WorkerFailure,
    worker_supervisor::{Command, SearchWorker, WorkerSlot},
};

use super::*;
use garcon_test_doubles::RecordingLogger;

type IndexerCommand = Command<IndexerRequest, IndexerEvent>;

thread_local! {
    static STARTUP_REPLIES: RefCell<Option<mpsc::UnboundedSender<IndexerCommand>>> =
        const { RefCell::new(None) };
    static RETRY_REPLIES: RefCell<Option<mpsc::UnboundedSender<IndexerCommand>>> =
        const { RefCell::new(None) };
    static RETRY_TIMERS: RefCell<Option<mpsc::UnboundedSender<Instant>>> =
        const { RefCell::new(None) };
    static INLINE_COUNTS: Cell<Option<SearchStatusCounts>> = const { Cell::new(None) };
}

pub(super) fn take_inline_counts() -> Option<SearchStatusCounts> {
    INLINE_COUNTS.with(Cell::take)
}

pub(super) fn retry_scheduled(deadline: Instant) {
    RETRY_TIMERS.with_borrow(|slot| {
        if let Some(timers) = slot {
            let _ = timers.send(deadline);
        }
    });
}

fn hold_startup_replies(epoch: u64) -> io::Result<IndexerWorker> {
    let mut held = STARTUP_REPLIES.with(|slot| slot.take());
    assert!(held.is_some());
    SearchWorker::spawn(
        "test-startup-status",
        epoch,
        "WORKER_TIMEOUT",
        move |mut rx, _| {
            while let Some(command) = rx.blocking_recv() {
                let close = matches!(command.request, IndexerRequest::Close);
                let result = match command.request {
                    IndexerRequest::Open(ref path) => {
                        let opened = open_search_database(path).unwrap();
                        close_search_database(opened.db).unwrap();
                        IndexerEvent::Opened {
                            recreated: opened.recreated,
                        }
                    }
                    IndexerRequest::StatusSnapshot if held.is_some() => {
                        held.as_ref().unwrap().send(command).ok().unwrap();
                        continue;
                    }
                    IndexerRequest::ChatStates => {
                        held.take().unwrap().send(command).ok().unwrap();
                        continue;
                    }
                    IndexerRequest::StatusSnapshot => IndexerEvent::Status {
                        counts: empty_counts(),
                    },
                    IndexerRequest::Close => IndexerEvent::Closed,
                    _ => panic!("unexpected request to startup status fixture"),
                };
                let _ = command
                    .reply
                    .send
                    .blocking_send((command.identity, Ok(result)));
                if close {
                    break;
                }
            }
        },
    )
}

fn hold_count_snapshots(epoch: u64) -> io::Result<IndexerWorker> {
    let held = RETRY_REPLIES.with(|slot| slot.take()).unwrap();
    SearchWorker::spawn("test-counts", epoch, "WORKER_TIMEOUT", move |mut rx, _| {
        let mut db = None;
        while let Some(command) = rx.blocking_recv() {
            let close = matches!(command.request, IndexerRequest::Close);
            let result = match command.request {
                IndexerRequest::Open(path) => {
                    let opened = open_search_database(&path).unwrap();
                    db = Some(opened.db);
                    Ok(IndexerEvent::Opened {
                        recreated: opened.recreated,
                    })
                }
                IndexerRequest::StatusSnapshot => {
                    held.send(command).ok().unwrap();
                    continue;
                }
                IndexerRequest::SyncBegin { .. } => Ok(IndexerEvent::SyncAccepted {
                    indexed_through: 0,
                    current: false,
                    stale_rows: false,
                }),
                IndexerRequest::ChatStates => Ok(IndexerEvent::ChatStates { states: vec![] }),
                IndexerRequest::Close => {
                    close_search_database(db.take().unwrap()).unwrap();
                    Ok(IndexerEvent::Closed)
                }
                _ => panic!("unexpected request to status fixture"),
            };
            let _ = command.reply.send.blocking_send((command.identity, result));
            if close {
                break;
            }
        }
    })
}

fn held_count_service(
    path: &std::path::Path,
) -> (
    Rc<TranscriptSearchService>,
    mpsc::UnboundedReceiver<IndexerCommand>,
) {
    let mut service = service(path, Rc::new(RecordingLogger::default()));
    let (sender, held) = mpsc::unbounded_channel();
    RETRY_REPLIES.with(|slot| slot.replace(Some(sender)));
    Rc::get_mut(&mut service).unwrap().indexer = WorkerSlot::new(
        hold_count_snapshots,
        IndexerRequest::Open,
        || IndexerRequest::Close,
        |event| matches!(event, IndexerEvent::Opened { .. }),
        |event| matches!(event, IndexerEvent::Closed),
    );
    (service, held)
}

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
#[error("search status watchdog expired while waiting for {0}")]
struct WatchdogExpired(&'static str);

async fn with_paused_time(
    stage: &Cell<&'static str>,
    watchdog_limit: Duration,
    test: impl Future<Output = ()>,
) -> Result<(), WatchdogExpired> {
    let (started, ready) = oneshot::channel();
    let (expired, watchdog) = oneshot::channel();
    let (release, frozen) = std::sync::mpsc::channel::<()>();
    let guard = tokio::task::spawn_blocking(move || {
        let _ = started.send(());
        if let Err(std::sync::mpsc::RecvTimeoutError::Timeout) = frozen.recv_timeout(watchdog_limit)
        {
            let _ = expired.send(());
        }
    });
    ready.await.unwrap();
    tokio::time::pause();
    let result = tokio::select! {
        () = test => Ok(()),
        _ = watchdog => Err(WatchdogExpired(stage.get())),
    };
    drop(release);
    guard.await.unwrap();
    if result.is_ok() {
        tokio::time::resume();
    }
    result
}

async fn paused_status_test(stage: &Cell<&'static str>, test: impl Future<Output = ()>) {
    with_paused_time(stage, Duration::from_secs(20), test)
        .await
        .unwrap_or_else(|err| panic!("{err}"));
}

async fn finish_retry_shutdown(
    service: &TranscriptSearchService,
    shutdown: impl Future<Output = ()>,
) {
    let retry = service
        .state
        .borrow()
        .status
        .retry
        .clone()
        .expect("shutdown must start with an armed count retry");
    tokio::join!(shutdown, async {
        retry.cancelled().await;
        tokio::time::resume();
    });
    tokio::time::pause();
}

fn reply_counts(command: IndexerCommand, counts: Option<SearchStatusCounts>) {
    assert!(matches!(command.request, IndexerRequest::StatusSnapshot));
    let result = counts
        .map(|counts| IndexerEvent::Status { counts })
        .ok_or_else(|| WorkerFailure::new("INDEXER_INTERNAL", true).into());
    command
        .reply
        .send
        .try_send((command.identity, result))
        .unwrap();
}

async fn advance_to(at: Instant) {
    tokio::time::advance(at.saturating_duration_since(Instant::now())).await;
}

struct GatedRows {
    rows: VecDeque<oneshot::Receiver<()>>,
    entered: Option<oneshot::Sender<()>>,
}

#[async_trait(?Send)]
impl SearchFrameSource for GatedRows {
    async fn next(&mut self) -> Result<Option<TranscriptSearchSyncFrame>, Box<dyn Error>> {
        let Some(release) = self.rows.pop_front() else {
            return Ok(None);
        };
        if let Some(entered) = self.entered.take() {
            entered.send(()).unwrap();
        }
        release.await?;
        let ordinal = if self.rows.is_empty() { 2 } else { 1 };
        Ok(Some(TranscriptSearchSyncFrame {
            rows: vec![row(ordinal, "synthetic publication row")],
            advance_to: ordinal,
        }))
    }
}

fn publication_request(
    head: oneshot::Receiver<()>,
    tail: oneshot::Receiver<()>,
    entered: Option<oneshot::Sender<()>>,
) -> TranscriptSearchSyncRequest {
    let source = RefCell::new(Some(GatedRows {
        rows: VecDeque::from([head, tail]),
        entered,
    }));
    let mut request = sync_request("publication-chat", 2, vec![]);
    request.source = Rc::new(move |_| Box::new(source.borrow_mut().take().unwrap()));
    request
}

async fn computed_status(
    service: &TranscriptSearchService,
    matches: impl Fn(&TranscriptSearchStatusV1) -> bool,
) -> TranscriptSearchStatusV1 {
    loop {
        let status = service.status();
        if matches(&status) {
            return status;
        }
        yield_now().await;
    }
}

const INITIAL_PROGRESS: &str = "initial ingest progress at position zero";

async fn run_publication_schedule(sample: bool, stage: &Cell<&'static str>) {
    use TranscriptSearchPhase::{Degraded, Ready, Rebuilding};

    let dir = directory();
    let clock = Rc::new(ManualClock::new(1_767_225_600_000));
    let service = TranscriptSearchService::with_clock(
        TranscriptSearchServiceOptions {
            workspace_directory: dir.path().into(),
            logger: Rc::new(RecordingLogger::default()),
            reader_request_timeout: None,
        },
        clock.clone(),
    );
    service.enable(&CancellationToken::new()).await.unwrap();
    stage.set("startup count snapshot");
    computed_status(&service, |status| status.phase == Degraded).await;

    let (publish, mut published) = mpsc::unbounded_channel();
    let listener = service.on_status_changed(Rc::new(move |status| {
        let _ = publish.send(status.clone());
    }));
    let scope = service.begin_resync(1).unwrap();
    let opening = published
        .try_recv()
        .expect("rebuilding phase edge is immediate");
    assert_eq!(opening.phase, Rebuilding);
    assert_eq!(opening.queued_jobs, 0);

    let (first, head) = oneshot::channel();
    let (last, tail) = oneshot::channel();
    let request = publication_request(head, tail, None);
    let start = Instant::now();
    stage.set(INITIAL_PROGRESS);
    let sync = tokio::task::spawn_local({
        let service = service.clone();
        async move { service.sync_chat(request).await }
    });
    computed_status(&service, |status| {
        status.active_chat.is_some_and(|p| p.position == 0)
    })
    .await;
    yield_now().await;
    advance_to(start + Duration::from_millis(100)).await;
    clock.advance(100);
    first.send(()).unwrap();
    stage.set("first row's progress snapshot");
    let latest = computed_status(&service, |status| {
        status.active_chat.is_some_and(|p| p.position == 1)
    })
    .await;
    assert!(
        published.try_recv().is_err(),
        "same-phase change published early"
    );

    let pending = if sample {
        assert_eq!(latest.phase, Rebuilding);
        assert_eq!(
            (
                latest.chats.pending,
                latest.queued_jobs,
                latest.backlog_rows
            ),
            (1, 1, 1)
        );
        assert_eq!(latest.active_chat.unwrap().total, 2);
        advance_to(start + Duration::from_millis(249)).await;
        yield_now().await;
        assert!(
            published.try_recv().is_err(),
            "sample preceded the first deadline"
        );
        advance_to(start + Duration::from_millis(251)).await;
        stage.set("first coalescing sample");
        assert_eq!(published.recv().await.unwrap(), latest);
        advance_to(start + Duration::from_millis(510)).await;
        yield_now().await;
        assert!(
            published.try_recv().is_err(),
            "held progress repeated while idle"
        );
        None
    } else {
        Some(
            service
                .state
                .borrow()
                .status
                .emit
                .clone()
                .expect("progress must be pending"),
        )
    };
    stage.set("final row and sync completion");
    last.send(()).unwrap();
    sync.await.unwrap().unwrap();
    scope.chat_settled().unwrap();
    scope.complete().unwrap();
    stage.set("settled Ready snapshot");
    let settled = computed_status(&service, |status| status.phase == Ready).await;
    let ready = published
        .try_recv()
        .expect("ready must publish without advancing time");
    assert_eq!(ready, settled);
    assert_eq!(
        (ready.phase, ready.chats.indexed, ready.queued_jobs),
        (Ready, 1, 0)
    );
    assert_eq!(ready.resync, None);
    if let Some(pending) = pending {
        assert!(
            pending.is_cancelled(),
            "ready did not cancel the pending sample"
        );
    }
    advance_to(start + Duration::from_millis(750)).await;
    yield_now().await;
    assert!(
        published.try_recv().is_err(),
        "a stale or repeated sample followed ready"
    );

    clock.advance(1000);
    service.note_status();
    assert_eq!(
        service.status(),
        ready,
        "timestamp alone changed the snapshot"
    );
    assert!(
        service.state.borrow().status.emit.is_none(),
        "unchanged status armed a timer"
    );
    advance_to(start + Duration::from_millis(1250)).await;
    yield_now().await;
    assert!(
        published.try_recv().is_err(),
        "unchanged status was emitted again"
    );

    drop(listener);
    stage.set("worker shutdown");
    tokio::time::resume();
    service.close().await.unwrap();
    tokio::time::pause();
}

#[tokio::test]
async fn samples_latest_progress_at_the_first_deadline() {
    let stage = Cell::new("search worker startup");
    LocalSet::new()
        .run_until(paused_status_test(
            &stage,
            run_publication_schedule(true, &stage),
        ))
        .await;
}

#[tokio::test]
async fn ready_preempts_a_pending_progress_sample() {
    let stage = Cell::new("search worker startup");
    LocalSet::new()
        .run_until(paused_status_test(
            &stage,
            run_publication_schedule(false, &stage),
        ))
        .await;
}

#[tokio::test]
async fn inline_count_snapshot_includes_progress_before_first_row() {
    LocalSet::new()
        .run_until(async {
            let dir = directory();
            let service = service(dir.path(), Rc::new(RecordingLogger::default()));
            service.enable(&CancellationToken::new()).await.unwrap();
            eventually(|| service.status().phase == TranscriptSearchPhase::Degraded).await;
            INLINE_COUNTS.with(|counts| {
                counts.set(Some(SearchStatusCounts {
                    pending: 1,
                    backlog_rows: 2,
                    ..empty_counts()
                }))
            });
            let (first, head) = oneshot::channel();
            let (last, tail) = oneshot::channel();
            let (entered, source) = oneshot::channel();
            let request = publication_request(head, tail, Some(entered));
            let sync = tokio::task::spawn_local({
                let service = service.clone();
                async move { service.sync_chat(request).await }
            });
            timeout(Duration::from_secs(10), source)
                .await
                .expect("first row source was not entered")
                .unwrap();
            assert!(
                take_inline_counts().is_none(),
                "counts did not complete inline"
            );
            let progress = service.state.borrow().ingest.progress.unwrap();
            assert_eq!((progress.position, progress.total), (0, 2));
            assert_eq!(
                service.status().active_chat,
                Some(progress),
                "cached initial progress must match ingest before the first row is released",
            );
            first.send(()).unwrap();
            last.send(()).unwrap();
            sync.await.unwrap().unwrap();
            service.close().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn held_initial_counts_reply_expires_at_the_progress_watchdog() {
    LocalSet::new()
        .run_until(async {
            let dir = directory();
            let (service, mut held) = held_count_service(dir.path());
            service.enable(&CancellationToken::new()).await.unwrap();
            reply_counts(
                timeout(Duration::from_secs(10), held.recv()).await.unwrap().unwrap(),
                Some(empty_counts()),
            );
            eventually(|| service.status().phase == TranscriptSearchPhase::Degraded).await;
            let (_first, head) = oneshot::channel();
            let (_last, tail) = oneshot::channel();
            let (entered, source) = oneshot::channel();
            let request = publication_request(head, tail, Some(entered));
            let sync = tokio::task::spawn_local({
                let service = service.clone();
                async move { service.sync_chat(request).await }
            });
            timeout(Duration::from_secs(10), source).await.unwrap().unwrap();
            let counts = timeout(Duration::from_secs(10), held.recv()).await.unwrap().unwrap();
            assert!(matches!(counts.request, IndexerRequest::StatusSnapshot));
            let stage = Cell::new(INITIAL_PROGRESS);
            let expired = with_paused_time(&stage, Duration::from_millis(25), async {
                computed_status(&service, |status| status.active_chat.is_some()).await;
            })
            .await
            .unwrap_err();
            assert_eq!(
                expired.to_string(),
                "search status watchdog expired while waiting for initial ingest progress at position zero",
            );
            tokio::time::resume();
            drop(counts);
            service.close().await.unwrap();
            assert!(sync.await.unwrap().is_err());
        })
        .await;
}

async fn fence_indexer(service: &Rc<TranscriptSearchService>) {
    assert!(matches!(
        service
            .request_indexer(IndexerRequest::ChatStates)
            .await
            .unwrap(),
        IndexerEvent::ChatStates { .. }
    ));
}

#[tokio::test]
async fn repeated_count_readback_failure_recovers_without_an_external_trigger() {
    let stage = Cell::new("search worker startup");
    LocalSet::new()
        .run_until(paused_status_test(&stage, async {
            let dir = directory();
            let (service, mut held) = held_count_service(dir.path());
            let (timers, mut armed) = mpsc::unbounded_channel();
            RETRY_TIMERS.with(|slot| slot.replace(Some(timers)));
            let (published, mut statuses) = mpsc::unbounded_channel();
            let _listener = service.on_status_changed(Rc::new(move |status| {
                published.send(status.clone()).unwrap();
            }));
            let resync = service.begin_resync(1).unwrap();
            resync.chat_settled().unwrap();
            resync.complete().unwrap();
            service.enable(&CancellationToken::new()).await.unwrap();
            stage.set("startup count request");
            let initial = held.recv().await.unwrap();
            let epoch = initial.identity.epoch;
            reply_counts(
                initial,
                Some(SearchStatusCounts {
                    indexed: 1,
                    ..empty_counts()
                }),
            );
            stage.set("initial Ready publication");
            let before = loop {
                let status = statuses.recv().await.unwrap();
                if status.phase == TranscriptSearchPhase::Ready {
                    break status;
                }
            };
            assert_eq!(before.chats.indexed, 1);

            service.note_durable();
            stage.set("first count retry request");
            for delay in [1, 5] {
                reply_counts(held.recv().await.unwrap(), None);
                stage.set("count retry deadline");
                let deadline = armed.recv().await.unwrap();
                assert_eq!(
                    deadline.duration_since(Instant::now()),
                    Duration::from_secs(delay)
                );
                assert_eq!(service.status(), before);
                advance_to(deadline - Duration::from_millis(10)).await;
                stage.set("indexer fence before count retry");
                fence_indexer(&service).await;
                assert!(matches!(
                    held.try_recv(),
                    Err(mpsc::error::TryRecvError::Empty)
                ));
                assert!(matches!(
                    statuses.try_recv(),
                    Err(mpsc::error::TryRecvError::Empty)
                ));
                advance_to(deadline + Duration::from_millis(1)).await;
                stage.set("count retry request");
            }
            let third = held.recv().await.unwrap();
            assert_eq!(third.identity.epoch, epoch);
            reply_counts(
                third,
                Some(SearchStatusCounts {
                    pending: 1,
                    backlog_rows: 8,
                    ..empty_counts()
                }),
            );
            stage.set("recovered status publication");
            let after = statuses.recv().await.unwrap();
            assert_eq!(
                (after.chats.indexed, after.chats.pending, after.backlog_rows),
                (0, 1, 8)
            );
            assert_eq!(service.status(), after);
            tokio::time::advance(Duration::from_secs(31)).await;
            stage.set("indexer fence after count recovery");
            fence_indexer(&service).await;
            assert!(matches!(
                statuses.try_recv(),
                Err(mpsc::error::TryRecvError::Empty)
            ));
            assert!(matches!(
                held.try_recv(),
                Err(mpsc::error::TryRecvError::Empty)
            ));

            service.note_durable();
            stage.set("count request after recovery");
            reply_counts(held.recv().await.unwrap(), None);
            stage.set("reset count retry deadline");
            let deadline = armed.recv().await.unwrap();
            assert_eq!(
                deadline.duration_since(Instant::now()),
                Duration::from_secs(1)
            );
            service.note_status();
            service.note_durable();
            assert_eq!(service.status(), after);
            advance_to(deadline - Duration::from_millis(10)).await;
            stage.set("indexer fence before shutdown");
            fence_indexer(&service).await;
            assert!(matches!(
                held.try_recv(),
                Err(mpsc::error::TryRecvError::Empty)
            ));
            stage.set("worker shutdown with a pending count retry");
            finish_retry_shutdown(&service, async { service.close().await.unwrap() }).await;
        }))
        .await;
}

async fn cancelled_lifecycle_drops_held_count_retry(disable: bool) {
    let stage = Cell::new("search worker startup");
    LocalSet::new()
        .run_until(paused_status_test(&stage, async {
            let dir = directory();
            let (service, mut held) = held_count_service(dir.path());
            let (timers, mut armed) = mpsc::unbounded_channel();
            RETRY_TIMERS.with(|slot| slot.replace(Some(timers)));
            let signal = CancellationToken::new();
            service.enable(&signal).await.unwrap();
            let delays: &[u64] = if disable { &[1, 5, 30, 30] } else { &[1] };
            for (index, &delay) in delays.iter().enumerate() {
                stage.set("count request before lifecycle cancellation");
                reply_counts(held.recv().await.unwrap(), None);
                stage.set("count retry deadline before lifecycle cancellation");
                let deadline = armed.recv().await.unwrap();
                assert_eq!(
                    deadline.duration_since(Instant::now()),
                    Duration::from_secs(delay)
                );
                if index + 1 < delays.len() {
                    advance_to(deadline + Duration::from_millis(1)).await;
                }
            }
            stage.set(if disable {
                "disable and delete with a pending count retry"
            } else {
                "close with a pending count retry"
            });
            finish_retry_shutdown(&service, async {
                if disable {
                    service.disable_and_delete(&signal).await.unwrap();
                } else {
                    service.close().await.unwrap();
                }
            })
            .await;
            tokio::time::advance(Duration::from_secs(31)).await;
            stage.set("retirement of the old indexer");
            assert!(held.recv().await.is_none());
            if disable {
                stage.set("close after disabling");
                service.close().await.unwrap();
            }
        }))
        .await;
}

#[tokio::test]
async fn disabling_cancels_a_pending_count_retry() {
    cancelled_lifecycle_drops_held_count_retry(true).await;
}

#[tokio::test]
async fn closing_cancels_a_pending_count_retry() {
    cancelled_lifecycle_drops_held_count_retry(false).await;
}

#[tokio::test]
async fn empty_resync_publishes_startup_phases_when_worker_replies_arrive_together() {
    LocalSet::new()
        .run_until(async {
            let dir = directory();
            let mut service = service(dir.path(), Rc::new(RecordingLogger::default()));
            let (sender, mut held) = mpsc::unbounded_channel();
            STARTUP_REPLIES.with(|slot| slot.replace(Some(sender)));
            Rc::get_mut(&mut service).unwrap().indexer = WorkerSlot::new(
                hold_startup_replies,
                IndexerRequest::Open,
                || IndexerRequest::Close,
                |event| matches!(event, IndexerEvent::Opened { .. }),
                |event| matches!(event, IndexerEvent::Closed),
            );
            let records = Rc::new(RefCell::new(Vec::new()));
            let listener = records.clone();
            let _listen = service.on_status_changed(Rc::new(move |status| {
                listener.borrow_mut().push(status.clone());
            }));
            service.enable(&CancellationToken::new()).await.unwrap();
            let resync = spawn_started({
                let service = service.clone();
                async move {
                    assert!(service.chat_states().await.unwrap().is_empty());
                    service.begin_resync(0).unwrap().complete().unwrap();
                }
            });

            let counts = held.recv().await.unwrap();
            assert!(matches!(counts.request, IndexerRequest::StatusSnapshot));
            let chats = held.recv().await.unwrap();
            assert!(matches!(chats.request, IndexerRequest::ChatStates));
            counts
                .reply
                .send
                .try_send((
                    counts.identity,
                    Ok(IndexerEvent::Status {
                        counts: empty_counts(),
                    }),
                ))
                .unwrap();
            chats
                .reply
                .send
                .try_send((
                    chats.identity,
                    Ok(IndexerEvent::ChatStates { states: vec![] }),
                ))
                .unwrap();
            resync.await.unwrap();
            eventually(|| service.status().phase == TranscriptSearchPhase::Ready).await;
            let records = records.take();
            assert_eq!(
                records
                    .iter()
                    .map(|status| status.phase)
                    .collect::<Vec<_>>(),
                [
                    TranscriptSearchPhase::Opening,
                    TranscriptSearchPhase::Degraded,
                    TranscriptSearchPhase::Rebuilding,
                    TranscriptSearchPhase::Ready,
                ],
            );
            assert!(records.iter().all(|status| status.chats.total == 0));
            assert_eq!(
                records[2].resync,
                Some(TranscriptSearchResync {
                    completed_chats: 0,
                    total_chats: 0,
                })
            );
            service.close().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn a_failed_count_readback_never_publishes_ready_before_retry() {
    LocalSet::new()
        .run_until(async {
            let dir = directory();
            let (service, mut held) = held_count_service(dir.path());
            let records = Rc::new(RefCell::new(Vec::new()));
            let listener = records.clone();
            let _listen = service.on_status_changed(Rc::new(move |status| {
                listener.borrow_mut().push(status.phase)
            }));
            let signal = CancellationToken::new();
            service.enable(&signal).await.unwrap();
            service.begin_resync(0).unwrap().complete().unwrap();
            let first = timeout(Duration::from_secs(10), held.recv())
                .await
                .expect("startup did not request counts")
                .unwrap();
            assert!(matches!(first.request, IndexerRequest::StatusSnapshot));
            first
                .reply
                .send
                .try_send((
                    first.identity,
                    Err(WorkerFailure::new("INDEXER_INTERNAL", true).into()),
                ))
                .unwrap();
            let retry = timeout(Duration::from_secs(10), held.recv())
                .await
                .expect("retry did not request counts")
                .expect("retry fixture closed before delivering the request");
            assert!(matches!(retry.request, IndexerRequest::StatusSnapshot));
            assert!(!records.borrow().contains(&TranscriptSearchPhase::Ready));
            assert!(service.state.borrow().status.counts_dirty);
            retry
                .reply
                .send
                .try_send((
                    retry.identity,
                    Ok(IndexerEvent::Status {
                        counts: empty_counts(),
                    }),
                ))
                .unwrap();
            eventually(|| service.status().phase == TranscriptSearchPhase::Ready).await;
            assert!(!service.state.borrow().status.counts_dirty);
            service.close().await.unwrap();
        })
        .await;
}

#[derive(Default)]
struct RefreshFailureProbe(Cell<Option<Box<dyn FnOnce()>>>);

impl AgentLogger for RefreshFailureProbe {
    fn debug(&self, _: &str, _: Option<&IndexMap<String, Opaque>>) {}
    fn info(&self, _: &str, _: Option<&IndexMap<String, Opaque>>) {}
    fn warn(&self, _: &str, _: Option<&IndexMap<String, Opaque>>) {}
    fn error(&self, message: &str, _: Option<&IndexMap<String, Opaque>>) {
        if message == "Transcript search status refresh failed."
            && let Some(observe) = self.0.take()
        {
            observe();
        }
    }
}

#[tokio::test]
async fn a_panicked_status_refresh_releases_active_and_retries_with_the_latest_note() {
    use garcon_base::panic_containment::test_fault;

    LocalSet::new()
        .run_until(async {
            let dir = directory();
            let probe = Rc::new(RefreshFailureProbe::default());
            let service = service(dir.path(), probe.clone());
            let totals = Rc::new(RefCell::new(Vec::new()));
            let listener = totals.clone();
            let _listen = service.on_status_changed(Rc::new(move |status| {
                listener.borrow_mut().push(status.chats.total);
            }));
            service.enable(&CancellationToken::new()).await.unwrap();
            service.begin_resync(0).unwrap().complete().unwrap();
            eventually(|| service.status().phase == TranscriptSearchPhase::Ready).await;
            eventually(|| !service.state.borrow().status.active).await;
            let (failed, failure) = oneshot::channel();
            let weak_service = Rc::downgrade(&service);
            probe.0.set(Some(Box::new(move || {
                let service = weak_service.upgrade().unwrap();
                let state = {
                    let status = &service.state.borrow().status;
                    (status.active, status.counts_dirty, status.retry.is_some())
                };
                let next_note = service.set_catalog_chat_total(3);
                let _ = failed.send((state, next_note));
            })));
            {
                let _fault = test_fault::arm_once("search.status_refresh");
                service.note_durable();
                let (state, next_note) = timeout(Duration::from_secs(10), failure)
                    .await
                    .expect("status refresh failure was not reported")
                    .unwrap();
                assert_eq!(state, (false, true, true));
                next_note.unwrap();
            }
            eventually(|| totals.borrow().last() == Some(&3)).await;
            assert!(!service.state.borrow().status.counts_dirty);
            service.close().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn a_panicking_status_listener_does_not_starve_later_listeners() {
    LocalSet::new()
        .run_until(async {
            let dir = directory();
            let service = service(dir.path(), Rc::new(RecordingLogger::default()));
            let _failing =
                service.on_status_changed(Rc::new(|_| panic!("Synthetic status listener panic")));
            let phases = Rc::new(RefCell::new(Vec::new()));
            let listener = phases.clone();
            let _listen = service.on_status_changed(Rc::new(move |status| {
                listener.borrow_mut().push(status.phase);
            }));
            service.enable(&CancellationToken::new()).await.unwrap();
            service.begin_resync(0).unwrap().complete().unwrap();
            eventually(|| phases.borrow().last() == Some(&TranscriptSearchPhase::Ready)).await;
            assert_eq!(phases.borrow()[0], TranscriptSearchPhase::Opening);
            assert!(!service.state.borrow().status.active);
            service.close().await.unwrap();
        })
        .await;
}

fn unanswered_snapshots(epoch: u64) -> io::Result<IndexerWorker> {
    SearchWorker::spawn(
        "test-unanswered-snapshots",
        epoch,
        "WORKER_TIMEOUT",
        move |mut rx, _| {
            let mut unanswered = Vec::new();
            while let Some(command) = rx.blocking_recv() {
                let close = matches!(command.request, IndexerRequest::Close);
                let result = match command.request {
                    IndexerRequest::Open(ref path) => {
                        let opened = open_search_database(path).unwrap();
                        close_search_database(opened.db).unwrap();
                        IndexerEvent::Opened {
                            recreated: opened.recreated,
                        }
                    }
                    IndexerRequest::StatusSnapshot => {
                        unanswered.push(command);
                        continue;
                    }
                    IndexerRequest::Close => IndexerEvent::Closed,
                    _ => panic!("unexpected request to unanswered snapshot fixture"),
                };
                let _ = command
                    .reply
                    .send
                    .blocking_send((command.identity, Ok(result)));
                if close {
                    break;
                }
            }
        },
    )
}

#[tokio::test]
async fn a_dropped_status_refresh_releases_active() {
    let dir = directory();
    let mut service = service(dir.path(), Rc::new(RecordingLogger::default()));
    Rc::get_mut(&mut service).unwrap().indexer = WorkerSlot::new(
        unanswered_snapshots,
        IndexerRequest::Open,
        || IndexerRequest::Close,
        |event| matches!(event, IndexerEvent::Opened { .. }),
        |event| matches!(event, IndexerEvent::Closed),
    );
    let first = LocalSet::new();
    first
        .run_until(async {
            service.enable(&CancellationToken::new()).await.unwrap();
            service.note_durable();
            assert!(service.state.borrow().status.active);
        })
        .await;
    drop(first);
    assert!(!service.state.borrow().status.active);
    LocalSet::new().run_until(service.close()).await.unwrap();
}

const CORRUPT_CHAT: &str = "0000000000000001";

fn refuse_removal(_: &std::path::Path) -> io::Result<()> {
    Err(io::ErrorKind::PermissionDenied.into())
}

fn marker_frames(body: &str) -> Vec<TranscriptSearchSyncFrame> {
    vec![TranscriptSearchSyncFrame {
        rows: vec![row(1, body)],
        advance_to: 1,
    }]
}

async fn ready_corrupt_service(
    dir: &tempfile::TempDir,
    logs: Rc<RecordingLogger>,
) -> Rc<TranscriptSearchService> {
    let mut service = service(dir.path(), logs);
    Rc::get_mut(&mut service).unwrap().index_removal = refuse_removal;
    service.enable(&CancellationToken::new()).await.unwrap();
    service
        .sync_chat(sync_request(
            CORRUPT_CHAT,
            1,
            marker_frames("Synthetic #731."),
        ))
        .await
        .unwrap();
    let scope = service.begin_resync(1).unwrap();
    scope.chat_settled().unwrap();
    scope.complete().unwrap();
    eventually(|| service.status().phase == TranscriptSearchPhase::Ready).await;
    rusqlite::Connection::open(&service.db_path)
        .unwrap()
        .execute("UPDATE search_chunks SET body_zstd = X'00'", [])
        .unwrap();
    service
}

async fn assert_degraded_across_failed_recreations(
    service: &Rc<TranscriptSearchService>,
    logs: &RecordingLogger,
) {
    eventually(|| {
        logs.codes()
            .iter()
            .any(|code| code == "SEARCH_INDEX_RECREATE_FAILED")
    })
    .await;
    for _ in 0..6 {
        let status = service.status();
        assert_eq!(status.phase, TranscriptSearchPhase::Degraded);
        assert_eq!(status.queued_jobs, 0);
        assert_eq!(status.active_chat, None);
        assert!(service.indexer.current_worker().is_none());
        sleep(Duration::from_millis(250)).await;
    }
}

#[tokio::test]
async fn a_corrupt_query_during_a_count_retry_publishes_degraded_across_failed_recreations() {
    LocalSet::new()
        .run_until(async {
            let dir = directory();
            let logs = Rc::new(RecordingLogger::default());
            let service = ready_corrupt_service(&dir, logs.clone()).await;
            service.state.borrow_mut().status.counts_dirty = true;
            service.schedule_retry();
            assert!(service.state.borrow().status.retry.is_some());
            let error = service
                .search(search_request(CORRUPT_CHAT, 1, &CancellationToken::new()))
                .await
                .unwrap_err();
            assert_eq!(error.to_string(), crate::schema::SEARCH_INDEX_CORRUPT);
            assert_degraded_across_failed_recreations(&service, &logs).await;
            service.close().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn a_corrupt_view_replacement_publishes_degraded_without_its_job_across_failed_recreations() {
    LocalSet::new()
        .run_until(async {
            let dir = directory();
            let logs = Rc::new(RecordingLogger::default());
            let service = ready_corrupt_service(&dir, logs.clone()).await;
            let mut replacement =
                sync_request(CORRUPT_CHAT, 1, marker_frames("Synthetic replacement."));
            replacement.transcript_view_id = "synthetic-replacement-view".into();
            let error = service.sync_chat(replacement).await.unwrap_err();
            assert_eq!(error.to_string(), crate::schema::SEARCH_INDEX_CORRUPT);
            assert_degraded_across_failed_recreations(&service, &logs).await;
            service.close().await.unwrap();
        })
        .await;
}
