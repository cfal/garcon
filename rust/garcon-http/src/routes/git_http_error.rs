use std::error::Error;

use garcon_base::{
    domain_error::as_domain_error, executor_disconnect::as_agent_call_error, http_error::json_error,
};
use garcon_contract::git_error::GitServiceError;

use crate::{http_route_types::RouteResult, json_route::unknown_error_response};

pub(super) fn git_route_failure(error: &(dyn Error + 'static)) -> RouteResult {
    if let Some(error) = error.downcast_ref::<GitServiceError>() {
        Ok(json_error(
            &error.message,
            f64::from(error.status),
            Some(error.code.as_str()),
            Some(false),
            None,
        )?
        .map(Some))
    } else if as_agent_call_error(error).is_some() || as_domain_error(error).is_some() {
        unknown_error_response(error)
    } else {
        Ok(json_error(
            "Internal server error",
            500.0,
            Some("INTERNAL_ERROR"),
            Some(false),
            None,
        )?
        .map(Some))
    }
}
