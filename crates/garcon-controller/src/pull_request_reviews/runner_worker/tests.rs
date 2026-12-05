use garcon_js::clock::ManualClock;
use serde_json::json;

use super::*;
use crate::pull_request_reviews::test_support::{
    Commands, Executors, Gate, GitHub, HEAD, NOW, ledger, on_local_set, pull, scan,
    stored_repository, until,
};

#[tokio::test]
async fn manual_review_readback_includes_its_pumped_claim_before_the_start_settles() {
    on_local_set(async {
        let root = tempfile::tempdir().unwrap();
        let clock = Rc::new(ManualClock::new(NOW));
        let storage = ReviewStorage::open(root.path(), NOW).await.unwrap();
        storage
            .db()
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
                )
            })
            .unwrap()
            .await
            .unwrap();
        let turns = ledger(clock.clone());
        let commands = Commands::new(turns.clone());
        let held = Gate::new();
        commands.start_gate.replace(Some(held.clone()));
        let poster = Rc::new(PullRequestReviewPoster::new(
            storage.clone(),
            Rc::new(Executors(Rc::new(GitHub::new(Vec::new()).service()))),
            clock.clone(),
        ));
        let tasks = TrackedTasks::default();
        let runner = ReviewRunner::new(RunnerDeps {
            storage: storage.clone(),
            poster,
            commands: commands.clone(),
            turns,
            clock,
            tasks: tasks.clone(),
        });
        runner.start();
        let (run, rows) = runner
            .review(
                &CancellationToken::new(),
                || Ok(()),
                "repo".into(),
                Number(7.0),
            )
            .await
            .unwrap();
        let mut entered = std::pin::pin!(held.started());
        assert!(futures::poll!(&mut entered).is_ready());
        assert!(!commands.started("chat-1"));
        assert_eq!(run.state, RunState::Reviewing);
        assert_eq!(rows.inbox[0].latest_run.as_ref().unwrap().id, run.id);
        held.release();
        until(|| commands.started("chat-1")).await;
        commands
            .finish_turn("chat-1", &format!("Reviewed commit: {HEAD}"))
            .await;
        tasks.close();
        tasks.wait().await;
        runner.stop();
        storage.close().await;
    })
    .await;
}
