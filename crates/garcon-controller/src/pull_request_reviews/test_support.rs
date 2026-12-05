//! Fixtures of the review tests, after the harnesses of the original's test
//! files: a synthetic GitHub, scripted chat commands, and the stores the
//! services read.

use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, VecDeque},
    future::Future,
    path::Path,
    pin::Pin,
    rc::Rc,
    time::Duration,
};

use async_trait::async_trait;
use garcon_base::reference_retention::ReferenceLease;
use garcon_contract::{
    agents::AgentExecutionPolicy,
    chat_stop::ChatStopOutcome,
    gh::{
        CreatePullRequestCommentRequest, GetPullRequestRequest, GetPullRequestReviewTargetRequest,
        GhActorIdentity, GhRepositoryIdentity, GhStatusResponse, ListPullRequestsRequest,
        MinimizePullRequestCommentRequest, PullRequestCommentMinimized, PullRequestCommentRef,
        PullRequestDetail, PullRequestListResult, PullRequestMarkedComment, PullRequestRepository,
        PullRequestReviewTarget, PullRequestState, PullRequestSummary,
    },
    git_execution::{ExecutionGhResult, GitExecutorScope},
    pull_request_reviews::{
        DEFAULT_PULL_REQUEST_REVIEW_SETTINGS, PullRequestReviewRepository, PullRequestReviewRun,
        PullRequestReviewScan, PullRequestReviewScanStatus,
    },
    scheduled_prompts::NewChatScheduledPromptTarget,
};
use garcon_execution::command_ledger::{
    CommandLedger, CommandLedgerOptions, CommandTerminalStatus, LedgerAcceptInput,
    command_ledger_key,
};
use garcon_http::{
    compose_routes::RouteMap,
    file_response::buffered_body,
    http_request::request_url,
    http_route_types::{HttpRouteContext, Route, RouteBody, ServerPrincipal},
    listener::{HttpRequest, HttpResponse, Listener},
    routes::pull_request_reviews::{PullRequestReviewRoutes, create_pull_request_review_routes},
    routes::pull_request_reviews_worker::{PullRequestReviewRoutes as WorkerRoutes, ReviewRequest},
};
use garcon_interface::{
    git::ExecutionGhService,
    producer::AgentFinalResponse,
    resources::{ExecutorCallOptions, ExecutorResult},
};
use garcon_js::{
    Number,
    clock::{ManualClock, to_iso_string},
    json::Opaque,
};
use garcon_stores::pull_request_reviews::store::StoredRepository;
use rusqlite::{TransactionBehavior, params};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    sync::Notify,
    task::{JoinHandle, spawn_local},
};
use tokio_util::sync::CancellationToken;

use super::{
    GhServiceSource,
    commands::{ReviewCommands, ScheduledReviewStart},
    host::ReviewRepositoryHost,
    scanner_worker::ArchiveReviewChat,
    setup::{PullRequestReviewsDeps, PullRequestReviewsRuntime},
    setup_worker::{
        PullRequestReviewsDeps as WorkerDeps, PullRequestReviewsRuntime as WorkerReviews,
        prepare_reviews,
    },
};

pub(super) const HEAD: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
pub(super) const NEXT_HEAD: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
pub(super) const REMOTE: &str = "11111111-1111-4111-8111-111111111111";
pub(super) const JANUARY: i64 = 1_767_225_600_000;
pub(super) const NOW: i64 = 1_792_238_400_000;

pub(super) type LocalFuture<'a, T> = Pin<Box<dyn Future<Output = T> + 'a>>;
pub(super) type Reply<T> = ExecutorResult<ExecutionGhResult<T>>;
/// A scripted answer of one GitHub method.
pub(super) type Answer<Request, T> =
    Box<dyn Fn(Request) -> LocalFuture<'static, Reply<T>> + 'static>;

pub(super) fn scoped<T>(result: T) -> Reply<T> {
    Ok(ExecutionGhResult {
        result,
        scope: GitExecutorScope {
            executor_id: "local".into(),
            instance_id: "instance".into(),
        },
    })
}

pub(super) fn identity(host: &str, name_with_owner: &str) -> GhRepositoryIdentity {
    GhRepositoryIdentity {
        host: host.into(),
        name_with_owner: name_with_owner.into(),
    }
}

pub(super) fn actor(id: &str, login: &str) -> GhActorIdentity {
    GhActorIdentity {
        id: id.into(),
        login: login.into(),
    }
}

pub(super) fn posting_actor() -> GhActorIdentity {
    actor("actor:viewer", "viewer")
}

pub(super) fn repository(name_with_owner: &str, url: &str) -> PullRequestRepository {
    PullRequestRepository {
        name_with_owner: name_with_owner.into(),
        url: url.into(),
    }
}

pub(super) fn resolve<Request, T: Clone + 'static>(value: T) -> Answer<Request, T> {
    Box::new(move |_| {
        let value = value.clone();
        Box::pin(async move { scoped(value) })
    })
}

pub(super) fn reject<Request, T: 'static, E: std::error::Error + 'static>(
    error: E,
) -> Answer<Request, T> {
    let error = RefCell::new(Some(error));
    Box::new(move |_| {
        let error = error.take().expect("a rejection answers exactly one call");
        Box::pin(async move { Err(error.into()) })
    })
}

/// An answer that the test releases while the caller is waiting.
pub(super) struct Deferred<T> {
    answer: RefCell<Option<tokio::sync::oneshot::Sender<T>>>,
    started: Notify,
}

impl<T> Deferred<T> {
    pub fn release(&self, value: T) {
        if let Some(answer) = self.answer.borrow_mut().take() {
            let _ = answer.send(value);
        }
    }

    pub async fn started(&self) {
        self.started.notified().await;
    }
}

pub(super) fn deferred<Request, T: 'static>() -> (Answer<Request, T>, Rc<Deferred<Reply<T>>>) {
    let (send, receive) = tokio::sync::oneshot::channel();
    let handle = Rc::new(Deferred {
        answer: RefCell::new(Some(send)),
        started: Notify::new(),
    });
    let step: Answer<Request, T> = {
        let handle = handle.clone();
        let pending = RefCell::new(Some(receive));
        Box::new(move |_| {
            let handle = handle.clone();
            let answer = pending.take();
            Box::pin(async move {
                handle.started.notify_one();
                match answer {
                    Some(receive) => receive.await.unwrap_or_else(|_| {
                        Err("The deferred answer was dropped before it was sent".into())
                    }),
                    None => Err("A deferred answer was requested twice".into()),
                }
            })
        })
    };
    (step, handle)
}

/// A scripted GitHub method: a queue of one-shot answers, then a persistent
/// answer, then the default the harness installs.
pub(super) struct Mock<Request, T> {
    once: RefCell<VecDeque<Answer<Request, T>>>,
    always: RefCell<Option<Answer<Request, T>>>,
    default: Answer<Request, T>,
    pub calls: Cell<usize>,
    pub requests: RefCell<Vec<Request>>,
}

impl<Request: Clone + 'static, T: 'static> Mock<Request, T> {
    fn new(default: Answer<Request, T>) -> Self {
        Self {
            once: RefCell::default(),
            always: RefCell::default(),
            default,
            calls: Cell::new(0),
            requests: RefCell::default(),
        }
    }

    pub fn once(&self, step: impl Fn(Request) -> LocalFuture<'static, Reply<T>> + 'static) {
        self.once.borrow_mut().push_back(Box::new(step));
    }

    pub fn always(&self, step: impl Fn(Request) -> LocalFuture<'static, Reply<T>> + 'static) {
        self.always.borrow_mut().replace(Box::new(step));
    }

    async fn call(&self, request: Request) -> Reply<T> {
        self.calls.set(self.calls.get() + 1);
        self.requests.borrow_mut().push(request.clone());
        let once = self.once.borrow_mut().pop_front();
        let reply = match once {
            Some(step) => step(request),
            None => self
                .always
                .borrow()
                .as_deref()
                .unwrap_or(self.default.as_ref())(request),
        };
        reply.await
    }
}

/// The GitHub service of one harness.
pub(super) struct Gh {
    pub list: Mock<ListPullRequestsRequest, PullRequestListResult>,
    pub target: Mock<GetPullRequestReviewTargetRequest, PullRequestReviewTarget>,
    pub create: Mock<CreatePullRequestCommentRequest, PullRequestCommentRef>,
    pub minimize: Mock<MinimizePullRequestCommentRequest, PullRequestCommentMinimized>,
}

impl Gh {
    pub fn new(
        list: Answer<ListPullRequestsRequest, PullRequestListResult>,
        target: Answer<GetPullRequestReviewTargetRequest, PullRequestReviewTarget>,
        create: Answer<CreatePullRequestCommentRequest, PullRequestCommentRef>,
        minimize: Answer<MinimizePullRequestCommentRequest, PullRequestCommentMinimized>,
    ) -> Self {
        Self {
            list: Mock::new(list),
            target: Mock::new(target),
            create: Mock::new(create),
            minimize: Mock::new(minimize),
        }
    }
}

#[async_trait(?Send)]
impl ExecutionGhService for Gh {
    async fn get_status(
        &self,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<ExecutionGhResult<GhStatusResponse>> {
        Err("Unused status read".into())
    }

    async fn list_pull_requests(
        &self,
        request: ListPullRequestsRequest,
        _: Option<ExecutorCallOptions>,
    ) -> Reply<PullRequestListResult> {
        self.list.call(request).await
    }

    async fn get_pull_request(
        &self,
        _: GetPullRequestRequest,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<ExecutionGhResult<PullRequestDetail>> {
        Err("Unused detail read".into())
    }

    async fn get_pull_request_review_target(
        &self,
        request: GetPullRequestReviewTargetRequest,
        _: Option<ExecutorCallOptions>,
    ) -> Reply<PullRequestReviewTarget> {
        self.target.call(request).await
    }

    async fn create_pull_request_comment(
        &self,
        request: CreatePullRequestCommentRequest,
        _: Option<ExecutorCallOptions>,
    ) -> Reply<PullRequestCommentRef> {
        self.create.call(request).await
    }

    async fn minimize_pull_request_comment(
        &self,
        request: MinimizePullRequestCommentRequest,
        _: Option<ExecutorCallOptions>,
    ) -> Reply<PullRequestCommentMinimized> {
        self.minimize.call(request).await
    }
}

// `executors: { requireExecutor: () => ({ getGhService: async () => gh }) }`.
pub(super) struct Executors(pub Rc<Gh>);

#[async_trait(?Send)]
impl GhServiceSource for Executors {
    async fn gh(&self, _: &str) -> ExecutorResult<Rc<dyn ExecutionGhService>> {
        Ok(self.0.clone())
    }
}

pub(super) struct Comment {
    pub id: String,
    pub body: String,
    pub minimized: bool,
}

/// A synthetic GitHub: its pull requests and the comments posted to them.
pub(super) struct GitHub {
    pub pulls: RefCell<Vec<PullRequestSummary>>,
    pub comments: RefCell<Vec<Comment>>,
}

impl GitHub {
    pub fn new(pulls: Vec<PullRequestSummary>) -> Rc<Self> {
        Rc::new(Self {
            pulls: RefCell::new(pulls),
            comments: RefCell::default(),
        })
    }

    pub fn bodies(&self) -> Vec<String> {
        self.comments
            .borrow()
            .iter()
            .map(|comment| comment.body.clone())
            .collect()
    }

    /// The review service tests' GitHub: the viewer posts, and every comment
    /// carries the marker of its review.
    pub fn service(self: &Rc<Self>) -> Gh {
        let list = {
            let github = self.clone();
            move |_| -> LocalFuture<'static, Reply<PullRequestListResult>> {
                let github = github.clone();
                Box::pin(async move {
                    scoped(list_result(
                        github.pulls.borrow().clone(),
                        "acme/app",
                        "https://github.com/acme/app",
                    ))
                })
            }
        };
        let target = {
            let github = self.clone();
            move |request: GetPullRequestReviewTargetRequest| -> LocalFuture<'static, Reply<PullRequestReviewTarget>> {
                let github = github.clone();
                Box::pin(async move {
                    let head = github
                        .pulls
                        .borrow()
                        .iter()
                        .find(|pull| pull.number == Number(request.number as f64))
                        .map(|pull| pull.head_ref_oid.clone())
                        .expect("the harness reviews a listed pull request");
                    let comments = github.comments.borrow();
                    scoped(PullRequestReviewTarget {
                        repository: identity("github.com", "acme/app"),
                        viewer: posting_actor(),
                        number: Number(request.number as f64),
                        state: PullRequestState::Open,
                        head_ref_oid: head,
                        marked_comments: comments
                            .iter()
                            .map(|comment| PullRequestMarkedComment {
                                comment: PullRequestCommentRef {
                                    id: comment.id.clone(),
                                    url: format!("https://github.com/c/{}", comment.id),
                                },
                                marker: marker(&comment.body),
                                is_minimized: comment.minimized,
                                author: Some(posting_actor()),
                            })
                            .collect(),
                    })
                })
            }
        };
        let create = {
            let github = self.clone();
            move |request: CreatePullRequestCommentRequest| -> LocalFuture<'static, Reply<PullRequestCommentRef>> {
                let github = github.clone();
                Box::pin(async move {
                    let mut comments = github.comments.borrow_mut();
                    let id = format!("comment-{}", comments.len() + 1);
                    comments.push(Comment {
                        id: id.clone(),
                        body: request.body,
                        minimized: false,
                    });
                    scoped(PullRequestCommentRef {
                        url: format!("https://github.com/c/{id}"),
                        id,
                    })
                })
            }
        };
        let minimize = {
            let github = self.clone();
            move |request: MinimizePullRequestCommentRequest| -> LocalFuture<'static, Reply<PullRequestCommentMinimized>> {
                let github = github.clone();
                Box::pin(async move {
                    if let Some(comment) = github
                        .comments
                        .borrow_mut()
                        .iter_mut()
                        .find(|comment| comment.id == request.comment_id)
                    {
                        comment.minimized = true;
                    }
                    scoped(PullRequestCommentMinimized { minimized: true })
                })
            }
        };
        Gh::new(
            Box::new(list),
            Box::new(target),
            Box::new(create),
            Box::new(minimize),
        )
    }
}

pub(super) fn list_result(
    pulls: Vec<PullRequestSummary>,
    name_with_owner: &str,
    url: &str,
) -> PullRequestListResult {
    PullRequestListResult {
        pulls,
        repo: Some(repository(name_with_owner, url)),
        viewer_login: Some("viewer".into()),
    }
}

// `/<!--.*-->/.exec(body)![0]`: the first marker, to the last close on its line.
pub(super) fn marker(body: &str) -> String {
    let start = body
        .find("<!--")
        .expect("a posted comment carries its marker");
    let line_end = body[start..]
        .find('\n')
        .map_or(body.len(), |offset| start + offset);
    let end = body[start..line_end]
        .rfind("-->")
        .map(|offset| start + offset + 3)
        .expect("a marker closes on its line");
    body[start..end].to_owned()
}

fn pull_from(overrides: Value) -> PullRequestSummary {
    let mut value = json!({
        "number": 7, "title": "Keep queue controls stable", "state": "open", "isDraft": false,
        "author": "author", "headRefName": "feature", "baseRefName": "main", "additions": 10,
        "deletions": 2, "changedFiles": 1, "createdAt": "", "updatedAt": "", "url": "",
        "reviewDecision": null, "checksState": "passing", "headRefOid": HEAD,
        "isCrossRepository": false, "authorAssociation": "member", "authorIsBot": false,
        "authoredByViewer": false, "labels": [], "reviewRequest": "me",
    });
    extend(&mut value, overrides);
    from(value)
}

/// `pull(overrides)` of the review service tests.
pub(super) fn pull(overrides: Value) -> PullRequestSummary {
    pull_from(overrides)
}

fn extend(value: &mut Value, overrides: Value) {
    if let (Some(value), Some(overrides)) = (value.as_object_mut(), overrides.as_object()) {
        value.extend(overrides.clone());
    }
}

fn from<T: serde::de::DeserializeOwned>(value: Value) -> T {
    serde_json::from_value(value).expect("a fixture is valid")
}

pub(super) fn target(executor_id: Option<&str>, project_path: &str) -> Value {
    let mut target = json!({
        "type": "new-chat", "agentId": "claude", "projectPath": project_path, "model": "model",
        "apiProviderId": null, "modelEndpointId": null, "modelProtocol": null,
        "permissionMode": "plan", "thinkingMode": "none", "agentSettingsById": {}, "tags": [],
        "preambleChoice": {"mode": "defaults"},
    });
    if let Some(executor_id) = executor_id {
        target["executorId"] = Value::String(executor_id.to_owned());
    }
    target
}

pub(super) fn default_settings() -> Value {
    serde_json::to_value(DEFAULT_PULL_REQUEST_REVIEW_SETTINGS).expect("settings serialize")
}

fn extend_settings(settings: &Value) -> Value {
    let mut merged = default_settings();
    extend(&mut merged, settings.clone());
    merged
}

/// A stored repository as the scanner, poster, and queue policy harnesses seed it.
pub(super) fn stored_repository(
    id: &str,
    name_with_owner: &str,
    url: &str,
    project_path: &str,
    settings: &Value,
) -> StoredRepository {
    from(json!({
        "id": id, "target": target(None, project_path), "settings": extend_settings(settings),
        "nameWithOwner": name_with_owner, "url": url, "viewerLogin": "viewer",
        "createdAt": "", "updatedAt": "",
    }))
}

pub(super) fn scan(scanned_at: Option<&str>) -> PullRequestReviewScan {
    PullRequestReviewScan {
        status: PullRequestReviewScanStatus::Ok,
        scanned_at: scanned_at.map(str::to_owned),
        message: None,
    }
}

// The chat commands of the review tests, over a real command ledger: each
// started chat owns a `chat-start` record whose terminal the test settles.
pub(super) struct Start {
    pub chat_id: String,
    pub command: String,
    pub tags: Vec<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Stop {
    pub chat_id: String,
    pub client_request_id: String,
}

pub(super) enum StopAnswer {
    Outcome(ChatStopOutcome),
    Reject(String),
}

type BeforeStart = Box<dyn Fn(&str)>;

#[derive(Default)]
pub(super) struct Commands {
    ledger: RefCell<Option<Rc<CommandLedger>>>,
    chat_count: Cell<usize>,
    pub fail_next_allocation: Cell<bool>,
    pub starts: RefCell<Vec<Start>>,
    pub stops: RefCell<Vec<Stop>>,
    pub stop_once: RefCell<VecDeque<StopAnswer>>,
    pub before_start: RefCell<Option<BeforeStart>>,
    pub start_gate: RefCell<Option<Rc<Gate>>>,
    pub name_gate: RefCell<Option<Rc<Gate>>>,
    keys: RefCell<HashMap<String, String>>,
}

impl Commands {
    pub fn new(ledger: Rc<CommandLedger>) -> Rc<Self> {
        let commands = Rc::new(Self::default());
        commands.ledger.replace(Some(ledger));
        commands
    }

    /// Whether the runner started the chat: the original's `turns.has(chat)`.
    pub fn started(&self, chat: &str) -> bool {
        self.keys.borrow().contains_key(chat)
    }

    /// The record that owns the started chat's turn.
    pub fn record(&self, chat: &str) -> String {
        self.keys
            .borrow()
            .get(chat)
            .cloned()
            .expect("the runner started this chat")
    }

    /// `turns.get(chat)(text)`: the turn ends with the final response `text`.
    pub async fn finish_turn(&self, chat: &str, text: &str) {
        let key = self.record(chat);
        let turn = format!("turn-{chat}");
        let ledger = self.ledger.borrow().clone().expect("a ledger is bound");
        ledger
            .set_turn_result(
                chat,
                &turn,
                Some(&AgentFinalResponse::Text {
                    text: text.to_owned(),
                }),
            )
            .await
            .expect("the turn result is recorded");
        ledger
            .settle_terminal(&key, CommandTerminalStatus::Finished, [])
            .await
            .expect("the command is settled");
        ledger
            .mark_public_terminal(chat, &turn, None)
            .await
            .expect("the turn is public");
    }
}

#[async_trait(?Send)]
impl ReviewCommands for Commands {
    fn allocate_chat_id(&self) -> ExecutorResult<String> {
        if self.fail_next_allocation.replace(false) {
            return Err("Synthetic allocation failure".into());
        }
        self.chat_count.set(self.chat_count.get() + 1);
        Ok(format!("chat-{}", self.chat_count.get()))
    }

    async fn submit_start(&self, input: ScheduledReviewStart) -> ExecutorResult<Option<String>> {
        let gate = self.start_gate.borrow_mut().take();
        if let Some(gate) = gate {
            gate.enter().await;
        }
        let turn = format!("turn-{}", input.chat_id);
        let key = command_ledger_key("chat-start", &input.chat_id, &input.client_request_id);
        let ledger = self.ledger.borrow().clone().expect("a ledger is bound");
        ledger
            .accept(&LedgerAcceptInput {
                command_type: "chat-start".into(),
                chat_id: input.chat_id.clone(),
                client_request_id: input.client_request_id.clone(),
                payload: Opaque::from_value(json!({})),
                turn_id: Some(turn.clone()),
                entry_id: None,
            })
            .await?;
        self.keys.borrow_mut().insert(input.chat_id.clone(), key);
        self.starts.borrow_mut().push(Start {
            chat_id: input.chat_id.clone(),
            command: input.command.clone(),
            tags: input.target.tags.clone(),
        });
        if let Some(before_start) = self.before_start.borrow().as_ref() {
            before_start(&input.chat_id);
        }
        Ok(Some(turn))
    }

    async fn submit_stop(
        &self,
        chat_id: &str,
        client_request_id: &str,
    ) -> ExecutorResult<ChatStopOutcome> {
        self.stops.borrow_mut().push(Stop {
            chat_id: chat_id.to_owned(),
            client_request_id: client_request_id.to_owned(),
        });
        match self.stop_once.borrow_mut().pop_front() {
            Some(StopAnswer::Outcome(outcome)) => Ok(outcome),
            Some(StopAnswer::Reject(message)) => Err(message.into()),
            None => Ok(ChatStopOutcome::InterruptRequested),
        }
    }

    async fn set_chat_name(&self, _: &str, _: &str) -> ExecutorResult<()> {
        let gate = self.name_gate.borrow_mut().take();
        if let Some(gate) = gate {
            gate.enter().await;
        }
        Ok(())
    }
}

pub(super) fn ledger(clock: Rc<ManualClock>) -> Rc<CommandLedger> {
    Rc::new(CommandLedger::new(CommandLedgerOptions::default(), clock).expect("a ledger opens"))
}

/// The agent registry and chat registry as the review service sees them.
pub(super) struct Host {
    pub has_chat: Cell<bool>,
    pub ready_error: RefCell<Option<String>>,
    pub literal: Cell<bool>,
    pub policy_error: RefCell<Option<String>>,
    pub policy_calls: Cell<usize>,
}

impl Host {
    pub fn new() -> Rc<Self> {
        Rc::new(Self {
            has_chat: Cell::new(true),
            ready_error: RefCell::default(),
            literal: Cell::new(false),
            policy_error: RefCell::default(),
            policy_calls: Cell::new(0),
        })
    }
}

impl ReviewRepositoryHost for Host {
    fn validate_target(&self, _: &NewChatScheduledPromptTarget) -> ExecutorResult<()> {
        match self.ready_error.borrow().as_ref() {
            Some(message) => Err(message.clone().into()),
            None => Ok(()),
        }
    }

    fn execution_policy(
        &self,
        _: &NewChatScheduledPromptTarget,
    ) -> ExecutorResult<AgentExecutionPolicy> {
        self.policy_calls.set(self.policy_calls.get() + 1);
        if let Some(message) = self.policy_error.borrow().as_ref() {
            return Err(message.clone().into());
        }
        Ok(if self.literal.get() {
            AgentExecutionPolicy::Literal
        } else {
            AgentExecutionPolicy::Conversation
        })
    }

    fn has_chat(&self, _: &str) -> bool {
        self.has_chat.get()
    }

    fn retain_provider_references(
        &self,
        _: &[String],
        _: &[String],
    ) -> ExecutorResult<Option<ReferenceLease>> {
        Ok(None)
    }
}

/// A point where a scripted call waits for its test.
pub(super) struct Gate {
    started: Notify,
    released: Notify,
}

impl Gate {
    pub fn new() -> Rc<Self> {
        Rc::new(Self {
            started: Notify::new(),
            released: Notify::new(),
        })
    }

    pub async fn started(&self) {
        self.started.notified().await;
    }

    pub async fn enter(&self) {
        self.started.notify_one();
        self.released.notified().await;
    }

    pub fn release(&self) {
        self.released.notify_one();
    }
}

type ArchiveAnswer = Box<dyn Fn(&str) -> LocalFuture<'static, ExecutorResult<()>> + 'static>;

/// `archiveChat` with scripted answers; unscripted calls succeed.
#[derive(Default)]
pub(super) struct Archive {
    pub calls: RefCell<Vec<String>>,
    answers: RefCell<VecDeque<ArchiveAnswer>>,
}

impl Archive {
    pub fn new() -> Rc<Self> {
        Rc::new(Self::default())
    }

    pub fn once(
        &self,
        answer: impl Fn(&str) -> LocalFuture<'static, ExecutorResult<()>> + 'static,
    ) {
        self.answers.borrow_mut().push_back(Box::new(answer));
    }

    /// A call that signals the test and waits to be released.
    pub fn gated(&self, failure: Option<&'static str>) -> Rc<Gate> {
        let gate = Gate::new();
        self.once({
            let waiting = gate.clone();
            move |_| {
                let waiting = waiting.clone();
                Box::pin(async move {
                    waiting.enter().await;
                    match failure {
                        Some(message) => Err(message.into()),
                        None => Ok(()),
                    }
                })
            }
        });
        gate
    }
}

#[async_trait(?Send)]
impl ArchiveReviewChat for Archive {
    async fn archive_chat(&self, chat_id: &str) -> ExecutorResult<()> {
        self.calls.borrow_mut().push(chat_id.to_owned());
        let answer = self.answers.borrow_mut().pop_front();
        if let Some(answer) = answer {
            return answer(chat_id).await;
        }
        Ok(())
    }
}

/// Waits for spawned work to reach a state, as the original's `until` does.
pub(super) async fn until(mut check: impl FnMut() -> bool) {
    tokio::time::timeout(Duration::from_secs(5), async {
        while !check() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the condition was not reached");
}

/// Lets spawned work run for a turn, as `await new Promise(setImmediate)` does.
pub(super) async fn settle() {
    for _ in 0..8 {
        tokio::task::yield_now().await;
    }
}

pub(super) async fn on_local_set(test: impl Future<Output = ()>) {
    tokio::task::LocalSet::new().run_until(test).await;
}

/// `connect(reviews, settings)`: the default settings with no debounce.
pub(super) async fn connect(
    reviews: &PullRequestReviewsRuntime,
    settings: Value,
) -> PullRequestReviewRepository {
    let mut merged = default_settings();
    merged["debounceMinutes"] = json!(0);
    extend(&mut merged, settings);
    reviews
        .connect(&json!({ "target": target(None, "/work/app"), "settings": merged }))
        .await
        .expect("the repository connects")
}

/// `seedHistory`: history rows written the way the original's test writes them.
pub(super) fn seed_history(
    directory: &Path,
    repository_id: &str,
    count: usize,
    review: &str,
    unknown: bool,
) {
    let mut database = rusqlite::Connection::open(directory.join("pull-request-reviews.sqlite"))
        .expect("the review database opens");
    let transaction = database
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .expect("a transaction starts");
    transaction
        .execute(
            "INSERT OR IGNORE INTO review_pulls (repository_id, number) VALUES (?, 7)",
            params![repository_id],
        )
        .expect("the pull is recorded");
    let mut insert = transaction
        .prepare(
            "INSERT INTO review_runs (id, repository_id, number, head_sha, state, created_at, payload_json, review)
            VALUES (?, ?, 7, ?, 'completed', ?, ?, ?)",
        )
        .expect("the insert prepares");
    for index in 0..count {
        let at = to_iso_string(JANUARY + index as i64).expect("a timestamp is valid");
        let payload = json!({
            "title": "Synthetic change", "reviewedSha": HEAD, "trigger": "manual", "message": null,
            "chatId": null, "turnId": null, "chatArchived": true, "startedAt": at, "finishedAt": at,
            "post": {
                "actor": null, "status": if unknown { "unknown" } else { "none" },
                "postedAt": null, "commentUrl": null, "message": null,
            },
        });
        insert
            .execute(params![
                format!("history-{index:03}"),
                repository_id,
                HEAD,
                at,
                payload.to_string(),
                review
            ])
            .expect("a history row is written");
    }
    drop(insert);
    transaction.commit().expect("the history is committed");
}

/// A loopback server for a route map, with a plain `200` on `/health`.
pub(super) struct Server {
    port: u16,
    shutdown: CancellationToken,
    task: JoinHandle<()>,
}

pub(super) async fn serve(routes: RouteMap<Route>) -> Server {
    let routes = Rc::new(routes);
    let listener = Listener::bind("0.0.0.0", 0, 1024 * 1024, 30)
        .await
        .expect("the fixture server binds");
    let port = listener
        .local_addr()
        .expect("the fixture server has an address")
        .port();
    let shutdown = CancellationToken::new();
    let task = spawn_local(listener.serve(
        move |request, peer| {
            let routes = routes.clone();
            async move {
                serve_request(&routes, request, peer)
                    .await
                    .unwrap_or_else(|error| response(500, error.to_string()))
            }
        },
        shutdown.clone(),
    ));
    Server {
        port,
        shutdown,
        task,
    }
}

fn response(status: u16, body: impl AsRef<[u8]>) -> HttpResponse {
    let mut response = HttpResponse::new(buffered_body(body.as_ref().to_vec().into()));
    *response.status_mut() = status.try_into().expect("a valid status");
    response
}

async fn serve_request(
    routes: &RouteMap<Route>,
    request: HttpRequest,
    peer: std::net::SocketAddr,
) -> ExecutorResult<HttpResponse> {
    let url = request_url(&request)?;
    if url.path() == "/health" {
        return Ok(response(200, "ok"));
    }
    let Some(Route { handler, .. }) = routes
        .get(url.path())
        .and_then(|methods| {
            methods
                .iter()
                .find(|(method, _)| method == request.method())
        })
        .map(|(_, route)| route)
    else {
        return Ok(response(404, "missing"));
    };
    let context = HttpRouteContext::new(Some(ServerPrincipal::Local), peer);
    Ok(handler(request, url, context)
        .await?
        .map(|body| match body {
            RouteBody::Buffered(bytes) => buffered_body(bytes.unwrap_or_default()),
            _ => panic!("the review routes return buffered bodies"),
        }))
}

impl Server {
    pub async fn stop(self) {
        self.shutdown.cancel();
        self.task.await.expect("the fixture server stops");
    }

    /// One request over a fresh connection; the reply as status and body text.
    pub async fn fetch(&self, method: &str, path: &str, body: Option<&Value>) -> (u16, String) {
        let body = body.map(garcon_js::json::stringify).unwrap_or_default();
        let head = format!(
            "{method} {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
            body.len()
        );
        let mut connection = TcpStream::connect(("127.0.0.1", self.port))
            .await
            .expect("the fixture server accepts");
        connection
            .write_all(head.as_bytes())
            .await
            .expect("the request is sent");
        connection
            .write_all(body.as_bytes())
            .await
            .expect("the body is sent");
        let mut reply = String::new();
        tokio::time::timeout(
            Duration::from_secs(10),
            connection.read_to_string(&mut reply),
        )
        .await
        .expect("the fixture server answers in time")
        .expect("the reply is read");
        let (head, body) = reply.split_once("\r\n\r\n").expect("a reply has a body");
        let status = head
            .split_ascii_whitespace()
            .nth(1)
            .and_then(|status| status.parse().ok())
            .expect("a status line");
        (status, body.to_owned())
    }

    pub async fn json(&self, method: &str, path: &str, body: Option<&Value>) -> (u16, Value) {
        let (status, text) = self.fetch(method, path, body).await;
        (
            status,
            garcon_js::json::from_str(&text).expect("the reply is JSON"),
        )
    }
}

/// The review service tests' service over a synthetic GitHub with one open
/// pull request: `harness(directory, now)`.
pub(super) fn service(directory: &Path, now: i64, pulls: Vec<PullRequestSummary>) -> Service {
    let clock = Rc::new(ManualClock::new(now));
    let ledger = ledger(clock.clone());
    let commands = Commands::new(ledger.clone());
    let host = Host::new();
    let archive = Archive::new();
    let github = GitHub::new(pulls);
    let gh = Rc::new(github.service());
    let invalidated = Rc::new(RefCell::new(Vec::new()));
    let reviews = Rc::new(PullRequestReviewsRuntime::initialize(
        directory,
        PullRequestReviewsDeps {
            executors: Rc::new(Executors(gh.clone())),
            host: host.clone(),
            commands: commands.clone(),
            turns: ledger.clone(),
            archive: archive.clone(),
            retain_executor_references: None,
            on_invalidated: Rc::new({
                let invalidated = invalidated.clone();
                move |revision| {
                    invalidated.borrow_mut().push(revision);
                    Ok(())
                }
            }),
            clock: clock.clone(),
        },
    ));
    Service {
        clock,
        github,
        gh,
        commands,
        host,
        archive,
        invalidated,
        reviews,
    }
}

pub(super) struct Service {
    pub clock: Rc<ManualClock>,
    pub github: Rc<GitHub>,
    pub gh: Rc<Gh>,
    pub commands: Rc<Commands>,
    pub host: Rc<Host>,
    pub archive: Rc<Archive>,
    pub invalidated: Rc<RefCell<Vec<u64>>>,
    pub reviews: Rc<PullRequestReviewsRuntime>,
}

impl Service {
    /// The latest run of the first inbox entry: `latestRun(reviews)`.
    pub fn latest_run(&self) -> Option<PullRequestReviewRun> {
        self.reviews
            .snapshot()
            .expect("the snapshot is read")
            .inbox
            .first()
            .and_then(|entry| entry.latest_run.clone())
    }
}

/// A temporary directory holding a fresh service harness at `now`.
pub(super) async fn service_at(
    now: i64,
    pulls: Vec<PullRequestSummary>,
) -> (tempfile::TempDir, Service) {
    let root = tempfile::tempdir().expect("a temporary directory");
    let service = service(root.path(), now, pulls);
    (root, service)
}

pub(super) fn routes(reviews: Rc<PullRequestReviewsRuntime>) -> RouteMap<Route> {
    create_pull_request_review_routes(reviews)
}

pub(super) struct WorkerService {
    pub clock: Rc<ManualClock>,
    pub github: Rc<GitHub>,
    pub gh: Rc<Gh>,
    pub commands: Rc<Commands>,
    pub host: Rc<Host>,
    pub archive: Rc<Archive>,
    pub invalidated: Rc<RefCell<Vec<u64>>>,
    pub reviews: Rc<WorkerReviews>,
}

pub(super) async fn worker_service(
    directory: &Path,
    now: i64,
    pulls: Vec<PullRequestSummary>,
) -> WorkerService {
    let prepared = prepare_reviews(directory, now).await;
    let clock = Rc::new(ManualClock::new(now));
    let ledger = ledger(clock.clone());
    let commands = Commands::new(ledger.clone());
    let host = Host::new();
    let archive = Archive::new();
    let github = GitHub::new(pulls);
    let gh = Rc::new(github.service());
    let invalidated = Rc::new(RefCell::new(Vec::new()));
    let reviews = Rc::new(WorkerReviews::bind(
        prepared,
        WorkerDeps {
            executors: Rc::new(Executors(gh.clone())),
            host: host.clone(),
            commands: commands.clone(),
            turns: ledger,
            archive: archive.clone(),
            retain_executor_references: None,
            on_invalidated: Rc::new({
                let invalidated = invalidated.clone();
                move |revision| {
                    invalidated.borrow_mut().push(revision);
                    Ok(())
                }
            }),
            clock: clock.clone(),
        },
    ));
    WorkerService {
        clock,
        github,
        gh,
        commands,
        host,
        archive,
        invalidated,
        reviews,
    }
}

pub(super) async fn worker_service_at(
    now: i64,
    pulls: Vec<PullRequestSummary>,
) -> (tempfile::TempDir, WorkerService) {
    let root = tempfile::tempdir().expect("a temporary directory");
    let service = worker_service(root.path(), now, pulls).await;
    (root, service)
}

pub(super) async fn connect_worker(
    reviews: &WorkerReviews,
    changes: Value,
) -> PullRequestReviewRepository {
    let mut settings = default_settings();
    settings["debounceMinutes"] = json!(0);
    extend(&mut settings, changes);
    reviews
        .connect(
            &ReviewRequest::testing(),
            &json!({ "target": target(None, "/work/app"), "settings": settings }),
        )
        .await
        .expect("the repository connects")
        .0
}
