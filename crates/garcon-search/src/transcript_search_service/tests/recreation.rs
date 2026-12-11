use crate::{
    reader::spawn_reader,
    schema::{
        SEARCH_INDEX_CORRUPT, TRANSCRIPT_SEARCH_SCHEMA_VERSION, open_search_read_database,
        remove_search_database,
    },
};

const THIRD: &str = "0000000000000003";
const MAX_DROP_POINTS: usize = 64;

async fn poll_then_drop<F: std::future::Future>(future: F, polls: usize) -> bool {
    let mut future = std::pin::pin!(future);
    for _ in 0..polls {
        let ready = std::future::poll_fn(|context| {
            std::task::Poll::Ready(future.as_mut().poll(context).is_ready())
        })
        .await;
        if ready {
            return true;
        }
        sleep(Duration::from_millis(2)).await;
    }
    false
}

async fn settle(service: &TranscriptSearchService) {
    eventually(|| {
        service.close_tasks.is_empty()
            && service.deletions.is_empty()
            && service.filesystem.is_empty()
            && service.recreations.is_empty()
            && service.recreation_pending.get().is_none()
    })
    .await;
}

fn nothing_runs(service: &TranscriptSearchService) -> bool {
    service.indexer.current_worker().is_none()
        && service
            .readers
            .slots
            .iter()
            .all(|slot| slot.worker.current_worker().is_none())
}

fn everything_runs(service: &TranscriptSearchService) -> bool {
    service.indexer.worker().is_some()
        && service
            .readers
            .slots
            .iter()
            .all(|slot| slot.worker.worker().is_some())
}

use super::*;

struct HeldClose {
    requested: mpsc::UnboundedSender<()>,
    release: std::sync::mpsc::Receiver<()>,
}

struct GatedOpen {
    opening: mpsc::UnboundedSender<()>,
    release: std::sync::mpsc::Receiver<()>,
}

thread_local! {
    static HELD_CLOSE: RefCell<Option<HeldClose>> = const { RefCell::new(None) };
    static BLOCKED_OPEN: RefCell<Option<mpsc::UnboundedSender<()>>> = const { RefCell::new(None) };
    static GATED_OPEN: RefCell<Option<GatedOpen>> = const { RefCell::new(None) };
}

fn removal_marker(path: &Path, name: &str) -> PathBuf {
    path.with_extension(name)
}

fn controlled_removal(path: &Path) -> std::io::Result<()> {
    std::fs::write(removal_marker(path, "removal-started"), b"")?;
    while removal_marker(path, "removal-blocked").exists() {
        std::thread::sleep(Duration::from_millis(5));
    }
    if removal_marker(path, "removal-refused").exists() {
        return Err(std::io::ErrorKind::PermissionDenied.into());
    }
    remove_search_database(path)
}

fn gated_failing_second_reader(epoch: u64) -> std::io::Result<ReaderWorker> {
    if epoch != 2 {
        return spawn_reader(epoch);
    }
    let gate = GATED_OPEN.take();
    SearchWorker::spawn(
        "gated-failing-second-reader",
        epoch,
        "SEARCH_TIMEOUT",
        move |mut rx, _| {
            while let Some(command) = rx.blocking_recv() {
                if let Some(gate) = &gate {
                    let _ = gate.opening.send(());
                    let _ = gate.release.recv();
                }
                let _ = command.reply.send.blocking_send((
                    command.identity,
                    Err(WorkerFailure::new("READER_INTERNAL", true).into()),
                ));
            }
        },
    )
}

fn held_close_reader(epoch: u64) -> std::io::Result<ReaderWorker> {
    let Some(held) = HELD_CLOSE.take() else {
        return spawn_reader(epoch);
    };
    SearchWorker::spawn(
        "held-close-reader",
        epoch,
        "SEARCH_TIMEOUT",
        move |mut rx, _| {
            let mut db = None;
            while let Some(command) = rx.blocking_recv() {
                let close = match command.request {
                    ReaderRequest::Open(path) => {
                        db = Some(open_search_read_database(&path).unwrap());
                        false
                    }
                    ReaderRequest::Close => {
                        let _ = held.requested.send(());
                        let _ = held.release.recv();
                        db.take();
                        true
                    }
                    ReaderRequest::Search(_) => continue,
                };
                let event = if close {
                    ReaderEvent::Closed
                } else {
                    ReaderEvent::Opened
                };
                let _ = command
                    .reply
                    .send
                    .blocking_send((command.identity, Ok(event)));
                if close {
                    break;
                }
            }
        },
    )
}

fn failing_second_reader(epoch: u64) -> std::io::Result<ReaderWorker> {
    if epoch != 2 {
        return spawn_reader(epoch);
    }
    SearchWorker::spawn(
        "failing-second-reader",
        epoch,
        "SEARCH_TIMEOUT",
        |mut rx, _| {
            while let Some(command) = rx.blocking_recv() {
                let _ = command.reply.send.blocking_send((
                    command.identity,
                    Err(WorkerFailure::new("READER_INTERNAL", true).into()),
                ));
            }
        },
    )
}

fn blocking_second_reader(epoch: u64) -> std::io::Result<ReaderWorker> {
    if epoch != 2 {
        return spawn_reader(epoch);
    }
    let opening = BLOCKED_OPEN.take();
    SearchWorker::spawn(
        "blocking-second-reader",
        epoch,
        "SEARCH_TIMEOUT",
        move |mut rx, retired| {
            if let Some(command) = rx.blocking_recv() {
                if let Some(opening) = opening {
                    let _ = opening.send(());
                }
                tokio::runtime::Builder::new_current_thread()
                    .build()
                    .unwrap()
                    .block_on(retired.cancelled());
                drop(command);
            }
        },
    )
}

fn file_identity(path: &Path) -> Option<u64> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        std::fs::metadata(path).ok().map(|metadata| metadata.ino())
    }
    #[cfg(not(unix))]
    {
        std::fs::metadata(path).is_ok().then_some(0)
    }
}

fn marker_frames(body: &str) -> Vec<TranscriptSearchSyncFrame> {
    vec![TranscriptSearchSyncFrame {
        rows: vec![row(1, body)],
        advance_to: 1,
    }]
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Readers {
    Production,
    HeldClose,
    FailingSecondOpen,
    BlockingSecondOpen,
    GatedFailingSecondOpen,
}

struct Recreation {
    _dir: tempfile::TempDir,
    service: Rc<TranscriptSearchService>,
    logs: Rc<Logs>,
    signal: CancellationToken,
    resyncs: Rc<Cell<usize>>,
    before: PathBuf,
    old_readers: [ReaderWorker; 2],
    identity: Option<u64>,
    held: Option<(mpsc::UnboundedReceiver<()>, std::sync::mpsc::Sender<()>)>,
    opening: Option<mpsc::UnboundedReceiver<()>>,
    release_open: Option<std::sync::mpsc::Sender<()>>,
    indexer_epoch: u64,
}

fn corrupt_chunk_bodies(service: &TranscriptSearchService, chat_id: &str) {
    rusqlite::Connection::open(&service.db_path)
        .unwrap()
        .execute(
            "UPDATE search_chunks SET body_zstd = X'00' WHERE chat_id = ?",
            [chat_id],
        )
        .unwrap();
}

async fn corrupt_index(rebuild: bool, readers: Readers) -> Recreation {
    corrupt_index_removing_with(rebuild, readers, remove_search_database).await
}

async fn corrupt_index_removing_with(
    rebuild: bool,
    readers: Readers,
    removal: fn(&Path) -> std::io::Result<()>,
) -> Recreation {
    let dir = directory();
    let logs = Rc::new(Logs::default());
    let mut service = service(dir.path(), logs.clone());
    Rc::get_mut(&mut service).unwrap().index_removal = removal;
    let mut held = None;
    let mut opening = None;
    let mut release_open = None;
    let slot = match readers {
        Readers::Production => None,
        Readers::HeldClose => {
            let (requested, closing) = mpsc::unbounded_channel();
            let (release, released) = std::sync::mpsc::channel();
            HELD_CLOSE.set(Some(HeldClose {
                requested,
                release: released,
            }));
            held = Some((closing, release));
            Some((0, reader_slot_with(held_close_reader)))
        }
        Readers::FailingSecondOpen => Some((1, reader_slot_with(failing_second_reader))),
        Readers::BlockingSecondOpen => {
            let (signal, receive) = mpsc::unbounded_channel();
            BLOCKED_OPEN.set(Some(signal));
            opening = Some(receive);
            Some((0, reader_slot_with(blocking_second_reader)))
        }
        Readers::GatedFailingSecondOpen => {
            let (signal, receive) = mpsc::unbounded_channel();
            let (release, released) = std::sync::mpsc::channel();
            GATED_OPEN.set(Some(GatedOpen {
                opening: signal,
                release: released,
            }));
            opening = Some(receive);
            release_open = Some(release);
            Some((1, reader_slot_with(gated_failing_second_reader)))
        }
    };
    if let Some((index, slot)) = slot {
        Rc::get_mut(&mut service).unwrap().readers.slots[index].worker = slot;
    }
    let signal = CancellationToken::new();
    service.enable(&signal).await.unwrap();
    for chat in [CHAT, OTHER] {
        service
            .sync_chat(sync_request(chat, 1, marker_frames("Synthetic #731.")))
            .await
            .unwrap();
    }
    let resyncs = Rc::new(Cell::new(0));
    let count = resyncs.clone();
    let weak = Rc::downgrade(&service);
    service.set_resync_handler(Rc::new(move || {
        count.set(count.get() + 1);
        let service = weak.upgrade().filter(|_| rebuild);
        Box::pin(async move {
            if let Some(service) = service {
                service
                    .sync_chat(sync_request(CHAT, 1, marker_frames("Synthetic #731.")))
                    .await?;
            }
            Ok(())
        })
    }));
    let db = rusqlite::Connection::open(&service.db_path).unwrap();
    eventually(|| {
        db.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| {
            row.get::<_, i64>(0)
        })
        .unwrap()
            == 0
    })
    .await;
    drop(db);
    let before = dir.path().join("before.sqlite");
    std::fs::hard_link(&service.db_path, &before).unwrap();
    corrupt_chunk_bodies(&service, CHAT);
    let old_readers = service
        .readers
        .slots
        .each_ref()
        .map(|slot| slot.worker.worker().unwrap());
    let identity = file_identity(&service.db_path);
    Recreation {
        _dir: dir,
        service,
        logs,
        signal,
        resyncs,
        before,
        old_readers,
        identity,
        held,
        opening,
        release_open,
        indexer_epoch: 0,
    }
}

impl Recreation {
    async fn become_ready(&self) {
        let scope = self.service.begin_resync(2).unwrap();
        scope.chat_settled().unwrap();
        scope.chat_settled().unwrap();
        scope.complete().unwrap();
        eventually(|| self.service.status().phase == TranscriptSearchPhase::Ready).await;
    }

    fn recreation_failed(&self) -> bool {
        self.logs
            .0
            .borrow()
            .iter()
            .any(|code| code == "SEARCH_INDEX_RECREATE_FAILED")
    }

    fn assert_nothing_runs(&self) {
        assert!(self.service.indexer.current_worker().is_none());
        assert!(
            self.service
                .readers
                .slots
                .iter()
                .all(|slot| slot.worker.current_worker().is_none())
        );
    }

    async fn assert_recreated_once(&mut self, reader_epoch: u64) {
        let service = &self.service;
        eventually(|| {
            self.resyncs.get() == 1
                && service.indexer.worker().is_some()
                && service.readers.slots.iter().all(|slot| {
                    slot.worker
                        .worker()
                        .is_some_and(|worker| worker.epoch() == reader_epoch)
                })
        })
        .await;
        #[cfg(unix)]
        assert_ne!(file_identity(&service.db_path), self.identity);
        assert!(self.old_readers.iter().all(|old| !old.available()));
        assert_eq!(service.recreation_pending.get(), None);
        self.indexer_epoch = service.indexer.worker().unwrap().epoch();
        let db = rusqlite::Connection::open(&service.db_path).unwrap();
        assert_eq!(
            db.pragma_query_value(None, "user_version", |row| row.get::<_, u32>(0))
                .unwrap(),
            TRANSCRIPT_SEARCH_SCHEMA_VERSION
        );
        assert_eq!(
            db.query_row(
                "SELECT COUNT(*) FROM search_chunks WHERE body_zstd = X'00'",
                [],
                |row| row.get::<_, i64>(0)
            )
            .unwrap(),
            0
        );
    }

    async fn assert_index_file_outlives_the_held_reader_connection(&mut self) {
        let Some((closing, release)) = self.held.as_mut() else {
            panic!("the fixture holds no reader close")
        };
        timeout(Duration::from_secs(10), closing.recv())
            .await
            .unwrap()
            .unwrap();
        for _ in 0..10 {
            assert_eq!(
                file_identity(&self.service.db_path),
                self.identity,
                "the index file is removed while a reader connection is open"
            );
            assert_eq!(self.service.status().phase, TranscriptSearchPhase::Degraded);
            sleep(Duration::from_millis(10)).await;
        }
        release.send(()).unwrap();
    }

    fn assert_previous_file_was_not_marked(&self) {
        let before = rusqlite::Connection::open(&self.before).unwrap();
        assert_eq!(
            before
                .pragma_query_value(None, "user_version", |row| row.get::<_, u32>(0))
                .unwrap(),
            TRANSCRIPT_SEARCH_SCHEMA_VERSION
        );
    }

    async fn assert_serves_without_another_recreation(self) {
        let service = &self.service;
        service
            .sync_chat(sync_request(OTHER, 1, marker_frames("Synthetic #731.")))
            .await
            .unwrap();
        assert_eq!(
            service
                .search(search_request(OTHER, 1, &self.signal))
                .await
                .unwrap()
                .page
                .total,
            1
        );
        assert_eq!(self.resyncs.get(), 1);
        assert_eq!(
            service.indexer.worker().unwrap().epoch(),
            self.indexer_epoch
        );
        assert_eq!(service.recreation_pending.get(), None);
        service.close().await.unwrap();
        assert!(service.recreations.is_empty());
    }
}

#[tokio::test]
async fn a_corrupt_body_found_by_chat_deletion_recreates_the_index_once() {
    LocalSet::new()
        .run_until(async {
            let mut index = corrupt_index(false, Readers::Production).await;
            let error = index.service.delete_chat(CHAT.into()).await.unwrap_err();
            assert_eq!(error.to_string(), SEARCH_INDEX_CORRUPT);
            index.assert_recreated_once(2).await;
            index.assert_previous_file_was_not_marked();
            assert_eq!(index.indexer_epoch, 2);
            assert!(index.service.chat_states().await.unwrap().is_empty());
            index.service.delete_chat(CHAT.into()).await.unwrap();
            index.assert_serves_without_another_recreation().await;
        })
        .await;
}

#[tokio::test]
async fn a_corrupt_body_found_by_view_replacement_cleanup_recreates_the_index_once() {
    LocalSet::new()
        .run_until(async {
            let mut index = corrupt_index(false, Readers::Production).await;
            let replacement = || {
                let mut request = sync_request(CHAT, 1, marker_frames("Synthetic replacement."));
                request.transcript_view_id = "synthetic-replacement-view".into();
                request
            };
            let error = index.service.sync_chat(replacement()).await.unwrap_err();
            assert_eq!(error.to_string(), SEARCH_INDEX_CORRUPT);
            index.assert_recreated_once(2).await;
            index.assert_previous_file_was_not_marked();
            assert_eq!(index.indexer_epoch, 2);
            index.service.sync_chat(replacement()).await.unwrap();
            let states = index.service.chat_states().await.unwrap();
            assert_eq!(
                states
                    .iter()
                    .map(|state| (state.chat_id.as_str(), state.transcript_view_id.as_str()))
                    .collect::<Vec<_>>(),
                [(CHAT, "synthetic-replacement-view")]
            );
            index.assert_serves_without_another_recreation().await;
        })
        .await;
}

#[tokio::test]
async fn a_corrupt_body_found_by_queries_is_repaired_once_and_the_same_query_then_succeeds() {
    LocalSet::new()
        .run_until(async {
            let mut index = corrupt_index(true, Readers::Production).await;
            let error = index
                .service
                .search(search_request(CHAT, 1, &index.signal))
                .await
                .unwrap_err();
            assert_eq!(error.to_string(), SEARCH_INDEX_CORRUPT);
            for _ in 0..3 {
                let _ = index
                    .service
                    .search(search_request(CHAT, 1, &index.signal))
                    .await;
            }
            index.assert_recreated_once(2).await;
            index.assert_previous_file_was_not_marked();
            assert_eq!(index.indexer_epoch, 2);
            timeout(Duration::from_secs(10), async {
                loop {
                    if let Ok(result) = index
                        .service
                        .search(search_request(CHAT, 1, &index.signal))
                        .await
                        && result.page.total == 1
                    {
                        break;
                    }
                    sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .unwrap();
            let states = index.service.chat_states().await.unwrap();
            assert_eq!(
                states
                    .iter()
                    .map(|state| (state.chat_id.as_str(), state.transcript_view_id.as_str()))
                    .collect::<Vec<_>>(),
                [(CHAT, VIEW)]
            );
            index.assert_serves_without_another_recreation().await;
        })
        .await;
}

#[tokio::test]
async fn recreation_removes_the_index_file_only_after_every_reader_connection_closes() {
    for invalid_schema in [false, true] {
        LocalSet::new()
            .run_until(async {
                let mut index = corrupt_index(false, Readers::HeldClose).await;
                index.become_ready().await;
                if invalid_schema {
                    rusqlite::Connection::open(&index.service.db_path)
                        .unwrap()
                        .execute_batch("DROP TRIGGER search_chunks_ad")
                        .unwrap();
                    index.service.indexer.retire();
                } else {
                    let error = index.service.delete_chat(CHAT.into()).await.unwrap_err();
                    assert_eq!(error.to_string(), SEARCH_INDEX_CORRUPT);
                }
                index
                    .assert_index_file_outlives_the_held_reader_connection()
                    .await;
                index.assert_recreated_once(2).await;
                index.assert_serves_without_another_recreation().await;
            })
            .await;
    }
}

#[tokio::test]
async fn a_failed_recreation_admission_stops_the_workers_it_admitted_before_retrying() {
    LocalSet::new()
        .run_until(async {
            let mut index = corrupt_index(false, Readers::FailingSecondOpen).await;
            let error = index.service.delete_chat(CHAT.into()).await.unwrap_err();
            assert_eq!(error.to_string(), SEARCH_INDEX_CORRUPT);
            eventually(|| index.recreation_failed()).await;
            index.assert_nothing_runs();
            assert_eq!(index.resyncs.get(), 0);
            assert!(index.service.recreation_pending.get().is_some());
            index.assert_recreated_once(3).await;
            assert_eq!(index.indexer_epoch, 3);
            index.assert_serves_without_another_recreation().await;
        })
        .await;
}

#[tokio::test]
async fn closing_during_a_recreation_aborts_its_admissions_and_leaves_nothing_running() {
    LocalSet::new()
        .run_until(async {
            let mut index = corrupt_index(false, Readers::BlockingSecondOpen).await;
            let error = index.service.delete_chat(CHAT.into()).await.unwrap_err();
            assert_eq!(error.to_string(), SEARCH_INDEX_CORRUPT);
            let opening = index.opening.as_mut().unwrap();
            timeout(Duration::from_secs(10), opening.recv())
                .await
                .unwrap()
                .unwrap();
            timeout(Duration::from_secs(5), index.service.close())
                .await
                .unwrap()
                .unwrap();
            index.assert_nothing_runs();
            assert!(index.service.recreations.is_empty());
            assert_eq!(index.service.recreation_pending.get(), None);
            let search_directory = index.service.search_directory.clone();
            let listing = || {
                let mut files: Vec<_> = std::fs::read_dir(&search_directory)
                    .unwrap()
                    .map(|entry| {
                        let entry = entry.unwrap();
                        (entry.file_name(), entry.metadata().unwrap().len())
                    })
                    .collect();
                files.sort();
                files
            };
            let closed = listing();
            sleep(Duration::from_millis(1_500)).await;
            assert_eq!(listing(), closed);
            index.assert_nothing_runs();
            assert_eq!(index.resyncs.get(), 0);
        })
        .await;
}

#[tokio::test]
async fn disabling_and_enabling_during_a_recreation_backoff_still_recreates_the_next_generation() {
    LocalSet::new()
        .run_until(async {
            let index = corrupt_index(false, Readers::FailingSecondOpen).await;
            let service = &index.service;
            let error = service.delete_chat(CHAT.into()).await.unwrap_err();
            assert_eq!(error.to_string(), SEARCH_INDEX_CORRUPT);
            eventually(|| index.recreation_failed()).await;
            assert!(service.recreation_pending.get().is_some());

            service.disable_and_delete(&index.signal).await.unwrap();
            assert!(service.recreations.is_empty());
            assert_eq!(service.recreation_pending.get(), None);
            assert!(!service.db_path.exists());

            service.enable(&index.signal).await.unwrap();
            service
                .sync_chat(sync_request(CHAT, 1, marker_frames("Synthetic #731.")))
                .await
                .unwrap();
            corrupt_chunk_bodies(service, CHAT);
            let error = service.delete_chat(CHAT.into()).await.unwrap_err();
            assert_eq!(error.to_string(), SEARCH_INDEX_CORRUPT);
            eventually(|| {
                index.resyncs.get() == 1
                    && service.recreation_pending.get().is_none()
                    && service.indexer.worker().is_some()
                    && service
                        .readers
                        .slots
                        .iter()
                        .all(|slot| slot.worker.worker().is_some())
            })
            .await;
            assert!(service.chat_states().await.unwrap().is_empty());

            let recreated = service.indexer.worker().unwrap().epoch();
            service.indexer.retire();
            eventually(|| {
                service
                    .indexer
                    .worker()
                    .is_some_and(|worker| worker.epoch() > recreated)
            })
            .await;
            service.close().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn a_partially_admitted_replacement_acknowledges_no_ingest_and_serves_no_query() {
    LocalSet::new()
        .run_until(async {
            let mut index = corrupt_index(false, Readers::GatedFailingSecondOpen).await;
            let error = index.service.delete_chat(CHAT.into()).await.unwrap_err();
            assert_eq!(error.to_string(), SEARCH_INDEX_CORRUPT);
            let opening = index.opening.as_mut().unwrap();
            timeout(Duration::from_secs(10), opening.recv())
                .await
                .unwrap()
                .unwrap();
            assert!(index.service.indexer.worker().is_some());
            assert!(index.service.readers.slots[0].worker.worker().is_some());
            let acknowledged = index
                .service
                .sync_chat(sync_request(THIRD, 1, marker_frames("Synthetic #731.")))
                .await;
            assert!(matches!(acknowledged, Err(SearchServiceError::Unavailable)));
            let searched = index
                .service
                .search(search_request(OTHER, 1, &index.signal))
                .await;
            assert!(matches!(searched, Err(SearchServiceError::Unavailable)));
            assert!(matches!(
                index.service.chat_states().await,
                Err(SearchServiceError::Unavailable)
            ));
            assert_eq!(
                index.service.status().phase,
                TranscriptSearchPhase::Degraded
            );
            index.release_open.take().unwrap().send(()).unwrap();
            eventually(|| index.recreation_failed()).await;
            index.assert_nothing_runs();
            index.assert_recreated_once(3).await;
            assert!(index.service.chat_states().await.unwrap().is_empty());
            index.assert_serves_without_another_recreation().await;
        })
        .await;
}

#[tokio::test]
async fn a_failed_file_removal_reports_degraded_through_its_retries() {
    LocalSet::new()
        .run_until(async {
            let mut index =
                corrupt_index_removing_with(false, Readers::Production, controlled_removal).await;
            index.become_ready().await;
            let refused = removal_marker(&index.service.db_path, "removal-refused");
            std::fs::write(&refused, b"").unwrap();
            let error = index.service.delete_chat(CHAT.into()).await.unwrap_err();
            assert_eq!(error.to_string(), SEARCH_INDEX_CORRUPT);
            eventually(|| index.recreation_failed()).await;
            index.assert_nothing_runs();
            for _ in 0..4 {
                assert_eq!(
                    index.service.status().phase,
                    TranscriptSearchPhase::Degraded
                );
                assert!(matches!(
                    index
                        .service
                        .search(search_request(OTHER, 1, &index.signal))
                        .await,
                    Err(SearchServiceError::Unavailable)
                ));
                sleep(Duration::from_millis(100)).await;
            }
            std::fs::remove_file(&refused).unwrap();
            index.assert_recreated_once(2).await;
            index.assert_serves_without_another_recreation().await;
        })
        .await;
}

#[tokio::test]
async fn closing_during_a_recreation_backoff_drains_the_recreation() {
    LocalSet::new()
        .run_until(async {
            let index = corrupt_index(false, Readers::FailingSecondOpen).await;
            let error = index.service.delete_chat(CHAT.into()).await.unwrap_err();
            assert_eq!(error.to_string(), SEARCH_INDEX_CORRUPT);
            eventually(|| index.recreation_failed()).await;
            assert!(!index.service.recreations.is_empty());
            timeout(Duration::from_secs(5), index.service.close())
                .await
                .unwrap()
                .unwrap();
            assert!(index.service.recreations.is_empty());
            assert_eq!(index.service.recreation_pending.get(), None);
            index.assert_nothing_runs();
            assert_eq!(index.resyncs.get(), 0);
        })
        .await;
}

#[tokio::test]
async fn a_dropped_enable_cannot_remove_index_files_after_close_returns() {
    LocalSet::new()
        .run_until(async {
            let dir = directory();
            let mut service = service(dir.path(), Rc::new(Logs::default()));
            Rc::get_mut(&mut service).unwrap().index_removal = controlled_removal;
            std::fs::create_dir_all(&service.search_directory).unwrap();
            std::fs::write(&service.db_path, b"not a search index").unwrap();
            let blocked = removal_marker(&service.db_path, "removal-blocked");
            let started = removal_marker(&service.db_path, "removal-started");
            std::fs::write(&blocked, b"").unwrap();
            let signal = CancellationToken::new();
            {
                let mut enable = std::pin::pin!(service.enable(&signal));
                timeout(Duration::from_secs(10), async {
                    while !started.exists() {
                        tokio::select! { biased;
                            _ = &mut enable => panic!("enable settled before its removal started"),
                            () = sleep(Duration::from_millis(5)) => {},
                        }
                    }
                })
                .await
                .unwrap();
            }
            let closing = tokio::task::spawn_local({
                let service = service.clone();
                async move { service.close().await.unwrap() }
            });
            sleep(Duration::from_millis(200)).await;
            assert!(
                !closing.is_finished(),
                "close returned while an index file removal is in flight"
            );
            std::fs::remove_file(&blocked).unwrap();
            timeout(Duration::from_secs(10), closing)
                .await
                .unwrap()
                .unwrap();
            assert!(service.filesystem.is_empty());
            assert!(service.indexer.current_worker().is_none());
            std::fs::write(&service.db_path, b"replacement").unwrap();
            sleep(Duration::from_millis(200)).await;
            assert_eq!(std::fs::read(&service.db_path).unwrap(), b"replacement");
        })
        .await;
}

#[tokio::test]
async fn an_aborted_disable_during_a_recreation_backoff_still_drains_the_recreation() {
    LocalSet::new()
        .run_until(async {
            let index = corrupt_index(false, Readers::FailingSecondOpen).await;
            let error = index.service.delete_chat(CHAT.into()).await.unwrap_err();
            assert_eq!(error.to_string(), SEARCH_INDEX_CORRUPT);
            eventually(|| index.recreation_failed()).await;
            index.assert_nothing_runs();
            assert!(!index.service.recreations.is_empty());
            let aborted = CancellationToken::new();
            aborted.cancel();
            assert!(matches!(
                index.service.disable_and_delete(&aborted).await,
                Err(SearchServiceError::Aborted)
            ));
            assert!(index.service.recreations.is_empty());
            assert_eq!(index.service.recreation_pending.get(), None);
            index.service.enable(&index.signal).await.unwrap();
            assert!(index.service.indexer.worker().is_some());
            index.service.close().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn a_close_dropped_at_any_point_still_joins_every_worker() {
    LocalSet::new()
        .run_until(async {
            for polls in 0..=MAX_DROP_POINTS {
                assert!(polls < MAX_DROP_POINTS, "close never completed");
                let index = corrupt_index(false, Readers::Production).await;
                let completed = poll_then_drop(index.service.close(), polls).await;
                timeout(Duration::from_secs(10), index.service.close())
                    .await
                    .unwrap()
                    .unwrap();
                assert!(nothing_runs(&index.service), "dropped after {polls} polls");
                settle(&index.service).await;
                assert!(matches!(
                    index.service.enable(&index.signal).await,
                    Err(SearchServiceError::Closed)
                ));
                if completed {
                    break;
                }
            }
        })
        .await;
}

#[tokio::test]
async fn a_disable_dropped_at_any_point_still_removes_the_index() {
    LocalSet::new()
        .run_until(async {
            for polls in 0..=MAX_DROP_POINTS {
                assert!(polls < MAX_DROP_POINTS, "disable never completed");
                let index = corrupt_index(false, Readers::Production).await;
                let service = &index.service;
                let completed =
                    poll_then_drop(service.disable_and_delete(&index.signal), polls).await;
                settle(service).await;
                if polls > 0 {
                    assert!(!service.search_directory.exists(), "after {polls} polls");
                    assert!(nothing_runs(service));
                    assert_eq!(service.status().phase, TranscriptSearchPhase::Disabled);
                }
                service.disable_and_delete(&index.signal).await.unwrap();
                assert!(!service.search_directory.exists());
                service.enable(&index.signal).await.unwrap();
                assert!(everything_runs(service));
                assert!(service.chat_states().await.unwrap().is_empty());
                service.close().await.unwrap();
                if completed {
                    break;
                }
            }
        })
        .await;
}

#[tokio::test]
async fn an_enable_dropped_at_any_point_leaves_no_unsupervised_worker() {
    LocalSet::new()
        .run_until(async {
            for invalid_file in [false, true] {
                for polls in 0..=MAX_DROP_POINTS {
                    assert!(polls < MAX_DROP_POINTS, "enable never completed");
                    let dir = directory();
                    let service = service(dir.path(), Rc::new(Logs::default()));
                    let garbage: &[u8] = b"not a search index";
                    if invalid_file {
                        std::fs::create_dir_all(&service.search_directory).unwrap();
                        std::fs::write(&service.db_path, garbage).unwrap();
                    }
                    let signal = CancellationToken::new();
                    let completed = poll_then_drop(service.enable(&signal), polls).await;
                    settle(&service).await;
                    if service.enabled.get() {
                        assert!(everything_runs(&service), "after {polls} polls");
                    } else {
                        assert!(service.indexer.worker().is_none(), "after {polls} polls");
                        assert!(
                            service
                                .readers
                                .slots
                                .iter()
                                .all(|slot| slot.worker.worker().is_none())
                        );
                        let leftovers = service
                            .readers
                            .slots
                            .iter()
                            .filter_map(|slot| slot.worker.current_worker())
                            .collect::<Vec<_>>();
                        for reader in leftovers {
                            timeout(Duration::from_secs(5), reader.wait_closed())
                                .await
                                .unwrap()
                                .unwrap();
                        }
                        if let Some(indexer) = service.indexer.current_worker() {
                            timeout(Duration::from_secs(5), indexer.wait_closed())
                                .await
                                .unwrap()
                                .unwrap();
                        }
                        assert_eq!(service.phase_override.get(), None);
                        assert_eq!(service.status().phase, TranscriptSearchPhase::Disabled);
                        if invalid_file {
                            assert!(std::fs::read(&service.db_path).map_or(true, |bytes| {
                                bytes == garbage
                                    || open_search_read_database(&service.db_path).is_ok()
                            }));
                        }
                    }
                    service.enable(&signal).await.unwrap();
                    assert!(everything_runs(&service));
                    open_search_read_database(&service.db_path).unwrap();
                    service
                        .sync_chat(sync_request(OTHER, 1, marker_frames("Synthetic #731.")))
                        .await
                        .unwrap();
                    assert_eq!(
                        service
                            .search(search_request(OTHER, 1, &signal))
                            .await
                            .unwrap()
                            .page
                            .total,
                        1
                    );
                    service.disable_and_delete(&signal).await.unwrap();
                    assert!(!service.search_directory.exists());
                    assert!(nothing_runs(&service));
                    service.close().await.unwrap();
                    if completed {
                        break;
                    }
                }
            }
        })
        .await;
}

#[tokio::test]
async fn a_corrupt_delete_dropped_after_admission_still_repairs_and_resyncs() {
    LocalSet::new()
        .run_until(async {
            for polls in 1..=MAX_DROP_POINTS {
                assert!(
                    polls < MAX_DROP_POINTS,
                    "the corrupt delete never completed"
                );
                let index = corrupt_index(false, Readers::Production).await;
                let service = &index.service;
                let completed = poll_then_drop(service.delete_chat(CHAT.into()), polls).await;
                eventually(|| index.resyncs.get() > 0).await;
                settle(service).await;
                assert_eq!(index.resyncs.get(), 1, "after {polls} polls");
                assert!(everything_runs(service));
                assert_eq!(service.indexer.worker().unwrap().epoch(), 2);
                assert_eq!(
                    rusqlite::Connection::open(&service.db_path)
                        .unwrap()
                        .query_row(
                            "SELECT COUNT(*) FROM search_chunks WHERE body_zstd = X'00'",
                            [],
                            |row| row.get::<_, i64>(0),
                        )
                        .unwrap(),
                    0
                );
                service.delete_chat(CHAT.into()).await.unwrap();
                let recreated = service.indexer.worker().unwrap().epoch();
                service.indexer.retire();
                eventually(|| {
                    service
                        .indexer
                        .worker()
                        .is_some_and(|worker| worker.epoch() > recreated)
                })
                .await;
                assert_eq!(index.resyncs.get(), 2);
                service.close().await.unwrap();
                if completed {
                    break;
                }
            }
        })
        .await;
}

#[tokio::test]
async fn a_corrupt_delete_that_is_never_polled_changes_nothing() {
    LocalSet::new()
        .run_until(async {
            let index = corrupt_index(false, Readers::Production).await;
            let service = &index.service;
            assert!(!poll_then_drop(service.delete_chat(CHAT.into()), 0).await);
            sleep(Duration::from_millis(200)).await;
            settle(service).await;
            assert_eq!(index.resyncs.get(), 0);
            assert_eq!(service.indexer.worker().unwrap().epoch(), 1);
            assert_eq!(file_identity(&service.db_path), index.identity);
            assert_eq!(service.chat_states().await.unwrap().len(), 2);
            service.close().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn a_second_close_waits_for_a_dropped_first_close_to_join_every_worker() {
    LocalSet::new()
        .run_until(async {
            let index = corrupt_index(false, Readers::Production).await;
            let service = &index.service;
            let lifecycle = service.lifecycle.lock().await;
            assert!(!poll_then_drop(service.close(), 1).await);
            drop(lifecycle);
            timeout(Duration::from_secs(10), service.close())
                .await
                .unwrap()
                .unwrap();
            assert!(nothing_runs(service));
            assert!(service.recreations.is_empty());
        })
        .await;
}

#[tokio::test]
async fn a_disable_dropped_behind_a_failing_recreation_still_removes_the_index() {
    LocalSet::new()
        .run_until(async {
            let index =
                corrupt_index_removing_with(false, Readers::Production, controlled_removal).await;
            let service = &index.service;
            let blocked = removal_marker(&service.db_path, "removal-blocked");
            let started = removal_marker(&service.db_path, "removal-started");
            std::fs::write(&blocked, b"").unwrap();
            let error = service.delete_chat(CHAT.into()).await.unwrap_err();
            assert_eq!(error.to_string(), SEARCH_INDEX_CORRUPT);
            eventually(|| started.exists()).await;
            assert!(!poll_then_drop(service.disable_and_delete(&index.signal), 1).await);
            std::fs::write(removal_marker(&service.db_path, "removal-refused"), b"").unwrap();
            std::fs::remove_file(&blocked).unwrap();
            settle(service).await;
            assert!(!service.search_directory.exists());
            assert!(nothing_runs(service));
            assert_eq!(service.status().phase, TranscriptSearchPhase::Disabled);
            service.enable(&index.signal).await.unwrap();
            assert!(service.chat_states().await.unwrap().is_empty());
            service.close().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn a_close_waits_for_a_disable_admitted_before_it_to_remove_the_index() {
    LocalSet::new()
        .run_until(async {
            let index =
                corrupt_index_removing_with(false, Readers::Production, controlled_removal).await;
            let service = &index.service;
            let blocked = removal_marker(&service.db_path, "removal-blocked");
            let started = removal_marker(&service.db_path, "removal-started");
            std::fs::write(&blocked, b"").unwrap();
            let error = service.delete_chat(CHAT.into()).await.unwrap_err();
            assert_eq!(error.to_string(), SEARCH_INDEX_CORRUPT);
            eventually(|| started.exists()).await;
            assert!(!poll_then_drop(service.disable_and_delete(&index.signal), 1).await);
            let closing = tokio::task::spawn_local({
                let service = service.clone();
                async move { service.close().await.unwrap() }
            });
            sleep(Duration::from_millis(100)).await;
            assert!(!closing.is_finished());
            std::fs::write(removal_marker(&service.db_path, "removal-refused"), b"").unwrap();
            std::fs::remove_file(&blocked).unwrap();
            timeout(Duration::from_secs(10), closing)
                .await
                .unwrap()
                .unwrap();
            assert!(!service.search_directory.exists());
            assert!(nothing_runs(service));
            assert!(service.torn_down.get());
        })
        .await;
}

#[tokio::test]
async fn a_close_resumes_a_teardown_that_failed_once_before_reporting_success() {
    LocalSet::new()
        .run_until(async {
            let index = corrupt_index(false, Readers::Production).await;
            let service = &index.service;
            let _fault = garcon_base::panic_containment::test_fault::arm_once("search.close");
            timeout(Duration::from_secs(10), service.close())
                .await
                .unwrap()
                .unwrap();
            assert!(service.torn_down.get());
            assert!(nothing_runs(service));
            assert!(service.chat_states().await.is_err());
            settle(service).await;
        })
        .await;
}

#[tokio::test]
async fn a_close_whose_teardown_cannot_finish_reports_it_and_the_next_close_completes_it() {
    LocalSet::new()
        .run_until(async {
            let index = corrupt_index(false, Readers::Production).await;
            let service = &index.service;
            {
                let _fault = garcon_base::panic_containment::test_fault::arm_times(
                    "search.close",
                    crate::transcript_search_service::lifecycle::TEARDOWN_ATTEMPTS,
                );
                let error = timeout(Duration::from_secs(10), service.close())
                    .await
                    .unwrap()
                    .unwrap_err();
                assert_eq!(error.to_string(), "SEARCH_TEARDOWN_INCOMPLETE");
            }
            assert!(!service.torn_down.get());
            assert!(service.indexer.current_worker().is_some());
            timeout(Duration::from_secs(10), service.close())
                .await
                .unwrap()
                .unwrap();
            assert!(service.torn_down.get());
            assert!(nothing_runs(service));
            settle(service).await;
        })
        .await;
}

#[tokio::test]
async fn a_recreation_dropped_before_its_first_poll_releases_its_pending_id() {
    LocalSet::new()
        .run_until(async {
            let index = corrupt_index(false, Readers::Production).await;
            let service = &index.service;
            let detached = LocalSet::new();
            detached
                .run_until(async {
                    service.request_recreation(
                        crate::transcript_search_service::lifecycle::IndexRecreation::ChunkBodyCorrupt,
                    );
                })
                .await;
            assert!(service.recreation_pending.get().is_some());
            drop(detached);
            assert_eq!(service.recreation_pending.get(), None);
            assert!(service.recreations.is_empty());
            assert_eq!(service.chat_states().await.unwrap().len(), 2);
            service.disable_and_delete(&index.signal).await.unwrap();
            service.enable(&index.signal).await.unwrap();
            assert!(service.chat_states().await.unwrap().is_empty());
            service.close().await.unwrap();
        })
        .await;
}

#[test]
fn a_dropped_enable_cannot_create_the_index_directory_after_close_returns() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .max_blocking_threads(1)
        .build()
        .unwrap();
    runtime.block_on(LocalSet::new().run_until(async {
        let dir = directory();
        let service = service(dir.path(), Rc::new(Logs::default()));
        let (occupied, release) = std::sync::mpsc::channel::<()>();
        let (holding, held) = oneshot::channel();
        let blocker = tokio::task::spawn_blocking(move || {
            let _ = holding.send(());
            let _ = release.recv();
        });
        held.await.unwrap();
        let signal = CancellationToken::new();
        assert!(!poll_then_drop(service.enable(&signal), 1).await);
        let closing = tokio::task::spawn_local({
            let service = service.clone();
            async move { service.close().await.unwrap() }
        });
        sleep(Duration::from_millis(100)).await;
        assert!(
            !closing.is_finished(),
            "close returned while the directory creation was queued"
        );
        drop(occupied);
        blocker.await.unwrap();
        timeout(Duration::from_secs(10), closing)
            .await
            .unwrap()
            .unwrap();
        let created = service.search_directory.exists();
        sleep(Duration::from_millis(200)).await;
        assert_eq!(service.search_directory.exists(), created);
        assert!(service.filesystem.is_empty());
        assert!(nothing_runs(&service));
    }));
}
