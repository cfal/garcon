//! Browser HTTP controls for executor-owned terminals.

use std::{error::Error, rc::Rc};

use garcon_base::{
    http_body::{JsonBodyError, parse_json_body},
    http_error::json_error,
};
use garcon_contract::{
    executors::parse_executor_id,
    terminal::{
        TerminalErrorCode as Code, parse_terminal_create_request, parse_terminal_rename_request,
        parse_terminal_terminate_request,
    },
    terminal_error::TerminalError,
};
use http::{Method, StatusCode};
use serde_json::Value;

use crate::{
    compose_routes::RouteMap,
    http_route_types::{Route, RouteResult},
    json_route::json_response,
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
                    match parse_json_body(request).await {
                        Ok(body) => body,
                        Err(JsonBodyError::Malformed(error)) => return Err(error.into()),
                        Err(JsonBodyError::Read(error)) => return Err(error as Box<dyn Error>),
                    }
                };
                let Some(principal) = context.principal else {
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
                        let Some(input) = parse_terminal_create_request(&body) else {
                            return invalid("Invalid terminal create request.");
                        };
                        match controller.create(authority, input).await {
                            Ok(result) => Ok(json_response(StatusCode::CREATED, &result)?),
                            Err(error) => terminal_error(error),
                        }
                    }
                    Method::PATCH => {
                        let Some(input) = parse_terminal_rename_request(&body) else {
                            return invalid("Invalid terminal rename request.");
                        };
                        match controller.rename(authority, input).await {
                            Ok(result) => Ok(json_response(StatusCode::OK, &result)?),
                            Err(error) => terminal_error(error),
                        }
                    }
                    Method::DELETE => {
                        let Some(input) = parse_terminal_terminate_request(&body) else {
                            return invalid("Invalid terminal terminate request.");
                        };
                        match controller.terminate(authority, input).await {
                            Ok(result) => Ok(json_response(StatusCode::OK, &result)?),
                            Err(error) => terminal_error(error),
                        }
                    }
                    // INFALLIBLE: only the four registered methods reach this handler.
                    _ => unreachable!("unexpected terminal HTTP method"),
                }
            }
        });
        (method, route)
    });
    RouteMap::from([("/api/v1/terminals".into(), routes.into())])
}

fn invalid(message: &'static str) -> RouteResult {
    terminal_error(TerminalError::new(Code::TERMINAL_VALIDATION, message))
}

fn terminal_error(error: TerminalError) -> RouteResult {
    Ok(json_error(
        error.message,
        f64::from(error.status),
        Some(error.code.as_str()),
        Some(error.status >= 500),
        None,
    )?
    .map(Some))
}
