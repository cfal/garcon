use std::{error::Error, future::Future, rc::Rc};

use async_trait::async_trait;
use garcon_contract::{
    error_codes::ErrorCode,
    workflows::{
        WORKFLOW_MAX_BUNDLE_BYTES, WorkflowAbandonRequest, WorkflowAddOperationRequest,
        WorkflowBudgetPreviewRequest, WorkflowBundleResponse, WorkflowData, WorkflowDecideRequest,
        WorkflowDefinition, WorkflowDefinitionResponse, WorkflowDefinitionsResponse,
        WorkflowDeleteDefinitionRequest, WorkflowDeleteRunRequest, WorkflowExtendBudgetRequest,
        WorkflowItemRequest, WorkflowPreviewRequest, WorkflowPreviewResponse,
        WorkflowPublishRequest, WorkflowRetryRequest, WorkflowRun, WorkflowRunCommand,
        WorkflowRunDetail, WorkflowRunOriginKind, WorkflowRunResponse, WorkflowRunsResponse,
        WorkflowSidebarResponse, WorkflowStartRequest, workflow_data_digest, workflow_json_digest,
    },
};
use garcon_interface::resources::ExecutorResult;
use garcon_interface::{
    diagnostics::is_abort_error,
    domain_error::{DomainError, as_domain_error},
};
use garcon_js::utf16;
use garcon_stores::workflows::{errors::WorkflowStoreError, limits::MAX_PAYLOAD_BYTES};
use http::{Method, StatusCode};
use serde::{Serialize, de::DeserializeOwned};
use tokio::sync::Semaphore;
use tokio_util::sync::CancellationToken;
use url::Url;

use crate::{
    compose_routes::RouteMap,
    http_route_types::{HttpRouteContext, Route, RouteMetadata, RouteResult, ServerPrincipal},
    json_codec::{
        BodyBudget, ByteLimit, EncodeError, EncodedJson, JsonBody, JsonCodec, SendError,
        encode_json_bounded, json_bytes_response, read_bounded_body,
    },
    listener::HttpRequest,
};

pub mod capture;

const WORKFLOWS_PATH: &str = "/api/v1/workflows";
const MAX_ID_UNITS: usize = 128;
const MAX_CURSOR_UNITS: usize = 512;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkflowPrincipal {
    LocalBrowser,
    Account { owner_key: String, username: String },
}

pub struct WorkflowRequest {
    signal: CancellationToken,
    principal: WorkflowPrincipal,
}

impl WorkflowRequest {
    pub fn new(signal: CancellationToken, principal: WorkflowPrincipal) -> Self {
        Self { signal, principal }
    }

    pub fn signal(&self) -> &CancellationToken {
        &self.signal
    }

    pub fn principal(&self) -> &WorkflowPrincipal {
        &self.principal
    }
}

#[async_trait(?Send)]
pub trait WorkflowAuthoring {
    async fn validate(
        &self,
        request: &WorkflowRequest,
        body: JsonBody,
    ) -> ExecutorResult<EncodedJson>;
    async fn simulate(
        &self,
        request: &WorkflowRequest,
        body: JsonBody,
    ) -> ExecutorResult<EncodedJson>;
}

const BUNDLE_BODY_BYTES: usize = 6 * WORKFLOW_MAX_BUNDLE_BYTES + (64 << 10);

pub const VALIDATE_BODY: ByteLimit = ByteLimit {
    bytes: BUNDLE_BODY_BYTES,
    exceeded: request_too_large,
};
pub const SIMULATE_BODY: ByteLimit = ByteLimit {
    bytes: BUNDLE_BODY_BYTES + (2 << 20),
    exceeded: request_too_large,
};
pub const CAPTURE_BODY: ByteLimit = VALIDATE_BODY;
const DATA_COMMAND_BODY: ByteLimit = ByteLimit {
    bytes: 2 << 20,
    exceeded: request_too_large,
};
const SMALL_COMMAND_BODY: ByteLimit = ByteLimit {
    bytes: 64 << 10,
    exceeded: request_too_large,
};
pub const REPLY_LIMIT: ByteLimit = ByteLimit {
    bytes: 8 << 20,
    exceeded: reply_too_large,
};

const MAX_BUFFERED_BODY_BYTES: usize = 4 * (BUNDLE_BODY_BYTES + (2 << 20));
static BUFFERED_BODY_BYTES: Semaphore = Semaphore::const_new(MAX_BUFFERED_BODY_BYTES);

pub static WORKFLOW_BODIES: BodyBudget = BodyBudget {
    buffered: &BUFFERED_BODY_BYTES,
    exhausted: bodies_busy,
};

fn bodies_busy() -> DomainError {
    DomainError::new(
        ErrorCode::WORKFLOW_EVALUATION_BUSY,
        "Too many workflow requests are being received. Try again shortly.",
        503,
        true,
    )
}

pub fn request_too_large(limit: usize) -> DomainError {
    DomainError::new(
        ErrorCode::WORKFLOW_REQUEST_TOO_LARGE,
        format!("The workflow request body exceeds {limit} bytes."),
        413,
        false,
    )
}

pub fn reply_too_large(limit: usize) -> DomainError {
    DomainError::new(
        ErrorCode::WORKFLOW_EVALUATION_UNAVAILABLE,
        format!("The workflow reply exceeds {limit} bytes."),
        503,
        false,
    )
}

pub struct WorkflowRunsQuery {
    pub cursor: Option<String>,
    pub archived: bool,
    pub origin: Option<WorkflowRunOriginKind>,
}

pub struct WorkflowIntent<T> {
    pub body: T,
    pub digest: String,
    pub data_digest: Option<String>,
}

struct PayloadTooLarge(String);

pub trait BoundedPayload {
    fn payloads(&self) -> Vec<(&'static str, &WorkflowData)> {
        Vec::new()
    }

    fn digested(&self) -> Option<&WorkflowData> {
        self.payloads().first().map(|(_, data)| *data)
    }
}

macro_rules! bounded_payloads {
    ($($request:ty => |$body:ident| [$($name:literal => $field:expr),*]),* $(,)?) => {
        $(impl BoundedPayload for $request {
            fn payloads(&self) -> Vec<(&'static str, &WorkflowData)> {
                let $body = self;
                vec![$(($name, &$field)),*]
            }
        })*
    };
}

bounded_payloads! {
    WorkflowPreviewRequest => |body| ["inputs" => body.inputs],
    WorkflowStartRequest => |body| ["inputs" => body.inputs],
    WorkflowDecideRequest => |body| ["fields" => body.fields],
    WorkflowItemRequest => |body| ["data" => body.data],
    WorkflowAddOperationRequest => |body| ["data" => body.data],
    WorkflowPublishRequest => |_body| [],
    WorkflowDeleteRunRequest => |_body| [],
    WorkflowDeleteDefinitionRequest => |_body| [],
    WorkflowRunCommand => |_body| [],
    WorkflowRetryRequest => |_body| [],
    WorkflowAbandonRequest => |_body| [],
    WorkflowExtendBudgetRequest => |_body| [],
    WorkflowBudgetPreviewRequest => |_body| [],
}

fn oversized_payload(body: &impl BoundedPayload) -> serde_json::Result<Option<PayloadTooLarge>> {
    for (name, data) in body.payloads() {
        if serde_json::to_vec(data)?.len() > MAX_PAYLOAD_BYTES {
            return Ok(Some(PayloadTooLarge(format!(
                "Workflow {name} can be at most {MAX_PAYLOAD_BYTES} bytes."
            ))));
        }
    }
    Ok(None)
}

#[async_trait(?Send)]
pub trait WorkflowRuns {
    async fn definitions(
        &self,
        request: &WorkflowRequest,
        cursor: Option<String>,
    ) -> ExecutorResult<WorkflowDefinitionsResponse>;
    async fn definition(
        &self,
        request: &WorkflowRequest,
        definition_id: String,
        cursor: Option<String>,
    ) -> ExecutorResult<WorkflowDefinitionResponse>;
    async fn publish(
        &self,
        request: &WorkflowRequest,
        intent: WorkflowIntent<WorkflowPublishRequest>,
    ) -> ExecutorResult<WorkflowDefinition>;
    async fn bundle(
        &self,
        request: &WorkflowRequest,
        digest: String,
    ) -> ExecutorResult<WorkflowBundleResponse>;
    async fn preview(
        &self,
        request: &WorkflowRequest,
        intent: WorkflowIntent<WorkflowPreviewRequest>,
    ) -> ExecutorResult<WorkflowPreviewResponse>;
    async fn start(
        &self,
        request: &WorkflowRequest,
        intent: WorkflowIntent<WorkflowStartRequest>,
    ) -> ExecutorResult<WorkflowRun>;
    async fn runs(
        &self,
        request: &WorkflowRequest,
        query: WorkflowRunsQuery,
    ) -> ExecutorResult<WorkflowRunsResponse>;
    async fn sidebar_runs(
        &self,
        request: &WorkflowRequest,
        offset: usize,
    ) -> ExecutorResult<WorkflowSidebarResponse>;
    async fn run_detail(
        &self,
        request: &WorkflowRequest,
        run_id: String,
        cursor: Option<String>,
    ) -> ExecutorResult<WorkflowRunDetail>;
    async fn decide(
        &self,
        request: &WorkflowRequest,
        intent: WorkflowIntent<WorkflowDecideRequest>,
    ) -> ExecutorResult<WorkflowRun>;
    async fn add_item(
        &self,
        request: &WorkflowRequest,
        intent: WorkflowIntent<WorkflowItemRequest>,
    ) -> ExecutorResult<WorkflowRun>;
    async fn add_operation(
        &self,
        request: &WorkflowRequest,
        intent: WorkflowIntent<WorkflowAddOperationRequest>,
    ) -> ExecutorResult<WorkflowRun>;
    async fn stop(
        &self,
        request: &WorkflowRequest,
        intent: WorkflowIntent<WorkflowRunCommand>,
    ) -> ExecutorResult<WorkflowRun>;
    async fn retry(
        &self,
        request: &WorkflowRequest,
        intent: WorkflowIntent<WorkflowRetryRequest>,
    ) -> ExecutorResult<WorkflowRun>;
    async fn abandon(
        &self,
        request: &WorkflowRequest,
        intent: WorkflowIntent<WorkflowAbandonRequest>,
    ) -> ExecutorResult<WorkflowRun>;
    async fn delete_run(
        &self,
        request: &WorkflowRequest,
        intent: WorkflowIntent<WorkflowDeleteRunRequest>,
    ) -> ExecutorResult<()>;
    async fn delete_definition(
        &self,
        request: &WorkflowRequest,
        intent: WorkflowIntent<WorkflowDeleteDefinitionRequest>,
    ) -> ExecutorResult<()>;
    async fn archive(
        &self,
        request: &WorkflowRequest,
        intent: WorkflowIntent<WorkflowRunCommand>,
    ) -> ExecutorResult<WorkflowRun>;
    async fn budget_preview(
        &self,
        request: &WorkflowRequest,
        body: WorkflowBudgetPreviewRequest,
    ) -> ExecutorResult<WorkflowPreviewResponse>;
    async fn extend_budget(
        &self,
        request: &WorkflowRequest,
        intent: WorkflowIntent<WorkflowExtendBudgetRequest>,
    ) -> ExecutorResult<WorkflowRun>;
}

#[derive(Clone, Copy)]
enum Authoring {
    Validate,
    Simulate,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RunAction {
    Definitions,
    Definition,
    Publish,
    Bundle,
    Preview,
    Start,
    Runs,
    SidebarRuns,
    RunDetail,
    Decide,
    AddItem,
    AddOperation,
    Stop,
    Retry,
    Abandon,
    Archive,
    DeleteDefinition,
    DeleteRun,
    BudgetPreview,
    ExtendBudget,
}

impl RunAction {
    fn body_limit(self) -> ByteLimit {
        match self {
            Self::Publish | Self::Preview | Self::Start => VALIDATE_BODY,
            Self::Decide | Self::AddItem | Self::AddOperation | Self::DeleteRun => {
                DATA_COMMAND_BODY
            }
            _ => SMALL_COMMAND_BODY,
        }
    }

    fn is_workspace_mutation(self) -> bool {
        !matches!(
            self,
            Self::Definitions
                | Self::Definition
                | Self::Bundle
                | Self::Preview
                | Self::BudgetPreview
                | Self::Runs
                | Self::SidebarRuns
                | Self::RunDetail
        )
    }
}

pub fn create_workflow_authoring_routes(authoring: Rc<dyn WorkflowAuthoring>) -> RouteMap<Route> {
    let mut routes = RouteMap::new();
    for (path, action) in [
        ("/validate", Authoring::Validate),
        ("/simulate", Authoring::Simulate),
    ] {
        let authoring = authoring.clone();
        let route = browser_route(move |request, _url, access, _context| {
            let authoring = authoring.clone();
            async move {
                let reply = match action {
                    Authoring::Validate => {
                        let body =
                            read_bounded_body(request, VALIDATE_BODY, WORKFLOW_BODIES).await?;
                        authoring.validate(&access, body).await?
                    }
                    Authoring::Simulate => {
                        let body =
                            read_bounded_body(request, SIMULATE_BODY, WORKFLOW_BODIES).await?;
                        authoring.simulate(&access, body).await?
                    }
                };
                Ok(json_bytes_response(StatusCode::OK, reply))
            }
        });
        routes
            .entry(format!("{WORKFLOWS_PATH}{path}"))
            .or_default()
            .insert(Method::POST, route);
    }
    routes
}

pub fn create_workflow_run_routes_with_error(
    runs: Option<Rc<dyn WorkflowRuns>>,
    codec: Rc<JsonCodec>,
    unavailable: ErrorCode,
) -> RouteMap<Route> {
    use RunAction::*;
    let mut routes = RouteMap::new();
    for (path, method, action) in [
        ("/definitions", Method::GET, Definitions),
        ("/definitions/detail", Method::GET, Definition),
        ("/definitions/publish", Method::POST, Publish),
        ("/bundles", Method::GET, Bundle),
        ("/preview", Method::POST, Preview),
        ("/runs", Method::POST, Start),
        ("/runs", Method::GET, Runs),
        ("/runs/sidebar", Method::GET, SidebarRuns),
        ("/runs/detail", Method::GET, RunDetail),
        ("/runs/decide", Method::POST, Decide),
        ("/runs/items", Method::POST, AddItem),
        ("/runs/operations", Method::POST, AddOperation),
        ("/runs/stop", Method::POST, Stop),
        ("/runs/retry", Method::POST, Retry),
        ("/runs/abandon", Method::POST, Abandon),
        ("/runs/delete", Method::POST, DeleteRun),
        ("/definitions/delete", Method::POST, DeleteDefinition),
        ("/runs/archive", Method::POST, Archive),
        ("/runs/budget-preview", Method::POST, BudgetPreview),
        ("/runs/extend-budget", Method::POST, ExtendBudget),
    ] {
        let runs = runs.clone();
        let codec = codec.clone();
        let route = browser_route(move |request, url, access, context| {
            let runs = runs.clone();
            let codec = codec.clone();
            async move {
                let transport = Transport {
                    codec: &codec,
                    access: &access,
                    context: &context,
                    limit: action.body_limit(),
                };
                handle_run_action(runs, unavailable, action, request, &url, &transport).await
            }
        });
        let route = if action.is_workspace_mutation() {
            route.workspace_mutation()
        } else {
            route
        };
        routes
            .entry(format!("{WORKFLOWS_PATH}{path}"))
            .or_default()
            .insert(method, route);
    }
    routes
}

const INLINE_REPLY_BYTES: usize = 64 << 10;
const INLINE_FIXED_BYTES: usize = 512;
const WORST_ESCAPED_BYTES: usize = 6;

trait CommittedReply: Serialize + Send + 'static {
    fn text_bytes(&self) -> usize;
}

impl CommittedReply for () {
    fn text_bytes(&self) -> usize {
        0
    }
}

impl CommittedReply for WorkflowDefinition {
    fn text_bytes(&self) -> usize {
        self.definition_id.len() + self.name.len() + self.bundle_digest.len()
    }
}

impl CommittedReply for WorkflowRunResponse {
    fn text_bytes(&self) -> usize {
        let run = &self.run;
        run.run_id.len()
            + run.name.len()
            + run.bundle_digest.len()
            + run.created_at.len()
            + run.updated_at.len()
    }
}

pub(super) fn codec_failure(error: Box<dyn Error>) -> Box<dyn Error> {
    let saturated = as_domain_error(error.as_ref())
        .is_some_and(|error| error.code == ErrorCode::TRANSCRIPT_WORK_BUSY);
    if saturated {
        return DomainError::new(
            ErrorCode::WORKFLOW_EVALUATION_BUSY,
            "Workflow requests are busy. Try again shortly.",
            503,
            true,
        )
        .into();
    }
    error
}

struct Transport<'a> {
    codec: &'a JsonCodec,
    access: &'a WorkflowRequest,
    context: &'a HttpRouteContext,
    limit: ByteLimit,
}

impl Transport<'_> {
    async fn body<T: DeserializeOwned + BoundedPayload + Send + 'static>(
        &self,
        request: HttpRequest,
    ) -> ExecutorResult<T> {
        self.decode(request, Ok).await
    }

    async fn intent<T: DeserializeOwned + Serialize + BoundedPayload + Send + 'static>(
        &self,
        request: HttpRequest,
    ) -> ExecutorResult<WorkflowIntent<T>> {
        self.decode(request, |body: T| {
            let digest = workflow_json_digest(serde_json::to_value(&body)?);
            let data_digest = body.digested().map(workflow_data_digest);
            Ok(WorkflowIntent {
                body,
                digest,
                data_digest,
            })
        })
        .await
    }

    async fn decode<T, U, F>(&self, request: HttpRequest, finish: F) -> ExecutorResult<U>
    where
        T: DeserializeOwned + BoundedPayload,
        U: Send + 'static,
        F: FnOnce(T) -> Result<U, SendError> + Send + 'static,
    {
        let body = read_bounded_body(request, self.limit, WORKFLOW_BODIES).await?;
        self.codec
            .decode_then(
                body,
                ErrorCode::WORKFLOW_VALIDATION_FAILED.as_str(),
                self.access.signal(),
                move |body: T| {
                    if let Some(too_large) = oversized_payload(&body)? {
                        return Ok(Err(too_large));
                    }
                    finish(body).map(Ok)
                },
            )
            .await
            .map_err(codec_failure)?
            .map_err(|too_large| {
                DomainError::new(
                    ErrorCode::WORKFLOW_REQUEST_TOO_LARGE,
                    too_large.0,
                    413,
                    false,
                )
                .into()
            })
    }

    async fn reply<T: Serialize + Send + 'static>(&self, result: ExecutorResult<T>) -> RouteResult {
        let encoded = self
            .codec
            .encode(result?, REPLY_LIMIT, &CancellationToken::new())
            .await
            .map_err(codec_failure)?;
        Ok(json_bytes_response(StatusCode::OK, encoded))
    }

    async fn committed<T: CommittedReply>(&self, result: ExecutorResult<T>) -> RouteResult {
        let value = result?;
        if value
            .text_bytes()
            .saturating_mul(WORST_ESCAPED_BYTES)
            .saturating_add(INLINE_FIXED_BYTES)
            <= INLINE_REPLY_BYTES
        {
            match encode_json_bounded(&value, INLINE_REPLY_BYTES) {
                Ok(encoded) => return Ok(json_bytes_response(StatusCode::OK, encoded)),
                Err(EncodeError::TooLarge { .. }) => {}
                Err(error) => return Err(error.into()),
            }
        }
        self.reply(Ok(value)).await
    }

    async fn committed_run(&self, result: ExecutorResult<WorkflowRun>) -> RouteResult {
        self.committed(result.map(|run| WorkflowRunResponse { run }))
            .await
    }

    async fn mutate<T: 'static, F>(
        &self,
        work: impl FnOnce(WorkflowRequest) -> F,
    ) -> ExecutorResult<T>
    where
        F: Future<Output = ExecutorResult<T>> + 'static,
    {
        let detached =
            WorkflowRequest::new(CancellationToken::new(), self.access.principal.clone());
        self.context.workspace_write(work(detached)).await
    }
}

fn require_runs(
    runs: Option<&dyn WorkflowRuns>,
    unavailable: ErrorCode,
) -> Result<&dyn WorkflowRuns, DomainError> {
    runs.ok_or_else(|| {
        if unavailable == ErrorCode::WORKFLOW_SCHEMA_INCOMPATIBLE {
            return DomainError::new(
                unavailable,
                WorkflowStoreError::incompatible_schema().message,
                503,
                false,
            );
        }
        DomainError::new(
            ErrorCode::WORKFLOW_STORAGE_UNAVAILABLE,
            WorkflowStoreError::unavailable().message,
            503,
            true,
        )
    })
}

async fn handle_run_action(
    runs: Option<Rc<dyn WorkflowRuns>>,
    unavailable: ErrorCode,
    action: RunAction,
    request: HttpRequest,
    url: &Url,
    transport: &Transport<'_>,
) -> RouteResult {
    use RunAction::*;
    let access = transport.access;
    macro_rules! mutation {
        ($method:ident, $reply:ident) => {{
            let intent = transport.intent(request).await?;
            let result = transport
                .mutate(move |access| async move {
                    require_runs(runs.as_deref(), unavailable)?
                        .$method(&access, intent)
                        .await
                })
                .await;
            transport.$reply(result).await
        }};
    }
    match action {
        Definitions => {
            let cursor = cursor(url)?;
            let service = require_runs(runs.as_deref(), unavailable)?;
            transport
                .reply(service.definitions(access, cursor).await)
                .await
        }
        Definition => {
            let id = required_id(url, "id")?;
            let cursor = cursor(url)?;
            let service = require_runs(runs.as_deref(), unavailable)?;
            transport
                .reply(service.definition(access, id, cursor).await)
                .await
        }
        Publish => mutation!(publish, committed),
        Bundle => {
            let digest = required_id(url, "digest")?;
            let service = require_runs(runs.as_deref(), unavailable)?;
            transport.reply(service.bundle(access, digest).await).await
        }
        Preview => {
            let intent = transport.intent(request).await?;
            let service = require_runs(runs.as_deref(), unavailable)?;
            transport.reply(service.preview(access, intent).await).await
        }
        Start => mutation!(start, committed_run),
        Runs => {
            let query = WorkflowRunsQuery {
                cursor: cursor(url)?,
                archived: archived(url)?,
                origin: run_origin(url)?,
            };
            let service = require_runs(runs.as_deref(), unavailable)?;
            transport.reply(service.runs(access, query).await).await
        }
        SidebarRuns => {
            let offset = sidebar_offset(url)?;
            let service = require_runs(runs.as_deref(), unavailable)?;
            transport
                .reply(service.sidebar_runs(access, offset).await)
                .await
        }
        RunDetail => {
            let run_id = required_id(url, "runId")?;
            let cursor = cursor(url)?;
            let service = require_runs(runs.as_deref(), unavailable)?;
            transport
                .reply(service.run_detail(access, run_id, cursor).await)
                .await
        }
        Decide => mutation!(decide, committed_run),
        AddItem => mutation!(add_item, committed_run),
        AddOperation => mutation!(add_operation, committed_run),
        Stop => mutation!(stop, committed_run),
        Retry => mutation!(retry, committed_run),
        Abandon => mutation!(abandon, committed_run),
        DeleteRun => mutation!(delete_run, committed),
        DeleteDefinition => mutation!(delete_definition, committed),
        Archive => mutation!(archive, committed_run),
        BudgetPreview => {
            let body = transport.body(request).await?;
            let service = require_runs(runs.as_deref(), unavailable)?;
            transport
                .reply(service.budget_preview(access, body).await)
                .await
        }
        ExtendBudget => mutation!(extend_budget, committed_run),
    }
}

pub(crate) fn browser_route<F, R>(handler: F) -> Route
where
    F: Fn(HttpRequest, Url, WorkflowRequest, HttpRouteContext) -> R + 'static,
    R: Future<Output = RouteResult> + 'static,
{
    let handler = Rc::new(handler);
    Route::new(
        RouteMetadata {
            no_store: true,
            ..Default::default()
        },
        move |request: HttpRequest, url, context: HttpRouteContext| {
            let handler = handler.clone();
            async move {
                let Some(principal) = workflow_principal(&context) else {
                    return error_response(browser_required().into());
                };
                let signal = request.body().cancellation().clone();
                if signal.is_cancelled() {
                    return cancelled_response();
                }
                let access = WorkflowRequest::new(signal.clone(), principal);
                let reply = tokio::select! {
                    biased;
                    () = signal.cancelled() => return cancelled_response(),
                    reply = handler(request, url, access, context) => reply,
                };
                match reply {
                    Ok(response) => Ok(response),
                    Err(error) => error_response(error),
                }
            }
        },
    )
}

fn workflow_principal(context: &HttpRouteContext) -> Option<WorkflowPrincipal> {
    match context.browser_principal()? {
        ServerPrincipal::Local => Some(WorkflowPrincipal::LocalBrowser),
        ServerPrincipal::Authenticated {
            owner_key,
            username,
            ..
        } => Some(WorkflowPrincipal::Account {
            owner_key: owner_key.clone(),
            username: username.clone(),
        }),
        ServerPrincipal::Executor { .. } => None,
    }
}

fn browser_required() -> DomainError {
    DomainError::new(
        ErrorCode::WORKFLOW_BROWSER_REQUIRED,
        "Workflows can be operated only from a signed-in browser.",
        403,
        false,
    )
}

fn invalid_query(message: &str) -> Box<dyn Error> {
    DomainError::new(ErrorCode::WORKFLOW_VALIDATION_FAILED, message, 400, false).into()
}

fn sidebar_offset(url: &Url) -> ExecutorResult<usize> {
    let mut params = url.query_pairs();
    let Some((key, value)) = params.next() else {
        return Ok(0);
    };
    if key == "offset"
        && params.next().is_none()
        && let Ok(offset) = value.parse::<u32>()
    {
        return Ok(offset as usize);
    }
    Err(invalid_query("Invalid workflow sidebar offset"))
}

fn query_value(url: &Url, name: &str) -> Option<String> {
    url.query_pairs()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.into_owned())
}

fn required_id(url: &Url, name: &str) -> ExecutorResult<String> {
    query_value(url, name)
        .filter(|value| !value.is_empty() && utf16::len(value) <= MAX_ID_UNITS)
        .ok_or_else(|| invalid_query(&format!("{name} is required")))
}

fn cursor(url: &Url) -> ExecutorResult<Option<String>> {
    match query_value(url, "cursor") {
        None => Ok(None),
        Some(cursor) if !cursor.is_empty() && utf16::len(&cursor) <= MAX_CURSOR_UNITS => {
            Ok(Some(cursor))
        }
        Some(_) => Err(invalid_query("cursor is invalid")),
    }
}

fn archived(url: &Url) -> ExecutorResult<bool> {
    match query_value(url, "archived").as_deref() {
        None | Some("false") => Ok(false),
        Some("true") => Ok(true),
        Some(_) => Err(invalid_query("archived must be true or false")),
    }
}

fn run_origin(url: &Url) -> ExecutorResult<Option<WorkflowRunOriginKind>> {
    let origin = match query_value(url, "origin").as_deref() {
        None => None,
        Some("manual") => Some(WorkflowRunOriginKind::Manual),
        Some("schedule") => Some(WorkflowRunOriginKind::Schedule),
        Some(_) => return Err(invalid_query("origin must be manual or schedule")),
    };
    Ok(origin)
}

fn error_response(error: Box<dyn Error>) -> RouteResult {
    if is_abort_error(error.as_ref()) {
        return cancelled_response();
    }
    super::browser_error_response(error)
}

fn cancelled_response() -> RouteResult {
    Ok(crate::http_route::response(
        StatusCode::from_u16(499)?,
        None,
    ))
}

#[cfg(test)]
mod tests;
