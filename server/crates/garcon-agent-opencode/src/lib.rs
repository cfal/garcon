//! The OpenCode integration (ADR-027). Ports `server/legacy/server-agents/opencode/src/`:
//! one module per TypeScript file, under `agents::opencode`.

pub mod agents;
pub mod config;
mod errors;
mod integration;
mod logging;

pub use integration::OpenCodeAgentIntegration;
