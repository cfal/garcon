//! Provider profile and assignment management, independent of executor readiness.

use std::{error::Error, rc::Rc};

use garcon_base::{
    domain_error::DomainError,
    errors::ErrorInput,
    http_error::{json_error, json_error_from_unknown},
    json_file_store::{CorruptStateFileError, ReadJsonStateError},
};
use garcon_contract::{
    api_providers::is_api_provider_id, error_codes::ErrorCode, executors::effective_executor_id,
};
use garcon_stores::api_providers::{renamed_write, service::ApiProviderService};
use http::{Method, StatusCode};
use serde::Serialize;
use serde_json::Value;
use url::Url;

use crate::{
    compose_routes::RouteMap,
    http_route_types::{Route, RouteMetadata, RouteResult},
    json_route::{json_response, read_json_body, unknown_error_response},
};

use super::executor_target::{query_value, requested_executor};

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
        Route::new(RouteMetadata::default(), move |request, url, _| {
            let service = service.clone();
            async move {
                let body = read_json_body(request).await?;
                match operation {
                    ProfileMutation::Create => match target(&url) {
                        Ok(executor) => {
                            respond(service.create(body, &executor).await, StatusCode::CREATED)
                        }
                        Err(error) => provider_storage_error(&error),
                    },
                    ProfileMutation::Update => {
                        let Some(id) = query_value(&url, "id").filter(|id| !id.is_empty()) else {
                            return Ok(json_error(
                                "id query parameter is required",
                                StatusCode::BAD_REQUEST,
                                None,
                                None,
                                None,
                            )
                            .map(Some));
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
        Route::new(RouteMetadata::default(), move |_, url, context| {
            let service = service.clone();
            async move {
                let result = async {
                    let Some(Value::String(id)) = query_value(&url, "apiProviderId")
                        .map(|id| Value::String(id.into_owned()))
                        .filter(is_api_provider_id)
                    else {
                        return Err(DomainError::new_validation("Invalid provider ID").into());
                    };
                    let executor = target(&url)?;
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
    let management = Route::new(RouteMetadata::default(), {
        let service = service.clone();
        move |_, _, _| {
            let service = service.clone();
            async move { respond(service.management(), StatusCode::OK) }
        }
    });
    RouteMap::from([
        (
            "/api/v1/api-providers".into(),
            [
                (Method::GET, management.clone()),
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

fn target(url: &Url) -> Result<String, DomainError> {
    Ok(effective_executor_id(requested_executor(url)?.as_deref()))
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
    Route::new(RouteMetadata::default(), move |_, url, _| {
        let (service, is_referenced, clear_catalog) = (
            service.clone(),
            is_referenced.clone(),
            clear_catalog.clone(),
        );
        async move {
            let Some(id) = query_value(&url, "id").filter(|id| !id.is_empty()) else {
                return Ok(
                    json_error("id query parameter is required", StatusCode::BAD_REQUEST, None, None, None)
                        .map(Some),
                );
            };
            if query_value(&url, "acknowledgeSharedImpact").as_deref() != Some("true") {
                return provider_storage_error(&DomainError::new_validation(
                    "Deleting a shared profile requires acknowledgement of its impact on other workspaces.",
                ));
            }
            match service
                .delete(id.into_owned(), move |id| Ok(is_referenced(id)))
                .await
            {
                Ok(()) => {
                    clear_catalog();
                    Ok(json_response(StatusCode::OK, &Deleted { success: true })?)
                }
                Err(error) => provider_storage_error(error.as_ref()),
            }
        }
    }).workspace_mutation()
}

fn respond(result: Result<impl Serialize, Box<dyn Error>>, status: StatusCode) -> RouteResult {
    match result {
        Ok(body) => Ok(json_response(status, &body)?),
        Err(error) => provider_storage_error(error.as_ref()),
    }
}

pub(super) fn provider_storage_error(error: &(dyn Error + 'static)) -> RouteResult {
    if renamed_write(error) {
        let unavailable = DomainError::new(
            ErrorCode::API_PROVIDER_STORAGE_UNAVAILABLE,
            "Provider save durability is unknown. Reload after checking controller configuration.",
            503,
            false,
        );
        return unknown_error_response(&unavailable);
    }
    provider_error(error)
}

pub(super) fn provider_error(error: &(dyn Error + 'static)) -> RouteResult {
    let corrupt = error.is::<CorruptStateFileError>()
        || matches!(
            error.downcast_ref::<ReadJsonStateError>(),
            Some(ReadJsonStateError::Corrupt(_))
        );
    if corrupt {
        return unknown_error_response(error);
    }
    Ok(json_error_from_unknown(
        ErrorInput::Error(error),
        Some(StatusCode::BAD_REQUEST),
        None,
        None,
    )
    .map(Some))
}

#[cfg(test)]
mod tests;
