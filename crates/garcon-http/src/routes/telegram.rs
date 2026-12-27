use std::{cell::Cell, error::Error, fmt::Display, future::Future, rc::Rc, time::Duration};

use async_trait::async_trait;
use garcon_base::{
    errors::{ErrorInput, error_message},
    event_loop::spawn_started,
    log::{Logger, create_logger},
    sensitive::SensitiveString,
    tracked_tasks::TrackedTasks,
};
use garcon_contract::{
    error_codes::ErrorCode, js_safe_u64::JsSafeU64, strict_json,
    trimmed_string::NonEmptyTrimmedString,
};
use garcon_interface::{domain_error::DomainError, resources::ExecutorResult};
use garcon_js::Number;
use garcon_stores::{
    persistence::WriteAdmission,
    settings::SettingsStore,
    telegram_settings_store::{
        TelegramBotIdentity, TelegramDeliveryTarget, TelegramLinkResolution,
        TelegramPendingRecipientLink, TelegramRecipientLink, TelegramSettingsStore,
    },
};
use http::{Method, Response, StatusCode};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use tokio_util::{sync::CancellationToken, task::TaskTracker};
use url::Url;

use super::{
    app_settings::{AppSettingsSnapshot, RemoteSettingsSource},
    executor_target::query_value,
};
use crate::{
    compose_routes::RouteMap,
    http_route_types::{Route, RouteMetadata, RouteResponse, RouteResult, own_detached_route},
    json_route::{json_response, read_json_body},
    route_error::{RouteError, shutting_down},
};

const UNREPORTED_CHANGE: &str = "The Telegram change was processed, but its result could not be loaded. Reload settings to see the current state.";
const PARTIAL_TOKEN_CLEAR: &str = "Telegram notifications were turned off, but the bot token could not be removed. Reload settings and try again.";
const TELEGRAM_LINK_POLL: Duration = Duration::from_secs(20);

#[async_trait(?Send)]
pub trait TelegramDelivery {
    fn is_configured(&self) -> bool;
    async fn send_text(&self, target: TelegramDeliveryTarget, message: &str) -> bool;
    async fn bot_identity(&self, bot_token: Option<&str>) -> ExecutorResult<TelegramBotIdentity>;
    async fn resolve_link(
        &self,
        link: &TelegramPendingRecipientLink,
        timeout_seconds: Number,
    ) -> ExecutorResult<TelegramLinkResolution>;
}

#[derive(Clone)]
pub struct TelegramRouteServices {
    pub delivery: Rc<dyn TelegramDelivery>,
    pub telegram: Rc<TelegramSettingsStore>,
    pub settings: Rc<SettingsStore>,
    pub remote_settings: Rc<dyn RemoteSettingsSource>,
    pub requests: TrackedTasks,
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

impl Action {
    fn changes_settings(self) -> bool {
        !matches!(self, Self::Test | Self::TokenTest)
    }
}

#[derive(Clone, Copy)]
enum Body {
    Json,
    Query,
}

pub fn create_telegram_routes(services: TelegramRouteServices) -> RouteMap<Route> {
    let route = |action, body| {
        let services = services.clone();
        let route = Route::new(RouteMetadata::sensitive(), move |request, url, context| {
            let services = services.clone();
            async move {
                let signal = request.body().cancellation().clone();
                let raw = match body {
                    Body::Json => read_json_body(request).await?,
                    Body::Query => query_body(&url),
                };
                dispatch(services, action, raw, context, signal).await
            }
        });
        if action.changes_settings() {
            route.workspace_mutation()
        } else {
            route
        }
    };
    use Action::*;
    RouteMap::from([
        (
            "/api/v1/app/telegram/test".into(),
            [(Method::POST, route(Test, Body::Query))].into(),
        ),
        (
            "/api/v1/app/telegram/token/test".into(),
            [(Method::POST, route(TokenTest, Body::Json))].into(),
        ),
        (
            "/api/v1/app/telegram/token".into(),
            [
                (Method::PUT, route(PutToken, Body::Json)),
                (Method::DELETE, route(DeleteToken, Body::Query)),
            ]
            .into(),
        ),
        (
            "/api/v1/app/telegram/recipient/link".into(),
            [(Method::POST, route(Link, Body::Query))].into(),
        ),
        (
            "/api/v1/app/telegram/recipient/resolve".into(),
            [(Method::POST, route(Resolve, Body::Query))].into(),
        ),
        (
            "/api/v1/app/telegram/recipient".into(),
            [(Method::DELETE, route(DeleteRecipient, Body::Query))].into(),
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
    let admission = action
        .changes_settings()
        .then(|| Rc::new(services.telegram.admit_change()));
    let run = async move {
        let change = Change {
            services: &services,
            context: &context,
            admission: admission.clone(),
        };
        let handle = handle(change, action, &raw);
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
        spawn_started(writes.track_future(own_detached_route("http.telegram.write", run))).await?
    } else {
        requests
            .spawn_started(own_detached_route("http.telegram.request", run))
            .await?
            .unwrap_or_else(|| Ok(shutting_down()))
    }
}

struct Change<'a> {
    services: &'a TelegramRouteServices,
    context: &'a crate::http_route_types::HttpRouteContext,
    admission: Option<Rc<WriteAdmission>>,
}

async fn handle(change: Change<'_>, action: Action, raw: &Value) -> RouteResult {
    use Action::*;
    let services = change.services;
    match action {
        Test => reply_to_test(test(services, raw).await),
        TokenTest => token_test(services, raw).await.or_else(reported),
        PutToken => put_token(change, raw).await.or_else(reported),
        DeleteToken => delete_token(services, raw).await.or_else(reported),
        Link => reply_or_corrupt(link(services, raw).await),
        Resolve => reply_or_corrupt(resolve(change, raw).await),
        DeleteRecipient => delete_recipient(services, raw).await.or_else(reported),
    }
}

async fn test(services: &TelegramRouteServices, body: &Value) -> ExecutorResult<RouteResponse> {
    let target = services
        .telegram
        .delivery_target_at(expected_revision(body)?)?;
    if !services.delivery.is_configured() {
        return RouteError::envelope(
            StatusCode::BAD_REQUEST,
            ErrorCode::VALIDATION_FAILED.as_str(),
            "Telegram bot token is not configured",
            false,
        )
        .into_response();
    }
    let Some(target) = target else {
        return RouteError::envelope(
            StatusCode::BAD_REQUEST,
            ErrorCode::VALIDATION_FAILED.as_str(),
            "Telegram recipient is not linked",
            false,
        )
        .into_response();
    };
    if !services
        .delivery
        .send_text(
            target,
            "Garcon: test notification. Your Telegram integration is working.",
        )
        .await
    {
        return RouteError::envelope(
            StatusCode::BAD_GATEWAY,
            "telegram_delivery_failed",
            "Telegram delivery failed. Check your bot token and linked recipient.",
            false,
        )
        .into_response();
    }
    Ok(json_response(
        StatusCode::OK,
        &Map::from_iter([("success".to_owned(), Value::Bool(true))]),
    )?)
}

fn token_test_failed(error: &(dyn std::error::Error + 'static)) -> RouteResult {
    RouteError::envelope_with_details(
        StatusCode::BAD_REQUEST,
        "telegram_token_test_failed",
        "Telegram token test failed",
        false,
        error.to_string(),
    )
    .into_response()
}

fn link_changed_response() -> RouteResult {
    RouteError::envelope(
        StatusCode::CONFLICT,
        "telegram_link_changed",
        "Telegram link expired or changed. Start a new link.",
        false,
    )
    .into_response()
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct TokenInput {
    bot_token: NonEmptyTrimmedString,
}

fn query_body(url: &Url) -> Value {
    let revision = query_value(url, "expectedRevision").and_then(|text| text.parse::<u64>().ok());
    serde_json::json!({
        "expectedRevision": revision,
        "linkId": query_value(url, "linkId"),
    })
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RevisionInput {
    expected_revision: JsSafeU64,
}

fn expected_revision(body: &Value) -> Result<u64, DomainError> {
    strict_json::decode::<RevisionInput>(body)
        .map(|input| input.expected_revision.get())
        .map_err(|_| DomainError::new_validation("expectedRevision is required"))
}

fn bot_token(body: &Value) -> Option<SensitiveString> {
    strict_json::decode::<TokenInput>(body)
        .ok()
        .map(|input| SensitiveString::new(input.bot_token.into_string()))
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
    body: &Value,
) -> ExecutorResult<RouteResponse> {
    let bot_token = bot_token(body);
    if bot_token.is_none() {
        services
            .telegram
            .assert_revision(expected_revision(body)?)?;
    }
    let identity = match services
        .delivery
        .bot_identity(bot_token.as_ref().map(SensitiveString::expose))
        .await
    {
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
    link_id: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<&'a str>,
    telegram_revision: u64,
    settings: &'a AppSettingsSnapshot,
}

async fn put_token(change: Change<'_>, body: &Value) -> ExecutorResult<RouteResponse> {
    let services = change.services;
    let Some(bot_token) = bot_token(body) else {
        return RouteError::envelope(
            StatusCode::BAD_REQUEST,
            "telegram_bot_token_required",
            "botToken is required",
            false,
        )
        .into_response();
    };
    let expected = expected_revision(body)?;
    let identity = match services
        .delivery
        .bot_identity(Some(bot_token.expose()))
        .await
    {
        Ok(identity) => identity,
        Err(error) => return token_test_failed(error.as_ref()),
    };
    change
        .persist(|services| async move {
            let revision = services
                .telegram
                .set_bot_token(&bot_token, identity, expected)
                .await?;
            saved(&services, revision).await
        })
        .await
}

async fn delete_token(
    services: &TelegramRouteServices,
    body: &Value,
) -> ExecutorResult<RouteResponse> {
    let expected = expected_revision(body)?;
    let telegram = Map::from_iter([("enabled".to_owned(), Value::Bool(false))]);
    let notifications = Map::from_iter([("telegram".to_owned(), Value::Object(telegram))]);
    let patch = Map::from_iter([("notifications".to_owned(), Value::Object(notifications))]);
    let disabled = Cell::new(false);
    let disable = async {
        let enabled = notifications_enabled(services);
        let saved = services.settings.set_ui_settings(&patch).await;
        disabled.set(saved.is_ok() || enabled && !notifications_enabled(services));
        saved.map(|_| ())
    };
    match services.telegram.clear_bot_token(expected, disable).await {
        Ok(revision) => saved(services, revision).await,
        Err(error) if disabled.get() && error.domain_error().is_none() => {
            refresh_required(&error, PARTIAL_TOKEN_CLEAR)
        }
        Err(error) => Err(error.into()),
    }
}

fn notifications_enabled(services: &TelegramRouteServices) -> bool {
    services.settings.snapshot().ui.as_value()["notifications"]["telegram"]["enabled"]
        .as_bool()
        .unwrap_or_default()
}

async fn link(services: &TelegramRouteServices, body: &Value) -> ExecutorResult<RouteResponse> {
    let expected = expected_revision(body)?;
    let link = services.telegram.begin_recipient_link(expected).await?;
    changed(services, link.revision, Some(&link), None).await
}

async fn resolve(change: Change<'_>, body: &Value) -> ExecutorResult<RouteResponse> {
    let services = change.services;
    let shown = body["linkId"].as_str().unwrap_or_default();
    let Some(pending) = services
        .telegram
        .pending_recipient_link()
        .filter(|pending| pending.link_id == shown)
    else {
        return link_changed_response();
    };
    let result = services
        .delivery
        .resolve_link(&pending, Number(TELEGRAM_LINK_POLL.as_secs_f64()))
        .await?;
    change
        .persist(|services| async move { link_result(&services, &pending, result).await })
        .await
}

async fn link_result(
    services: &TelegramRouteServices,
    expected: &TelegramPendingRecipientLink,
    result: TelegramLinkResolution,
) -> ExecutorResult<RouteResponse> {
    let unresolved = result.recipient.is_none();
    let Some(revision) = services
        .telegram
        .apply_recipient_link_result(expected, result)
        .await?
    else {
        return link_changed_response();
    };
    let error = unresolved.then_some("No matching Telegram /start message found yet");
    changed(services, revision, None, error).await
}

async fn delete_recipient(
    services: &TelegramRouteServices,
    body: &Value,
) -> ExecutorResult<RouteResponse> {
    let expected = expected_revision(body)?;
    let revision = services.telegram.clear_recipient(expected).await?;
    saved(services, revision).await
}

async fn saved(services: &TelegramRouteServices, revision: u64) -> ExecutorResult<RouteResponse> {
    changed(services, revision, None, None).await
}

async fn changed(
    services: &TelegramRouteServices,
    telegram_revision: u64,
    link: Option<&TelegramRecipientLink>,
    error: Option<&str>,
) -> ExecutorResult<RouteResponse> {
    let settings = match services.remote_settings.remote_settings_snapshot().await {
        Ok(settings) => settings,
        Err(error) => return refresh_required(&error, UNREPORTED_CHANGE),
    };
    let reply = Changed {
        success: error.is_none(),
        link_url: link.map(|link| link.url.as_str()),
        link_id: link.map(|link| link.id.as_str()),
        error,
        telegram_revision,
        settings: &settings,
    };
    json_response(StatusCode::OK, &reply)
        .or_else(|error| refresh_required(&error, UNREPORTED_CHANGE))
}

fn refresh_required(error: &dyn Display, message: &'static str) -> RouteResult {
    create_logger("http:telegram").error(&format!(
        "A Telegram change needs a settings refresh: {error}"
    ));
    RouteError::envelope(
        StatusCode::INTERNAL_SERVER_ERROR,
        ErrorCode::NOTIFICATION_SETTINGS_REFRESH_REQUIRED.as_str(),
        message,
        false,
    )
    .into_response()
}

impl Change<'_> {
    async fn persist<F, Fut>(self, write: F) -> RouteResult
    where
        F: FnOnce(TelegramRouteServices) -> Fut,
        Fut: Future<Output = RouteResult> + 'static,
    {
        self.context.assert_workspace_write()?;
        let write = write(self.services.clone());
        let write = own_detached_route("http.telegram.persist", async move {
            let _admission = self.admission;
            write.await
        });
        spawn_started(self.services.writes.track_future(write)).await?
    }
}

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
            RouteError::reported_with_status(error, status).into_response()
        }
    }
}

fn reply_or_corrupt(result: ExecutorResult<RouteResponse>) -> RouteResult {
    match result {
        Ok(response) => Ok(response),
        Err(error) => RouteError::bad_request_unless_corrupt_state(error).into_response(),
    }
}

fn reported(error: Box<dyn Error>) -> RouteResult {
    RouteError::reported(error).into_response()
}

#[cfg(test)]
mod tests;
