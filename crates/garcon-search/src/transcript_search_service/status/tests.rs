use std::{
    cell::{Cell, RefCell},
    future::Future,
    io,
};

use garcon_base::event_loop::spawn_started;
use garcon_interface::host::AgentLogger;
use garcon_js::json::Opaque;
use indexmap::IndexMap;
use tokio::{
    sync::{mpsc, oneshot},
    task::LocalSet,
    time::timeout,
};

use crate::{
    indexer::IndexerWorker,
    schema::{close_search_database, open_search_database},
    transcript_search_service::tests::{Logs, directory, eventually, service},
    worker_protocol::WorkerFailure,
    worker_supervisor::{Command, SearchWorker, WorkerSlot},
};

use super::*;

type IndexerCommand = Command<IndexerRequest, IndexerEvent>;

thread_local! {
    static STARTUP_REPLIES: RefCell<Option<mpsc::UnboundedSender<IndexerCommand>>> =
        const { RefCell::new(None) };
    static RETRY_REPLIES: RefCell<Option<mpsc::UnboundedSender<IndexerCommand>>> =
        const { RefCell::new(None) };
    static RETRY_TIMERS: RefCell<Option<mpsc::UnboundedSender<Instant>>> =
        const { RefCell::new(None) };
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
    let mut service = service(path, Rc::new(Logs::default()));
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

async fn with_paused_retry_time(test: impl Future<Output = ()>) {
    let (started, ready) = oneshot::channel();
    let (expired, watchdog) = oneshot::channel();
    let (release, frozen) = std::sync::mpsc::channel::<()>();
    // The indexer is on a real thread; keep Tokio from advancing while it replies.
    let guard = tokio::task::spawn_blocking(move || {
        let _ = started.send(());
        if let Err(std::sync::mpsc::RecvTimeoutError::Timeout) =
            frozen.recv_timeout(Duration::from_secs(20))
        {
            let _ = expired.send(());
        }
    });
    ready.await.unwrap();
    tokio::time::pause();
    tokio::select! {
        () = test => {},
        _ = watchdog => panic!("expected count retry or recovery publication did not arrive"),
    }
    drop(release);
    guard.await.unwrap();
    tokio::time::resume();
}

async fn finish_retry_shutdown(
    service: &TranscriptSearchService,
    shutdown: impl Future<Output = ()>,
) {
    let retry = service
        .status
        .borrow()
        .retry
        .clone()
        .expect("shutdown must start with an armed count retry");
    tokio::join!(shutdown, async {
        retry.cancelled().await;
        // Worker joining may sleep briefly after exit notification.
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
    LocalSet::new()
        .run_until(with_paused_retry_time(async {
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
            let initial = held.recv().await.unwrap();
            let epoch = initial.identity.epoch;
            reply_counts(
                initial,
                Some(SearchStatusCounts {
                    indexed: 1,
                    ..empty_counts()
                }),
            );
            let before = loop {
                let status = statuses.recv().await.unwrap();
                if status.phase == TranscriptSearchPhase::Ready {
                    break status;
                }
            };
            assert_eq!(before.chats.indexed, 1);

            service.note_durable();
            for delay in [1, 5] {
                reply_counts(held.recv().await.unwrap(), None);
                let deadline = armed.recv().await.unwrap();
                assert_eq!(
                    deadline.duration_since(Instant::now()),
                    Duration::from_secs(delay)
                );
                assert_eq!(service.status(), before);
                advance_to(deadline - Duration::from_millis(10)).await;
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
            let after = statuses.recv().await.unwrap();
            assert_eq!(
                (after.chats.indexed, after.chats.pending, after.backlog_rows),
                (0, 1, 8)
            );
            assert_eq!(service.status(), after);
            tokio::time::advance(Duration::from_secs(31)).await;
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
            reply_counts(held.recv().await.unwrap(), None);
            let deadline = armed.recv().await.unwrap();
            assert_eq!(
                deadline.duration_since(Instant::now()),
                Duration::from_secs(1)
            );
            service.note_status();
            service.note_durable();
            assert_eq!(service.status(), after);
            advance_to(deadline - Duration::from_millis(10)).await;
            fence_indexer(&service).await;
            assert!(matches!(
                held.try_recv(),
                Err(mpsc::error::TryRecvError::Empty)
            ));
            finish_retry_shutdown(&service, service.close()).await;
        }))
        .await;
}

async fn cancelled_lifecycle_drops_held_count_retry(disable: bool) {
    LocalSet::new()
        .run_until(with_paused_retry_time(async {
            let dir = directory();
            let (service, mut held) = held_count_service(dir.path());
            let (timers, mut armed) = mpsc::unbounded_channel();
            RETRY_TIMERS.with(|slot| slot.replace(Some(timers)));
            let signal = CancellationToken::new();
            service.enable(&signal).await.unwrap();
            let delays: &[u64] = if disable { &[1, 5, 30, 30] } else { &[1] };
            for (index, &delay) in delays.iter().enumerate() {
                reply_counts(held.recv().await.unwrap(), None);
                let deadline = armed.recv().await.unwrap();
                assert_eq!(
                    deadline.duration_since(Instant::now()),
                    Duration::from_secs(delay)
                );
                if index + 1 < delays.len() {
                    advance_to(deadline + Duration::from_millis(1)).await;
                }
            }
            finish_retry_shutdown(&service, async {
                if disable {
                    service.disable_and_delete(&signal).await.unwrap();
                } else {
                    service.close().await;
                }
            })
            .await;
            tokio::time::advance(Duration::from_secs(31)).await;
            assert!(held.recv().await.is_none());
            if disable {
                service.close().await;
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
            let mut service = service(dir.path(), Rc::new(Logs::default()));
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
            // Start the resync request before the local queue gets another poll.
            let resync = spawn_started({
                let service = service.clone();
                async move {
                    assert!(service.chat_states().await.unwrap().is_empty());
                    service.begin_resync(0).unwrap().complete().unwrap();
                }
            });

            // Both requests are waiting before the controller can poll either reply.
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
            service.close().await;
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
            // Failing the first snapshot after resync leaves the timer as the only refresh trigger.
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
            assert!(service.status.borrow().counts_dirty);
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
            assert!(!service.status.borrow().counts_dirty);
            service.close().await;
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
            eventually(|| !service.status.borrow().active).await;
            let (failed, failure) = oneshot::channel();
            let weak_service = Rc::downgrade(&service);
            probe.0.set(Some(Box::new(move || {
                let service = weak_service.upgrade().unwrap();
                let state = {
                    let status = service.status.borrow();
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
                // Observe the failed refresh and issue the next note before the timer can run.
                assert_eq!(state, (false, true, true));
                next_note.unwrap();
            }
            eventually(|| totals.borrow().last() == Some(&3)).await;
            assert!(!service.status.borrow().counts_dirty);
            service.close().await;
        })
        .await;
}

#[tokio::test]
async fn a_panicking_status_listener_does_not_starve_later_listeners() {
    LocalSet::new()
        .run_until(async {
            let dir = directory();
            let service = service(dir.path(), Rc::new(Logs::default()));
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
            assert!(!service.status.borrow().active);
            service.close().await;
        })
        .await;
}

/// Keeps every status snapshot request pending, so a refresh stays in flight.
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
    let mut service = service(dir.path(), Rc::new(Logs::default()));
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
            assert!(service.status.borrow().active);
        })
        .await;
    drop(first);
    assert!(!service.status.borrow().active);
    LocalSet::new().run_until(service.close()).await;
}
