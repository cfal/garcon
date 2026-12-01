use std::{cell::RefCell, io};

use garcon_base::event_loop::spawn_started;
use tokio::{sync::mpsc, task::LocalSet};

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

fn flaky_counts(epoch: u64) -> io::Result<IndexerWorker> {
    SearchWorker::spawn("test-counts", epoch, "WORKER_TIMEOUT", move |mut rx, _| {
        let mut db = None;
        let mut bad_snapshot = true;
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
                IndexerRequest::StatusSnapshot if std::mem::replace(&mut bad_snapshot, false) => {
                    Err(WorkerFailure::new("INDEXER_INTERNAL", true).into())
                }
                IndexerRequest::StatusSnapshot => Ok(IndexerEvent::Status {
                    counts: empty_counts(),
                }),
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
            let mut service = service(dir.path(), Rc::new(Logs::default()));
            Rc::get_mut(&mut service).unwrap().indexer = WorkerSlot::new(
                flaky_counts,
                IndexerRequest::Open,
                || IndexerRequest::Close,
                |event| matches!(event, IndexerEvent::Opened { .. }),
                |event| matches!(event, IndexerEvent::Closed),
            );
            let records = Rc::new(RefCell::new(Vec::new()));
            let listener = records.clone();
            let _listen = service.on_status_changed(Rc::new(move |status| {
                listener.borrow_mut().push(status.phase)
            }));
            let signal = CancellationToken::new();
            service.enable(&signal).await.unwrap();
            service.begin_resync(0).unwrap().complete().unwrap();
            eventually(|| service.status.borrow().retry_armed).await;
            assert!(!records.borrow().contains(&TranscriptSearchPhase::Ready));
            assert!(service.status.borrow().counts_dirty);
            eventually(|| service.status().phase == TranscriptSearchPhase::Ready).await;
            assert!(!service.status.borrow().counts_dirty);
            service.close().await;
        })
        .await;
}

#[tokio::test]
async fn a_panicked_status_refresh_lets_the_next_note_publish_counts() {
    use garcon_base::panic_containment::test_fault;

    LocalSet::new()
        .run_until(async {
            let dir = directory();
            let service = service(dir.path(), Rc::new(Logs::default()));
            let totals = Rc::new(RefCell::new(Vec::new()));
            let listener = totals.clone();
            let _listen = service.on_status_changed(Rc::new(move |status| {
                listener.borrow_mut().push(status.chats.total);
            }));
            service.enable(&CancellationToken::new()).await.unwrap();
            service.begin_resync(0).unwrap().complete().unwrap();
            eventually(|| service.status().phase == TranscriptSearchPhase::Ready).await;
            eventually(|| !service.status.borrow().active).await;
            {
                let _fault = test_fault::arm_once("search.status_refresh");
                service.note_durable();
                eventually(|| !service.status.borrow().active).await;
            }
            // Only the planted panic leaves the counts dirty with a retry armed.
            assert!(service.status.borrow().counts_dirty);
            assert!(service.status.borrow().retry_armed);
            service.set_catalog_chat_total(3).unwrap();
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
