//! The executor: the only public entry to runtime services and integrations.
//!
//! Its sole public surface is the `garcon-executor` command line, which runs a
//! remote worker or the controller's managed Local worker (ADR-037). The
//! controller reaches either over an executor link and never depends on this
//! crate. Ports `server/remote/worker.ts` (TypeScript reference), `server/remote/worker-cli.ts` (TypeScript reference),
//! and `server/remote/server/` (TypeScript reference).

pub mod cli;
mod cli_gateway;
mod default_agent_integrations;
mod executor_rpc_server;
mod git_rpc_server;
mod history_rpc_server;
mod listener_secret;
mod managed_local;
mod producer_relay;
mod terminal_rpc_server;
mod worker;

#[cfg(feature = "test-support")]
pub use worker::testing;
