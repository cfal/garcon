use std::error::Error;

use garcon_base::{
    domain_error::as_domain_error,
    errors::ErrorInput,
    executor_disconnect::as_agent_call_error,
    http_error::{json_error, json_error_from_unknown},
};
use garcon_contract::git_error::GitServiceError;

use crate::http_route_types::RouteResult;

pub(super) fn git_route_failure(error: &(dyn Error + 'static)) -> RouteResult {
    let reply = if let Some(error) = error.downcast_ref::<GitServiceError>() {
        json_error(
            &error.message,
            f64::from(error.status),
            Some(error.code.as_str()),
            Some(false),
            None,
        )?
    } else if as_agent_call_error(error).is_some() || as_domain_error(error).is_some() {
        json_error_from_unknown(ErrorInput::Error(error), None, None, None)?
    } else {
        json_error(
            "Internal server error",
            500.0,
            Some("INTERNAL_ERROR"),
            Some(false),
            None,
        )?
    };
    Ok(reply.map(Some))
}
