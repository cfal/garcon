use std::time::Duration;

use garcon_chats::ShutdownFlushSample;
use tokio::{task::JoinHandle, time::Instant};

use super::*;

#[derive(Clone, Copy)]
struct MetadataCloseTiming {
    outcome: &'static str,
    waited: Duration,
    remaining_at_flush: Duration,
}

fn warn_snapshot_timeout(
    logger: &dyn Logger,
    sample: ShutdownFlushSample,
    reported_phase: ShutdownFlushPhase,
    budget: Duration,
    elapsed: Duration,
    retained: bool,
    metadata_close: Option<MetadataCloseTiming>,
) {
    let final_ms = sample.final_elapsed.map_or_else(
        || "not_entered".into(),
        |elapsed| elapsed.as_millis().to_string(),
    );
    let store = if metadata_close.is_some() {
        "metadata"
    } else {
        "registry"
    };
    let close = metadata_close.map_or_else(String::new, |close| {
        format!(
            " close={} close_wait_ms={} flush_budget_ms={}",
            close.outcome,
            close.waited.as_millis(),
            close.remaining_at_flush.as_millis(),
        )
    });
    logger.warn(&format!(
        "server: final snapshot timeout: store={store} phase=\"{reported_phase}\" writer_phase=\"{}\" stage={} stage_ms={} final_ms={final_ms} budget_ms={} observed_ms={} retained={retained}{close}",
        sample.phase,
        sample.stage,
        sample.stage_age.as_millis(),
        budget.as_millis(),
        elapsed.as_millis(),
    ));
}

impl StartedChatSurface {
    pub(crate) async fn abort_for_shutdown(
        &self,
        quiesced: &mut QuiescedChatSurface,
        timeout: std::time::Duration,
    ) -> ExecutorResult<()> {
        abort_execution_on_shutdown(
            &self.execution.runtime,
            std::mem::take(&mut quiesced.reserved),
            timeout,
            &self.logger,
        )
        .await
    }

    #[cfg(test)]
    pub(crate) async fn dispose(self, quiesced: QuiescedChatSurface) -> ExecutorResult<()> {
        let persistence = self.persistence();
        let artifacts = self.artifacts.clone();
        let search_index = self.search.index.clone();
        let mut flushes = Vec::new();
        let mut result = self
            .dispose_with_flushes(quiesced, &mut flushes, crate::server::TEST_SHUTDOWN_TIMEOUT)
            .await;
        for flush in flushes {
            let flushed = flush.await?;
            if result.is_ok() {
                result = flushed;
            }
        }
        artifacts.close_rendering().await;
        for owner in persistence {
            owner.wait().await;
        }
        let released = search_index.release_index().await.map_err(Into::into);
        result.and(released)
    }

    pub(crate) async fn dispose_with_flushes(
        mut self,
        quiesced: QuiescedChatSurface,
        flushes: &mut Vec<tokio::task::JoinHandle<ExecutorResult<()>>>,
        timeout: std::time::Duration,
    ) -> ExecutorResult<()> {
        let metadata_closed = quiesced.metadata_closed;
        let metadata_progress = quiesced.metadata_flush_progress;
        let mut error = None;
        let drained = BackgroundDrain {
            commands: Box::pin(self.drain_command_producers()),
            recovery: Box::pin(self.drain_recovery()),
            artifacts: Box::pin(async {
                self.artifacts.drain_writes().await;
                Ok(())
            }),
        }
        .wait(timeout, &mut error, self.logger.as_ref())
        .await;
        for persistence in self.persistence() {
            persistence.seal();
        }
        if drained.is_err() {
            self.cancel_order_lock_waits.cancel();
            self.artifacts.seal_writes();
        }
        let background_drained = drained.is_ok();
        record_error(
            &mut error,
            drained.map_err(|_| "server: shutdown background phases timed out".into()),
            self.logger.as_ref(),
        );
        if background_drained {
            self.ledger.drain_commit_notifications().await;
            record_error(
                &mut error,
                self.wiring.wait_for_idle().await,
                self.logger.as_ref(),
            );
        } else {
            let writes = self.http_workspace_writes.clone();
            let ledger = self.ledger.clone();
            let wiring = self.wiring.clone();
            flushes.push(tokio::task::spawn_local(async move {
                writes.wait().await;
                ledger.drain_commit_notifications().await;
                wiring.wait_for_idle().await
            }));
        }
        drop(self.surface_observers);
        drop(self.event_subscriptions);
        drop(self.settings_changes);
        drop(self.metadata_changes);
        drop(self.agent_command_subscriptions.take());
        self.execution.runtime.unsubscribe();
        settle_shutdown_cleanups(
            [
                Box::pin(self.search.drain(timeout)),
                Box::pin(async {
                    self.carryover.close();
                    Ok(())
                }),
                Box::pin(
                    self.execution
                        .runtime
                        .manager
                        .dispose_after_mutation_drain(),
                ),
                Box::pin(flush_metadata_on_shutdown(
                    &self.metadata,
                    metadata_closed,
                    metadata_progress,
                    flushes,
                    timeout,
                    self.logger.as_ref(),
                )),
            ],
            &mut error,
            self.logger.as_ref(),
        )
        .await;
        record_error(
            &mut error,
            {
                let progress = Rc::new(ShutdownFlushProgress::new(
                    ShutdownFlushPhase::DrainingWrites,
                ));
                let flush = self.chats.flush_on_shutdown(progress.clone());
                let task_progress = progress.clone();
                let mut flush = tokio::task::spawn_local(async move {
                    let result = flush.await.map_err(Into::into);
                    task_progress.result_ready();
                    result
                });
                let started = Instant::now();
                match tokio::time::timeout(timeout, &mut flush).await {
                    Ok(result) => result.map_err(Into::into).and_then(|result| result),
                    Err(_) => {
                        let now = Instant::now();
                        let sample = progress.sample(now);
                        let phase = sample.phase;
                        self.chats.cancel_save_waits();
                        flushes.push(flush);
                        warn_snapshot_timeout(
                            self.logger.as_ref(),
                            sample,
                            phase,
                            timeout,
                            now.saturating_duration_since(started),
                            true,
                            None,
                        );
                        Err(format!("server: chat registry drain timed out ({phase})").into())
                    }
                }
            },
            self.logger.as_ref(),
        );
        error.map_or(Ok(()), Err)
    }

    pub(crate) fn persistence(&self) -> [garcon_stores::persistence::Persistence; 2] {
        [self.artifacts.persistence(), self.ownership.persistence()]
    }

    async fn drain_command_producers(&self) -> ExecutorResult<()> {
        self.order_tasks.close();
        self.http_workspace_writes.wait().await;
        self.order_tasks.wait().await;
        self.startup_tasks.wait().await;
        self.execution.runtime.drain_availability().await;
        self.execution.handoffs.drain().await;
        self.execution.runtime.session_settings.drain().await;
        self.agent_commands.drain().await;
        self.execution.session_commands.support.drain().await;
        self.execution
            .runtime
            .coordinator
            .wait_for_dispatches()
            .await
    }

    async fn drain_recovery(&self) -> ExecutorResult<()> {
        self.execution
            .runtime
            .coordinator
            .wait_for_execution_owners()
            .await;
        self.preamble_selection.drain().await;
        self.clear.drain().await;
        self.reload.drain().await;
        self.ownership.drain().await;
        self.parents.drain().await;
        self.execution.chat_tags.drain().await;
        self.ledger.drain_commit_notifications().await;
        self.chats.drain().await;
        self.wiring.wait_for_idle().await
    }
}

pub(super) async fn flush_metadata_on_shutdown(
    metadata: &Rc<MetadataIndex>,
    metadata_closed: JoinHandle<()>,
    progress: Rc<ShutdownFlushProgress>,
    flushes: &mut Vec<JoinHandle<ExecutorResult<()>>>,
    timeout: Duration,
    logger: &dyn Logger,
) -> ExecutorResult<()> {
    let started = Instant::now();
    let deadline = started + timeout;
    let closed = tokio::time::timeout_at(deadline, metadata_closed).await;
    let close_observed = Instant::now();
    let timeout_message = |phase| format!("server: metadata drain timed out ({phase})");
    progress.set_phase(ShutdownFlushPhase::DrainingSaves);
    let mut flush = tokio::task::spawn_local({
        let metadata = metadata.clone();
        let progress = progress.clone();
        async move {
            let result = metadata.flush_on_shutdown(&progress).await;
            progress.result_ready();
            result
        }
    });
    let close_timing = MetadataCloseTiming {
        outcome: match &closed {
            Ok(Ok(())) => "joined",
            Ok(Err(_)) => "join_error",
            Err(_) => "elapsed",
        },
        waited: close_observed.saturating_duration_since(started),
        remaining_at_flush: deadline.saturating_duration_since(Instant::now()),
    };
    let warn = |sample, phase, now: Instant, retained| {
        warn_snapshot_timeout(
            logger,
            sample,
            phase,
            timeout,
            now.saturating_duration_since(started),
            retained,
            Some(close_timing),
        );
    };
    match tokio::time::timeout_at(deadline, &mut flush).await {
        Ok(result) => {
            closed.map_err(|_| {
                let phase = ShutdownFlushPhase::JoiningMetadataClose;
                let now = Instant::now();
                warn(progress.sample(now), phase, now, false);
                timeout_message(phase)
            })??;
            result?
        }
        Err(_) => {
            let now = Instant::now();
            let sample = progress.sample(now);
            let phase = if closed.is_err() {
                ShutdownFlushPhase::JoiningMetadataClose
            } else {
                sample.phase
            };
            metadata.cancel_save_waits();
            flushes.push(flush);
            warn(sample, phase, now, true);
            Err(timeout_message(phase).into())
        }
    }
}

type ShutdownPhase<'a> = Pin<Box<dyn Future<Output = ExecutorResult<()>> + 'a>>;

pub(super) struct BackgroundDrain<'a> {
    pub(super) commands: ShutdownPhase<'a>,
    pub(super) recovery: ShutdownPhase<'a>,
    pub(super) artifacts: ShutdownPhase<'a>,
}

impl BackgroundDrain<'_> {
    pub(super) async fn wait(
        self,
        timeout: std::time::Duration,
        first: &mut Option<Box<dyn std::error::Error>>,
        logger: &dyn Logger,
    ) -> Result<(), tokio::time::error::Elapsed> {
        tokio::time::timeout(
            timeout,
            settle_shutdown_cleanups(
                [self.commands, self.recovery, self.artifacts],
                first,
                logger,
            ),
        )
        .await
    }
}

pub(super) async fn settle_shutdown_cleanups<const N: usize>(
    phases: [ShutdownPhase<'_>; N],
    first: &mut Option<Box<dyn std::error::Error>>,
    logger: &dyn Logger,
) {
    for phase in phases {
        record_error(first, phase.await, logger);
    }
}

pub(super) fn record_error(
    first: &mut Option<Box<dyn std::error::Error>>,
    result: ExecutorResult<()>,
    logger: &dyn Logger,
) {
    if let Err(error) = result {
        logger.warn(&format!("server: shutdown cleanup error: {error}"));
        first.get_or_insert(error);
    }
}
