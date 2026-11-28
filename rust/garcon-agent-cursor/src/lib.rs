//! The native Cursor agent integration.

mod cli_process;
pub mod config;
pub mod cursor_acp_event_converter;
pub mod cursor_acp_model_config;
pub mod cursor_acp_policy;
pub mod cursor_auth;
pub mod cursor_models;
pub mod cursor_native_path;
pub mod cursor_transcript_source;
pub mod history_loader;
mod integration;
mod json_values;
pub mod run_single_query;
pub mod tool_result_converter;
pub mod tool_use_converter;

pub use integration::{CursorAgentIntegration, cursor_descriptor};
