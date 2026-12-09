//! Backend primitives shared by the controller and the worker.

pub mod abortable_wait;
pub mod bounded_text_stream;
pub mod chat_board_error;
pub mod concurrency;
pub mod domain_error;
pub mod errors;
pub mod event_loop;
pub mod event_loop_stalls;
pub mod executor_connection_url;
pub mod executor_disconnect;
pub mod executor_path;
pub mod file_stat;
pub mod generation_limits;
pub mod http_body;
pub mod http_error;
pub mod interactive_deadline;
pub mod json_file_store;
pub mod keyed_lock;
pub mod listener_set;
pub mod log;
pub mod operation_result;
pub mod panic_containment;
pub mod path_boundary;
pub mod persistence;
pub mod portable_path;
pub mod private_file;
#[cfg(all(unix, feature = "test-support"))]
pub mod process_test_gate;
pub mod reference_retention;
pub mod runtime_thread;
pub mod server_runtime;
pub mod shutdown_signal;
pub mod stored_json;
pub mod subscription;
pub mod task_worker;
pub mod terminal_framing;
pub mod ticket_error;
pub mod timer_resolution;
pub mod tracked_tasks;
pub mod unhandled_rejection_policy;
pub mod user_shell;
pub mod workspace_lease;

pub use keyed_lock::KeyedLock;

/// Whether the workspace was compiled with `opt-level = 0`. Test latency
/// bounds read this rather than `cfg!(debug_assertions)`, which the optimized
/// `ci-test` profile also enables.
pub const UNOPTIMIZED_BUILD: bool = matches!(env!("GARCON_OPT_LEVEL").as_bytes(), b"0");
