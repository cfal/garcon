use std::{cell::RefCell, future::Future, io::ErrorKind, pin::Pin, rc::Rc, time::Duration};

use garcon_base::{
    event_loop::spawn_started,
    panic_containment::{contain_future, contain_sync, defer, test_fault},
};
use garcon_contract::chat_search::TranscriptSearchPhase;
use serde_json::json;
use tokio::time::{Instant, sleep};
use tokio_util::{sync::CancellationToken, task::TaskTracker};

use crate::{fault_points, schema::SEARCH_SCHEMA_INVALID, worker_protocol::IndexerEvent};

use super::{
    CLOSE_TIMEOUT, REQUEST_TIMEOUT, SEARCH_TEARDOWN_INCOMPLETE, SearchResult, SearchServiceError,
    SearchTeardownIncomplete, TranscriptSearchService, cancelled, milliseconds,
};

const RESTART_DELAYS: [Duration; 3] = [
    Duration::from_secs(1),
    Duration::from_secs(5),
    Duration::from_secs(30),
];
const HEALTHY_RESET: Duration = Duration::from_secs(30);
pub(super) const TEARDOWN_ATTEMPTS: usize = 2;

#[derive(Clone, Copy)]
enum Role {
    Indexer,
    Reader(usize),
}

impl Role {
    fn restart_code(self) -> &'static str {
        match self {
            Self::Indexer => "SEARCH_INDEXER_RESTARTED",
            Self::Reader(_) => "SEARCH_READER_RESTARTED",
        }
    }

    fn failure_code(self) -> &'static str {
        match self {
            Self::Indexer => "SEARCH_INDEXER_RESTART_FAILED",
            Self::Reader(_) => "SEARCH_READER_RESTART_FAILED",
        }
    }
}

type WorkerExit = Pin<Box<dyn Future<Output = ()>>>;

pub(super) struct Completion<T> {
    done: CancellationToken,
    outcome: RefCell<Option<T>>,
}

impl<T> Completion<T> {
    fn new() -> Rc<Self> {
        Rc::new(Self {
            done: CancellationToken::new(),
            outcome: RefCell::new(None),
        })
    }

    fn finish(&self, outcome: T) {
        if !self.done.is_cancelled() {
            self.outcome.replace(Some(outcome));
            self.done.cancel();
        }
    }
}

impl Completion<SearchResult<()>> {
    async fn outcome(&self) -> SearchResult<()> {
        self.done.cancelled().await;
        self.outcome
            .take()
            .unwrap_or(Err(SearchServiceError::Unavailable))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum IndexRecreation {
    SchemaInvalid,
    IndexReplaced,
    ChunkBodyCorrupt,
}

impl IndexRecreation {
    fn reason(self) -> &'static str {
        match self {
            Self::SchemaInvalid => "schema-invalid",
            Self::IndexReplaced => "index-replaced",
            Self::ChunkBodyCorrupt => "chunk-body-corrupt",
        }
    }
}

impl TranscriptSearchService {
    async fn admit_unless_sealed(
        self: &Rc<Self>,
        role: Role,
        signal: &CancellationToken,
    ) -> SearchResult<bool> {
        tokio::select! { biased;
            () = self.sealed.cancelled() => Err(SearchServiceError::Closed),
            admitted = self.admit(role, signal) => admitted,
        }
    }

    async fn settle_filesystem(&self) {
        self.filesystem.close();
        self.filesystem.wait().await;
        self.filesystem.reopen();
    }

    async fn settle_recreations(&self) {
        self.recreations.close();
        self.recreations.wait().await;
        self.recreations.reopen();
    }

    fn spawn_operation(
        &self,
        tracker: &TaskTracker,
        done: CancellationToken,
        operation: impl Future<Output = ()> + 'static,
    ) {
        let logger = self.logger.clone();
        spawn_started(tracker.track_future(async move {
            let _settled = done.drop_guard();
            if let Err(report) = contain_future("search.lifecycle", operation).await {
                report.log_agent(
                    &*logger,
                    "Transcript search lifecycle operation failed.",
                    &[],
                );
            }
        }));
    }

    pub async fn disable_and_delete(
        self: &Rc<Self>,
        signal: &CancellationToken,
    ) -> SearchResult<()> {
        let completion = Completion::new();
        let service = self.clone();
        let signal = signal.clone();
        let finished = completion.clone();
        self.spawn_operation(&self.deletions, completion.done.clone(), async move {
            finished.finish(service.delete_index(&signal).await);
        });
        completion.outcome().await
    }

    pub async fn close(self: &Rc<Self>) -> Result<(), SearchTeardownIncomplete> {
        if self.torn_down.get() {
            return Ok(());
        }
        let existing = self
            .closing
            .borrow()
            .clone()
            .filter(|completion| !completion.done.is_cancelled());
        let completion = existing.unwrap_or_else(|| {
            let completion = Completion::new();
            self.closing.replace(Some(completion.clone()));
            let service = self.clone();
            let finished = completion.clone();
            self.spawn_operation(&self.operations, completion.done.clone(), async move {
                service.tear_down().await;
                finished.finish(());
            });
            completion
        });
        completion.done.cancelled().await;
        if self.torn_down.get() {
            return Ok(());
        }
        self.logger.error(
            "Transcript search teardown did not finish.",
            Some(&Self::log_fields(SEARCH_TEARDOWN_INCOMPLETE, [])),
        );
        Err(SearchTeardownIncomplete)
    }

    async fn tear_down(self: &Rc<Self>) {
        for _ in 0..TEARDOWN_ATTEMPTS {
            match contain_future("search.close", self.close_index()).await {
                Ok(()) => return,
                Err(report) => {
                    report.log_agent(&*self.logger, "Transcript search teardown failed.", &[])
                }
            }
        }
    }

    fn abandon_opening(self: &Rc<Self>) {
        self.indexer.retire();
        for slot in &self.readers.slots {
            slot.worker.retire();
        }
        self.phase_override.set(None);
        self.publish_status();
    }

    pub async fn enable(self: &Rc<Self>, signal: &CancellationToken) -> SearchResult<()> {
        let _lifecycle = self.lifecycle.lock().await;
        self.settle_filesystem().await;
        if self.closed.get() {
            return Err(SearchServiceError::Closed);
        }
        if self.enabled.get() {
            return Ok(());
        }
        self.settle_recreations().await;
        cancelled(signal)?;
        let started = Instant::now();
        let directory = self.search_directory.clone();
        self.filesystem
            .spawn_blocking(move || {
                let mut builder = std::fs::DirBuilder::new();
                builder.recursive(true);
                #[cfg(unix)]
                std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
                builder.create(directory)
            })
            .await
            .map_err(std::io::Error::other)??;

        self.phase_override
            .set(Some(TranscriptSearchPhase::Opening));
        self.note_status();
        let abandoned = defer(|| self.abandon_opening());
        let opened = async {
            let recreated = match self.admit_unless_sealed(Role::Indexer, signal).await {
                Err(error) if error.failure_code() == Some(SEARCH_SCHEMA_INVALID) => {
                    self.remove_index_files(IndexRecreation::SchemaInvalid)
                        .await?;
                    self.admit_unless_sealed(Role::Indexer, signal).await?
                }
                admitted => admitted?,
            };
            for index in 0..self.readers.slots.len() {
                self.admit_unless_sealed(Role::Reader(index), signal)
                    .await?;
            }
            Ok::<_, SearchServiceError>(recreated)
        }
        .await;
        match opened {
            Ok(recreated) => {
                self.lifetime.replace(CancellationToken::new()).cancel();
                self.enabled.set(true);
                self.phase_override.set(None);
                self.set_last_error(None);
                self.watch(Role::Indexer);
                for index in 0..self.readers.slots.len() {
                    self.watch(Role::Reader(index));
                }
                abandoned.disarm();
                self.note_durable();
                self.logger.info(
                    "Transcript search enabled",
                    Some(&Self::log_fields(
                        "SEARCH_ENABLED",
                        [
                            (
                                "openMs",
                                json!(milliseconds(started.elapsed()).round() as u64),
                            ),
                            ("recreated", json!(recreated)),
                        ],
                    )),
                );
                Ok(())
            }
            Err(error) => {
                self.phase_override.set(Some(TranscriptSearchPhase::Failed));
                self.set_last_error(Some("SEARCH_INDEX_ADMISSION_FAILED".into()));
                self.stop_workers().await;
                abandoned.disarm();
                self.note_status();
                Err(error)
            }
        }
    }

    async fn delete_index(self: &Rc<Self>, signal: &CancellationToken) -> SearchResult<()> {
        if self.closed.get() {
            return Err(SearchServiceError::Closed);
        }
        self.enabled.set(false);
        self.lifecycle_token().cancel();
        let _lifecycle = self.lifecycle.lock().await;
        self.settle_filesystem().await;
        self.enabled.set(false);
        self.lifecycle_token().cancel();
        self.clear_counts_retry();
        self.reject_ingest();
        self.reject_readers();
        self.stop_workers().await;
        self.settle_recreations().await;
        cancelled(signal)?;
        let directory = self.search_directory.clone();
        let removed = self
            .filesystem
            .spawn_blocking(move || {
                test_fault::reach_blocking(fault_points::INDEX_REMOVAL, &directory);
                std::fs::remove_dir_all(directory)
            })
            .await
            .map_err(std::io::Error::other)?;
        match removed {
            Err(error) if error.kind() != ErrorKind::NotFound => return Err(error.into()),
            _ => {}
        }
        self.reset_status();
        self.note_status();
        Ok(())
    }

    async fn close_index(self: &Rc<Self>) {
        self.closed.set(true);
        self.enabled.set(false);
        self.sealed.cancel();
        self.lifecycle_token().cancel();
        self.deletions.close();
        self.deletions.wait().await;
        let _lifecycle = self.lifecycle.lock().await;
        test_fault::maybe_panic("search.close");
        self.filesystem.close();
        self.filesystem.wait().await;
        self.lifecycle_token().cancel();
        self.reject_ingest();
        self.reject_readers();
        self.clear_status_timers();
        self.stop_workers().await;
        self.recreations.close();
        self.recreations.wait().await;
        self.torn_down.set(true);
    }

    async fn admit(self: &Rc<Self>, role: Role, signal: &CancellationToken) -> SearchResult<bool> {
        match role {
            Role::Indexer => {
                let event = self
                    .indexer
                    .start(self.db_path.clone(), Some(signal), REQUEST_TIMEOUT)
                    .await?;
                let IndexerEvent::Opened { recreated } = event else {
                    return Err(SearchServiceError::InvalidResponse);
                };
                self.clear_counts_retry();
                Ok(recreated)
            }
            Role::Reader(index) => {
                self.readers.slots[index]
                    .worker
                    .start(self.db_path.clone(), Some(signal), REQUEST_TIMEOUT)
                    .await?;
                self.reader_admitted(index);
                Ok(false)
            }
        }
    }

    fn worker_exit(&self, role: Role) -> Option<WorkerExit> {
        match role {
            Role::Indexer => {
                let worker = self.indexer.current_worker()?;
                Some(Box::pin(async move {
                    let _ = worker.wait_closed().await;
                }))
            }
            Role::Reader(index) => {
                let worker = self.readers.slots[index].worker.current_worker()?;
                Some(Box::pin(async move {
                    let _ = worker.wait_closed().await;
                }))
            }
        }
    }

    fn watch(self: &Rc<Self>, role: Role) {
        let Some(mut exited) = self.worker_exit(role) else {
            return;
        };
        let weak = Rc::downgrade(self);
        let life = self.lifecycle_token();
        tokio::task::spawn_local(async move {
            let mut admitted_at = Instant::now();
            let mut attempt = 0_usize;
            loop {
                tokio::select! { biased;
                    () = life.cancelled() => return,
                    () = exited => {},
                }
                if admitted_at.elapsed() >= HEALTHY_RESET {
                    attempt = 0;
                }
                let Some(service) = weak.upgrade() else {
                    return;
                };
                if let Role::Reader(index) = role {
                    service.quarantine_reader(index);
                }
                service.note_status();
                drop(service);
                loop {
                    let delay = RESTART_DELAYS[attempt.min(RESTART_DELAYS.len() - 1)];
                    attempt = attempt.saturating_add(1);
                    tokio::select! { biased;
                        () = life.cancelled() => return,
                        () = sleep(delay) => {},
                    }
                    let Some(service) = weak.upgrade() else {
                        return;
                    };
                    if !service.running() {
                        return;
                    }
                    let admitted =
                        contain_future("search.worker_restart", service.admit(role, &life));
                    let recreated = match admitted.await {
                        Ok(Ok(recreated)) => recreated,
                        Ok(Err(_)) if life.is_cancelled() => return,
                        Ok(Err(error))
                            if matches!(role, Role::Indexer)
                                && error.failure_code() == Some(SEARCH_SCHEMA_INVALID) =>
                        {
                            service.request_recreation(IndexRecreation::SchemaInvalid);
                            return;
                        }
                        failed => {
                            if let Err(report) = failed {
                                report.log_agent(
                                    &*service.logger,
                                    "Transcript search worker restart failed.",
                                    &[],
                                );
                            }
                            service.logger.warn(
                                "Transcript search worker restart failed.",
                                Some(&Self::log_fields(role.failure_code(), [])),
                            );
                            if let Some(exit) = service.worker_exit(role) {
                                tokio::select! { biased;
                                    () = life.cancelled() => return,
                                    () = exit => {},
                                }
                            }
                            continue;
                        }
                    };
                    service.logger.warn(
                        "Transcript search worker restarted.",
                        Some(&Self::log_fields(role.restart_code(), [])),
                    );
                    if matches!(role, Role::Indexer) && recreated {
                        service.request_recreation(IndexRecreation::IndexReplaced);
                        return;
                    }
                    service.note_status();
                    if matches!(role, Role::Indexer) && !service.resync(&life).await {
                        return;
                    }
                    let Some(next) = service.worker_exit(role) else {
                        if life.is_cancelled() {
                            return;
                        }
                        continue;
                    };
                    admitted_at = Instant::now();
                    exited = next;
                    break;
                }
            }
        });
    }

    async fn resync(self: &Rc<Self>, life: &CancellationToken) -> bool {
        let handler = self.resync_handler.borrow().clone();
        let Some(handler) = handler else {
            return true;
        };
        let result = match contain_sync("search.resync", &*handler) {
            Ok(resync) => tokio::select! { biased;
                () = life.cancelled() => return false,
                result = contain_future("search.resync", resync) => result,
            },
            Err(report) => Err(report),
        };
        if let Err(report) = &result {
            report.log_agent(&*self.logger, "Transcript search resync failed.", &[]);
        }
        if !matches!(result, Ok(Ok(()))) {
            self.logger.warn(
                "Transcript search worker restart failed.",
                Some(&Self::log_fields(Role::Indexer.failure_code(), [])),
            );
        }
        true
    }

    pub(super) fn request_recreation(self: &Rc<Self>, reason: IndexRecreation) {
        if !self.running() || self.recreation_pending.get().is_some() {
            return;
        }
        let id = self.recreation_count.get().wrapping_add(1);
        self.recreation_count.set(id);
        self.recreation_pending.set(Some(id));
        self.note_status();
        let mut generation = self.lifecycle_token();
        let weak = Rc::downgrade(self);
        let pending = defer({
            let weak = weak.clone();
            move || {
                if let Some(service) = weak.upgrade() {
                    service.release_recreation(id);
                }
            }
        });
        self.recreations.spawn_local(async move {
            let _pending = pending;
            for attempt in 0.. {
                let Some(service) = weak.upgrade() else {
                    return;
                };
                let recreated =
                    contain_future("search.recreate", service.recreate(reason, &mut generation))
                        .await;
                let life = match recreated {
                    Ok(Ok(life)) => life,
                    Ok(Err(_)) => None,
                    Err(report) => {
                        report.log_agent(
                            &*service.logger,
                            "Transcript search index recreation failed.",
                            &[],
                        );
                        None
                    }
                };
                if let Some(life) = life {
                    service.finish_recreation(id);
                    service.note_durable();
                    service.resync(&life).await;
                    return;
                }
                if !service.running() || generation.is_cancelled() {
                    service.finish_recreation(id);
                    return;
                }
                service.warn(
                    "Transcript search index recreation failed.",
                    "SEARCH_INDEX_RECREATE_FAILED",
                    [("reason", json!(reason.reason()))],
                );
                drop(service);
                let delay = RESTART_DELAYS[attempt.min(RESTART_DELAYS.len() - 1)];
                tokio::select! { biased;
                    () = generation.cancelled() => {},
                    () = sleep(delay) => {},
                }
            }
        });
    }

    fn release_recreation(&self, id: u64) -> bool {
        let owned = self.recreation_pending.get() == Some(id);
        if owned {
            self.recreation_pending.set(None);
        }
        owned
    }

    fn finish_recreation(self: &Rc<Self>, id: u64) {
        if self.release_recreation(id) {
            self.note_status();
        }
    }

    async fn recreate(
        self: &Rc<Self>,
        reason: IndexRecreation,
        generation: &mut CancellationToken,
    ) -> SearchResult<Option<CancellationToken>> {
        let _lifecycle = tokio::select! { biased;
            () = generation.cancelled() => return Ok(None),
            lifecycle = self.lifecycle.lock() => lifecycle,
        };
        self.settle_filesystem().await;
        if !self.running() || generation.is_cancelled() {
            return Ok(None);
        }
        let life = CancellationToken::new();
        self.lifetime.replace(life.clone()).cancel();
        *generation = life.clone();
        self.clear_counts_retry();
        self.reject_ingest();
        self.reject_readers();
        let opened = async {
            self.remove_index_files(reason).await?;
            self.forget_index_counts();
            self.note_status();
            self.admit(Role::Indexer, &life).await?;
            for index in 0..self.readers.slots.len() {
                self.admit(Role::Reader(index), &life).await?;
            }
            Ok::<_, SearchServiceError>(())
        }
        .await;
        if let Err(error) = opened {
            self.stop_workers().await;
            self.note_status();
            return Err(error);
        }
        self.watch(Role::Indexer);
        for index in 0..self.readers.slots.len() {
            self.watch(Role::Reader(index));
        }
        Ok(Some(life))
    }

    async fn remove_index_files(&self, reason: IndexRecreation) -> SearchResult<()> {
        self.stop_workers().await;
        let path = self.db_path.clone();
        let removal = self.index_removal;
        self.filesystem
            .spawn_blocking(move || {
                test_fault::reach_blocking(fault_points::INDEX_REMOVAL, &path);
                removal(&path)
            })
            .await
            .map_err(std::io::Error::other)??;
        self.warn(
            "Transcript search index recreated.",
            "SEARCH_INDEX_RECREATED",
            [("reason", json!(reason.reason()))],
        );
        Ok(())
    }

    async fn stop_workers(&self) {
        let [first, second] = &self.readers.slots;
        let _ = tokio::join!(
            first.worker.stop(CLOSE_TIMEOUT),
            second.worker.stop(CLOSE_TIMEOUT),
            self.indexer.stop(CLOSE_TIMEOUT)
        );
        self.reset_reader_slots();
    }
}
