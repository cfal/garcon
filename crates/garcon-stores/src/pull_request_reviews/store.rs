use std::{cell::RefCell, collections::HashMap, error::Error, path::Path};

use garcon_base::{
    errors::ErrorInput,
    log::{Logger, create_logger},
};
use garcon_contract::{
    executors::{ExecutorId, effective_executor_id},
    gh::{GhRepositoryIdentity, PullRequestSummary},
    gh_identity::gh_repository_identity,
    pull_request_reviews::{
        PULL_REQUEST_REVIEW_MAX_REPOSITORIES, PULL_REQUEST_REVIEW_MAX_RUNNING,
        PULL_REQUEST_REVIEW_RUN_PAGE_SIZE, PullRequestReviewNewChatTarget, PullRequestReviewPost,
        PullRequestReviewRepository, PullRequestReviewRepositoryInput, PullRequestReviewRun,
        PullRequestReviewRunState, PullRequestReviewScan, PullRequestReviewTrigger,
        is_active_pull_request_review_run,
    },
    scheduled_prompts::NewChatScheduledPromptTarget,
};
use garcon_interface::diagnostics::diagnostic_error_code;
use garcon_js::Number;
use indexmap::IndexMap;
use rusqlite::{
    Connection, OptionalExtension, Params, Row, Transaction, TransactionBehavior, params,
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};

use super::{
    errors::{review_conflict, review_storage_unavailable},
    schema::{PENDING_REVIEW_POST_RECOVERY, pull_request_review_schema},
};
use crate::error::{StoreError, StoreResult};
use crate::private_sqlite::{
    configure_durable_sqlite, open_private_sqlite_database, secure_private_sqlite_sidecars,
};

type Result<T> = StoreResult<T>;
pub const REVIEW_HISTORY_BATCH_SIZE: usize = 100;
const SQL_HISTORY_BATCH_SIZE: i64 = REVIEW_HISTORY_BATCH_SIZE as i64;
const SQL_PAGE_LIMIT: i64 = PULL_REQUEST_REVIEW_RUN_PAGE_SIZE as i64 + 1;
const RUN_COLUMNS: &str = "id, repository_id, number, head_sha, state, created_at, payload_json";
const ACTIVE: &str = "state IN ('queued','reviewing','needs-input')";
const PENDING_ARCHIVAL: &str = "chat_id IS NOT NULL AND chat_archived = 0 AND state NOT IN ('queued','reviewing','needs-input')
  AND EXISTS (SELECT 1 FROM review_pulls WHERE repository_id = review_runs.repository_id AND number = review_runs.number AND closed_at IS NOT NULL)";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredRepository {
    pub id: String,
    #[serde(flatten)]
    pub input: PullRequestReviewRepositoryInput,
    pub name_with_owner: String,
    pub url: String,
    pub viewer_login: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

impl StoredRepository {
    pub fn from_repository(repository: PullRequestReviewRepository) -> Self {
        Self {
            id: repository.id,
            input: repository.input,
            name_with_owner: repository.name_with_owner,
            url: repository.url,
            viewer_login: repository.viewer_login,
            created_at: repository.created_at,
            updated_at: repository.updated_at,
        }
    }

    pub fn target(&self) -> &NewChatScheduledPromptTarget {
        let PullRequestReviewNewChatTarget::NewChat(target) = &self.input.target;
        target
    }

    pub fn executor_id(&self) -> ExecutorId {
        effective_executor_id(self.target().executor_id.as_deref())
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredRun {
    pub id: String,
    pub repository_id: String,
    pub number: Number,
    pub head_sha: String,
    pub state: PullRequestReviewRunState,
    pub created_at: String,
    #[serde(flatten)]
    pub payload: RunPayload,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunPayload {
    pub title: String,
    pub reviewed_sha: Option<String>,
    pub trigger: PullRequestReviewTrigger,
    pub message: Option<String>,
    pub chat_id: Option<String>,
    pub turn_id: Option<String>,
    pub started_at: Option<String>,
    pub finished_at: Option<String>,
    pub post: PullRequestReviewPost,
    pub chat_archived: bool,
}

impl StoredRun {
    pub fn project(self, chat_available: bool) -> PullRequestReviewRun {
        PullRequestReviewRun {
            id: self.id,
            repository_id: self.repository_id,
            number: self.number,
            title: self.payload.title,
            head_sha: self.head_sha,
            reviewed_sha: self.payload.reviewed_sha,
            state: self.state,
            trigger: self.payload.trigger,
            message: self.payload.message,
            chat_id: self.payload.chat_id,
            chat_available,
            created_at: self.created_at,
            started_at: self.payload.started_at,
            finished_at: self.payload.finished_at,
            post: self.payload.post,
        }
    }
}

pub struct StoredRunDetail {
    pub run: StoredRun,
    pub review: Option<String>,
}

pub struct StoredRunPage {
    pub runs: Vec<StoredRun>,
    pub next_cursor: Option<String>,
}

#[derive(Clone)]
pub struct ReviewRunCursor {
    pub created_at: String,
    pub sequence: i64,
}

impl ReviewRunCursor {
    fn bounds(cursor: Option<&Self>) -> (&str, i64) {
        cursor.map_or(("\u{ffff}", 9_007_199_254_740_991), |cursor| {
            (&cursor.created_at, cursor.sequence)
        })
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewSelectionHistory {
    pub active: bool,
    pub completed: bool,
    pub stopped: bool,
    pub attempts: u64,
}

pub struct PullRequestReviewStore {
    database: RefCell<Option<Connection>>,
    run_revisions: RefCell<HashMap<String, u64>>,
    #[cfg(any(test, feature = "test-support"))]
    before_commit: Option<BeforeCommit>,
}

#[cfg(any(test, feature = "test-support"))]
type BeforeCommit = Box<dyn Fn(&Connection) -> Result<()> + Send>;

#[cfg(any(test, feature = "test-support"))]
#[derive(Default)]
pub struct ReviewStoreTestOptions {
    pub after_database_open: Option<Box<dyn FnOnce() -> Result<()> + Send>>,
    pub before_commit: Option<BeforeCommit>,
}

impl PullRequestReviewStore {
    pub fn open(workspace_dir: &Path) -> Result<Self> {
        Self::open_database(
            workspace_dir,
            #[cfg(any(test, feature = "test-support"))]
            ReviewStoreTestOptions::default(),
        )
    }

    pub(super) fn open_database(
        workspace_dir: &Path,
        #[cfg(any(test, feature = "test-support"))] options: ReviewStoreTestOptions,
    ) -> Result<Self> {
        let path = workspace_dir.join("pull-request-reviews.sqlite");
        let open = || -> Result<Connection> {
            let database = open_private_sqlite_database(&path, || {
                #[cfg(any(test, feature = "test-support"))]
                if let Some(after_open) = options.after_database_open {
                    after_open()?;
                }
                Ok(())
            })?;
            configure_durable_sqlite(&database)?;
            let tx = Transaction::new_unchecked(&database, TransactionBehavior::Immediate)?;
            tx.execute_batch(&pull_request_review_schema())?;
            tx.execute("INSERT OR IGNORE INTO review_meta VALUES (1, 0)", [])?;
            tx.commit()?;
            secure_private_sqlite_sidecars(&path)?;
            Ok(database)
        };
        match open() {
            Ok(database) => Ok(Self {
                database: RefCell::new(Some(database)),
                run_revisions: RefCell::default(),
                #[cfg(any(test, feature = "test-support"))]
                before_commit: options.before_commit,
            }),
            Err(error) => {
                log_fault("open failed", error);
                Err(review_storage_unavailable().into())
            }
        }
    }

    pub fn available(&self) -> bool {
        self.database.borrow().is_some()
    }

    pub fn close(&self) {
        self.database.take();
    }

    pub(super) fn read<T>(&self, operation: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
        let outcome = {
            let database = self.database.borrow();
            let database = database.as_ref().ok_or_else(review_storage_unavailable)?;
            operation(database)
        };
        match outcome {
            Err(error) if error.domain_error().is_none() => {
                log_fault("fenced", error);
                self.close();
                Err(review_storage_unavailable().into())
            }
            result => result,
        }
    }

    pub(super) fn write<T>(&self, operation: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
        self.read(|database| {
            let tx = Transaction::new_unchecked(database, TransactionBehavior::Immediate)?;
            let before = database.total_changes();
            let current = operation(&tx)?;
            if database.total_changes() != before {
                tx.execute(
                    "UPDATE review_meta SET revision = revision + 1 WHERE singleton = 1",
                    [],
                )?;
                #[cfg(any(test, feature = "test-support"))]
                if let Some(before_commit) = &self.before_commit {
                    before_commit(&tx)?;
                }
            }
            tx.commit()?;
            Ok(current)
        })
    }

    pub fn revision(&self) -> Result<u64> {
        self.read(|db| {
            Ok(db
                .query_row(
                    "SELECT revision FROM review_meta WHERE singleton = 1",
                    [],
                    |row| unsigned(row, 0),
                )
                .optional()?
                .unwrap_or(0))
        })
    }

    pub fn list_repositories(&self) -> Result<Vec<PullRequestReviewRepository>> {
        self.read(|db| {
            rows(
                db,
                "SELECT payload_json, scan_json FROM review_repositories ORDER BY rowid",
                [],
                repository,
            )
        })
    }

    pub fn get_repository(&self, id: &str) -> Result<Option<PullRequestReviewRepository>> {
        self.read(|db| {
            Ok(db
                .query_row(
                    "SELECT payload_json, scan_json FROM review_repositories WHERE id = ?",
                    [id],
                    repository,
                )
                .optional()?)
        })
    }

    pub(super) fn repository_updated_at(&self, id: &str) -> Result<Option<String>> {
        self.read(|db| Ok(db.query_row(
            "SELECT json_extract(payload_json, '$.updatedAt') FROM review_repositories WHERE id = ?",
            [id], |row| row.get(0),
        ).optional()?))
    }

    pub fn insert_repository(
        &self,
        repository: &StoredRepository,
        scan: &PullRequestReviewScan,
        pulls: &[PullRequestSummary],
    ) -> Result<()> {
        self.write(|db| {
            let count = db.query_row("SELECT count(*) FROM (SELECT id FROM review_repositories UNION SELECT id FROM pr_connections)", [], |row| unsigned(row, 0))?;
            if count >= PULL_REQUEST_REVIEW_MAX_REPOSITORIES as u64 {
                return Err(review_conflict(format!("At most {PULL_REQUEST_REVIEW_MAX_REPOSITORIES} repositories can be connected.")).into());
            }
            let executor = repository.executor_id();
            let identity = assert_identity(db, repository, &executor)?;
            db.execute("INSERT INTO review_repositories (id, payload_json, scan_json, pulls_json, executor_id, repository_host, repository_name) VALUES (?, ?, ?, ?, ?, ?, ?)",
                params![repository.id, serde_json::to_string(repository)?, serde_json::to_string(scan)?, serde_json::to_string(pulls)?, executor, identity.host, identity.name_with_owner])?;
            Ok(())
        })
    }

    pub fn update_repository(&self, repository: &StoredRepository) -> Result<bool> {
        self.assert_legacy_repository_active(&repository.id)?;
        self.write(|db| {
            let executor = repository.executor_id();
            let identity = assert_identity(db, repository, &executor)?;
            Ok(db.execute("UPDATE review_repositories SET payload_json = ?, executor_id = ?, repository_host = ?, repository_name = ? WHERE id = ?",
                params![serde_json::to_string(repository)?, executor, identity.host, identity.name_with_owner, repository.id])? > 0)
        })
    }

    pub fn delete_repository(&self, id: &str) -> Result<bool> {
        self.assert_legacy_repository_active(id)?;
        let deleted = self.write(|db| {
            Ok(db.execute("DELETE FROM review_repositories WHERE id = ?", [id])? > 0)
        })?;
        if deleted {
            self.run_revisions.borrow_mut().remove(id);
        }
        Ok(deleted)
    }

    pub fn record_scan(
        &self,
        id: &str,
        scan: &PullRequestReviewScan,
        pulls: Option<&[PullRequestSummary]>,
    ) -> Result<bool> {
        self.assert_legacy_repository_active(id)?;
        self.write(|db| {
            let encoded = serde_json::to_string(scan)?;
            let Some(pulls) = pulls else {
                return Ok(db.execute("UPDATE review_repositories SET scan_json = ? WHERE id = ?", params![encoded, id])? > 0);
            };
            let pulls = serde_json::to_string(pulls)?;
            let changed = db.execute("UPDATE review_repositories SET scan_json = ?, pulls_json = ? WHERE id = ?", params![encoded, pulls, id])? > 0;
            if changed {
                db.execute("UPDATE review_pulls SET closed_at = ? WHERE repository_id = ? AND closed_at IS NULL
                    AND number NOT IN (SELECT json_extract(value, '$.number') FROM json_each(?))", params![scan.scanned_at, id, pulls])?;
                db.execute("UPDATE review_pulls SET closed_at = NULL WHERE repository_id = ? AND closed_at IS NOT NULL
                    AND number IN (SELECT json_extract(value, '$.number') FROM json_each(?))", params![id, pulls])?;
            }
            Ok(changed)
        })
    }

    pub fn pulls(&self, id: &str) -> Result<Vec<PullRequestSummary>> {
        self.read(|db| {
            Ok(db
                .query_row(
                    "SELECT pulls_json FROM review_repositories WHERE id = ?",
                    [id],
                    |row| json_column(row, 0),
                )
                .optional()?
                .unwrap_or_default())
        })
    }

    pub(super) fn pull(&self, id: &str, number: Number) -> Result<Option<PullRequestSummary>> {
        self.read(|db| {
            Ok(db.query_row(
                "SELECT value FROM json_each((SELECT pulls_json FROM review_repositories WHERE id = ?))
                 WHERE json_extract(value, '$.number') = ? LIMIT 1",
                params![id, number.0], |row| json_column(row, 0),
            ).optional()?)
        })
    }

    pub fn insert_run(&self, run: &StoredRun) -> Result<()> {
        self.write(|db| {
            db.execute(
                "INSERT OR IGNORE INTO review_pulls (repository_id, number) VALUES (?, ?)",
                params![run.repository_id, run.number.0],
            )?;
            let state = serde_json::to_value(run.state)?;
            db.execute(
                &format!("INSERT INTO review_runs ({RUN_COLUMNS}) VALUES (?, ?, ?, ?, ?, ?, ?)"),
                params![
                    run.id,
                    run.repository_id,
                    run.number.0,
                    run.head_sha,
                    state.as_str(),
                    run.created_at,
                    serde_json::to_string(&run.payload)?
                ],
            )?;
            Ok(())
        })?;
        self.touch_runs(&run.repository_id);
        Ok(())
    }

    pub fn update_run(
        &self,
        id: &str,
        change: impl FnOnce(StoredRun) -> Option<StoredRun>,
        review: Option<Option<&str>>,
    ) -> Result<Option<StoredRun>> {
        let updated = self.write(|db| {
            let Some(next) = db
                .query_row(
                    &format!("SELECT {RUN_COLUMNS} FROM review_runs WHERE id = ?"),
                    [id],
                    run_from_row,
                )
                .optional()?
                .and_then(change)
            else {
                return Ok(None);
            };
            let state = serde_json::to_value(next.state)?;
            let payload = serde_json::to_string(&next.payload)?;
            match review {
                Some(review) => db.execute(
                    "UPDATE review_runs SET state = ?, payload_json = ?, review = ? WHERE id = ?",
                    params![state.as_str(), payload, review, id],
                )?,
                None => db.execute(
                    "UPDATE review_runs SET state = ?, payload_json = ? WHERE id = ?",
                    params![state.as_str(), payload, id],
                )?,
            };
            Ok(Some(next))
        })?;
        if let Some(run) = &updated {
            self.touch_runs(&run.repository_id);
        }
        Ok(updated)
    }

    pub fn get_run(&self, id: &str) -> Result<Option<StoredRunDetail>> {
        self.read(|db| {
            Ok(db
                .query_row(
                    &format!("SELECT {RUN_COLUMNS}, review FROM review_runs WHERE id = ?"),
                    [id],
                    |row| {
                        Ok(StoredRunDetail {
                            run: run_from_row(row)?,
                            review: row.get(7)?,
                        })
                    },
                )
                .optional()?)
        })
    }

    pub fn run(&self, id: &str) -> Result<Option<StoredRun>> {
        self.read(|db| {
            Ok(db
                .query_row(
                    &format!("SELECT {RUN_COLUMNS} FROM review_runs WHERE id = ?"),
                    [id],
                    run_from_row,
                )
                .optional()?)
        })
    }

    pub fn runs_for_pull(
        &self,
        repository_id: &str,
        number: Number,
        cursor: Option<&ReviewRunCursor>,
    ) -> Result<StoredRunPage> {
        let (at, sequence) = ReviewRunCursor::bounds(cursor);
        self.read(|db| run_page(db, &format!("SELECT {RUN_COLUMNS}, rowid FROM review_runs WHERE repository_id = ? AND number = ?
            AND (created_at, rowid) < (?, ?) ORDER BY created_at DESC, rowid DESC LIMIT ?"),
            params![repository_id, number.0, at, sequence, SQL_PAGE_LIMIT]))
    }

    pub fn recovery_runs(&self, cursor: Option<&ReviewRunCursor>) -> Result<StoredRunPage> {
        let (at, sequence) = ReviewRunCursor::bounds(cursor);
        self.read(|db| run_page(db, &format!("SELECT {RUN_COLUMNS}, rowid FROM review_runs WHERE {PENDING_REVIEW_POST_RECOVERY}
            AND (created_at, rowid) < (?, ?) ORDER BY created_at DESC, rowid DESC LIMIT ?"),
            params![at, sequence, SQL_PAGE_LIMIT]))
    }

    pub fn pull_runs_revision(&self, repository_id: &str, number: Number) -> Result<u64> {
        self.read(|db| {
            Ok(db
                .query_row(
                    "SELECT revision FROM review_pulls WHERE repository_id = ? AND number = ?",
                    params![repository_id, number.0],
                    |row| unsigned(row, 0),
                )
                .optional()?
                .unwrap_or(0))
        })
    }

    pub fn runs_revision(&self, repository_id: &str) -> u64 {
        self.run_revisions
            .borrow()
            .get(repository_id)
            .copied()
            .unwrap_or(0)
    }

    fn touch_runs(&self, repository_id: &str) {
        *self
            .run_revisions
            .borrow_mut()
            .entry(repository_id.to_owned())
            .or_default() += 1;
    }

    pub fn latest_runs_for_open_pulls(&self, repository_id: &str) -> Result<Vec<StoredRun>> {
        self.read(|db| rows(db, &format!("SELECT {RUN_COLUMNS} FROM review_runs WHERE rowid IN (
            SELECT (SELECT rowid FROM review_runs WHERE repository_id = ? AND number = json_extract(pull.value, '$.number')
                ORDER BY created_at DESC, rowid DESC LIMIT 1)
            FROM json_each((SELECT pulls_json FROM review_repositories WHERE id = ?)) AS pull)"),
            [repository_id, repository_id], run_from_row))
    }

    pub fn has_active_run(&self, repository_id: &str, number: Number) -> Result<bool> {
        self.read(|db| has_active_run(db, repository_id, number))
    }

    pub(super) fn has_running_review(&self, id: &str) -> Result<bool> {
        self.read(|db| exists(db, "SELECT 1 FROM review_runs WHERE repository_id = ? AND state IN ('reviewing', 'needs-input') LIMIT 1", [id]))
    }

    pub fn has_unknown_post(&self, repository_id: &str) -> Result<bool> {
        self.read(|db| exists(db, "SELECT 1 FROM review_runs WHERE repository_id = ? AND json_extract(payload_json, '$.post.status') = 'unknown' LIMIT 1", [repository_id]))
    }

    pub fn mark_chat_removed(&self, chat_id: &str) -> Result<bool> {
        let repositories = self.write(|db| {
            let affected: Vec<String> = rows(db, "SELECT DISTINCT repository_id FROM review_runs WHERE chat_id = ?", [chat_id], |row| row.get(0))?;
            db.execute("UPDATE review_runs SET payload_json = json_set(payload_json, '$.chatId', NULL, '$.chatArchived', json('true')) WHERE chat_id = ?", [chat_id])?;
            Ok(affected)
        })?;
        for repository in &repositories {
            self.touch_runs(repository);
        }
        Ok(!repositories.is_empty())
    }

    pub fn selection_history(
        &self,
        repository_id: &str,
        number: Number,
        head: &str,
    ) -> Result<ReviewSelectionHistory> {
        self.read(|db| {
            let (stopped, attempts) = db.query_row("SELECT coalesce(max(state = 'stopped'), 0),
                coalesce(sum(trigger = 'auto' AND json_extract(payload_json, '$.startedAt') IS NOT NULL), 0)
                FROM review_runs WHERE rowid IN (
                    SELECT rowid FROM review_runs WHERE repository_id = ?1 AND number = ?2 AND head_sha = ?3
                    UNION SELECT rowid FROM review_runs WHERE repository_id = ?1 AND number = ?2 AND reviewed_sha = ?3)",
                params![repository_id, number.0, head], |row| Ok((row.get::<_, bool>(0)?, unsigned(row, 1)?)))?;
            let completed = exists(db, "SELECT 1 FROM review_runs WHERE repository_id = ? AND number = ? AND reviewed_sha = ? AND state = 'completed' LIMIT 1", params![repository_id, number.0, head])?;
            Ok(ReviewSelectionHistory { active: has_active_run(db, repository_id, number)?, completed, stopped, attempts })
        })
    }

    pub fn automatic_runs_since(&self, repository_id: &str, since: &str) -> Result<u64> {
        self.read(|db| Ok(db.query_row("SELECT count(*) FROM review_runs WHERE repository_id = ? AND trigger = 'auto' AND json_extract(payload_json, '$.startedAt') > ?", params![repository_id, since], |row| unsigned(row, 0))?))
    }

    pub fn queued_automatic_run_count(&self, repository_id: &str) -> Result<u64> {
        self.read(|db| Ok(db.query_row("SELECT count(*) FROM review_runs WHERE repository_id = ? AND trigger = 'auto' AND state = 'queued'", [repository_id], |row| unsigned(row, 0))?))
    }

    pub fn mark_outdated(&self, repository_id: &str, number: Number, head: &str) -> Result<usize> {
        let changed = self.write(|db| Ok(db.execute("UPDATE review_runs SET state = 'outdated',
            payload_json = json_set(payload_json, '$.message', 'The pull request has new commits.') WHERE rowid IN (
            SELECT rowid FROM review_runs WHERE repository_id = ? AND number = ? AND state = 'completed'
              AND reviewed_sha != ? LIMIT ?)", params![repository_id, number.0, head, SQL_HISTORY_BATCH_SIZE])?))?;
        if changed != 0 {
            self.touch_runs(repository_id);
        }
        Ok(changed)
    }

    pub fn recent_runs(&self, limit: usize) -> Result<Vec<StoredRun>> {
        self.read(|db| {
            let sql_limit = [i64::try_from(limit).unwrap_or(i64::MAX)];
            let recovery = rows(db, &format!("SELECT {RUN_COLUMNS} FROM review_runs WHERE {PENDING_REVIEW_POST_RECOVERY} ORDER BY created_at DESC, rowid DESC LIMIT ?"), sql_limit, run_from_row)?;
            let recent = rows(db, &format!("SELECT {RUN_COLUMNS} FROM review_runs ORDER BY created_at DESC, rowid DESC LIMIT ?"), sql_limit, run_from_row)?;
            let runs: IndexMap<_, _> = recovery.into_iter().chain(recent).map(|run| (run.id.clone(), run)).collect();
            Ok(runs.into_values().take(limit).collect())
        })
    }

    pub fn active_runs(&self) -> Result<Vec<StoredRun>> {
        self.read(|db| rows(db, &format!("SELECT {RUN_COLUMNS} FROM review_runs WHERE {ACTIVE} ORDER BY created_at, rowid"), [], run_from_row))
    }

    pub fn next_runnable(&self) -> Result<Option<StoredRun>> {
        self.read(|db| {
            Ok(db.query_row(&format!("SELECT {RUN_COLUMNS} FROM review_runs AS candidate
                WHERE state = 'queued' AND NOT EXISTS (
                    SELECT 1 FROM review_runs AS active WHERE active.repository_id = candidate.repository_id
                    AND active.state IN ('reviewing', 'needs-input')
                ) AND (SELECT count(*) FROM review_runs WHERE state IN ('reviewing', 'needs-input')) < ?
                ORDER BY created_at, rowid LIMIT 1"), [PULL_REQUEST_REVIEW_MAX_RUNNING as i64], run_from_row).optional()?)
        })
    }

    pub(super) fn can_claim_repository(&self, repo: &str) -> Result<bool> {
        self.read(|db| {
            Ok(db.query_row(
                "SELECT count(*) < ? AND coalesce(sum(repository_id = ?), 0) = 0
                FROM review_runs WHERE state IN ('reviewing', 'needs-input')",
                params![PULL_REQUEST_REVIEW_MAX_RUNNING as i64, repo],
                |row| row.get(0),
            )?)
        })
    }

    pub fn interrupt_queued_automatic_runs(&self, repository_id: &str, now: &str) -> Result<usize> {
        let changed = self.write(|db| Ok(db.execute("UPDATE review_runs SET state = 'interrupted',
          payload_json = json_set(payload_json, '$.finishedAt', ?, '$.message', 'Repository settings changed before the automatic review started.')
          WHERE repository_id = ? AND trigger = 'auto' AND state = 'queued'", params![now, repository_id])?))?;
        if changed != 0 {
            self.touch_runs(repository_id);
        }
        Ok(changed)
    }

    pub fn interrupt_active_runs(&self, now: &str) -> Result<usize> {
        let active = self.active_runs()?;
        for run in &active {
            self.update_run(
                &run.id,
                |mut run| {
                    if !is_active_pull_request_review_run(run.state) {
                        return None;
                    }
                    run.state = PullRequestReviewRunState::Interrupted;
                    run.payload.finished_at = Some(now.to_owned());
                    run.payload.message =
                        Some("The controller restarted during this review.".to_owned());
                    Some(run)
                },
                None,
            )?;
        }
        Ok(active.len())
    }

    pub fn closed_pulls(&self, repository_id: &str, after_number: Number) -> Result<Vec<Number>> {
        self.read(|db| rows(db, "SELECT number FROM review_pulls WHERE repository_id = ? AND closed_at IS NOT NULL AND number > ? ORDER BY number LIMIT ?",
            params![repository_id, after_number.0, SQL_HISTORY_BATCH_SIZE], |row| Ok(Number(row.get(0)?))))
    }

    pub fn runs_to_archive(
        &self,
        repository_id: &str,
        number: Number,
        after_sequence: i64,
    ) -> Result<Vec<(StoredRun, i64)>> {
        self.read(|db| rows(db, &format!("SELECT {RUN_COLUMNS}, rowid FROM review_runs WHERE repository_id = ? AND number = ? AND rowid > ?
            AND {PENDING_ARCHIVAL} ORDER BY rowid LIMIT ?"), params![repository_id, number.0, after_sequence, SQL_HISTORY_BATCH_SIZE],
            |row| Ok((run_from_row(row)?, row.get(7)?))))
    }

    pub fn is_run_pending_archival(&self, id: &str, chat_id: &str) -> Result<bool> {
        self.read(|db| {
            exists(
                db,
                &format!(
                    "SELECT 1 FROM review_runs WHERE id = ? AND chat_id = ? AND {PENDING_ARCHIVAL}"
                ),
                [id, chat_id],
            )
        })
    }

    pub fn prune_closed_runs(&self, repository_id: &str, before: &str) -> Result<usize> {
        let changed = self.write(|db| Ok(db.execute(&format!("DELETE FROM review_runs WHERE rowid IN (
            SELECT run.rowid FROM review_pulls AS pull INDEXED BY review_pulls_closed
            CROSS JOIN review_runs AS run INDEXED BY review_runs_prunable
            WHERE pull.repository_id = ? AND pull.closed_at < ? AND run.repository_id = pull.repository_id AND run.number = pull.number
                AND run.state NOT IN ('queued','reviewing','needs-input') AND (run.chat_id IS NULL OR run.chat_archived = 1)
                AND NOT {PENDING_REVIEW_POST_RECOVERY} LIMIT ?)"), params![repository_id, before, SQL_HISTORY_BATCH_SIZE])?))?;
        if changed != 0 {
            self.touch_runs(repository_id);
        }
        Ok(changed)
    }

    pub fn prune_closed_pulls(&self, repository_id: &str, before: &str) -> Result<usize> {
        self.write(|db| Ok(db.execute("DELETE FROM review_pulls WHERE rowid IN (
            SELECT rowid FROM review_pulls WHERE repository_id = ? AND closed_at < ?
            AND NOT EXISTS (SELECT 1 FROM review_runs WHERE repository_id = review_pulls.repository_id AND number = review_pulls.number) LIMIT ?)",
            params![repository_id, before, SQL_HISTORY_BATCH_SIZE])?))
    }
}

fn log_fault(reason: &str, error: StoreError) {
    let error: Box<dyn Error> = error.into();
    create_logger("pull-request-review-store").warn(&format!(
        "Pull request review storage {reason}. {{ errorCode: {} }}",
        diagnostic_error_code(ErrorInput::Error(error.as_ref()))
    ));
}

#[cfg(feature = "test-support")]
thread_local! {
    static REVIEW_JSON_BYTES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(feature = "test-support")]
pub fn take_review_json_bytes() -> usize {
    REVIEW_JSON_BYTES.with(|bytes| bytes.replace(0))
}

pub(super) fn json_column<T: DeserializeOwned>(row: &Row<'_>, index: usize) -> rusqlite::Result<T> {
    let text: String = row.get(index)?;
    #[cfg(feature = "test-support")]
    REVIEW_JSON_BYTES.with(|bytes| bytes.set(bytes.get().saturating_add(text.len())));
    garcon_js::json::from_str(&text).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(
            index,
            rusqlite::types::Type::Text,
            Box::new(error),
        )
    })
}

fn unsigned(row: &Row<'_>, index: usize) -> rusqlite::Result<u64> {
    let value = row.get::<_, i64>(index)?;
    u64::try_from(value).map_err(|_| rusqlite::Error::IntegralValueOutOfRange(index, value))
}

fn repository(row: &Row<'_>) -> rusqlite::Result<PullRequestReviewRepository> {
    let stored: StoredRepository = json_column(row, 0)?;
    Ok(PullRequestReviewRepository {
        input: stored.input,
        id: stored.id,
        name_with_owner: stored.name_with_owner,
        url: stored.url,
        viewer_login: stored.viewer_login,
        created_at: stored.created_at,
        updated_at: stored.updated_at,
        scan: json_column(row, 1)?,
    })
}

fn run_from_row(row: &Row<'_>) -> rusqlite::Result<StoredRun> {
    let state =
        serde_json::from_value(serde_json::Value::String(row.get(4)?)).map_err(|error| {
            rusqlite::Error::FromSqlConversionFailure(
                4,
                rusqlite::types::Type::Text,
                Box::new(error),
            )
        })?;
    Ok(StoredRun {
        id: row.get(0)?,
        repository_id: row.get(1)?,
        number: Number(row.get(2)?),
        head_sha: row.get(3)?,
        state,
        created_at: row.get(5)?,
        payload: json_column(row, 6)?,
    })
}

pub(super) fn rows<T>(
    db: &Connection,
    sql: &str,
    parameters: impl Params,
    convert: impl FnMut(&Row<'_>) -> rusqlite::Result<T>,
) -> Result<Vec<T>> {
    Ok(db
        .prepare_cached(sql)?
        .query_map(parameters, convert)?
        .collect::<rusqlite::Result<_>>()?)
}

fn exists(db: &Connection, sql: &str, parameters: impl Params) -> Result<bool> {
    Ok(db
        .query_row(sql, parameters, |_| Ok(()))
        .optional()?
        .is_some())
}

fn assert_identity(
    db: &Connection,
    repository: &StoredRepository,
    executor: &str,
) -> Result<GhRepositoryIdentity> {
    let identity = gh_repository_identity(&repository.name_with_owner, &repository.url)
        .ok_or_else(|| review_conflict("The repository has an invalid GitHub identity."))?;
    if exists(
        db,
        "SELECT 1 FROM pr_connections WHERE id = ?",
        [&repository.id],
    )? {
        return Err(review_conflict("The connection ID is already in use.").into());
    }
    if exists(
        db,
        "SELECT id FROM review_repositories WHERE executor_id = ?1 AND repository_host = ?2 AND repository_name = ?3 AND id != ?4
         UNION ALL SELECT id FROM pr_connections WHERE executor_id = ?1 AND repository_host = ?2 AND repository_name = ?3",
        params![
            executor,
            identity.host,
            identity.name_with_owner,
            repository.id
        ],
    )? {
        return Err(review_conflict(format!(
            "{} is already connected on this executor.",
            repository.name_with_owner
        ))
        .into());
    }
    if exists(
        db,
        "SELECT 1 FROM pr_connections AS connected
         WHERE connected.repository_host = ?1 AND connected.repository_name = ?2
         AND (EXISTS(SELECT 1 FROM pr_workflow_triggers WHERE connection_id = connected.id)
              OR EXISTS(SELECT 1 FROM review_repositories WHERE id = connected.id))",
        params![identity.host, identity.name_with_owner],
    )? {
        return Err(review_conflict(
            "A workflow trigger already owns pull request automation for this repository.",
        )
        .into());
    }
    Ok(identity)
}

fn has_active_run(db: &Connection, repository_id: &str, number: Number) -> Result<bool> {
    exists(
        db,
        &format!(
            "SELECT 1 FROM review_runs WHERE repository_id = ? AND number = ? AND {ACTIVE} LIMIT 1"
        ),
        params![repository_id, number.0],
    )
}

fn run_page(db: &Connection, sql: &str, parameters: impl Params) -> Result<StoredRunPage> {
    let mut rows = rows(db, sql, parameters, |row| {
        Ok((run_from_row(row)?, row.get::<_, i64>(7)?))
    })?;
    let next_cursor = if rows.len() > PULL_REQUEST_REVIEW_RUN_PAGE_SIZE {
        rows.truncate(PULL_REQUEST_REVIEW_RUN_PAGE_SIZE);
        rows.last()
            .map(|(run, sequence)| serde_json::to_string(&(&run.created_at, sequence)))
            .transpose()?
    } else {
        None
    };
    Ok(StoredRunPage {
        runs: rows.into_iter().map(|(run, _)| run).collect(),
        next_cursor,
    })
}

#[cfg(test)]
mod tests;
