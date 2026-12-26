use std::{
    rc::{Rc, Weak},
    time::Duration,
};

use garcon_base::{
    event_loop::spawn_started,
    listener_set::ListenerSet,
    panic_containment::{contain_future, contain_sync, defer, test_fault},
    subscription::Subscription,
};
use garcon_contract::chat_search::{
    TranscriptSearchChatCounts, TranscriptSearchPhase, TranscriptSearchResync,
    TranscriptSearchStatusV1,
};
use garcon_js::to_iso_string;
use serde_json::json;
use tokio::time::{Instant, sleep, sleep_until};
use tokio_util::sync::CancellationToken;

use crate::{
    schema::{MAX_SAFE_ORDINAL, SearchStatusCounts, is_search_error_code},
    worker_protocol::{IndexerEvent, IndexerRequest},
};

use super::{SearchResult, SearchServiceError, TranscriptSearchService};

const COALESCE: Duration = Duration::from_millis(250);
const COUNTS_RETRY_DELAYS: [Duration; 3] = [
    Duration::from_secs(1),
    Duration::from_secs(5),
    Duration::from_secs(30),
];

#[cfg(test)]
mod tests;

type StatusListener = dyn Fn(&TranscriptSearchStatusV1);
pub type SearchStatusListener = Rc<StatusListener>;

pub struct TranscriptSearchResyncScope {
    service: Weak<TranscriptSearchService>,
    id: u64,
}

struct ActiveResync {
    id: u64,
    progress: TranscriptSearchResync,
}

#[derive(Clone)]
struct CountRetry {
    timer: CancellationToken,
    deadline: Instant,
}

pub(super) struct Status {
    listeners: Rc<ListenerSet<StatusListener>>,
    next_resync: u64,
    resync: Option<ActiveResync>,
    catalog_total: u64,
    catalog_current: bool,
    counts: SearchStatusCounts,
    last_error: Option<String>,
    last: TranscriptSearchStatusV1,
    has_status_content: bool,
    dirty: bool,
    counts_dirty: bool,
    counts_revision: u64,
    active: bool,
    inline_counts: Option<Box<dyn FnOnce() -> SearchStatusCounts>>,
    retry: Option<CountRetry>,
    retry_step: usize,
    emit: Option<CancellationToken>,
    emit_pending: bool,
}

impl Default for Status {
    fn default() -> Self {
        Self {
            listeners: Rc::default(),
            next_resync: 0,
            resync: None,
            catalog_total: 0,
            catalog_current: false,
            counts: empty_counts(),
            last_error: None,
            has_status_content: false,
            last: TranscriptSearchStatusV1 {
                version: 1,
                phase: TranscriptSearchPhase::Disabled,
                chats: TranscriptSearchChatCounts {
                    total: 0,
                    indexed: 0,
                    pending: 0,
                    failed: 0,
                    unindexed: 0,
                },
                queued_jobs: 0,
                resync: None,
                backlog_rows: 0,
                active_chat: None,
                last_error_code: None,
                updated_at: "1970-01-01T00:00:00.000Z".into(),
            },
            dirty: false,
            counts_dirty: false,
            counts_revision: 0,
            active: false,
            inline_counts: None,
            retry: None,
            retry_step: 0,
            emit: None,
            emit_pending: false,
        }
    }
}

fn empty_counts() -> SearchStatusCounts {
    SearchStatusCounts {
        indexed: 0,
        pending: 0,
        failed: 0,
        backlog_rows: 0,
    }
}

impl TranscriptSearchService {
    pub fn status(&self) -> TranscriptSearchStatusV1 {
        self.state.borrow().status.last.clone()
    }

    pub fn on_status_changed(&self, listener: SearchStatusListener) -> Subscription {
        self.state
            .borrow()
            .status
            .listeners
            .subscribe_unique(listener)
    }

    pub fn begin_resync(
        self: &Rc<Self>,
        total_chats: u64,
    ) -> SearchResult<TranscriptSearchResyncScope> {
        if total_chats > MAX_SAFE_ORDINAL {
            return Err(SearchServiceError::ResyncInvariant);
        }
        let id = {
            let status = &mut self.state.borrow_mut().status;
            status.next_resync += 1;
            let id = status.next_resync;
            status.catalog_total = total_chats;
            status.resync = Some(ActiveResync {
                id,
                progress: TranscriptSearchResync {
                    completed_chats: 0,
                    total_chats,
                },
            });
            id
        };
        self.note_status();
        Ok(TranscriptSearchResyncScope {
            service: Rc::downgrade(self),
            id,
        })
    }

    pub fn set_catalog_chat_total(self: &Rc<Self>, total_chats: u64) -> SearchResult<()> {
        if total_chats > MAX_SAFE_ORDINAL {
            return Err(SearchServiceError::ResyncInvariant);
        }
        {
            let status = &mut self.state.borrow_mut().status;
            if status.catalog_total == total_chats {
                return Ok(());
            }
            status.catalog_total = total_chats;
        }
        self.note_status();
        Ok(())
    }

    pub fn record_resync_failure(self: &Rc<Self>, error_code: &str) {
        let code = if is_search_error_code(error_code) {
            error_code
        } else {
            "SEARCH_RESYNC_FAILED"
        };
        {
            let status = &mut self.state.borrow_mut().status;
            status.catalog_current = false;
            status.last_error = Some(code.into());
        }
        self.note_status();
    }

    pub(super) fn set_last_error(&self, code: Option<String>) {
        self.state.borrow_mut().status.last_error = code;
    }

    pub(super) fn reset_status(&self) {
        self.state.borrow_mut().ingest.progress = None;
        let status = &mut self.state.borrow_mut().status;
        status.catalog_total = 0;
        status.catalog_current = false;
        status.counts = empty_counts();
        status.resync = None;
        status.last_error = None;
        status.counts_dirty = false;
    }

    pub(super) fn forget_index_counts(&self) {
        let status = &mut self.state.borrow_mut().status;
        status.counts = empty_counts();
        status.counts_dirty = false;
        status.counts_revision = status.counts_revision.wrapping_add(1);
    }

    pub(super) fn clear_counts_retry(&self) {
        let retry = {
            let status = &mut self.state.borrow_mut().status;
            status.retry_step = 0;
            status.retry.take()
        };
        if let Some(retry) = retry {
            retry.timer.cancel();
        }
    }

    pub(super) fn clear_status_timers(&self) {
        self.clear_counts_retry();
        let emit = self.state.borrow_mut().status.emit.take();
        if let Some(emit) = emit {
            emit.cancel();
        }
    }

    pub(super) fn note_durable(self: &Rc<Self>) {
        {
            let status = &mut self.state.borrow_mut().status;
            status.counts_dirty = true;
            status.counts_revision = status.counts_revision.wrapping_add(1);
        }
        self.note_status();
    }

    pub(super) fn note_status(self: &Rc<Self>) {
        if self.state.borrow().recreation_pending {
            self.state.borrow_mut().status.dirty = false;
            self.publish_status();
            return;
        }
        let running = self.running();
        let refresh = {
            let status = &mut self.state.borrow_mut().status;
            status.dirty = true;
            if status.active || status.retry.is_some() {
                return;
            }
            if !running {
                status.counts_dirty = false;
            }
            if status.counts_dirty {
                if self.indexer.worker().is_none() {
                    return;
                }
                status.active = true;
                true
            } else {
                status.dirty = false;
                false
            }
        };
        if refresh {
            let service = self.clone();
            let life = self.lifecycle_token();
            let release = defer({
                let service = Rc::downgrade(self);
                move || {
                    if let Some(service) = service.upgrade()
                        && let Ok(mut state) = service.state.try_borrow_mut()
                    {
                        state.status.active = false;
                    }
                }
            });
            spawn_started(async move {
                let refresh =
                    contain_future("search.status_refresh", service.refresh_status(&life));
                match refresh.await {
                    Ok(()) => release.disarm(),
                    Err(report) => {
                        release.run_now();
                        if service.state.borrow().status.counts_dirty {
                            service.schedule_retry();
                        }
                        report.log_agent(
                            &*service.logger,
                            "Transcript search status refresh failed.",
                            &[],
                        );
                    }
                }
            });
        } else {
            self.publish_status();
        }
    }

    async fn refresh_status(self: &Rc<Self>, life: &CancellationToken) {
        loop {
            if life.is_cancelled() {
                self.state.borrow_mut().status.active = false;
                if !self.sealed.is_cancelled() {
                    self.note_status();
                }
                return;
            }
            if self.state.borrow().recreation_pending {
                {
                    let status = &mut self.state.borrow_mut().status;
                    status.active = false;
                    status.dirty = false;
                }
                self.publish_status();
                return;
            }
            let running = self.running();
            let snapshot = {
                let status = &mut self.state.borrow_mut().status;
                if !running {
                    status.counts_dirty = false;
                }
                status.counts_dirty.then_some(status.counts_revision)
            };
            if let Some(revision) = snapshot {
                let event = tokio::select! { biased;
                    () = life.cancelled() => {
                        self.state.borrow_mut().status.active = false;
                        if !self.sealed.is_cancelled() { self.note_status(); }
                        return;
                    }
                    reply = self.read_status_snapshot() => reply,
                };
                test_fault::maybe_panic("search.status_refresh");
                if self.state.borrow().recreation_pending {
                    continue;
                }
                let Ok(IndexerEvent::Status { counts }) = event else {
                    self.state.borrow_mut().status.active = false;
                    self.schedule_retry();
                    return;
                };
                let status = &mut self.state.borrow_mut().status;
                if revision != status.counts_revision {
                    continue;
                }
                status.counts_dirty = false;
                status.counts = counts;
                status.retry_step = 0;
            }
            self.state.borrow_mut().status.dirty = false;
            self.publish_status();
            let status = &mut self.state.borrow_mut().status;
            if !status.dirty && !status.counts_dirty {
                status.active = false;
                break;
            }
        }
    }

    async fn read_status_snapshot(&self) -> SearchResult<IndexerEvent> {
        let inline = self.state.borrow_mut().status.inline_counts.take();
        if let Some(read) = inline {
            return Ok(IndexerEvent::Status { counts: read() });
        }
        self.request_indexer(IndexerRequest::StatusSnapshot).await
    }

    fn schedule_retry(self: &Rc<Self>) {
        let running = self.running();
        let lifetime = self.lifecycle_token();
        let CountRetry { timer, deadline } = {
            let status = &mut self.state.borrow_mut().status;
            if status.retry.is_some() || !running || self.indexer.worker().is_none() {
                return;
            }
            let delay = COUNTS_RETRY_DELAYS[status.retry_step];
            status.retry_step = (status.retry_step + 1).min(COUNTS_RETRY_DELAYS.len() - 1);
            let retry = CountRetry {
                timer: lifetime.child_token(),
                deadline: Instant::now() + delay,
            };
            status.retry = Some(retry.clone());
            retry
        };
        let weak = Rc::downgrade(self);
        tokio::task::spawn_local(async move {
            tokio::select! { biased;
                () = timer.cancelled() => {},
                () = sleep_until(deadline) => {
                    if let Some(service) = weak.upgrade() {
                        service.state.borrow_mut().status.retry.take();
                        service.note_status();
                    }
                }
            }
        });
    }

    pub(super) fn publish_status(self: &Rc<Self>) {
        let now = self.clock.now_ms();
        let immediate = {
            let mut state = self.state.borrow_mut();
            let phase = self.phase(&state);
            let super::ServiceState { status, ingest, .. } = &mut *state;
            let counts = status.counts;
            let accounted = counts.indexed + counts.pending + counts.failed;
            let mut content = TranscriptSearchStatusV1 {
                version: 1,
                phase,
                chats: TranscriptSearchChatCounts {
                    total: status.catalog_total,
                    indexed: counts.indexed,
                    pending: counts.pending,
                    failed: counts.failed,
                    unindexed: status.catalog_total.saturating_sub(accounted),
                },
                queued_jobs: ingest.queued() as u64,
                resync: status.resync.as_ref().map(|resync| resync.progress),
                backlog_rows: counts.backlog_rows,
                active_chat: ingest.progress,
                last_error_code: status.last_error.clone(),
                updated_at: status.last.updated_at.clone(),
            };
            if status.has_status_content && content == status.last {
                return;
            }
            let immediate = content.phase != status.last.phase;
            content.updated_at = match to_iso_string(now) {
                Ok(time) => time,
                Err(error) => {
                    drop(state);
                    self.logger
                        .error(&format!("unhandled rejection (non-fatal): {error}"), None);
                    return;
                }
            };
            status.last = content;
            status.has_status_content = true;
            status.emit_pending = true;
            immediate
        };
        if immediate {
            let emit = self.state.borrow_mut().status.emit.take();
            if let Some(emit) = emit {
                emit.cancel();
            }
            self.emit_status();
        } else {
            self.schedule_emit();
        }
    }

    fn phase(&self, state: &super::ServiceState) -> TranscriptSearchPhase {
        use TranscriptSearchPhase::*;
        let status = &state.status;
        let jobs = state.ingest.queued();
        if self.sealed.is_cancelled() || (!state.enabled && state.phase_override.is_none()) {
            return Disabled;
        }
        if let Some(phase) = state.phase_override {
            return phase;
        }
        if state.recreation_pending
            || self.indexer.worker().is_none()
            || self
                .readers
                .slots
                .iter()
                .any(|slot| slot.worker.worker().is_none())
        {
            return Degraded;
        }
        if status.resync.is_some() || jobs > 0 {
            return Rebuilding;
        }
        let counts = status.counts;
        if !status.catalog_current
            || counts.failed > 0
            || counts.pending > 0
            || status.catalog_total > counts.indexed + counts.pending + counts.failed
        {
            return Degraded;
        }
        Ready
    }

    fn schedule_emit(self: &Rc<Self>) {
        let timer = {
            let status = &mut self.state.borrow_mut().status;
            if status.emit.is_some() || self.sealed.is_cancelled() {
                return;
            }
            let timer = CancellationToken::new();
            status.emit = Some(timer.clone());
            timer
        };
        let weak = Rc::downgrade(self);
        tokio::task::spawn_local(async move {
            tokio::select! { biased;
                () = timer.cancelled() => {},
                () = sleep(COALESCE) => {
                    if let Some(service) = weak.upgrade() {
                        service.state.borrow_mut().status.emit.take();
                        service.emit_status();
                    }
                }
            }
        });
    }

    fn emit_status(&self) {
        let snapshot = {
            let status = &mut self.state.borrow_mut().status;
            if !status.emit_pending {
                return;
            }
            status.emit_pending = false;
            status.last.clone()
        };
        if snapshot.phase == TranscriptSearchPhase::Rebuilding
            && self.log_allowed("SEARCH_INGEST_PROGRESS")
        {
            self.logger.info(
                "Transcript search ingest progress",
                Some(&Self::log_fields(
                    "SEARCH_INGEST_PROGRESS",
                    [
                        ("chatsTotal", json!(snapshot.chats.total)),
                        ("chatsIndexed", json!(snapshot.chats.indexed)),
                        ("chatsPending", json!(snapshot.chats.pending)),
                        ("chatsFailed", json!(snapshot.chats.failed)),
                        ("chatsUnindexed", json!(snapshot.chats.unindexed)),
                        (
                            "resyncCompleted",
                            json!(snapshot.resync.map(|resync| resync.completed_chats)),
                        ),
                        (
                            "resyncTotal",
                            json!(snapshot.resync.map(|resync| resync.total_chats)),
                        ),
                        ("backlogRows", json!(snapshot.backlog_rows)),
                        ("queuedJobs", json!(snapshot.queued_jobs)),
                        (
                            "activePosition",
                            json!(snapshot.active_chat.map(|chat| chat.position)),
                        ),
                        (
                            "activeTotal",
                            json!(snapshot.active_chat.map(|chat| chat.total)),
                        ),
                    ],
                )),
            );
        }
        let listeners = self.state.borrow().status.listeners.clone();
        for listener in listeners.iter_live() {
            if let Err(report) = contain_sync("search.status_listener", || listener(&snapshot)) {
                report.log_agent(
                    &*self.logger,
                    "Transcript search status listener failed.",
                    &[],
                );
            }
        }
    }
}

impl TranscriptSearchResyncScope {
    pub fn chat_settled(&self) -> SearchResult<()> {
        let Some(service) = self.service.upgrade() else {
            return Ok(());
        };
        {
            let status = &mut service.state.borrow_mut().status;
            let Some(resync) = status.resync.as_mut().filter(|scope| scope.id == self.id) else {
                return Ok(());
            };
            if resync.progress.completed_chats >= resync.progress.total_chats {
                return Err(SearchServiceError::ResyncInvariant);
            }
            resync.progress.completed_chats += 1;
        }
        service.note_status();
        Ok(())
    }

    pub fn complete(&self) -> SearchResult<()> {
        let Some(service) = self.service.upgrade() else {
            return Ok(());
        };
        {
            let status = &mut service.state.borrow_mut().status;
            let Some(resync) = status.resync.as_ref().filter(|scope| scope.id == self.id) else {
                return Ok(());
            };
            if resync.progress.completed_chats != resync.progress.total_chats {
                return Err(SearchServiceError::ResyncInvariant);
            }
            status.resync = None;
            status.catalog_current = true;
            status.last_error = None;
        }
        if let Some(worker) = service.indexer.worker() {
            worker.start_maintenance();
        }
        service.note_durable();
        Ok(())
    }

    pub fn fail(&self, code: &str) {
        let Some(service) = self.service.upgrade() else {
            return;
        };
        {
            let status = &mut service.state.borrow_mut().status;
            if !status
                .resync
                .as_ref()
                .is_some_and(|scope| scope.id == self.id)
            {
                return;
            }
            status.resync = None;
        }
        service.record_resync_failure(code);
    }
}
