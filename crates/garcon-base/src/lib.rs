pub mod bounded_text_stream;
pub mod concurrency;
pub mod detached_failures;
pub mod domain_error;
pub mod errors;
pub mod event_loop;
pub mod event_loop_stalls;
pub mod executor_connection_url;
pub mod executor_disconnect;
pub mod file_stat;
pub mod http_body;
pub mod http_error;
pub mod interactive_deadline;
pub mod json_file_store;
pub mod keyed_lock;
pub mod listener_set;
pub mod log;
pub mod owned_worker;
pub mod panic_containment;
pub mod path_boundary;
pub mod performance_clock;
pub mod persistence;
pub mod private_file;
#[cfg(all(unix, feature = "test-support"))]
pub mod process_test_gate;
pub mod reference_retention;
pub mod runtime_thread;
pub mod shutdown_signal;
pub mod stored_json;
pub mod subscription;
pub mod task_worker;
pub mod ticket_error;
pub mod timer_resolution;
pub mod tracked_tasks;
pub mod workspace_lease;

pub use keyed_lock::KeyedLock;

pub const UNOPTIMIZED_BUILD: bool = matches!(env!("GARCON_OPT_LEVEL").as_bytes(), b"0");
