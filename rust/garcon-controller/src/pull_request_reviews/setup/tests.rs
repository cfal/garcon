use std::{cell::RefCell, collections::VecDeque, process::Command, time::Duration};

use garcon_chats::store::ReferenceLease;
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
use garcon_execution::command_ledger::{CommandLedgerOptions, LedgerAcceptInput};
use garcon_http::{
    http_request::request_url,
    http_route_types::{HttpRouteContext, Route, ServerPrincipal},
    listener::Listener,
    routes::pull_request_reviews::create_pull_request_review_routes,
};
use garcon_interface::{
    git::ExecutionGhService, producer::AgentFinalResponse, resources::ExecutorCallOptions,
};
use garcon_js::{clock::ManualClock, json::Opaque};
use garcon_ledger::contracts::{
    LedgerPermissionLifecycle, LedgerPermissionTool, LedgerRow, LedgerRowData, transcript_view_id,
};
use serde::Deserialize;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    sync::Notify,
    task::LocalSet,
};
use tokio_util::sync::CancellationToken;

use super::*;
use crate::pull_request_reviews::runner::ScheduledReviewStart;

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

fn fixture(root: &Path, populated: bool) -> (PullRequestReviewsRuntime, Rc<Commands>, Rc<Gh>) {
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
    let reviews = PullRequestReviewsRuntime::initialize(
        root,
        PullRequestReviewsDeps {
            executors: Rc::new(Executors(gh.clone())),
            host: Rc::new(Host),
            commands: commands.clone(),
            turns: ledger,
            archive: Rc::new(Host),
            retain_executor_references: None,
            on_invalidated: Rc::new(|_| Ok(())),
            clock,
        },
    );
    (reviews, commands, gh)
}

#[tokio::test]
async fn dropping_the_post_reply_keeps_the_repository_fenced_until_delivery_settles() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let (reviews, _, gh) = fixture(root.path(), true);
            let reviews = Rc::new(reviews);
            reviews
                .service()
                .unwrap()
                .store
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
            let (release, gate) = tokio::sync::oneshot::channel();
            gh.create_gate.replace(Some(gate));
            let operation = spawn_local({
                let reviews = reviews.clone();
                async move { reviews.post_run("run-1").await }
            });
            tokio::time::timeout(Duration::from_secs(5), gh.create_started.notified())
                .await
                .unwrap();
            operation.abort();
            assert!(operation.await.unwrap_err().is_cancelled());
            assert!(
                reviews
                    .service()
                    .unwrap()
                    .poster
                    .is_posting_repository(REPOSITORY)
            );
            assert!(
                reviews
                    .abandon_post("run-1")
                    .unwrap_err()
                    .to_string()
                    .contains("still being posted")
            );
            release.send(()).unwrap();
            tokio::time::timeout(Duration::from_secs(5), async {
                while reviews
                    .service()
                    .unwrap()
                    .poster
                    .is_posting_repository(REPOSITORY)
                {
                    garcon_base::event_loop::yield_to_event_loop().await;
                }
            })
            .await
            .unwrap();
            assert_eq!(
                reviews.run_detail("run-1").unwrap().run.post.status,
                PullRequestReviewPostStatus::Posted
            );
            assert_eq!(gh.create_attempts.get(), 1);
            reviews.stop();
            reviews.close();
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn scan_started_before_a_review_write_cannot_invalidate_the_review() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let (reviews, _, gh) = fixture(root.path(), true);
            let (release, wait) = tokio::sync::oneshot::channel();
            gh.stale_read.replace(Some(("b".repeat(40), wait)));
            reviews.start().unwrap();
            tokio::time::timeout(Duration::from_secs(5), gh.read_started.notified())
                .await
                .unwrap();
            let store = &reviews.service().unwrap().store;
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
            release.send(()).unwrap();
            tokio::time::timeout(Duration::from_secs(5), gh.read_repeated.notified())
                .await
                .unwrap();
            assert_eq!(
                reviews.run_detail("run-1").unwrap().run.state,
                PullRequestReviewRunState::Completed
            );
            assert_eq!(
                store.pulls(REPOSITORY).unwrap()[0].head_ref_oid,
                gh.pulls[0].head_ref_oid
            );
            reviews.stop();
            reviews.close();
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn retains_unknown_delivery_and_reconciles_the_same_comment_without_posting_twice() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let (reviews, _, gh) = fixture(root.path(), true);
            let store = &reviews.service().unwrap().store;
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
            gh.deliveries
                .borrow_mut()
                .push_back(GitServiceErrorCode::GIT_MUTATION_OUTCOME_UNKNOWN);
            let initial = reviews.post_run("run-1").await.unwrap();
            assert_eq!(initial.post.status, PullRequestReviewPostStatus::Unknown);
            assert_eq!(initial.post.actor.as_ref(), Some(&gh.actor));
            assert_eq!(reviews.recovery_runs(None).unwrap().runs.len(), 1);
            assert!(reviews.remove(REPOSITORY).is_err());
            let confirmed = reviews.post_run("run-1").await.unwrap();
            assert_eq!(confirmed.post.status, PullRequestReviewPostStatus::Posted);
            assert!(confirmed.post.comment_url.is_some());
            assert!(reviews.recovery_runs(None).unwrap().runs.is_empty());
            assert_eq!(gh.create_attempts.get(), 1);
            reviews.stop();
            reviews.close();
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn retries_permission_timeout_with_fresh_stop_identity_and_never_posts() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let (reviews, commands, gh) = fixture(root.path(), true);
            reviews.start().unwrap();
            let run = reviews.review(REPOSITORY, Number(7.0)).unwrap();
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
            assert_eq!(
                reviews.run_detail(&run.id).unwrap().run.state,
                PullRequestReviewRunState::NeedsInput
            );
            tokio::time::advance(Duration::from_secs(30 * 60)).await;
            commands.stopped.notified().await;
            assert!(
                reviews
                    .run_detail(&run.id)
                    .unwrap()
                    .run
                    .message
                    .unwrap()
                    .contains("Retrying.")
            );
            tokio::time::advance(Duration::from_secs(30)).await;
            commands.stopped.notified().await;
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
            for _ in 0..5 {
                tokio::task::yield_now().await;
            }
            let settled = reviews.run_detail(&run.id).unwrap();
            assert_eq!(settled.run.state, PullRequestReviewRunState::Failed);
            assert_eq!(
                settled.run.message.as_deref(),
                Some("A permission request timed out, so this review cannot be published.")
            );
            assert_eq!(gh.create_attempts.get(), 0);
            reviews.stop();
            reviews.close();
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
    http: RecordedRequest,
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
    expected: GoldenResponse,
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

#[tokio::test]
async fn original_review_scenario_matches_the_injected_native_http_handlers() {
    LocalSet::new().run_until(async {
        let source = include_str!("../../../../parity/scenarios/pull-request-reviews.json");
        let scenario: RecordedScenario = garcon_js::json::from_str(source).unwrap();
        let raw = include_str!("../../../../parity/golden/pull-request-reviews.json");
        let golden: Golden = garcon_js::json::from_str(raw).unwrap();
        let root = tempfile::tempdir().unwrap();
        let (reviews, _, gh) = fixture(root.path(), false);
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
                let Route::Ported { handler, .. } = route else { panic!("fixture route not mounted"); };
                let context = HttpRouteContext::new(Some(ServerPrincipal::Local), peer);
                handler(request, url, context).await.unwrap().map(|body| {
                    let garcon_http::http_route_types::RouteBody::Buffered(body) = body else {
                        panic!("expected buffered review response");
                    };
                    garcon_http::file_response::buffered_body(body.unwrap_or_default())
                })
            }
        }, shutdown.clone()));
        assert_eq!(scenario.steps.len(), golden.cases.len());
        for (step, case) in scenario.steps.into_iter().zip(golden.cases) {
            assert_eq!(step.name, case.name);
            let RecordedRequest { method, path, json } = step.http;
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
            assert_eq!(status, case.expected.status, "{}: {body}", step.name);
            assert_eq!(garcon_js::json::from_str::<Value>(body).unwrap(), case.expected.body.value, "{}", step.name);
        }
        assert_eq!(gh.read_count.get(), 0);
        assert_eq!(gh.create_attempts.get(), 0);
        shutdown.cancel();
        task.await.unwrap();
        reviews.stop();
        reviews.close();
    }).await;
}

#[tokio::test]
async fn an_unbound_review_handle_keeps_every_provider_referenced() {
    LocalSet::new().run_until(async {
        let handle = PullRequestReviewHandle::default();
        assert!(handle.get().is_none());
        assert!(handle.references_api_provider("provider"));
        let root = tempfile::tempdir().unwrap();
        let (first, _, _) = fixture(root.path(), false);
        let first = Rc::new(first);
        assert!(handle.bind(first.clone()));
        assert!(Rc::ptr_eq(&handle.get().unwrap(), &first));
        assert!(!handle.references_api_provider("provider"));
        let settings = serde_json::to_value(DEFAULT_PULL_REQUEST_REVIEW_SETTINGS).unwrap();
        first
            .connect(&serde_json::json!({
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
        assert!(handle.references_api_provider("provider"));
        assert!(!handle.references_api_provider("other"));
        let (second, _, _) = fixture(tempfile::tempdir().unwrap().path(), false);
        assert!(!handle.bind(Rc::new(second)));
        assert!(Rc::ptr_eq(&handle.get().unwrap(), &first));
        first.close();
        assert!(handle.references_api_provider("provider"));
    }).await;
}
