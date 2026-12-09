//! The executor: the only public entry to runtime services and integrations.
//!
//! The controller receives a started executor's service handle from the
//! binary that composes them and never depends on this crate
//! (ADR-022). Ports `server/remote/worker.ts` (TypeScript reference), `server/remote/worker-cli.ts` (TypeScript reference),
//! and `server/remote/server/` (TypeScript reference).

pub mod cli;
mod cli_gateway;
mod default_agent_integrations;
mod executor_rpc_server;
mod git_rpc_server;
mod history_rpc_server;
mod listener_secret;
mod network_proxy_rpc_server;
mod producer_relay;
mod terminal_rpc_server;
mod worker;

#[cfg(feature = "test-support")]
pub use worker::testing;

pub use worker::{
    Executor, ExecutorIntegrationOptions, ExecutorOptions, ExecutorWorkerOptions, WorkerConnection,
};
