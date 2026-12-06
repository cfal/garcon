use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    path::{Path, PathBuf},
    rc::Rc,
    sync::{Arc, LazyLock},
    time::{Duration, Instant},
};

use garcon_base::log::{Logger, ScopedLogger, create_logger};
use rusqlite::{Connection, OpenFlags};
use serde_json::json;
use tokio::sync::Semaphore;
use tokio_util::{sync::CancellationToken, task::TaskTracker};

use crate::connection_entry::ConnectionEntry;

use super::{LedgerKey, TranscriptLedgerStore};

static LOGGER: LazyLock<ScopedLogger> = LazyLock::new(|| create_logger("ledger:checkpoint"));

#[derive(Clone, Copy)]
struct Policy {
    commits: u32,
    bytes: usize,
    lag_frames: i64,
    log_frames: i64,
}

struct Job {
    cancel: CancellationToken,
    joined: CancellationToken,
    rerun_needed: Cell<bool>,
}

pub(super) struct PassiveCheckpoints {
    jobs: RefCell<HashMap<LedgerKey, Rc<Job>>>,
    retiring: RefCell<Vec<Rc<str>>>,
    sealed: Cell<bool>,
    permits: Arc<Semaphore>,
    lag: RefCell<HashMap<String, LastWarning>>,
    policy: Cell<Policy>,
    #[cfg(test)]
    before_close: RefCell<Option<BeforeClose>>,
    #[cfg(test)]
    events: RefCell<Vec<(&'static str, serde_json::Value)>>,
}

impl Default for PassiveCheckpoints {
    fn default() -> Self {
        Self {
            jobs: RefCell::default(),
            retiring: RefCell::default(),
            sealed: Cell::default(),
            permits: Arc::new(Semaphore::new(2)),
            lag: RefCell::default(),
            policy: Cell::new(Policy {
                commits: 128,
                bytes: 2 * 1024 * 1024,
                lag_frames: 4_096,
                log_frames: 8_192,
            }),
            #[cfg(test)]
            before_close: RefCell::default(),
            #[cfg(test)]
            events: RefCell::default(),
        }
    }
}

impl PassiveCheckpoints {
    fn schedule(self: &Rc<Self>, tasks: &TaskTracker, due: DueCheckpoint) {
        let DueCheckpoint { key, path } = due;
        if self.sealed.get()
            || self
                .retiring
                .borrow()
                .iter()
                .any(|chat| chat.as_ref() == key.chat_id())
        {
            return;
        }
        let mut active = self.jobs.borrow_mut();
        if let Some(job) = active.get(&key) {
            if !job.cancel.is_cancelled() {
                job.rerun_needed.set(true);
            }
            return;
        }
        let job = Rc::new(Job {
            cancel: CancellationToken::new(),
            joined: CancellationToken::new(),
            rerun_needed: Cell::new(false),
        });
        active.insert(key.clone(), job.clone());
        let scheduler = self.clone();
        tasks.spawn_local(async move {
            scheduler.run(key, path, job).await;
        });
    }

    async fn run(&self, key: LedgerKey, path: PathBuf, job: Rc<Job>) {
        loop {
            let permit = tokio::select! {
                biased;
                () = job.cancel.cancelled() => break,
                Ok(permit) = self.permits.clone().acquire_owned() => permit,
                else => break,
            };
            let db_path = path.clone();
            let cancel = job.cancel.clone();
            #[cfg(test)]
            let before_close = self.before_close.borrow_mut().take();
            let result = tokio::task::spawn_blocking(move || {
                if cancel.is_cancelled() {
                    return None;
                }
                Some(checkpoint(
                    &db_path,
                    #[cfg(test)]
                    before_close,
                ))
            })
            .await;
            drop(permit);
            if job.cancel.is_cancelled() {
                break;
            }
            match result {
                Ok(Some(Ok(frames))) => self.observe(key.chat_id(), frames),
                Ok(Some(Err(error))) => {
                    let code = error.sqlite_error().map(|error| error.extended_code);
                    LOGGER.warn(&format!(
                        "ledger PASSIVE checkpoint failed {}",
                        json!({
                            "chat_id": key.chat_id(), "sqlite_code": code,
                        })
                    ));
                }
                Err(_) => LOGGER.warn(&format!(
                    "ledger PASSIVE checkpoint worker lost {}",
                    json!({
                        "chat_id": key.chat_id(),
                    })
                )),
                Ok(None) => break,
            }
            if !job.rerun_needed.replace(false) {
                break;
            }
        }
        self.jobs.borrow_mut().remove(&key);
        job.joined.cancel();
    }

    pub(super) async fn cancel_and_join(&self, chat: Option<&str>) {
        let joins = self
            .jobs
            .borrow()
            .iter()
            .filter(|(key, _)| chat.is_none_or(|id| key.chat_id() == id))
            .map(|(_, job)| {
                job.rerun_needed.set(false);
                job.cancel.cancel();
                job.joined.clone()
            })
            .collect::<Vec<_>>();
        for joined in joins {
            joined.cancelled().await;
        }
    }

    fn observe(&self, chat_id: &str, frames: Frames) {
        let Frames {
            busy,
            log_frames,
            checkpointed_frames,
        } = frames;
        let lag_frames = log_frames.saturating_sub(checkpointed_frames);
        let mut warnings = self.lag.borrow_mut();
        if busy == 0 && lag_frames == 0 && log_frames >= 0 && warnings.remove(chat_id).is_some() {
            let event = json!({
                "chat_id": chat_id, "log_frames": log_frames, "checkpointed_frames": checkpointed_frames,
            });
            LOGGER.info(&format!("ledger WAL checkpoint lag recovered {event}"));
            #[cfg(test)]
            self.events.borrow_mut().push(("recovered", event));
            return;
        }
        let policy = self.policy.get();
        let growth = lag_frames.max(log_frames);
        let now = Instant::now();
        if (lag_frames >= policy.lag_frames || log_frames >= policy.log_frames)
            && warnings.get(chat_id).is_none_or(|last| {
                growth >= last.frames.saturating_mul(2)
                    || now.duration_since(last.at) >= Duration::from_secs(60)
            })
        {
            warnings.insert(
                chat_id.into(),
                LastWarning {
                    frames: growth,
                    at: now,
                },
            );
            let event = json!({
                "chat_id": chat_id, "busy": busy, "log_frames": log_frames,
                "checkpointed_frames": checkpointed_frames, "lag_frames": lag_frames,
                "wal_bytes_est": (log_frames.max(0) as u64).saturating_mul(4096),
            });
            LOGGER.warn(&format!("ledger WAL checkpoint lag {event}"));
            #[cfg(test)]
            self.events.borrow_mut().push(("lag", event));
        }
    }
}

struct LastWarning {
    frames: i64,
    at: Instant,
}

#[derive(Debug)]
struct Frames {
    busy: i64,
    log_frames: i64,
    checkpointed_frames: i64,
}

fn checkpoint(
    path: &Path,
    #[cfg(test)] before_close: Option<BeforeClose>,
) -> rusqlite::Result<Frames> {
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    #[cfg(feature = "test-support")]
    let db = {
        let mut db = db;
        crate::storage_gate::track_handle(&mut db);
        db
    };
    let result = (|| {
        db.busy_timeout(Duration::ZERO)?;
        // Opens the WAL pager before asking SQLite to checkpoint this connection.
        db.query_row("PRAGMA schema_version", [], |_| Ok(()))?;
        #[cfg(feature = "test-support")]
        crate::storage_gate::sqlite_entry("backgroundPassiveCheckpoint");
        db.query_row("PRAGMA wal_checkpoint(PASSIVE)", [], |row| {
            Ok(Frames {
                busy: row.get(0)?,
                log_frames: row.get(1)?,
                checkpointed_frames: row.get(2)?,
            })
        })
    })();
    #[cfg(test)]
    let after_close = before_close.map(BeforeClose::hold);
    db.close().map_err(|(_, error)| error)?;
    #[cfg(test)]
    if let Some(closed) = after_close {
        let _ = closed.send(());
    }
    result
}

#[cfg(test)]
struct BeforeClose {
    entered: tokio::sync::oneshot::Sender<()>,
    release: tokio::sync::oneshot::Receiver<()>,
    closed: tokio::sync::oneshot::Sender<()>,
}

#[cfg(test)]
impl BeforeClose {
    fn hold(self) -> tokio::sync::oneshot::Sender<()> {
        let _ = self.entered.send(());
        let _ = self.release.blocking_recv();
        self.closed
    }
}

#[must_use = "hold the retirement guard through the protected operation"]
pub(super) struct PassiveCheckpointRetirementGuard<'a> {
    scheduler: &'a PassiveCheckpoints,
    chat: Rc<str>,
}

impl Drop for PassiveCheckpointRetirementGuard<'_> {
    fn drop(&mut self) {
        self.scheduler
            .retiring
            .borrow_mut()
            .retain(|guard| !Rc::ptr_eq(guard, &self.chat));
    }
}

pub(super) struct DueCheckpoint {
    key: LedgerKey,
    path: PathBuf,
}

impl TranscriptLedgerStore {
    pub(crate) fn record_checkpoint_commit(
        entry: &mut ConnectionEntry,
        bytes: impl FnOnce() -> usize,
    ) {
        let memory = &mut entry.memory;
        if memory.checkpoint_key.is_some() {
            memory.commits_since_checkpoint = memory.commits_since_checkpoint.saturating_add(1);
            memory.bytes_since_checkpoint = memory.bytes_since_checkpoint.saturating_add(bytes());
        }
    }

    pub(super) fn take_due_checkpoint(&self, entry: &mut ConnectionEntry) -> Option<DueCheckpoint> {
        let memory = &mut entry.memory;
        let key = memory.checkpoint_key.as_ref()?;
        let policy = self.passive_checkpoints.policy.get();
        if memory.commits_since_checkpoint >= policy.commits
            || memory.bytes_since_checkpoint >= policy.bytes
        {
            memory.commits_since_checkpoint = 0;
            memory.bytes_since_checkpoint = 0;
            return Some(DueCheckpoint {
                key: key.clone(),
                path: Path::new(&entry.directory).join("ledger.sqlite"),
            });
        }
        None
    }

    pub(super) fn schedule_passive_checkpoint(&self, due: Option<DueCheckpoint>) {
        if let Some(due) = due {
            self.passive_checkpoints
                .schedule(self.lifecycle_tasks(), due);
        }
    }

    pub(super) async fn retire_passive_checkpoints(
        &self,
        chat_id: &str,
    ) -> PassiveCheckpointRetirementGuard<'_> {
        let scheduler = &self.passive_checkpoints;
        let chat = Rc::from(chat_id);
        scheduler.retiring.borrow_mut().push(Rc::clone(&chat));
        let guard = PassiveCheckpointRetirementGuard { scheduler, chat };
        scheduler.cancel_and_join(Some(chat_id)).await;
        guard
    }

    pub(super) async fn seal_passive_checkpoints(&self) {
        self.passive_checkpoints.sealed.set(true);
        self.passive_checkpoints.cancel_and_join(None).await;
    }

    pub(super) fn forget_checkpoint_warning(&self, chat_id: &str) {
        self.passive_checkpoints.lag.borrow_mut().remove(chat_id);
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn configure_passive_checkpoints_for_test(
        &self,
        commits: u32,
        bytes: usize,
        lag_frames: i64,
        log_frames: i64,
    ) {
        self.passive_checkpoints.policy.set(Policy {
            commits,
            bytes,
            lag_frames,
            log_frames,
        });
    }
}

#[cfg(test)]
mod tests;
