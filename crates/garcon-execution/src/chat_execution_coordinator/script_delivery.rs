use std::cell::Cell;

use super::{ChatExecutionCoordinator, ErrorCode};
use crate::{
    accepted_input_handler::AcceptedSteerDelivery, command_support::assert_content,
    control_input_delivery::steer_refused, control_state::ScriptControlCheck,
    execution_errors::execution_domain_error, session_types::AgentSteerOptions,
};
use garcon_chats::agent_resume_controller::AgentResumeRequest;

#[derive(Debug, PartialEq, Eq)]
pub enum ScriptSteerFailure {
    Busy,
    Paused,
    Refused,
    Recorded,
    Unknown,
}

impl ChatExecutionCoordinator {
    pub async fn steer_script_message_locked(
        &self,
        input: AgentResumeRequest<'_>,
        view: &str,
        deadline: f64,
        guard: ScriptControlCheck,
        before_dispatch: Box<dyn FnOnce(&str) + '_>,
    ) -> Result<String, ScriptSteerFailure> {
        use ScriptSteerFailure::{Busy, Paused, Refused, Unknown};
        guard.check().map_err(|_| Refused)?;
        assert_content(input.command, None).map_err(|_| Refused)?;
        let chat = input.chat_id;
        let captured = self.steer_input.capture_target(chat, Some(deadline)).await;
        let control = self.controls.read(chat).await.map_err(|_| Refused)?;
        guard.check().map_err(|_| Refused)?;
        if control.pause.is_some() {
            return Err(Paused);
        }
        let target = captured
            .map_err(|_| Refused)?
            .filter(|target| target.provider_target.is_some())
            .ok_or(Busy)?;
        before_dispatch(&target.turn_id);
        let admitted = Cell::new(false);
        let outcome = self
            .steer_input
            .deliver_guarded(
                AcceptedSteerDelivery {
                    chat_id: chat,
                    content: input.command,
                    provider_content: input.command,
                    options: AgentSteerOptions {
                        client_request_id: input.client_request_id,
                        client_message_id: input.client_message_id,
                        transcript_view_id: view.into(),
                        question_reply: None,
                    },
                    target: &target,
                    after_pending_registered: Box::new(|_| {
                        admitted.set(true);
                        Box::pin(async { Ok(()) })
                    }),
                    user_message_presentation: input.user_message_presentation.clone(),
                    script_profile: Default::default(),
                },
                Some(&guard),
            )
            .await
            .map_err(|error| {
                let code = execution_domain_error(error.as_ref()).map(|domain| domain.code);
                if code == Some(ErrorCode::VALIDATION_FAILED) {
                    Refused
                } else if admitted.get() {
                    if steer_refused(error.as_ref()) {
                        ScriptSteerFailure::Recorded
                    } else {
                        Unknown
                    }
                } else if matches!(
                    code,
                    Some(ErrorCode::STEER_TURN_CHANGED | ErrorCode::STEER_TURN_UNAVAILABLE)
                ) || (code == Some(ErrorCode::SESSION_BUSY)
                    && !self.options.host.queue_settings_current(chat))
                {
                    Busy
                } else if steer_refused(error.as_ref())
                    || crate::execution_errors::is_recoverable_preamble_admission_error(
                        error.as_ref(),
                    )
                {
                    Refused
                } else {
                    Unknown
                }
            })?;
        if outcome.acknowledgement.is_none() {
            return Err(Unknown);
        }
        Ok(outcome.turn_id)
    }
}

impl ChatExecutionCoordinator {
    pub(crate) fn workflow_input_clear(&self, chat: &str) -> bool {
        let control = self.query_state.repository.load(chat);
        control.pause.is_none() && control.entries.is_empty() && control.control_entries.is_empty()
    }
}
