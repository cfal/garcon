use std::cell::RefCell;
use std::rc::Rc;

use tokio::task::LocalSet;

use crate::pull_request_reviews::{
    database::{NormalPayload, ReviewDb},
    store::StoredRepository,
    test_fixtures::{NOW, pending_scan, pull, repository},
};

use super::*;

const HEAD: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const SEVEN: Number = Number(7.0);

async fn queue(db: &ReviewDb, repository: &'static str) -> StoredRun {
    db.reserve_settlement(NormalPayload::Small)
        .await
        .unwrap()
        .write(move |store| store.queue_review(repository, SEVEN, NOW))
        .unwrap()
        .await
        .unwrap()
}

async fn open(db: &ReviewDb, id: &'static str, auto: bool) {
    db.reserve_settlement(NormalPayload::Large(1024))
        .await
        .unwrap()
        .write(move |store| {
            let mut repository = repository(id);
            repository.input.settings.auto_review = auto;
            store.insert_repository(
                &repository,
                &pending_scan(),
                &[pull(7, HEAD), pull(8, HEAD)],
            )
        })
        .unwrap()
        .await
        .unwrap();
}

#[tokio::test]
async fn stop_and_claim_settle_in_submission_order_without_dual_outcomes() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let publications = Rc::new(RefCell::new(Vec::new()));
            let (db, _) = ReviewDb::open(root.path(), NOW, {
                let publications = publications.clone();
                move |commit| publications.borrow_mut().push(commit.revision)
            })
            .await
            .unwrap();
            open(&db, "repo", false).await;
            let queued = queue(&db, "repo").await;
            let first = queued.id.clone();
            let stop = db
                .reserve_settlement(NormalPayload::Snapshot)
                .await
                .unwrap()
                .write(move |store| store.stop_or_inspect(&first, NOW))
                .unwrap();
            let claim = db
                .reserve_settlement(NormalPayload::Small)
                .await
                .unwrap()
                .write(move |store| store.claim_review(&queued.id, "chat-1", NOW))
                .unwrap();
            assert!(claim.await.unwrap().is_none());
            let StopDisposition::Queued(rows) = stop.await.unwrap() else {
                panic!("the queued stop lost")
            };
            assert_eq!(rows.recent_runs[0].state, State::Stopped);
            assert_eq!(*publications.borrow(), [1, 2, rows.revision]);

            let queued = queue(&db, "repo").await;
            let id = queued.id.clone();
            let claim = db
                .reserve_settlement(NormalPayload::Small)
                .await
                .unwrap()
                .write(move |store| store.claim_review(&id, "chat-2", NOW))
                .unwrap();
            let stop = db
                .reserve_settlement(NormalPayload::Snapshot)
                .await
                .unwrap()
                .write(move |store| store.stop_or_inspect(&queued.id, NOW))
                .unwrap();
            let StopDisposition::Running(chat) = stop.await.unwrap() else {
                panic!("a running review was stopped as queued")
            };
            assert_eq!(chat, "chat-2");
            assert_eq!(claim.await.unwrap().unwrap().run.state, State::Reviewing);
            assert_eq!(*publications.borrow(), [1, 2, 3, 4, 5]);
            db.close().await;
        })
        .await;
}

#[tokio::test]
async fn automatic_reviews_stop_counting_at_exactly_twenty_four_hours() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let (db, _) = ReviewDb::open(root.path(), NOW, |_| {}).await.unwrap();
            open(&db, "auto", true).await;
            let decisions = db
                .reserve_settlement(NormalPayload::Small)
                .await
                .unwrap()
                .write(|store| {
                    let first =
                        store.enqueue_checked("auto", &pull(7, HEAD), Trigger::Auto, NOW)?;
                    let mut repo = store
                        .claim_review(&first.id, "chat", NOW)?
                        .unwrap()
                        .repository;
                    repo.input.settings.daily_review_limit = 1;
                    let next = store.enqueue_checked("auto", &pull(8, HEAD), Trigger::Auto, NOW)?;
                    Ok((
                        store.should_start_auto(&repo, &next, NOW + 86_399_999)?,
                        store.should_start_auto(&repo, &next, NOW + 86_400_000)?,
                    ))
                })
                .unwrap()
                .await
                .unwrap();
            db.close().await;
            assert_eq!(decisions, (false, true));
        })
        .await;
}

#[tokio::test]
async fn ineligible_automatic_claim_interrupts_and_does_not_hide_later_work() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let (db, _) = ReviewDb::open(root.path(), NOW, |_| {}).await.unwrap();
            open(&db, "auto", true).await;
            open(&db, "manual", false).await;
            let (auto, manual) = db
                .reserve_settlement(NormalPayload::Small)
                .await
                .unwrap()
                .write(|store| {
                    let auto = store.enqueue_checked("auto", &pull(7, HEAD), Trigger::Auto, NOW)?;
                    let manual = store.queue_review("manual", SEVEN, NOW)?;
                    store.record_scan("auto", &pending_scan(), Some(&[pull(7, "new-head")]))?;
                    Ok((auto, manual))
                })
                .unwrap()
                .await
                .unwrap();
            let claim = db
                .reserve_settlement(NormalPayload::Small)
                .await
                .unwrap()
                .write(move |store| {
                    assert_eq!(store.next_runnable()?.unwrap().id, auto.id);
                    assert!(store.claim_review(&auto.id, "unused", NOW)?.is_none());
                    assert_eq!(store.run(&auto.id)?.unwrap().state, State::Interrupted);
                    assert_eq!(store.next_runnable()?.unwrap().id, manual.id);
                    store.claim_review(&manual.id, "chat", NOW)
                })
                .unwrap()
                .await
                .unwrap();
            assert_eq!(claim.unwrap().run.payload.chat_id.as_deref(), Some("chat"));
            db.close().await;
        })
        .await;
}

#[tokio::test]
async fn turn_record_and_terminal_settlement_read_the_current_committed_row() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let (db, _) = ReviewDb::open(root.path(), NOW, |_| {}).await.unwrap();
            open(&db, "repo", false).await;
            let run = queue(&db, "repo").await;
            let settled = db
                .reserve_settlement(NormalPayload::Small)
                .await
                .unwrap()
                .write(move |store| {
                    assert!(store.claim_review(&run.id, "chat", NOW)?.is_some());
                    store.update_run(
                        &run.id,
                        |mut current| {
                            current.state = State::NeedsInput;
                            Some(current)
                        },
                        None,
                    )?;
                    store.record_turn_id(&run.id, "chat", "turn".to_owned())?;
                    assert_eq!(store.run(&run.id)?.unwrap().state, State::NeedsInput);
                    let mut changed =
                        StoredRepository::from_repository(store.require_repository("repo")?);
                    changed.input.settings.auto_post = true;
                    store.update_repository(&changed)?;
                    let settled = store.settle_review(
                        &run.id,
                        RunSettlement {
                            state: State::Completed,
                            message: None,
                            reviewed_sha: Some(HEAD.to_owned()),
                            review: Some("No findings".to_owned()),
                        },
                        NOW,
                    )?;
                    assert!(
                        store
                            .settle_review(
                                &run.id,
                                RunSettlement::end(State::Stopped, "Late terminal"),
                                NOW
                            )?
                            .0
                            .is_none()
                    );
                    assert_eq!(
                        store.get_run(&run.id)?.unwrap().review.as_deref(),
                        Some("No findings")
                    );
                    Ok(settled)
                })
                .unwrap()
                .await
                .unwrap();
            assert!(settled.1);
            assert_eq!(settled.0.unwrap().payload.turn_id.as_deref(), Some("turn"));
            db.close().await;
        })
        .await;
}
