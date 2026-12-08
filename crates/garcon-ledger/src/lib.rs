//! Controller-owned transcript storage.

pub mod adoption;
pub mod anchor_page;
mod blocking_store;
pub mod clear;
pub mod codec;
pub mod connection_entry;
pub mod connection_setup;
pub mod contracts;
pub mod directories;
pub mod errors;
pub mod export_fold;
pub mod failure_fences;
mod file_stat;
pub mod garcon_command_publication;
mod garcon_command_request;
pub mod imported_drafts;
mod input_composition;
pub mod input_submission;
mod native_activity_query;
pub mod native_history_seed;
mod off_loop_connection;
pub mod preamble_application;
pub mod preamble_history;
pub mod preamble_sanitation;
pub mod presentation;
pub mod producer_lease;
pub mod projection;
mod raw_page;
pub mod reload;
pub mod service;
mod session_query;
pub mod sqlite_operations;
pub mod staging_views;
#[cfg(feature = "test-support")]
pub mod storage_gate;
pub mod store;
#[cfg(test)]
mod tests;
pub mod ticket_outcome_query;
pub mod view_mutation;
pub mod view_reader;
mod write_timings;
