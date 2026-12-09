//! Telegram token, recipient, and test routes.

use std::{future::Future, rc::Rc};

use async_trait::async_trait;
use garcon_base::{
    errors::{ErrorInput, error_message},
    event_loop::{microtask_hop, spawn_started},
    http_error::{json_error, json_error_from_unknown},
    json_file_store::{CorruptStateFileError, ReadJsonStateError},
    tracked_tasks::TrackedTasks,
};
use garcon_interface::resources::ExecutorResult;
use garcon_js::{Number, trim};
use garcon_stores::{
    settings::SettingsStore,
    telegram_settings_store::{
        TelegramBotIdentity, TelegramLinkResolution, TelegramPendingRecipientLink,
        TelegramSettingsStore,
    },
};
use http::{Method, Response, StatusCode};
use serde::Serialize;
use serde_json::{Map, Value};
use tokio_util::{sync::CancellationToken, task::TaskTracker};

use super::app_settings::{AppSettingsSnapshot, RemoteSettingsSource};
use crate::{
    compose_routes::RouteMap,
    http_route::shutting_down,
    http_route_types::{
        LoggedRouteFailure, Route, RouteMetadata, RouteResponse, RouteResult, own_detached_route,
    },
    json_route::{json_response, read_json_body, unknown_error_response},
};

const TELEGRAM_LINK_POLL_SECONDS: f64 = 20.0;

/// The Telegram notifier as these routes use it. The notifier belongs to the
/// controller, which depends on this crate.
#[async_trait(?Send)]
pub trait TelegramDelivery {
    fn is_configured(&self) -> bool;
    fn set_bot_token(&self, bot_token: &str);
    async fn send_text(&self, chat_id: &str, message: &str) -> bool;
    async fn bot_identity(&self, bot_token: Option<&str>) -> ExecutorResult<TelegramBotIdentity>;
    async fn resolve_link(
        &self,
        link_code: &str,
        offset: Option<Number>,
        timeout_seconds: Number,
    ) -> ExecutorResult<TelegramLinkResolution>;
}

#[derive(Clone)]
pub struct TelegramRouteServices {
    pub delivery: Rc<dyn TelegramDelivery>,
    pub telegram: Rc<TelegramSettingsStore>,
    pub settings: Rc<SettingsStore>,
    pub remote_settings: Rc<dyn RemoteSettingsSource>,
    /// Telegram requests that shutdown may cancel before they admit persistence.
    pub requests: TrackedTasks,
    /// Persistence a request has admitted. Shutdown drains it, never cancels it.
    pub writes: TaskTracker,
}

#[derive(Clone, Copy)]
enum Action {
    Test,
    TokenTest,
    PutToken,
    DeleteToken,
    Link,
    Resolve,
    DeleteRecipient,
}

#[derive(Clone, Copy)]
enum Body {
    Ignored,
    Json,
}

pub fn create_telegram_routes(services: TelegramRouteServices) -> RouteMap<Route> {
    let route = |action, body| {
        let services = services.clone();
        let route = Route::new(RouteMetadata::default(), move |request, _, context| {
            let services = services.clone();
            async move {
                let signal = request.body().cancellation().clone();
                let raw = match body {
                    Body::Ignored => Value::Null,
                    Body::Json => read_json_body(request).await?,
                };
                dispatch(services, action, raw, context, signal).await
            }
        });
        if matches!(action, Action::Test | Action::TokenTest) {
            route
        } else {
            route.workspace_mutation()
        }
    };
    use Action::*;
    RouteMap::from([
        (
            "/api/v1/app/telegram/test".into(),
            [(Method::POST, route(Test, Body::Ignored))].into(),
        ),
        (
            "/api/v1/app/telegram/token/test".into(),
            [(Method::POST, route(TokenTest, Body::Json))].into(),
        ),
        (
            "/api/v1/app/telegram/token".into(),
            [
                (Method::PUT, route(PutToken, Body::Json)),
                (Method::DELETE, route(DeleteToken, Body::Ignored)),
            ]
            .into(),
        ),
        (
            "/api/v1/app/telegram/recipient/link".into(),
            [(Method::POST, route(Link, Body::Ignored))].into(),
        ),
        (
            "/api/v1/app/telegram/recipient/resolve".into(),
            [(Method::POST, route(Resolve, Body::Ignored))].into(),
        ),
        (
            "/api/v1/app/telegram/recipient".into(),
            [(Method::DELETE, route(DeleteRecipient, Body::Ignored))].into(),
        ),
    ])
}

async fn dispatch(
    services: TelegramRouteServices,
    action: Action,
    raw: Value,
    context: crate::http_route_types::HttpRouteContext,
    signal: CancellationToken,
) -> RouteResult {
    let (requests, writes) = (services.requests.clone(), services.writes.clone());
    let run = async move {
        let handle = handle(&services, action, &raw, &context);
        if matches!(action, Action::Resolve) {
            tokio::select! {
                biased;
                () = signal.cancelled() => Ok(Response::builder().status(499).body(None)?),
                reply = handle => reply,
            }
        } else {
            handle.await
        }
    };
    if matches!(
        action,
        Action::DeleteToken | Action::Link | Action::DeleteRecipient
    ) {
        // Nothing to read from Telegram: the whole handler is an admitted write.
        spawn_started(writes.track_future(own_detached_route("http.telegram.write", run))).await?
    } else {
        requests
            .spawn_started(own_detached_route("http.telegram.request", run))
            .await?
            .unwrap_or_else(|| Ok(shutting_down()))
    }
}

async fn handle(
    services: &TelegramRouteServices,
    action: Action,
    raw: &Value,
    context: &crate::http_route_types::HttpRouteContext,
) -> RouteResult {
    use Action::*;
    match action {
        Test => reply_to_test(test(services).await),
        TokenTest => token_test(services, &as_json_body(raw))
            .await
            .or_else(|error| unknown_error_response(error.as_ref())),
        PutToken => put_token(services, &as_json_body(raw), context)
            .await
            .or_else(|error| unknown_error_response(error.as_ref())),
        DeleteToken => delete_token(services)
            .await
            .or_else(|error| unknown_error_response(error.as_ref())),
        Link => reply_or_corrupt(link(services).await),
        Resolve => reply_or_corrupt(resolve(services, context).await),
        DeleteRecipient => delete_recipient(services)
            .await
            .or_else(|error| unknown_error_response(error.as_ref())),
    }
}

async fn test(services: &TelegramRouteServices) -> ExecutorResult<RouteResponse> {
    if !services.delivery.is_configured() {
        return Ok(json_error(
            "Telegram bot token is not configured",
            StatusCode::BAD_REQUEST,
            None,
            None,
            None,
        )
        .map(Some));
    }
    let chat_id = services.telegram.recipient_chat_id();
    if chat_id.is_empty() {
        return Ok(json_error(
            "Telegram recipient is not linked",
            StatusCode::BAD_REQUEST,
            None,
            None,
            None,
        )
        .map(Some));
    }
    if !services
        .delivery
        .send_text(
            &chat_id,
            "Garcon: test notification. Your Telegram integration is working.",
        )
        .await
    {
        return Ok(json_error(
            "Telegram delivery failed. Check your bot token and linked recipient.",
            StatusCode::BAD_GATEWAY,
            Some("telegram_delivery_failed"),
            Some(false),
            None,
        )
        .map(Some));
    }
    Ok(json_response(
        StatusCode::OK,
        &Map::from_iter([("success".to_owned(), Value::Bool(true))]),
    )?)
}

fn token_test_failed(error: &(dyn std::error::Error + 'static)) -> RouteResult {
    Ok(json_error(
        "Telegram token test failed",
        StatusCode::BAD_REQUEST,
        Some("telegram_token_test_failed"),
        Some(false),
        Some(error.to_string()),
    )
    .map(Some))
}

fn link_changed_response() -> RouteResponse {
    json_error(
        "Telegram link expired or changed. Start a new link.",
        StatusCode::CONFLICT,
        Some("telegram_link_changed"),
        Some(false),
        None,
    )
    .map(Some)
}

fn bot_token(body: &Map<String, Value>) -> &str {
    body.get("botToken")
        .and_then(Value::as_str)
        .map_or("", trim)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct BotReply<'a> {
    success: bool,
    bot: TelegramBotIdentityReply<'a>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct TelegramBotIdentityReply<'a> {
    id: &'a Number,
    username: &'a str,
    first_name: &'a str,
}

async fn token_test(
    services: &TelegramRouteServices,
    body: &Map<String, Value>,
) -> ExecutorResult<RouteResponse> {
    let bot_token = bot_token(body);
    let saved;
    let token = if bot_token.is_empty() {
        saved = services.telegram.bot_token();
        saved.as_str()
    } else {
        bot_token
    };
    let identity = match services.delivery.bot_identity(Some(token)).await {
        Ok(identity) => identity,
        Err(error) => return token_test_failed(error.as_ref()),
    };
    Ok(json_response(
        StatusCode::OK,
        &BotReply {
            success: true,
            bot: TelegramBotIdentityReply {
                id: &identity.id,
                username: &identity.username,
                first_name: &identity.first_name,
            },
        },
    )?)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Changed<'a> {
    success: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    link_url: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<&'a str>,
    settings: &'a AppSettingsSnapshot,
}

async fn put_token(
    services: &TelegramRouteServices,
    body: &Map<String, Value>,
    context: &crate::http_route_types::HttpRouteContext,
) -> ExecutorResult<RouteResponse> {
    let bot_token = bot_token(body);
    if bot_token.is_empty() {
        return Ok(json_error(
            "botToken is required",
            StatusCode::BAD_REQUEST,
            Some("telegram_bot_token_required"),
            Some(false),
            None,
        )
        .map(Some));
    }
    let reply = services.delivery.bot_identity(Some(bot_token)).await;
    microtask_hop().await;
    let identity = match reply {
        Ok(identity) => identity,
        Err(error) => return token_test_failed(error.as_ref()),
    };
    let bot_token = bot_token.to_owned();
    context.assert_workspace_write()?;
    persist(services, |services| async move {
        services
            .telegram
            .set_bot_token(&bot_token, identity)
            .await?;
        services.delivery.set_bot_token(&bot_token);
        services.telegram.begin_recipient_link().await?;
        saved(&services).await
    })
    .await
}

async fn delete_token(services: &TelegramRouteServices) -> ExecutorResult<RouteResponse> {
    services.telegram.clear_bot_token().await?;
    services.delivery.set_bot_token("");
    let telegram = Map::from_iter([("enabled".to_owned(), Value::Bool(false))]);
    let notifications = Map::from_iter([("telegram".to_owned(), Value::Object(telegram))]);
    services
        .settings
        .set_ui_settings(&Map::from_iter([(
            "notifications".to_owned(),
            Value::Object(notifications),
        )]))
        .await?;
    saved(services).await
}

async fn link(services: &TelegramRouteServices) -> ExecutorResult<RouteResponse> {
    let link_url = services.telegram.begin_recipient_link().await?;
    let snapshot = services.remote_settings.remote_settings_snapshot().await?;
    Ok(json_response(
        StatusCode::OK,
        &Changed {
            success: true,
            link_url: Some(&link_url),
            error: None,
            settings: &snapshot,
        },
    )?)
}

async fn resolve(
    services: &TelegramRouteServices,
    context: &crate::http_route_types::HttpRouteContext,
) -> ExecutorResult<RouteResponse> {
    let Some(pending) = services.telegram.pending_recipient_link() else {
        return Ok(link_changed_response());
    };
    let result = services
        .delivery
        .resolve_link(
            &pending.link_code,
            pending.offset,
            Number(TELEGRAM_LINK_POLL_SECONDS),
        )
        .await;
    microtask_hop().await;
    let result = result?;
    context.assert_workspace_write()?;
    persist(services, |services| async move {
        link_result(&services, &pending, result).await
    })
    .await
}

async fn link_result(
    services: &TelegramRouteServices,
    expected: &TelegramPendingRecipientLink,
    result: TelegramLinkResolution,
) -> ExecutorResult<RouteResponse> {
    let unresolved = result.recipient.is_none();
    if !services
        .telegram
        .apply_recipient_link_result(expected, result)
        .await?
    {
        return Ok(link_changed_response());
    }
    let snapshot = services.remote_settings.remote_settings_snapshot().await?;
    let (success, error) = if unresolved {
        (false, Some("No matching Telegram /start message found yet"))
    } else {
        (true, None)
    };
    Ok(json_response(
        StatusCode::OK,
        &Changed {
            success,
            link_url: None,
            error,
            settings: &snapshot,
        },
    )?)
}

async fn delete_recipient(services: &TelegramRouteServices) -> ExecutorResult<RouteResponse> {
    services.telegram.clear_recipient().await?;
    saved(services).await
}

// The reply to a mutation that leaves no pending link.
async fn saved(services: &TelegramRouteServices) -> ExecutorResult<RouteResponse> {
    let snapshot = services.remote_settings.remote_settings_snapshot().await?;
    Ok(json_response(
        StatusCode::OK,
        &Changed {
            success: true,
            link_url: None,
            error: None,
            settings: &snapshot,
        },
    )?)
}

// Admits persistence once Telegram has answered. The write outlives the request
// that awaits it: shutdown drains it, and cancelling the request spares it.
async fn persist<F, Fut>(services: &TelegramRouteServices, write: F) -> RouteResult
where
    F: FnOnce(TelegramRouteServices) -> Fut,
    Fut: Future<Output = RouteResult> + 'static,
{
    let write = own_detached_route("http.telegram.persist", write(services.clone()));
    spawn_started(services.writes.track_future(write)).await?
}

fn as_json_body(value: &Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

// The test route answers a notifier failure with the status its message asks for.
fn reply_to_test(result: ExecutorResult<RouteResponse>) -> RouteResult {
    match result {
        Ok(response) => Ok(response),
        Err(error) => {
            let message = error_message(ErrorInput::Error(error.as_ref()), None);
            let status = if message.starts_with("Telegram ") || message.contains("bot token") {
                StatusCode::BAD_REQUEST
            } else {
                StatusCode::INTERNAL_SERVER_ERROR
            };
            Ok(
                json_error_from_unknown(
                    ErrorInput::Error(error.as_ref()),
                    Some(status),
                    None,
                    None,
                )
                .map(Some),
            )
        }
    }
}

// `jsonErrorFromCorruptStateFile(error) ?? jsonErrorFromUnknown(error, 400)`.
fn reply_or_corrupt(result: ExecutorResult<RouteResponse>) -> RouteResult {
    match result {
        Ok(response) => Ok(response),
        // A panic in the persisting write was already logged as an unhandled route error.
        Err(error) if error.is::<LoggedRouteFailure>() => unknown_error_response(error.as_ref()),
        Err(error) => {
            let corrupt = error.is::<CorruptStateFileError>()
                || matches!(
                    error.downcast_ref::<ReadJsonStateError>(),
                    Some(ReadJsonStateError::Corrupt(_))
                );
            Ok(json_error_from_unknown(
                ErrorInput::Error(error.as_ref()),
                (!corrupt).then_some(StatusCode::BAD_REQUEST),
                None,
                None,
            )
            .map(Some))
        }
    }
}

#[cfg(test)]
mod tests;
