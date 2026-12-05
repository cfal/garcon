use std::time::Duration;

use garcon_contract::pull_request_reviews::PullRequestReviewNewChatTarget;
use garcon_js::{Number, OptionalNullable, clock::ManualClock};
use garcon_stores::pull_request_reviews::run_commands::RunSettlement;
use serde_json::json;
use tokio::{task::LocalSet, time::timeout};

use super::*;
use crate::pull_request_reviews::test_support::{
    Comment, Executors, GitHub, HEAD, NOW, REMOTE, deferred, pull, scan, stored_repository,
};

const WAIT: Duration = Duration::from_secs(10);

#[tokio::test]
async fn a_post_claim_spans_executors_and_an_unknown_delivery_reconciles_one_comment() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let storage = ReviewStorage::open(root.path(), NOW).await.unwrap();
            let ids = storage
                .db()
                .reserve_settlement(NormalPayload::Snapshot)
                .await
                .unwrap()
                .write(|store| {
                    let mut ids = Vec::new();
                    for (repo, executor) in [("one", None), ("two", Some(REMOTE))] {
                        let mut repository = stored_repository(
                            repo,
                            "acme/app",
                            "https://github.com/acme/app",
                            "/work/app",
                            &json!({}),
                        );
                        let PullRequestReviewNewChatTarget::NewChat(target) =
                            &mut repository.input.target;
                        if let Some(executor) = executor {
                            target.executor_id = OptionalNullable::some(executor.into());
                        }
                        store.insert_repository(&repository, &scan(None), &[pull(json!({}))])?;
                        let run = store.queue_review(repo, Number(7.0), NOW)?;
                        store.claim_review(&run.id, repo, NOW)?;
                        store.settle_review(
                            &run.id,
                            RunSettlement {
                                state: PullRequestReviewRunState::Completed,
                                message: None,
                                reviewed_sha: Some(HEAD.into()),
                                review: Some(format!("Reviewed commit: {HEAD}")),
                            },
                            NOW,
                        )?;
                        ids.push(run.id);
                    }
                    Ok(ids)
                })
                .unwrap()
                .await
                .unwrap();
            let github = GitHub::new(vec![pull(json!({}))]);
            let gh = Rc::new(github.service());
            let (answer, pending) = deferred();
            gh.create.once(answer);
            let poster = Rc::new(PullRequestReviewPoster::new(
                storage.clone(),
                Rc::new(Executors(gh.clone())),
                Rc::new(ManualClock::new(NOW)),
            ));
            let post = tokio::task::spawn_local({
                let (poster, id) = (poster.clone(), ids[0].clone());
                async move { poster.post(None, &id).await }
            });
            timeout(WAIT, pending.started()).await.unwrap();
            let stored = storage
                .db()
                .reserve_settlement(NormalPayload::Small)
                .await
                .unwrap()
                .read({
                    let id = ids[0].clone();
                    move |store| store.run(&id)
                })
                .unwrap()
                .await
                .unwrap()
                .unwrap();
            assert_eq!(stored.payload.post.status, PostStatus::Unknown);
            assert!(stored.payload.post.actor.is_some());
            let duplicate = poster.post(None, &ids[1]).await.err().unwrap();
            assert!(duplicate.to_string().contains("already being posted"));
            let authority = PostAuthority {
                signal: CancellationToken::new(),
                assert_current: Rc::new(|| Ok(())),
            };
            let abandon = poster.abandon(&authority, &ids[0]).await.err().unwrap();
            assert!(abandon.to_string().contains("still being posted"));
            let body = gh.create.requests.borrow()[0].body.clone();
            github.comments.borrow_mut().push(Comment {
                id: "durable".into(),
                body,
                minimized: false,
            });
            pending.release(Err(GitServiceError::new(
                GitServiceErrorCode::GIT_MUTATION_OUTCOME_UNKNOWN,
                "delivery unknown",
            )
            .into()));
            let (unknown, _) = timeout(WAIT, post).await.unwrap().unwrap().unwrap();
            assert_eq!(unknown.payload.post.status, PostStatus::Unknown);
            let (posted, rows) = poster.post(None, &ids[0]).await.unwrap();
            assert_eq!(posted.payload.post.status, PostStatus::Posted);
            assert!(
                rows.recent_runs
                    .iter()
                    .any(|row| row.id == posted.id && row.payload.post == posted.payload.post)
            );
            assert_eq!(gh.create.calls.get(), 1);
            assert_eq!(github.comments.borrow().len(), 1);
            storage.close().await;
        })
        .await;
}
