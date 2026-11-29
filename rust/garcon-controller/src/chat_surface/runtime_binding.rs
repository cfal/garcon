use std::{rc::Rc, time::Duration};

use garcon_base::{keyed_lock::KeyedLock, log::Logger};
use garcon_chats::{
    carryover::compaction::CarryOverCompaction, native_activity::OperationalNotice,
};
use garcon_execution::{
    generation_selection::GenerationSelectionService, preamble_selection::StoredPreambleSelection,
    runtime_router::SingleQueryService, session_settings_service::SettingsCommitCallback,
};
use garcon_interface::resources::ExecutorResult;
use indexmap::IndexSet;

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
    if chats.is_empty() {
        return Ok(());
    }
    let count = chats.len();
    let mut tasks = tokio::task::JoinSet::new();
    for chat in chats {
        let (execution, logger) = (runtime.coordinator.clone(), logger.clone());
        tasks.spawn_local(async move {
            if let Err(error) = execution.abort_for_shutdown(&chat).await {
                logger.warn(&format!(
                    "server: abort during shutdown failed for {chat}: {error}"
                ));
            }
        });
    }
    let waited = tokio::time::timeout(timeout, async {
        while let Some(result) = tasks.join_next().await {
            if let Err(error) = result {
                logger.warn(&format!("server: shutdown abort task failed: {error}"));
            }
        }
    })
    .await;
    if waited.is_err() {
        tasks.shutdown().await;
        return Err(
            format!("server: shutdown abort wait timed out after {count} session(s)").into(),
        );
    }
    Ok(())
}
