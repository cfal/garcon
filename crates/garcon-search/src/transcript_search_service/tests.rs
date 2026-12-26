use std::{
    cell::Cell,
    collections::VecDeque,
    error::Error,
    future::ready,
    io::Write,
    path::{Path, PathBuf},
};

use async_trait::async_trait;
use garcon_contract::chat_search::{
    ChatSearchResultMode, ChatSearchSnippetRole, TranscriptSearchAllowedChat,
    compile_chat_search_query,
};
use garcon_js::{Number, clock::ManualClock};
use serde_json::json;
use tokio::{
    sync::{mpsc, oneshot},
    task::LocalSet,
    time::{sleep, timeout},
};

use crate::{
    indexer::IndexerWorker,
    query::{SearchIndexOptions, TranscriptSearchOrder, search_transcript_index_v1},
    reader::{ReaderSlot, ReaderWorker},
    rows::{HistoricalSearchMessageRow, SearchMessageRowInput},
    schema::{
        MAX_SAFE_ORDINAL, SearchChatStatus, SearchStatusCounts, SearchSyncMode, get_chat_state,
        open_search_database, open_search_read_database, status_counts,
    },
    worker_protocol::{
        IndexerEvent, IndexerRequest, ReaderEvent, ReaderFrame, ReaderRequest, ReaderSearch,
    },
    worker_supervisor::{SearchWorker, WorkerSlot},
};

use super::*;
use garcon_test_doubles::RecordingLogger;

const CHAT: &str = "0000000000000001";
const OTHER: &str = "0000000000000002";
const VIEW: &str = "synthetic-view";

pub(super) fn directory() -> tempfile::TempDir {
    tempfile::Builder::new()
        .prefix("search-service-")
        .tempdir()
        .unwrap()
}

pub(super) fn service(path: &Path, logger: Rc<dyn AgentLogger>) -> Rc<TranscriptSearchService> {
    TranscriptSearchService::with_clock(
        TranscriptSearchServiceOptions {
            workspace_directory: path.to_owned(),
            logger,
            reader_request_timeout: None,
        },
        Rc::new(ManualClock::new(1_767_225_600_000)),
    )
}

pub(super) async fn eventually(check: impl Fn() -> bool) {
    timeout(Duration::from_secs(10), async {
        while !check() {
            sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("condition did not settle");
}

pub(super) fn row(ordinal: u64, body: &str) -> HistoricalSearchMessageRow {
    HistoricalSearchMessageRow {
        ordinal,
        row: SearchMessageRowInput {
            role: ChatSearchSnippetRole::Assistant,
            timestamp: None,
            body: body.into(),
        },
    }
}

struct Frames(VecDeque<TranscriptSearchSyncFrame>);

#[async_trait(?Send)]
impl SearchFrameSource for Frames {
    async fn next(&mut self) -> Result<Option<TranscriptSearchSyncFrame>, Box<dyn Error>> {
        Ok(self.0.pop_front())
    }
}

pub(super) fn sync_request(
    chat_id: &str,
    target_through: u64,
    frames: Vec<TranscriptSearchSyncFrame>,
) -> TranscriptSearchSyncRequest {
    TranscriptSearchSyncRequest {
        mode: SearchSyncMode::Replace,
        chat_id: chat_id.into(),
        transcript_view_id: VIEW.into(),
        expected_after_ordinal: 0,
        target_through,
        source: Rc::new(move |_| Box::new(Frames(frames.clone().into()))),
    }
}

pub(super) fn search_request<'a>(
    chat: &str,
    through: u64,
    signal: &'a CancellationToken,
) -> TranscriptSearchRequest<'a> {
    TranscriptSearchRequest {
        search: ReaderSearch {
            role: None,
            query: compile_chat_search_query("#731", None),
            order: TranscriptSearchOrder::Relevance,
            mode: ChatSearchResultMode::Page,
            offset: 0,
            limit: 20,
            snippet_limit: 2,
        },
        allowed_chats: vec![TranscriptSearchAllowedChat {
            chat_id: chat.into(),
            transcript_view_id: VIEW.into(),
            through_ordinal: through,
        }],
        admission_signal: None,
        execution_signal: signal,
    }
}

#[tokio::test]
async fn busy_role_index_build_warns_once_and_leaves_the_worker_available() {
    LocalSet::new()
        .run_until(async {
            let dir = directory();
            let logs = Rc::new(RecordingLogger::default());
            let service = service(dir.path(), logs.clone());
            service.enable(&CancellationToken::new()).await.unwrap();
            let db = rusqlite::Connection::open(&service.db_path).unwrap();
            db.execute_batch("BEGIN IMMEDIATE").unwrap();
            service.begin_resync(0).unwrap().complete().unwrap();
            eventually(|| {
                logs.codes()
                    .iter()
                    .any(|code| code == "SEARCH_ROLE_INDEX_FAILED")
            })
            .await;
            db.execute_batch("COMMIT").unwrap();
            service.begin_resync(0).unwrap().complete().unwrap();
            assert!(service.chat_states().await.unwrap().is_empty());
            assert!(!crate::schema::has_role_index(&db).unwrap());
            service.close().await.unwrap();
            assert_eq!(
                logs.codes()
                    .iter()
                    .filter(|code| *code == "SEARCH_ROLE_INDEX_FAILED")
                    .count(),
                1
            );
        })
        .await;
}

#[tokio::test]
async fn streams_bounded_frames_and_publishes_durable_resync_and_disabled_statuses() {
    LocalSet::new()
        .run_until(async {
            let dir = directory();
            let service = service(dir.path(), Rc::new(RecordingLogger::default()));
            let signal = CancellationToken::new();
            assert_eq!(service.status().updated_at, "1970-01-01T00:00:00.000Z");
            let phases = Rc::new(RefCell::new(Vec::new()));
            let listener = phases.clone();
            let _listen = service.on_status_changed(Rc::new(move |status| {
                listener.borrow_mut().push(status.phase)
            }));
            service.enable(&signal).await.unwrap();
            let stale = service.begin_resync(0).unwrap();
            let scope = service.begin_resync(1).unwrap();
            assert!(scope.complete().is_err());
            stale.fail("STALE_SCOPE");

            service
                .sync_chat(sync_request(
                    CHAT,
                    510,
                    vec![
                        TranscriptSearchSyncFrame {
                            rows: (1..=501)
                                .map(|ordinal| row(ordinal, "Synthetic PR #731."))
                                .collect(),
                            advance_to: 501,
                        },
                        TranscriptSearchSyncFrame {
                            rows: vec![],
                            advance_to: 510,
                        },
                    ],
                ))
                .await
                .unwrap();
            assert_eq!(service.chat_states().await.unwrap()[0].indexed_through, 510);
            let result = service
                .search(search_request(CHAT, 510, &signal))
                .await
                .unwrap();
            assert_eq!(result.results[0].matched_message_count, 501);
            assert_eq!(result.results[0].snippets[0].text, "Synthetic PR #731.");
            assert_eq!(service.query_stats().served, 1);

            let mut covered = sync_request(CHAT, 510, vec![]);
            covered.source = Rc::new(|_| panic!("covered plan requested a source"));
            service.sync_chat(covered).await.unwrap();
            scope.chat_settled().unwrap();
            scope.complete().unwrap();
            eventually(|| service.status().phase == TranscriptSearchPhase::Ready).await;
            assert_eq!(service.status().chats.indexed, 1);
            assert_eq!(service.status().last_error_code, None);
            assert_eq!(service.status().updated_at, "2026-01-01T00:00:00.000Z");
            service.disable_and_delete(&signal).await.unwrap();
            eventually(|| service.status().phase == TranscriptSearchPhase::Disabled).await;
            assert_eq!(service.status().chats.total, 0);
            assert_eq!(service.status().chats.indexed, 0);
            assert_eq!(service.status().chats.pending, 0);
            assert_eq!(service.status().chats.failed, 0);
            assert_eq!(service.status().queued_jobs, 0);
            assert_eq!(service.status().backlog_rows, 0);
            assert_eq!(service.status().resync, None);
            assert_eq!(service.status().active_chat, None);
            assert_eq!(service.status().last_error_code, None);
            assert!(!dir.path().join("transcript-search").exists());
            assert!(phases.borrow().contains(&TranscriptSearchPhase::Opening));
            assert!(phases.borrow().contains(&TranscriptSearchPhase::Rebuilding));
            assert!(phases.borrow().contains(&TranscriptSearchPhase::Ready));
            service.close().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn resync_scope_prevents_false_ready_status() {
    LocalSet::new()
        .run_until(async {
            let dir = directory();
            let service = service(dir.path(), Rc::new(RecordingLogger::default()));
            let signal = CancellationToken::new();
            service.enable(&signal).await.unwrap();
            let observed = Rc::new(RefCell::new(Vec::new()));
            let _listener = service.on_status_changed(Rc::new({
                let observed = observed.clone();
                move |status| observed.borrow_mut().push(status.phase)
            }));
            let scope = service.begin_resync(1).unwrap();
            service
                .sync_chat(sync_request(
                    CHAT,
                    1,
                    vec![TranscriptSearchSyncFrame {
                        rows: vec![row(1, "synthetic")],
                        advance_to: 1,
                    }],
                ))
                .await
                .unwrap();
            eventually(|| service.status().chats.indexed == 1).await;
            assert_eq!(service.status().phase, TranscriptSearchPhase::Rebuilding);
            assert!(!observed.borrow().contains(&TranscriptSearchPhase::Ready));
            assert!(matches!(
                scope.complete(),
                Err(SearchServiceError::ResyncInvariant)
            ));
            scope.chat_settled().unwrap();
            scope.complete().unwrap();
            eventually(|| service.status().phase == TranscriptSearchPhase::Ready).await;
            let status = service.status();
            assert_eq!(
                (
                    status.chats.indexed,
                    status.chats.pending,
                    status.chats.failed
                ),
                (1, 0, 0)
            );
            assert_eq!(status.backlog_rows, 0);
            assert!(status.resync.is_none());

            assert!(matches!(
                service.begin_resync(MAX_SAFE_ORDINAL + 1),
                Err(SearchServiceError::ResyncInvariant)
            ));
            let arithmetic = service.begin_resync(2).unwrap();
            arithmetic.chat_settled().unwrap();
            assert!(matches!(
                arithmetic.complete(),
                Err(SearchServiceError::ResyncInvariant)
            ));
            arithmetic.chat_settled().unwrap();
            assert!(matches!(
                arithmetic.chat_settled(),
                Err(SearchServiceError::ResyncInvariant)
            ));
            let superseding = service.begin_resync(0).unwrap();
            arithmetic.complete().unwrap();
            arithmetic.fail("STALE_SCOPE_FAILURE");
            superseding.complete().unwrap();
            eventually(|| service.status().phase == TranscriptSearchPhase::Ready).await;

            service.record_resync_failure("CATALOG_READ_FAILED");
            eventually(|| {
                service.status().last_error_code.as_deref() == Some("CATALOG_READ_FAILED")
            })
            .await;
            assert_eq!(service.status().phase, TranscriptSearchPhase::Degraded);
            service.begin_resync(0).unwrap().complete().unwrap();
            eventually(|| {
                service.status().phase == TranscriptSearchPhase::Ready
                    && service.status().last_error_code.is_none()
            })
            .await;
            service.close().await.unwrap();
        })
        .await;
}

struct HeldTail {
    frames: Frames,
    release: Option<oneshot::Receiver<()>>,
}

#[async_trait(?Send)]
impl SearchFrameSource for HeldTail {
    async fn next(&mut self) -> Result<Option<TranscriptSearchSyncFrame>, Box<dyn Error>> {
        if self.frames.0.len() == 1 {
            self.release.take().unwrap().await.unwrap();
        }
        self.frames.next().await
    }
}

#[tokio::test]
async fn status_readback_matches_a_held_mid_build_frontier() {
    LocalSet::new()
        .run_until(async {
            let dir = directory();
            let clock = Rc::new(ManualClock::new(1_767_225_600_000));
            let service = TranscriptSearchService::with_clock(
                TranscriptSearchServiceOptions {
                    workspace_directory: dir.path().to_owned(),
                    logger: Rc::new(RecordingLogger::default()),
                    reader_request_timeout: None,
                },
                clock.clone(),
            );
            let signal = CancellationToken::new();
            service.enable(&signal).await.unwrap();
            let scope = service.begin_resync(1).unwrap();
            let (release, held) = oneshot::channel();
            let mut request = sync_request(CHAT, 20, vec![]);
            let held = RefCell::new(Some(held));
            request.source = Rc::new(move |_| {
                let frames = [1_u64..=10, 11..=20]
                    .into_iter()
                    .map(|ordinals| TranscriptSearchSyncFrame {
                        advance_to: *ordinals.end(),
                        rows: ordinals.map(|ordinal| row(ordinal, "synthetic")).collect(),
                    })
                    .collect();
                Box::new(HeldTail {
                    frames: Frames(frames),
                    release: held.borrow_mut().take(),
                })
            });
            let sync = tokio::task::spawn_local({
                let service = service.clone();
                async move { service.sync_chat(request).await }
            });
            eventually(|| {
                service
                    .status()
                    .active_chat
                    .is_some_and(|chat| chat.position == 10)
            })
            .await;
            let reader = open_search_read_database(&service.db_path).unwrap();
            let durable = status_counts(&reader).unwrap();
            reader.close().unwrap();
            let status = service.status();
            assert_eq!(status.phase, TranscriptSearchPhase::Rebuilding);
            assert_eq!(
                (
                    status.chats.indexed,
                    status.chats.pending,
                    status.chats.failed,
                    status.backlog_rows
                ),
                (
                    durable.indexed,
                    durable.pending,
                    durable.failed,
                    durable.backlog_rows
                ),
            );
            let active = status.active_chat.unwrap();
            assert_eq!((active.position, active.total), (10, 20));
            clock.advance(300);
            service.note_status();
            assert_eq!(service.status().updated_at, status.updated_at);

            release.send(()).unwrap();
            sync.await.unwrap().unwrap();
            scope.chat_settled().unwrap();
            scope.complete().unwrap();
            eventually(|| service.status().phase == TranscriptSearchPhase::Ready).await;
            let status = service.status();
            assert_eq!(
                (
                    status.chats.indexed,
                    status.chats.pending,
                    status.chats.failed
                ),
                (1, 0, 0)
            );
            assert_eq!(status.backlog_rows, 0);
            assert!(status.active_chat.is_none());
            service.close().await.unwrap();
        })
        .await;
}

struct AcknowledgedFrames {
    frames: VecDeque<TranscriptSearchSyncFrame>,
    durable_through: u64,
    db_path: PathBuf,
}

#[async_trait(?Send)]
impl SearchFrameSource for AcknowledgedFrames {
    async fn next(&mut self) -> Result<Option<TranscriptSearchSyncFrame>, Box<dyn Error>> {
        let db = open_search_read_database(&self.db_path)?;
        let state = get_chat_state(&db, CHAT)?.unwrap();
        assert_eq!(state.status, SearchChatStatus::Pending);
        assert_eq!(state.indexed_through, self.durable_through);
        assert_eq!(state.target_through, 600);
        let frame = self.frames.pop_front();
        if let Some(frame) = &frame {
            self.durable_through = frame.advance_to;
        }
        Ok(frame)
    }
}

#[tokio::test]
async fn finalizes_only_after_the_target_frontier_is_acknowledged() {
    LocalSet::new()
        .run_until(async {
            let dir = directory();
            let service = service(dir.path(), Rc::new(RecordingLogger::default()));
            service.enable(&CancellationToken::new()).await.unwrap();
            let mut sync = sync_request(CHAT, 600, vec![]);
            let path = service.db_path.clone();
            sync.source = Rc::new(move |durable_through| {
                assert_eq!(durable_through, 0);
                let frames = (0..6)
                    .map(|chunk| {
                        let advance_to = (chunk + 1) * 100;
                        TranscriptSearchSyncFrame {
                            rows: ((chunk * 100 + 1)..=advance_to)
                                .map(|ordinal| row(ordinal, "synthetic"))
                                .collect(),
                            advance_to,
                        }
                    })
                    .collect();
                Box::new(AcknowledgedFrames {
                    frames,
                    durable_through,
                    db_path: path.clone(),
                })
            });
            service.sync_chat(sync).await.unwrap();
            let states = service.chat_states().await.unwrap();
            assert_eq!(states.len(), 1);
            assert_eq!(
                (
                    states[0].status,
                    states[0].indexed_through,
                    states[0].target_through
                ),
                (SearchChatStatus::Indexed, 600, 600)
            );
            service.close().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn deletion_and_replacement_erase_live_index_bytes_after_readers_release() {
    LocalSet::new().run_until(async {
        for (replace, reopen_writer) in [(true, false), (false, false), (false, true)] {
            let dir = directory();
            let logs = Rc::new(RecordingLogger::default());
            let service = service(dir.path(), logs.clone());
            service.enable(&CancellationToken::new()).await.unwrap();
            let marker = "oldpostingmarker";
            let kept = "retainedcontrolmarker";
            for (chat, body) in [(OTHER, kept), (CHAT, marker)] {
                service.sync_chat(sync_request(chat, 1, vec![TranscriptSearchSyncFrame {
                    rows: vec![row(1, body)], advance_to: 1,
                }])).await.unwrap();
            }
            let path = &service.db_path;
            let db = open_search_database(path).unwrap().db;
            assert_eq!(crate::schema::observe_wal_truncate(&db).unwrap().busy, 0);
            let pinned = db.unchecked_transaction().unwrap();
            let blob: Vec<u8> = pinned.query_row(
                "SELECT body_zstd FROM search_chunks WHERE chat_id = ?", [CHAT], |row| row.get(0),
            ).unwrap();
            let contains = |bytes: &[u8], needle: &[u8]| bytes.windows(needle.len()).any(|window| window == needle);
            let old = std::fs::read(path).unwrap();
            assert!(contains(&old, &blob) && contains(&old, marker.as_bytes()));
            if replace {
                let mut sync = sync_request(CHAT, 1, vec![TranscriptSearchSyncFrame {
                    rows: vec![row(1, "newbody")], advance_to: 1,
                }]);
                sync.transcript_view_id = "replacement".into();
                service.sync_chat(sync).await.unwrap();
            } else {
                service.delete_chat(CHAT.into()).await.unwrap();
                assert!(logs.codes().iter().any(|code| code == "SEARCH_WAL_TRUNCATE_DEFERRED"));
            }
            if reopen_writer {
                let epoch = service.indexer.worker().unwrap().epoch();
                service.indexer.retire();
                eventually(|| {
                    service
                        .indexer
                        .worker()
                        .is_some_and(|worker| worker.epoch() > epoch)
                })
                .await;
            }
            let held = std::fs::read(path).unwrap();
            assert!(contains(&held, &blob) && contains(&held, marker.as_bytes()));
            pinned.commit().unwrap();
            assert_eq!(db.query_row("SELECT COUNT(*) FROM search_chunks WHERE chat_id = ? AND transcript_view_id = ?", [CHAT, VIEW], |row| row.get::<_, i64>(0)).unwrap(), 0);
            let clean = |bytes: &[u8]| !contains(bytes, &blob) && !contains(bytes, marker.as_bytes());
            eventually(|| {
                let main = std::fs::read(path).unwrap();
                let wal = std::fs::read(path.with_extension("sqlite-wal")).unwrap();
                contains(&main, kept.as_bytes()) && clean(&main) && clean(&wal)
            }).await;
            drop(db);
            service.close().await.unwrap();
        }
    }).await;
}

#[tokio::test]
async fn stale_replacement_rows_are_cleaned_before_new_frames() {
    LocalSet::new()
        .run_until(async {
            let dir = directory();
            let logs = Rc::new(RecordingLogger::default());
            let service = service(dir.path(), logs.clone());
            service.enable(&CancellationToken::new()).await.unwrap();
            service
                .sync_chat(sync_request(
                    CHAT,
                    10_000,
                    vec![TranscriptSearchSyncFrame {
                        rows: (1..=10_000)
                            .map(|ordinal| row(ordinal, "stale marker"))
                            .collect(),
                        advance_to: 10_000,
                    }],
                ))
                .await
                .unwrap();
            let replacement_view = "replacement-view";
            let mut sync = sync_request(CHAT, 2, vec![]);
            sync.transcript_view_id = replacement_view.into();
            let path = service.db_path.clone();
            sync.source = Rc::new(move |durable_through| {
                assert_eq!(durable_through, 0);
                let db = open_search_read_database(&path).unwrap();
                let old_rows: i64 = db.query_row(
                "SELECT COUNT(*) FROM search_chunks WHERE chat_id = ? AND transcript_view_id = ?",
                [CHAT, VIEW],
                |row| row.get(0),
            ).unwrap();
                assert_eq!(old_rows, 0, "stale rows before replacement");
                Box::new(Frames(VecDeque::from([TranscriptSearchSyncFrame {
                    rows: vec![row(1, "new marker"), row(2, "new marker")],
                    advance_to: 2,
                }])))
            });
            service.sync_chat(sync).await.unwrap();
            let states = service.chat_states().await.unwrap();
            assert_eq!(states.len(), 1);
            assert_eq!(states[0].status, SearchChatStatus::Indexed);
            assert_eq!(states[0].transcript_view_id, replacement_view);
            assert!(!logs.codes().iter().any(|code| code.contains("TIMEOUT")));
            service.close().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn short_sources_resume_at_the_durable_frontier_and_append_gaps_do_not_mark_failure() {
    LocalSet::new()
        .run_until(async {
            let dir = directory();
            let service = service(dir.path(), Rc::new(RecordingLogger::default()));
            let signal = CancellationToken::new();
            service.enable(&signal).await.unwrap();
            let short = sync_request(
                CHAT,
                2,
                vec![TranscriptSearchSyncFrame {
                    rows: vec![row(1, "Synthetic #731.")],
                    advance_to: 1,
                }],
            );
            assert!(matches!(
                service.sync_chat(short).await,
                Err(SearchServiceError::Gap)
            ));
            let state = &service.chat_states().await.unwrap()[0];
            assert_eq!(
                (state.status, state.indexed_through, state.target_through),
                (SearchChatStatus::Pending, 1, 2)
            );
            assert_eq!(state.last_error_code, None);

            let mut repair = sync_request(CHAT, 2, vec![]);
            repair.source = Rc::new(|after| {
                assert_eq!(after, 1);
                Box::new(Frames(
                    [TranscriptSearchSyncFrame {
                        rows: vec![],
                        advance_to: 2,
                    }]
                    .into(),
                ))
            });
            service.sync_chat(repair).await.unwrap();

            let mut bad_append = sync_request(CHAT, 3, vec![]);
            bad_append.mode = SearchSyncMode::Append;
            bad_append.expected_after_ordinal = 1;
            assert_eq!(
                service.sync_chat(bad_append).await.unwrap_err().to_string(),
                "SEARCH_INDEX_GAP"
            );
            let state = &service.chat_states().await.unwrap()[0];
            assert_eq!(
                (state.status, state.indexed_through),
                (SearchChatStatus::Indexed, 2)
            );
            assert_eq!(state.last_error_code, None);
            service.close().await.unwrap();
        })
        .await;
}

struct HeldFailure {
    entered: Option<oneshot::Sender<()>>,
    release: Option<oneshot::Receiver<()>>,
}

#[async_trait(?Send)]
impl SearchFrameSource for HeldFailure {
    async fn next(&mut self) -> Result<Option<TranscriptSearchSyncFrame>, Box<dyn Error>> {
        self.entered.take().unwrap().send(()).unwrap();
        self.release.take().unwrap().await.unwrap();
        Err(std::io::Error::other("SYNTHETIC_SOURCE_FAILED").into())
    }
}

#[tokio::test]
async fn duplicate_jobs_fail_and_a_source_failure_does_not_stop_later_jobs() {
    LocalSet::new()
        .run_until(async {
            let dir = directory();
            let service = service(dir.path(), Rc::new(RecordingLogger::default()));
            service.enable(&CancellationToken::new()).await.unwrap();

            let (entered, entry) = oneshot::channel();
            let (release, hold) = oneshot::channel();
            let mut failing = sync_request(CHAT, 1, vec![]);
            let source = RefCell::new(Some(HeldFailure {
                entered: Some(entered),
                release: Some(hold),
            }));
            failing.source = Rc::new(move |_| Box::new(source.borrow_mut().take().unwrap()));
            let owner = service.clone();
            let first = tokio::task::spawn_local(async move { owner.sync_chat(failing).await });
            timeout(Duration::from_secs(3), entry)
                .await
                .unwrap()
                .unwrap();

            assert!(matches!(
                timeout(
                    Duration::from_secs(3),
                    service.sync_chat(sync_request(CHAT, 1, vec![]))
                )
                .await
                .expect("a duplicate is rejected without waiting for the active job"),
                Err(SearchServiceError::JobConflict)
            ));
            release.send(()).unwrap();
            assert_eq!(
                first.await.unwrap().unwrap_err().to_string(),
                "SYNTHETIC_SOURCE_FAILED"
            );
            service
                .sync_chat(sync_request(
                    OTHER,
                    1,
                    vec![TranscriptSearchSyncFrame {
                        rows: vec![row(1, "Synthetic")],
                        advance_to: 1,
                    }],
                ))
                .await
                .unwrap();
            let states = service.chat_states().await.unwrap();
            assert_eq!(states[0].chat_id, CHAT);
            assert_eq!(states[0].status, SearchChatStatus::Failed);
            assert_eq!(states[1].chat_id, OTHER);
            assert_eq!(states[1].status, SearchChatStatus::Indexed);
            eventually(|| service.status().chats.failed == 1).await;
            assert_eq!(service.status().last_error_code, None);
            service.close().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn restart_plans_a_covered_chat_without_requesting_its_source() {
    LocalSet::new()
        .run_until(async {
            let dir = directory();
            let signal = CancellationToken::new();
            let first = service(dir.path(), Rc::new(RecordingLogger::default()));
            first.enable(&signal).await.unwrap();
            first
                .sync_chat(sync_request(
                    CHAT,
                    1,
                    vec![TranscriptSearchSyncFrame {
                        rows: vec![row(1, "Synthetic")],
                        advance_to: 1,
                    }],
                ))
                .await
                .unwrap();
            let before = first.chat_states().await.unwrap();
            first.close().await.unwrap();

            let restarted = service(dir.path(), Rc::new(RecordingLogger::default()));
            restarted.enable(&signal).await.unwrap();
            let mut covered = sync_request(CHAT, 1, vec![]);
            covered.source = Rc::new(|_| panic!("restart requested the covered source"));
            restarted.sync_chat(covered).await.unwrap();
            assert_eq!(restarted.chat_states().await.unwrap(), before);
            restarted.close().await.unwrap();
        })
        .await;
}

struct VerifyDeletion {
    service: Rc<TranscriptSearchService>,
    finished: bool,
}

#[async_trait(?Send)]
impl SearchFrameSource for VerifyDeletion {
    async fn next(&mut self) -> Result<Option<TranscriptSearchSyncFrame>, Box<dyn Error>> {
        if std::mem::replace(&mut self.finished, true) {
            return Ok(None);
        }
        assert!(
            self.service
                .chat_states()
                .await
                .unwrap()
                .iter()
                .all(|state| state.chat_id != OTHER)
        );
        Ok(Some(TranscriptSearchSyncFrame {
            rows: vec![],
            advance_to: 1,
        }))
    }
}

#[tokio::test]
async fn deletion_overtakes_queued_builds_without_stealing_the_active_chat() {
    LocalSet::new()
        .run_until(async {
            let dir = directory();
            let service = service(dir.path(), Rc::new(RecordingLogger::default()));
            let signal = CancellationToken::new();
            service.enable(&signal).await.unwrap();
            service
                .sync_chat(sync_request(
                    OTHER,
                    1,
                    vec![TranscriptSearchSyncFrame {
                        rows: vec![row(1, "Synthetic")],
                        advance_to: 1,
                    }],
                ))
                .await
                .unwrap();
            let (entered, entry) = oneshot::channel();
            let (release, hold) = oneshot::channel();
            let mut failing = sync_request(CHAT, 1, vec![]);
            let source = RefCell::new(Some(HeldFailure {
                entered: Some(entered),
                release: Some(hold),
            }));
            failing.source = Rc::new(move |_| Box::new(source.borrow_mut().take().unwrap()));
            let owner = service.clone();
            let first = tokio::task::spawn_local(async move { owner.sync_chat(failing).await });
            entry.await.unwrap();
            assert!(matches!(
                service.delete_chat(CHAT.into()).await,
                Err(SearchServiceError::JobConflict)
            ));
            let mut queued = sync_request("0000000000000003", 1, vec![]);
            let owner = service.clone();
            queued.source = Rc::new(move |_| {
                Box::new(VerifyDeletion {
                    service: owner.clone(),
                    finished: false,
                })
            });
            let owner = service.clone();
            let second = tokio::task::spawn_local(async move { owner.sync_chat(queued).await });
            eventually(|| service.state.borrow().ingest.queued() == 2).await;
            let owner = service.clone();
            let deletion =
                tokio::task::spawn_local(async move { owner.delete_chat(OTHER.into()).await });
            eventually(|| service.state.borrow().ingest.queued() == 3).await;
            release.send(()).unwrap();
            assert_eq!(
                first.await.unwrap().unwrap_err().to_string(),
                "SYNTHETIC_SOURCE_FAILED"
            );
            deletion.await.unwrap().unwrap();
            second.await.unwrap().unwrap();
            let states = service.chat_states().await.unwrap();
            assert_eq!(
                states[0].last_error_code.as_deref(),
                Some("SYNTHETIC_SOURCE_FAILED")
            );
            assert_eq!(states[1].status, SearchChatStatus::Indexed);
            service.close().await.unwrap();
        })
        .await;
}

fn controlled_reader(epoch: u64) -> std::io::Result<ReaderWorker> {
    if epoch >= 3 {
        return crate::reader::spawn_reader(epoch);
    }
    SearchWorker::spawn(
        "test-reader",
        epoch,
        "SEARCH_TIMEOUT",
        move |mut rx, retired| {
            while let Some(command) = rx.blocking_recv() {
                let (reply, close) = match command.request {
                    ReaderRequest::Open(_) if epoch == 2 => (
                        Err(WorkerFailure::new("READER_INTERNAL", true).into()),
                        false,
                    ),
                    ReaderRequest::Open(_) => (Ok(ReaderEvent::Opened), false),
                    ReaderRequest::Close => (Ok(ReaderEvent::Closed), true),
                    ReaderRequest::Search(ReaderFrame::SearchStart(_)) => continue,
                    ReaderRequest::Search(ReaderFrame::SearchAllowlistChunk {
                        done: true, ..
                    }) if epoch == 1 => {
                        tokio::runtime::Builder::new_current_thread()
                            .build()
                            .unwrap()
                            .block_on(retired.cancelled());
                        break;
                    }
                    ReaderRequest::Search(_) => continue,
                };
                let _ = command.reply.send.blocking_send((command.identity, reply));
                if close {
                    break;
                }
            }
        },
    )
}

fn controlled_slot() -> ReaderSlot {
    reader_slot_with(controlled_reader)
}

fn reader_slot_with(spawn: fn(u64) -> std::io::Result<ReaderWorker>) -> ReaderSlot {
    WorkerSlot::new(
        spawn,
        ReaderRequest::Open,
        || ReaderRequest::Close,
        |event| matches!(event, ReaderEvent::Opened),
        |event| matches!(event, ReaderEvent::Closed),
    )
}

struct AdmissionProbe {
    started: mpsc::UnboundedSender<()>,
    release_first: oneshot::Receiver<()>,
}

thread_local! {
    static ADMISSION_PROBE: RefCell<Option<AdmissionProbe>> = const { RefCell::new(None) };
}

fn admission_probe_reader(epoch: u64) -> std::io::Result<ReaderWorker> {
    let AdmissionProbe {
        started,
        release_first,
    } = ADMISSION_PROBE.take().unwrap();
    SearchWorker::spawn(
        "admission-probe-reader",
        epoch,
        "SEARCH_TIMEOUT",
        move |mut rx, _| {
            let mut db = None;
            let mut next = None;
            let mut release = Some(release_first);
            while let Some(command) = rx.blocking_recv() {
                let event = match command.request {
                    ReaderRequest::Open(path) => {
                        db = Some(open_search_read_database(&path).unwrap());
                        ReaderEvent::Opened
                    }
                    ReaderRequest::Close => ReaderEvent::Closed,
                    ReaderRequest::Search(ReaderFrame::SearchStart(search)) => {
                        next = Some(search);
                        continue;
                    }
                    ReaderRequest::Search(ReaderFrame::SearchAllowlistChunk {
                        done,
                        allowed_chats,
                        ..
                    }) => {
                        assert!(done);
                        started.send(()).unwrap();
                        if let Some(first) = release.take() {
                            first.blocking_recv().unwrap();
                        }
                        let search = next.take().unwrap();
                        ReaderEvent::SearchResult(
                            search_transcript_index_v1(
                                db.as_ref().unwrap(),
                                SearchIndexOptions {
                                    role: search.role,
                                    query: &search.query,
                                    allowed_chats: &allowed_chats,
                                    order: search.order,
                                    mode: search.mode,
                                    offset: Some(Number(search.offset as f64)),
                                    limit: Some(Number(search.limit as f64)),
                                    snippet_limit: Some(Number(search.snippet_limit as f64)),
                                },
                            )
                            .unwrap(),
                        )
                    }
                };
                let close = matches!(event, ReaderEvent::Closed);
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

#[tokio::test]
async fn tlv5_search_08_svc_01_admitted_caller_cancellation_preserves_its_reader() {
    LocalSet::new()
        .run_until(async {
            let dir = directory();
            let logs = Rc::new(RecordingLogger::default());
            let mut service = service(dir.path(), logs.clone());
            let (started, mut searches) = mpsc::unbounded_channel();
            let (release, release_first) = oneshot::channel();
            ADMISSION_PROBE.set(Some(AdmissionProbe {
                started,
                release_first,
            }));
            Rc::get_mut(&mut service).unwrap().readers.slots[0].worker =
                reader_slot_with(admission_probe_reader);
            let signal = CancellationToken::new();
            service.enable(&signal).await.unwrap();
            build_marker(&service, 100).await;

            let caller = CancellationToken::new();
            let mut request = search_request(CHAT, 100, &signal);
            request.admission_signal = Some(&caller);
            let result = async {
                assert_eq!(
                    timeout(Duration::from_secs(10), searches.recv())
                        .await
                        .unwrap(),
                    Some(())
                );
                caller.cancel();
                release.send(()).unwrap();
            };
            let (reply, ()) = tokio::join!(service.search(request), result);
            assert!(matches!(reply, Err(SearchServiceError::Aborted)));
            eventually(|| service.readers.slots[0].idle()).await;
            assert_eq!(
                service
                    .search(search_request(CHAT, 100, &signal))
                    .await
                    .unwrap()
                    .results[0]
                    .chat_id,
                CHAT
            );
            assert_eq!(searches.try_recv(), Ok(()));
            assert_eq!(service.query_stats().timed_out, 0);
            assert!(
                !logs
                    .codes()
                    .iter()
                    .any(|code| code == "SEARCH_READER_RESTARTED")
            );
            service.close().await.unwrap();
        })
        .await;
}

fn interrupted_reader<const INVALID: bool>(epoch: u64) -> std::io::Result<ReaderWorker> {
    if epoch != 1 {
        return crate::reader::spawn_reader(epoch);
    }
    SearchWorker::spawn(
        "test-interrupted-reader",
        epoch,
        "SEARCH_TIMEOUT",
        |mut rx, retired| {
            while let Some(command) = rx.blocking_recv() {
                let (reply, close) = match command.request {
                    ReaderRequest::Open(_) => (Ok(ReaderEvent::Opened), false),
                    ReaderRequest::Close => (Ok(ReaderEvent::Closed), true),
                    ReaderRequest::Search(ReaderFrame::SearchAllowlistChunk {
                        done: true, ..
                    }) => {
                        if !INVALID {
                            tokio::runtime::Builder::new_current_thread()
                                .build()
                                .unwrap()
                                .block_on(retired.cancelled());
                            break;
                        }
                        (Err(WorkerError::InvalidMessage), false)
                    }
                    ReaderRequest::Search(_) => continue,
                };
                let _ = command.reply.send.blocking_send((command.identity, reply));
                if close {
                    break;
                }
            }
        },
    )
}

async fn build_marker(service: &Rc<TranscriptSearchService>, through: u64) {
    service
        .sync_chat(sync_request(
            CHAT,
            through,
            vec![TranscriptSearchSyncFrame {
                rows: (1..=through)
                    .map(|ordinal| row(ordinal, "Synthetic marker #731"))
                    .collect(),
                advance_to: through,
            }],
        ))
        .await
        .unwrap();
}

#[tokio::test]
async fn tlv5_search_08_svc_05_one_reader_continues_while_its_peer_is_replaced() {
    LocalSet::new()
        .run_until(async {
            let dir = directory();
            let logs = Rc::new(RecordingLogger::default());
            let mut service = service(dir.path(), logs.clone());
            Rc::get_mut(&mut service).unwrap().readers.slots[0].worker =
                reader_slot_with(interrupted_reader::<true>);
            let signal = CancellationToken::new();
            service.enable(&signal).await.unwrap();
            build_marker(&service, 20).await;
            let [first, peer] = &service.readers.slots;
            let failure = service.search(search_request(CHAT, 20, &signal)).await;
            assert!(
                matches!(
                    failure,
                    Err(SearchServiceError::Worker(WorkerError::InvalidMessage))
                ),
                "{failure:?}"
            );
            assert!(first.worker.worker().is_none());
            assert_eq!(peer.worker.worker().unwrap().epoch(), 1);
            assert_eq!(
                service
                    .search(search_request(CHAT, 20, &signal))
                    .await
                    .unwrap()
                    .results[0]
                    .chat_id,
                CHAT
            );

            eventually(|| {
                logs.codes()
                    .iter()
                    .any(|code| code == "SEARCH_READER_RESTARTED")
            })
            .await;
            assert_eq!(first.worker.worker().unwrap().epoch(), 2);
            assert_eq!(peer.worker.worker().unwrap().epoch(), 1);
            assert_eq!(
                service
                    .search(search_request(CHAT, 20, &signal))
                    .await
                    .unwrap()
                    .results[0]
                    .chat_id,
                CHAT
            );
            service.close().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn tlv5_search_08_svc_07_deadline_preserves_its_reader() {
    LocalSet::new()
        .run_until(async {
            let dir = directory();
            let logs = Rc::new(RecordingLogger::default());
            let mut service = service(dir.path(), logs.clone());
            let service_ref = Rc::get_mut(&mut service).unwrap();
            let deadline = Duration::from_secs(4);
            service_ref.reader_request_timeout = deadline;
            service_ref.reader_cancellation_grace = Duration::from_secs(60);
            let (started, mut searches) = mpsc::unbounded_channel();
            let (release, release_first) = oneshot::channel();
            ADMISSION_PROBE.set(Some(AdmissionProbe {
                started,
                release_first,
            }));
            service_ref.readers.slots[0].worker = reader_slot_with(admission_probe_reader);
            let signal = CancellationToken::new();
            service.enable(&signal).await.unwrap();
            let scope = service.begin_resync(1).unwrap();
            build_marker(&service, 20).await;
            scope.chat_settled().unwrap();
            scope.complete().unwrap();
            eventually(|| service.status().phase == TranscriptSearchPhase::Ready).await;
            let mut request = search_request(CHAT, 20, &signal);
            let private_query = "syntheticquerysentinel phrase";
            request.search.query =
                compile_chat_search_query(&format!("\"{private_query}\" #731"), None);
            tokio::time::pause();
            let mut stalled = std::pin::pin!(service.search(request));
            tokio::select! { biased;
                _ = &mut stalled => panic!("stalled reader settled before its deadline"),
                () = ready(()) => {},
            }
            searches.recv().await.unwrap();
            tokio::time::advance(deadline).await;
            assert_eq!(stalled.await.unwrap_err().to_string(), "SEARCH_TIMEOUT");
            assert_eq!(service.status().phase, TranscriptSearchPhase::Ready);
            tokio::time::resume();
            assert_eq!(service.query_stats().timed_out, 1);
            {
                let warnings = logs.timeouts();
                let [(message, fields)] = warnings.as_slice() else {
                    panic!("expected one timeout diagnostic, got {warnings:?}");
                };
                assert_eq!(message, "Transcript search query timeout");
                let mut fields = fields.clone();
                for key in ["admissionMs", "framingMs", "executeMs"] {
                    assert!(
                        fields
                            .shift_remove(key)
                            .and_then(|value| value.as_f64())
                            .is_some_and(|ms| ms.is_finite() && ms >= 0.0),
                        "{key}"
                    );
                }
                assert_eq!(
                    serde_json::to_value(fields).unwrap(),
                    json!({
                        "code":"SEARCH_TIMEOUT", "allowedChatCount":1.0, "clauseCount":2.0,
                        "phraseClauseCount":1.0, "literalClauseCount":1.0,
                        "order":"relevance", "offset":0.0, "limit":20.0,
                    })
                );
            }
            let [first, peer] = &service.readers.slots;

            assert_eq!(first.worker.worker().unwrap().epoch(), 1);
            assert_eq!(peer.worker.worker().unwrap().epoch(), 1);
            assert_eq!(
                service
                    .search(search_request(CHAT, 20, &signal))
                    .await
                    .unwrap()
                    .results[0]
                    .chat_id,
                CHAT
            );
            assert!(searches.try_recv().is_err());
            release.send(()).unwrap();
            eventually(|| first.idle()).await;
            service
                .search(search_request(CHAT, 20, &signal))
                .await
                .unwrap();
            assert_eq!(searches.try_recv(), Ok(()));
            service.close().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn a_stale_cancellation_does_not_retire_the_replacement_reader() {
    LocalSet::new()
        .run_until(async {
            let dir = directory();
            let mut service = service(dir.path(), Rc::new(RecordingLogger::default()));
            Rc::get_mut(&mut service).unwrap().readers.slots[0].worker =
                reader_slot_with(interrupted_reader::<false>);
            let signal = CancellationToken::new();
            service.enable(&signal).await.unwrap();

            let execution = CancellationToken::new();
            let mut stalled = std::pin::pin!(service.search(search_request(CHAT, 1, &execution)));
            tokio::select! { biased;
                _ = &mut stalled => panic!("stalled reader settled before replacement"),
                () = ready(()) => {},
            }
            service.quarantine_reader(0);
            let first = &service.readers.slots[0].worker;
            eventually(|| first.worker().is_some_and(|worker| worker.epoch() == 2)).await;

            execution.cancel();
            assert!(matches!(stalled.await, Err(SearchServiceError::Timeout)));
            assert_eq!(service.query_stats().timed_out, 1);
            assert_eq!(first.worker().unwrap().epoch(), 2);
            service.close().await.unwrap();
        })
        .await;
}

fn recording_deletion_indexer(epoch: u64) -> std::io::Result<IndexerWorker> {
    SearchWorker::spawn(
        "test-deletion-indexer",
        epoch,
        "WORKER_TIMEOUT",
        |mut rx, _| {
            let mut trace = None;
            while let Some(command) = rx.blocking_recv() {
                let (reply, entry) = match command.request {
                    IndexerRequest::Open(path) => {
                        let db = open_search_database(&path).unwrap();
                        trace = Some(std::fs::File::create(path.with_extension("trace")).unwrap());
                        (
                            IndexerEvent::Opened {
                                recreated: db.recreated,
                            },
                            None,
                        )
                    }
                    IndexerRequest::StatusSnapshot => (
                        IndexerEvent::Status {
                            counts: SearchStatusCounts {
                                indexed: 0,
                                pending: 0,
                                failed: 0,
                                backlog_rows: 0,
                            },
                        },
                        None,
                    ),
                    IndexerRequest::DeleteChat { chat_id } => {
                        assert_eq!(chat_id, CHAT);
                        (IndexerEvent::Ack, Some("delete-chat"))
                    }
                    IndexerRequest::Checkpoint => (
                        IndexerEvent::CheckpointComplete { busy: 0 },
                        Some("checkpoint"),
                    ),
                    IndexerRequest::Maintenance => (IndexerEvent::Ack, Some("maintenance")),
                    IndexerRequest::Close => (IndexerEvent::Closed, None),
                    other => panic!("unexpected indexer request: {other:?}"),
                };
                let closed = reply == IndexerEvent::Closed;
                if let Some(entry) = entry {
                    writeln!(trace.as_mut().unwrap(), "{entry}").unwrap();
                }
                let _ = command
                    .reply
                    .send
                    .blocking_send((command.identity, Ok(reply)));
                if closed {
                    break;
                }
            }
        },
    )
}

#[tokio::test]
async fn tlv5_search_07_svc_05_deletion_sequences_bounded_maintenance_after_checkpoint() {
    LocalSet::new()
        .run_until(async {
            let dir = directory();
            let logs = Rc::new(RecordingLogger::default());
            let mut service = service(dir.path(), logs.clone());
            Rc::get_mut(&mut service).unwrap().indexer = WorkerSlot::new(
                recording_deletion_indexer,
                IndexerRequest::Open,
                || IndexerRequest::Close,
                |event| matches!(event, IndexerEvent::Opened { .. }),
                |event| matches!(event, IndexerEvent::Closed),
            );
            service.enable(&CancellationToken::new()).await.unwrap();
            timeout(Duration::from_secs(10), service.delete_chat(CHAT.into()))
                .await
                .unwrap()
                .unwrap();
            let trace = std::fs::read_to_string(service.db_path.with_extension("trace")).unwrap();
            assert_eq!(
                trace,
                "delete-chat\ncheckpoint\nmaintenance\nmaintenance\nmaintenance\nmaintenance\n"
            );
            assert!(
                !logs
                    .codes()
                    .iter()
                    .any(|code| code.contains("TIMEOUT") || code.contains("RESTARTED"))
            );
            service.close().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn tlv5_search_07_svc_06_fragmented_churn_keeps_ingest_slices_bounded() {
    LocalSet::new()
        .run_until(async {
            let dir = directory();
            let logs = Rc::new(RecordingLogger::default());
            let service = service(dir.path(), logs.clone());
            let signal = CancellationToken::new();
            service.enable(&signal).await.unwrap();
            for cycle in 0..200 {
                if cycle > 0 {
                    service.delete_chat(CHAT.into()).await.unwrap();
                }
                let view = format!("view-fragmented-{cycle}");
                let mut sync = sync_request(
                    CHAT,
                    64,
                    vec![TranscriptSearchSyncFrame {
                        rows: (1..=64)
                            .map(|ordinal| row(ordinal, "Synthetic fragmented marker #731"))
                            .collect(),
                        advance_to: 64,
                    }],
                );
                sync.transcript_view_id.clone_from(&view);
                timeout(Duration::from_secs(2), service.sync_chat(sync))
                    .await
                    .unwrap_or_else(|_| {
                        panic!("ingest cycle {cycle} exceeded its two second budget")
                    })
                    .unwrap();
                if cycle % 20 == 19 {
                    let mut request = search_request(CHAT, 64, &signal);
                    request.allowed_chats[0]
                        .transcript_view_id
                        .clone_from(&view);
                    let result = service.search(request).await.unwrap();
                    assert_eq!(result.results.len(), 1);
                    assert_eq!(result.results[0].chat_id, CHAT);
                    assert_eq!(result.results[0].transcript_view_id, view);
                    assert_eq!(result.results[0].matched_message_count, 64);
                }
            }
            assert!(
                !logs
                    .codes()
                    .iter()
                    .any(|code| code.contains("TIMEOUT") || code.contains("RESTARTED"))
            );
            service.close().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn execution_timeout_and_failed_readmission_leave_the_peer_available() {
    LocalSet::new()
        .run_until(async {
            let dir = directory();
            let logs = Rc::new(RecordingLogger::default());
            let mut service = service(dir.path(), logs.clone());
            Rc::get_mut(&mut service).unwrap().readers.slots[0].worker = controlled_slot();
            let live = CancellationToken::new();
            service.enable(&live).await.unwrap();
            let original = service.readers.slots[0].worker.worker().unwrap();
            let execution = CancellationToken::new();
            let frame = search_request(CHAT, 0, &execution);
            let request = service.search(frame);
            let expire = async {
                tokio::task::yield_now().await;
                assert_eq!(
                    service
                        .search(search_request(OTHER, 0, &live))
                        .await
                        .unwrap()
                        .page
                        .total,
                    0
                );
                assert!(original.available());
                execution.cancel();
            };
            let (failure, ()) = tokio::join!(request, expire);
            assert!(matches!(failure, Err(SearchServiceError::Timeout)));
            assert!(original.available());
            assert!(!service.readers.slots[0].idle());
            eventually(|| {
                logs.codes()
                    .iter()
                    .any(|code| code == "SEARCH_READER_RESTART_FAILED")
            })
            .await;
            assert!(service.readers.slots[0].worker.worker().is_none());
            assert_eq!(
                service
                    .search(search_request(OTHER, 0, &live))
                    .await
                    .unwrap()
                    .page
                    .total,
                0
            );
            eventually(|| {
                service.readers.slots[0]
                    .worker
                    .worker()
                    .is_some_and(|worker| worker.epoch() == 3)
            })
            .await;
            assert_eq!(
                service
                    .search(search_request(CHAT, 0, &live))
                    .await
                    .unwrap()
                    .page
                    .total,
                0
            );
            assert_eq!(service.query_stats().timed_out, 1);
            assert!(
                logs.codes()
                    .iter()
                    .any(|code| code == "SEARCH_READER_RESTARTED")
            );
            service.close().await.unwrap();
        })
        .await;
}

fn held_readmission(epoch: u64) -> std::io::Result<ReaderWorker> {
    if epoch == 1 {
        return crate::reader::spawn_reader(epoch);
    }
    SearchWorker::spawn(
        "held-readmission",
        epoch,
        "SEARCH_TIMEOUT",
        move |mut rx, retired| {
            if let Some(command) = rx.blocking_recv() {
                assert!(matches!(command.request, ReaderRequest::Open(_)));
                tokio::runtime::Builder::new_current_thread()
                    .build()
                    .unwrap()
                    .block_on(retired.cancelled());
            }
        },
    )
}

#[tokio::test]
async fn disable_waits_for_a_readmission_in_flight_before_deleting_the_index() {
    LocalSet::new()
        .run_until(async {
            let dir = directory();
            let mut service = service(dir.path(), Rc::new(RecordingLogger::default()));
            Rc::get_mut(&mut service).unwrap().readers.slots[0].worker = WorkerSlot::new(
                held_readmission,
                ReaderRequest::Open,
                || ReaderRequest::Close,
                |event| matches!(event, ReaderEvent::Opened),
                |event| matches!(event, ReaderEvent::Closed),
            );
            let signal = CancellationToken::new();
            service.enable(&signal).await.unwrap();
            service.quarantine_reader(0);
            eventually(|| {
                service.readers.slots[0]
                    .worker
                    .current_worker()
                    .is_some_and(|worker| worker.epoch() == 2)
            })
            .await;
            let pending = service.readers.slots[0].worker.current_worker().unwrap();
            assert!(service.readers.slots[0].worker.worker().is_none());
            service.disable_and_delete(&signal).await.unwrap();
            assert!(service.readers.slots[0].worker.current_worker().is_none());
            assert!(!pending.available());
            assert!(!service.db_path.exists());
            service.close().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn a_recreated_index_replaces_both_old_reader_connections() {
    LocalSet::new()
        .run_until(async {
            let dir = directory();
            let service = service(dir.path(), Rc::new(RecordingLogger::default()));
            let signal = CancellationToken::new();
            service.enable(&signal).await.unwrap();
            let initial = service.begin_resync(1).unwrap();
            service
                .sync_chat(sync_request(
                    CHAT,
                    1,
                    vec![TranscriptSearchSyncFrame {
                        rows: vec![row(1, "Synthetic #731.")],
                        advance_to: 1,
                    }],
                ))
                .await
                .unwrap();
            initial.chat_settled().unwrap();
            initial.complete().unwrap();
            eventually(|| service.status().phase == TranscriptSearchPhase::Ready).await;
            assert_eq!(service.status().chats.indexed, 1);

            let observed = Rc::new(RefCell::new(Vec::new()));
            let statuses = observed.clone();
            let _listener = service.on_status_changed(Rc::new(move |status| {
                statuses
                    .borrow_mut()
                    .push((status.phase, status.chats.indexed));
            }));
            let resync_entry = Rc::new(RefCell::new(None));
            let entry = resync_entry.clone();
            service.set_resync_handler(Rc::new(move || {
                entry.replace(Some(observed.borrow().clone()));
                Box::pin(async { Ok(()) })
            }));
            let old_readers = service
                .readers
                .slots
                .each_ref()
                .map(|slot| slot.worker.worker().unwrap());
            {
                let broken = rusqlite::Connection::open(&service.db_path).unwrap();
                broken
                    .execute_batch("DROP TRIGGER search_chunks_ad")
                    .unwrap();
            }
            service.indexer.retire();
            eventually(|| resync_entry.borrow().is_some()).await;
            let statuses = resync_entry.take().unwrap();
            assert_eq!(
                statuses.first(),
                Some(&(TranscriptSearchPhase::Degraded, 1)),
                "recreated index must first publish Degraded with the previous database's count: {statuses:?}",
            );
            assert!(
                !statuses
                    .iter()
                    .any(|(phase, _)| *phase == TranscriptSearchPhase::Ready),
                "recreated index must not publish Ready with the previous database's count: {statuses:?}",
            );
            eventually(|| {
                service.status().chats.indexed == 0
                    && service.readers.slots.iter().all(|slot| {
                        slot.worker
                            .worker()
                            .is_some_and(|worker| worker.epoch() == 2)
                    })
            })
            .await;
            assert_eq!(service.status().phase, TranscriptSearchPhase::Degraded);
            assert_eq!(service.status().chats.unindexed, 1);
            assert!(old_readers.iter().all(|old| !old.available()));
            assert!(service.chat_states().await.unwrap().is_empty());
            assert_eq!(
                service
                    .search(search_request(CHAT, 1, &signal))
                    .await
                    .unwrap()
                    .page
                    .total,
                0
            );
            let rebuild = service.begin_resync(1).unwrap();
            service
                .sync_chat(sync_request(
                    CHAT,
                    1,
                    vec![TranscriptSearchSyncFrame {
                        rows: vec![row(1, "Synthetic replacement.")],
                        advance_to: 1,
                    }],
                ))
                .await
                .unwrap();
            rebuild.chat_settled().unwrap();
            rebuild.complete().unwrap();
            eventually(|| service.status().phase == TranscriptSearchPhase::Ready).await;
            assert_eq!(service.status().chats.indexed, 1);
            service.close().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn publishes_the_first_status_even_when_it_equals_the_one_it_starts_with() {
    LocalSet::new()
        .run_until(async {
            let dir = directory();
            let service = service(dir.path(), Rc::new(RecordingLogger::default()));
            let signal = CancellationToken::new();
            let published = Rc::new(RefCell::new(Vec::new()));
            let listener = published.clone();
            let _listen = service.on_status_changed(Rc::new(move |status| {
                listener.borrow_mut().push(status.clone())
            }));

            service.disable_and_delete(&signal).await.unwrap();
            assert!(
                published.borrow().is_empty(),
                "the first status waits for the coalescing timer"
            );
            eventually(|| !published.borrow().is_empty()).await;
            {
                let statuses = published.borrow();
                assert_eq!(statuses.len(), 1);
                assert_eq!(statuses[0].phase, TranscriptSearchPhase::Disabled);
                assert_ne!(statuses[0].updated_at, "1970-01-01T00:00:00.000Z");
            }

            service.disable_and_delete(&signal).await.unwrap();
            sleep(Duration::from_millis(400)).await;
            assert_eq!(published.borrow().len(), 1);
        })
        .await;
}

#[tokio::test]
async fn a_resync_panic_keeps_supervising_the_restarted_indexer() {
    use garcon_base::panic_containment::test_fault;

    const FAULT: &str = "search.test.resync";
    LocalSet::new()
        .run_until(async {
            let dir = directory();
            let logs = Rc::new(RecordingLogger::default());
            let service = service(dir.path(), logs.clone());
            let signal = CancellationToken::new();
            service.enable(&signal).await.unwrap();
            let resyncs = Rc::new(Cell::new(0));
            let count = resyncs.clone();
            service.set_resync_handler(Rc::new(move || {
                count.set(count.get() + 1);
                test_fault::maybe_panic(FAULT);
                Box::pin(async { Ok(()) })
            }));
            {
                let _fault = test_fault::arm_once(FAULT);
                service.indexer.retire();
                eventually(|| resyncs.get() == 1).await;
            }
            let failures = || {
                logs.codes()
                    .iter()
                    .filter(|code| *code == "SEARCH_INDEXER_RESTART_FAILED")
                    .count()
            };
            assert_eq!(failures(), 1);
            service.indexer.retire();
            eventually(|| resyncs.get() == 2 && service.indexer.worker().is_some()).await;
            assert_eq!(failures(), 1);
            service
                .sync_chat(sync_request(
                    CHAT,
                    1,
                    vec![TranscriptSearchSyncFrame {
                        rows: vec![row(1, "Synthetic #731.")],
                        advance_to: 1,
                    }],
                ))
                .await
                .unwrap();
            let found = service
                .search(search_request(CHAT, 1, &signal))
                .await
                .unwrap();
            assert_eq!(found.page.total, 1);
            service.close().await.unwrap();
        })
        .await;
}

struct PanicsAfterFirstFrame(Option<TranscriptSearchSyncFrame>);

#[async_trait(?Send)]
impl SearchFrameSource for PanicsAfterFirstFrame {
    async fn next(&mut self) -> Result<Option<TranscriptSearchSyncFrame>, Box<dyn Error>> {
        match self.0.take() {
            Some(frame) => Ok(Some(frame)),
            None => panic!("Synthetic frame source panic"),
        }
    }
}

#[tokio::test]
async fn a_panicked_ingest_job_fails_alone_and_the_queue_drains() {
    LocalSet::new()
        .run_until(async {
            let dir = directory();
            let service = service(dir.path(), Rc::new(RecordingLogger::default()));
            let signal = CancellationToken::new();
            service.enable(&signal).await.unwrap();
            let mut panicking = sync_request(CHAT, 2, Vec::new());
            panicking.source = Rc::new(|_| {
                Box::new(PanicsAfterFirstFrame(Some(TranscriptSearchSyncFrame {
                    rows: vec![row(1, "Synthetic #731.")],
                    advance_to: 1,
                })))
            });
            let following = sync_request(
                OTHER,
                1,
                vec![TranscriptSearchSyncFrame {
                    rows: vec![row(1, "Synthetic #731.")],
                    advance_to: 1,
                }],
            );
            let (first, second) =
                tokio::join!(service.sync_chat(panicking), service.sync_chat(following));
            assert!(matches!(first, Err(SearchServiceError::Unavailable)));
            second.unwrap();
            assert_eq!(service.state.borrow().ingest.queued(), 0);
            assert!(service.state.borrow().ingest.progress.is_none());
            let states = service.chat_states().await.unwrap();
            let state = states.iter().find(|state| state.chat_id == CHAT).unwrap();
            assert_eq!(state.indexed_through, 1);
            assert_eq!(state.status, SearchChatStatus::Failed);
            assert_eq!(
                state.last_error_code.as_deref(),
                Some("SEARCH_INDEX_UNAVAILABLE")
            );

            let resumed_after = Rc::new(Cell::new(None));
            let mut retry = sync_request(CHAT, 2, Vec::new());
            retry.source = Rc::new({
                let resumed_after = resumed_after.clone();
                move |after| {
                    resumed_after.set(Some(after));
                    Box::new(Frames(VecDeque::from([TranscriptSearchSyncFrame {
                        rows: vec![row(2, "Synthetic follow-up.")],
                        advance_to: 2,
                    }])))
                }
            });
            service.sync_chat(retry).await.unwrap();
            assert_eq!(resumed_after.get(), Some(1));
            let found = service
                .search(search_request(CHAT, 2, &signal))
                .await
                .unwrap();
            assert_eq!(found.page.total, 1);
            service.close().await.unwrap();
        })
        .await;
}

struct HeldSource {
    entered: Option<oneshot::Sender<()>>,
    release: Option<oneshot::Receiver<()>>,
}

#[async_trait(?Send)]
impl SearchFrameSource for HeldSource {
    async fn next(&mut self) -> Result<Option<TranscriptSearchSyncFrame>, Box<dyn Error>> {
        if let Some(entered) = self.entered.take() {
            let _ = entered.send(());
        }
        if let Some(release) = self.release.take() {
            let _ = release.await;
        }
        Ok(None)
    }
}

#[tokio::test]
async fn a_dropped_ingest_drain_releases_its_claims() {
    let dir = directory();
    let service = service(dir.path(), Rc::new(RecordingLogger::default()));
    let signal = CancellationToken::new();
    let first = LocalSet::new();
    let _release = first
        .run_until(async {
            service.enable(&signal).await.unwrap();
            let (entered, at_source) = oneshot::channel();
            let (release, held) = oneshot::channel();
            let held = RefCell::new(Some((entered, held)));
            let mut request = sync_request(CHAT, 1, Vec::new());
            request.source = Rc::new(move |_| {
                let (entered, release) = held.borrow_mut().take().unwrap();
                Box::new(HeldSource {
                    entered: Some(entered),
                    release: Some(release),
                })
            });
            tokio::task::spawn_local({
                let service = service.clone();
                async move { service.sync_chat(request).await }
            });
            at_source.await.unwrap();
            assert_eq!(service.state.borrow().ingest.queued(), 1);
            release
        })
        .await;
    drop(first);
    assert_eq!(service.state.borrow().ingest.queued(), 0);
    assert!(service.state.borrow().ingest.progress.is_none());

    LocalSet::new()
        .run_until(async {
            service
                .sync_chat(sync_request(
                    CHAT,
                    1,
                    vec![TranscriptSearchSyncFrame {
                        rows: vec![row(1, "Synthetic #731.")],
                        advance_to: 1,
                    }],
                ))
                .await
                .unwrap();
            service.close().await.unwrap();
        })
        .await;
}

pub(super) trait SearchLogs {
    fn codes(&self) -> Vec<String>;
    fn timeouts(&self) -> Vec<(String, serde_json::Map<String, Value>)>;
}

impl SearchLogs for RecordingLogger {
    fn codes(&self) -> Vec<String> {
        self.warnings()
            .into_iter()
            .filter_map(|(_, fields)| fields["code"].as_str().map(str::to_owned))
            .collect()
    }

    fn timeouts(&self) -> Vec<(String, serde_json::Map<String, Value>)> {
        self.warnings()
            .into_iter()
            .filter(|(_, fields)| fields["code"] == "SEARCH_TIMEOUT")
            .map(|(message, fields)| (message, fields.as_object().cloned().unwrap_or_default()))
            .collect()
    }
}

mod recreation;

#[test]
fn replacing_the_resync_handler_allows_cleanup_to_reenter_search() {
    let dir = directory();
    let service = service(dir.path(), Rc::new(RecordingLogger::default()));
    let weak = Rc::downgrade(&service);
    let observed = Rc::new(Cell::new(false));
    let called = observed.clone();
    let cleanup = garcon_base::subscription::Subscription::new(move || {
        let service = weak.upgrade().unwrap();
        assert!(
            service.state.try_borrow_mut().is_ok(),
            "handler replacement retained the search borrow"
        );
        assert!(service.state.borrow().resync_handler.is_some());
        service.set_resync_handler(Rc::new(|| Box::pin(ready(Ok(())))));
        called.set(true);
    });
    service.set_resync_handler(Rc::new(move || {
        let _guard = &cleanup;
        Box::pin(ready(Ok(())))
    }));
    service.set_resync_handler(Rc::new(|| Box::pin(ready(Ok(())))));
    assert!(observed.get());
}

#[tokio::test]
async fn dropping_a_pending_search_outside_the_local_set_releases_its_reader() {
    let local = LocalSet::new();
    let dir = directory();
    let mut service = service(dir.path(), Rc::new(RecordingLogger::default()));
    let (started, mut searches) = mpsc::unbounded_channel();
    let (release, release_first) = oneshot::channel();
    ADMISSION_PROBE.set(Some(AdmissionProbe {
        started,
        release_first,
    }));
    Rc::get_mut(&mut service).unwrap().readers.slots[0].worker =
        reader_slot_with(admission_probe_reader);
    let signal = CancellationToken::new();
    local.run_until(service.enable(&signal)).await.unwrap();
    let mut search = Box::pin(service.search(search_request(CHAT, 0, &signal)));
    local
        .run_until(async {
            tokio::select! {
                _ = &mut search => panic!("reader did not stall"),
                started = searches.recv() => assert_eq!(started, Some(())),
            }
        })
        .await;
    drop(search);
    release.send(()).unwrap();
    local
        .run_until(async {
            eventually(|| service.readers.slots[0].idle()).await;
            service
                .search(search_request(OTHER, 0, &signal))
                .await
                .unwrap();
            assert_eq!(searches.try_recv(), Ok(()));
            service.close().await.unwrap();
        })
        .await;
}
