//! The OpenCode integration (ADR-027). Ports `server-agents/opencode/src/` (TypeScript reference):
//! one module per TypeScript file, under `agents::opencode`.

pub mod agents;
mod config;
mod errors;
mod integration;
mod logging;

pub use integration::OpenCodeAgentIntegration;
