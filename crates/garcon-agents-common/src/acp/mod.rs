//! Ports `server-agents/common/src/acp/` (TypeScript reference): the runtime shared by the ACP integrations.

pub mod agent_runtime;
pub mod client;
pub mod config_options;
pub mod errors;
pub mod event_converter;
pub mod execution;
pub mod in_band_failure;
pub mod policy;
pub mod protocol;
pub mod reconnect_policy;
pub mod runtime_helpers;
mod runtime_session;
pub mod runtime_types;
pub mod shutdown;
pub mod single_query;
pub mod transport;
pub mod turn_prompts;

/// JavaScript semantics of the JSON values the ACP modules read.
mod json_values;
#[cfg(any(test, feature = "test-support"))]
pub mod testing;
mod timers;
