pub mod agent_proxies;
pub mod agent_turn_receipt;
pub mod agents;
pub mod api_provider_discovery;
pub mod api_providers;
pub mod app_settings;
pub mod auth;
pub mod browser;
pub mod chat_boards;
pub mod chat_canvases;
pub mod chat_commands;
pub mod chat_details;
pub mod chat_export;
pub mod chat_handoff_artifact;
pub mod chat_messages;
pub mod chat_order;
pub mod chat_parent;
pub mod chat_preambles;
pub mod chat_read;
pub mod chat_rows;
pub mod chat_search_routes;
pub mod chat_snapshot;
pub mod chat_tags;
pub mod chat_ticket_source;
pub mod chats;
pub mod cli_updates;
pub mod combined_messages;
pub mod commands;
mod executor_target;
pub mod executors;
pub mod files;
pub mod folders;
pub mod generation_model_test;
pub mod gh;
pub mod git;
pub mod models;
pub mod preambles;
mod project_path_resolver;
pub mod project_resolution;
pub mod prompt_refinement;
pub mod pull_request_browser;
pub mod pull_request_reviews_worker;
pub mod pull_request_triggers;
#[cfg(test)]
mod recorded_refusals;
pub mod saved_searches;
pub mod scheduled_prompts;
pub mod script_permissions;
pub mod session_name;
pub mod shares;
pub mod snippets;
pub mod r#static;
pub mod telegram;
pub mod terminals;
pub mod ticket_projects;
pub mod tickets;
pub mod title_generation;
mod transcript_history_error;
pub mod usage;
pub mod workflow_approval;
pub mod workflows;
mod workspace_reads;

use std::{error::Error, rc::Rc};

use garcon_base::http_body::MalformedJsonError;
use garcon_contract::error_codes::ErrorCode;
use garcon_interface::domain_error::as_domain_error;

use super::compose_routes::{DuplicateRoute, RouteMap, compose_routes};
use super::http_route_types::{Route, RouteResult};
use super::json_route::InvalidRequestBody;
use super::route_error::RouteError;

fn browser_error_response(error: Box<dyn Error>) -> RouteResult {
    if error.is::<InvalidRequestBody>()
        || error.is::<MalformedJsonError>()
        || as_domain_error(error.as_ref())
            .is_some_and(|error| error.code == ErrorCode::SERVER_SHUTTING_DOWN)
    {
        return Err(error);
    }
    RouteError::reported(error).into_response()
}

pub fn create_edge_routes(
    static_routes: r#static::StaticRoutes,
    auth_routes: &Rc<auth::AuthRoutes>,
) -> Result<RouteMap<Route>, DuplicateRoute> {
    compose_routes([
        &auth::create_auth_routes(auth_routes),
        &scheduled_prompts::create_scheduled_prompt_render_routes(Rc::new(
            garcon_js::clock::SystemClock,
        )),
        &r#static::create_static_routes(static_routes),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;
    use garcon_interface::domain_error::DomainError;

    #[test]
    fn browser_propagates_shutdown_but_reports_validation_failures() {
        let shutdown = DomainError::new(ErrorCode::SERVER_SHUTTING_DOWN, "closing", 503, true);
        let Err(error) = browser_error_response(shutdown.into()) else {
            panic!("shutdown must reach the browser transport");
        };
        assert_eq!(
            as_domain_error(error.as_ref()).unwrap().code,
            ErrorCode::SERVER_SHUTTING_DOWN
        );
        assert!(browser_error_response(DomainError::new_validation("invalid").into()).is_ok());
    }
}
