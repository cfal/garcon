//! The controller's HTTP and WebSocket surface.
//!
//! Ports `legacy/server/controller/lib/http-*`, `legacy/server/controller/routes/`, and
//! `legacy/server/controller/ws/`, one module per TypeScript file.

pub mod app_title;
mod asset_cache;
mod auth_body;
pub mod cli_listener;
pub mod compose_routes;
pub mod compression;
pub mod controller_cli_routes;
pub mod file_response;
pub mod http_request;
pub mod http_route;
pub mod http_route_types;
pub mod json_route;
pub mod linux_vm;
pub mod listener;
pub mod rate_limit;
mod route_table;
pub mod routes;
pub mod server_event_wiring;
mod static_assets;
pub mod terminal_controller;
mod ticket_http;
mod websocket_auth;
mod websocket_capacity;
pub mod ws;
