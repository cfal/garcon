pub mod cli_dispatcher;
mod executor_client;
mod producer_frontier;
mod remote_agent_integration;
mod remote_browser;
mod remote_files;
mod remote_git;
mod remote_history;
mod remote_producers;
mod remote_terminals;
mod sessions;
pub(crate) mod wire;

pub use executor_client::RemoteExecutorClientFactory;
#[cfg(feature = "test-support")]
pub use executor_client::{
    AfterInitialize, test_client_with_grace, test_client_with_initialization_barrier,
};
pub use remote_producers::{decode_remote_event, finished_launch};

#[cfg(test)]
mod remote_client_agent_integration_tests;
#[cfg(test)]
mod remote_client_cleanup_tests;
#[cfg(test)]
mod remote_client_file_tests;
#[cfg(test)]
mod remote_client_git_tests;
#[cfg(test)]
mod remote_client_history_tests;
#[cfg(test)]
mod remote_client_producer_tests;
#[cfg(test)]
mod remote_client_sessions_tests;
#[cfg(test)]
mod remote_client_terminal_tests;
#[cfg(test)]
mod remote_client_wire_cases;
#[cfg(test)]
mod remote_client_worker_fixture;
