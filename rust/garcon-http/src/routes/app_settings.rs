//! The controller's app settings routes in `server/controller/routes/workspace.ts`.

use std::rc::Rc;

use async_trait::async_trait;
use garcon_base::{
    errors::ErrorInput,
    http_body::{JsonBodyError, parse_json_body},
    http_error::{json_error, json_error_from_unknown},
};
use garcon_contract::settings::{
    RecentAgentSetting, RemoteExecutionDefaults, RemoteFeatureSettings, RemotePathSettings,
    RemoteTelegramStatus,
};
use garcon_interface::resources::ExecutorResult;
use garcon_stores::settings::{SettingsFeaturePatch, SettingsStore};
use http::{Method, StatusCode};
use serde::Serialize;
use serde_json::{Map, Value};

use crate::{
    compose_routes::RouteMap,
    http_route_types::{Route, RouteMetadata, RouteResponse, RouteResult},
    json_route::json_response,
};

mod patch;

// The browser's normalized DTO drops unknown UI fields and generation provenance.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppSettingsSnapshot {
    pub version: u64,
    pub features: RemoteFeatureSettings,
    pub ui: Map<String, Value>,
    pub ui_effective: EffectiveSettings,
    pub paths: RemotePathSettings,
    pub pinned_chat_ids: Vec<String>,
    pub recent_agent_settings: Vec<RecentAgentSetting>,
    pub execution_defaults: RemoteExecutionDefaults,
    pub project_base_path: String,
    pub telegram: RemoteTelegramStatus,
}

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EffectiveSettings {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chat_title: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent_switch_compaction: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub commit_message: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prompt_refinement: Option<Value>,
}

#[async_trait(?Send)]
pub trait RemoteSettingsSource {
    async fn remote_settings_snapshot(&self) -> ExecutorResult<AppSettingsSnapshot>;
}

#[async_trait(?Send)]
pub trait AppSettingsHost: RemoteSettingsSource {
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
                reply(
                    async {
                        Ok(json_response(
                            StatusCode::OK,
                            &host.remote_settings_snapshot().await?,
                        )?)
                    }
                    .await,
                )
            }
        }
    });
    let put = Route::new(RouteMetadata::default(), move |request, _, context| {
        let (settings, host) = (settings.clone(), host.clone());
        async move {
            let disable_idle_timeout = request.body().idle_timeout_disabler();
            let raw = match parse_json_body(request).await {
                Ok(raw) => raw,
                Err(JsonBodyError::Malformed(_)) => {
                    return Ok(json_error("Malformed JSON", 400.0, None, None, None)?.map(Some));
                }
                Err(JsonBodyError::Read(error)) => return Err(error as Box<dyn std::error::Error>),
            };
            reply(
                async {
                    context.assert_current()?;
                    patch::apply(&settings, host.as_ref(), &raw, disable_idle_timeout).await
                }
                .await,
            )
        }
    });
    RouteMap::from([(
        "/api/v1/app/settings".into(),
        [(Method::GET, get), (Method::PUT, put)].into(),
    )])
}

fn reply(result: ExecutorResult<RouteResponse>) -> RouteResult {
    match result {
        Ok(response) => Ok(response),
        Err(error) => {
            Ok(
                json_error_from_unknown(ErrorInput::Error(error.as_ref()), None, None, None)?
                    .map(Some),
            )
        }
    }
}
