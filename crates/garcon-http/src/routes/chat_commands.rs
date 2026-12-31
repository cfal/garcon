use std::{error::Error, rc::Rc};

use garcon_base::http_error::status_code;
use garcon_chats::{chat_list_projector::ProjectedChatListEntry, store::ChatRegistry};
use garcon_contract::{
    chat_clear::{ClearChatRequest, ClearChatTarget},
    chat_command_contracts::{
        AgentRunCommandRequest, AgentTurnAcknowledgement, PartialChatRelationships,
        QueueEntryCreateCommandRequest, QueueEntryDeleteCommandRequest,
        QueueEntryMoveCommandRequest, QueueEntryReplaceCommandRequest,
    },
    command_request_validation::CommandChatId,
    error_codes::ErrorCode,
    js_safe_u64::JsSafeU64,
    script_permissions::ScriptTurnProfile,
    trimmed_string::NonEmptyTrimmedString,
};
use garcon_execution::{
    command_refusal::{CommandRefusal, command_refusal},
    command_validation_error::CommandValidationError,
    control_projection::ClientChatExecutionControlState,
    control_state::{StoredChatExecutionControlState, to_client_chat_execution_control_state},
    handoff_commands::HandoffCommands,
    queue_commands::{QueueAction, QueueCommands, QueueEntryResponse},
    session_commands::SessionCommands,
    types::{
        ChatExecutionQueries, ExecutionOperationResult, QueueEntryMutationError,
        QueuePauseChangedError,
    },
};
use garcon_interface::{
    domain_error::DomainError,
    errors::{
        AgentIntegrationErrorCode,
        executor_disconnect::{AgentFailure, agent_failure},
    },
};
use garcon_js::{OptionalNullable, json::drop_value};
use garcon_ledger::clear::TranscriptClearService;
use http::{
    HeaderValue, Method, StatusCode,
    header::{InvalidHeaderValue, LOCATION},
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;
use url::{Url, form_urlencoded};

use crate::{
    compose_routes::RouteMap,
    http_route_types::{HttpRouteContext, Route, RouteResult},
    json_route::{deserialize_request, json_response, read_json_body, read_json_request},
    route_error::{Envelope, RouteError},
};

mod attachments;
mod control;
mod fork_handoff;
mod reads;
mod settings;
mod start;
mod steer;
use attachments::validate_attachments;
pub use control::{
    create_chat_compact_routes, create_chat_delete_routes, create_chat_permission_routes,
    create_chat_stop_routes,
};
pub use fork_handoff::{ForkHandoffRoutes, create_fork_handoff_routes};
pub use reads::create_chat_command_read_routes;
pub use settings::create_chat_settings_routes;
pub use start::create_chat_start_routes;
pub use steer::create_chat_steer_routes;

use garcon_execution::chat_selection_service::ChatPreambleSelectionService;

pub fn create_chat_queue_routes(
    preambles: Rc<ChatPreambleSelectionService>,
    registry: Rc<ChatRegistry>,
    queries: Rc<dyn ChatExecutionQueries>,
    commands: Rc<QueueCommands>,
) -> RouteMap<Route> {
    let read = Route::new(Default::default(), move |_, url, _| {
        let registry = registry.clone();
        let queries = queries.clone();
        async move { read_queue(&registry, queries.as_ref(), &url).await }
    });
    let write = |command| {
        let commands = commands.clone();
        queue_write_route(async move |body, _| write_queue(&commands, command, body).await)
    };
    let create = {
        let commands = commands.clone();
        queue_entry_create_route(async move |mut input, profile| {
            if let Some(ids) = input.add_preamble_ids.take() {
                preambles
                    .add(&input.chat_id, &input.transcript_view_id, ids, true)
                    .await?;
            }
            match profile {
                ScriptTurnProfile::Interactive => commands.create_browser(input).await,
                _ => commands.create(input).await,
            }
        })
    };
    RouteMap::from([
        ("/api/v1/chats/queue".into(), [(Method::GET, read)].into()),
        (
            "/api/v1/chats/queue/entries".into(),
            [
                (Method::POST, create),
                (Method::PUT, write(QueueCommand::Replace)),
                (Method::DELETE, write(QueueCommand::Delete)),
            ]
            .into(),
        ),
        (
            "/api/v1/chats/queue/entries/move".into(),
            [(Method::PUT, write(QueueCommand::Move))].into(),
        ),
        (
            "/api/v1/chats/queue/clear".into(),
            [(Method::POST, write(QueueCommand::Clear))].into(),
        ),
        (
            "/api/v1/chats/queue/pause".into(),
            [(Method::POST, write(QueueCommand::Pause))].into(),
        ),
        (
            "/api/v1/chats/queue/resume".into(),
            [(Method::POST, write(QueueCommand::Resume))].into(),
        ),
    ])
}

fn queue_write_route(
    write: impl AsyncFn(&Value, &HttpRouteContext) -> RouteResult + 'static,
) -> Route {
    let write = Rc::new(write);
    Route::new(Default::default(), move |request, _, context| {
        let write = write.clone();
        async move {
            let body = read_json_body(request).await?;
            let reply = match context.assert_current() {
                Ok(()) => write(&body, &context).await.or_else(queue_error),
                Err(error) => command_error(Box::new(error)),
            };
            drop_value(body);
            reply
        }
    })
    .workspace_mutation()
}

fn input_profile(browser: bool, additions: bool) -> Result<ScriptTurnProfile, DomainError> {
    match (browser, additions) {
        (true, _) => Ok(ScriptTurnProfile::Interactive),
        (false, false) => Ok(ScriptTurnProfile::Unattended),
        (false, true) => Err(DomainError::new_validation(
            "addPreambleIds is only available in browser requests",
        )),
    }
}

fn queue_entry_create_route(
    create: impl AsyncFn(
        QueueEntryCreateCommandRequest,
        ScriptTurnProfile,
    ) -> ExecutionOperationResult<QueueEntryResponse>
    + 'static,
) -> Route {
    queue_write_route(async move |body, context| {
        let mut input: QueueEntryCreateCommandRequest = typed(body)?;
        let profile = input_profile(
            context.browser_principal().is_some(),
            input.add_preamble_ids.is_some(),
        )?;
        validate_attachments(&mut input.images)?;
        Ok(json_response(
            StatusCode::ACCEPTED,
            &create(input, profile).await?,
        )?)
    })
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct QueueReadResponse<'a> {
    success: bool,
    chat_id: &'a str,
    control: ClientChatExecutionControlState,
}

async fn read_queue(
    registry: &ChatRegistry,
    queries: &dyn ChatExecutionQueries,
    url: &Url,
) -> RouteResult {
    let chat_id = url
        .query_pairs()
        .find_map(|(key, value)| (key == "chatId").then_some(value));
    let Some(chat_id) = chat_id.as_deref().filter(|chat_id| !chat_id.is_empty()) else {
        return RouteError::envelope(
            StatusCode::BAD_REQUEST,
            ErrorCode::VALIDATION_FAILED.as_str(),
            "chatId query parameter is required",
            false,
        )
        .into_response();
    };
    if !registry.has_chat(chat_id) {
        return RouteError::envelope(
            StatusCode::NOT_FOUND,
            ErrorCode::SESSION_NOT_FOUND.as_str(),
            "Session not found",
            false,
        )
        .into_response();
    }
    let control = queries.read_chat_execution_control(chat_id).await?;
    Ok(json_response(
        StatusCode::OK,
        &QueueReadResponse {
            success: true,
            chat_id,
            control: to_client_chat_execution_control_state(&control),
        },
    )?)
}

#[derive(Clone, Copy)]
enum QueueCommand {
    Replace,
    Delete,
    Move,
    Clear,
    Pause,
    Resume,
}

async fn write_queue(
    commands: &Rc<QueueCommands>,
    command: QueueCommand,
    body: &Value,
) -> RouteResult {
    use QueueCommand::*;
    match command {
        Replace => {
            let input: QueueEntryReplaceCommandRequest = typed(body)?;
            Ok(json_response(
                StatusCode::OK,
                &commands.replace(input).await?,
            )?)
        }
        Delete => {
            let input: QueueEntryDeleteCommandRequest = typed(body)?;
            Ok(json_response(
                StatusCode::OK,
                &commands.delete(input).await?,
            )?)
        }
        Move => {
            let input: QueueEntryMoveCommandRequest = typed(body)?;
            Ok(json_response(
                StatusCode::OK,
                &commands.move_entry(input).await?,
            )?)
        }
        Clear | Pause => {
            let input: QueueMutationBody = typed(body)?;
            let action = if matches!(command, Clear) {
                QueueAction::Clear
            } else {
                QueueAction::Pause
            };
            Ok(json_response(
                StatusCode::OK,
                &commands
                    .mutate(input.chat_id.into_chat_id(), action)
                    .await?,
            )?)
        }
        Resume => {
            let input: QueueResumeBody = typed(body)?;
            Ok(json_response(
                StatusCode::OK,
                &commands
                    .mutate(
                        input.chat_id.into_chat_id(),
                        QueueAction::Resume {
                            pause_id: input.pause_id.into_string(),
                        },
                    )
                    .await?,
            )?)
        }
    }
}

pub fn create_chat_run_routes(
    preambles: Rc<ChatPreambleSelectionService>,
    registry: Rc<ChatRegistry>,
    commands: Rc<SessionCommands>,
    handoffs: Rc<HandoffCommands>,
) -> RouteMap<Route> {
    chat_run_routes(async move |path, mut input, context| {
        if let Some(ids) = input.add_preamble_ids.take() {
            preambles
                .add(&input.chat_id, &input.transcript_view_id, ids, false)
                .await?;
        }
        run_chat(&registry, &commands, &handoffs, path, input, context).await
    })
}

fn chat_run_routes(
    dispatch: impl AsyncFn(&str, AgentRunCommandRequest, HttpRouteContext) -> RouteResult + 'static,
) -> RouteMap<Route> {
    let dispatch = Rc::new(dispatch);
    let post = Route::shared(Default::default(), move |mut request, context| {
        let dispatch = dispatch.clone();
        async move {
            let mut input: AgentRunCommandRequest = request
                .read_json_request(ErrorCode::VALIDATION_FAILED.as_str())
                .await?;
            let include_transcripts = context.chat_list_access().transcript_previews;
            let result = async {
                input_profile(
                    context.browser_principal().is_some(),
                    input.add_preamble_ids.is_some(),
                )?;
                validate_attachments(&mut input.images)?;
                if input.handoff.is_some() {
                    request.disable_idle_timeout();
                }
                let path = request.addressed_path();
                dispatch(path, input, context).await
            }
            .await;
            match result {
                Ok(reply) => Ok(reply),
                Err(error) if !include_transcripts => command_error(error),
                Err(error) => command_error_with_control(error),
            }
        }
    })
    .workspace_mutation();
    RouteMap::from([("/api/v1/chats/run".into(), [(Method::POST, post)].into())])
}

async fn run_chat(
    registry: &ChatRegistry,
    commands: &Rc<SessionCommands>,
    handoffs: &Rc<HandoffCommands>,
    path: &str,
    input: AgentRunCommandRequest,
    context: HttpRouteContext,
) -> RouteResult {
    let chat_id = input.chat_id.clone();
    let include_transcripts = context.chat_list_access().transcript_previews;
    let result = if input.handoff.is_some() {
        context.assert_current()?;
        if context.browser_principal().is_some() {
            handoffs.submit_browser_run(input).await?
        } else {
            handoffs
                .submit_run_with_authority(input, context.executor_authority())
                .await?
        }
    } else {
        commands
            .support
            .with_chat_mutation_locks(std::slice::from_ref(&chat_id), {
                let commands = commands.clone();
                move |deadline| async move {
                    context.assert_current()?;
                    match context.executor_authority() {
                        Some(authority) => {
                            commands
                                .submit_cli_run_locked(input, deadline, &authority)
                                .await
                        }
                        None if context.browser_principal().is_some() => {
                            commands.submit_browser_run_locked(input, deadline).await
                        }
                        None => commands.submit_direct_run_locked(input, deadline).await,
                    }
                }
            })
            .await?
    };
    let relationships = result.chat.as_option().map_or_else(
        || relationships(registry, chat_id.as_str()),
        |chat| PartialChatRelationships {
            parent_chat_id: chat.parent_chat_id.clone().into(),
            lineage: chat.lineage.clone().into(),
        },
    );
    let location = receipt_location(path, &result.accepted.chat_id, &result.accepted.turn_id)?;
    #[derive(Serialize)]
    struct RunReply {
        #[serde(flatten)]
        accepted: AgentTurnAcknowledgement,
        #[serde(skip_serializing_if = "OptionalNullable::is_absent")]
        chat: OptionalNullable<ProjectedChatListEntry>,
        #[serde(flatten)]
        relationships: PartialChatRelationships,
    }
    let chat = if !include_transcripts || result.chat.is_absent() {
        OptionalNullable::ABSENT
    } else {
        result
            .chat
            .as_option()
            .cloned()
            .map(ProjectedChatListEntry)
            .into()
    };
    let mut reply = json_response(
        StatusCode::ACCEPTED,
        &RunReply {
            accepted: result.accepted,
            chat,
            relationships,
        },
    )?;
    reply.headers_mut().insert(LOCATION, location);
    Ok(reply)
}

fn receipt_location(
    path: &str,
    chat_id: &garcon_contract::chat_id::ChatId,
    turn_id: &str,
) -> Result<HeaderValue, InvalidHeaderValue> {
    let directory = &path[..path.rfind('/').map_or(0, |slash| slash + 1)];
    let query = form_urlencoded::Serializer::new(String::new())
        .append_pair("chatId", chat_id.as_str())
        .append_pair("turnId", turn_id)
        .finish();
    HeaderValue::from_str(&format!("{directory}turn-receipt?{query}"))
}

fn relationships(registry: &ChatRegistry, chat_id: &str) -> PartialChatRelationships {
    let chat = registry.get_chat(chat_id);
    PartialChatRelationships {
        parent_chat_id: chat
            .as_ref()
            .and_then(|chat| chat.parent_chat_id.clone())
            .into(),
        lineage: chat.and_then(|chat| chat.lineage).into(),
    }
}

pub fn create_chat_clear_routes(service: Rc<TranscriptClearService>) -> RouteMap<Route> {
    clear_routes(async move |request, signal| service.clear(request, signal).await)
}

fn clear_routes(
    clear: impl AsyncFn(
        garcon_contract::chat_clear::ClearChatRequest,
        tokio_util::sync::CancellationToken,
    ) -> Result<garcon_contract::chat_clear::ClearChatResponse, Box<dyn Error>>
    + 'static,
) -> RouteMap<Route> {
    let clear = Rc::new(clear);
    let post = Route::new(Default::default(), move |request, _, _| {
        let clear = clear.clone();
        async move {
            let signal = request.body().cancellation().clone();
            let body: ClearBody =
                read_json_request(request, ErrorCode::VALIDATION_FAILED.as_str()).await?;
            let outcome = async {
                let input = clear_request(body)?;
                Ok(json_response(StatusCode::OK, &clear(input, signal).await?)?)
            }
            .await;
            outcome.or_else(|error| RouteError::reported(error).into_response())
        }
    })
    .workspace_mutation();
    RouteMap::from([("/api/v1/chats/clear".into(), [(Method::POST, post)].into())])
}

#[cfg(test)]
mod clear_tests;
#[cfg(test)]
mod error_tests;
#[cfg(test)]
mod object_form_tests;
#[cfg(test)]
mod queue_entry_tests;
#[cfg(test)]
mod receipt_location_tests;
#[cfg(test)]
mod run_tests;

fn validation(
    error: garcon_contract::command_request_validation::CommandRequestValidationError,
) -> DomainError {
    DomainError::new_validation(error.to_string())
}

fn typed<T: DeserializeOwned>(body: &Value) -> Result<T, Box<dyn Error>> {
    deserialize_request(body, ErrorCode::VALIDATION_FAILED.as_str()).map_err(|invalid| {
        if invalid.is_unsupported_shape() {
            invalid.into()
        } else {
            DomainError::new_validation(invalid.message().to_owned()).into()
        }
    })
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct QueueMutationBody {
    chat_id: CommandChatId,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct QueueResumeBody {
    chat_id: CommandChatId,
    pause_id: NonEmptyTrimmedString,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ClearBody {
    chat_id: CommandChatId,
    transcript_view_id: NonEmptyTrimmedString,
    last_ordinal: JsSafeU64,
    target: ClearTargetBody,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ClearTargetBody {
    kind: ClearTargetKind,
    #[serde(default)]
    ordinal: OptionalNullable<JsSafeU64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "kebab-case")]
enum ClearTargetKind {
    All,
    BeforeMessage,
}

fn clear_request(body: ClearBody) -> Result<ClearChatRequest, DomainError> {
    let last_ordinal = body.last_ordinal.get();
    let invalid = || DomainError::new_validation("A valid clear target is required".to_owned());
    let target = match body.target.kind {
        ClearTargetKind::All if body.target.ordinal.is_absent() => ClearChatTarget::All,
        ClearTargetKind::All => return Err(invalid()),
        ClearTargetKind::BeforeMessage => {
            let ordinal = body
                .target
                .ordinal
                .as_option()
                .map(|ordinal| ordinal.get())
                .filter(|&ordinal| ordinal >= 1 && ordinal <= last_ordinal)
                .ok_or_else(invalid)?;
            ClearChatTarget::BeforeMessage { ordinal }
        }
    };
    Ok(ClearChatRequest {
        chat_id: body.chat_id.into_chat_id(),
        transcript_view_id: body.transcript_view_id.into_string(),
        last_ordinal,
        target,
    })
}

fn command_error(error: Box<dyn Error>) -> RouteResult {
    if garcon_execution::chat_selection_service::preamble_selection_partial(error.as_ref())
        .is_some()
    {
        return super::chat_preambles::update_reply(Err(error));
    }
    match command_refusal(error.as_ref()) {
        Some(CommandRefusal::Validation(validation)) => validation_reply(validation),
        Some(CommandRefusal::StartProjectUnavailable(refusal)) => {
            validation_reply(&refusal.validation)
        }
        Some(CommandRefusal::ExecutionControl(refusal)) => validation_reply(&refusal.validation),
        Some(
            CommandRefusal::QueueEntryMutation(_)
            | CommandRefusal::QueuePauseChanged(_)
            | CommandRefusal::QueueEntrySteer(_)
            | CommandRefusal::SteerDelivery(_),
        )
        | None => agent_error(error),
    }
}

fn validation_reply(validation: &CommandValidationError) -> RouteResult {
    RouteError::envelope(
        status_code(validation.status),
        validation.code.as_str(),
        validation.message.clone(),
        validation.retryable,
    )
    .into_response()
}

fn agent_error(error: Box<dyn Error>) -> RouteResult {
    let refusal = match agent_failure(error.as_ref()) {
        Some(AgentFailure::Integration(agent)) => agent_status(agent.code).map(|status| {
            RouteError::envelope(
                status,
                agent.code.as_str(),
                agent.message.clone(),
                agent.retryable,
            )
        }),
        Some(AgentFailure::Call(_)) | None => None,
    };
    refusal
        .unwrap_or_else(|| RouteError::reported(error))
        .into_response()
}

fn agent_status(code: AgentIntegrationErrorCode) -> Option<StatusCode> {
    match code {
        AgentIntegrationErrorCode::SESSION_BUSY => Some(StatusCode::CONFLICT),
        AgentIntegrationErrorCode::UNAVAILABLE => Some(StatusCode::SERVICE_UNAVAILABLE),
        AgentIntegrationErrorCode::TIMEOUT => Some(StatusCode::GATEWAY_TIMEOUT),
        _ => None,
    }
}

fn command_error_with_control(error: Box<dyn Error>) -> RouteResult {
    match command_refusal(error.as_ref()) {
        Some(CommandRefusal::ExecutionControl(refusal)) => control_error(
            &refusal.validation.message,
            refusal.validation.code,
            refusal.validation.status,
            refusal.validation.retryable,
            &refusal.control,
        ),
        Some(
            CommandRefusal::Validation(_)
            | CommandRefusal::StartProjectUnavailable(_)
            | CommandRefusal::QueueEntryMutation(_)
            | CommandRefusal::QueuePauseChanged(_)
            | CommandRefusal::QueueEntrySteer(_)
            | CommandRefusal::SteerDelivery(_),
        )
        | None => command_error(error),
    }
}

fn queue_error(error: Box<dyn Error>) -> RouteResult {
    match command_refusal(error.as_ref()) {
        Some(
            CommandRefusal::QueueEntryMutation(QueueEntryMutationError { domain, control })
            | CommandRefusal::QueuePauseChanged(QueuePauseChangedError { domain, control }),
        ) => control_error(
            &domain.message,
            domain.code,
            domain.status,
            domain.retryable,
            control,
        ),
        Some(
            CommandRefusal::Validation(_)
            | CommandRefusal::StartProjectUnavailable(_)
            | CommandRefusal::ExecutionControl(_)
            | CommandRefusal::QueueEntrySteer(_)
            | CommandRefusal::SteerDelivery(_),
        )
        | None => command_error(error),
    }
}

fn control_error(
    error: &str,
    error_code: ErrorCode,
    status: u16,
    retryable: bool,
    control: &StoredChatExecutionControlState,
) -> RouteResult {
    let control = to_client_chat_execution_control_state(control);
    let envelope = Envelope::new(
        StatusCode::from_u16(status)?,
        error_code.as_str(),
        error,
        retryable,
    )
    .with_field("control", Some(&control))?;
    RouteError::from(envelope).into_response()
}
