use std::os::unix::fs::MetadataExt;

use crate::{
    reader::spawn_reader,
    schema::{SEARCH_INDEX_CORRUPT, TRANSCRIPT_SEARCH_SCHEMA_VERSION, open_search_read_database},
};

use super::*;

struct HeldClose {
    requested: mpsc::UnboundedSender<()>,
    release: std::sync::mpsc::Receiver<()>,
}

thread_local! {
    static HELD_CLOSE: RefCell<Option<HeldClose>> = const { RefCell::new(None) };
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

fn marker_frames(body: &str) -> Vec<TranscriptSearchSyncFrame> {
    vec![TranscriptSearchSyncFrame {
        rows: vec![row(1, body)],
        advance_to: 1,
    }]
}

struct Recreation {
    _dir: tempfile::TempDir,
    service: Rc<TranscriptSearchService>,
    signal: CancellationToken,
    resyncs: Rc<Cell<usize>>,
    before: PathBuf,
    old_readers: [ReaderWorker; 2],
    inode: u64,
    held: Option<(mpsc::UnboundedReceiver<()>, std::sync::mpsc::Sender<()>)>,
    indexer_epoch: u64,
}

async fn corrupt_index(rebuild: bool, hold_reader_close: bool) -> Recreation {
    let dir = directory();
    let mut service = service(dir.path(), Rc::new(Logs::default()));
    let held = hold_reader_close.then(|| {
        let (requested, closing) = mpsc::unbounded_channel();
        let (release, released) = std::sync::mpsc::channel();
        HELD_CLOSE.set(Some(HeldClose {
            requested,
            release: released,
        }));
        Rc::get_mut(&mut service).unwrap().readers.slots[0].worker =
            reader_slot_with(held_close_reader);
        (closing, release)
    });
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
    let before = dir.path().join("before.sqlite");
    std::fs::hard_link(&service.db_path, &before).unwrap();
    db.execute(
        "UPDATE search_chunks SET body_zstd = X'00' WHERE chat_id = ?",
        [CHAT],
    )
    .unwrap();
    drop(db);
    let old_readers = service
        .readers
        .slots
        .each_ref()
        .map(|slot| slot.worker.worker().unwrap());
    let inode = std::fs::metadata(&service.db_path).unwrap().ino();
    Recreation {
        _dir: dir,
        service,
        signal,
        resyncs,
        before,
        old_readers,
        inode,
        held,
        indexer_epoch: 0,
    }
}

impl Recreation {
    async fn assert_recreated_once(&mut self) {
        let service = &self.service;
        eventually(|| {
            self.resyncs.get() == 1
                && service.indexer.worker().is_some()
                && service.readers.slots.iter().all(|slot| {
                    slot.worker
                        .worker()
                        .is_some_and(|worker| worker.epoch() == 2)
                })
        })
        .await;
        assert_ne!(
            std::fs::metadata(&service.db_path).unwrap().ino(),
            self.inode
        );
        assert!(self.old_readers.iter().all(|old| !old.available()));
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
                std::fs::metadata(&self.service.db_path).unwrap().ino(),
                self.inode,
                "the index file is removed while a reader connection is open"
            );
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
        assert!(!service.recreation_pending.get());
        service.close().await;
    }
}

#[tokio::test]
async fn a_corrupt_body_found_by_chat_deletion_recreates_the_index_once() {
    LocalSet::new()
        .run_until(async {
            let mut index = corrupt_index(false, false).await;
            let error = index.service.delete_chat(CHAT.into()).await.unwrap_err();
            assert_eq!(error.to_string(), SEARCH_INDEX_CORRUPT);
            index.assert_recreated_once().await;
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
            let mut index = corrupt_index(false, false).await;
            let replacement = || {
                let mut request = sync_request(CHAT, 1, marker_frames("Synthetic replacement."));
                request.transcript_view_id = "synthetic-replacement-view".into();
                request
            };
            let error = index.service.sync_chat(replacement()).await.unwrap_err();
            assert_eq!(error.to_string(), SEARCH_INDEX_CORRUPT);
            index.assert_recreated_once().await;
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
            let mut index = corrupt_index(true, false).await;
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
            index.assert_recreated_once().await;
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
                let mut index = corrupt_index(false, true).await;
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
                index.assert_recreated_once().await;
                index.assert_serves_without_another_recreation().await;
            })
            .await;
    }
}
