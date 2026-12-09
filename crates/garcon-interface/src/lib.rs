//! The agent integration and execution runtime contracts (ADR-024).
//!
//! Ports `legacy/server-agents/interface/src/`, one module per TypeScript file.

pub mod abort_signal;
pub mod cli_updates;
pub mod diagnostics;
pub mod errors;
pub mod execution;
pub mod execution_runtime;
pub mod execution_v5;
pub mod files;
pub mod git;
pub mod host;
pub mod integration;
pub mod model_discovery_error;
pub mod native_fork;
pub mod native_history;
pub mod native_message_source;
pub mod network_proxy;
pub mod producer;
pub mod resources;
pub mod services;
pub mod terminals;
#[cfg(any(test, feature = "test-support"))]
pub mod testing;
pub mod transcript;
pub mod usage_history;
pub mod versioned_settings;
