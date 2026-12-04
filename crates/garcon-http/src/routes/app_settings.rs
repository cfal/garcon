//! The controller's app settings routes in `legacy/server/controller/routes/workspace.ts`.

use std::rc::Rc;

use async_trait::async_trait;
use garcon_contract::settings::{
    EffectiveGenerationProjection, EffectiveGenerationSettingsWireResponse, RecentAgentSetting,
    RemoteExecutionDefaults, RemoteFeatureSettings, RemotePathSettings, RemoteTelegramStatus,
};
use garcon_interface::resources::ExecutorResult;
use garcon_stores::settings::{SettingsFeaturePatch, SettingsStore};
use http::{HeaderValue, Method, StatusCode, header::CACHE_CONTROL};
use serde::Serialize;
use serde_json::{Map, Value};

use crate::{
    compose_routes::RouteMap,
    http_route_types::{Route, RouteMetadata},
    json_route::{json_response, read_json_body, unknown_error_response},
};

mod patch;

#[cfg(test)]
mod tests;

// The browser's normalized DTO drops unknown UI fields and generation provenance.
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
    async fn effective_generation_settings(
        &self,
    ) -> ExecutorResult<EffectiveGenerationSettingsWireResponse>;
    async fn assert_thinking_modes_supported(
        &self,
        patch: &Map<String, Value>,
    ) -> ExecutorResult<()>;
    async fn set_search_enabled(
        &self,
        enabled: bool,
        patch: SettingsFeaturePatch,
    ) -> Result<(), SearchSettingsError>;
}

pub enum SearchSettingsError {
    Lifecycle { code: &'static str, message: String },
    Other(Box<dyn std::error::Error>),
}

pub fn create_app_settings_routes(
    settings: Rc<SettingsStore>,
    host: Rc<dyn AppSettingsHost>,
) -> RouteMap<Route> {
    let get = Route::new(RouteMetadata::default(), {
        let host = host.clone();
        move |_, _, _| {
            let host = host.clone();
            async move {
                async {
                    Ok(json_response(
                        StatusCode::OK,
                        &host.remote_settings_snapshot().await?,
                    )?)
                }
                .await
                .or_else(|error: Box<dyn std::error::Error>| unknown_error_response(error.as_ref()))
            }
        }
    });
    let effective = Route::new(
        RouteMetadata {
            no_store: true,
            ..Default::default()
        },
        {
            let host = host.clone();
            move |_, _, _| {
                let host = host.clone();
                async move {
                    let mut response = match host.effective_generation_settings().await {
                        Ok(response) => json_response(StatusCode::OK, &response)?,
                        Err(error) => unknown_error_response(error.as_ref())?,
                    };
                    response
                        .headers_mut()
                        .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
                    Ok(response)
                }
            }
        },
    );
    let put = Route::new(RouteMetadata::default(), move |request, _, context| {
        let (settings, host) = (settings.clone(), host.clone());
        async move {
            let disable_idle_timeout = request.body().idle_timeout_disabler();
            let raw = read_json_body(request).await?;
            patch::apply(settings, host, raw, disable_idle_timeout, &context)
                .await
                .or_else(|error| unknown_error_response(error.as_ref()))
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
