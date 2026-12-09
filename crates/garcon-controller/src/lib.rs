//! The controller: configuration and the composition root.
//!
//! Ports `legacy/server/controller/config.ts` and `legacy/server/controller/server.ts`. The
//! Local executor is a `garcon-executor --managed-local` child that the controller
//! supervises and reaches over a loopback executor link (ADR-037); this crate never
//! depends on an executor crate.

mod attention_tracker;
mod carryover_launch_context;
mod chat_surface;
pub mod config;
pub mod execution;
mod provider_configuration;
mod pull_request_reviews;
mod remote_settings;
mod scheduled_prompts;
mod search;
pub mod server;
mod telegram;
#[cfg(test)]
mod test_support;
mod workspace_features;
pub mod workspace_lease;
pub mod workspace_version;
