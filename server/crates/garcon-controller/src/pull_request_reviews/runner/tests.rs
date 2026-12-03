//! Ports `server/legacy/server/controller/pull-request-reviews/__tests__/queue-policy.test.ts`.

use std::{path::Path, rc::Rc, time::Duration};

use garcon_base::tracked_tasks::TrackedTasks;
use garcon_contract::{
    gh::PullRequestSummary,
    pull_request_reviews::{
        PullRequestReviewPost, PullRequestReviewPostStatus, PullRequestReviewRunState as State,
        PullRequestReviewTrigger as Trigger,
    },
};
use garcon_http::routes::pull_request_reviews::PullRequestReviewRoutes;
use garcon_js::{
    Number,
    clock::{ManualClock, to_iso_string},
};
use garcon_stores::pull_request_reviews::store::{
    PullRequestReviewStore, RunPayload, StoredRepository, StoredRun,
};
use serde_json::{Value, json};

use super::super::{poster::PullRequestReviewPoster, scanner::DAY_MS, test_support::*};
use super::{PullRequestReviewRunner, PullRequestReviewRunnerDeps};

const REPOSITORY: &str = "repository";
const FIRST: Number = Number(7.0);
const SECOND: Number = Number(8.0);

struct Queue {
    store: Rc<PullRequestReviewStore>,
    runner: Rc<PullRequestReviewRunner>,
    commands: Rc<Commands>,
}

fn queue_pull(number: f64, overrides: Value) -> PullRequestSummary {
    let mut fields = json!({"number": number, "checksState": "none", "reviewRequest": null});
    fields
        .as_object_mut()
        .unwrap()
        .extend(overrides.as_object().unwrap().clone());
    pull(fields)
}

fn queue(root: &Path) -> Queue {
    let store = Rc::new(PullRequestReviewStore::open(root).unwrap());
    let timestamp = to_iso_string(NOW).unwrap();
    let mut repository = stored_repository(
        REPOSITORY,
        "acme/app",
        "https://github.com/acme/app",
        "/work/app",
        &json!({"autoReview": true, "debounceMinutes": 0}),
    );
    repository.created_at = timestamp.clone();
    repository.updated_at = timestamp.clone();
    store
        .insert_repository(
            &repository,
            &scan(Some(&timestamp)),
            &[queue_pull(7.0, json!({})), queue_pull(8.0, json!({}))],
        )
        .unwrap();
    let clock = Rc::new(ManualClock::new(NOW));
    let turns = ledger(clock.clone());
    let commands = Commands::new(turns.clone());
    let tasks = TrackedTasks::default();
    let changed: Rc<dyn Fn()> = Rc::new(|| {});
    let poster = Rc::new(PullRequestReviewPoster::new(
        store.clone(),
        Rc::new(Executors(Rc::new(GitHub::new(Vec::new()).service()))),
        changed.clone(),
        clock.clone(),
        tasks.clone(),
    ));
    let runner = Rc::new(PullRequestReviewRunner::new(PullRequestReviewRunnerDeps {
        store: store.clone(),
        poster,
        commands: commands.clone(),
        turns,
        changed,
        clock,
        tasks,
    }));
    Queue {
        store,
        runner,
        commands,
    }
}

fn start_ids(commands: &Commands) -> Vec<String> {
    commands
        .starts
        .borrow()
        .iter()
        .map(|start| start.chat_id.clone())
        .collect()
}

fn update_settings(store: &PullRequestReviewStore, changes: Value) {
    let repository = store.get_repository(REPOSITORY).unwrap().unwrap();
    let mut repository = StoredRepository::from_repository(repository);
    let mut settings = serde_json::to_value(&repository.input.settings).unwrap();
    for (name, value) in changes.as_object().unwrap() {
        if name == "filters" {
            settings["filters"]
                .as_object_mut()
                .unwrap()
                .extend(value.as_object().unwrap().clone());
        } else {
            settings[name] = value.clone();
        }
    }
    repository.input.settings = serde_json::from_value(settings).unwrap();
    store.update_repository(&repository).unwrap();
}

async fn finish_first(commands: &Commands) {
    commands
        .finish_turn("chat-1", &format!("Reviewed commit: {HEAD}"))
        .await;
}

#[tokio::test]
async fn enters_scheduled_start_before_the_review_pump_returns() {
    on_local_set(async {
        let root = tempfile::tempdir().unwrap();
        let queue = queue(root.path());
        let gate = Gate::new();
        queue.commands.start_gate.replace(Some(gate.clone()));
        queue
            .runner
            .enqueue(REPOSITORY, &queue_pull(7.0, json!({})), Trigger::Manual)
            .unwrap();
        queue.runner.start().unwrap();
        let mut entered = std::pin::pin!(gate.started());
        assert!(futures::poll!(&mut entered).is_ready());
        assert!(!queue.commands.started("chat-1"));
        gate.release();
        until(|| queue.commands.started("chat-1")).await;
        finish_first(&queue.commands).await;
        queue.runner.stop();
        queue.runner.deps.tasks.close();
        queue.runner.deps.tasks.wait().await;
    })
    .await;
}

#[tokio::test]
async fn retries_a_failed_claim_outside_the_eager_pump_poll() {
    on_local_set(async {
        let root = tempfile::tempdir().unwrap();
        let queue = queue(root.path());
        queue.commands.fail_next_allocation.set(true);
        let queued = queue
            .runner
            .enqueue(REPOSITORY, &queue_pull(7.0, json!({})), Trigger::Manual)
            .unwrap();
        let state = || queue.store.get_run(&queued.id).unwrap().unwrap().run.state;
        queue.runner.start().unwrap();
        assert!(!queue.commands.fail_next_allocation.get());
        assert_eq!(state(), State::Queued);

        until(|| queue.commands.started("chat-1")).await;
        assert_eq!(state(), State::Reviewing);
        finish_first(&queue.commands).await;
        queue.runner.stop();
        queue.runner.deps.tasks.close();
        queue.runner.deps.tasks.wait().await;
    })
    .await;
}

#[tokio::test]
async fn enters_review_chat_naming_before_waiting_for_the_turn() {
    on_local_set(async {
        let root = tempfile::tempdir().unwrap();
        let queue = queue(root.path());
        let queued = queue
            .runner
            .enqueue(REPOSITORY, &queue_pull(7.0, json!({})), Trigger::Manual)
            .unwrap();
        let (repository, chat) = queue.runner.claim(&queued).unwrap().unwrap();
        let gate = Gate::new();
        queue.commands.name_gate.replace(Some(gate.clone()));
        let mut run = std::pin::pin!(queue.runner.run(queued, repository, chat));
        assert!(futures::poll!(&mut run).is_pending());
        let mut entered = std::pin::pin!(gate.started());
        assert!(futures::poll!(&mut entered).is_ready());
        gate.release();
        finish_first(&queue.commands).await;
        run.await.unwrap();
        queue.runner.deps.tasks.close();
        queue.runner.deps.tasks.wait().await;
    })
    .await;
}

#[tokio::test]
async fn rechecks_settings_before_starting_a_queued_automatic_review() {
    on_local_set(async {
        for changes in [
            json!({"autoReview": false}),
            json!({"onlyWhenReviewRequested": true}),
            json!({"filters": {"baseBranches": ["release"]}}),
            json!({"dailyReviewLimit": 1}),
        ] {
            let root = tempfile::tempdir().unwrap();
            let fixture = queue(root.path());
            fixture
                .runner
                .enqueue(REPOSITORY, &queue_pull(7.0, json!({})), Trigger::Auto)
                .unwrap();
            let queued = fixture
                .runner
                .enqueue(REPOSITORY, &queue_pull(8.0, json!({})), Trigger::Auto)
                .unwrap();
            fixture.runner.start().unwrap();
            until(|| fixture.commands.started("chat-1")).await;
            update_settings(&fixture.store, changes);
            finish_first(&fixture.commands).await;
            let current = || fixture.store.get_run(&queued.id).unwrap().unwrap().run;
            until(|| current().state != State::Queued).await;
            assert_eq!(start_ids(&fixture.commands), ["chat-1"]);
            let run = current();
            assert_eq!(run.state, State::Interrupted);
            assert!(run.payload.started_at.is_none() && run.payload.chat_id.is_none());
            fixture.runner.stop();
        }
    })
    .await;
}

#[tokio::test]
async fn rechecks_latest_pull_request_filters_before_starting_an_automatic_review() {
    on_local_set(async {
        let root = tempfile::tempdir().unwrap();
        let fixture = queue(root.path());
        fixture
            .runner
            .enqueue(REPOSITORY, &queue_pull(7.0, json!({})), Trigger::Auto)
            .unwrap();
        let queued = fixture
            .runner
            .enqueue(REPOSITORY, &queue_pull(8.0, json!({})), Trigger::Auto)
            .unwrap();
        fixture.runner.start().unwrap();
        until(|| fixture.commands.started("chat-1")).await;
        fixture
            .store
            .record_scan(
                REPOSITORY,
                &scan(Some(&to_iso_string(NOW).unwrap())),
                Some(&[
                    queue_pull(7.0, json!({})),
                    queue_pull(8.0, json!({"isDraft": true})),
                ]),
            )
            .unwrap();
        finish_first(&fixture.commands).await;
        until(|| {
            fixture
                .store
                .get_run(&queued.id)
                .unwrap()
                .unwrap()
                .run
                .state
                != State::Queued
        })
        .await;
        assert_eq!(start_ids(&fixture.commands), ["chat-1"]);
        fixture.runner.stop();
    })
    .await;
}

#[tokio::test]
async fn manual_queued_reviews_still_start_after_automatic_review_is_disabled() {
    on_local_set(async {
        let root = tempfile::tempdir().unwrap();
        let fixture = queue(root.path());
        fixture
            .runner
            .enqueue(REPOSITORY, &queue_pull(7.0, json!({})), Trigger::Manual)
            .unwrap();
        fixture
            .runner
            .enqueue(REPOSITORY, &queue_pull(8.0, json!({})), Trigger::Manual)
            .unwrap();
        fixture.runner.start().unwrap();
        until(|| fixture.commands.started("chat-1")).await;
        update_settings(&fixture.store, json!({"autoReview": false}));
        finish_first(&fixture.commands).await;
        until(|| fixture.commands.started("chat-2")).await;
        assert_eq!(start_ids(&fixture.commands), ["chat-1", "chat-2"]);
        fixture.runner.stop();
    })
    .await;
}

#[tokio::test]
async fn saving_settings_cancels_queued_automatic_reviews_before_a_blocked_scan_can_finish() {
    on_local_set(async {
        let pulls = vec![queue_pull(7.0, json!({})), queue_pull(8.0, json!({}))];
        let (_root, fixture) = service_at(NOW, pulls.clone()).await;
        let repository = connect(&fixture.reviews, json!({"autoReview": true})).await;
        fixture.reviews.start().unwrap();
        let page = || {
            fixture
                .reviews
                .runs(&repository.id, SECOND, None)
                .unwrap()
                .runs
        };
        until(|| {
            fixture.commands.started("chat-1")
                && page().first().is_some_and(|run| run.state == State::Queued)
        })
        .await;
        let id = page()[0].id.clone();
        let (answer, pending) = deferred();
        fixture.gh.list.once(answer);
        fixture.reviews.scan(Some(&repository.id)).unwrap();
        tokio::time::timeout(Duration::from_secs(5), pending.started())
            .await
            .unwrap();
        let mut settings = serde_json::to_value(&repository.input.settings).unwrap();
        settings["autoReview"] = json!(false);
        tokio::time::timeout(
            Duration::from_secs(5),
            fixture.reviews.update(
                &repository.id,
                &json!({
                    "target": repository.input.target, "settings": settings,
                }),
            ),
        )
        .await
        .unwrap()
        .unwrap();
        let run = fixture.reviews.run_detail(&id).unwrap().run;
        assert_eq!(run.state, State::Interrupted);
        assert!(run.started_at.is_none());
        assert!(run.message.unwrap().contains("settings changed"));
        pending.release(scoped(list_result(
            pulls,
            "acme/app",
            "https://github.com/acme/app",
        )));
        fixture.reviews.stop();
        fixture.reviews.drain().await;
        fixture.reviews.close();
    })
    .await;
}

#[tokio::test]
async fn successive_scans_reserve_queued_reviews_within_the_daily_start_budget() {
    on_local_set(async {
        let (root, fixture) = service_at(
            NOW,
            (7..=9)
                .map(|number| queue_pull(f64::from(number), json!({})))
                .collect(),
        )
        .await;
        let repository = connect(
            &fixture.reviews,
            json!({"autoReview": true, "dailyReviewLimit": 2}),
        )
        .await;
        let store = PullRequestReviewStore::open(root.path()).unwrap();
        fixture.reviews.start().unwrap();
        until(|| fixture.commands.started("chat-1") && store.active_runs().unwrap().len() == 2)
            .await;
        assert_eq!(store.queued_automatic_run_count(&repository.id).unwrap(), 1);
        let since = to_iso_string(NOW - DAY_MS).unwrap();
        assert_eq!(
            store.automatic_runs_since(&repository.id, &since).unwrap(),
            1
        );
        let reads = fixture.gh.list.calls.get();
        fixture.reviews.scan(Some(&repository.id)).unwrap();
        until(|| fixture.gh.list.calls.get() > reads).await;
        settle().await;
        assert!(
            store
                .runs_for_pull(&repository.id, Number(9.0), None)
                .unwrap()
                .runs
                .is_empty()
        );
        assert_eq!(store.active_runs().unwrap().len(), 2);
        fixture.reviews.stop();
        fixture.reviews.drain().await;
        fixture.reviews.close();
    })
    .await;
}

fn historical_run() -> StoredRun {
    let created_at = to_iso_string(NOW).unwrap();
    StoredRun {
        id: "historical".into(),
        repository_id: REPOSITORY.into(),
        number: FIRST,
        head_sha: HEAD.into(),
        state: State::Interrupted,
        created_at: created_at.clone(),
        payload: RunPayload {
            title: "Synthetic change".into(),
            reviewed_sha: None,
            trigger: Trigger::Auto,
            message: None,
            chat_id: None,
            turn_id: None,
            started_at: None,
            finished_at: Some(created_at),
            post: PullRequestReviewPost {
                actor: None,
                status: PullRequestReviewPostStatus::None,
                comment_url: None,
                posted_at: None,
                abandoned_at: None,
                message: None,
            },
            chat_archived: false,
        },
    }
}

#[tokio::test]
async fn queued_reviews_interrupted_by_restart_do_not_consume_attempts_or_daily_starts() {
    let root = tempfile::tempdir().unwrap();
    let fixture = queue(root.path());
    let mut run = historical_run();
    run.state = State::Queued;
    fixture.store.insert_run(&run).unwrap();
    assert_eq!(
        fixture
            .store
            .interrupt_active_runs(&to_iso_string(NOW).unwrap())
            .unwrap(),
        1
    );
    let history = fixture
        .store
        .selection_history(REPOSITORY, FIRST, HEAD)
        .unwrap();
    assert!(!history.active);
    assert_eq!(history.attempts, 0);
    assert_eq!(
        fixture
            .store
            .automatic_runs_since(REPOSITORY, &to_iso_string(NOW - DAY_MS).unwrap())
            .unwrap(),
        0
    );
}

#[tokio::test]
async fn start_limits_use_start_time_when_a_run_waited_in_the_queue_across_the_daily_cutoff() {
    let root = tempfile::tempdir().unwrap();
    let fixture = queue(root.path());
    let mut run = historical_run();
    run.created_at = to_iso_string(NOW - 2 * DAY_MS).unwrap();
    run.payload.started_at = Some(to_iso_string(NOW).unwrap());
    fixture.store.insert_run(&run).unwrap();
    assert_eq!(
        fixture
            .store
            .automatic_runs_since(REPOSITORY, &to_iso_string(NOW - DAY_MS).unwrap())
            .unwrap(),
        1
    );
    assert_eq!(
        fixture
            .store
            .selection_history(REPOSITORY, FIRST, HEAD)
            .unwrap()
            .attempts,
        1
    );
}
