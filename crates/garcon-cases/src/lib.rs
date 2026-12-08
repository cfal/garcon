//! Runs native table tests stored in `cases.jsonl` (ADR-036).
//!
//! A crate's test hands the case directory to [`replay`] with a dispatcher
//! that calls the function named by each case. Every dispatched case must match.
//! Update the expected native behavior directly in `cases.jsonl`.
//! Wildcard results require an explicit case count with
//! [`replay_with_expected_wildcards`].
//!
//! Arguments reach the dispatcher as they were recorded, so a value JSON
//! cannot hold is a marker object. A dispatcher reads an argument with the
//! readers here ([`round_tripped`], [`unknown`], [`text`], [`javascript_number`],
//! [`bigint`]), which give the port the JSON the recorded value round-trips to.
//! An argument that holds a marker JSON cannot carry, such as a Date or a Map,
//! is decoded with [`markers`], which also builds the markers a result needs.
//!
//! ```no_run
//! use serde_json::json;
//!
//! use garcon_cases::{CaseError, replay, text};
//!
//! # fn parse_label(label: &str) -> Option<String> {
//! #     let label = label.trim();
//! #     (!label.is_empty()).then(|| label.to_owned())
//! # }
//! # fn main() {
//! replay("tests/cases/common/labels", |function, args| match function {
//!     "parseLabel" => Ok(json!(text(function, args.first())?.and_then(parse_label))),
//!     _ => Err(CaseError::unhandled(function)),
//! });
//! # }
//! ```

mod arguments;
pub mod child_test;
mod compare;
mod corpus;
#[cfg(unix)]
pub mod fixtures;
mod ledger;
pub mod markers;
mod replay;
#[cfg(unix)]
pub mod shutdown_process;

pub use arguments::{bigint, javascript_number, round_tripped, text, unknown};
pub use replay::{CaseError, Stats, replay, replay_with_expected_wildcards};
