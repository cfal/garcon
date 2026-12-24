use std::rc::Rc;

use crate::native_store::{
    NativeLog, ShellNativeStore,
    database::{CloseBoundary, testing::observe_close},
};
use crate::tests::support;
use futures::TryStreamExt;
use garcon_contract::{
    chat_message_coercion::{ChatContentMode, ChatMessageMetadata},
    chat_types::{ChatMessage, UserMessage},
    command_output::CommandOutcomeKind,
    input_format::InputFormat,
};
use garcon_interface::errors::{AgentIntegrationError, AgentIntegrationErrorCode};
use garcon_interface::resources::ExecutorResult;
use garcon_js::ManualClock;
use garcon_test_doubles::conformance_host;
use tokio_util::sync::CancellationToken;

impl NativeLog {
    pub(crate) async fn execute_batch(&self, sql: &str) -> ExecutorResult<()> {
        let sql = sql.to_owned();
        self.db.query(move |db| db.execute_batch(&sql)).await
    }

    async fn synchronous(&self) -> ExecutorResult<i64> {
        self.db
            .query(|db| db.query_row("PRAGMA synchronous", [], |row| row.get(0)))
            .await
    }
}

const SESSION_ID: &str = "00000000-0000-4000-8000-000000000001";
const CHAT_ID: &str = "synthetic-owner";

#[tokio::test]
async fn reads_header_columns_by_name_and_reports_invalid_header_types() {
    tokio::task::LocalSet::new()
        .run_until(async {
    let root = tempfile::tempdir().unwrap();
    let host = conformance_host("shell", root.path()).unwrap();
    let store = ShellNativeStore::new(host.agent_id, host.storage, Rc::new(ManualClock::new(0)));
    let path = store.path(SESSION_ID).await.unwrap();
    {
        let db = rusqlite::Connection::open(&path).unwrap();
        db.execute_batch("CREATE TABLE session (chat_id TEXT, id TEXT, version); CREATE TABLE records (seq INTEGER); INSERT INTO records VALUES (1)")
            .unwrap();
        db.execute(
            "INSERT INTO session VALUES (?, ?, '1')",
            [CHAT_ID, SESSION_ID],
        )
        .unwrap();
    }
    let error = store
        .load(SESSION_ID, CHAT_ID)
        .await
        .err()
        .expect("text version must fail");
    let error = error.downcast_ref::<AgentIntegrationError>().unwrap();
    assert_eq!(
        error.code,
        AgentIntegrationErrorCode::TRANSCRIPT_UNAVAILABLE
    );
    assert_eq!(
        error.to_string(),
        "The selected shell history is missing or invalid."
    );

    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute("UPDATE session SET version = 1", []).unwrap();
    drop(db);
    assert!(store.load(SESSION_ID, CHAT_ID).await.is_ok());

    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute("DROP TABLE session", []).unwrap();
    drop(db);
    let error = store
        .load(SESSION_ID, CHAT_ID)
        .await
        .err()
        .expect("missing table must fail");
    assert!(error.is::<rusqlite::Error>());
    assert!(error.to_string().contains("no such table: session"));
        })
        .await;
}

#[cfg(unix)]
#[tokio::test]
async fn sweeps_abandoned_command_workspaces_at_startup_without_removing_sessions_or_symlink_targets()
 {
    tokio::task::LocalSet::new()
        .run_until(async {
            use std::{os::unix::fs::symlink, path::Path};
            use tokio::fs;

            let root = tempfile::tempdir().unwrap();
            let host = conformance_host("shell", root.path()).unwrap();
            let store =
                ShellNativeStore::new(host.agent_id, host.storage, Rc::new(ManualClock::new(0)));
            drop(store.create(SESSION_ID, CHAT_ID).await.unwrap());
            let directory = Path::new(store.directory().await.unwrap());
            let abandoned = directory.join("command-stale");
            fs::create_dir(&abandoned).await.unwrap();
            fs::write(abandoned.join("source"), "Synthetic private command")
                .await
                .unwrap();
            let retained = root.path().join("retained");
            fs::write(&retained, "Synthetic unrelated data")
                .await
                .unwrap();
            symlink(root.path(), directory.join("command-linked")).unwrap();

            store.initialize().await.unwrap();

            let mut entries = fs::read_dir(directory).await.unwrap();
            assert_eq!(
                entries.next_entry().await.unwrap().unwrap().file_name(),
                format!("{SESSION_ID}.sqlite").as_str()
            );
            assert!(entries.next_entry().await.unwrap().is_none());
            assert_eq!(
                fs::read_to_string(retained).await.unwrap(),
                "Synthetic unrelated data"
            );
        })
        .await;
}

fn literal_input(timestamp: &str, content: &str, format: InputFormat) -> ChatMessage {
    let mut metadata = ChatMessageMetadata::default();
    metadata.content_mode = Some(ChatContentMode::Literal);
    metadata.content_format = Some(format);
    ChatMessage::User(UserMessage {
        timestamp: timestamp.to_owned(),
        content: content.to_owned(),
        images: None,
        metadata: Some(metadata),
        presentation: None,
    })
}

#[tokio::test]
async fn close_observers_follow_their_own_store_on_the_same_loop() {
    tokio::task::LocalSet::new()
        .run_until(async {
            use std::{
                sync::{Arc, Mutex},
                thread,
            };

            let events = Arc::new(Mutex::new(Vec::new()));
            let [(_root_a, a, _a), (_root_b, b, _b)] = [0, 1].map(|id| {
                let root = tempfile::tempdir().unwrap();
                let host = conformance_host("shell", root.path()).unwrap();
                let store = support::store(&host);
                let events = events.clone();
                let observed = observe_close(
                    &store,
                    SESSION_ID,
                    Arc::new(move |boundary| {
                        events
                            .lock()
                            .unwrap()
                            .push((id, boundary, thread::current().id()));
                    }),
                );
                (root, store, observed)
            });
            let first = a.create(SESSION_ID, CHAT_ID).await.unwrap();
            let second = b.create(SESSION_ID, CHAT_ID).await.unwrap();
            assert!(events.lock().unwrap().is_empty());
            for (id, log) in [(1, second), (0, first)] {
                let worker = log.db.query(|_| Ok(thread::current().id())).await.unwrap();
                assert_ne!(worker, thread::current().id());
                log.close().await.unwrap();
                let observed = std::mem::take(&mut *events.lock().unwrap());
                assert_eq!(
                    observed,
                    [
                        (id, CloseBoundary::Before, worker),
                        (id, CloseBoundary::After, worker)
                    ],
                    "close observer crossed store boundaries"
                );
            }
        })
        .await;
}

#[tokio::test]
async fn cancelling_after_open_is_isolated_from_a_peer_sync_failure() {
    tokio::task::LocalSet::new()
        .run_until(tokio::time::timeout(
            std::time::Duration::from_secs(10),
            async {
                use super::testing::on_open_async;
                use std::sync::{
                    Arc,
                    atomic::{AtomicBool, Ordering},
                };
                let [
                    (_root_a, a, _session_a, closed_a),
                    (_root_b, b, _session_b, closed_b),
                ] = [(); 2].map(|_| {
                    let root = tempfile::tempdir().unwrap();
                    let store = observed_store(&conformance_host("shell", root.path()).unwrap());
                    let closed = Arc::new(AtomicBool::new(false));
                    let done = closed.clone();
                    let session = observe_close(
                        &store,
                        SESSION_ID,
                        Arc::new(move |boundary| {
                            if boundary == CloseBoundary::After {
                                done.store(true, Ordering::Release);
                            }
                        }),
                    );
                    (root, store, session, closed)
                });
                let path = b.path(SESSION_ID).await.unwrap();
                let opened = CancellationToken::new();
                let signal = opened.clone();
                let _opening = a.io.observe(
                    Some(on_open_async(move |_| {
                        signal.cancel();
                        Box::pin(std::future::pending())
                    })),
                    None,
                );
                let failed = closed_b.clone();
                let _failing = b.io.observe(
                    None,
                    Some(Rc::new(move |_| {
                        if failed.load(Ordering::Acquire) {
                            Ok(())
                        } else {
                            Err("peer sync failed".into())
                        }
                    })),
                );
                let mut create = Box::pin(a.create(SESSION_ID, CHAT_ID));
                tokio::select! {
                    _ = opened.cancelled() => {},
                    _ = &mut create => panic!("create finished before cancellation"),
                }
                let error = b.create(SESSION_ID, CHAT_ID).await.err().unwrap();
                assert_eq!(error.to_string(), "peer sync failed");
                assert!(closed_b.load(Ordering::Acquire));
                assert!(!std::path::Path::new(&path).exists());
                assert!(!closed_a.load(Ordering::Acquire));
                drop(create);
                a.remove(SESSION_ID).await.unwrap();
                assert!(closed_a.load(Ordering::Acquire));
            },
        ))
        .await
        .expect("store operations did not settle");
}

async fn peer_closes_on_its_own_worker() -> bool {
    use std::{sync::Arc, thread};

    let root = tempfile::tempdir().unwrap();
    let host = conformance_host("shell", root.path()).unwrap();
    let store = support::store(&host);
    let (send, events) = std::sync::mpsc::channel();
    let _observed = observe_close(
        &store,
        SESSION_ID,
        Arc::new(move |boundary| {
            let _ = send.send((boundary, thread::current().id()));
        }),
    );
    let log = store.create(SESSION_ID, CHAT_ID).await.unwrap();
    let worker = log.db.query(|_| Ok(thread::current().id())).await.unwrap();
    assert_ne!(worker, thread::current().id());
    tokio::time::timeout(std::time::Duration::from_secs(5), log.close())
        .await
        .expect("peer close blocked behind another store")
        .unwrap();
    events.try_iter().collect::<Vec<_>>()
        == [
            (CloseBoundary::Before, worker),
            (CloseBoundary::After, worker),
        ]
}

#[tokio::test]
async fn dropped_history_waits_for_worker_close_before_removal() {
    tokio::task::LocalSet::new()
        .run_until(async {
            use std::{
                sync::{Arc, Mutex},
                thread,
                time::Duration,
            };

            use futures::poll;
            use tokio::sync::oneshot;

            let root = tempfile::tempdir().unwrap();
            let host = conformance_host("shell", root.path()).unwrap();
            let store =
                ShellNativeStore::new(host.agent_id, host.storage, Rc::new(ManualClock::new(0)));
            let log = store.create(SESSION_ID, CHAT_ID).await.unwrap();
            let loop_thread = thread::current().id();
            let writer_thread = log.db.query(|_| Ok(thread::current().id())).await.unwrap();
            assert_ne!(writer_thread, loop_thread);
            log.append(
                "synthetic-command",
                &literal_input("1970-01-01T00:00:00.000Z", "true", InputFormat::Plain),
                None,
            )
            .await
            .unwrap();
            log.reconcile().await.unwrap();
            log.close().await.unwrap();

            let (entered, closing) = oneshot::channel();
            let (release, held) = std::sync::mpsc::channel();
            let hold = Mutex::new(Some((entered, held)));
            let (closed, mut settled) = oneshot::channel();
            let closed = Mutex::new(Some(closed));
            let _observed = observe_close(
                &store,
                SESSION_ID,
                Arc::new(move |boundary| match boundary {
                    CloseBoundary::Before => {
                        let (entered, held) = hold.lock().unwrap().take().unwrap();
                        entered.send(thread::current().id()).unwrap();
                        held.recv().unwrap();
                    }
                    CloseBoundary::After => {
                        closed.lock().unwrap().take().unwrap().send(()).unwrap()
                    }
                }),
            );
            let log = store.load(SESSION_ID, CHAT_ID).await.unwrap();
            let reader_thread = log.db.query(|_| Ok(thread::current().id())).await.unwrap();
            assert_ne!(reader_thread, loop_thread);
            let mut history = log.messages(CancellationToken::new());
            assert_eq!(history.try_next().await.unwrap().unwrap().len(), 2);
            drop(history);
            assert_eq!(closing.await.unwrap(), reader_thread);

            let path = store.path(SESSION_ID).await.unwrap();
            let removal = store.remove(SESSION_ID);
            tokio::pin!(removal);
            assert!(poll!(&mut removal).is_pending());
            assert!(
                tokio::time::timeout(Duration::from_millis(20), &mut removal)
                    .await
                    .is_err()
            );
            assert!(std::path::Path::new(&path).exists());
            let independent = peer_closes_on_its_own_worker().await;
            assert!(poll!(&mut removal).is_pending());
            release.send(()).unwrap();
            removal.await.unwrap();
            assert!(independent, "peer close lost its store observer");
            assert_eq!(
                settled.try_recv(),
                Ok(()),
                "detached close lost its store observer"
            );
            assert!(!std::path::Path::new(&path).exists());
        })
        .await;
}

#[tokio::test]
async fn a_panicking_query_fences_the_log_and_still_closes_it_on_the_worker_thread() {
    tokio::task::LocalSet::new()
        .run_until(async {
            use std::{
                sync::{Arc, Mutex},
                thread,
            };

            use tokio::sync::oneshot;

            let root = tempfile::tempdir().unwrap();
            let host = conformance_host("shell", root.path()).unwrap();
            let store =
                ShellNativeStore::new(host.agent_id, host.storage, Rc::new(ManualClock::new(0)));
            let (closed, closing) = oneshot::channel();
            let closed = Mutex::new(Some(closed));
            let _observed = observe_close(
                &store,
                SESSION_ID,
                Arc::new(move |boundary| {
                    if matches!(boundary, CloseBoundary::After) {
                        let closed = closed.lock().unwrap().take().unwrap();
                        closed.send(thread::current().id()).unwrap();
                    }
                }),
            );
            let log = store.create(SESSION_ID, CHAT_ID).await.unwrap();

            assert!(
                peer_closes_on_its_own_worker().await,
                "peer close lost its store observer"
            );
            let panicked = log
                .db
                .query::<()>(|_| panic!("synthetic shell query panic"))
                .await;
            assert!(panicked.is_err());
            let closed_on = tokio::time::timeout(std::time::Duration::from_secs(10), closing)
                .await
                .expect("the worker closes the connection after a panicking query")
                .expect("panicking worker lost its store observer");
            assert_ne!(closed_on, thread::current().id());
            assert!(log.db.query(|_| Ok(())).await.is_err());
            log.close().await.unwrap();

            let path = store.path(SESSION_ID).await.unwrap();
            store.remove(SESSION_ID).await.unwrap();
            assert!(!std::path::Path::new(&path).exists());
        })
        .await;
}

#[tokio::test]
async fn cancelling_close_inside_sqlite_returns_at_once_and_keeps_the_session_until_closed() {
    tokio::task::LocalSet::new()
        .run_until(async {
            use std::{
                sync::{
                    Arc, Mutex,
                    atomic::{AtomicBool, Ordering},
                },
                time::Duration,
            };

            use futures::poll;
            use tokio::sync::oneshot;

            let root = tempfile::tempdir().unwrap();
            let host = conformance_host("shell", root.path()).unwrap();
            let store =
                ShellNativeStore::new(host.agent_id, host.storage, Rc::new(ManualClock::new(0)));
            let (entered, entering) = oneshot::channel();
            let entered = Mutex::new(Some(entered));
            let (release, released) = std::sync::mpsc::channel::<()>();
            let released = Mutex::new(released);
            let closed = Arc::new(AtomicBool::new(false));
            let released_by_test = Arc::new(AtomicBool::new(false));
            let _observed = observe_close(
                &store,
                SESSION_ID,
                Arc::new({
                    let released_by_test = released_by_test.clone();
                    let closed = closed.clone();
                    move |boundary| {
                        if matches!(boundary, CloseBoundary::Before) {
                            if let Some(entered) = entered.lock().unwrap().take() {
                                entered.send(()).unwrap();
                            }
                            let release = released
                                .lock()
                                .unwrap()
                                .recv_timeout(Duration::from_secs(10));
                            released_by_test.store(release.is_ok(), Ordering::Release);
                        } else {
                            closed.store(true, Ordering::Release);
                        }
                    }
                }),
            );
            let log = store.create(SESSION_ID, CHAT_ID).await.unwrap();
            let path = store.path(SESSION_ID).await.unwrap();

            let mut closing = Box::pin(log.close());
            tokio::select! {
                _ = &mut closing => panic!("the close settled while SQLite was held"),
                reached = entering => reached.unwrap(),
            }
            drop(closing);
            let removal = store.remove(SESSION_ID);
            tokio::pin!(removal);
            assert!(poll!(&mut removal).is_pending());
            let independent = peer_closes_on_its_own_worker().await;
            assert!(poll!(&mut removal).is_pending());
            release.send(()).unwrap();
            removal.await.unwrap();
            assert!(independent, "peer close lost its store observer");
            assert!(!std::path::Path::new(&path).exists());
            assert!(
                closed.load(Ordering::Acquire),
                "cancelled operation lost its store observer"
            );
            assert!(
                released_by_test.load(Ordering::Acquire),
                "dropping the close blocked the loop until SQLite gave up waiting"
            );
        })
        .await;
}

#[tokio::test]
async fn cancelling_open_inside_sqlite_returns_at_once_and_keeps_the_session_until_closed() {
    tokio::task::LocalSet::new()
        .run_until(async {
            use std::{
                sync::{
                    Arc,
                    atomic::{AtomicBool, Ordering},
                },
                time::Duration,
            };

            use futures::poll;
            use tokio::sync::oneshot;

            use super::database::Database;

            let root = tempfile::tempdir().unwrap();
            let host = conformance_host("shell", root.path()).unwrap();
            let store =
                ShellNativeStore::new(host.agent_id, host.storage, Rc::new(ManualClock::new(0)));
            let path = store.path(SESSION_ID).await.unwrap();
            std::fs::File::create(&path).unwrap();
            let guard = store.acquire(SESSION_ID).await.unwrap();
            let (entered, entering) = oneshot::channel();
            let (release, released) = std::sync::mpsc::channel::<()>();

            let closed = Arc::new(AtomicBool::new(false));
            let released_by_test = Arc::new(AtomicBool::new(false));
            let _observed = observe_close(
                &store,
                SESSION_ID,
                Arc::new({
                    let closed = closed.clone();
                    move |boundary| {
                        if matches!(boundary, CloseBoundary::After) {
                            closed.store(true, Ordering::Release);
                        }
                    }
                }),
            );
            let mut opening = Box::pin(Database::open(path.clone(), guard, {
                let released_by_test = released_by_test.clone();
                move |_| {
                    entered.send(()).unwrap();
                    let release = released.recv_timeout(Duration::from_secs(10));
                    released_by_test.store(release.is_ok(), Ordering::Release);
                    Ok(true)
                }
            }));
            tokio::select! {
                _ = &mut opening => panic!("the open settled while SQLite was held"),
                reached = entering => reached.unwrap(),
            }
            drop(opening);
            let removal = store.remove(SESSION_ID);
            tokio::pin!(removal);
            assert!(poll!(&mut removal).is_pending());
            let independent = peer_closes_on_its_own_worker().await;
            assert!(poll!(&mut removal).is_pending());
            release.send(()).unwrap();
            removal.await.unwrap();
            assert!(independent, "peer close lost its store observer");
            assert!(!std::path::Path::new(&path).exists());
            assert!(
                closed.load(Ordering::Acquire),
                "cancelled operation lost its store observer"
            );
            assert!(
                released_by_test.load(Ordering::Acquire),
                "dropping the open blocked the loop until SQLite gave up waiting"
            );
        })
        .await;
}

#[tokio::test]
async fn closes_before_failed_create_cleanup_and_failed_load_return() {
    tokio::task::LocalSet::new()
        .run_until(async {
            use std::sync::{
                Arc,
                atomic::{AtomicBool, Ordering},
            };

            use crate::native_store::testing::ObservedIo;

            let root = tempfile::tempdir().unwrap();
            let host = conformance_host("shell", root.path()).unwrap();
            let store = ShellNativeStore::with_io(
                host.agent_id,
                host.storage,
                Rc::new(ManualClock::new(0)),
                ObservedIo::default(),
            );
            let path = store.path(SESSION_ID).await.unwrap();
            let closed = Arc::new(AtomicBool::new(false));
            let _observed = observe_close(
                &store,
                SESSION_ID,
                Arc::new({
                    let closed = closed.clone();
                    let loop_thread = std::thread::current().id();
                    move |boundary| {
                        assert_ne!(std::thread::current().id(), loop_thread);
                        if matches!(boundary, CloseBoundary::After) {
                            closed.store(true, Ordering::Release);
                        }
                    }
                }),
            );
            let sync = store.io.observe(
                None,
                Some(Rc::new({
                    let closed = closed.clone();
                    let file = path.clone();
                    move |_| {
                        if std::path::Path::new(&file).exists() {
                            assert!(!closed.load(Ordering::Acquire));
                            Err("synthetic sync failure".into())
                        } else {
                            assert!(closed.load(Ordering::Acquire));
                            Ok(())
                        }
                    }
                })),
            );
            assert_eq!(
                store
                    .create(SESSION_ID, CHAT_ID)
                    .await
                    .err()
                    .unwrap()
                    .to_string(),
                "synthetic sync failure"
            );
            assert!(!std::path::Path::new(&path).exists());
            drop(sync);

            store
                .create(SESSION_ID, CHAT_ID)
                .await
                .unwrap()
                .close()
                .await
                .unwrap();
            closed.store(false, Ordering::Release);
            assert!(peer_closes_on_its_own_worker().await);
            assert!(!closed.load(Ordering::Acquire));
            assert!(store.load(SESSION_ID, CHAT_ID).await.is_err());
            assert!(
                closed.load(Ordering::Acquire),
                "failed load lost its store observer"
            );

            let db = rusqlite::Connection::open(&path).unwrap();
            db.execute("DROP TABLE records", []).unwrap();
            db.close().unwrap();
            closed.store(false, Ordering::Release);
            let error = store.load(SESSION_ID, CHAT_ID).await.err().unwrap();
            assert!(error.is::<rusqlite::Error>());
            assert!(closed.load(Ordering::Acquire));
            store.remove(SESSION_ID).await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn history_closes_before_eof_decode_error_and_cancellation() {
    tokio::task::LocalSet::new()
        .run_until(async {
            use std::sync::{
                Arc,
                atomic::{AtomicBool, Ordering},
            };

            let root = tempfile::tempdir().unwrap();
            let host = conformance_host("shell", root.path()).unwrap();
            let store =
                ShellNativeStore::new(host.agent_id, host.storage, Rc::new(ManualClock::new(0)));
            let log = store.create(SESSION_ID, CHAT_ID).await.unwrap();
            log.append(
                "synthetic-command",
                &literal_input("1970-01-01T00:00:00.000Z", "true", InputFormat::Plain),
                None,
            )
            .await
            .unwrap();
            log.close().await.unwrap();

            let closed = Arc::new(AtomicBool::new(false));
            let _observed = observe_close(
                &store,
                SESSION_ID,
                Arc::new({
                    let closed = closed.clone();
                    move |boundary| {
                        if matches!(boundary, CloseBoundary::After) {
                            closed.store(true, Ordering::Release);
                        }
                    }
                }),
            );
            let log = store.load(SESSION_ID, CHAT_ID).await.unwrap();
            let mut history = log.messages(CancellationToken::new());
            assert_eq!(history.try_next().await.unwrap().unwrap().len(), 1);
            assert!(!closed.load(Ordering::Acquire));
            assert!(history.try_next().await.unwrap().is_none());
            assert!(closed.swap(false, Ordering::AcqRel));

            let log = store.load(SESSION_ID, CHAT_ID).await.unwrap();
            let signal = CancellationToken::new();
            let mut history = log.messages(signal.clone());
            assert!(peer_closes_on_its_own_worker().await);
            assert!(!closed.load(Ordering::Acquire));
            signal.cancel();
            assert!(history.try_next().await.is_err());
            assert!(
                closed.swap(false, Ordering::AcqRel),
                "cancelled history lost its store observer"
            );

            let log = store.load(SESSION_ID, CHAT_ID).await.unwrap();
            log.execute_batch("UPDATE records SET message = '{invalid'")
                .await
                .unwrap();
            assert!(
                log.messages(CancellationToken::new())
                    .try_next()
                    .await
                    .is_err()
            );
            assert!(closed.load(Ordering::Acquire));
        })
        .await;
}

#[tokio::test]
async fn original_reads_the_same_reconciled_database() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let directory = tempfile::tempdir().unwrap();
            let host = conformance_host("shell", directory.path()).unwrap();
            let store =
                ShellNativeStore::new(host.agent_id, host.storage, Rc::new(ManualClock::new(0)));
            let log = store.create(SESSION_ID, CHAT_ID).await.unwrap();
            log.append(
                "synthetic-command",
                &literal_input(
                    "1970-01-01T00:00:00.000Z",
                    "printf not-replayed",
                    InputFormat::Plain,
                ),
                None,
            )
            .await
            .unwrap();
            log.close().await.unwrap();
            let log = store.load(SESSION_ID, CHAT_ID).await.unwrap();
            log.reconcile().await.unwrap();
            log.reconcile().await.unwrap();
            let outcomes: Vec<_> = log
                .messages(CancellationToken::new())
                .try_concat()
                .await
                .unwrap();
            assert_eq!(outcomes.len(), 2);
            assert_eq!(
                outcomes[0].message,
                literal_input(
                    "1970-01-01T00:00:00.000Z",
                    "printf not-replayed",
                    InputFormat::Plain
                )
            );
            assert!(
                matches!(&outcomes[1].message, ChatMessage::CommandResult(result)
        if result.result.outcome == CommandOutcomeKind::Unknown)
            );

            assert_eq!(
                serde_json::to_string(&outcomes).unwrap(),
                include_str!("../../tests/fixtures/reconciled-native-store.json").trim_end()
            );
        })
        .await;
}

fn observed_store(
    host: &garcon_interface::host::AgentHost,
) -> ShellNativeStore<super::testing::ObservedIo> {
    ShellNativeStore::with_io(
        host.agent_id.clone(),
        host.storage.clone(),
        Rc::new(ManualClock::new(0)),
        Default::default(),
    )
}

mod store_tests {
    use std::{cell::RefCell, rc::Rc};

    use crate::native_store::testing as store_testing;
    use garcon_contract::chat_types::ChatMessage;
    use garcon_interface::errors::AgentIntegrationErrorCode;
    #[cfg(unix)]
    use garcon_interface::transcript::AgentNativeSessionRef;
    #[cfg(unix)]
    use serde_json::json;
    use tokio::fs;
    use tokio_util::sync::CancellationToken;

    use futures::TryStreamExt;

    use super::support::integration_error;
    use super::{
        CHAT_ID, CommandOutcomeKind, InputFormat, SESSION_ID, literal_input, observed_store,
        support,
    };

    #[cfg(unix)]
    const OTHER_ID: &str = "00000000-0000-4000-8000-000000000002";
    #[cfg(unix)]
    const LINKED_ID: &str = "00000000-0000-4000-8000-000000000003";

    #[tokio::test]
    async fn rejects_an_empty_native_session_instead_of_importing_an_empty_transcript() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let directory = tempfile::tempdir().unwrap();
                let (host, _) = support::host(directory.path());
                let store = support::store(&host);
                drop(store.create(SESSION_ID, CHAT_ID).await.unwrap());
                let error = store
                    .load(SESSION_ID, CHAT_ID)
                    .await
                    .err()
                    .unwrap_or_else(|| panic!("an empty session is unavailable"));
                assert_eq!(
                    integration_error(error.as_ref()).code,
                    AgentIntegrationErrorCode::TRANSCRIPT_UNAVAILABLE
                );
            })
            .await;
    }

    #[tokio::test]
    async fn persists_new_storage_ancestors_before_returning_the_native_log() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let directory = tempfile::tempdir().unwrap();
                let (host, test_host) = support::host(directory.path());
                let storage_root = directory.path().join("workspace/agent-data/shell");
                *test_host.storage_root.borrow_mut() = Some(storage_root.clone());
                let synced = Rc::new(RefCell::new(Vec::new()));
                let record = synced.clone();
                let store = observed_store(&host);
                let _reset = store.io.observe(
                    None,
                    Some(Rc::new(move |directory: &str| {
                        record.borrow_mut().push(directory.to_owned());
                        Ok(())
                    })),
                );
                let text = |path: &std::path::Path| path.to_str().unwrap().to_owned();
                drop(store.create(SESSION_ID, CHAT_ID).await.unwrap());
                let synced = synced.borrow();
                for ancestor in [
                    storage_root.join("sessions-v1"),
                    storage_root.clone(),
                    directory.path().join("workspace/agent-data"),
                    directory.path().join("workspace"),
                    directory.path().to_path_buf(),
                ] {
                    assert!(
                        synced.contains(&text(&ancestor)),
                        "{synced:?} lacks {}",
                        ancestor.display()
                    );
                }
            })
            .await;
    }

    #[tokio::test]
    async fn removes_crash_hot_sqlite_sidecars_with_the_released_session() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let directory = tempfile::tempdir().unwrap();
                let (host, _) = support::host(directory.path());
                let store = support::store(&host);
                drop(store.create(SESSION_ID, CHAT_ID).await.unwrap());
                let path = store.path(SESSION_ID).await.unwrap();
                for suffix in ["-journal", "-wal", "-shm"] {
                    fs::write(format!("{path}{suffix}"), "Synthetic private history")
                        .await
                        .unwrap();
                }
                store.remove(SESSION_ID).await.unwrap();
                assert!(support::entries(directory.path().join("sessions-v1")).is_empty());
            })
            .await;
    }

    #[tokio::test]
    async fn uses_extra_synchronization_for_new_and_reopened_native_logs() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let configured = Rc::new(RefCell::new(Vec::new()));
                let seen = configured.clone();
                let directory = tempfile::tempdir().unwrap();
                let (host, _) = support::host(directory.path());
                let store = observed_store(&host);
                let _reset = store.io.observe(
                    Some(store_testing::on_open_async(move |log| {
                        let seen = seen.clone();
                        Box::pin(async move {
                            let synchronous = log.synchronous().await.unwrap();
                            seen.borrow_mut().push(synchronous);
                        })
                    })),
                    None,
                );
                let log = store.create(SESSION_ID, CHAT_ID).await.unwrap();
                log.append(
                    "command-1",
                    &literal_input("2026-01-01T00:00:00.000Z", "true", InputFormat::Plain),
                    None,
                )
                .await
                .unwrap();
                log.close().await.unwrap();
                drop(store.load(SESSION_ID, CHAT_ID).await.unwrap());
                assert_eq!(*configured.borrow(), [3, 3]);
            })
            .await;
    }

    #[tokio::test]
    async fn recovers_an_incomplete_native_command_as_unknown_without_replaying_it() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let directory = tempfile::tempdir().unwrap();
                let (host, _) = support::host(directory.path());
                let store = support::store(&host);
                let log = store.create(SESSION_ID, CHAT_ID).await.unwrap();
                log.append(
                    "command-1",
                    &literal_input(
                        "2026-01-01T00:00:00.000Z",
                        "touch never-replayed",
                        InputFormat::Plain,
                    ),
                    None,
                )
                .await
                .unwrap();
                log.close().await.unwrap();
                let recovered = store.load(SESSION_ID, CHAT_ID).await.unwrap();
                recovered.reconcile().await.unwrap();
                let messages: Vec<_> = recovered
                    .messages(CancellationToken::new())
                    .try_concat()
                    .await
                    .unwrap();
                assert!(matches!(
                    messages.last(),
                    Some(row) if matches!(&row.message,
                        ChatMessage::CommandResult(result)
                            if result.result.outcome == CommandOutcomeKind::Unknown)
                ));
                assert!(!directory.path().join("never-replayed").exists());
            })
            .await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn rejects_cross_chat_ownership_unsafe_references_missing_logs_and_symlinks() {
        tokio::task::LocalSet::new()
            .run_until(async {
                use std::os::unix::fs::symlink;

                let directory = tempfile::tempdir().unwrap();
                let (host, _) = support::host(directory.path());
                let store = support::store(&host);
                drop(store.create(SESSION_ID, CHAT_ID).await.unwrap());
                assert!(store.load(SESSION_ID, "1783725900000001").await.is_err());
                assert!(
                    store
                        .session_id(
                            Some(&AgentNativeSessionRef {
                                owner_id: "shell".to_owned(),
                                schema_version: 1,
                                value: json!({ "sessionId": "../escape" }).into(),
                            }),
                            None,
                        )
                        .is_err()
                );
                assert!(store.load(OTHER_ID, CHAT_ID).await.is_err());
                let (path, linked) = tokio::join!(store.path(SESSION_ID), store.path(LINKED_ID));
                symlink(path.unwrap(), linked.unwrap()).unwrap();
                assert!(store.load(LINKED_ID, CHAT_ID).await.is_err());
            })
            .await;
    }

    #[tokio::test]
    async fn rejects_corrupt_complete_records_without_replacing_native_evidence() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let directory = tempfile::tempdir().unwrap();
                let (host, _) = support::host(directory.path());
                let store = support::store(&host);
                drop(store.create(SESSION_ID, CHAT_ID).await.unwrap());
                rusqlite::Connection::open(store.path(SESSION_ID).await.unwrap())
                    .unwrap()
                    .execute(
                        "INSERT INTO records (command_id, message) VALUES (?, ?)",
                        ["command-1", "{invalid"],
                    )
                    .unwrap();
                let log = store.load(SESSION_ID, CHAT_ID).await.unwrap();
                assert!(log.reconcile().await.is_err());
                log.close().await.unwrap();
            })
            .await;
    }
}

#[tokio::test]
async fn refuses_an_invalid_session_id_with_a_native_error() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let host = conformance_host("shell", root.path()).unwrap();
            let store =
                ShellNativeStore::new(host.agent_id, host.storage, Rc::new(ManualClock::new(0)));
            let error = store.reference("not a session").unwrap_err();
            assert_eq!(error.to_string(), "Invalid shell session ID");
            assert_eq!(
                garcon_interface::diagnostics::error_metadata(error.as_ref()).name,
                "Error"
            );
        })
        .await;
}
