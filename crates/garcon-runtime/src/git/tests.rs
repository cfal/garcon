use garcon_interface::{abort_signal::AbortSignal, resources::ExecutorResult};
use std::{future::Future, time::Duration};
use tokio_util::sync::CancellationToken;

mod commit_history;
mod commit_message;
pub(super) mod comparison;
mod diff_engine;
mod discard;
#[cfg(unix)]
mod executor_path_safety;
#[cfg(unix)]
mod literal_selections;
mod live_parsers;
mod mutation;
#[cfg(unix)]
mod network_options;
#[cfg(unix)]
mod protected_paths;
#[cfg(unix)]
mod push;
mod read;
mod refs;
#[cfg(unix)]
pub(super) mod repository_lock_probe;
mod review_bodies;
mod review_file_bodies;
#[cfg(unix)]
pub(super) mod run;
mod runtime;
#[cfg(unix)]
mod selected_file_commit;
#[cfg(unix)]
mod untracked_cancellation;
#[cfg(unix)]
mod untracked_normalization;
mod worktrees;

#[cfg(unix)]
pub(super) use executor_path_safety::record_metadata_entry;
#[cfg(unix)]
pub(super) use untracked_normalization::notify_scratch_index_copied;

pub(super) async fn with_git_operation<T, Fut>(
    root: &str,
    caller: Option<&AbortSignal>,
    timeout: Option<Duration>,
    mutation: bool,
    operation: impl FnOnce(CancellationToken) -> Fut,
) -> ExecutorResult<T>
where
    Fut: Future<Output = ExecutorResult<T>>,
{
    super::operation_context::with_git_operation_with_environment(
        root, caller, timeout, mutation, None, operation,
    )
    .await
}
