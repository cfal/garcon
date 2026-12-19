use std::{
    collections::{HashSet, VecDeque},
    error::Error,
    rc::{Rc, Weak},
};

use async_trait::async_trait;
use garcon_base::{
    event_loop::microtask_hop,
    panic_containment::{contain_future, test_fault},
};
use garcon_contract::chat_search::TranscriptSearchActiveChat;
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

use crate::{
    indexer::IndexerWorker,
    rows::HistoricalSearchMessageRow,
    schema::{
        SEARCH_INDEX_CORRUPT, SEARCH_INGEST_ROW_MAX_BYTES, SearchChatState, SearchSyncMode,
        is_search_error_code,
    },
    worker_protocol::{
        ChatStateCursor, IndexerEvent, IndexerRequest, MAX_FRAME_BYTES, MAX_ROWS_PER_FRAME,
        WorkerFailure, json_byte_len, valid_state_page,
    },
    worker_supervisor::{Response, WorkerSession},
};

use super::{
    REQUEST_TIMEOUT, SearchResult, SearchServiceError, TranscriptSearchService,
    lifecycle::IndexRecreation,
};

#[cfg(test)]
mod tests;

const STATE_PAGE_ACCEPTED: &str = "search.state.page.accepted";
const MAINTENANCE_PASSES: usize = 4;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TranscriptSearchSyncFrame {
    pub rows: Vec<HistoricalSearchMessageRow>,
    pub advance_to: u64,
}

#[async_trait(?Send)]
pub trait SearchFrameSource {
    async fn next(&mut self) -> Result<Option<TranscriptSearchSyncFrame>, Box<dyn Error>>;
}

pub struct TranscriptSearchSyncRequest {
    pub mode: SearchSyncMode,
    pub chat_id: String,
    pub transcript_view_id: String,
    pub expected_after_ordinal: u64,
    pub target_through: u64,
    pub source: Rc<dyn Fn(u64) -> Box<dyn SearchFrameSource>>,
}

enum Work {
    Build(TranscriptSearchSyncRequest),
    Delete(String),
    Prune(String, Rc<dyn Fn(&str) -> bool>),
    MarkFailed {
        chat_id: String,
        transcript_view_id: String,
        error_code: String,
    },
}

impl Work {
    fn chat_id(&self) -> &str {
        match self {
            Self::Build(request) => &request.chat_id,
            Self::Delete(id) | Self::Prune(id, _) => id,
            Self::MarkFailed { chat_id, .. } => chat_id,
        }
    }
}

struct Job {
    work: Work,
    answer: oneshot::Sender<SearchResult<()>>,
}

#[derive(Default)]
pub(super) struct Ingest {
    urgent: VecDeque<Job>,
    builds: VecDeque<Job>,
    chats: HashSet<String>,
    active: bool,
    pub(super) progress: Option<TranscriptSearchActiveChat>,
}

struct DrainGuard {
    service: Option<Weak<TranscriptSearchService>>,
    chat: Option<String>,
}

impl DrainGuard {
    fn claim(service: &Rc<TranscriptSearchService>, job: &Job) -> Self {
        Self {
            service: Some(Rc::downgrade(service)),
            chat: Some(job.work.chat_id().to_owned()),
        }
    }

    fn track(&mut self, job: Option<&Job>) {
        self.chat = job.map(|job| job.work.chat_id().to_owned());
    }

    fn disarm(mut self) {
        self.service = None;
    }
}

impl Drop for DrainGuard {
    fn drop(&mut self) {
        let Some(service) = self.service.take().and_then(|service| service.upgrade()) else {
            return;
        };
        if let Ok(mut state) = service.state.try_borrow_mut() {
            let ingest = &mut state.ingest;
            if let Some(chat) = self.chat.take() {
                ingest.chats.remove(&chat);
            }
            ingest.progress = None;
            ingest.active = false;
        }
    }
}

impl Ingest {
    pub(super) fn queued(&self) -> usize {
        self.urgent.len() + self.builds.len() + usize::from(self.active)
    }

    fn next(&mut self) -> Option<Job> {
        let next = self.urgent.pop_front().or_else(|| self.builds.pop_front());
        self.active = next.is_some();
        next
    }
}

#[derive(Clone)]
pub struct SearchIndexGeneration {
    epoch: u64,
    lifetime: CancellationToken,
}

impl SearchIndexGeneration {
    pub fn current(&self, service: &TranscriptSearchService) -> bool {
        !self.lifetime.is_cancelled()
            && service
                .admitted_indexer()
                .is_ok_and(|worker| worker.epoch() == self.epoch)
    }
}

fn accept_page(
    states: &mut Vec<SearchChatState>,
    previous_generation: Option<u64>,
    event: IndexerEvent,
) -> SearchResult<Option<ChatStateCursor>> {
    let IndexerEvent::ChatStates {
        states: page,
        generation,
        more,
    } = event
    else {
        return Err(SearchServiceError::InvalidResponse);
    };
    if !valid_state_page(&page, generation, more)
        || previous_generation.is_some_and(|previous| previous != generation)
        || states
            .last()
            .zip(page.first())
            .is_some_and(|(last, first)| last.chat_id >= first.chat_id)
    {
        return Err(SearchServiceError::InvalidResponse);
    }
    let next = page.last().filter(|_| more).map(|last| ChatStateCursor {
        after: last.chat_id.clone(),
        generation,
    });
    states.extend(page);
    Ok(next)
}

impl TranscriptSearchService {
    pub async fn chat_states(&self) -> SearchResult<Vec<SearchChatState>> {
        let teardown_incomplete = matches!(
            &self.state.borrow().teardown,
            super::Teardown::Closing(done) if done.is_cancelled()
        );
        let lifetime = if teardown_incomplete {
            CancellationToken::new()
        } else {
            self.lifecycle_token()
        };
        Ok(self.read_chat_states(lifetime).await?.0)
    }

    pub async fn scan_chat_states(
        &self,
    ) -> SearchResult<(Vec<SearchChatState>, SearchIndexGeneration)> {
        self.read_chat_states(self.lifecycle_token()).await
    }

    async fn read_chat_states(
        &self,
        lifetime: CancellationToken,
    ) -> SearchResult<(Vec<SearchChatState>, SearchIndexGeneration)> {
        let worker = self.admitted_indexer()?;
        let index = SearchIndexGeneration {
            epoch: worker.epoch(),
            lifetime,
        };
        let mut states = Vec::new();
        let mut cursor: Option<ChatStateCursor> = None;
        loop {
            if !index.current(self) {
                return Err(SearchServiceError::Unavailable);
            }
            let previous = cursor.as_ref().map(|cursor| cursor.generation);
            let event = tokio::select! { biased;
                () = index.lifetime.cancelled() => return Err(SearchServiceError::Unavailable),
                reply = request_worker(&worker, IndexerRequest::ChatStates(cursor)) => reply?,
            };
            if !index.current(self) {
                return Err(SearchServiceError::Unavailable);
            }
            cursor = accept_page(&mut states, previous, event)?;
            if cursor.is_none() {
                return Ok((states, index));
            }
            test_fault::reach(STATE_PAGE_ACCEPTED, &self.db_path).await;
        }
    }

    pub async fn prune_chat(
        self: &Rc<Self>,
        chat_id: String,
        permitted: Rc<dyn Fn(&str) -> bool>,
    ) -> SearchResult<()> {
        self.enqueue(Work::Prune(chat_id, permitted)).await
    }

    pub async fn sync_chat(
        self: &Rc<Self>,
        request: TranscriptSearchSyncRequest,
    ) -> SearchResult<()> {
        self.enqueue(Work::Build(request)).await
    }

    pub async fn delete_chat(self: &Rc<Self>, chat_id: String) -> SearchResult<()> {
        self.enqueue(Work::Delete(chat_id)).await
    }

    pub async fn mark_chat_unavailable(
        self: &Rc<Self>,
        chat_id: String,
        transcript_view_id: String,
        error_code: String,
    ) -> SearchResult<()> {
        self.enqueue(Work::MarkFailed {
            chat_id,
            transcript_view_id,
            error_code,
        })
        .await
    }

    async fn enqueue(self: &Rc<Self>, work: Work) -> SearchResult<()> {
        if !self.running() {
            return Ok(());
        }
        let (answer, receive) = oneshot::channel();
        let first = {
            let ingest = &mut self.state.borrow_mut().ingest;
            if !ingest.chats.insert(work.chat_id().into()) {
                return Err(SearchServiceError::JobConflict);
            }
            let queue = if matches!(work, Work::Build(_)) {
                &mut ingest.builds
            } else {
                &mut ingest.urgent
            };
            queue.push_back(Job { work, answer });
            if ingest.active { None } else { ingest.next() }
        };
        let first = first.map(|job| {
            let guard = DrainGuard::claim(self, &job);
            (job, guard)
        });
        self.note_status();
        if let Some((first, guard)) = first {
            let service = self.clone();
            let life = self.lifecycle_token();
            tokio::task::spawn_local(async move {
                service.drain_ingest(first, life, guard).await;
            });
        }
        receive
            .await
            .unwrap_or(Err(SearchServiceError::Unavailable))
    }

    pub(super) fn reject_ingest(&self) {
        let (urgent, builds) = {
            let ingest = &mut self.state.borrow_mut().ingest;
            let urgent = std::mem::take(&mut ingest.urgent);
            let builds = std::mem::take(&mut ingest.builds);
            for job in urgent.iter().chain(&builds) {
                ingest.chats.remove(job.work.chat_id());
            }
            (urgent, builds)
        };
        for Job { answer, .. } in urgent.into_iter().chain(builds) {
            let _ = answer.send(Err(SearchServiceError::Unavailable));
        }
    }

    async fn drain_ingest(
        self: &Rc<Self>,
        mut job: Job,
        mut life: CancellationToken,
        mut guard: DrainGuard,
    ) {
        loop {
            let run = contain_future("search.ingest_job", self.run_job(&job.work, &life));
            let outcome = tokio::select! { biased;
                () = life.cancelled() => Err(SearchServiceError::Unavailable),
                result = run => result.unwrap_or_else(|report| {
                    report.log_agent(&*self.logger, "Transcript search job failed.", &[]);
                    Err(SearchServiceError::Unavailable)
                }),
            };
            microtask_hop().await;
            let _ = job.answer.send(outcome);
            let running = self.running();
            let next = {
                let ingest = &mut self.state.borrow_mut().ingest;
                ingest.chats.remove(job.work.chat_id());
                ingest.progress = None;
                if running {
                    ingest.next()
                } else {
                    ingest.active = false;
                    None
                }
            };
            guard.track(next.as_ref());
            self.note_durable();
            let Some(next) = next else { break };
            if life.is_cancelled() {
                life = self.lifecycle_token();
            }
            job = next;
        }
        guard.disarm();
    }

    async fn run_job(self: &Rc<Self>, work: &Work, life: &CancellationToken) -> SearchResult<()> {
        let worker = self.admitted_indexer()?;
        let result = self.run_work(&worker, work, life).await;
        if let Err(error) = &result
            && error.failure_code() == Some(SEARCH_INDEX_CORRUPT)
            && self
                .indexer
                .current_worker()
                .is_some_and(|current| current.epoch() == worker.epoch())
        {
            self.request_recreation(IndexRecreation::ChunkBodyCorrupt);
        }
        result
    }

    async fn run_work(
        self: &Rc<Self>,
        worker: &IndexerWorker,
        work: &Work,
        life: &CancellationToken,
    ) -> SearchResult<()> {
        match work {
            Work::Build(request) => self.run_sync(worker, request, life).await,
            Work::Prune(chat_id, permitted) => {
                if permitted(chat_id) {
                    self.run_delete(worker, chat_id).await?;
                }
                Ok(())
            }
            Work::Delete(chat_id) => self.run_delete(worker, chat_id).await,
            Work::MarkFailed {
                chat_id,
                transcript_view_id,
                error_code,
            } => {
                let reply = request_worker(
                    worker,
                    IndexerRequest::MarkFailed {
                        chat_id: chat_id.clone(),
                        transcript_view_id: transcript_view_id.clone(),
                        error_code: error_code.clone(),
                    },
                )
                .await?;
                require_ack(reply)
            }
        }
    }

    fn admitted_indexer(&self) -> SearchResult<IndexerWorker> {
        self.indexer
            .worker()
            .filter(|_| !self.state.borrow().recreation_pending)
            .ok_or(SearchServiceError::Unavailable)
    }

    pub(super) async fn request_indexer(
        &self,
        input: IndexerRequest,
    ) -> SearchResult<IndexerEvent> {
        let worker = self.admitted_indexer()?;
        request_worker(&worker, input).await
    }

    async fn run_sync(
        self: &Rc<Self>,
        worker: &IndexerWorker,
        request: &TranscriptSearchSyncRequest,
        life: &CancellationToken,
    ) -> SearchResult<()> {
        let session = worker.begin_session()?;
        let accepted = phase(
            &session,
            IndexerRequest::SyncBegin {
                mode: request.mode,
                chat_id: request.chat_id.clone(),
                transcript_view_id: request.transcript_view_id.clone(),
                expected_after_ordinal: request.expected_after_ordinal,
                target_through: request.target_through,
            },
            |event| matches!(event, IndexerEvent::SyncAccepted { .. }),
        )
        .await?;
        let IndexerEvent::SyncAccepted {
            indexed_through,
            current,
            stale_rows,
        } = accepted
        else {
            return Err(SearchServiceError::InvalidResponse);
        };
        if !current {
            self.set_progress(indexed_through, request.target_through);
        }
        self.note_durable();
        if current {
            return Ok(());
        }
        let stream = self.stream_sync(&session, request, indexed_through, stale_rows);
        let result = contain_future("search.ingest_stream", stream)
            .await
            .unwrap_or_else(|report| {
                report.log_agent(&*self.logger, "Transcript search sync failed.", &[]);
                Err(SearchServiceError::Unavailable)
            });
        if let Err(error) = &result
            && !life.is_cancelled()
        {
            let message = error.to_string();
            if !matches!(
                message.as_str(),
                "SEARCH_INDEX_GAP" | "SEARCH_VIEW_MISMATCH"
            ) {
                let error_code = if is_search_error_code(&message) {
                    message
                } else {
                    "SEARCH_INDEX_UNAVAILABLE".into()
                };
                let _ = request_worker(
                    worker,
                    IndexerRequest::MarkFailed {
                        chat_id: request.chat_id.clone(),
                        transcript_view_id: request.transcript_view_id.clone(),
                        error_code,
                    },
                )
                .await;
            }
        }
        result
    }

    async fn stream_sync(
        self: &Rc<Self>,
        session: &WorkerSession<IndexerRequest, IndexerEvent>,
        request: &TranscriptSearchSyncRequest,
        mut indexed_through: u64,
        mut stale_rows: bool,
    ) -> SearchResult<()> {
        while stale_rows {
            let cleanup = phase(session, IndexerRequest::SyncCleanup, |event| {
                matches!(event, IndexerEvent::CleanupProgress { .. })
            })
            .await?;
            let IndexerEvent::CleanupProgress { remaining, .. } = cleanup else {
                return Err(SearchServiceError::InvalidResponse);
            };
            stale_rows = remaining;
            self.note_durable();
        }
        let mut frame_index = 0;
        let mut source = (request.source)(indexed_through);
        while let Some(frame) = source.next().await.map_err(SearchServiceError::Source)? {
            for chunk in chunk_frame(frame)? {
                let progress = phase(session, IndexerRequest::SyncRows {
                    frame_index, rows: chunk.rows, advance_to: chunk.advance_to,
                }, |event| matches!(event, IndexerEvent::SyncProgress { frame_index: arrived, .. } if *arrived == frame_index)).await?;
                let IndexerEvent::SyncProgress {
                    indexed_through: reached,
                    ..
                } = progress
                else {
                    return Err(SearchServiceError::InvalidResponse);
                };
                frame_index += 1;
                indexed_through = reached;
                self.set_progress(indexed_through, request.target_through);
                self.note_durable();
            }
        }
        if indexed_through != request.target_through {
            return Err(SearchServiceError::Gap);
        }
        phase(session, IndexerRequest::SyncFinish, |event| {
            matches!(event, IndexerEvent::SyncComplete { .. })
        })
        .await?;
        Ok(())
    }

    fn set_progress(&self, position: u64, total: u64) {
        self.state.borrow_mut().ingest.progress =
            Some(TranscriptSearchActiveChat { position, total });
    }

    async fn run_delete(
        self: &Rc<Self>,
        worker: &IndexerWorker,
        chat_id: &str,
    ) -> SearchResult<()> {
        let deleted = request_worker(
            worker,
            IndexerRequest::DeleteChat {
                chat_id: chat_id.into(),
            },
        )
        .await?;
        require_ack(deleted)?;
        self.note_durable();
        let checkpoint = request_worker(worker, IndexerRequest::Checkpoint).await;
        if !matches!(checkpoint, Ok(IndexerEvent::CheckpointComplete { busy: 0 })) {
            self.warn(
                "Transcript search checkpoint deferred.",
                "SEARCH_WAL_TRUNCATE_DEFERRED",
                [],
            );
        }
        for _ in 0..MAINTENANCE_PASSES {
            let maintained = request_worker(worker, IndexerRequest::Maintenance).await;
            if !matches!(maintained, Ok(IndexerEvent::Ack)) {
                break;
            }
        }
        Ok(())
    }
}

async fn request_worker(
    worker: &IndexerWorker,
    input: IndexerRequest,
) -> SearchResult<IndexerEvent> {
    Ok(worker
        .request([input], None, REQUEST_TIMEOUT, |event| {
            if matches!(event, IndexerEvent::DeleteProgress { .. }) {
                Response::Progress
            } else {
                Response::Complete
            }
        })
        .await?)
}

async fn phase(
    session: &WorkerSession<IndexerRequest, IndexerEvent>,
    input: IndexerRequest,
    matches: impl Fn(&IndexerEvent) -> bool,
) -> SearchResult<IndexerEvent> {
    Ok(session
        .request([input], None, REQUEST_TIMEOUT, |event| {
            if matches(event) {
                Response::Complete
            } else {
                Response::Continue
            }
        })
        .await?)
}

fn require_ack(event: IndexerEvent) -> SearchResult<()> {
    if event == IndexerEvent::Ack {
        Ok(())
    } else {
        Err(SearchServiceError::InvalidResponse)
    }
}

fn chunk_frame(frame: TranscriptSearchSyncFrame) -> SearchResult<Vec<TranscriptSearchSyncFrame>> {
    let mut chunks = Vec::new();
    let mut rows: Vec<HistoricalSearchMessageRow> = Vec::new();
    let mut bytes = 2;
    for row in frame.rows {
        if row.row.body.len() > SEARCH_INGEST_ROW_MAX_BYTES {
            return Err(WorkerFailure::new("SEARCH_ROW_TOO_LARGE", false).into());
        }
        let row_bytes = json_byte_len(&row)
            .map_err(|error| SearchServiceError::Source(Box::new(error)))?
            + usize::from(!rows.is_empty());
        if (rows.len() >= MAX_ROWS_PER_FRAME || bytes + row_bytes > MAX_FRAME_BYTES)
            && let Some(last) = rows.last()
        {
            chunks.push(TranscriptSearchSyncFrame {
                advance_to: last.ordinal,
                rows: std::mem::take(&mut rows),
            });
            bytes = 2;
        }
        rows.push(row);
        bytes += row_bytes;
    }
    chunks.push(TranscriptSearchSyncFrame {
        rows,
        advance_to: frame.advance_to,
    });
    Ok(chunks)
}
