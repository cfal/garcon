//! The OpenCode integration (ADR-027). The runtime lives under
//! `agents::opencode`.

pub mod agents;
mod errors;
mod integration;
mod logging;

pub use integration::OpenCodeAgentIntegration;
