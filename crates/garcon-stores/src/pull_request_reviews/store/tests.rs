use garcon_contract::pull_request_reviews::{
    PullRequestReviewPostStatus, PullRequestReviewScanStatus,
};
use serde_json::{Value, json};

use super::*;

const AT: &str = "2026-01-01T00:00:00.000Z";
const CLOSED: &str = "2026-02-01T00:00:00.000Z";

fn seed(root: &Path) {
    let db = Connection::open(root.join("pull-request-reviews.sqlite")).unwrap();
    db.execute_batch(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/pull-request-reviews.sql"
    )))
    .unwrap();
    db.close().unwrap();
}

fn snapshot(store: &PullRequestReviewStore) -> Value {
    let runs = store
        .runs_for_pull("repository-1", Number(7.0), None)
        .unwrap()
        .runs;
    let review = store
        .get_run("run-1")
        .unwrap()
        .and_then(|detail| detail.review);
    let pulls: Vec<_> = store
        .pulls("repository-1")
        .unwrap()
        .into_iter()
        .map(|pull| pull.number)
        .collect();
    json!({
        "revision": store.revision().unwrap(),
        "historyRevision": store.pull_runs_revision("repository-1", Number(7.0)).unwrap(),
        "runs": runs,
        "review": review,
        "pulls": pulls,
    })
}

#[test]
fn reopens_saved_repositories_and_review_text_without_schema_version_metadata() {
    let root = tempfile::tempdir().unwrap();
    seed(root.path());
    let expected: Value = garcon_js::json::from_str(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/pull_request_reviews_oracle-seed.json"
    )))
    .unwrap();
    let store = PullRequestReviewStore::open(root.path()).unwrap();
    assert_eq!(
        garcon_js::json::stringify(&snapshot(&store)),
        garcon_js::json::stringify(&expected)
    );
    assert_eq!(
        store
            .get_repository("repository-1")
            .unwrap()
            .unwrap()
            .name_with_owner,
        "example/app"
    );
    let run = store
        .update_run(
            "run-1",
            |mut run| {
                run.state = PullRequestReviewRunState::Completed;
                run.payload.reviewed_sha = Some(run.head_sha.clone());
                run.payload.finished_at = Some(AT.to_owned());
                Some(run)
            },
            Some(Some("Synthetic review")),
        )
        .unwrap()
        .unwrap();
    let mut other = run;
    other.id = "run-2".to_owned();
    store.insert_run(&other).unwrap();
    store.close();
    let reopened = PullRequestReviewStore::open(root.path()).unwrap();
    assert_eq!(
        garcon_js::json::stringify(&snapshot(&reopened)),
        include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/pull_request_reviews_oracle-inspect.json"
        ))
        .trim_end()
    );
    reopened.close();
    let db = Connection::open(root.path().join("pull-request-reviews.sqlite")).unwrap();
    assert_eq!(
        db.query_row("PRAGMA user_version", [], |row| row.get::<_, i64>(0))
            .unwrap(),
        0
    );
}

#[test]
fn keeps_closed_unresolved_posts_and_bounds_history_to_insertion_order() {
    let root = tempfile::tempdir().unwrap();
    seed(root.path());
    let store = PullRequestReviewStore::open(root.path()).unwrap();
    let mut original = store.get_run("run-1").unwrap().unwrap().run;
    original.state = PullRequestReviewRunState::Completed;
    original.payload.post.status = PullRequestReviewPostStatus::Unknown;
    for index in 0..101 {
        let mut run = original.clone();
        run.id = format!("history-{index:03}");
        store.insert_run(&run).unwrap();
    }
    // A failed scan keeps the last list and does not mark pull requests closed.
    let failed = PullRequestReviewScan {
        status: PullRequestReviewScanStatus::Failed,
        scanned_at: Some(AT.to_owned()),
        message: Some("Unavailable".to_owned()),
    };
    store.record_scan("repository-1", &failed, None).unwrap();
    assert_eq!(store.pulls("repository-1").unwrap().len(), 1);
    assert!(
        store
            .closed_pulls("repository-1", Number(0.0))
            .unwrap()
            .is_empty()
    );
    let closed = PullRequestReviewScan {
        status: PullRequestReviewScanStatus::Ok,
        scanned_at: Some(CLOSED.to_owned()),
        message: None,
    };
    store
        .record_scan("repository-1", &closed, Some(&[]))
        .unwrap();
    assert_eq!(
        store.closed_pulls("repository-1", Number(0.0)).unwrap(),
        [Number(7.0)]
    );
    assert_eq!(
        store
            .prune_closed_runs("repository-1", "2026-04-01T00:00:00.000Z")
            .unwrap(),
        0
    );
    assert_eq!(store.recent_runs(100).unwrap().len(), 100);
    let first = store.recovery_runs(None).unwrap();
    assert_eq!(first.runs.len(), 20);
    assert_eq!(first.runs[0].id, "history-100");
    let (created_at, sequence) = garcon_js::json::from_str(&first.next_cursor.unwrap()).unwrap();
    let second = store
        .recovery_runs(Some(&ReviewRunCursor {
            created_at,
            sequence,
        }))
        .unwrap();
    assert_eq!(second.runs[0].id, "history-080");
}

#[test]
fn fences_broken_storage_but_not_domain_conflicts() {
    let root = tempfile::tempdir().unwrap();
    seed(root.path());
    let store = PullRequestReviewStore::open(root.path()).unwrap();
    let mut same =
        StoredRepository::from_repository(store.get_repository("repository-1").unwrap().unwrap());
    same.id = "repository-2".to_owned();
    let scan = PullRequestReviewScan {
        status: PullRequestReviewScanStatus::Pending,
        scanned_at: None,
        message: None,
    };
    let revision = store.revision().unwrap();
    let error = store.insert_repository(&same, &scan, &[]).unwrap_err();
    assert_eq!(
        error.to_string(),
        "example/app is already connected on this executor."
    );
    assert_eq!(store.revision().unwrap(), revision);
    let db = Connection::open(root.path().join("pull-request-reviews.sqlite")).unwrap();
    db.execute(
        "UPDATE review_repositories SET payload_json = 'malformed'",
        [],
    )
    .unwrap();
    assert!(store.list_repositories().is_err());
    assert!(!store.available());
    assert_eq!(
        store.revision().unwrap_err().to_string(),
        review_storage_unavailable().to_string()
    );
}
