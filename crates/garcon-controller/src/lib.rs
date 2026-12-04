//! The controller: configuration and the composition root (ADR-022).
//!
//! Ports `legacy/server/controller/config.ts` and `legacy/server/controller/server.ts`. The
//! Local executor is injected by the binary that composes it; this crate never
//! depends on an executor crate.

pub mod attention_tracker;
pub mod carryover_launch_context;
mod chat_surface;
pub mod config;
pub mod execution;
mod provider_configuration;
pub mod pull_request_reviews;
mod remote_settings;
pub mod scheduled_prompts;
pub mod search;
pub mod server;
pub mod telegram;
#[cfg(test)]
mod test_support;
mod ticket_commands;
pub mod workspace_features;
pub mod workspace_lease;
pub mod workspace_version;
