use std::{cell::RefCell, rc::Rc};

use garcon_base::tracked_tasks::TrackedTasks;
use garcon_js::{Number, clock::ManualClock};
use garcon_stores::pull_request_reviews::store::PullRequestReviewStore;
use serde_json::json;
use tokio::task::LocalSet;

use super::*;
use crate::pull_request_reviews::test_support::{HEAD, NOW, pull, scan, stored_repository};

async fn database() -> (tempfile::TempDir, ReviewDb, Rc<RefCell<Vec<u64>>>) {
    let root = tempfile::tempdir().unwrap();
    let published = Rc::new(RefCell::new(Vec::new()));
    let (db, _) = ReviewDb::open(root.path(), NOW, {
        let published = published.clone();
        move |commit| published.borrow_mut().push(commit.revision)
    })
    .await
    .unwrap();
    (root, db, published)
}

#[tokio::test]
async fn retries_a_failed_allocation_then_launches_once_after_claim_publication() {
    LocalSet::new()
        .run_until(async {
            let (_root, db, published) = database().await;
            let stop = CancellationToken::new();
            db.reserve_public(NormalPayload::Snapshot, &stop)
                .await
                .unwrap()
                .write(|store| {
                    store.insert_repository(
                        &stored_repository(
                            "repo",
                            "acme/app",
                            "https://github.com/acme/app",
                            "/work/app",
                            &json!({}),
                        ),
                        &scan(None),
                        &[pull(json!({}))],
                    )?;
                    store.queue_review("repo", Number(7.0), NOW)
                })
                .unwrap()
                .await
                .unwrap();
            let dispatch = RunDispatch::default();
            let clock = ManualClock::new(NOW);
            assert!(dispatch.request());
            assert!(!dispatch.request());
            assert!(dispatch.take_request());
            let gate = dispatch.enter(&db, &stop).await.unwrap();
            let error = dispatch
                .fill(
                    &db,
                    &gate,
                    &stop,
                    &clock,
                    || Err("failed allocation".into()),
                    |_| panic!("failed allocation must not launch"),
                )
                .await
                .unwrap_err();
            assert_eq!(error.to_string(), "failed allocation");
            assert!(dispatch.take_request());
            assert_eq!(*published.borrow(), [2]);
            let pending = db
                .reserve_public(NormalPayload::Small, &stop)
                .await
                .unwrap()
                .read(PullRequestReviewStore::next_runnable)
                .unwrap()
                .await
                .unwrap();
            assert!(pending.is_some());
            let mut launches = Vec::new();
            dispatch
                .fill(
                    &db,
                    &gate,
                    &stop,
                    &clock,
                    || Ok("chat-1".into()),
                    |claimed| {
                        assert_eq!(*published.borrow(), [2, 3]);
                        launches.push(claimed.run.id);
                    },
                )
                .await
                .unwrap();
            assert_eq!(launches, [pending.unwrap().id]);
            drop(gate);
            db.close().await;
        })
        .await;
}

#[tokio::test]
async fn manual_review_checks_authority_only_after_waiting_for_the_byte_budget() {
    LocalSet::new()
        .run_until(async {
            let (_root, db, published) = database().await;
            let signal = CancellationToken::new();
            let db = Rc::new(db);
            let exhausted = db
                .reserve_public(NormalPayload::Snapshot, &signal)
                .await
                .unwrap();
            let dispatch = Rc::new(RunDispatch::default());
            let allowed = Rc::new(Cell::new(true));
            let checked = Rc::new(Cell::new(false));
            let queued = TrackedTasks::default().spawn_started({
                let (db, dispatch, allowed, checked) = (
                    db.clone(),
                    dispatch.clone(),
                    allowed.clone(),
                    checked.clone(),
                );
                async move {
                    dispatch
                        .reserve_manual(&db, &signal, || {
                            checked.set(true);
                            if !allowed.get() {
                                return Err("revoked".into());
                            }
                            Ok(())
                        })
                        .await
                        .err()
                        .map(|error| error.to_string())
                }
            });
            assert!(!checked.get());
            allowed.set(false);
            drop(exhausted);
            assert_eq!(queued.await.unwrap().flatten().as_deref(), Some("revoked"));
            assert!(checked.get());
            assert!(published.borrow().is_empty());
            db.close().await;
        })
        .await;
}
