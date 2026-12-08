//! Ports `server-agents/opencode/src/agents/opencode/` (TypeScript reference).

pub mod compaction_routing;
pub mod endpoint_coordinator;
pub mod event_converter;
pub mod execution;
pub mod forking;
pub mod global_event_listener;
pub mod history_loader;
pub mod idle_lifecycle;
pub mod instance_lifecycle;
pub mod jsonc;
pub mod model_catalog;
pub mod model_discovery;
pub mod native_activity;
#[expect(
    clippy::module_inception,
    reason = "The original module is agents/opencode/opencode.ts."
)]
pub mod opencode;
pub mod opencode_auth;
pub mod operation_routes;
pub mod permission_tool_converter;
pub mod permissions;
pub mod project_path;
pub mod prompt;
pub mod prompt_response;
pub mod questions;
pub mod request_control;
pub mod runtime_options;
pub mod runtime_types;
pub mod sdk_client;
pub mod sdk_result;
pub mod server_instance;
pub mod session_identity_plugin;
pub mod sse_events;
pub mod steering;
pub mod thinking_variant;
pub mod tool_result_converter;
pub mod tool_use_converter;
pub mod turn_events;
pub mod turn_failure;
