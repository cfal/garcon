use std::{rc::Rc, time::Duration};

use futures::{StreamExt, stream::FuturesUnordered};
use garcon_base::{
    event_loop::{microtask_hop, spawn_started},
    keyed_lock::KeyedLock,
    log::Logger,
};
use garcon_chats::{
    carryover::compaction::CarryOverCompaction, native_activity::OperationalNotice,
};
use garcon_execution::{
    generation_selection::GenerationSelectionService, preamble_selection::StoredPreambleSelection,
    runtime_router::SingleQueryService, session_settings_service::SettingsCommitCallback,
};
use garcon_interface::resources::ExecutorResult;
use indexmap::IndexSet;
use tokio_util::task::AbortOnDropHandle;

use crate::{
    carryover_launch_context::CarryoverLaunchContext,
    execution::{ExecutionFoundation, ExecutionRuntimeBindings, ExecutionRuntimeHandles},
};

use super::{ChatReadStorage, carryover::CarryoverLifecycle};

pub(super) struct RuntimeBindingOptions<'a> {
    pub storage: &'a ChatReadStorage,
    pub carryover: &'a CarryoverLifecycle,
    pub preambles: Rc<StoredPreambleSelection>,
    pub chat_mutation_lock: Rc<KeyedLock>,
    pub notify_operational_notice: Rc<OperationalNotice>,
    pub on_settings_committed: Rc<SettingsCommitCallback>,
    pub max_sessions: f64,
}

pub(super) fn runtime_bindings(
    foundation: &ExecutionFoundation,
    options: RuntimeBindingOptions<'_>,
) -> (ExecutionRuntimeBindings, Rc<dyn CarryOverCompaction>) {
    let generation = Rc::new(GenerationSelectionService {
        directory: foundation.directory.clone(),
        catalog: foundation.catalog.clone(),
        query: Rc::new(SingleQueryService {
            directory: foundation.directory.clone(),
            endpoints: foundation.endpoints.clone(),
        }),
    });
    let context = Rc::new(CarryoverLaunchContext::new(
        options.storage.transcript.service.clone(),
        options.storage.settings.clone(),
        options.carryover.prepared.clone(),
        options.carryover.fitting.clone(),
        generation,
        options.notify_operational_notice,
    ));
    let compaction = context.compaction();
    (
        ExecutionRuntimeBindings {
            preamble_selection: options.preambles,
            chat_mutation_lock: options.chat_mutation_lock,
            launch_context: context,
            settings: options.storage.settings.clone(),
            on_settings_committed: Some(options.on_settings_committed),
            max_sessions: options.max_sessions,
        },
        compaction,
    )
}

pub(super) async fn abort_execution_on_shutdown(
    runtime: &ExecutionRuntimeHandles,
    reserved: Vec<String>,
    timeout: Duration,
    logger: &Rc<dyn Logger>,
) -> ExecutorResult<()> {
    // The ledger's running snapshot does not require a Local integration roster.
    let chats: IndexSet<_> = reserved
        .into_iter()
        .chain(runtime.registry.get_running_chat_ids_snapshot())
        .collect();
    wait_for_session_aborts(chats, timeout, logger, |chat| {
        let execution = runtime.coordinator.clone();
        async move { execution.abort_for_shutdown(&chat).await }
    })
    .await
}

async fn wait_for_session_aborts<F>(
    mut chats: IndexSet<String>,
    timeout: Duration,
    logger: &Rc<dyn Logger>,
    abort: impl Fn(String) -> F,
) -> ExecutorResult<()>
where
    F: Future<Output = ExecutorResult<bool>> + 'static,
{
    chats.retain(|chat| !chat.is_empty());
    if chats.is_empty() {
        return Ok(());
    }
    let count = chats.len();
    let mut tasks = FuturesUnordered::new();
    for chat in chats {
        let work = abort(chat.clone());
        let logger = logger.clone();
        tasks.push(AbortOnDropHandle::new(spawn_started(async move {
            let outcome = work.await;
            microtask_hop().await;
            if let Err(error) = outcome {
                logger.warn(&format!(
                    "server: abort during shutdown failed for {chat}: {error}"
                ));
            }
        })));
    }
    let waited = tokio::time::timeout(timeout, async {
        while let Some(result) = tasks.next().await {
            if let Err(error) = result {
                logger.warn(&format!("server: shutdown abort task failed: {error}"));
            }
        }
    })
    .await;
    if waited.is_err() {
        for task in &tasks {
            task.abort();
        }
        while tasks.next().await.is_some() {}
        return Err(
            format!("server: shutdown abort wait timed out after {count} session(s)").into(),
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};

    use tokio::{sync::Notify, task::LocalSet, time::Instant};

    use super::*;

    #[derive(Default)]
    struct Warnings(RefCell<Vec<String>>);

    impl Logger for Warnings {
        fn debug(&self, _: &str) {}
        fn info(&self, _: &str) {}
        fn warn(&self, message: &str) {
            self.0.borrow_mut().push(message.into());
        }
        fn error(&self, _: &str) {}
    }

    #[tokio::test]
    async fn ignores_running_session_records_without_usable_chat_ids() {
        LocalSet::new()
            .run_until(async {
                let log: Rc<dyn Logger> = Rc::new(Warnings::default());
                let attempted = Cell::new(false);
                wait_for_session_aborts(["".into()].into(), Duration::from_secs(1), &log, |_| {
                    attempted.set(true);
                    std::future::ready(Ok(false))
                })
                .await
                .unwrap();
                assert!(!attempted.get());
            })
            .await;
    }

    #[tokio::test(start_paused = true)]
    async fn awaits_all_running_session_aborts_before_completing() {
        LocalSet::new()
            .run_until(async {
                let log: Rc<dyn Logger> = Rc::new(Warnings::default());
                let release = Rc::new(Notify::new());
                let entered = Rc::new(RefCell::new(Vec::new()));
                let completed = Rc::new(RefCell::new(IndexSet::new()));
                let future = wait_for_session_aborts(
                    ["chat-1".into(), "chat-2".into()].into(),
                    Duration::from_secs(1),
                    &log,
                    |chat| {
                        let (release, entered, completed) =
                            (release.clone(), entered.clone(), completed.clone());
                        async move {
                            entered.borrow_mut().push(chat.clone());
                            if chat == "chat-2" {
                                release.notified().await;
                            }
                            completed.borrow_mut().insert(chat);
                            Ok(true)
                        }
                    },
                );
                tokio::pin!(future);
                assert!(futures::poll!(&mut future).is_pending());
                assert_eq!(*entered.borrow(), ["chat-1", "chat-2"]);
                assert!(!completed.borrow().contains("chat-2"));
                release.notify_one();
                future.await.unwrap();
                let expected: IndexSet<String> = ["chat-1".into(), "chat-2".into()].into();
                assert_eq!(*completed.borrow(), expected);
            })
            .await;
    }

    #[tokio::test(start_paused = true)]
    async fn returns_after_the_timeout_when_an_abort_does_not_settle() {
        LocalSet::new()
            .run_until(async {
                let log: Rc<dyn Logger> = Rc::new(Warnings::default());
                let timeout = Duration::from_millis(5);
                let started = Instant::now();
                let error = tokio::time::timeout(
                    Duration::from_secs(1),
                    wait_for_session_aborts(["chat-1".into()].into(), timeout, &log, |_| {
                        std::future::pending()
                    }),
                )
                .await
                .expect("one held abort must not block shutdown")
                .unwrap_err();
                assert!(started.elapsed() >= timeout);
                assert_eq!(
                    error.to_string(),
                    "server: shutdown abort wait timed out after 1 session(s)"
                );
            })
            .await;
    }

    #[tokio::test(start_paused = true)]
    async fn reports_individual_abort_errors_without_rejecting_the_shutdown_wait() {
        LocalSet::new()
            .run_until(async {
                let warnings = Rc::new(Warnings::default());
                let log: Rc<dyn Logger> = warnings.clone();
                wait_for_session_aborts(
                    ["chat-1".into()].into(),
                    Duration::from_millis(50),
                    &log,
                    |_| async { Err("interrupt failed".into()) },
                )
                .await
                .unwrap();
                assert_eq!(
                    &*warnings.0.borrow(),
                    &["server: abort during shutdown failed for chat-1: interrupt failed"]
                );
            })
            .await;
    }
}
