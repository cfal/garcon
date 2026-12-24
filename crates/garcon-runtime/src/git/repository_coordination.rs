use std::future::Future;

use garcon_base::keyed_lock::KeyedLock;
use garcon_base::path_boundary::realpath;
use garcon_interface::resources::ExecutorResult;

use super::operation_context::{git_operation_signal, settle_git_processes};
use super::worktree_layout::probe_worktree_layout;

tokio::task_local! {
    static HELD_REPOSITORY: (usize, String);
}

pub async fn with_repository_mutation<T, Fut>(
    lock: &KeyedLock,
    project_path: &str,
    operation: impl FnOnce() -> Fut,
) -> ExecutorResult<T>
where
    Fut: Future<Output = ExecutorResult<T>>,
{
    let layout = probe_worktree_layout(project_path, None).await;
    let common_dir = layout
        .as_ref()
        .map_or(project_path, |layout| &layout.common_dir);
    let key = realpath(common_dir).await?.to_string_lossy().into_owned();
    let identity = std::ptr::from_ref(lock).addr();
    if HELD_REPOSITORY
        .try_with(|held| held.0 == identity && held.1 == key)
        .unwrap_or(false)
    {
        return operation().await;
    }
    let signal = git_operation_signal();
    #[cfg(all(test, unix))]
    let probe = super::tests::repository_lock_probe::reached_lock();
    lock.run_exclusive(
        &key,
        || {
            #[cfg(all(test, unix))]
            if let Some(probe) = probe {
                probe.set(true);
            }
            HELD_REPOSITORY.scope((identity, key.clone()), async move {
                let result = operation().await;
                settle_git_processes().await;
                result
            })
        },
        signal.as_ref(),
    )
    .await?
}
