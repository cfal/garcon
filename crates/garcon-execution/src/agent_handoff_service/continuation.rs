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
    ) -> ExecutionOperationResult<ContinuationLedgers> {
        let source = self.deps.store.capture_chat_key(source)?;
        let target = self
            .deps
            .store
            .reserve_prospective_chat(target)
            .await
            .map_err(|error| match error {
                ProspectReservationError::Admission(
                    LedgerAdmissionError::AlreadyRegistered
                    | LedgerAdmissionError::Retired
                    | LedgerAdmissionError::CheckoutBusy,
                ) => continuation_collision(target),
                error => error.into(),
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
        Ok(ContinuationLedgers { source, target })
    }

    pub(crate) async fn seed_continuation_ledger(
        &self,
        source: &ChatId,
        target: &ChatId,
        ledgers: &ContinuationLedgers,
        signal: Option<TranscriptReadSignal<'_>>,
    ) -> ExecutionOperationResult<(TranscriptWatermark, TranscriptViewId)> {
        let store = &self.deps.store;
        let source_pin = store
            .probe_existing_pinned(&ledgers.source)
            .await?
            .ok_or_else(|| LedgerError::ViewNotInitialized {
                chat_id: source.to_string(),
            })?;
        let watermark = store.high_watermark(source)?;
        let rows = store.rows_through(source, &watermark).await?;
        let target_view_id = store.new_view_id()?;
        let mut frozen_copy = FrozenConversationDrafts::new(target_view_id.clone());
        let mut steps = EventLoopSteps::new("handoff:freeze-continuation");
        for batch in rows.chunks(64) {
            if let Some(signal) = signal {
                signal.check()?;
            }
            for row in batch {
                frozen_copy.push(row);
            }
            steps.next().await;
        }
        let drafts = frozen_copy.into_drafts();
        drop(source_pin);
        if let Some(signal) = signal {
            signal.check()?;
        }
        let seed = InitializeViewInput {
            view_id: Some(target_view_id),
            content_start_ordinal: drafts.len() as u64 + 1,
            rows: &drafts,
        };
        let view = match store.seed_current_view(ledgers.target.key(), seed).await {
            Ok(view) => view,
            Err(error) => {
                self.discard_continuation_ledger(target, ledgers).await;
                return Err(error.into());
            }
        };
        Ok((watermark, view.view_id))
    }

    pub(crate) async fn discard_continuation_ledger(
        &self,
        chat_id: &ChatId,
        ledgers: &ContinuationLedgers,
    ) {
        if let Err(cleanup) = self.deps.store.delete_chat(ledgers.target.key()).await {
            warn_handoff_failure(
                chat_id,
                "discard-continuation-ledger",
                None,
                cleanup.as_ref(),
            );
        }
    }
}
