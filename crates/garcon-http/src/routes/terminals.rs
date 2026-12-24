use std::rc::Rc;

use garcon_base::http_error::status_code;
use garcon_contract::{
    executors::parse_executor_id,
    terminal::{
        TerminalErrorCode as Code,
        http_requests::{
            TerminalCreateHttpRequest, TerminalRenameHttpRequest, TerminalTerminateHttpRequest,
        },
    },
    terminal_error::TerminalError,
};
use garcon_js::json::drop_value;
use http::{Method, StatusCode};
use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::{
    compose_routes::RouteMap,
    http_route_types::{Route, RouteResult},
    json_route::{InvalidRequestBody, deserialize_request, json_response, read_json_body},
    route_error::RouteError,
    terminal_controller::{TerminalController, delegated_authority},
};

use super::executor_target::query_value;

pub fn create_terminal_routes(controller: Rc<TerminalController>) -> RouteMap<Route> {
    let routes = [Method::GET, Method::POST, Method::PATCH, Method::DELETE].map(|method| {
        let controller = controller.clone();
        let operation = method.clone();
        let route = Route::new(Default::default(), move |request, url, context| {
            let controller = controller.clone();
            let operation = operation.clone();
            async move {
                let body = if operation == Method::GET {
                    Value::Null
                } else {
                    read_json_body(request).await?
                };
                let Some(principal) = context.principal else {
                    drop_value(body);
                    return terminal_error(TerminalError::with_status(
                        Code::TERMINAL_VALIDATION,
                        "Authentication required.",
                        401,
                    ));
                };
                let authority = delegated_authority(&principal);
                match operation {
                    Method::GET => {
                        let Some(executor_id) = parse_executor_id(
                            &query_value(&url, "executorId")
                                .map_or(Value::Null, |id| Value::String(id.into_owned())),
                        ) else {
                            return invalid("Invalid terminal executor.");
                        };
                        match controller.list(authority, &executor_id).await {
                            Ok(result) => Ok(json_response(StatusCode::OK, &result)?),
                            Err(error) => terminal_error(error),
                        }
                    }
                    Method::POST => {
                        let TerminalCreateHttpRequest(input) = match terminal_body(body) {
                            Ok(input) => input,
                            Err(error) => return terminal_body_error(error),
                        };
                        match controller.create(authority, input).await {
                            Ok(result) => Ok(json_response(StatusCode::CREATED, &result)?),
                            Err(error) => terminal_error(error),
                        }
                    }
                    Method::PATCH => {
                        let TerminalRenameHttpRequest(input) = match terminal_body(body) {
                            Ok(input) => input,
                            Err(error) => return terminal_body_error(error),
                        };
                        match controller.rename(authority, input).await {
                            Ok(result) => Ok(json_response(StatusCode::OK, &result)?),
                            Err(error) => terminal_error(error),
                        }
                    }
                    Method::DELETE => {
                        let TerminalTerminateHttpRequest(input) = match terminal_body(body) {
                            Ok(input) => input,
                            Err(error) => return terminal_body_error(error),
                        };
                        match controller.terminate(authority, input).await {
                            Ok(result) => Ok(json_response(StatusCode::OK, &result)?),
                            Err(error) => terminal_error(error),
                        }
                    }
                    _ => unreachable!("unexpected terminal HTTP method"),
                }
            }
        });
        let route = if method == Method::GET {
            route
        } else {
            route.workspace_mutation()
        };
        (method, route)
    });
    RouteMap::from([("/api/v1/terminals".into(), routes.into())])
}

fn terminal_body<T: DeserializeOwned>(body: Value) -> Result<T, InvalidRequestBody> {
    let result = deserialize_request(&body, Code::TERMINAL_VALIDATION.as_str());
    drop_value(body);
    result
}

fn terminal_body_error(error: InvalidRequestBody) -> RouteResult {
    if error.is_unsupported_shape() {
        return Err(error.into());
    }
    invalid(error.message())
}

fn invalid(message: &str) -> RouteResult {
    terminal_error(TerminalError::new(Code::TERMINAL_VALIDATION, message))
}

fn terminal_error(error: TerminalError) -> RouteResult {
    RouteError::envelope(
        status_code(error.status),
        error.code.as_str(),
        error.message,
        error.status >= 500,
    )
    .into_response()
}

#[cfg(test)]
mod tests;
