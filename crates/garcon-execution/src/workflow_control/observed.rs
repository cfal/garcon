use super::*;
use crate::{
    chat_execution_coordinator::ScriptSteerFailure,
    control_state::ScriptControlCheck,
    managed_operation::{ManagedSignalIntake, observer::ManagedTurnWatch},
};
use garcon_chats::agent_resume_controller::AgentResumeRequest;

pub struct WorkflowResumeOptions {
    pub script_profile: garcon_contract::script_permissions::ScriptTurnProfile,
    pub turn_id: String,
    pub allow_steer: bool,
    pub approved_bypass: bool,
}

pub struct WorkflowObservedResume {
    pub turn: ManagedTurnKey,
    pub steered: bool,
    pub uncertain_start: bool,
    pub watch: ManagedTurnWatch,
}

impl WorkflowObservedResume {
    pub(crate) fn after_start_error(
        watch: ManagedTurnWatch,
        record: Option<&crate::command_ledger::CommandLedgerRecord>,
        error: Box<dyn Error>,
    ) -> Result<Self, ManagedDispatchError> {
        if error.is::<WorkflowControlRefused>() {
            return Err(ManagedDispatchError::Refused(error));
        }
        if error
            .downcast_ref::<DomainError>()
            .is_some_and(|domain| domain.code == ErrorCode::SESSION_LIMIT)
        {
            return Err(ManagedDispatchError::Uncertain(error));
        }
        let failure = classify_dispatch_failure(record, error);
        let turn = watch.key();
        if matches!(failure, ManagedDispatchError::Uncertain(_))
            && record.is_some_and(|record| {
                record.chat_id == turn.chat_id.as_str()
                    && record.turn_id.as_ref() == Some(&turn.turn_id)
            })
        {
            return Ok(Self {
                turn: turn.clone(),
                watch,
                steered: false,
                uncertain_start: true,
            });
        }
        Err(failure)
    }
}

impl WorkflowChatControls {
    pub async fn resume_observed(
        self: &Rc<Self>,
        workflow: WorkflowControlIdentity,
        target: WorkflowControlTarget,
        prompt: String,
        fence: WorkflowControlFence,
        options: WorkflowResumeOptions,
    ) -> Result<WorkflowObservedResume, ManagedDispatchError> {
        if prompt.len() > GARCON_START_PROMPT_MAX_BYTES
            || options.turn_id.is_empty()
            || options.turn_id.len() > 128
        {
            return Err(ManagedDispatchError::Refused(
                "Invalid workflow resume reservation or prompt".into(),
            ));
        }
        let request = workflow
            .request_id()
            .map_err(ManagedDispatchError::Refused)?;
        let chat = target.chat_id.clone();
        let key = command_ledger_key("agent-run", &chat, &request);
        let deadline = fence.deadline;
        let usage = if options.approved_bypass {
            TargetUse::ApprovedConversation
        } else {
            TargetUse::Conversation
        };
        let authority = self.guard(target.clone(), fence, usage);
        let coordinator = self.coordinator.clone();
        let expected = coordinator.workflow_stop_turn(&chat);
        let guard = WorkflowControlCheck::new({
            let coordinator = coordinator.clone();
            let chat = chat.clone();
            move || {
                authority.check()?;
                if !coordinator.workflow_input_clear(&chat) {
                    return Err(stale_control().into());
                }
                Ok(())
            }
        });
        let commands = self.commands.clone();
        let start_key = key.clone();
        let outcome = self
            .commands
            .support
            .with_chat_mutation_locks(std::slice::from_ref(&chat), move |ordinary| async move {
                guard.check()?;
                let deadline = deadline.min(ordinary);
                let chat = &target.chat_id;
                let observer = coordinator
                    .managed_observer()
                    .ok_or("Turn observer unavailable")?;
                if coordinator.workflow_stop_turn(chat) != expected {
                    return Err(stale_control().into());
                }
                if let Some(turn_id) = expected {
                    if !options.allow_steer {
                        return Err("Workflow target is busy".into());
                    }
                    let turn = ManagedTurnKey {
                        chat_id: chat.clone(),
                        turn_id,
                    };
                    let watch = observer.observe_active(turn.clone())?;
                    let view = transcript_view_id(&target.transcript_view_id)?;
                    let input = AgentResumeRequest {
                        source_chat_id: chat,
                        source_view_id: &view,
                        chat_id: chat,
                        command: &prompt,
                        user_message_presentation: None,
                        inter_agent_message: None,
                        client_request_id: request.clone(),
                        client_message_id: request,
                    };
                    let check = ScriptControlCheck::new({
                        let coordinator = coordinator.clone();
                        let turn = turn.clone();
                        move || {
                            guard.is_current()
                                && coordinator.workflow_stop_turn(&turn.chat_id).as_ref()
                                    == Some(&turn.turn_id)
                        }
                    });
                    let result = coordinator
                        .steer_script_message_locked(
                            input,
                            &target.transcript_view_id,
                            deadline,
                            check,
                            Box::new(|_| {}),
                        )
                        .await;
                    return Ok(match result {
                        Ok(id) if id == turn.turn_id => Ok(WorkflowObservedResume {
                            turn,
                            steered: true,
                            uncertain_start: false,
                            watch,
                        }),
                        Ok(_) | Err(ScriptSteerFailure::Unknown) => {
                            Err(ManagedDispatchError::Uncertain(
                                "Workflow steering delivery is unknown".into(),
                            ))
                        }
                        Err(reason) => Err(ManagedDispatchError::Refused(
                            format!("Workflow steering refused: {reason:?}").into(),
                        )),
                    });
                }
                if coordinator.owns_execution(chat) {
                    return Err("Workflow target is busy".into());
                }
                let turn = ManagedTurnKey {
                    chat_id: chat.clone(),
                    turn_id: options.turn_id,
                };
                let watch =
                    observer.watch_workflow_turn(turn.clone(), ManagedSignalIntake::None)?;
                let mut guard = guard;
                guard.reserved_turn = Some(WorkflowTurnReservation {
                    turn_id: turn.turn_id.clone(),
                    script_profile: options.script_profile,
                });
                let input = resume_input(&target, prompt, request);
                let accepted = match commands
                    .submit_workflow_resume_locked(input, deadline, (&workflow, &target), guard)
                    .await
                {
                    Ok(response) => response.accepted,
                    Err(error) => {
                        let record = commands.ledger.get_record(&start_key).await;
                        return Ok(WorkflowObservedResume::after_start_error(
                            watch,
                            record.as_ref(),
                            error,
                        ));
                    }
                };
                if !accepted.success
                    || accepted.chat_id != turn.chat_id
                    || accepted.turn_id != turn.turn_id
                {
                    return Ok(Err(ManagedDispatchError::Uncertain(
                        "Workflow turn acknowledgement mismatch".into(),
                    )));
                }
                Ok(Ok(WorkflowObservedResume {
                    turn,
                    steered: false,
                    uncertain_start: false,
                    watch,
                }))
            })
            .await;
        match outcome {
            Ok(result) => result,
            Err(error) if error.is::<WorkflowControlRefused>() => {
                Err(ManagedDispatchError::Refused(error))
            }
            Err(error) => Err(classify_dispatch_failure(
                self.commands.ledger.get_record(&key).await.as_ref(),
                error,
            )),
        }
    }
}
