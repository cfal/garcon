//! Ports `server/legacy/server/controller/pull-request-reviews/__tests__/pull-request-reviews.test.ts`.

use std::{
    fmt::Debug,
    path::Path,
    rc::Rc,
    time::{Duration, Instant},
};

use garcon_contract::{
    chat_command_contracts::PermissionDecisionPayload,
    chat_stop::ChatStopOutcome,
    chat_types::ToolUseChatMessage,
    gh::PullRequestCommentRef,
    git_error::{GitServiceError, GitServiceErrorCode},
    pull_request_reviews::{
        PULL_REQUEST_REVIEW_MAX_REPOSITORIES, PULL_REQUEST_REVIEW_RUN_PAGE_SIZE,
        PullRequestReviewPostStatus as Post, PullRequestReviewRepository, PullRequestReviewRun,
        PullRequestReviewRunState as State,
    },
};
use garcon_execution::command_ledger::TURN_RESULT_BYTE_LIMIT;
use garcon_http::routes::pull_request_reviews::PullRequestReviewRoutes;
use garcon_interface::resources::ExecutorResult;
use garcon_js::Number;
use garcon_ledger::{
    contracts::{
        LedgerPermissionLifecycle, LedgerPermissionTool, LedgerRow, LedgerRowData,
        transcript_view_id,
    },
    service::TranscriptCommitEvent,
};
use garcon_stores::pull_request_reviews::store::{PullRequestReviewStore, ReviewRunCursor};
use serde_json::{Value, json};

use super::{setup::PullRequestReviewsRuntime, test_support::*};

const API: &str = "/api/v1/pull-request-reviews";
const FIRST: Number = Number(7.0);
const SECOND: Number = Number(8.0);
const MINUTE: u64 = 60_000;
const PERMISSION_A: &str = "11111111-1111-4111-8111-111111111111";
const PERMISSION_B: &str = "22222222-2222-4222-8222-222222222222";

fn run_state(fixture: &Service) -> Option<State> {
    fixture.latest_run().map(|run| run.state)
}

fn assert_error<T: Debug>(result: ExecutorResult<T>, expected: &str) {
    let failure = result.unwrap_err().to_string();
    assert!(
        failure.contains(expected),
        "expected {expected:?} in {failure:?}"
    );
}

async fn shutdown(reviews: &PullRequestReviewsRuntime) {
    reviews.stop();
    reviews.drain().await;
    reviews.close();
}

fn update(repository: &PullRequestReviewRepository, destination: Value, changes: Value) -> Value {
    let mut settings = serde_json::to_value(&repository.input.settings).unwrap();
    settings
        .as_object_mut()
        .unwrap()
        .extend(changes.as_object().unwrap().clone());
    json!({"target": destination, "settings": settings})
}

fn saved_target(repository: &PullRequestReviewRepository) -> Value {
    serde_json::to_value(&repository.input.target).unwrap()
}

fn review(sha: &str) -> String {
    format!("Reviewed commit: {sha}")
}

async fn start_review(
    fixture: &Service,
    repository: &str,
    number: Number,
    chat: &str,
) -> PullRequestReviewRun {
    let run = fixture.reviews.review(repository, number).unwrap();
    until(|| fixture.commands.started(chat)).await;
    run
}

async fn finish_review(
    fixture: &Service,
    repository: &str,
    number: Number,
    chat: &str,
    reviewed: &str,
) {
    fixture.commands.finish_turn(chat, reviewed).await;
    until(|| {
        fixture.reviews.runs(repository, number, None).unwrap().runs[0].state == State::Completed
    })
    .await;
}

fn database(root: &Path) -> rusqlite::Connection {
    rusqlite::Connection::open(root.join("pull-request-reviews.sqlite")).unwrap()
}

fn request_path(route: &str, params: &[(&str, &str)]) -> String {
    let mut url = url::Url::parse(&format!("http://localhost{API}{route}")).unwrap();
    url.query_pairs_mut().extend_pairs(params);
    format!("{}?{}", url.path(), url.query().unwrap_or_default())
}

#[tokio::test]
async fn requires_explicit_abandonment_confirmation_and_retains_the_audit_across_restart() {
    on_local_set(async {
        let (root, fixture) = service_at(NOW, vec![pull(json!({}))]).await;
        let repository = connect(&fixture.reviews, json!({})).await;
        let text = review(HEAD);
        seed_history(root.path(), &repository.id, 1, &text, true);
        let server = serve(routes(fixture.reviews.clone())).await;
        let path = format!("{API}/runs/abandon");
        for body in [
            json!({"runId": "history-000"}),
            json!({"runId": "history-000", "confirm": false}),
        ] {
            assert_eq!(server.fetch("POST", &path, Some(&body)).await.0, 400);
        }
        assert_eq!(fixture.reviews.recovery_runs(None).unwrap().runs.len(), 1);
        let (status, body) = server
            .json(
                "POST",
                &path,
                Some(&json!({
                    "runId": "history-000", "confirm": true,
                })),
            )
            .await;
        assert_eq!(status, 200);
        assert_eq!(body["run"]["post"]["status"], "abandoned");
        assert!(body["run"]["post"]["abandonedAt"].is_string());
        server.stop().await;
        shutdown(&fixture.reviews).await;

        let restarted = service(root.path(), NOW, vec![pull(json!({}))]);
        let detail = restarted.reviews.run_detail("history-000").unwrap();
        assert_eq!(detail.review.as_deref(), Some(text.as_str()));
        assert_eq!(detail.run.post.status, Post::Abandoned);
        assert!(
            restarted
                .reviews
                .recovery_runs(None)
                .unwrap()
                .runs
                .is_empty()
        );
        assert_error(restarted.reviews.post_run("history-000").await, "abandoned");
        restarted.reviews.remove(&repository.id).unwrap();
        shutdown(&restarted.reviews).await;
    })
    .await;
}

#[tokio::test]
async fn paginates_maximum_size_review_history_without_serializing_bodies_or_blocking_health_requests()
 {
    on_local_set(async {
        let (root, fixture) = service_at(NOW, vec![pull(json!({}))]).await;
        let repository = connect(&fixture.reviews, json!({})).await;
        let text = "x".repeat(TURN_RESULT_BYTE_LIMIT);
        seed_history(root.path(), &repository.id, 50, &text, false);
        let server = serve(routes(fixture.reviews.clone())).await;
        let mut cursor = None::<String>;
        let mut ids = Vec::new();
        loop {
            let mut params = vec![("repositoryId", repository.id.as_str()), ("number", "7")];
            if let Some(cursor) = cursor.as_deref() {
                params.push(("cursor", cursor));
            }
            let query = request_path("/runs", &params);
            let started = Instant::now();
            let ((status, body), (health, _)) = tokio::join!(
                server.fetch("GET", &query, None),
                server.fetch("GET", "/health", None),
            );
            assert_eq!((status, health), (200, 200));
            assert!(started.elapsed() < Duration::from_millis(500));
            assert!(body.len() < 64 * 1024);
            let page: Value = garcon_js::json::from_str(&body).unwrap();
            let runs = page["runs"].as_array().unwrap();
            assert_eq!(
                runs.len(),
                PULL_REQUEST_REVIEW_RUN_PAGE_SIZE.min(50 - ids.len())
            );
            assert!(runs.iter().all(|row| row.get("review").is_none()));
            ids.extend(
                runs.iter()
                    .map(|run| run["id"].as_str().unwrap().to_owned()),
            );
            cursor = page["nextCursor"].as_str().map(str::to_owned);
            if cursor.is_none() {
                break;
            }
        }
        assert_eq!(ids.len(), 50);
        assert_eq!(
            ids.iter().collect::<std::collections::HashSet<_>>().len(),
            50
        );
        let detail = request_path("/runs/detail", &[("runId", &ids[0])]);
        let (status, body) = server.json("GET", &detail, None).await;
        assert_eq!(status, 200);
        assert_eq!(body["run"]["review"], text);
        let invalid = request_path(
            "/runs",
            &[
                ("repositoryId", &repository.id),
                ("number", "7"),
                ("cursor", "malformed"),
            ],
        );
        assert_eq!(server.fetch("GET", &invalid, None).await.0, 400);
        server.stop().await;
        shutdown(&fixture.reviews).await;
    })
    .await;
}

#[tokio::test]
async fn keeps_all_101_closed_unresolved_posts_actionable_beyond_the_recent_run_cap() {
    on_local_set(async {
        let (root, fixture) = service_at(NOW, vec![pull(json!({}))]).await;
        let repository = connect(&fixture.reviews, json!({})).await;
        seed_history(root.path(), &repository.id, 101, &review(HEAD), true);
        let store = PullRequestReviewStore::open(root.path()).unwrap();
        store
            .record_scan(
                &repository.id,
                &scan(Some("2026-10-17T12:00:00.000Z")),
                Some(&[]),
            )
            .unwrap();
        let snapshot = fixture.reviews.snapshot().unwrap();
        assert!(snapshot.inbox.is_empty());
        assert!(
            snapshot
                .recent_runs
                .iter()
                .all(|run| run.id != "history-000")
        );
        assert_error(fixture.reviews.remove(&repository.id), "unconfirmed post");
        let server = serve(routes(fixture.reviews.clone())).await;
        let mut recovered = Vec::new();
        let mut cursor = None::<String>;
        loop {
            let query = cursor.as_deref().map_or_else(
                || format!("{API}/runs/recovery"),
                |cursor| request_path("/runs/recovery", &[("cursor", cursor)]),
            );
            let (status, body) = server.json("GET", &query, None).await;
            assert_eq!(status, 200);
            recovered.extend(
                body["runs"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|run| run["id"].as_str().unwrap().to_owned()),
            );
            cursor = body["nextCursor"].as_str().map(str::to_owned);
            if cursor.is_none() {
                break;
            }
        }
        assert_eq!(recovered.len(), 101);
        assert_eq!(recovered.last().unwrap(), "history-000");
        store
            .update_run(
                "history-000",
                |mut run| {
                    run.state = State::Outdated;
                    Some(run)
                },
                None,
            )
            .unwrap();
        fixture.reviews.post_run("history-000").await.unwrap();
        assert_ne!(
            fixture
                .reviews
                .run_detail("history-000")
                .unwrap()
                .run
                .post
                .status,
            Post::Unknown
        );
        assert!(
            fixture
                .reviews
                .recovery_runs(None)
                .unwrap()
                .runs
                .iter()
                .all(|run| run.id != "history-000")
        );
        assert!(fixture.github.bodies().is_empty());
        server.stop().await;
        shutdown(&fixture.reviews).await;
    })
    .await;
}

#[tokio::test]
async fn invalidates_only_the_pull_request_whose_review_history_changed() {
    on_local_set(async {
        let (root, fixture) =
            service_at(NOW, vec![pull(json!({})), pull(json!({"number": 8}))]).await;
        let repository = connect(&fixture.reviews, json!({})).await;
        seed_history(root.path(), &repository.id, 1, "Synthetic review", false);
        let store = PullRequestReviewStore::open(root.path()).unwrap();
        let revisions = || {
            fixture
                .reviews
                .snapshot()
                .unwrap()
                .inbox
                .iter()
                .map(|entry| (entry.pull.number, entry.history_revision))
                .collect::<Vec<_>>()
        };
        let before = revisions();
        store
            .record_scan(
                &repository.id,
                &scan(Some("2026-10-17T12:00:00.000Z")),
                Some(&fixture.github.pulls.borrow()),
            )
            .unwrap();
        assert_eq!(revisions(), before);
        store
            .update_run(
                "history-000",
                |mut run| {
                    run.payload.post.status = Post::Posted;
                    Some(run)
                },
                None,
            )
            .unwrap();
        let mut expected = before;
        let (_, revision) = expected
            .iter_mut()
            .find(|(number, _)| *number == FIRST)
            .unwrap();
        *revision += 1;
        assert_eq!(
            fixture
                .reviews
                .runs(&repository.id, FIRST, None)
                .unwrap()
                .revision,
            *revision
        );
        assert_eq!(revisions(), expected);
        shutdown(&fixture.reviews).await;
    })
    .await;
}

#[tokio::test]
async fn keeps_history_pages_in_newest_insertion_order_when_run_timestamps_tie() {
    on_local_set(async {
        let (root, fixture) = service_at(NOW, vec![pull(json!({}))]).await;
        let repository = connect(&fixture.reviews, json!({})).await;
        seed_history(root.path(), &repository.id, 21, "Synthetic review", false);
        database(root.path())
            .execute(
                "UPDATE review_runs SET created_at = '2026-01-01T00:00:00.000Z'",
                [],
            )
            .unwrap();
        let first = fixture.reviews.runs(&repository.id, FIRST, None).unwrap();
        assert_eq!(first.runs[0].id, fixture.latest_run().unwrap().id);
        assert_eq!(first.runs[0].id, "history-020");
        let (created_at, sequence) =
            garcon_js::json::from_str(&first.next_cursor.unwrap()).unwrap();
        let page = fixture
            .reviews
            .runs(
                &repository.id,
                FIRST,
                Some(&ReviewRunCursor {
                    created_at,
                    sequence,
                }),
            )
            .unwrap();
        assert_eq!(
            page.runs
                .iter()
                .map(|run| run.id.as_str())
                .collect::<Vec<_>>(),
            ["history-000"]
        );
        shutdown(&fixture.reviews).await;
    })
    .await;
}

#[tokio::test]
async fn starts_enterprise_reviews_with_code_links_to_the_saved_repository_host() {
    on_local_set(async {
        let (_root, fixture) = service_at(NOW, vec![pull(json!({}))]).await;
        fixture.gh.list.always(resolve(list_result(
            fixture.github.pulls.borrow().clone(),
            "acme/app",
            "https://git.example.invalid/acme/app",
        )));
        connect(&fixture.reviews, json!({"autoReview": true})).await;
        fixture.reviews.start().unwrap();
        until(|| fixture.commands.started("chat-1")).await;
        {
            let starts = fixture.commands.starts.borrow();
            assert!(
                starts[0]
                    .command
                    .contains("https://git.example.invalid/acme/app/blob/")
            );
            assert!(!starts[0].command.contains("github.com"));
        }
        shutdown(&fixture.reviews).await;
    })
    .await;
}

#[tokio::test]
async fn reviews_a_new_pull_request_automatically_and_posts_the_review_as_a_comment() {
    on_local_set(async {
        let (_root, fixture) = service_at(NOW, vec![pull(json!({}))]).await;
        connect(
            &fixture.reviews,
            json!({"autoReview": true, "autoPost": true}),
        )
        .await;
        fixture.reviews.start().unwrap();
        until(|| fixture.commands.started("chat-1")).await;
        {
            let starts = fixture.commands.starts.borrow();
            assert!(
                starts[0]
                    .command
                    .contains("Review acme/app#7 comprehensively.")
            );
            assert_eq!(starts[0].tags, ["auto-review"]);
        }
        assert_eq!(run_state(&fixture), Some(State::Reviewing));
        let text = format!("No findings.\n\n{}", review(HEAD));
        fixture.commands.finish_turn("chat-1", &text).await;
        until(|| {
            fixture
                .latest_run()
                .is_some_and(|run| run.post.status == Post::Posted)
        })
        .await;
        let run = fixture.latest_run().unwrap();
        assert_eq!(run.state, State::Completed);
        assert_eq!(run.reviewed_sha.as_deref(), Some(HEAD));
        assert_eq!(run.chat_id.as_deref(), Some("chat-1"));
        assert_eq!(
            fixture.github.bodies(),
            [format!(
                "{text}\n\n<!-- garcon-review acme/app#7 {HEAD} -->"
            )]
        );
        shutdown(&fixture.reviews).await;
    })
    .await;
}

#[tokio::test]
async fn invalidates_a_completed_review_immediately_when_its_chat_is_deleted() {
    on_local_set(async {
        let (_root, fixture) = service_at(NOW, vec![pull(json!({}))]).await;
        let repository = connect(&fixture.reviews, json!({})).await;
        fixture.reviews.start().unwrap();
        let run = start_review(&fixture, &repository.id, FIRST, "chat-1").await;
        let text = format!("No findings.\n\n{}", review(HEAD));
        finish_review(&fixture, &repository.id, FIRST, "chat-1", &text).await;
        settle().await;
        let before = fixture.reviews.snapshot().unwrap().revision;
        assert!(fixture.latest_run().unwrap().chat_available);
        fixture.invalidated.borrow_mut().clear();
        fixture.host.has_chat.set(false);
        fixture.reviews.handle_chat_removed("chat-1").unwrap();
        until(|| !fixture.invalidated.borrow().is_empty()).await;
        let after = fixture.reviews.snapshot().unwrap().revision;
        assert!(after > before);
        assert_eq!(*fixture.invalidated.borrow(), [after]);
        let latest = fixture.latest_run().unwrap();
        assert_eq!(latest.state, State::Completed);
        assert!(latest.chat_id.is_none());
        assert!(!latest.chat_available);
        let detail = fixture.reviews.run_detail(&run.id).unwrap();
        assert!(detail.run.chat_id.is_none());
        assert!(!detail.run.chat_available);
        assert_eq!(detail.review.as_deref(), Some(text.as_str()));
        fixture.invalidated.borrow_mut().clear();
        fixture
            .reviews
            .handle_chat_removed("unrelated-chat")
            .unwrap();
        fixture.reviews.handle_chat_removed("chat-1").unwrap();
        settle().await;
        assert!(fixture.invalidated.borrow().is_empty());
        assert_eq!(fixture.reviews.snapshot().unwrap().revision, after);
        shutdown(&fixture.reviews).await;
    })
    .await;
}

fn permission(reviews: &PullRequestReviewsRuntime, chat: &str, ordinal: u64, data: LedgerRowData) {
    let view_id = transcript_view_id("synthetic-view").unwrap();
    reviews
        .handle_transcript_commit(&TranscriptCommitEvent::Permission {
            chat_id: chat.into(),
            view_id: view_id.clone(),
            run_id: Some("native-run".into()),
            row: Box::new(LedgerRow {
                view_id,
                ordinal,
                at: String::new(),
                provider_meta: None,
                data,
            }),
        })
        .unwrap();
}

fn request_permission(reviews: &PullRequestReviewsRuntime, chat: &str, id: &str, ordinal: u64) {
    permission(
        reviews,
        chat,
        ordinal,
        LedgerRowData::PermissionRequested {
            lifecycle: LedgerPermissionLifecycle::Requested {
                permission_occurrence_id: id.into(),
                requested_tool: LedgerPermissionTool::ToolUse(Box::new(ToolUseChatMessage::Bash {
                    timestamp: String::new(),
                    tool_id: "tool".into(),
                    command: "pwd".into(),
                    description: None,
                })),
                options: Vec::new(),
                reason: None,
            },
        },
    );
}

async fn advance(fixture: &Service, milliseconds: u64) {
    fixture.clock.advance(milliseconds.try_into().unwrap());
    tokio::time::advance(Duration::from_millis(milliseconds)).await;
    settle().await;
}

#[tokio::test(start_paused = true)]
async fn tracks_a_permission_committed_before_startup_returns_and_arms_its_timeout() {
    on_local_set(async {
        for expire in [false, true] {
            let (_root, fixture) = service_at(NOW, vec![pull(json!({}))]).await;
            let repository = connect(&fixture.reviews, json!({})).await;
            let reviews = Rc::downgrade(&fixture.reviews);
            fixture
                .commands
                .before_start
                .replace(Some(Box::new(move |chat| {
                    request_permission(&reviews.upgrade().unwrap(), chat, PERMISSION_A, 1);
                })));
            fixture.reviews.start().unwrap();
            start_review(&fixture, &repository.id, FIRST, "chat-1").await;
            assert_eq!(run_state(&fixture), Some(State::NeedsInput));
            advance(&fixture, 30 * MINUTE - 1).await;
            assert!(fixture.commands.stops.borrow().is_empty());
            if expire {
                advance(&fixture, 1).await;
                until(|| fixture.commands.stops.borrow().len() == 1).await;
                assert_eq!(fixture.commands.stops.borrow()[0].chat_id, "chat-1");
            } else {
                finish_review(&fixture, &repository.id, FIRST, "chat-1", &review(HEAD)).await;
            }
            shutdown(&fixture.reviews).await;
        }
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn gives_an_overlapping_permission_its_own_timeout_after_the_older_request_resolves() {
    on_local_set(async {
        let (_root, fixture) = service_at(NOW, vec![pull(json!({}))]).await;
        let repository = connect(&fixture.reviews, json!({"autoPost": true})).await;
        fixture.reviews.start().unwrap();
        start_review(&fixture, &repository.id, FIRST, "chat-1").await;
        request_permission(&fixture.reviews, "chat-1", PERMISSION_A, 1);
        advance(&fixture, 20 * MINUTE).await;
        request_permission(&fixture.reviews, "chat-1", PERMISSION_B, 2);
        advance(&fixture, MINUTE).await;
        permission(
            &fixture.reviews,
            "chat-1",
            3,
            LedgerRowData::PermissionResolved {
                lifecycle: LedgerPermissionLifecycle::Resolved {
                    permission_occurrence_id: PERMISSION_A.into(),
                    decision: PermissionDecisionPayload {
                        allow: true,
                        always_allow: None,
                        response: None,
                    },
                },
            },
        );
        advance(&fixture, 9 * MINUTE).await;
        assert!(fixture.commands.stops.borrow().is_empty());
        assert_eq!(run_state(&fixture), Some(State::NeedsInput));
        advance(&fixture, 19 * MINUTE).await;
        assert!(fixture.commands.stops.borrow().is_empty());
        advance(&fixture, MINUTE).await;
        until(|| fixture.commands.stops.borrow().len() == 1).await;
        fixture.commands.finish_turn("chat-1", &review(HEAD)).await;
        until(|| run_state(&fixture) == Some(State::Failed)).await;
        assert_eq!(fixture.latest_run().unwrap().post.status, Post::None);
        shutdown(&fixture.reviews).await;
    })
    .await;
}

#[tokio::test]
async fn surfaces_a_resolved_failed_stop_and_permits_a_fresh_manual_retry() {
    on_local_set(async {
        let (_root, fixture) = service_at(NOW, vec![pull(json!({}))]).await;
        let repository = connect(&fixture.reviews, json!({})).await;
        fixture
            .commands
            .stop_once
            .borrow_mut()
            .push_back(StopAnswer::Outcome(ChatStopOutcome::Failed));
        fixture.reviews.start().unwrap();
        let run = start_review(&fixture, &repository.id, FIRST, "chat-1").await;
        assert_error(
            fixture.reviews.stop_run(&run.id).await,
            "could not be stopped",
        );
        assert_eq!(run_state(&fixture), Some(State::Reviewing));
        fixture.reviews.stop_run(&run.id).await.unwrap();
        {
            let stops = fixture.commands.stops.borrow();
            assert_eq!(stops.len(), 2);
            assert_ne!(stops[0].client_request_id, stops[1].client_request_id);
        }
        shutdown(&fixture.reviews).await;
    })
    .await;
}

async fn permission_timeout_stop(failure: StopAnswer) {
    on_local_set(async {
        let (_root, fixture) = service_at(NOW, vec![pull(json!({}))]).await;
        let repository = connect(&fixture.reviews, json!({"autoPost": true})).await;
        fixture.commands.stop_once.borrow_mut().push_back(failure);
        fixture.reviews.start().unwrap();
        start_review(&fixture, &repository.id, FIRST, "chat-1").await;
        request_permission(&fixture.reviews, "chat-1", PERMISSION_A, 1);
        advance(&fixture, 30 * MINUTE).await;
        until(|| fixture.commands.stops.borrow().len() == 1).await;
        assert!(
            fixture
                .latest_run()
                .unwrap()
                .message
                .unwrap()
                .contains("could not be stopped")
        );
        advance(&fixture, 29_999).await;
        assert_eq!(fixture.commands.stops.borrow().len(), 1);
        advance(&fixture, 1).await;
        until(|| fixture.commands.stops.borrow().len() == 2).await;
        {
            let stops = fixture.commands.stops.borrow();
            assert_ne!(stops[0].client_request_id, stops[1].client_request_id);
        }
        fixture.commands.finish_turn("chat-1", &review(HEAD)).await;
        until(|| run_state(&fixture) == Some(State::Failed)).await;
        assert_eq!(fixture.latest_run().unwrap().post.status, Post::None);
        advance(&fixture, 30_000).await;
        assert_eq!(fixture.commands.stops.borrow().len(), 2);
        shutdown(&fixture.reviews).await;
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn retries_permission_timeout_stop_after_failed_outcome_with_a_fresh_identity_until_terminal()
{
    permission_timeout_stop(StopAnswer::Outcome(ChatStopOutcome::Failed)).await;
}

#[tokio::test(start_paused = true)]
async fn retries_permission_timeout_stop_after_throw_with_a_fresh_identity_until_terminal() {
    permission_timeout_stop(StopAnswer::Reject("Executor unavailable".into())).await;
}

#[tokio::test]
async fn retains_a_repository_and_its_review_while_a_comment_is_being_delivered() {
    on_local_set(async {
        let (_root, fixture) =
            service_at(NOW, vec![pull(json!({})), pull(json!({"number": 8}))]).await;
        let repository = connect(&fixture.reviews, json!({})).await;
        let (answer, pending) = deferred();
        fixture.gh.create.once(answer);
        fixture.reviews.start().unwrap();
        let run = start_review(&fixture, &repository.id, FIRST, "chat-1").await;
        finish_review(&fixture, &repository.id, FIRST, "chat-1", &review(HEAD)).await;
        let posting = tokio::task::spawn_local({
            let reviews = fixture.reviews.clone();
            let id = run.id.clone();
            async move { reviews.post_run(&id).await }
        });
        pending.started().await;
        assert_error(fixture.reviews.remove(&repository.id), "being posted");
        let mut destination = saved_target(&repository);
        destination["executorId"] = json!(REMOTE);
        assert_error(
            fixture
                .reviews
                .update(&repository.id, &update(&repository, destination, json!({})))
                .await,
            "being posted",
        );
        assert_eq!(
            fixture.reviews.snapshot().unwrap().repositories[0]
                .input
                .target,
            repository.input.target
        );
        assert_eq!(
            fixture
                .reviews
                .runs(&repository.id, FIRST, None)
                .unwrap()
                .runs
                .len(),
            1
        );
        assert_error(
            fixture.reviews.post_run(&run.id).await,
            "already being posted",
        );
        let another = start_review(&fixture, &repository.id, SECOND, "chat-2").await;
        finish_review(&fixture, &repository.id, SECOND, "chat-2", &review(HEAD)).await;
        assert_eq!(
            fixture
                .reviews
                .post_run(&another.id)
                .await
                .unwrap()
                .post
                .status,
            Post::Posted
        );
        assert_error(fixture.reviews.remove(&repository.id), "being posted");
        pending.release(scoped(PullRequestCommentRef {
            id: "held-comment".into(),
            url: "https://git.example.invalid/comment".into(),
        }));
        assert_eq!(posting.await.unwrap().unwrap().post.status, Post::Posted);
        fixture.reviews.remove(&repository.id).unwrap();
        assert!(fixture.reviews.snapshot().unwrap().repositories.is_empty());
        shutdown(&fixture.reviews).await;
    })
    .await;
}

#[tokio::test]
async fn keeps_an_unknown_post_on_its_original_executor_until_reconciliation() {
    on_local_set(async {
        let (_root, fixture) = service_at(NOW, vec![pull(json!({}))]).await;
        let repository = connect(&fixture.reviews, json!({})).await;
        fixture.gh.create.once(reject(GitServiceError::new(
            GitServiceErrorCode::GIT_MUTATION_OUTCOME_UNKNOWN,
            "Reply lost",
        )));
        fixture.reviews.start().unwrap();
        let run = start_review(&fixture, &repository.id, FIRST, "chat-1").await;
        finish_review(&fixture, &repository.id, FIRST, "chat-1", &review(HEAD)).await;
        assert_eq!(
            fixture.reviews.post_run(&run.id).await.unwrap().post.status,
            Post::Unknown
        );
        let mut destination = saved_target(&repository);
        destination["projectPath"] = json!("/work/other");
        assert_error(
            fixture
                .reviews
                .update(&repository.id, &update(&repository, destination, json!({})))
                .await,
            "unconfirmed post",
        );
        let updated = fixture
            .reviews
            .update(
                &repository.id,
                &update(
                    &repository,
                    saved_target(&repository),
                    json!({"autoPost": false}),
                ),
            )
            .await
            .unwrap();
        assert!(!updated.input.settings.auto_post);
        assert_error(fixture.reviews.remove(&repository.id), "unconfirmed post");
        let page = fixture.reviews.runs(&repository.id, FIRST, None).unwrap();
        assert_eq!(page.runs[0].id, run.id);
        assert_eq!(page.runs[0].post.status, Post::Unknown);
        assert_eq!(
            fixture.reviews.post_run(&run.id).await.unwrap().post.status,
            Post::Posted
        );
        fixture.reviews.remove(&repository.id).unwrap();
        assert!(fixture.reviews.snapshot().unwrap().repositories.is_empty());
        shutdown(&fixture.reviews).await;
    })
    .await;
}

#[tokio::test]
async fn retries_failed_archival_on_the_next_successful_scan() {
    on_local_set(async {
        let (root, fixture) = service_at(NOW, vec![pull(json!({}))]).await;
        let repository = connect(&fixture.reviews, json!({})).await;
        let first_attempt = fixture.archive.gated(Some("Transient archive failure"));
        fixture.reviews.start().unwrap();
        let run = start_review(&fixture, &repository.id, FIRST, "chat-1").await;
        finish_review(&fixture, &repository.id, FIRST, "chat-1", &review(HEAD)).await;
        fixture.github.pulls.borrow_mut().clear();
        fixture.reviews.scan(Some(&repository.id)).unwrap();
        first_attempt.started().await;
        first_attempt.release();
        settle().await;
        let store = PullRequestReviewStore::open(root.path()).unwrap();
        let archived = || {
            store
                .get_run(&run.id)
                .unwrap()
                .unwrap()
                .run
                .payload
                .chat_archived
        };
        assert!(!archived());
        fixture.reviews.scan(Some(&repository.id)).unwrap();
        until(archived).await;
        assert_eq!(*fixture.archive.calls.borrow(), ["chat-1", "chat-1"]);
        shutdown(&fixture.reviews).await;
    })
    .await;
}

#[tokio::test]
async fn keeps_an_unpublished_review_until_it_is_posted_and_refuses_to_post_after_new_commits() {
    on_local_set(async {
        let (_root, fixture) = service_at(NOW, vec![pull(json!({}))]).await;
        let repository = connect(&fixture.reviews, json!({"autoPost": false})).await;
        fixture.reviews.start().unwrap();
        let run = start_review(&fixture, &repository.id, FIRST, "chat-1").await;
        finish_review(&fixture, &repository.id, FIRST, "chat-1", &review(HEAD)).await;
        assert!(fixture.github.bodies().is_empty());
        *fixture.github.pulls.borrow_mut() = vec![pull(json!({"headRefOid": NEXT_HEAD}))];
        fixture.reviews.post_run(&run.id).await.unwrap();
        let latest = fixture.latest_run().unwrap();
        assert_eq!(
            (latest.state, latest.post.status),
            (State::Outdated, Post::Stale)
        );
        assert!(fixture.github.bodies().is_empty());
        shutdown(&fixture.reviews).await;
    })
    .await;
}

#[tokio::test]
async fn keeps_reviews_unpublished_by_default_and_allows_an_explicit_manual_post() {
    on_local_set(async {
        let (_root, fixture) = service_at(NOW, vec![pull(json!({}))]).await;
        let repository = connect(&fixture.reviews, json!({})).await;
        fixture.reviews.start().unwrap();
        let run = start_review(&fixture, &repository.id, FIRST, "chat-1").await;
        finish_review(&fixture, &repository.id, FIRST, "chat-1", &review(HEAD)).await;
        assert_eq!(fixture.latest_run().unwrap().post.status, Post::None);
        assert!(fixture.github.bodies().is_empty());
        fixture.reviews.post_run(&run.id).await.unwrap();
        assert_eq!(fixture.latest_run().unwrap().post.status, Post::Posted);
        assert_eq!(fixture.github.bodies().len(), 1);
        shutdown(&fixture.reviews).await;
    })
    .await;
}

#[tokio::test]
async fn does_not_automatically_post_when_the_repository_checkbox_is_cleared_during_a_review() {
    on_local_set(async {
        let (_root, fixture) = service_at(NOW, vec![pull(json!({}))]).await;
        let repository = connect(&fixture.reviews, json!({"autoPost": true})).await;
        fixture.reviews.start().unwrap();
        start_review(&fixture, &repository.id, FIRST, "chat-1").await;
        fixture
            .reviews
            .update(
                &repository.id,
                &update(
                    &repository,
                    saved_target(&repository),
                    json!({"autoPost": false}),
                ),
            )
            .await
            .unwrap();
        finish_review(&fixture, &repository.id, FIRST, "chat-1", &review(HEAD)).await;
        assert_eq!(fixture.latest_run().unwrap().post.status, Post::None);
        assert!(fixture.github.bodies().is_empty());
        shutdown(&fixture.reviews).await;
    })
    .await;
}

#[tokio::test]
async fn fails_a_review_whose_response_names_no_commit() {
    on_local_set(async {
        let (_root, fixture) = service_at(NOW, vec![pull(json!({}))]).await;
        let repository = connect(&fixture.reviews, json!({})).await;
        fixture.reviews.start().unwrap();
        let run = start_review(&fixture, &repository.id, FIRST, "chat-1").await;
        fixture.commands.finish_turn("chat-1", "Looks fine.").await;
        until(|| run_state(&fixture) == Some(State::Failed)).await;
        let result = fixture.reviews.run_detail(&run.id).unwrap();
        assert_eq!(
            result.run.message.as_deref(),
            Some("The review does not name the commit it reviewed.")
        );
        assert_eq!(result.review.as_deref(), Some("Looks fine."));
        shutdown(&fixture.reviews).await;
    })
    .await;
}

#[tokio::test]
async fn marks_reviews_that_were_running_when_the_controller_stopped_as_interrupted() {
    on_local_set(async {
        let (root, first) = service_at(NOW, vec![pull(json!({}))]).await;
        let repository = connect(&first.reviews, json!({})).await;
        first.reviews.start().unwrap();
        start_review(&first, &repository.id, FIRST, "chat-1").await;
        assert_eq!(run_state(&first), Some(State::Reviewing));
        shutdown(&first.reviews).await;
        let restarted = service(root.path(), NOW, vec![pull(json!({}))]);
        restarted.reviews.start().unwrap();
        assert_eq!(run_state(&restarted), Some(State::Interrupted));
        shutdown(&restarted.reviews).await;
    })
    .await;
}

#[tokio::test]
async fn reopens_saved_repositories_and_review_text_without_schema_version_metadata() {
    on_local_set(async {
        let (root, first) = service_at(NOW, vec![pull(json!({}))]).await;
        let repository = connect(&first.reviews, json!({})).await;
        first.reviews.start().unwrap();
        let run = start_review(&first, &repository.id, FIRST, "chat-1").await;
        let text = format!("No findings.\n\n{}", review(HEAD));
        finish_review(&first, &repository.id, FIRST, "chat-1", &text).await;
        let revision = first.reviews.snapshot().unwrap().revision;
        shutdown(&first.reviews).await;
        let user_version: u32 = database(root.path())
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(user_version, 0);
        let reopened = service(root.path(), NOW, vec![pull(json!({}))]);
        let snapshot = reopened.reviews.snapshot().unwrap();
        assert_eq!(snapshot.revision, revision);
        assert_eq!(snapshot.repositories.len(), 1);
        assert_eq!(snapshot.repositories[0].id, repository.id);
        let detail = reopened.reviews.run_detail(&run.id).unwrap();
        assert_eq!(detail.run.id, run.id);
        assert_eq!(detail.run.state, State::Completed);
        assert_eq!(detail.review.as_deref(), Some(text.as_str()));
        shutdown(&reopened.reviews).await;
    })
    .await;
}

#[tokio::test]
async fn runs_one_review_per_repository_within_the_workspace_concurrency_limit() {
    on_local_set(async {
        let (_root, fixture) =
            service_at(NOW, vec![pull(json!({})), pull(json!({"number": 8}))]).await;
        let local = connect(&fixture.reviews, json!({})).await;
        let remote = fixture
            .reviews
            .connect(&json!({
                "target": target(Some(REMOTE), "/work/app"), "settings": default_settings(),
            }))
            .await
            .unwrap();
        fixture.reviews.start().unwrap();
        let first = fixture.reviews.review(&local.id, FIRST).unwrap();
        let queued = fixture.reviews.review(&local.id, SECOND).unwrap();
        fixture.reviews.review(&remote.id, FIRST).unwrap();
        until(|| fixture.commands.started("chat-2")).await;
        assert_eq!(fixture.commands.starts.borrow().len(), 2);
        let second = fixture
            .reviews
            .runs(&local.id, SECOND, None)
            .unwrap()
            .runs
            .remove(0);
        assert_eq!(second.id, queued.id);
        assert_eq!(second.state, State::Queued);
        assert!(second.chat_id.is_none());
        fixture.commands.finish_turn("chat-1", &review(HEAD)).await;
        until(|| fixture.commands.started("chat-3")).await;
        let current = fixture.reviews.run_detail(&first.id).unwrap().run;
        assert_eq!(current.state, State::Completed);
        let second = fixture.reviews.run_detail(&queued.id).unwrap().run;
        assert_eq!(second.state, State::Reviewing);
        assert_eq!(second.chat_id.as_deref(), Some("chat-3"));
        assert_eq!(fixture.commands.starts.borrow()[2].chat_id, "chat-3");
        shutdown(&fixture.reviews).await;
    })
    .await;
}

#[tokio::test]
async fn posts_a_review_of_the_live_head_even_when_the_scanner_cached_the_preceding_head() {
    on_local_set(async {
        let (_root, fixture) = service_at(NOW, vec![pull(json!({}))]).await;
        let repository = connect(&fixture.reviews, json!({"autoPost": true})).await;
        fixture.reviews.start().unwrap();
        start_review(&fixture, &repository.id, FIRST, "chat-1").await;
        *fixture.github.pulls.borrow_mut() = vec![pull(json!({"headRefOid": NEXT_HEAD}))];
        fixture
            .commands
            .finish_turn("chat-1", &review(NEXT_HEAD))
            .await;
        until(|| {
            fixture
                .latest_run()
                .is_some_and(|run| run.post.status == Post::Posted)
        })
        .await;
        let latest = fixture.latest_run().unwrap();
        assert_eq!(latest.state, State::Completed);
        assert_eq!(latest.reviewed_sha.as_deref(), Some(NEXT_HEAD));
        assert_eq!(fixture.github.bodies().len(), 1);
        shutdown(&fixture.reviews).await;
    })
    .await;
}

#[tokio::test]
async fn continues_scanning_other_pull_requests_when_a_push_arrives_during_a_review() {
    on_local_set(async {
        let (_root, fixture) = service_at(NOW, vec![pull(json!({}))]).await;
        let repository = connect(&fixture.reviews, json!({"autoReview": true})).await;
        fixture.reviews.start().unwrap();
        until(|| fixture.commands.started("chat-1")).await;
        *fixture.github.pulls.borrow_mut() = vec![
            pull(json!({"headRefOid": NEXT_HEAD})),
            pull(json!({"number": 8})),
        ];
        fixture.reviews.scan(Some(&repository.id)).unwrap();
        let runs = |number| {
            fixture
                .reviews
                .runs(&repository.id, number, None)
                .unwrap()
                .runs
        };
        until(|| runs(SECOND).len() == 1).await;
        let first = runs(FIRST);
        assert_eq!(first.len(), 1);
        assert_eq!(
            (first[0].state, first[0].head_sha.as_str()),
            (State::Reviewing, HEAD)
        );
        assert_eq!(runs(SECOND)[0].state, State::Queued);
        assert_eq!(fixture.commands.starts.borrow().len(), 1);
        fixture.commands.finish_turn("chat-1", &review(HEAD)).await;
        until(|| fixture.commands.started("chat-2")).await;
        fixture.reviews.scan(Some(&repository.id)).unwrap();
        until(|| runs(FIRST).len() == 2).await;
        let first = runs(FIRST);
        assert_eq!(
            (first[0].state, first[0].head_sha.as_str()),
            (State::Queued, NEXT_HEAD)
        );
        assert_eq!(
            (first[1].state, first[1].reviewed_sha.as_deref()),
            (State::Outdated, Some(HEAD))
        );
        shutdown(&fixture.reviews).await;
    })
    .await;
}

#[tokio::test]
async fn allows_disabling_reviews_and_automatic_posting_while_the_preserved_executor_is_offline() {
    on_local_set(async {
        let (_root, fixture) = service_at(NOW, vec![pull(json!({}))]).await;
        let repository = connect(
            &fixture.reviews,
            json!({"autoReview": true, "autoPost": true}),
        )
        .await;
        fixture
            .host
            .ready_error
            .replace(Some("Executor offline".into()));
        let updated = fixture
            .reviews
            .update(
                &repository.id,
                &update(
                    &repository,
                    saved_target(&repository),
                    json!({
                        "autoReview": false, "autoPost": false,
                    }),
                ),
            )
            .await
            .unwrap();
        assert!(!updated.input.settings.auto_review);
        assert!(!updated.input.settings.auto_post);
        let mut destination = saved_target(&repository);
        destination["projectPath"] = json!("/work/other");
        assert_error(
            fixture
                .reviews
                .update(&repository.id, &update(&updated, destination, json!({})))
                .await,
            "Executor offline",
        );
        shutdown(&fixture.reviews).await;
    })
    .await;
}

#[tokio::test]
async fn preserves_a_validated_literal_prompt_when_changing_settings_after_a_cold_offline_restart()
{
    on_local_set(async {
        let (root, first) = service_at(NOW, vec![pull(json!({}))]).await;
        first.host.literal.set(true);
        let mut destination = target(Some(REMOTE), "/work/app");
        destination["agentId"] = json!("shell");
        let mut settings = default_settings();
        settings["prompt"] = json!("/review");
        settings["autoReview"] = json!(true);
        settings["autoPost"] = json!(true);
        let repository = first
            .reviews
            .connect(&json!({"target": destination, "settings": settings}))
            .await
            .unwrap();
        shutdown(&first.reviews).await;
        let restarted = service(root.path(), NOW, vec![pull(json!({}))]);
        restarted
            .host
            .ready_error
            .replace(Some("Executor offline".into()));
        restarted
            .host
            .policy_error
            .replace(Some("Unknown offline integration".into()));
        let updated = restarted
            .reviews
            .update(
                &repository.id,
                &update(
                    &repository,
                    saved_target(&repository),
                    json!({
                        "autoReview": false, "autoPost": false,
                    }),
                ),
            )
            .await
            .unwrap();
        assert_eq!(updated.input.settings.prompt, "/review");
        assert!(!updated.input.settings.auto_review);
        assert!(!updated.input.settings.auto_post);
        assert_eq!(restarted.host.policy_calls.get(), 0);
        assert_error(
            restarted
                .reviews
                .update(
                    &repository.id,
                    &update(
                        &updated,
                        saved_target(&repository),
                        json!({
                            "prompt": "/other-review",
                        }),
                    ),
                )
                .await,
            "Unknown offline integration",
        );
        shutdown(&restarted.reviews).await;
    })
    .await;
}

#[tokio::test]
async fn rejects_slash_commands_when_updating_a_preserved_conversation_target() {
    on_local_set(async {
        let (_root, fixture) = service_at(NOW, vec![pull(json!({}))]).await;
        let repository = connect(&fixture.reviews, json!({})).await;
        assert_error(
            fixture
                .reviews
                .update(
                    &repository.id,
                    &update(
                        &repository,
                        saved_target(&repository),
                        json!({
                            "prompt": "/compact",
                        }),
                    ),
                )
                .await,
            "cannot start with a slash command",
        );
        assert_eq!(
            fixture.reviews.snapshot().unwrap().repositories[0]
                .input
                .settings
                .prompt,
            repository.input.settings.prompt
        );
        shutdown(&fixture.reviews).await;
    })
    .await;
}

#[tokio::test]
async fn refuses_to_move_a_connection_onto_an_executor_that_already_owns_this_repository() {
    on_local_set(async {
        let (_root, fixture) = service_at(NOW, vec![pull(json!({}))]).await;
        let local = connect(&fixture.reviews, json!({})).await;
        let remote = fixture
            .reviews
            .connect(&json!({
                "target": target(Some(REMOTE), "/work/app"), "settings": default_settings(),
            }))
            .await
            .unwrap();
        assert_error(
            fixture
                .reviews
                .update(
                    &remote.id,
                    &update(&remote, saved_target(&local), json!({})),
                )
                .await,
            "already connected",
        );
        assert_eq!(fixture.reviews.snapshot().unwrap().repositories.len(), 2);
        shutdown(&fixture.reviews).await;
    })
    .await;
}

#[tokio::test]
async fn refuses_to_move_a_connection_to_a_checkout_with_the_same_repository_name_on_another_host()
{
    on_local_set(async {
        let (_root, fixture) = service_at(NOW, vec![pull(json!({}))]).await;
        let repository = connect(&fixture.reviews, json!({})).await;
        fixture.gh.list.always(resolve(list_result(
            fixture.github.pulls.borrow().clone(),
            &repository.name_with_owner,
            "https://git.example.invalid/acme/app",
        )));
        let mut destination = saved_target(&repository);
        destination["projectPath"] = json!("/work/other");
        assert_error(
            fixture
                .reviews
                .update(&repository.id, &update(&repository, destination, json!({})))
                .await,
            "not a checkout",
        );
        assert_eq!(
            fixture.reviews.snapshot().unwrap().repositories[0]
                .input
                .target,
            repository.input.target
        );
        shutdown(&fixture.reviews).await;
    })
    .await;
}

#[tokio::test]
async fn serializes_concurrent_connects_at_the_repository_limit() {
    on_local_set(async {
        let (root, fixture) = service_at(NOW, vec![pull(json!({}))]).await;
        let store = PullRequestReviewStore::open(root.path()).unwrap();
        for index in 0..PULL_REQUEST_REVIEW_MAX_REPOSITORIES - 1 {
            let name = format!("acme/seed-{index}");
            let seeded = stored_repository(
                &format!("seed-{index}"),
                &name,
                &format!("https://github.com/{name}"),
                "/work/app",
                &json!({}),
            );
            store.insert_repository(&seeded, &scan(None), &[]).unwrap();
        }
        let local = json!({"target": target(None, "/work/app"), "settings": default_settings()});
        let remote =
            json!({"target": target(Some(REMOTE), "/work/app"), "settings": default_settings()});
        let (local, remote) = tokio::join!(
            fixture.reviews.connect(&local),
            fixture.reviews.connect(&remote)
        );
        match (local, remote) {
            (Ok(_), Err(failure)) | (Err(failure), Ok(_)) => {
                assert!(failure.to_string().contains("At most 50"));
            }
            other => panic!("expected one success and one failure, got {other:?}"),
        }
        assert_eq!(fixture.reviews.snapshot().unwrap().repositories.len(), 50);
        shutdown(&fixture.reviews).await;
    })
    .await;
}
