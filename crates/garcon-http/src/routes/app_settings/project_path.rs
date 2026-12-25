use std::rc::Rc;

use garcon_contract::project_path_preferences::{
    INVALID_PROJECT_PATH_REMOVAL, RemoveProjectPathRequest,
};
use garcon_interface::resources::ExecutorResult;
use garcon_stores::settings::SettingsStore;
use http::StatusCode;

use crate::{
    http_route_types::{HttpRouteContext, Route, RouteResponse},
    json_route::{json_response, read_json_request},
    route_error::RouteError,
};

use super::{AppSettingsHost, UpdatedSettings};

pub(super) fn removal_route(settings: Rc<SettingsStore>, host: Rc<dyn AppSettingsHost>) -> Route {
    Route::new(Default::default(), move |request, _, context| {
        let (settings, host) = (settings.clone(), host.clone());
        async move {
            let request = read_json_request(request, INVALID_PROJECT_PATH_REMOVAL).await?;
            remove(settings, host, request, &context)
                .await
                .or_else(|error| RouteError::reported(error).into_response())
        }
    })
    .workspace_mutation()
}

async fn remove(
    settings: Rc<SettingsStore>,
    host: Rc<dyn AppSettingsHost>,
    request: RemoveProjectPathRequest,
    context: &HttpRouteContext,
) -> ExecutorResult<RouteResponse> {
    context
        .workspace_write(async move { Ok(settings.remove_project_path(&request).await?) })
        .await?;
    Ok(json_response(
        StatusCode::OK,
        &UpdatedSettings {
            success: true,
            settings: host.remote_settings_snapshot().await?,
        },
    )?)
}
