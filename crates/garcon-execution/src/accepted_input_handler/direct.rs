use super::*;

impl AcceptedInputHandler {
    pub async fn schedule(
        &self,
        mut input: AcceptedDirectInput,
    ) -> ExecutionOperationResult<DirectInputScheduleOutcome> {
        let Some(reservation) = self.prepare_direct(&mut input).await? else {
            return Ok(DirectInputScheduleOutcome::Duplicate);
        };
        let signal = reservation.execution_admission.signal().clone();
        let command = input.command;
        let settlement = input.settlement;
        let before: BeforeFailureRelease = Box::new(move |error| {
            Box::pin(async move {
                if !signal.is_cancelled() {
                    settlement
                        .settle_operation_failure(&command, error.as_ref().as_ref())
                        .await?;
                }
                Ok(())
            })
        });
        let task = self.coordinator.clone().run_direct(
            reservation,
            input.content,
            input.options,
            input.dispatch,
            Some(before),
        );
        self.coordinator.track_dispatch(Box::pin(async move {
            if let Err(error) = task.await {
                create_logger("accepted-input").error(&format!("commands: run failed: {error}"));
            }
            Ok(())
        }))?;
        Ok(DirectInputScheduleOutcome::Scheduled)
    }

    pub async fn run_initial(
        &self,
        mut input: AcceptedDirectInput,
    ) -> ExecutionOperationResult<()> {
        let Some(reservation) = self.prepare_direct(&mut input).await? else {
            return Ok(());
        };
        let before: BeforeFailureRelease = Box::new(move |error| {
            Box::pin(settle_initial_failure(
                input.command,
                input.preparation,
                input.settlement,
                error,
            ))
        });
        self.coordinator
            .clone()
            .run_direct(
                reservation,
                input.content,
                input.options,
                input.dispatch,
                Some(before),
            )
            .await
    }

    pub async fn schedule_operation(
        &self,
        input: AcceptedDirectOperation,
    ) -> ExecutionOperationResult<()> {
        let options = self.with_turn_identifiers(&input.command);
        let reservation = match self
            .coordinator
            .reserve_direct(&input.command.chat_id, &options.identity())
        {
            Ok(reservation) => reservation,
            Err(error) => {
                record_admission_failure(&*input.settlement, &input.command, error.as_ref())
                    .await?;
                return Err(error);
            }
        };
        let chat = &input.command.chat_id;
        let abandon = defer({
            let coordinator = self.coordinator.clone();
            let reservation = reservation.clone();
            move || abandon_direct_reservation(coordinator, reservation)
        });
        let prepared = contain_future("execution.direct.operation", async {
            self.coordinator.checkpoint(&reservation)?;
            let control = self
                .checkpoint_after(&reservation, self.controls.read(chat))
                .await?;
            assert_direct_control_available(&control)?;
            self.checkpoint_after(
                &reservation,
                self.project_admission
                    .assert_available(chat, input.admission_deadline),
            )
            .await?;
            self.checkpoint_after(
                &reservation,
                input
                    .settlement
                    .mark_scheduled(&input.command, options.turn_id.as_deref()),
            )
            .await
        })
        .await;
        test_fault::maybe_panic("execution.direct.operation.settle");
        if let Err(mut failure) =
            contained_result(&self.logger, "direct operation failed", prepared)
        {
            let released = self.coordinator.release_direct(&reservation).await;
            abandon.disarm();
            if let Err(error) = released {
                failure = aggregate_failure(
                    Rc::new(failure),
                    error,
                    format!("Failed to release direct operation for {chat}"),
                );
            }
            if let Err(error) =
                record_admission_failure(&*input.settlement, &input.command, failure.as_ref()).await
            {
                failure = aggregate_failure(
                    Rc::new(failure),
                    error,
                    format!("Failed to settle direct operation admission for {chat}"),
                );
            }
            return Err(failure);
        }
        let task = self.coordinator.clone().run_direct(
            reservation,
            String::new(),
            options,
            Some(input.dispatch),
            None,
        );
        abandon.disarm();
        self.coordinator.track_dispatch(Box::pin(async move {
            if let Err(error) = task.await {
                let logger = create_logger("accepted-input");
                logger.error(&format!("compact: failed to compact chat: {error}"));
                if let Err(error) = input
                    .settlement
                    .settle_operation_failure(&input.command, error.as_ref())
                    .await
                {
                    logger.error(&format!(
                        "compact: failed to record command failure: {error}"
                    ));
                }
            }
            Ok(())
        }))
    }

    async fn prepare_direct(
        &self,
        input: &mut AcceptedDirectInput,
    ) -> ExecutionOperationResult<Option<DirectTurnReservation>> {
        let chat = &input.command.chat_id;
        let reservation = match self
            .coordinator
            .reserve_direct(chat, &input.options.identity())
        {
            Ok(reservation) => reservation,
            Err(error) => {
                record_admission_failure(&*input.settlement, &input.command, error.as_ref())
                    .await?;
                return Err(error);
            }
        };
        let abandon = defer({
            let coordinator = self.coordinator.clone();
            let reservation = reservation.clone();
            let message = input.options.client_message_id.clone();
            move || abandon_prepared_direct(coordinator, reservation, message)
        });
        let result = contain_future("execution.direct.prepare", async {
            self.coordinator.checkpoint(&reservation)?;
            if let Some(check) = &input.options.cli_authority {
                check()?;
            }
            let admission = UserInputAdmissionOptions::from_run_options(
                &input.options,
                input.user_message_presentation.clone(),
            );
            let duplicate = self
                .coordinator
                .has_matching_input(chat, &input.content, &admission)
                .await?;
            self.coordinator.checkpoint(&reservation)?;
            if duplicate {
                input
                    .settlement
                    .settle_duplicate_input(&input.command)
                    .await?;
                self.coordinator.release_direct(&reservation).await?;
                return Ok(false);
            }
            let control = self
                .checkpoint_after(&reservation, self.controls.read(chat))
                .await?;
            assert_direct_control_available(&control)?;
            let preparing = (self.performance_now)();
            if let Some(preparation) = &input.preparation {
                let prepared = self
                    .checkpoint_after(
                        &reservation,
                        preparation.prepare(DirectInputPreparationContext {
                            signal: reservation.execution_admission.signal(),
                            assert_admission_active: &|| self.coordinator.checkpoint(&reservation),
                        }),
                    )
                    .await?;
                if prepared.native_fork.is_some() {
                    input.options.native_fork = prepared.native_fork;
                }
            }
            let prepared = (self.performance_now)();
            let deadline = match (input.preparation.is_some(), input.admission_deadline) {
                (true, Some(deadline)) => {
                    let shifted = deadline + prepared - preparing;
                    Some(if prepared.is_nan() || shifted.is_nan() {
                        f64::NAN
                    } else {
                        prepared.max(shifted)
                    })
                }
                (_, deadline) => deadline,
            };
            let project = self
                .checkpoint_after(
                    &reservation,
                    self.project_admission.resolve_available(chat, deadline),
                )
                .await?;
            if let Some(plan) = &input.options.native_fork {
                self.checkpoint_after(&reservation, plan.check_admission())
                    .await?;
            }
            if let Some(guard) = &input.options.run_dispatch_fence {
                guard.check_project(&project)?;
            }
            if let Some(guard) = &input.options.fork_dispatch_fence {
                guard.check_project(&project)?;
            }
            if let Some(guard) = &input.options.script_control_guard {
                guard.check()?;
            }
            if let Some(guard) = &input.options.workflow_control_guard {
                guard.check()?;
            }
            if let Some(check) = &input.options.cli_authority {
                check()?;
            }
            let inserted = self
                .checkpoint_after(
                    &reservation,
                    self.coordinator
                        .admit_input(chat, &input.content, &admission),
                )
                .await?;
            if !inserted {
                input
                    .settlement
                    .settle_duplicate_input(&input.command)
                    .await?;
                self.coordinator.release_direct(&reservation).await?;
                return Ok(false);
            }
            self.checkpoint_after(
                &reservation,
                input
                    .settlement
                    .mark_scheduled(&input.command, input.options.turn_id.as_deref()),
            )
            .await?;
            Ok(true)
        })
        .await;
        test_fault::maybe_panic("execution.direct.prepare.settle");
        let mut failure = match contained_result(&self.logger, "direct input failed", result) {
            Ok(true) => {
                abandon.disarm();
                return Ok(Some(reservation));
            }
            Ok(false) => {
                abandon.disarm();
                return Ok(None);
            }
            Err(error) => error,
        };
        let retain_prepared_target = input.preparation.is_some()
            && is_recoverable_preamble_admission_error(failure.as_ref());
        let mut retryable = !retain_prepared_target;
        let mut preserve_fork_preparation = false;
        if let Some(preparation) = &input.preparation
            && !retain_prepared_target
            && let Err(compensation_error) = preparation.compensate().await
        {
            retryable = false;
            preserve_fork_preparation = true;
            failure = aggregate_failure(
                Rc::new(failure),
                compensation_error,
                format!(
                    "Failed to prepare and roll back {} for {chat}",
                    preparation.operation().as_str()
                ),
            );
        }
        let release = async {
            self.coordinator
                .discard_prepared_input(chat, input.options.client_message_id.as_deref())?;
            self.coordinator.release_direct(&reservation).await
        }
        .await;
        abandon.disarm();
        if let Err(error) = release {
            failure = aggregate_failure(
                Rc::new(failure),
                error,
                format!("Failed to release direct input for {chat}"),
            );
        }
        if let Err(error) = input
            .settlement
            .mark_pre_schedule_failure(
                &input.command,
                PreScheduleFailure {
                    error: failure.as_ref(),
                    retryable,
                    preserve_fork_preparation,
                },
            )
            .await
        {
            failure = aggregate_failure(
                Rc::new(failure),
                error,
                format!("Failed to settle direct input admission for {chat}"),
            );
        }
        Err(failure)
    }

    async fn checkpoint_after<T>(
        &self,
        reservation: &DirectTurnReservation,
        future: impl Future<Output = ExecutionOperationResult<T>>,
    ) -> ExecutionOperationResult<T> {
        let result = future.await?;
        self.coordinator.checkpoint(reservation)?;
        Ok(result)
    }

    fn with_turn_identifiers(&self, command: &AcceptedExecutionCommand) -> RunAgentTurnOptions {
        RunAgentTurnOptions {
            client_request_id: Some(command.client_request_id.clone()),
            client_message_id: Some((self.new_id)()),
            turn_id: command.turn_id.clone().or_else(|| Some((self.new_id)())),
            ..RunAgentTurnOptions::default()
        }
    }
}

fn abandon_prepared_direct(
    coordinator: Rc<dyn AcceptedInputCoordinator>,
    reservation: DirectTurnReservation,
    message: Option<String>,
) {
    let _ = contain_sync("execution.direct.prepare.abandon", || {
        let chat = &reservation.chat_id;
        if let Err(error) = coordinator.discard_prepared_input(chat, message.as_deref()) {
            create_logger("accepted-input")
                .warn(&format!("direct input cleanup failed for {chat}: {error}"));
        }
    });
    abandon_direct_reservation(coordinator, reservation);
}

fn abandon_direct_reservation(
    coordinator: Rc<dyn AcceptedInputCoordinator>,
    reservation: DirectTurnReservation,
) {
    let _ = contain_sync("execution.direct.abandon", || {
        let logger = create_logger("accepted-input");
        spawn_started_contained(
            "execution.direct.release",
            Rc::new(logger.clone()),
            async move {
                if let Err(error) = coordinator.release_direct(&reservation).await {
                    let chat = &reservation.chat_id;
                    logger.warn(&format!("direct input release failed for {chat}: {error}"));
                }
            },
        );
    });
}

async fn settle_initial_failure(
    command: AcceptedExecutionCommand,
    preparation: Option<Rc<dyn DirectInputPreparation>>,
    settlement: Rc<dyn CommandSettlementPort>,
    error: AdmissionAbortReason,
) -> ExecutionOperationResult<()> {
    let mut failure = None;
    if let Some(preparation) = preparation
        && !is_lost_launch_reply(error.as_ref().as_ref())
        && let Err(compensation_error) = preparation.compensate().await
    {
        failure = Some(aggregate_failure(
            Rc::clone(&error),
            compensation_error,
            format!(
                "Failed to roll back {} for {}",
                preparation.operation().as_str(),
                command.chat_id
            ),
        ));
    }
    let current = failure.as_deref().unwrap_or(error.as_ref().as_ref());
    if let Err(settlement_error) = settlement.settle_operation_failure(&command, current).await {
        let primary = failure.map_or(error, Rc::new);
        failure = Some(aggregate_failure(
            primary,
            settlement_error,
            format!("Failed to settle initial input for {}", command.chat_id),
        ));
    }
    failure.map_or(Ok(()), Err)
}

async fn record_admission_failure(
    settlement: &dyn CommandSettlementPort,
    command: &AcceptedExecutionCommand,
    error: &(dyn Error + 'static),
) -> ExecutionOperationResult<()> {
    settlement
        .mark_pre_schedule_failure(
            command,
            PreScheduleFailure {
                error,
                retryable: true,
                preserve_fork_preparation: false,
            },
        )
        .await
}

fn assert_direct_control_available(
    control: &StoredChatExecutionControlState,
) -> ExecutionOperationResult<()> {
    if !has_pending_turn_input(control) && control.pause.is_none() {
        return Ok(());
    }
    Err(Box::new(DomainError::new(
        ErrorCode::SESSION_BUSY,
        "Chat execution is blocked by pending control state",
        409,
        true,
    )))
}
