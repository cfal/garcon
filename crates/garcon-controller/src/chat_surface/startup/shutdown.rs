use garcon_search::transcript_search_service::SearchTeardownIncomplete;

use super::*;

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
        result
    }

    pub(crate) async fn dispose_with_flushes(
        mut self,
        quiesced: QuiescedChatSurface,
        flushes: &mut Vec<tokio::task::JoinHandle<ExecutorResult<()>>>,
        timeout: std::time::Duration,
    ) -> ExecutorResult<()> {
        let metadata_closed = quiesced.metadata_closed;
        let metadata_phase = quiesced.metadata_flush_phase;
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
                Box::pin(close_search(
                    self.search.close(timeout),
                    self.logger.as_ref(),
                )),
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
                Box::pin(async {
                    let deadline = tokio::time::Instant::now() + timeout;
                    let closed = tokio::time::timeout_at(deadline, metadata_closed).await;
                    let metadata = self.metadata.clone();
                    let timeout_message =
                        |phase| format!("server: metadata drain timed out ({phase})");
                    metadata_phase.set(ShutdownFlushPhase::DrainingSaves);
                    let metadata_phase_for_flush = metadata_phase.clone();
                    let mut flush = tokio::task::spawn_local(async move {
                        metadata.flush_on_shutdown(&metadata_phase_for_flush).await
                    });
                    match tokio::time::timeout_at(deadline, &mut flush).await {
                        Ok(result) => {
                            closed.map_err(|_| {
                                timeout_message(ShutdownFlushPhase::JoiningMetadataClose)
                            })??;
                            result?
                        }
                        Err(_) => {
                            let phase = if closed.is_err() {
                                ShutdownFlushPhase::JoiningMetadataClose
                            } else {
                                metadata_phase.get()
                            };
                            self.metadata.cancel_save_waits();
                            flushes.push(flush);
                            Err(timeout_message(phase).into())
                        }
                    }
                }),
            ],
            &mut error,
            self.logger.as_ref(),
        )
        .await;
        record_error(
            &mut error,
            {
                let phase = Rc::new(Cell::new(ShutdownFlushPhase::DrainingWrites));
                let flush = self.chats.flush_on_shutdown(phase.clone());
                let mut flush =
                    tokio::task::spawn_local(async move { flush.await.map_err(Into::into) });
                match tokio::time::timeout(timeout, &mut flush).await {
                    Ok(result) => result.map_err(Into::into).and_then(|result| result),
                    Err(_) => {
                        let phase = phase.get();
                        self.chats.cancel_save_waits();
                        flushes.push(flush);
                        Err(format!("server: chat registry drain timed out ({phase})").into())
                    }
                }
            },
            self.logger.as_ref(),
        );
        error.map_or(Ok(()), Err)
    }

    pub(crate) fn persistence(&self) -> [garcon_base::persistence::Persistence; 2] {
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

async fn close_search(
    closed: impl Future<Output = ExecutorResult<()>>,
    logger: &dyn Logger,
) -> ExecutorResult<()> {
    match closed.await {
        Err(error) if error.is::<SearchTeardownIncomplete>() => {
            logger.warn(&format!(
                "server: transcript search teardown is left to search retirement: {error}"
            ));
            Ok(())
        }
        closed => closed,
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
