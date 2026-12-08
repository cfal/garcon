//! Streams a source ledger into a continuation chat.

use super::*;

pub(crate) struct ContinuationLedgers {
    source: LedgerKey,
    pub(crate) target: ProspectiveLedger,
}

fn continuation_collision(target: &str) -> Box<dyn Error> {
    DomainError::new(
        ErrorCode::IDEMPOTENCY_CONFLICT,
        format!("Session already exists: {target}"),
        409,
        false,
    )
    .into()
}

impl AgentHandoffService {
    pub(crate) async fn reserve_continuation_ledgers(
        &self,
        source: &str,
        target: &str,
    ) -> ExecutionOperationResult<Option<ContinuationLedgers>> {
        if !self.deps.ledger.has_managed_lifecycle() {
            return Ok(None);
        }
        let source = self.deps.store.capture_chat_key(source)?;
        let target = self
            .deps
            .store
            .reserve_prospective_chat(target)
            .await
            .map_err(|error| match error.downcast_ref::<LedgerAdmissionError>() {
                Some(
                    LedgerAdmissionError::AlreadyRegistered
                    | LedgerAdmissionError::Retired
                    | LedgerAdmissionError::CheckoutBusy,
                ) => continuation_collision(target),
                _ => error,
            })?;
        if let Some(pin) = self.deps.store.probe_existing_pinned(target.key()).await?
            && self
                .deps
                .store
                .current_view_for_pin(target.key(), &pin)?
                .is_some()
        {
            return Err(continuation_collision(target.key().chat_id()));
        }
        Ok(Some(ContinuationLedgers { source, target }))
    }

    pub(crate) async fn seed_continuation_ledger(
        &self,
        source: &str,
        target: &str,
        ledgers: Option<&ContinuationLedgers>,
        signal: Option<TranscriptReadSignal<'_>>,
    ) -> ExecutionOperationResult<(TranscriptWatermark, TranscriptViewId)> {
        let store = &self.deps.store;
        if ledgers.is_none() && store.current_view(target)?.is_some() {
            return Err(continuation_collision(target));
        }
        let source_pin = match ledgers {
            Some(ledgers) => Some(
                store
                    .probe_existing_pinned(&ledgers.source)
                    .await?
                    .ok_or_else(|| LedgerError::ViewNotInitialized {
                        chat_id: source.into(),
                    })?,
            ),
            None => None,
        };
        let watermark = store.high_watermark(source)?;
        let rows = store.rows_through(source, &watermark).await?;
        let mut drafts = Vec::new();
        let mut steps = EventLoopSteps::new("handoff:freeze-continuation");
        for batch in rows.chunks(64) {
            if let Some(signal) = signal {
                signal.check()?;
            }
            drafts.extend(frozen_conversation_drafts(batch));
            steps.next().await;
        }
        drop(source_pin);
        if let Some(signal) = signal {
            signal.check()?;
        }
        let seed = InitializeViewInput {
            view_id: None,
            content_start_ordinal: drafts.len() as u64 + 1,
            rows: &drafts,
        };
        let result = match ledgers {
            Some(ledgers) => store.seed_current_view(ledgers.target.key(), seed).await,
            None => store.seed_current_view_unmanaged(target, seed).await,
        };
        let view = match result {
            Ok(view) => view,
            Err(error) => {
                if ledgers.is_some() || !self.deps.registry.has_chat(target) {
                    self.discard_continuation_ledger(target, ledgers).await;
                }
                return Err(error);
            }
        };
        Ok((watermark, view.view_id))
    }

    pub(crate) async fn discard_continuation_ledger(
        &self,
        chat_id: &str,
        ledgers: Option<&ContinuationLedgers>,
    ) {
        if let Err(cleanup) = self.delete_continuation_ledger(chat_id, ledgers).await {
            warn_handoff_failure(
                chat_id,
                "discard-continuation-ledger",
                None,
                cleanup.as_ref(),
            );
        }
    }

    async fn delete_continuation_ledger(
        &self,
        chat_id: &str,
        ledgers: Option<&ContinuationLedgers>,
    ) -> ExecutionOperationResult<()> {
        if let Some(ledgers) = ledgers {
            return self.deps.store.delete_chat(ledgers.target.key()).await;
        }
        self.deps.ledger.close_chat(chat_id)?;
        self.deps.store.delete_chat_unmanaged(chat_id)
    }
}
