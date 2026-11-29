use std::{
    collections::VecDeque,
    error::Error,
    path::{Path, PathBuf},
};

use async_trait::async_trait;
use garcon_contract::chat_search::{
    ChatSearchResultMode, ChatSearchSnippetRole, TranscriptSearchAllowedChat,
    compile_chat_search_query,
};
use garcon_js::clock::ManualClock;
use tokio::{
    sync::oneshot,
    task::LocalSet,
    time::{sleep, timeout},
};

use crate::{
    query::TranscriptSearchOrder,
    reader::{ReaderSlot, ReaderWorker},
    rows::{HistoricalSearchMessageRow, SearchMessageRowInput},
    schema::{
        MAX_SAFE_ORDINAL, SearchChatStatus, SearchSyncMode, get_chat_state,
        open_search_read_database, status_counts,
    },
    worker_protocol::{ReaderEvent, ReaderFrame, ReaderRequest, ReaderSearch},
    worker_supervisor::{SearchWorker, WorkerSlot},
};

use super::*;

const CHAT: &str = "0000000000000001";
const OTHER: &str = "0000000000000002";
const VIEW: &str = "synthetic-view";

#[derive(Default)]
pub(super) struct Logs(RefCell<Vec<String>>);

impl AgentLogger for Logs {
    fn debug(&self, _: &str, _: Option<&IndexMap<String, Opaque>>) {}
    fn info(&self, _: &str, _: Option<&IndexMap<String, Opaque>>) {}
    fn error(&self, _: &str, _: Option<&IndexMap<String, Opaque>>) {}
    fn warn(&self, _: &str, fields: Option<&IndexMap<String, Opaque>>) {
        if let Some(code) = fields
            .and_then(|fields| fields.get("code"))
            .and_then(|code| code.as_str())
        {
            self.0.borrow_mut().push(code.into());
        }
    }
}

pub(super) fn directory() -> tempfile::TempDir {
    let home = PathBuf::from(std::env::var_os("HOME").unwrap());
    let root = home.join("tmp/interface");
    std::fs::create_dir_all(&root).unwrap();
    tempfile::Builder::new()
        .prefix("search-service-")
        .tempdir_in(root)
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

fn row(ordinal: u64, body: &str) -> HistoricalSearchMessageRow {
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

fn sync_request(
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
async fn streams_bounded_frames_and_publishes_durable_resync_and_disabled_statuses() {
    LocalSet::new()
        .run_until(async {
            let dir = directory();
            let service = service(dir.path(), Rc::new(Logs::default()));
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
            assert_eq!(service.status().queued_jobs, 0);
            assert!(!dir.path().join("transcript-search").exists());
            assert!(phases.borrow().contains(&TranscriptSearchPhase::Opening));
            assert!(phases.borrow().contains(&TranscriptSearchPhase::Rebuilding));
            assert!(phases.borrow().contains(&TranscriptSearchPhase::Ready));
            service.close().await;
        })
        .await;
}

#[tokio::test]
async fn resync_scope_prevents_false_ready_status() {
    LocalSet::new()
        .run_until(async {
            let dir = directory();
            let service = service(dir.path(), Rc::new(Logs::default()));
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
            service.close().await;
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
                    logger: Rc::new(Logs::default()),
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
            service.close().await;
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
            let service = service(dir.path(), Rc::new(Logs::default()));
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
            service.close().await;
        })
        .await;
}

#[tokio::test]
async fn stale_replacement_rows_are_cleaned_before_new_frames() {
    LocalSet::new()
        .run_until(async {
            let dir = directory();
            let logs = Rc::new(Logs::default());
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
            assert!(!logs.0.borrow().iter().any(|code| code.contains("TIMEOUT")));
            service.close().await;
        })
        .await;
}

#[tokio::test]
async fn short_sources_resume_at_the_durable_frontier_and_append_gaps_do_not_mark_failure() {
    LocalSet::new()
        .run_until(async {
            let dir = directory();
            let service = service(dir.path(), Rc::new(Logs::default()));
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
            service.close().await;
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
            let service = service(dir.path(), Rc::new(Logs::default()));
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
            service.close().await;
        })
        .await;
}

#[tokio::test]
async fn restart_plans_a_covered_chat_without_requesting_its_source() {
    LocalSet::new()
        .run_until(async {
            let dir = directory();
            let signal = CancellationToken::new();
            let first = service(dir.path(), Rc::new(Logs::default()));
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
            first.close().await;

            let restarted = service(dir.path(), Rc::new(Logs::default()));
            restarted.enable(&signal).await.unwrap();
            let mut covered = sync_request(CHAT, 1, vec![]);
            covered.source = Rc::new(|_| panic!("restart requested the covered source"));
            restarted.sync_chat(covered).await.unwrap();
            assert_eq!(restarted.chat_states().await.unwrap(), before);
            restarted.close().await;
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
            let service = service(dir.path(), Rc::new(Logs::default()));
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
            eventually(|| service.ingest.borrow().queued() == 2).await;
            let owner = service.clone();
            let deletion =
                tokio::task::spawn_local(async move { owner.delete_chat(OTHER.into()).await });
            eventually(|| service.ingest.borrow().queued() == 3).await;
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
            service.close().await;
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
    WorkerSlot::new(
        controlled_reader,
        ReaderRequest::Open,
        || ReaderRequest::Close,
        |event| matches!(event, ReaderEvent::Opened),
        |event| matches!(event, ReaderEvent::Closed),
    )
}

#[tokio::test]
async fn execution_timeout_and_failed_readmission_leave_the_peer_available() {
    LocalSet::new()
        .run_until(async {
            let dir = directory();
            let logs = Rc::new(Logs::default());
            let mut service = service(dir.path(), logs.clone());
            Rc::get_mut(&mut service).unwrap().readers.slots[0].worker = controlled_slot();
            let live = CancellationToken::new();
            service.enable(&live).await.unwrap();
            let original = service.readers.slots[0].worker.worker().unwrap();
            let execution = CancellationToken::new();
            let admission = CancellationToken::new();
            let mut frame = search_request(CHAT, 0, &execution);
            frame.admission_signal = Some(&admission);
            let request = service.search(frame);
            let expire = async {
                // The peer is independent while the first reader is held.
                tokio::task::yield_now().await;
                admission.cancel();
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
            assert!(!original.available());
            eventually(|| {
                logs.0
                    .borrow()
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
                logs.0
                    .borrow()
                    .iter()
                    .any(|code| code == "SEARCH_READER_RESTARTED")
            );
            service.close().await;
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
            let mut service = service(dir.path(), Rc::new(Logs::default()));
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
            service.close().await;
        })
        .await;
}

#[tokio::test]
async fn a_recreated_index_replaces_both_old_reader_connections() {
    LocalSet::new()
        .run_until(async {
            let dir = directory();
            let service = service(dir.path(), Rc::new(Logs::default()));
            let signal = CancellationToken::new();
            service.enable(&signal).await.unwrap();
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
            let resyncs = Rc::new(Cell::new(0));
            let count = resyncs.clone();
            service.set_resync_handler(Rc::new(move || {
                count.set(count.get() + 1);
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
            eventually(|| {
                resyncs.get() == 1
                    && service.readers.slots.iter().all(|slot| {
                        slot.worker
                            .worker()
                            .is_some_and(|worker| worker.epoch() == 2)
                    })
            })
            .await;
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
            service.close().await;
        })
        .await;
}

#[tokio::test]
async fn publishes_the_first_status_even_when_it_equals_the_one_it_starts_with() {
    LocalSet::new()
        .run_until(async {
            let dir = directory();
            let service = service(dir.path(), Rc::new(Logs::default()));
            let signal = CancellationToken::new();
            let published = Rc::new(RefCell::new(Vec::new()));
            let listener = published.clone();
            let _listen = service.on_status_changed(Rc::new(move |status| {
                listener.borrow_mut().push(status.clone())
            }));

            // A workspace with the feature off takes this path at startup.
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

            // An unchanged status is not published again.
            service.disable_and_delete(&signal).await.unwrap();
            sleep(Duration::from_millis(400)).await;
            assert_eq!(published.borrow().len(), 1);
        })
        .await;
}
