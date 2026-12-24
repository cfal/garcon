use super::*;

pub(super) struct PlanningCancellation {
    pub(super) token: CancellationToken,
    reason: Cell<Option<&'static str>>,
}

impl PlanningCancellation {
    pub(super) fn cancel(&self, reason: &'static str) {
        if !self.token.is_cancelled() {
            self.reason.set(Some(reason));
            self.token.cancel();
        }
    }
}

pub(super) struct HandoffPreparation {
    pub(super) service: Rc<AgentHandoffService>,
    pub(super) operation_id: String,
    pub(super) submitted_target_hash: String,
    pub(super) input: HandoffPreparationInput,
}

#[async_trait(?Send)]
impl DirectInputPreparation for HandoffPreparation {
    fn operation(&self) -> DirectInputPreparationOperation {
        DirectInputPreparationOperation::AgentHandoff
    }

    async fn prepare(
        &self,
        context: DirectInputPreparationContext<'_>,
    ) -> ExecutionOperationResult<crate::types::DirectInputPreparationOutcome> {
        self.service.check_shutdown()?;
        let decision_attempted = Cell::new(false);
        let mut closed_producer = None;
        let result = self
            .prepare_inner(&context, &decision_attempted, &mut closed_producer)
            .await;
        let Err(error) = result else {
            return Ok(Default::default());
        };
        if as_domain_error(error.as_ref())
            .is_some_and(|error| error.code == ErrorCode::OWNERSHIP_TRANSFER_PENDING)
        {
            return Err(error);
        }
        if decision_attempted.get()
            && let Some(intent) = self.pending()
        {
            return self
                .complete_pending(intent)
                .await
                .map(|()| Default::default());
        }
        if let Some(closed) = closed_producer {
            return Err(self.rollback_closed_producer(closed, error).await);
        }
        Err(error)
    }

    async fn compensate(&self) -> ExecutionOperationResult<()> {
        self.service.deps.prepared.discard(&self.input.chat_id);
        Ok(())
    }
}

impl HandoffPreparation {
    pub(super) async fn rollback_closed_producer(
        &self,
        closed: LedgerKey,
        primary: Box<dyn Error>,
    ) -> Box<dyn Error> {
        if let Err(reopen) = self.restore_source_producer(closed).await {
            warn_handoff_failure(
                &self.input.chat_id,
                "restore-source-producer",
                None,
                reopen.as_ref(),
            );
        }
        primary
    }

    async fn restore_source_producer(&self, closed: LedgerKey) -> ExecutionOperationResult<()> {
        let _pin = self.service.probe_handoff_writer(&closed).await?;
        self.require_source()?;
        self.service
            .deps
            .runtime
            .reopen_producer(&self.input.chat_id)
            .await
    }

    pub(super) fn pending(&self) -> Option<AgentHandoffIntent> {
        self.service
            .deps
            .ownership
            .find_handoff(&self.input.chat_id, &self.input.client_request_id)
    }

    async fn install_decision(&self, intent: AgentHandoffIntent) -> ExecutionOperationResult<()> {
        if let Some(guard) = &self.input.guard_decision {
            guard.bind_target_epoch(&intent.target.agent_ownership_epoch);
        }
        self.service.roll_forward(intent).await
    }

    async fn complete_pending(&self, intent: AgentHandoffIntent) -> ExecutionOperationResult<()> {
        verify_submission(
            &intent,
            &self.submitted_target_hash,
            &self.input.handoff.expected_agent_ownership_epoch,
        )?;
        self.install_decision(intent).await?;
        self.service.notify_committed(&self.input.chat_id).await;
        Ok(())
    }

    async fn prepare_inner(
        &self,
        context: &DirectInputPreparationContext<'_>,
        decision_attempted: &Cell<bool>,
        closed_producer: &mut Option<LedgerKey>,
    ) -> ExecutionOperationResult<()> {
        let deps = &self.service.deps;
        let input = &self.input;
        if let Some(intent) = self
            .service
            .pending_request(&input.chat_id, &input.client_request_id)?
        {
            (context.assert_admission_active)()?;
            if let Some(check) = input
                .guard_decision
                .as_ref()
                .and_then(|guard| guard.cli_authority())
            {
                check()?;
            }
            return self
                .complete_pending(intent)
                .await
                .map(|()| Default::default());
        }
        self.require_source()?;
        let chat = input.chat_id.as_str();
        let target = &input.target;
        let check = || -> ExecutionOperationResult<()> {
            (context.assert_admission_active)()?;
            if let Some(check) = input
                .guard_decision
                .as_ref()
                .and_then(|guard| guard.cli_authority())
            {
                check()?;
            }
            let integration = deps
                .resolver
                .integrations
                .require(&target.agent_id, target.executor_id.as_deref())?;
            assert_handoff_destination(&integration)
        };
        check()?;
        let (key, pin) = self.service.pin_handoff_writer(chat).await?;
        self.require_source()?;
        check()?;
        deps.ledger.close_producer(chat)?;
        *closed_producer = Some(key.clone());
        let watermark = deps.store.high_watermark(chat)?;
        drop(pin);
        let checkpoint = deps
            .store
            .checkpoint_managed_for_handoff(&key, watermark.clone())
            .await?;
        self.require_source()?;
        check()?;
        let verified_writer = deps
            .store
            .probe_existing_pinned(&key)
            .await?
            .ok_or_else(|| LedgerError::ViewNotInitialized {
                chat_id: chat.to_owned(),
            })?;
        if checkpoint.view_id != watermark.view_id || checkpoint.ordinal != watermark.ordinal {
            return Err("Transcript changed while the handoff checkpoint was captured".into());
        }
        let outcome = if let Some(command) = input.command.as_deref() {
            let guard = self.service.begin_planning(&input.chat_id);
            let planning = &guard.planning;
            let plan = async {
                let messages = deps
                    .ledger
                    .carryover_messages(
                        chat,
                        &HashSet::new(),
                        Some(TranscriptReadSignal::new(&planning.token)),
                    )
                    .await?;
                deps.carryover
                    .plan_for(CarryOverCompactionInput {
                        on_compaction_started: None,
                        operation: CarryOverCompactionOperation::AgentSwitch,
                        chat_id: chat,
                        messages: Arc::new(messages),
                        destination: CompactionDestination {
                            agent_id: target.agent_id.clone(),
                            model: target.model.clone(),
                            prompt: Some(command.into()),
                        },
                        signal: Some(&planning.token),
                    })
                    .await
            };
            tokio::pin!(plan);
            let result = tokio::select! {
                biased;
                () = context.signal.cancelled() => { planning.token.cancel(); let _ = plan.await; Err(LockAborted.into()) },
                result = &mut plan => result,
            };
            Some(result.map_err(|error| planning.reason.get().map_or(error, Into::into))?)
        } else {
            None
        };
        let decide = || async {
            self.require_source()?;
            check()?;
            if deps.store.high_watermark(chat)? != watermark {
                return Err("Transcript changed after the handoff checkpoint".into());
            }
            deps.resolver
                .endpoint_resolver
                .resolve_selection(ModelSelectionInput {
                    executor_id: target.executor_id.as_deref(),
                    agent_id: Some(&target.agent_id),
                    model: &target.model,
                    api_provider_id: target.api_provider_id.as_deref(),
                    model_endpoint_id: target.model_endpoint_id.as_deref(),
                })?;
            decision_attempted.set(true);
            deps.ownership
                .decide_handoff_with_authority(
                    DecideHandoff {
                        operation_id: self.operation_id.clone(),
                        client_request_id: input.client_request_id.clone(),
                        submitted_target_hash: self.submitted_target_hash.clone(),
                        chat_id: chat.to_owned(),
                        source: HandoffSource {
                            executor_id: input.source.executor_id.clone(),
                            agent_id: input.source.agent_id.clone(),
                            agent_ownership_epoch: input.source.agent_ownership_epoch.clone(),
                        },
                        target: target.clone(),
                        target_agent_ownership_epoch: deps
                            .new_ownership_epoch
                            .as_ref()
                            .map_or_else(|| Uuid::new_v4().to_string(), |new| new()),
                        watermark: JournalWatermark {
                            view_id: watermark.view_id.as_str().into(),
                            ordinal: watermark.ordinal,
                        },
                    },
                    input
                        .guard_decision
                        .as_ref()
                        .and_then(|guard| guard.cli_authority()),
                )
                .await
        };
        let intent = match &input.guard_decision {
            Some(guard) => guard.decide(Box::new(|| decide().boxed_local())).await?,
            None => decide().await?,
        };
        drop(verified_writer);
        let epoch = intent.target.agent_ownership_epoch.clone();
        self.install_decision(intent).await?;
        if let Some(result) = outcome {
            deps.prepared.deposit(PreparedCarryover {
                chat_id: input.chat_id.clone(),
                transcript_view_id: checkpoint.view_id.as_str().into(),
                target_agent_id: target.agent_id.clone(),
                target_executor_id: effective_executor_id(target.executor_id.as_deref()),
                target_ownership_epoch: epoch,
                client_request_id: input.client_request_id.clone(),
                result,
            });
        }
        self.service.notify_committed(chat).await;
        Ok(())
    }

    fn require_source(&self) -> ExecutionOperationResult<()> {
        if self.service.has_pending(&self.input.chat_id) {
            return Err(DomainError::new_ownership_transfer_pending().into());
        }
        let Some(current) = self.service.deps.registry.get_chat(&self.input.chat_id) else {
            return Err(DomainError::new(
                ErrorCode::CHAT_DELETED,
                "The chat was deleted.",
                404,
                false,
            )
            .into());
        };
        let source = &self.input.source;
        if current.agent_id != source.agent_id
            || current.agent_ownership_epoch != source.agent_ownership_epoch
            || effective_executor_id(current.executor_id.as_deref())
                != effective_executor_id(source.executor_id.as_deref())
        {
            return Err(DomainError::new(
                ErrorCode::STALE_CHAT_OWNERSHIP,
                "The chat owner changed during handoff preparation.",
                409,
                false,
            )
            .into());
        }
        Ok(())
    }
}

pub(super) struct PlanningGuard<'a> {
    service: &'a AgentHandoffService,
    chat: &'a ChatId,
    planning: Rc<PlanningCancellation>,
}

impl AgentHandoffService {
    pub(super) fn begin_planning<'a>(&'a self, chat: &'a ChatId) -> PlanningGuard<'a> {
        let planning = Rc::new(PlanningCancellation {
            token: self.shutdown.child_token(),
            reason: Cell::new(None),
        });
        self.preparations
            .borrow_mut()
            .insert(chat.clone(), planning.clone());
        PlanningGuard {
            service: self,
            chat,
            planning,
        }
    }
}

impl Drop for PlanningGuard<'_> {
    fn drop(&mut self) {
        let mut active = self.service.preparations.borrow_mut();
        if active
            .get(self.chat)
            .is_some_and(|value| Rc::ptr_eq(value, &self.planning))
        {
            active.remove(self.chat);
        }
    }
}
