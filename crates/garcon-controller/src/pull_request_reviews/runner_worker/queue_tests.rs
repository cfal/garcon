//! Ports `legacy/server/controller/pull-request-reviews/__tests__/queue-policy.test.ts`.

use std::{path::Path, rc::Rc, time::Duration};

use garcon_base::tracked_tasks::TrackedTasks;
use garcon_contract::{
    gh::PullRequestSummary,
    pull_request_reviews::{
        PullRequestReviewPost, PullRequestReviewPostStatus, PullRequestReviewRunState as State,
        PullRequestReviewTrigger as Trigger,
    },
};
use garcon_http::routes::pull_request_reviews_worker::{PullRequestReviewRoutes, ReviewRequest};
use garcon_interface::resources::ExecutorResult;
use garcon_js::{
    Number,
    clock::{ManualClock, to_iso_string},
};
use garcon_stores::pull_request_reviews::store::{
    PullRequestReviewStore, RunPayload, StoredRepository, StoredRun,
};
use serde_json::{Value, json};

use super::super::test_support::*;
use super::{NormalPayload, PullRequestReviewPoster, ReviewRunner, ReviewStorage, RunnerDeps};

const REPOSITORY: &str = "repository";
const FIRST: Number = Number(7.0);
const SECOND: Number = Number(8.0);
const DAY_MS: i64 = 24 * 60 * 60 * 1000;

struct Queue {
    store: Rc<ReviewStorage>,
    runner: Rc<ReviewRunner>,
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

fn seed_repository(root: &Path) {
    let store = PullRequestReviewStore::open(root).unwrap();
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
}

async fn queue(root: &Path) -> Queue {
    seed_repository(root);
    let store = ReviewStorage::open(root, NOW).await.unwrap();
    let clock = Rc::new(ManualClock::new(NOW));
    let turns = ledger(clock.clone());
    let commands = Commands::new(turns.clone());
    let tasks = TrackedTasks::default();
    let poster = Rc::new(PullRequestReviewPoster::new(
        store.clone(),
        Rc::new(Executors(Rc::new(GitHub::new(Vec::new()).service()))),
        clock.clone(),
    ));
    let runner = ReviewRunner::new(RunnerDeps {
        storage: store.clone(),
        poster,
        commands: commands.clone(),
        turns,
        clock,
        tasks,
    });
    Queue {
        store,
        runner,
        commands,
    }
}

impl Queue {
    async fn enqueue(&self, number: Number, trigger: Trigger) -> StoredRun {
        self.write(move |store| {
            let mut run = store.queue_review(REPOSITORY, number, NOW)?;
            if trigger == Trigger::Auto {
                run.payload.trigger = trigger;
                store.update_run(&run.id, |_| Some(run.clone()), None)?;
            }
            Ok(run)
        })
        .await
    }

    async fn read<T: Send + 'static>(
        &self,
        job: impl FnOnce(&PullRequestReviewStore) -> ExecutorResult<T> + Send + 'static,
    ) -> T {
        self.store
            .db()
            .reserve_settlement(NormalPayload::Small)
            .await
            .unwrap()
            .read(job)
            .unwrap()
            .await
            .unwrap()
    }

    async fn write<T: Send + 'static>(
        &self,
        job: impl FnOnce(&PullRequestReviewStore) -> ExecutorResult<T> + Send + 'static,
    ) -> T {
        self.store
            .db()
            .reserve_settlement(NormalPayload::Small)
            .await
            .unwrap()
            .write(job)
            .unwrap()
            .await
            .unwrap()
    }

    async fn current_run(&self, id: &str) -> StoredRun {
        let id = id.to_owned();
        self.read(move |store| store.run(&id)).await.unwrap()
    }

    async fn settle_claim(&self, id: &str) -> StoredRun {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let run = self.current_run(id).await;
                if run.state != State::Queued {
                    break run;
                }
            }
        })
        .await
        .expect("the queued review must settle its claim")
    }

    async fn close(&self) {
        self.runner.stop();
        self.runner.deps.tasks.cancel();
        self.store.close().await;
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
async fn enters_scheduled_start_with_the_claim_already_durable() {
    on_local_set(async {
        let root = tempfile::tempdir().unwrap();
        let queue = queue(root.path()).await;
        let gate = Gate::new();
        queue.commands.start_gate.replace(Some(gate.clone()));
        let run = queue.enqueue(FIRST, Trigger::Manual).await;
        queue.runner.start();
        tokio::time::timeout(Duration::from_secs(5), gate.started())
            .await
            .unwrap();
        assert_eq!(queue.current_run(&run.id).await.state, State::Reviewing);
        assert!(!queue.commands.started("chat-1"));
        gate.release();
        until(|| queue.commands.started("chat-1")).await;
        finish_first(&queue.commands).await;
        queue.close().await;
    })
    .await;
}

#[tokio::test]
async fn retries_a_failed_claim_outside_the_eager_pump_poll() {
    on_local_set(async {
        let root = tempfile::tempdir().unwrap();
        let queue = queue(root.path()).await;
        queue.commands.fail_next_allocation.set(true);
        let queued = queue.enqueue(FIRST, Trigger::Manual).await;
        assert_eq!(queue.current_run(&queued.id).await.state, State::Queued);
        queue.runner.start();
        until(|| queue.commands.started("chat-1")).await;
        assert!(!queue.commands.fail_next_allocation.get());
        assert_eq!(queue.current_run(&queued.id).await.state, State::Reviewing);
        assert_eq!(start_ids(&queue.commands), ["chat-1"]);
        finish_first(&queue.commands).await;
        queue.close().await;
    })
    .await;
}

#[tokio::test]
async fn enters_review_chat_naming_before_waiting_for_the_turn() {
    on_local_set(async {
        let root = tempfile::tempdir().unwrap();
        let queue = queue(root.path()).await;
        let queued = queue.enqueue(FIRST, Trigger::Manual).await;
        let gate = Gate::new();
        queue.commands.name_gate.replace(Some(gate.clone()));
        queue.runner.start();
        tokio::time::timeout(Duration::from_secs(5), gate.started())
            .await
            .unwrap();
        assert_eq!(queue.current_run(&queued.id).await.state, State::Reviewing);
        gate.release();
        finish_first(&queue.commands).await;
        queue.close().await;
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
            let fixture = queue(root.path()).await;
            fixture.enqueue(FIRST, Trigger::Auto).await;
            let queued = fixture.enqueue(SECOND, Trigger::Auto).await;
            fixture.runner.start();
            until(|| fixture.commands.started("chat-1")).await;
            fixture
                .write(move |store| {
                    update_settings(store, changes);
                    Ok(())
                })
                .await;
            finish_first(&fixture.commands).await;
            let run = fixture.settle_claim(&queued.id).await;
            assert_eq!(start_ids(&fixture.commands), ["chat-1"]);
            assert_eq!(run.state, State::Interrupted);
            assert!(run.payload.started_at.is_none() && run.payload.chat_id.is_none());
            fixture.close().await;
        }
    })
    .await;
}

#[tokio::test]
async fn rechecks_latest_pull_request_filters_before_starting_an_automatic_review() {
    on_local_set(async {
        let root = tempfile::tempdir().unwrap();
        let fixture = queue(root.path()).await;
        fixture.enqueue(FIRST, Trigger::Auto).await;
        let queued = fixture.enqueue(SECOND, Trigger::Auto).await;
        fixture.runner.start();
        until(|| fixture.commands.started("chat-1")).await;
        fixture
            .write(|store| {
                store.record_scan(
                    REPOSITORY,
                    &scan(Some(&to_iso_string(NOW).unwrap())),
                    Some(&[
                        queue_pull(7.0, json!({})),
                        queue_pull(8.0, json!({"isDraft": true})),
                    ]),
                )
            })
            .await;
        finish_first(&fixture.commands).await;
        assert_eq!(
            fixture.settle_claim(&queued.id).await.state,
            State::Interrupted
        );
        assert_eq!(start_ids(&fixture.commands), ["chat-1"]);
        fixture.close().await;
    })
    .await;
}

#[tokio::test]
async fn manual_queued_reviews_still_start_after_automatic_review_is_disabled() {
    on_local_set(async {
        let root = tempfile::tempdir().unwrap();
        let fixture = queue(root.path()).await;
        fixture.enqueue(FIRST, Trigger::Manual).await;
        fixture.enqueue(SECOND, Trigger::Manual).await;
        fixture.runner.start();
        until(|| fixture.commands.started("chat-1")).await;
        fixture
            .write(|store| {
                update_settings(store, json!({"autoReview": false}));
                Ok(())
            })
            .await;
        finish_first(&fixture.commands).await;
        until(|| fixture.commands.started("chat-2")).await;
        assert_eq!(start_ids(&fixture.commands), ["chat-1", "chat-2"]);
        fixture.close().await;
    })
    .await;
}

#[tokio::test]
async fn saving_settings_cancels_queued_automatic_reviews_before_a_blocked_scan_can_finish() {
    on_local_set(async {
        let pulls = vec![queue_pull(7.0, json!({})), queue_pull(8.0, json!({}))];
        let (_root, fixture) = worker_service_at(NOW, pulls.clone()).await;
        let repository = connect_worker(&fixture.reviews, json!({"autoReview": true})).await;
        let request = ReviewRequest::testing();
        fixture.reviews.start().unwrap();
        let id = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let page = fixture
                    .reviews
                    .runs(&request, &repository.id, SECOND, None)
                    .await
                    .unwrap();
                if let Some(run) = page.runs.first().filter(|run| run.state == State::Queued)
                    && fixture.commands.started("chat-1")
                {
                    break run.id.clone();
                }
            }
        })
        .await
        .unwrap();
        let (answer, pending) = deferred();
        fixture.gh.list.once(answer);
        fixture
            .reviews
            .scan(&request, Some(&repository.id))
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(5), pending.started())
            .await
            .unwrap();
        let mut settings = serde_json::to_value(&repository.input.settings).unwrap();
        settings["autoReview"] = json!(false);
        tokio::time::timeout(
            Duration::from_secs(5),
            fixture.reviews.update(
                &request,
                &repository.id,
                &json!({
                    "target": repository.input.target, "settings": settings,
                }),
            ),
        )
        .await
        .unwrap()
        .unwrap();
        let run = fixture.reviews.run_detail(&request, &id).await.unwrap().run;
        assert_eq!(run.state, State::Interrupted);
        assert!(run.started_at.is_none());
        assert!(run.message.unwrap().contains("settings changed"));
        pending.release(scoped(list_result(
            pulls,
            "acme/app",
            "https://github.com/acme/app",
        )));
        fixture.reviews.close().await;
    })
    .await;
}

#[tokio::test]
async fn successive_scans_reserve_queued_reviews_within_the_daily_start_budget() {
    on_local_set(async {
        let (root, fixture) = worker_service_at(
            NOW,
            (7..=9)
                .map(|number| queue_pull(f64::from(number), json!({})))
                .collect(),
        )
        .await;
        let repository = connect_worker(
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
        fixture
            .reviews
            .scan(&ReviewRequest::testing(), Some(&repository.id))
            .await
            .unwrap();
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
        fixture.reviews.close().await;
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

#[test]
fn queued_reviews_interrupted_by_restart_do_not_consume_attempts_or_daily_starts() {
    let root = tempfile::tempdir().unwrap();
    seed_repository(root.path());
    let store = PullRequestReviewStore::open(root.path()).unwrap();
    let mut run = historical_run();
    run.state = State::Queued;
    store.insert_run(&run).unwrap();
    assert_eq!(
        store
            .interrupt_active_runs(&to_iso_string(NOW).unwrap())
            .unwrap(),
        1
    );
    let history = store.selection_history(REPOSITORY, FIRST, HEAD).unwrap();
    assert!(!history.active);
    assert_eq!(history.attempts, 0);
    assert_eq!(
        store
            .automatic_runs_since(REPOSITORY, &to_iso_string(NOW - DAY_MS).unwrap())
            .unwrap(),
        0
    );
}

#[test]
fn start_limits_use_start_time_when_a_run_waited_in_the_queue_across_the_daily_cutoff() {
    let root = tempfile::tempdir().unwrap();
    seed_repository(root.path());
    let store = PullRequestReviewStore::open(root.path()).unwrap();
    let mut run = historical_run();
    run.created_at = to_iso_string(NOW - 2 * DAY_MS).unwrap();
    run.payload.started_at = Some(to_iso_string(NOW).unwrap());
    store.insert_run(&run).unwrap();
    assert_eq!(
        store
            .automatic_runs_since(REPOSITORY, &to_iso_string(NOW - DAY_MS).unwrap())
            .unwrap(),
        1
    );
    assert_eq!(
        store
            .selection_history(REPOSITORY, FIRST, HEAD)
            .unwrap()
            .attempts,
        1
    );
}
