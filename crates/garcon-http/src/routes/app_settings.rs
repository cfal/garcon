use std::rc::Rc;

use async_trait::async_trait;
use garcon_contract::settings::{
    CliExecutionSettings, EffectiveGenerationProjection, EffectiveGenerationSettingsWireResponse,
    RecentAgentSetting, RemoteExecutionDefaults, RemoteFeatureSettings, RemotePathSettings,
    RemoteTelegramStatus,
};
use garcon_interface::resources::ExecutorResult;
use garcon_stores::{persistence::WriteAdmission, settings::SettingsStore};
use http::{HeaderMap, HeaderValue, Method, StatusCode, header::CACHE_CONTROL};
use serde::Serialize;
use serde_json::{Map, Value};

use super::executor_target::query_value;
use crate::{
    compose_routes::RouteMap,
    http_route_types::{Route, RouteMetadata},
    json_route::json_response,
    route_error::RouteError,
};

mod patch;

#[cfg(test)]
mod tests;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppSettingsSnapshot {
    pub version: u64,
    pub features: RemoteFeatureSettings,
    pub ui: Map<String, Value>,
    pub ui_effective: EffectiveGenerationProjection,
    pub paths: RemotePathSettings,
    pub pinned_chat_ids: Vec<String>,
    pub recent_agent_settings: Vec<RecentAgentSetting>,
    pub execution_defaults: RemoteExecutionDefaults,
    pub project_base_path: String,
    pub telegram: RemoteTelegramStatus,
}

#[async_trait(?Send)]
pub trait RemoteSettingsSource {
    async fn remote_settings_snapshot(&self) -> ExecutorResult<AppSettingsSnapshot>;
}

#[async_trait(?Send)]
pub trait AppSettingsHost: RemoteSettingsSource {
    fn admit_telegram_change(&self) -> WriteAdmission;
    async fn telegram_changes_settled(&self);
    async fn enable_telegram(
        &self,
        expected_revision: u64,
        ui: &Map<String, Value>,
    ) -> ExecutorResult<()>;
    async fn effective_generation_settings(
        &self,
    ) -> ExecutorResult<EffectiveGenerationSettingsWireResponse>;
    async fn assert_generation_selections_supported(
        &self,
        patch: &Map<String, Value>,
    ) -> ExecutorResult<()>;
    async fn set_search_enabled(&self, enabled: bool) -> Result<(), SearchSettingsError>;
}

pub enum SearchSettingsError {
    Lifecycle { code: &'static str, message: String },
    Other(Box<dyn std::error::Error>),
}

pub fn create_app_settings_routes(
    settings: Rc<SettingsStore>,
    host: Rc<dyn AppSettingsHost>,
) -> RouteMap<Route> {
    let get = Route::shared(RouteMetadata::default(), {
        let host = host.clone();
        let settings = settings.clone();
        move |request, context| {
            let host = host.clone();
            let settings = settings.clone();
            let settled =
                query_value(&request, "telegramSettled").is_some_and(|value| value == "true");
            async move {
                async {
                    if context.is_forwarded_cli() {
                        return Ok(json_response(
                            StatusCode::OK,
                            &CliExecutionSettings {
                                execution_defaults: settings.snapshot().execution_defaults.clone(),
                            },
                        )?);
                    }
                    if settled {
                        host.telegram_changes_settled().await;
                    }
                    Ok(json_response(
                        StatusCode::OK,
                        &host.remote_settings_snapshot().await?,
                    )?)
                }
                .await
                .or_else(|error: Box<dyn std::error::Error>| {
                    RouteError::reported(error).into_response()
                })
            }
        }
    });
    let effective = Route::new(
        RouteMetadata {
            response_headers: HeaderMap::from_iter([(
                CACHE_CONTROL,
                HeaderValue::from_static("no-store"),
            )]),
            ..Default::default()
        },
        {
            let host = host.clone();
            move |_, _, _| {
                let host = host.clone();
                async move {
                    match host.effective_generation_settings().await {
                        Ok(response) => Ok(json_response(StatusCode::OK, &response)?),
                        Err(error) => RouteError::reported(error).into_response(),
                    }
                }
            }
        },
    );
    let put = Route::shared(RouteMetadata::default(), move |mut request, context| {
        let (settings, host) = (settings.clone(), host.clone());
        async move {
            let disable_idle_timeout = request.idle_timeout_disabler();
            let raw = request.read_json_body().await?;
            patch::apply(settings, host, raw, disable_idle_timeout, &context)
                .await
                .or_else(|error| RouteError::reported(error).into_response())
        }
    })
    .workspace_mutation();
    RouteMap::from([
        (
            "/api/v1/app/settings".into(),
            [(Method::GET, get), (Method::PUT, put)].into(),
        ),
        (
            "/api/v1/app/generation/effective".into(),
            [(Method::GET, effective)].into(),
        ),
    ])
}
