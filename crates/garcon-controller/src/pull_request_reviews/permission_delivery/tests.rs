use std::{sync::mpsc::SyncSender, time::Duration};

use garcon_contract::{
    chat_types::ToolUseChatMessage,
    pull_request_reviews::{PullRequestReviewPostStatus, PullRequestReviewRunState as State},
};
use garcon_js::{Number, clock::ManualClock};
use garcon_ledger::contracts::LedgerPermissionTool;
use garcon_stores::pull_request_reviews::{database::NormalPayload, run_commands::RunSettlement};
use serde_json::json;
use tokio::{sync::oneshot, task::LocalSet, time::timeout};

use super::*;
use crate::pull_request_reviews::test_support::{NOW, pull, scan, stored_repository};

const WAIT: Duration = Duration::from_secs(10);

fn requested(id: &str) -> LedgerPermissionLifecycle {
    LedgerPermissionLifecycle::Requested {
        permission_occurrence_id: id.to_owned(),
        requested_tool: LedgerPermissionTool::ToolUse(Box::new(ToolUseChatMessage::Bash {
            timestamp: String::new(),
            tool_id: "tool".into(),
            command: "pwd".into(),
            description: None,
        })),
        options: Vec::new(),
        reason: None,
    }
}

struct Fixture {
    db: Rc<ReviewDb>,
    _root: tempfile::TempDir,
    id: String,
    run: Rc<RunPermissions>,
    deadline: Rc<Cell<Option<i64>>>,
    published: Rc<RefCell<Vec<u64>>>,
}

impl Fixture {
    async fn open() -> Self {
        let root = tempfile::tempdir().unwrap();
        let published = Rc::new(RefCell::new(Vec::new()));
        let (db, _) = ReviewDb::open(root.path(), NOW, {
            let published = published.clone();
            move |commit| published.borrow_mut().push(commit.revision)
        })
        .await
        .unwrap();
        let run = db
            .reserve_settlement(NormalPayload::Snapshot)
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
                let run = store.queue_review("repo", Number(7.0), NOW)?;
                store.claim_review(&run.id, "chat", NOW)?;
                Ok(run)
            })
            .unwrap()
            .await
            .unwrap();
        let db = Rc::new(db);
        let deadline = Rc::new(Cell::new(None));
        let owner = Rc::new(PermissionSettlements {
            db: db.clone(),
            clock: Rc::new(ManualClock::new(NOW)),
            stop: CancellationToken::new(),
            tasks: TaskTracker::new(),
        });
        Self {
            db,
            _root: root,
            run: RunPermissions::new(
                run.id.clone(),
                "chat".into(),
                owner,
                Rc::new({
                    let deadline = deadline.clone();
                    move |value| deadline.set(value)
                }),
            ),
            id: run.id,
            deadline,
            published,
        }
    }

    async fn hold_worker(&self) -> SyncSender<()> {
        let (entered, hold) = oneshot::channel();
        let (release, held) = std::sync::mpsc::sync_channel(1);
        let reply = self
            .db
            .reserve_settlement(NormalPayload::Small)
            .await
            .unwrap()
            .read(move |_| {
                entered.send(()).unwrap();
                held.recv_timeout(WAIT)
                    .map_err(Box::<dyn std::error::Error>::from)?;
                Ok(())
            })
            .unwrap();
        timeout(WAIT, hold).await.unwrap().unwrap();
        drop(reply);
        release
    }
}

#[tokio::test]
async fn pending_head_coalesces_deadlines_without_overwriting_a_stop_retry() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::open().await;
            let release = fixture.hold_worker().await;
            assert!(!fixture.run.observe(&requested("occurrence"), NOW + 100));
            let cancelled = LedgerPermissionLifecycle::Cancelled {
                permission_occurrence_id: "occurrence".into(),
                reason: None,
            };
            assert!(!fixture.run.observe(&cancelled, NOW));
            assert!(!fixture.run.observe(&requested("replacement"), NOW + 500));
            assert!(fixture.run.drained.borrow().is_some());
            assert_eq!(*fixture.published.borrow(), [3]);
            release.send(()).unwrap();
            timeout(WAIT, fixture.run.drain()).await.unwrap();
            assert_eq!(fixture.deadline.get(), Some(NOW + 500));
            assert_eq!(
                *fixture.published.borrow(),
                [3, 4],
                "equal states must not advance the revision"
            );

            fixture.run.mark_timed_out();
            fixture.deadline.set(Some(NOW + 900));
            fixture.run.record_stop_retry().await.unwrap();
            fixture.run.observe(
                &LedgerPermissionLifecycle::Expired {
                    permission_occurrence_id: "replacement".into(),
                },
                NOW,
            );
            timeout(WAIT, fixture.run.drain()).await.unwrap();
            assert_eq!(fixture.deadline.get(), Some(NOW + 900));
            assert!(fixture.run.timed_out());
            fixture.db.close().await;
        })
        .await;
}

#[tokio::test]
async fn overflow_detaches_and_fails_a_run_even_if_terminal_settlement_arrives_later() {
    LocalSet::new().run_until(async {
        let fixture = Fixture::open().await;
        let release = fixture.hold_worker().await;
        for index in 0..256 {
            assert!(!fixture.run.observe(&requested(&format!("{index}")), NOW + 100));
        }
        assert!(fixture.run.observe(&requested("overflow"), NOW + 100));
        assert!(!fixture.run.is_live());
        assert_eq!(fixture.deadline.get(), None);
        assert!(!fixture.run.observe(&requested("late"), NOW + 500));
        release.send(()).unwrap();
        timeout(WAIT, fixture.run.drain()).await.unwrap();
        assert!(fixture.run.take_overflow());
        assert!(!fixture.run.take_overflow());
        let id = fixture.id.clone();
        fixture.db.reserve_run_lifecycle().await.unwrap().write(move |store| {
            let (late, auto_post) = store.settle_review(&id, RunSettlement {
                state: State::Completed,
                message: None,
                reviewed_sha: Some("later".into()),
                review: Some("late review".into()),
            }, NOW)?;
            assert!(late.is_none() && !auto_post);
            let stored = store.get_run(&id)?.unwrap();
            assert_eq!(stored.run.state, State::Failed);
            assert_eq!(stored.run.payload.chat_id.as_deref(), Some("chat"));
            assert_eq!(stored.run.payload.post.status, PullRequestReviewPostStatus::None);
            assert!(stored.run.payload.reviewed_sha.is_none() && stored.review.is_none());
            assert_eq!(stored.run.payload.message.as_deref().unwrap(), "Too many pending permission requests were active on this review, so review tracking stopped and this review cannot be published.");
            Ok(())
        }).unwrap().await.unwrap();
        assert_eq!(fixture.deadline.get(), None);
        assert_eq!(*fixture.published.borrow(), [3, 4, 5]);
        fixture.db.close().await;
    }).await;
}
