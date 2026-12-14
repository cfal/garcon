use garcon_contract::{
    executor_path::ExecutorPath,
    gh::{GhRepositoryIdentity, PullRequestListResult, PullRequestSummary},
    gh_identity::{gh_repository_identity, same_gh_repository},
    pull_request_browser::{PullRequestBrowserList, PullRequestConnection},
    pull_request_reviews::{
        PULL_REQUEST_REVIEW_MAX_REPOSITORIES, PullRequestReviewRepository, PullRequestReviewScan,
        PullRequestReviewScanStatus,
    },
};
use garcon_js::clock::to_iso_string;
use rusqlite::{OptionalExtension, params};

use crate::error::StoreResult;

use super::{
    database::ReferenceDelta,
    errors::{review_conflict, review_invalid, review_not_found},
    schema::PENDING_REVIEW_POST_RECOVERY,
    store::{PullRequestReviewStore, StoredRepository, json_column, rows},
};

impl PullRequestReviewStore {
    pub fn pull_request_connections(&self) -> StoreResult<Vec<PullRequestConnection>> {
        let browser = self.browser_connections()?;
        let mut connections: Vec<_> = self
            .list_repositories()?
            .into_iter()
            .filter(|legacy| !browser.iter().any(|connection| legacy.id == connection.id))
            .map(legacy_connection)
            .collect::<StoreResult<_>>()?;
        connections.extend(browser);
        Ok(connections)
    }

    pub fn browser_connections(&self) -> StoreResult<Vec<PullRequestConnection>> {
        self.read(|db| {
            rows(
                db,
                "SELECT payload_json FROM pr_connections ORDER BY id",
                [],
                |row| json_column(row, 0),
            )
        })
    }

    pub fn require_pull_request_connection(&self, id: &str) -> StoreResult<PullRequestConnection> {
        if let Some(connection) = self.browser_connection(id)? {
            return Ok(connection);
        }
        self.get_repository(id)?
            .map(legacy_connection)
            .transpose()?
            .ok_or_else(|| review_not_found("Repository connection").into())
    }

    pub fn browser_connection(&self, id: &str) -> StoreResult<Option<PullRequestConnection>> {
        self.read(|db| {
            Ok(db
                .query_row(
                    "SELECT payload_json FROM pr_connections WHERE id = ?",
                    [id],
                    |row| json_column(row, 0),
                )
                .optional()?)
        })
    }

    pub fn browser_pulls(&self, id: &str) -> StoreResult<PullRequestBrowserList> {
        let connection = self.require_pull_request_connection(id)?;
        let pulls = self.read(|db| {
            Ok(db
                .query_row(
                    "SELECT pulls_json FROM pr_connections WHERE id = ?",
                    [id],
                    |row| json_column(row, 0),
                )
                .optional()?)
        })?;
        Ok(PullRequestBrowserList {
            connection,
            pulls: match pulls {
                Some(pulls) => pulls,
                None => self.pulls(id)?,
            },
        })
    }

    pub fn connect_browser_repository(
        &self,
        id: String,
        executor_id: String,
        project_path: ExecutorPath,
        list: PullRequestListResult,
        now: i64,
        delta: &mut Option<ReferenceDelta>,
    ) -> StoreResult<PullRequestConnection> {
        let found = list
            .repo
            .ok_or_else(|| review_invalid("This folder has no GitHub repository."))?;
        let identity = gh_repository_identity(&found.name_with_owner, &found.url)
            .ok_or_else(|| review_invalid("The checkout has an invalid GitHub identity."))?;
        let now = to_iso_string(now)?;
        let connection = PullRequestConnection {
            id,
            executor_id,
            project_path,
            repository: identity,
            url: found.url,
            viewer_login: list.viewer_login,
            updated_at: now.clone(),
            legacy_review: false,
            scan: PullRequestReviewScan {
                status: PullRequestReviewScanStatus::Ok,
                scanned_at: Some(now),
                message: None,
            },
        };
        self.write(|db| {
            if db.query_row(
                "SELECT EXISTS(SELECT 1 FROM review_repositories WHERE id = ?)",
                [&connection.id], |row| row.get::<_, bool>(0),
            )? {
                return Err(review_conflict("The connection ID is already in use.").into());
            }
            if db.query_row(
                "SELECT EXISTS(SELECT 1 FROM review_repositories WHERE executor_id = ?1 AND repository_host = ?2 AND repository_name = ?3
                 UNION ALL SELECT 1 FROM pr_connections WHERE executor_id = ?1 AND repository_host = ?2 AND repository_name = ?3)",
                params![connection.executor_id, connection.repository.host, connection.repository.name_with_owner],
                |row| row.get::<_, bool>(0),
            )? {
                return Err(review_conflict("This repository is already connected on the selected executor.").into());
            }
            let count: i64 = db.query_row(
                "SELECT count(*) FROM (SELECT id FROM pr_connections UNION SELECT id FROM review_repositories)",
                [], |row| row.get(0),
            )?;
            if usize::try_from(count).unwrap_or(usize::MAX) >= PULL_REQUEST_REVIEW_MAX_REPOSITORIES {
                return Err(review_conflict(format!("At most {PULL_REQUEST_REVIEW_MAX_REPOSITORIES} repositories can be connected.")).into());
            }
            db.execute(
                "INSERT INTO pr_connections (id, payload_json, pulls_json, executor_id, repository_host, repository_name) VALUES (?, ?, ?, ?, ?, ?)",
                params![connection.id, serde_json::to_string(&connection)?, serde_json::to_string(&list.pulls)?, connection.executor_id, connection.repository.host, connection.repository.name_with_owner],
            )?;
            Ok(())
        })?;
        *delta = Some(ReferenceDelta::BrowserConnection {
            repository: connection.id.clone(),
            executor: connection.executor_id.clone(),
        });
        Ok(connection)
    }

    pub fn assert_legacy_repository_active(&self, id: &str) -> StoreResult<()> {
        if self.browser_connection(id)?.is_some() {
            return Err(review_conflict("The repository moved to independent pull request browsing. Its review history is read-only.").into());
        }
        Ok(())
    }

    pub fn handover_legacy_repository(
        &self,
        expected: PullRequestConnection,
        list: PullRequestListResult,
        now: i64,
        posting: bool,
        delta: &mut Option<ReferenceDelta>,
    ) -> StoreResult<PullRequestConnection> {
        let account_changed = || {
            review_conflict(
                "The GitHub account changed. Verify your connection before moving this repository.",
            )
        };
        let viewer = expected
            .viewer_login
            .as_deref()
            .filter(|login| !login.trim().is_empty())
            .ok_or_else(account_changed)?;
        if list.viewer_login.as_deref() != Some(viewer) {
            return Err(account_changed().into());
        }
        let found = list
            .repo
            .filter(|repo| identity_matches(&expected.repository, &repo.name_with_owner, &repo.url))
            .ok_or_else(|| {
                review_conflict("The live checkout differs from the recorded review repository.")
            })?;
        if let Some(current) = self.browser_connection(&expected.id)? {
            if current.viewer_login.as_deref() != Some(viewer) {
                return Err(account_changed().into());
            }
            if current.updated_at == expected.updated_at
                && current.executor_id == expected.executor_id
                && current.project_path == expected.project_path
                && current.repository == expected.repository
            {
                return Ok(current);
            }
            return Err(
                review_conflict("The repository already moved to independent browsing.").into(),
            );
        }
        let legacy = self.require_repository(&expected.id)?;
        if legacy.updated_at != expected.updated_at
            || legacy.input.settings.auto_review
            || legacy.input.settings.auto_post
        {
            return Err(review_conflict("Disable legacy automatic review and posting, then refresh the repository before moving it.").into());
        }
        let current = legacy_connection(legacy)?;
        if current.viewer_login.as_deref() != Some(viewer) {
            return Err(account_changed().into());
        }
        if current.executor_id != expected.executor_id
            || current.project_path != expected.project_path
            || current.repository != expected.repository
        {
            return Err(review_conflict("The repository target changed during handover.").into());
        }
        self.require_no_unsettled_post(&expected.id, posting)?;
        if self.read(|db| {
            Ok(db.query_row(
                &format!("SELECT EXISTS(SELECT 1 FROM review_runs WHERE repository_id = ? AND {PENDING_REVIEW_POST_RECOVERY})"),
                [&expected.id], |row| row.get::<_, bool>(0),
            )?)
        })? {
            return Err(review_conflict("Reconcile legacy review posts before moving the repository.").into());
        }
        if self.has_unsettled_legacy_review(&expected.id)? {
            return Err(review_conflict(
                "Stop queued and active reviews before moving the repository.",
            )
            .into());
        }
        let scanned_at = to_iso_string(now)?;
        let connection = PullRequestConnection {
            url: found.url,
            legacy_review: false,
            scan: PullRequestReviewScan {
                status: PullRequestReviewScanStatus::Ok,
                scanned_at: Some(scanned_at),
                message: None,
            },
            ..expected
        };
        self.write(|db| {
            if db.query_row(
                "SELECT EXISTS(SELECT 1 FROM review_repositories
                    WHERE id != ?1 AND repository_host = ?2 AND repository_name = ?3)
                 OR EXISTS(SELECT 1 FROM pr_connections
                    WHERE repository_host = ?2 AND repository_name = ?3)",
                params![connection.id, connection.repository.host, connection.repository.name_with_owner],
                |row| row.get::<_, bool>(0),
            )? {
                return Err(review_conflict("The repository is also connected elsewhere. Resolve duplicate connections before moving it.").into());
            }
            db.execute(
                "INSERT INTO pr_connections (id, payload_json, pulls_json, executor_id, repository_host, repository_name)
                 VALUES (?, ?, ?, ?, ?, ?)",
                params![connection.id, serde_json::to_string(&connection)?, serde_json::to_string(&list.pulls)?, connection.executor_id, connection.repository.host, connection.repository.name_with_owner],
            )?;
            Ok(())
        })?;
        *delta = Some(ReferenceDelta::BrowserConnection {
            repository: connection.id.clone(),
            executor: connection.executor_id.clone(),
        });
        Ok(connection)
    }

    fn has_unsettled_legacy_review(&self, id: &str) -> StoreResult<bool> {
        self.read(|db| {
            Ok(db.query_row(
                "SELECT EXISTS(SELECT 1 FROM review_runs WHERE repository_id = ?
                 AND state IN ('queued','reviewing','needs-input'))",
                [id],
                |row| row.get(0),
            )?)
        })
    }

    pub fn apply_browser_scan(
        &self,
        mut connection: PullRequestConnection,
        list: PullRequestListResult,
        now: i64,
    ) -> StoreResult<Option<String>> {
        let found = list.repo.filter(|repo| {
            identity_matches(&connection.repository, &repo.name_with_owner, &repo.url)
        });
        let Some(found) = found else {
            let message = format!(
                "The folder is no longer a checkout of {}.",
                connection.repository.name_with_owner
            );
            self.fail_browser_checkout(connection, message)?;
            return Ok(None);
        };
        let scanned_at = to_iso_string(now)?;
        connection.scan = PullRequestReviewScan {
            status: PullRequestReviewScanStatus::Ok,
            scanned_at: Some(scanned_at.clone()),
            message: None,
        };
        connection.url = found.url;
        connection.viewer_login = list.viewer_login;
        Ok(self
            .write_browser_scan(&connection, Some(&list.pulls))?
            .then_some(scanned_at))
    }

    pub fn fail_browser_scan(
        &self,
        mut connection: PullRequestConnection,
        status: PullRequestReviewScanStatus,
        message: String,
    ) -> StoreResult<()> {
        connection.scan.status = status;
        connection.scan.message = Some(message);
        self.write_browser_scan(&connection, None)?;
        Ok(())
    }

    pub fn fail_browser_checkout(
        &self,
        mut connection: PullRequestConnection,
        message: String,
    ) -> StoreResult<()> {
        connection.scan.status = PullRequestReviewScanStatus::Failed;
        connection.scan.message = Some(message);
        self.write(|db| {
            if update_scan(db, &connection, None)? {
                pause_connection_trigger(db, &connection.id)?;
            }
            Ok(())
        })
    }

    fn write_browser_scan(
        &self,
        connection: &PullRequestConnection,
        pulls: Option<&[PullRequestSummary]>,
    ) -> StoreResult<bool> {
        self.write(|db| {
            let changed_viewer = db.query_row(
                "SELECT json_extract(payload_json, '$.viewerLogin') IS NOT ? FROM pr_connections WHERE id = ?",
                params![connection.viewer_login, connection.id],
                |row| row.get::<_, bool>(0),
            ).optional()?.unwrap_or(false);
            let installed = update_scan(db, connection, pulls)?;
            if installed && changed_viewer {
                pause_connection_trigger(db, &connection.id)?;
            }
            Ok(installed)
        })
    }
}

fn update_scan(
    db: &rusqlite::Connection,
    connection: &PullRequestConnection,
    pulls: Option<&[PullRequestSummary]>,
) -> StoreResult<bool> {
    Ok(db.execute(
        "UPDATE pr_connections SET payload_json = ?, pulls_json = coalesce(?, pulls_json) WHERE id = ? AND json_extract(payload_json, '$.updatedAt') = ?",
        params![serde_json::to_string(connection)?, pulls.map(serde_json::to_string).transpose()?, connection.id, connection.updated_at],
    )? == 1)
}

fn pause_connection_trigger(db: &rusqlite::Connection, id: &str) -> StoreResult<()> {
    db.execute(
        "UPDATE pr_workflow_triggers SET enabled = 0 WHERE connection_id = ? AND enabled = 1",
        [id],
    )?;
    Ok(())
}

fn identity_matches(expected: &GhRepositoryIdentity, name: &str, url: &str) -> bool {
    gh_repository_identity(name, url).is_some_and(|actual| same_gh_repository(&actual, expected))
}

fn legacy_connection(
    repository: PullRequestReviewRepository,
) -> StoreResult<PullRequestConnection> {
    let scan = repository.scan.clone();
    let repository = StoredRepository::from_repository(repository);
    let identity = gh_repository_identity(&repository.name_with_owner, &repository.url)
        .ok_or_else(|| review_invalid("The repository has an invalid GitHub identity."))?;
    Ok(PullRequestConnection {
        executor_id: repository.executor_id(),
        project_path: repository.target().project_path.clone(),
        id: repository.id,
        repository: identity,
        url: repository.url,
        viewer_login: repository.viewer_login,
        updated_at: repository.updated_at,
        scan,
        legacy_review: true,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use garcon_contract::gh::PullRequestRepository;

    use crate::pull_request_reviews::test_fixtures::{NOW, pending_scan, pull, repository};

    fn snapshot(repository: &str, head: &str) -> PullRequestListResult {
        PullRequestListResult {
            pulls: vec![pull(42, head)],
            repo: Some(PullRequestRepository {
                name_with_owner: format!("acme/{repository}"),
                url: format!("https://github.com/acme/{repository}"),
            }),
            viewer_login: Some("reader".into()),
        }
    }

    #[test]
    fn browser_connections_reopen_without_review_or_model_records() {
        let workspace = tempfile::tempdir().unwrap();
        let store = PullRequestReviewStore::open(workspace.path()).unwrap();
        let legacy = repository("legacy");
        store
            .insert_repository(&legacy, &pending_scan(), &[])
            .unwrap();

        let mut delta = None;
        let connection = store
            .connect_browser_repository(
                "browser".into(),
                "local".into(),
                "/work/browser".into(),
                snapshot("browser", "aaa"),
                NOW,
                &mut delta,
            )
            .unwrap();
        assert!(
            matches!(delta, Some(ReferenceDelta::BrowserConnection { repository, executor }) if repository == "browser" && executor == "local")
        );
        assert_eq!(store.list_repositories().unwrap().len(), 1);
        assert!(store.get_repository("browser").unwrap().is_none());
        assert_eq!(store.pull_request_connections().unwrap().len(), 2);
        store.close();

        let reopened = PullRequestReviewStore::open(workspace.path()).unwrap();
        assert_eq!(
            reopened.require_pull_request_connection("browser").unwrap(),
            connection
        );
        assert_eq!(
            reopened.browser_pulls("browser").unwrap().pulls[0].head_ref_oid,
            "aaa"
        );
        assert!(reopened.snapshot_rows().unwrap().recent_runs.is_empty());
        assert_eq!(
            reopened
                .require_pull_request_connection("legacy")
                .unwrap()
                .project_path,
            "/work/app"
        );
    }

    #[test]
    fn duplicates_and_repository_drift_do_not_overwrite_good_snapshots() {
        let workspace = tempfile::tempdir().unwrap();
        let store = PullRequestReviewStore::open(workspace.path()).unwrap();
        store
            .insert_repository(&repository("legacy"), &pending_scan(), &[])
            .unwrap();
        let connect = |id: &str, name: &str| {
            store.connect_browser_repository(
                id.into(),
                "local".into(),
                "/work/browser".into(),
                snapshot(name, "aaa"),
                NOW,
                &mut None,
            )
        };
        assert!(connect("second", "legacy").is_err());
        let connection = connect("browser", "browser").unwrap();
        assert!(connect("second", "browser").is_err());
        assert!(
            store
                .insert_repository(&repository("browser"), &pending_scan(), &[])
                .is_err()
        );
        store
            .apply_browser_scan(connection.clone(), snapshot("different", "bbb"), NOW + 1)
            .unwrap();
        let stale = store.browser_pulls("browser").unwrap();
        assert_eq!(
            stale.connection.scan.status,
            PullRequestReviewScanStatus::Failed
        );
        assert_eq!(stale.connection.scan.scanned_at, connection.scan.scanned_at);
        assert_eq!(stale.pulls[0].head_ref_oid, "aaa");
        store
            .apply_browser_scan(stale.connection, snapshot("browser", "ccc"), NOW + 2)
            .unwrap();
        let current = store.browser_pulls("browser").unwrap();
        assert_eq!(
            current.connection.scan.status,
            PullRequestReviewScanStatus::Ok
        );
        assert_eq!(current.pulls[0].head_ref_oid, "ccc");
    }

    fn assert_account_refusal(
        store: &PullRequestReviewStore,
        expected: &PullRequestConnection,
        live: PullRequestListResult,
    ) {
        let legacy = store.require_repository(&expected.id).unwrap();
        let before = serde_json::to_value(store.browser_pulls(&expected.id).unwrap()).unwrap();
        let mut delta = None;
        let error = store
            .handover_legacy_repository(expected.clone(), live, NOW, false, &mut delta)
            .unwrap_err();
        let domain = error.domain_error().unwrap();
        assert_eq!(domain.status, 409);
        assert_eq!(
            domain.code,
            garcon_contract::error_codes::ErrorCode::PULL_REQUEST_REVIEW_CONFLICT
        );
        assert!(!domain.retryable);
        assert!(domain.message.starts_with("The GitHub account changed"));
        assert!(delta.is_none());
        assert_eq!(store.require_repository(&expected.id).unwrap(), legacy);
        assert_eq!(
            serde_json::to_value(store.browser_pulls(&expected.id).unwrap()).unwrap(),
            before
        );
    }

    #[test]
    fn handover_fences_viewer_drift_before_and_after_a_scan_without_changing_the_revision() {
        let workspace = tempfile::tempdir().unwrap();
        let store = PullRequestReviewStore::open(workspace.path()).unwrap();
        let mut legacy = repository("legacy");
        store
            .insert_repository(&legacy, &pending_scan(), &[pull(42, "aaa")])
            .unwrap();
        let captured = || store.require_pull_request_connection("legacy").unwrap();
        assert_account_refusal(&store, &captured(), snapshot("legacy", "bbb"));
        legacy.viewer_login = Some("reader".into());
        assert!(store.update_repository(&legacy).unwrap());
        let approved = captured();
        for viewer in [Some("other".to_owned()), None] {
            let mut live = snapshot("legacy", "ccc");
            live.viewer_login = viewer;
            assert_account_refusal(&store, &approved, live);
        }
        for viewer in [Some("other".to_owned()), None] {
            let checkpoint = store
                .prepare_scan("legacy", approved.updated_at.clone())
                .unwrap()
                .unwrap();
            let mut scan = snapshot("legacy", "ddd");
            scan.viewer_login = viewer.clone();
            store
                .apply_scan(checkpoint, approved.repository.clone(), scan, NOW)
                .unwrap();
            assert_eq!(captured().updated_at, approved.updated_at);
            assert_eq!(captured().viewer_login, viewer);
            assert_account_refusal(&store, &approved, snapshot("legacy", "bbb"));
        }
        assert!(store.browser_connections().unwrap().is_empty());
    }

    #[test]
    fn concurrent_handover_only_returns_the_same_account() {
        let workspace = tempfile::tempdir().unwrap();
        let store = PullRequestReviewStore::open(workspace.path()).unwrap();
        let mut legacy = repository("legacy");
        legacy.viewer_login = Some("reader".into());
        store
            .insert_repository(&legacy, &pending_scan(), &[pull(42, "aaa")])
            .unwrap();
        let expected = store.require_pull_request_connection("legacy").unwrap();
        let handover = || {
            store
                .handover_legacy_repository(
                    expected.clone(),
                    snapshot("legacy", "bbb"),
                    NOW,
                    false,
                    &mut None,
                )
                .unwrap()
        };
        let moved = handover();
        assert_eq!(handover(), moved);
        let mut changed = snapshot("legacy", "ccc");
        changed.viewer_login = Some("other".into());
        assert_account_refusal(&store, &expected, changed.clone());
        store.apply_browser_scan(moved, changed, NOW + 1).unwrap();
        assert_account_refusal(&store, &expected, snapshot("legacy", "ddd"));
    }

    #[test]
    fn explicit_handover_preserves_legacy_records_and_fences_old_admission() {
        let workspace = tempfile::tempdir().unwrap();
        let store = PullRequestReviewStore::open(workspace.path()).unwrap();
        let mut legacy = repository("legacy");
        legacy.viewer_login = Some("reader".into());
        legacy.input.settings.auto_review = true;
        store
            .insert_repository(&legacy, &pending_scan(), &[pull(42, "aaa")])
            .unwrap();
        let attempt = |store: &PullRequestReviewStore, posting| {
            let current = store.require_pull_request_connection("legacy").unwrap();
            store.handover_legacy_repository(
                current,
                snapshot("legacy", "bbb"),
                NOW,
                posting,
                &mut None,
            )
        };
        assert!(attempt(&store, false).is_err());
        assert!(store.browser_connections().unwrap().is_empty());
        legacy.input.settings.auto_review = false;
        assert!(store.update_repository(&legacy).unwrap());
        assert!(attempt(&store, true).is_err());
        let queued = store
            .queue_review("legacy", garcon_js::Number(42.0), NOW)
            .unwrap();
        assert!(attempt(&store, false).is_err());
        store.stop_or_inspect(&queued.id, NOW).unwrap();
        store
            .update_run(
                &queued.id,
                |mut run| {
                    run.payload.post.status =
                        garcon_contract::pull_request_reviews::PullRequestReviewPostStatus::Unknown;
                    Some(run)
                },
                None,
            )
            .unwrap();
        assert!(attempt(&store, false).is_err());
        store.update_run(&queued.id, |mut run| {
            run.payload.post.status = garcon_contract::pull_request_reviews::PullRequestReviewPostStatus::Abandoned;
            Some(run)
        }, None).unwrap();
        let old = store.require_repository("legacy").unwrap();
        let old_run = store.get_run(&queued.id).unwrap().unwrap();
        let moved = attempt(&store, false).unwrap();
        assert_eq!(moved.id, "legacy");
        assert!(!moved.legacy_review);
        assert_eq!(store.require_repository("legacy").unwrap(), old);
        assert_eq!(
            store.get_run(&queued.id).unwrap().unwrap().run.payload.post,
            old_run.run.payload.post
        );
        assert_eq!(store.pull_request_connections().unwrap(), vec![moved]);
        assert!(
            store
                .queue_review("legacy", garcon_js::Number(42.0), NOW)
                .is_err()
        );
        assert!(store.update_repository(&legacy).is_err());
        assert!(store.delete_repository("legacy").is_err());
    }
}
