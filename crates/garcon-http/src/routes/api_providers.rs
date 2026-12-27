use std::{error::Error, rc::Rc};

use garcon_contract::{
    api_providers::is_api_provider_id, error_codes::ErrorCode, executors::effective_executor_id,
};
use garcon_interface::domain_error::DomainError;
use garcon_stores::api_providers::{renamed_write, service::ApiProviderService};
use http::{Method, StatusCode};
use serde::Serialize;
use serde_json::Value;

use crate::{
    compose_routes::RouteMap,
    http_route_types::{Route, RouteMetadata, RouteResult},
    json_route::{json_response, read_json_body},
    route_error::RouteError,
};

use super::executor_target::{QuerySource, query_value, requested_executor};

#[derive(Clone, Copy)]
enum ProfileMutation {
    Create,
    Update,
}

pub type ProviderReferenceCheck = Rc<dyn Fn(&str) -> bool>;

pub fn create_api_provider_routes(
    service: Rc<ApiProviderService>,
    is_referenced: ProviderReferenceCheck,
    clear_catalog: Rc<dyn Fn()>,
) -> RouteMap<Route> {
    let profiles = |operation| {
        let service = service.clone();
        Route::new(RouteMetadata::sensitive(), move |request, url, _| {
            let service = service.clone();
            async move {
                let body = read_json_body(request).await?;
                match operation {
                    ProfileMutation::Create => match target(&url) {
                        Ok(executor) => {
                            respond(service.create(body, &executor).await, StatusCode::CREATED)
                        }
                        Err(error) => provider_storage_error(Box::new(error)),
                    },
                    ProfileMutation::Update => {
                        let Some(id) = query_value(&url, "id").filter(|id| !id.is_empty()) else {
                            return RouteError::envelope(
                                StatusCode::BAD_REQUEST,
                                ErrorCode::VALIDATION_FAILED.as_str(),
                                "id query parameter is required",
                                false,
                            )
                            .into_response();
                        };
                        respond(service.update(id.into_owned(), body).await, StatusCode::OK)
                    }
                }
            }
        })
        .workspace_mutation()
    };
    let assignment = |assign| {
        let service = service.clone();
        Route::shared(RouteMetadata::sensitive(), move |request, context| {
            let service = service.clone();
            async move {
                let result = async {
                    let Some(Value::String(id)) = query_value(&request, "apiProviderId")
                        .map(|id| Value::String(id.into_owned()))
                        .filter(is_api_provider_id)
                    else {
                        return Err(DomainError::new_validation("Invalid provider ID").into());
                    };
                    let executor = target(&request)?;
                    let assert_current: garcon_stores::api_providers::assignments::AssertAssignmentCurrent =
                        Box::new(move || Ok(context.assert_current()?));
                    if assign {
                        service.assign(executor, id, Some(assert_current)).await
                    } else {
                        service.unassign(executor, id, Some(assert_current)).await
                    }
                }
                .await;
                respond(result, StatusCode::OK)
            }
        })
        .workspace_mutation()
    };
    let editor = Route::shared(RouteMetadata::sensitive(), {
        let service = service.clone();
        move |_, context| {
            let service = service.clone();
            async move {
                if context.is_cli() {
                    return RouteError::envelope(
                        StatusCode::FORBIDDEN,
                        ErrorCode::VALIDATION_FAILED.as_str(),
                        "Provider settings require browser access",
                        false,
                    )
                    .into_response();
                }
                let snapshot = service.editor_snapshot().await;
                context.assert_current()?;
                respond(snapshot, StatusCode::OK)
            }
        }
    });
    let management = Route::shared(RouteMetadata::sensitive(), {
        let service = service.clone();
        move |_, _| {
            let service = service.clone();
            async move { respond(service.management(), StatusCode::OK) }
        }
    });
    RouteMap::from([
        (
            "/api/v1/api-providers".into(),
            [
                (Method::GET, editor),
                (Method::POST, profiles(ProfileMutation::Create)),
                (Method::PUT, profiles(ProfileMutation::Update)),
                (
                    Method::DELETE,
                    delete_profile(service.clone(), is_referenced, clear_catalog),
                ),
            ]
            .into(),
        ),
        (
            "/api/v1/api-provider-assignments".into(),
            [
                (Method::GET, management),
                (Method::PUT, assignment(true)),
                (Method::DELETE, assignment(false)),
            ]
            .into(),
        ),
    ])
}

fn target(source: &impl QuerySource) -> Result<String, DomainError> {
    Ok(effective_executor_id(
        requested_executor(source)?.as_deref(),
    ))
}

fn delete_profile(
    service: Rc<ApiProviderService>,
    is_referenced: ProviderReferenceCheck,
    clear_catalog: Rc<dyn Fn()>,
) -> Route {
    #[derive(Serialize)]
    struct Deleted {
        success: bool,
    }
    Route::new(RouteMetadata::sensitive(), move |_, url, _| {
        let (service, is_referenced, clear_catalog) = (
            service.clone(),
            is_referenced.clone(),
            clear_catalog.clone(),
        );
        async move {
            let Some(id) = query_value(&url, "id").filter(|id| !id.is_empty()) else {
                return RouteError::envelope(
                    StatusCode::BAD_REQUEST,
                    ErrorCode::VALIDATION_FAILED.as_str(),
                    "id query parameter is required",
                    false,
                )
                .into_response();
            };
            if query_value(&url, "acknowledgeSharedImpact").as_deref() != Some("true") {
                return provider_storage_error(Box::new(DomainError::new_validation(
                    "Deleting a shared profile requires acknowledgement of its impact on other workspaces.",
                )));
            }
            let Some(revision) = query_value(&url, "revision")
                .and_then(|value| value.parse::<i64>().ok())
                .filter(|revision| *revision > 0)
            else {
                return provider_storage_error(Box::new(DomainError::new_validation(
                    "Deleting a shared profile requires its revision",
                )));
            };
            match service
                .delete(id.into_owned(), revision, move |id| Ok(is_referenced(id)))
                .await
            {
                Ok(()) => {
                    clear_catalog();
                    Ok(json_response(StatusCode::OK, &Deleted { success: true })?)
                }
                Err(error) => provider_storage_error(error.into()),
            }
        }
    }).workspace_mutation()
}

fn respond(
    result: Result<impl Serialize, impl Into<Box<dyn Error>>>,
    status: StatusCode,
) -> RouteResult {
    match result {
        Ok(body) => Ok(json_response(status, &body)?),
        Err(error) => provider_storage_error(error.into()),
    }
}

pub(super) fn provider_storage_error(error: Box<dyn Error>) -> RouteResult {
    if renamed_write(error.as_ref()) {
        return RouteError::reported(
            DomainError::new(
                ErrorCode::API_PROVIDER_STORAGE_UNAVAILABLE,
                "Provider save durability is unknown. Reload after checking controller configuration.",
                503,
                false,
            )
            .into(),
        )
        .into_response();
    }
    provider_error(error)
}

pub(super) fn provider_error(error: Box<dyn Error>) -> RouteResult {
    RouteError::bad_request_unless_corrupt_state(error).into_response()
}

#[cfg(test)]
mod tests;
