use std::{
    cell::{Cell, RefCell},
    collections::{HashSet, VecDeque},
    process::Command,
    time::Duration,
};

use garcon_base::reference_retention::ReferenceLease;
use garcon_contract::{
    agents::AgentExecutionPolicy,
    chat_stop::ChatStopOutcome,
    chat_types::ToolUseChatMessage,
    gh::*,
    git_error::{GitServiceError, GitServiceErrorCode},
    git_execution::{ExecutionGhResult, GitExecutorScope},
    pull_request_reviews::{
        DEFAULT_PULL_REQUEST_REVIEW_SETTINGS, PullRequestReviewPostStatus,
        PullRequestReviewRunState,
    },
    scheduled_prompts::NewChatScheduledPromptTarget,
};
use garcon_execution::command_ledger::{CommandLedger, CommandLedgerOptions, LedgerAcceptInput};
use garcon_http::{
    http_request::request_url,
    http_route_types::{HttpRouteContext, ServerPrincipal},
    listener::Listener,
    routes::pull_request_reviews_worker::{
        PullRequestReviewRoutes as WorkerRoutes, ReviewRequest, create_pull_request_review_routes,
    },
};
use garcon_interface::{
    git::ExecutionGhService, producer::AgentFinalResponse, resources::ExecutorCallOptions,
};
use garcon_js::{clock::ManualClock, json::Opaque};
use garcon_ledger::contracts::{
    LedgerPermissionLifecycle, LedgerPermissionTool, LedgerRow, LedgerRowData, transcript_view_id,
};
use garcon_stores::pull_request_reviews::{
    database::NormalPayload,
    store::{ReviewStoreTestOptions, use_store_options_for_next_open},
};
use serde::Deserialize;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    sync::Notify,
    task::{LocalSet, spawn_local},
};
use tokio_util::sync::CancellationToken;

use super::{PullRequestReviewsRuntime as WorkerReviews, *};
use crate::pull_request_reviews::commands::ScheduledReviewStart;

const REPOSITORY: &str = "repository-1";
const AT: &str = "2026-01-01T00:00:00.000Z";

fn seed(root: &Path) {
    let output = Command::new("bun")
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../garcon-stores/tests/pull_request_reviews_oracle.ts"
        ))
        .arg("seed")
        .arg(root)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

struct Commands {
    ledger: Rc<CommandLedger>,
    wait_for_launch: Notify,
    start: RefCell<Option<ScheduledReviewStart>>,
    stops: RefCell<Vec<String>>,
    stopped: Notify,
}

#[async_trait(?Send)]
impl ReviewCommands for Commands {
    fn allocate_chat_id(&self) -> ExecutorResult<String> {
        Ok("chat-1".to_owned())
    }

    async fn submit_start(&self, input: ScheduledReviewStart) -> ExecutorResult<Option<String>> {
        self.ledger
            .accept(&LedgerAcceptInput {
                command_type: "chat-start".to_owned(),
                chat_id: input.chat_id.clone(),
                client_request_id: input.client_request_id.clone(),
                payload: Opaque::from(serde_json::json!({})),
                turn_id: Some("turn-1".to_owned()),
                entry_id: None,
            })
            .await?;
        self.start.replace(Some(input));
        self.wait_for_launch.notify_one();
        Ok(Some("turn-1".to_owned()))
    }

    async fn submit_stop(&self, _: &str, request: &str) -> ExecutorResult<ChatStopOutcome> {
        let mut requests = self.stops.borrow_mut();
        requests.push(request.to_owned());
        self.stopped.notify_one();
        Ok(if requests.len() == 1 {
            ChatStopOutcome::Failed
        } else {
            ChatStopOutcome::InterruptRequested
        })
    }

    async fn set_chat_name(&self, _: &str, _: &str) -> ExecutorResult<()> {
        Ok(())
    }
}

struct Host;

impl ReviewRepositoryHost for Host {
    fn validate_target(&self, _: &NewChatScheduledPromptTarget) -> ExecutorResult<()> {
        Ok(())
    }
    fn execution_policy(
        &self,
        _: &NewChatScheduledPromptTarget,
    ) -> ExecutorResult<AgentExecutionPolicy> {
        Ok(AgentExecutionPolicy::Conversation)
    }
    fn has_chat(&self, _: &str) -> bool {
        true
    }
    fn retain_provider_references(
        &self,
        _: &[String],
        _: &[String],
    ) -> ExecutorResult<Option<ReferenceLease>> {
        Ok(None)
    }
}

#[async_trait(?Send)]
impl ArchiveReviewChat for Host {
    async fn archive_chat(&self, _: &str) -> ExecutorResult<()> {
        Ok(())
    }
}

struct Gh {
    pulls: Vec<PullRequestSummary>,
    actor: GhActorIdentity,
    comments: RefCell<Vec<PullRequestMarkedComment>>,
    deliveries: RefCell<VecDeque<GitServiceErrorCode>>,
    create_attempts: Cell<usize>,
    stale_read: RefCell<Option<(String, tokio::sync::oneshot::Receiver<()>)>>,
    read_started: Notify,
    read_repeated: Notify,
    read_count: Cell<usize>,
    create_gate: RefCell<Option<tokio::sync::oneshot::Receiver<()>>>,
    create_started: Notify,
}

struct Executors(Rc<Gh>);

#[async_trait(?Send)]
impl GhServiceSource for Executors {
    async fn gh(&self, id: &str) -> ExecutorResult<Rc<dyn ExecutionGhService>> {
        assert_eq!(id, "local");
        Ok(self.0.clone())
    }
}

fn scoped<R>(result: R) -> ExecutorResult<ExecutionGhResult<R>> {
    Ok(ExecutionGhResult {
        result,
        scope: GitExecutorScope {
            executor_id: "local".to_owned(),
            instance_id: "fixture".to_owned(),
        },
    })
}

fn identity() -> GhRepositoryIdentity {
    garcon_contract::gh_identity::gh_repository_identity(
        "example/app",
        "https://github.com/example/app",
    )
    .unwrap()
}

#[async_trait(?Send)]
impl ExecutionGhService for Gh {
    async fn get_status(
        &self,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<ExecutionGhResult<GhStatusResponse>> {
        panic!("not used by reviews")
    }
    async fn get_pull_request(
        &self,
        _: GetPullRequestRequest,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<ExecutionGhResult<PullRequestDetail>> {
        panic!("not used by reviews")
    }
    async fn list_pull_requests(
        &self,
        _: ListPullRequestsRequest,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<ExecutionGhResult<PullRequestListResult>> {
        let count = self.read_count.get() + 1;
        self.read_count.set(count);
        let mut pulls = self.pulls.clone();
        let stale = self.stale_read.take();
        if let Some((head, release)) = stale {
            self.read_started.notify_one();
            release.await?;
            pulls[0].head_ref_oid = head;
        } else if count == 2 {
            self.read_repeated.notify_one();
        }
        scoped(PullRequestListResult {
            pulls,
            repo: Some(PullRequestRepository {
                name_with_owner: "example/app".to_owned(),
                url: "https://github.com/example/app".to_owned(),
            }),
            viewer_login: Some(self.actor.login.clone()),
        })
    }
    async fn get_pull_request_review_target(
        &self,
        input: GetPullRequestReviewTargetRequest,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<ExecutionGhResult<PullRequestReviewTarget>> {
        assert_eq!(input.repository, identity());
        scoped(PullRequestReviewTarget {
            repository: identity(),
            viewer: self.actor.clone(),
            number: Number(input.number as f64),
            state: PullRequestState::Open,
            head_ref_oid: self.pulls[0].head_ref_oid.clone(),
            marked_comments: self.comments.borrow().clone(),
        })
    }
    async fn create_pull_request_comment(
        &self,
        input: CreatePullRequestCommentRequest,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<ExecutionGhResult<PullRequestCommentRef>> {
        assert_eq!(input.expected.head_ref_oid, self.pulls[0].head_ref_oid);
        assert_eq!(input.actor, self.actor);
        self.create_attempts.set(self.create_attempts.get() + 1);
        let gate = self.create_gate.take();
        if let Some(gate) = gate {
            self.create_started.notify_one();
            gate.await?;
        }
        let comment = PullRequestCommentRef {
            id: "test-comment".to_owned(),
            url: "https://github.com/example/app/issues/7#issuecomment-1".to_owned(),
        };
        let marker = input.body.lines().last().unwrap().to_owned();
        self.comments.borrow_mut().push(PullRequestMarkedComment {
            comment: comment.clone(),
            marker,
            is_minimized: false,
            author: Some(input.actor),
        });
        if let Some(error) = self.deliveries.borrow_mut().pop_front() {
            return Err(GitServiceError::new(error, "Test reply lost.").into());
        }
        scoped(comment)
    }
    async fn minimize_pull_request_comment(
        &self,
        _: MinimizePullRequestCommentRequest,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<ExecutionGhResult<PullRequestCommentMinimized>> {
        scoped(PullRequestCommentMinimized { minimized: true })
    }
}

fn fixture_deps(root: &Path, populated: bool) -> (PullRequestReviewsDeps, Rc<Commands>, Rc<Gh>) {
    if populated {
        seed(root);
    }
    let pulls = PullRequestReviewStore::open(root)
        .unwrap()
        .pulls(REPOSITORY)
        .unwrap();
    let clock = Rc::new(ManualClock::new(1_767_225_600_000));
    let ledger =
        Rc::new(CommandLedger::new(CommandLedgerOptions::default(), clock.clone()).unwrap());
    let commands = Rc::new(Commands {
        ledger: ledger.clone(),
        wait_for_launch: Notify::new(),
        start: RefCell::default(),
        stops: RefCell::default(),
        stopped: Notify::new(),
    });
    let gh = Rc::new(Gh {
        pulls,
        actor: GhActorIdentity {
            id: "user-1".to_owned(),
            login: "viewer".to_owned(),
        },
        comments: RefCell::default(),
        deliveries: RefCell::default(),
        create_attempts: Cell::new(0),
        stale_read: RefCell::default(),
        read_started: Notify::new(),
        read_repeated: Notify::new(),
        read_count: Cell::new(0),
        create_gate: RefCell::default(),
        create_started: Notify::new(),
    });
    let deps = PullRequestReviewsDeps {
        executors: Rc::new(Executors(gh.clone())),
        host: Rc::new(Host),
        commands: commands.clone(),
        turns: ledger,
        archive: Rc::new(Host),
        retain_executor_references: None,
        on_invalidated: Rc::new(|_| Ok(())),
        clock,
    };
    (deps, commands, gh)
}

async fn worker_fixture(root: &Path, populated: bool) -> (WorkerReviews, Rc<Commands>, Rc<Gh>) {
    let (deps, commands, gh) = fixture_deps(root, populated);
    let prepared = prepare_reviews(root, deps.clock.now_ms()).await;
    (WorkerReviews::bind(prepared, deps), commands, gh)
}

fn complete_review(store: &PullRequestReviewStore) {
    store
        .update_run(
            "run-1",
            |mut run| {
                run.state = PullRequestReviewRunState::Completed;
                run.payload.reviewed_sha = Some(run.head_sha.clone());
                Some(run)
            },
            Some(Some("Synthetic review.")),
        )
        .unwrap();
}

async fn worker_with_completed_review(root: &Path) -> (WorkerReviews, Rc<Gh>) {
    let (deps, _, gh) = fixture_deps(root, true);
    complete_review(&PullRequestReviewStore::open(root).unwrap());
    let prepared = prepare_reviews(root, deps.clock.now_ms()).await;
    (WorkerReviews::bind(prepared, deps), gh)
}

#[tokio::test]
async fn shutdown_drains_a_detached_post_before_closing_review_storage() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let (commit_entered, committed) = tokio::sync::oneshot::channel();
            let (commit_release, held) = std::sync::mpsc::sync_channel(1);
            let commit_entered = Cell::new(Some(commit_entered));
            let _hook = use_store_options_for_next_open(ReviewStoreTestOptions {
                before_commit: Some(Box::new(move |tx| {
                    let status: String = tx.query_row(
                        "SELECT json_extract(payload_json, '$.post.status') FROM review_runs WHERE id = 'run-1'",
                        [], |row| row.get(0),
                    )?;
                    if status == "posted" && let Some(entered) = commit_entered.take() {
                        entered.send(()).unwrap();
                        held.recv_timeout(Duration::from_secs(5))?;
                    }
                    Ok(())
                })),
                ..Default::default()
            });
            let (reviews, gh) = worker_with_completed_review(root.path()).await;
            let reviews = Rc::new(reviews);
            let (release, gate) = tokio::sync::oneshot::channel();
            gh.create_gate.replace(Some(gate));
            let operation = spawn_local({
                let reviews = reviews.clone();
                async move { reviews.post_run(&ReviewRequest::testing(), "run-1").await }
            });
            tokio::time::timeout(Duration::from_secs(5), gh.create_started.notified())
                .await
                .unwrap();
            operation.abort();
            assert!(operation.await.unwrap_err().is_cancelled());
            assert!(
                reviews
                    .abandon_post(&ReviewRequest::testing(), "run-1")
                    .await
                    .unwrap_err()
                    .to_string()
                    .contains("still being posted")
            );
            release.send(()).unwrap();
            tokio::time::timeout(Duration::from_secs(5), committed)
                .await
                .unwrap()
                .unwrap();
            let stopped = reviews.stop_observer_for_test();
            let close = spawn_local({
                let reviews = reviews.clone();
                async move { reviews.close().await }
            });
            tokio::time::timeout(Duration::from_secs(5), stopped.cancelled()).await.unwrap();
            assert!(reviews.check_database().is_ok());
            assert!(!close.is_finished());
            commit_release.send(()).unwrap();
            tokio::time::timeout(Duration::from_secs(5), close).await.unwrap().unwrap();
            let reopened = PullRequestReviewStore::open(root.path()).unwrap();
            assert_eq!(
                reopened
                    .get_run("run-1")
                    .unwrap()
                    .unwrap()
                    .run
                    .payload
                    .post
                    .status,
                PullRequestReviewPostStatus::Posted
            );
            assert_eq!(gh.create_attempts.get(), 1);
        })
        .await;
}

#[tokio::test]
async fn forced_shutdown_keeps_an_unconfirmed_post_recoverable() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let (reviews, gh) = worker_with_completed_review(root.path()).await;
            let reviews = Rc::new(reviews);
            let (release, gate) = tokio::sync::oneshot::channel();
            gh.create_gate.replace(Some(gate));
            let operation = spawn_local({
                let reviews = reviews.clone();
                async move { reviews.post_run(&ReviewRequest::testing(), "run-1").await }
            });
            tokio::time::timeout(Duration::from_secs(5), gh.create_started.notified())
                .await
                .unwrap();
            reviews.close().await;
            assert!(release.send(()).is_err());
            assert!(operation.await.unwrap().is_err());
            let stored = PullRequestReviewStore::open(root.path())
                .unwrap()
                .get_run("run-1")
                .unwrap()
                .unwrap()
                .run
                .payload
                .post;
            assert_eq!(stored.status, PullRequestReviewPostStatus::Unknown);
            assert_eq!(stored.actor.as_ref(), Some(&gh.actor));
        })
        .await;
}

#[tokio::test]
async fn shutdown_drains_a_parked_scan_without_publishing_its_stale_result() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let (reviews, _, gh) = worker_fixture(root.path(), true).await;
            let (release, wait) = tokio::sync::oneshot::channel();
            gh.stale_read.replace(Some(("b".repeat(40), wait)));
            reviews.start().unwrap();
            tokio::time::timeout(Duration::from_secs(5), gh.read_started.notified())
                .await
                .unwrap();
            reviews.stop();
            assert!(reviews.check_database().is_ok());
            release.send(()).unwrap();
            tokio::time::timeout(Duration::from_secs(5), reviews.close())
                .await
                .unwrap();
            let store = PullRequestReviewStore::open(root.path()).unwrap();
            assert_eq!(gh.read_count.get(), 1);
            assert_eq!(
                store.pulls(REPOSITORY).unwrap()[0].head_ref_oid,
                gh.pulls[0].head_ref_oid
            );
            assert!(reviews.check_database().is_err());
        })
        .await;
}

#[tokio::test]
async fn scan_started_before_a_review_write_cannot_invalidate_the_review() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let (reviews, _, gh) = worker_fixture(root.path(), true).await;
            let (release, wait) = tokio::sync::oneshot::channel();
            gh.stale_read.replace(Some(("b".repeat(40), wait)));
            reviews.start().unwrap();
            tokio::time::timeout(Duration::from_secs(5), gh.read_started.notified())
                .await
                .unwrap();
            reviews
                .storage_for_test()
                .db()
                .reserve_settlement(NormalPayload::Small)
                .await
                .unwrap()
                .write(|store| {
                    complete_review(store);
                    Ok(())
                })
                .unwrap()
                .await
                .unwrap();
            release.send(()).unwrap();
            tokio::time::timeout(Duration::from_secs(5), gh.read_repeated.notified())
                .await
                .unwrap();
            let caller = ReviewRequest::testing();
            assert_eq!(
                reviews
                    .run_detail(&caller, "run-1")
                    .await
                    .unwrap()
                    .run
                    .state,
                PullRequestReviewRunState::Completed
            );
            assert_eq!(
                reviews.snapshot(&caller).await.unwrap().inbox[0]
                    .pull
                    .head_ref_oid,
                gh.pulls[0].head_ref_oid
            );
            reviews.close().await;
        })
        .await;
}

#[tokio::test]
async fn retains_unknown_delivery_and_reconciles_the_same_comment_without_posting_twice() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let (reviews, gh) = worker_with_completed_review(root.path()).await;
            let caller = ReviewRequest::testing();
            gh.deliveries
                .borrow_mut()
                .push_back(GitServiceErrorCode::GIT_MUTATION_OUTCOME_UNKNOWN);
            let (initial, readback) = reviews.post_run(&caller, "run-1").await.unwrap();
            assert_eq!(initial.post.status, PullRequestReviewPostStatus::Unknown);
            assert_eq!(initial.post.actor.as_ref(), Some(&gh.actor));
            assert_eq!(readback.recent_runs[0].post, initial.post);
            assert_eq!(
                reviews
                    .recovery_runs(&caller, None)
                    .await
                    .unwrap()
                    .runs
                    .len(),
                1
            );
            assert!(reviews.remove(&caller, REPOSITORY).await.is_err());
            let (confirmed, readback) = reviews.post_run(&caller, "run-1").await.unwrap();
            assert_eq!(confirmed.post.status, PullRequestReviewPostStatus::Posted);
            assert!(confirmed.post.comment_url.is_some());
            assert_eq!(readback.recent_runs[0].post, confirmed.post);
            assert!(
                reviews
                    .recovery_runs(&caller, None)
                    .await
                    .unwrap()
                    .runs
                    .is_empty()
            );
            assert_eq!(gh.create_attempts.get(), 1);
            reviews.close().await;
        })
        .await;
}

async fn wait_for_permission_timer(reviews: &WorkerReviews, id: &str) {
    tokio::time::timeout(Duration::from_secs(5), async {
        while !reviews.permission_timer_armed_for_test(id) {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
}

async fn advance_to_permission_timeout(advance: Duration) {
    tokio::time::pause();
    tokio::time::advance(advance).await;
    tokio::time::resume();
}

#[tokio::test]
async fn retries_permission_timeout_with_fresh_stop_identity_and_never_posts() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let (reviews, commands, gh) = worker_fixture(root.path(), true).await;
            reviews.start().unwrap();
            let caller = ReviewRequest::testing();
            let (run, _) = reviews
                .review(&caller, REPOSITORY, Number(7.0))
                .await
                .unwrap();
            assert_eq!(run.state, PullRequestReviewRunState::Reviewing);
            commands.wait_for_launch.notified().await;
            let view = transcript_view_id("view-1").unwrap();
            reviews
                .handle_transcript_commit(&TranscriptCommitEvent::Permission {
                    chat_id: "chat-1".to_owned(),
                    run_id: Some("turn-1".to_owned()),
                    view_id: view.clone(),
                    row: Box::new(LedgerRow {
                        view_id: view,
                        ordinal: 1,
                        at: AT.to_owned(),
                        provider_meta: None,
                        data: LedgerRowData::PermissionRequested {
                            lifecycle: LedgerPermissionLifecycle::Requested {
                                permission_occurrence_id: "permission-1".to_owned(),
                                requested_tool: LedgerPermissionTool::ToolUse(Box::new(
                                    ToolUseChatMessage::Bash {
                                        timestamp: AT.to_owned(),
                                        tool_id: "tool-1".to_owned(),
                                        command: "true".to_owned(),
                                        description: None,
                                    },
                                )),
                                options: Vec::new(),
                                reason: None,
                            },
                        },
                    }),
                })
                .unwrap();
            wait_for_permission_timer(&reviews, &run.id).await;
            assert_eq!(
                reviews
                    .run_detail(&caller, &run.id)
                    .await
                    .unwrap()
                    .run
                    .state,
                PullRequestReviewRunState::NeedsInput,
            );
            advance_to_permission_timeout(Duration::from_secs(30 * 60)).await;
            tokio::time::timeout(Duration::from_secs(5), commands.stopped.notified())
                .await
                .unwrap();
            wait_for_permission_timer(&reviews, &run.id).await;
            assert!(
                reviews
                    .run_detail(&caller, &run.id)
                    .await
                    .unwrap()
                    .run
                    .message
                    .unwrap()
                    .contains("Retrying.")
            );
            advance_to_permission_timeout(Duration::from_secs(30)).await;
            tokio::time::timeout(Duration::from_secs(5), commands.stopped.notified())
                .await
                .unwrap();
            assert_ne!(commands.stops.borrow()[0], commands.stops.borrow()[1]);
            commands
                .ledger
                .set_turn_result(
                    "chat-1",
                    "turn-1",
                    Some(&AgentFinalResponse::Text {
                        text: format!(
                            "Synthetic review.\nReviewed commit: {}",
                            gh.pulls[0].head_ref_oid
                        ),
                    }),
                )
                .await
                .unwrap();
            commands
                .ledger
                .mark_public_terminal("chat-1", "turn-1", None)
                .await
                .unwrap();
            let settled = tokio::time::timeout(Duration::from_secs(5), async {
                loop {
                    let detail = reviews.run_detail(&caller, &run.id).await.unwrap();
                    if detail.run.state == PullRequestReviewRunState::Failed {
                        break detail;
                    }
                }
            })
            .await
            .unwrap();
            assert_eq!(
                settled.run.message.as_deref(),
                Some("A permission request timed out, so this review cannot be published.")
            );
            assert_eq!(gh.create_attempts.get(), 0);
            reviews.close().await;
        })
        .await;
}

#[derive(Deserialize)]
struct RecordedScenario {
    steps: Vec<RecordedStep>,
}

#[derive(Deserialize)]
struct RecordedStep {
    name: String,
    #[serde(flatten)]
    kind: RecordedStepKind,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum RecordedStepKind {
    Http {
        http: RecordedRequest,
    },
    WebSocket {
        #[serde(rename = "ws")]
        _ws: serde::de::IgnoredAny,
    },
    Restart {
        #[serde(rename = "restart")]
        _restart: bool,
    },
}

#[derive(Deserialize)]
struct RecordedRequest {
    method: String,
    path: String,
    json: Option<Value>,
}

#[derive(Deserialize)]
struct Golden {
    cases: Vec<GoldenCase>,
}

#[derive(Deserialize)]
struct GoldenCase {
    name: String,
    expected: Value,
}

#[derive(Deserialize)]
struct GoldenResponse {
    status: u16,
    body: GoldenBody,
}

#[derive(Deserialize)]
struct GoldenBody {
    value: Value,
}

fn recorded_http_exchanges(
    source: &str,
    raw: &str,
) -> Vec<(String, RecordedRequest, GoldenResponse)> {
    let scenario: RecordedScenario = garcon_js::json::from_str(source).unwrap();
    let golden: Golden = garcon_js::json::from_str(raw).unwrap();
    // Golden cases inherit the kind of their named step, except the reserved final snapshot.
    let mut non_http = HashSet::from(["disk-snapshot".to_owned()]);
    let requests = scenario
        .steps
        .into_iter()
        .filter_map(|step| match step.kind {
            RecordedStepKind::Http { http } => Some((step.name, http)),
            RecordedStepKind::WebSocket { .. } | RecordedStepKind::Restart { .. } => {
                non_http.insert(step.name);
                None
            }
        })
        .collect::<Vec<_>>();
    let cases = golden
        .cases
        .into_iter()
        .filter(|case| !non_http.contains(&case.name))
        .collect::<Vec<_>>();
    assert!(!requests.is_empty(), "expected recorded HTTP steps");
    assert_eq!(requests.len(), cases.len(), "HTTP steps and golden cases");
    requests
        .into_iter()
        .zip(cases)
        .map(|((name, request), case)| {
            assert_eq!(
                name, case.name,
                "HTTP steps and golden cases must match in order"
            );
            let expected = serde_json::from_value(case.expected)
                .unwrap_or_else(|error| panic!("invalid HTTP golden case {name}: {error}"));
            (name, request, expected)
        })
        .collect()
}

#[test]
fn pairs_http_exchanges_across_websocket_restart_and_final_disk_cases() {
    let exchanges = recorded_http_exchanges(
        r#"{"steps":[
            {"name":"write","http":{"method":"POST","path":"/fixture","json":{"value":1}}},
            {"name":"socket","ws":{"path":"/ws"}},
            {"name":"restart","restart":true},
            {"name":"read","http":{"method":"GET","path":"/fixture"}}
        ]}"#,
        r#"{"cases":[
            {"name":"write","expected":{"status":201,"body":{"kind":"json","value":{"saved":true}}}},
            {"name":"socket","expected":{"opened":true,"frames":[]}},
            {"name":"restart","expected":{"files":[]}},
            {"name":"read","expected":{"status":200,"body":{"kind":"json","value":{"value":1}}}},
            {"name":"disk-snapshot","expected":{"files":[]}}
        ]}"#,
    );
    let [(write, post, created), (read, get, found)] = exchanges.as_slice() else {
        panic!("expected two HTTP exchanges");
    };
    assert_eq!(
        (write.as_str(), post.method.as_str(), created.status),
        ("write", "POST", 201)
    );
    assert_eq!(
        (read.as_str(), get.method.as_str(), found.status),
        ("read", "GET", 200)
    );
    assert_eq!(found.body.value, serde_json::json!({"value": 1}));
}

#[test]
#[should_panic(expected = "invalid HTTP golden case read: missing field `status`")]
fn rejects_an_http_golden_case_without_a_status() {
    recorded_http_exchanges(
        r#"{"steps":[{"name":"read","http":{"method":"GET","path":"/fixture"}}]}"#,
        r#"{"cases":[{"name":"read","expected":{"body":{"kind":"json","value":{}}}}]}"#,
    );
}

#[tokio::test]
async fn original_review_scenario_matches_the_injected_native_http_handlers() {
    LocalSet::new().run_until(async {
        let source = include_str!("../../../../../parity/scenarios/pull-request-reviews.json");
        let raw = include_str!("../../../../../parity/golden/pull-request-reviews.json");
        let exchanges = recorded_http_exchanges(source, raw);
        let root = tempfile::tempdir().unwrap();
        let (reviews, _, gh) = worker_fixture(root.path(), false).await;
        let reviews = Rc::new(reviews);
        let routes = Rc::new(create_pull_request_review_routes(reviews.clone()));
        let listener = Listener::bind("0.0.0.0", 0, 64 * 1024, 5).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let shutdown = CancellationToken::new();
        let task = spawn_local(listener.serve(move |request, peer| {
            let routes = routes.clone();
            async move {
                let url = request_url(&request).unwrap();
                let route = routes[url.path()].iter().find(|(method, _)| *method == request.method()).unwrap().1;
                let context = HttpRouteContext::new(Some(ServerPrincipal::Local), peer);
                (route.handler)(request, url, context).await.unwrap().map(|body| {
                    let garcon_http::http_route_types::RouteBody::Buffered(body) = body else {
                        panic!("expected buffered review response");
                    };
                    garcon_http::file_response::buffered_body(body.unwrap_or_default())
                })
            }
        }, shutdown.clone()));
        for (name, RecordedRequest { method, path, json }, expected) in exchanges {
            let raw = json.map(|value| garcon_js::json::stringify(&value)).unwrap_or_default();
            let head = format!(
                "{method} {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
                raw.len()
            );
            let mut connection = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
            connection.write_all(head.as_bytes()).await.unwrap();
            connection.write_all(raw.as_bytes()).await.unwrap();
            let mut response = String::new();
            tokio::time::timeout(Duration::from_secs(5), connection.read_to_string(&mut response)).await.unwrap().unwrap();
            let (head, body) = response.split_once("\r\n\r\n").unwrap();
            let status = head.split_ascii_whitespace().nth(1).unwrap().parse::<u16>().unwrap();
            assert_eq!(status, expected.status, "{name}: {body}");
            assert_eq!(garcon_js::json::from_str::<Value>(body).unwrap(), expected.body.value, "{name}");
        }
        assert_eq!(gh.read_count.get(), 0);
        assert_eq!(gh.create_attempts.get(), 0);
        shutdown.cancel();
        task.await.unwrap();
        reviews.close().await;
    }).await;
}

#[tokio::test]
async fn review_runtime_keeps_every_provider_referenced_when_storage_is_closed() {
    LocalSet::new().run_until(async {
        let root = tempfile::tempdir().unwrap();
        let (reviews, _, _) = worker_fixture(root.path(), false).await;
        assert!(!reviews.references_api_provider("provider"));
        let settings = serde_json::to_value(DEFAULT_PULL_REQUEST_REVIEW_SETTINGS).unwrap();
        reviews
            .connect(&ReviewRequest::testing(), &serde_json::json!({
                "target": {
                    "type": "new-chat", "agentId": "claude", "projectPath": "/work/app", "model": "model",
                    "apiProviderId": "provider", "modelEndpointId": null, "modelProtocol": null,
                    "permissionMode": "plan", "thinkingMode": "none", "agentSettingsById": {}, "tags": [],
                    "preambleChoice": {"mode": "defaults"},
                },
                "settings": settings,
            }))
            .await
            .unwrap();
        assert!(reviews.references_api_provider("provider"));
        assert!(!reviews.references_api_provider("other"));
        reviews.close().await;
        assert!(reviews.references_api_provider("provider"));
        assert!(reviews.references_api_provider("other"));
    }).await;
}
