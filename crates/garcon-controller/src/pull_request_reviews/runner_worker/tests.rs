use garcon_js::clock::ManualClock;
use serde_json::json;

use super::*;
use crate::pull_request_reviews::test_support::{
    Commands, Executors, Gate, GitHub, HEAD, NOW, ledger, on_local_set, pull, scan,
    stored_repository, until,
};

const WAIT: Duration = Duration::from_secs(5);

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

#[tokio::test]
async fn admitted_overflow_after_removal_settles_without_restoring_the_chat_and_refills_the_slot() {
    on_local_set(overflow_behind_held_permission_state(true)).await;
}

#[tokio::test]
async fn overflowed_turn_does_not_leave_the_runner_until_its_failed_write_can_refill_the_slot() {
    on_local_set(overflow_behind_held_permission_state(false)).await;
}

async fn overflow_behind_held_permission_state(removed: bool) {
    use garcon_contract::{
        chat_types::ToolUseChatMessage, pull_request_reviews::PullRequestReviewPostStatus,
    };
    use garcon_execution::command_ledger::InterruptionReason;
    use garcon_ledger::contracts::{LedgerPermissionLifecycle, LedgerPermissionTool};
    use garcon_stores::pull_request_reviews::store::{
        ReviewStoreTestOptions, use_store_options_for_next_open,
    };

    let root = tempfile::tempdir().unwrap();
    let (entry, entered) = tokio::sync::oneshot::channel();
    let entry = Cell::new(Some(entry));
    let (release, held) = std::sync::mpsc::sync_channel(1);
    let _hook = use_store_options_for_next_open(ReviewStoreTestOptions {
        before_commit: Some(Box::new(move |tx| {
            if tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM review_runs WHERE state = 'needs-input')",
                [],
                |row| row.get::<_, bool>(0),
            )? && let Some(entry) = entry.take()
            {
                entry.send(()).unwrap();
                held.recv_timeout(WAIT * 2)?;
            }
            Ok(())
        })),
        ..Default::default()
    });
    let storage = ReviewStorage::open(root.path(), NOW).await.unwrap();
    let db = storage.db();
    let clock = Rc::new(ManualClock::new(NOW));
    let turns = ledger(clock.clone());
    let commands = Commands::new(turns.clone());
    let chat = commands.allocate_chat_id().unwrap();
    let tasks = TrackedTasks::default();
    let runner = ReviewRunner::new(RunnerDeps {
        storage: storage.clone(),
        poster: Rc::new(PullRequestReviewPoster::new(
            storage.clone(),
            Rc::new(Executors(Rc::new(GitHub::new(Vec::new()).service()))),
            clock.clone(),
        )),
        commands: commands.clone(),
        turns: turns.clone(),
        clock,
        tasks: tasks.clone(),
    });
    runner.started.set(true);
    let (claimed, successor) = db
        .reserve_settlement(NormalPayload::Small)
        .await
        .unwrap()
        .write({
            let chat = chat.clone();
            move |store| {
                store.insert_repository(
                    &stored_repository(
                        "repo",
                        "acme/app",
                        "https://github.com/acme/app",
                        "/work/app",
                        &json!({"autoPost": true}),
                    ),
                    &scan(None),
                    &[pull(json!({})), pull(json!({"number": 8}))],
                )?;
                let run = store.queue_review("repo", Number(7.0), NOW)?;
                let claimed = store.claim_review(&run.id, &chat, NOW)?.unwrap();
                let successor = store.queue_review("repo", Number(8.0), NOW)?;
                assert!(
                    store.next_runnable()?.is_none(),
                    "the first run occupies the repository slot"
                );
                Ok((claimed, successor))
            }
        })
        .unwrap()
        .await
        .unwrap();
    let id = claimed.run.id.clone();
    let permissions = RunPermissions::new(
        id.clone(),
        chat.clone(),
        runner.permission_settlements.clone(),
        Rc::new(|_| {}),
    );
    let named = Gate::new();
    commands.name_gate.replace(Some(named.clone()));
    let mut running = std::pin::pin!(runner.run(claimed, chat.clone(), permissions.clone()));
    tokio::select! {
        () = named.started() => named.release(),
        result = &mut running => panic!("the first review ended before its turn was recorded: {result:?}"),
    }

    let requested = |index| LedgerPermissionLifecycle::Requested {
        permission_occurrence_id: format!("occurrence-{index}"),
        requested_tool: LedgerPermissionTool::ToolUse(Box::new(ToolUseChatMessage::Bash {
            timestamp: String::new(),
            tool_id: "tool".into(),
            command: "true".into(),
            description: None,
        })),
        options: Vec::new(),
        reason: None,
    };
    assert!(!permissions.observe(&requested(1), NOW + 100));
    tokio::time::timeout(WAIT, entered)
        .await
        .expect("the real NeedsInput write must enter SQLite")
        .unwrap();
    for index in 2..=256 {
        assert!(!permissions.observe(&requested(index), NOW + 100));
    }
    assert!(permissions.observe(&requested(257), NOW + 100));
    let removal = if removed {
        // Submission, not awaiting the receipt, puts removal ahead of the coalesced overflow.
        Some(
            db.reserve_removal()
                .await
                .unwrap()
                .unwrap()
                .write({
                    let chat = chat.clone();
                    move |store| store.mark_chat_removed(&chat)
                })
                .unwrap(),
        )
    } else {
        None
    };
    if removed {
        assert!(
            turns
                .mark_interrupted_without_run_terminal(
                    &chat,
                    &format!("turn-{chat}"),
                    InterruptionReason::ChatDeleted,
                )
                .await
                .unwrap()
                .is_some()
        );
    } else {
        commands
            .finish_turn(&chat, &format!("Reviewed commit: {HEAD}"))
            .await;
        assert!(
            futures::poll!(&mut running).is_pending(),
            "the review returned to its pump while the admitted overflow was still held",
        );
    }
    release.send(()).unwrap();
    if let Some(removal) = removal {
        assert!(removal.await.unwrap());
    }
    tokio::time::timeout(WAIT, running).await.unwrap().unwrap();
    runner.request_pump();
    // Keep the storage assertion independent of the early-pump assertion.
    tokio::time::timeout(WAIT, permissions.drain())
        .await
        .unwrap();
    let settled = db
        .reserve_settlement(NormalPayload::Small)
        .await
        .unwrap()
        .read(move |store| store.get_run(&id))
        .unwrap()
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        settled.run.state,
        RunState::Failed,
        "the admitted overflow must free the occupied slot"
    );
    assert_eq!(
        settled.run.payload.chat_id.as_deref(),
        (!removed).then_some(chat.as_str())
    );
    assert_eq!(
        settled.run.payload.post.status,
        PullRequestReviewPostStatus::None
    );
    assert!(settled.review.is_none() && settled.run.payload.reviewed_sha.is_none());
    assert!(
        settled
            .run
            .payload
            .message
            .unwrap()
            .contains("Too many pending permission requests")
    );
    until(|| commands.started("chat-2")).await;
    let next = db
        .reserve_settlement(NormalPayload::Small)
        .await
        .unwrap()
        .read(move |store| store.run(&successor.id))
        .unwrap()
        .await
        .unwrap()
        .unwrap();
    assert_eq!(next.state, RunState::Reviewing);
    assert_eq!(next.payload.chat_id.as_deref(), Some("chat-2"));
    assert_eq!(commands.starts.borrow().len(), 2);
    runner.stop();
    tasks.cancel();
    storage.close().await;
}
