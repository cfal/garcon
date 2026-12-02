pub mod agent_turn_receipt;
pub mod agents;
pub mod api_provider_discovery;
pub mod api_providers;
pub mod app_settings;
pub mod auth;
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
mod git_http_error;
pub mod models;
pub mod preambles;
mod project_path_resolver;
pub mod project_resolution;
pub mod prompt_refinement;
pub mod pull_request_reviews;
pub mod runtime;
pub mod saved_searches;
pub mod scheduled_prompts;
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

use std::rc::Rc;

use garcon_base::server_runtime::ServerRuntimeState;

use super::compose_routes::{DuplicateRoute, RouteMap, compose_routes};
use super::http_route_types::Route;

pub fn create_edge_routes(
    runtime: Rc<ServerRuntimeState>,
    workspace_name: Option<String>,
    static_routes: r#static::StaticRoutes,
    auth_routes: &Rc<auth::AuthRoutes>,
) -> Result<RouteMap<Route>, DuplicateRoute> {
    compose_routes([
        &auth::create_auth_routes(auth_routes),
        &runtime::create_runtime_routes(runtime, workspace_name),
        &scheduled_prompts::create_scheduled_prompt_render_routes(Rc::new(
            garcon_js::clock::SystemClock,
        )),
        &r#static::create_static_routes(static_routes),
    ])
}
