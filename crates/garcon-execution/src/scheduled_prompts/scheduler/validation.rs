//! Validation of definitions, chat targets and schedule-for-chat requests.

use super::*;

pub(super) fn run_source(prompt: &ScheduledPrompt) -> ScheduledPromptRunSource {
    ScheduledPromptRunSource {
        scheduled_prompt_id: prompt.id.clone(),
        prompt_label: scheduled_prompt_label(&prompt.prompt),
    }
}

pub(super) fn validation_error(message: &str) -> ScheduledPromptDomainError {
    ScheduledPromptDomainError::new("SCHEDULED_PROMPT_VALIDATION_FAILED", message, 400)
}

pub(super) fn invalid_definition() -> ScheduledPromptDomainError {
    validation_error("Scheduled prompt is invalid")
}

fn chat_not_found() -> ScheduledPromptDomainError {
    ScheduledPromptDomainError::new("SESSION_NOT_FOUND", "Selected chat was not found", 404)
}

pub(super) fn prompt_not_found() -> ScheduledPromptDomainError {
    ScheduledPromptDomainError::new(
        "SCHEDULED_PROMPT_NOT_FOUND",
        "Scheduled prompt not found",
        404,
    )
}

pub(super) fn schedule_duration_domain_error(
    error: ScheduleDurationError,
) -> ScheduledPromptDomainError {
    use ScheduleDurationError::*;
    let (code, message) = match error {
        Missing => ("SCHEDULE_IN_DURATION_REQUIRED", "Duration is required"),
        SubMinuteUnsupported => (
            "SCHEDULE_IN_SUB_MINUTE_UNSUPPORTED",
            "Seconds and milliseconds are not supported; use at least one minute",
        ),
        InvalidFormat => ("SCHEDULE_IN_DURATION_INVALID", "Duration format is invalid"),
        TooShort => (
            "SCHEDULE_IN_DURATION_TOO_SHORT",
            "Duration must be at least one minute",
        ),
        TooLong => (
            "SCHEDULE_IN_DURATION_TOO_LONG",
            "Duration cannot exceed 365 days",
        ),
    };
    ScheduledPromptDomainError::new(code, message, 400)
}

pub(super) fn assert_valid_schedule_for_chat_request(
    request: &ScheduleForChatRequest,
) -> ExecutorResult<()> {
    let interval = request.interval_minutes;
    let valid_interval =
        interval.is_some_and(|value| is_scheduled_prompt_interval_minutes(&json!(value)));
    let valid_first_run = match &request.first_run {
        ScheduleForChatFirstRun::At { at_utc } => is_minute_aligned_iso(&json!(at_utc)),
        ScheduleForChatFirstRun::AfterInterval => valid_interval,
        ScheduleForChatFirstRun::After { minutes } => {
            is_safe_integer(minutes.0)
                && (1.0..=SCHEDULE_IN_MAX_DELAY_MINUTES as f64).contains(&minutes.0)
        }
    };
    if interval.is_some() && !valid_interval
        || !valid_first_run
        || request
            .end_at_utc
            .as_ref()
            .is_some_and(|end| interval.is_none() || !is_minute_aligned_iso(&json!(end)))
    {
        return Err(invalid_definition().into());
    }
    Ok(())
}

impl ScheduledPromptScheduler {
    pub(super) fn validate_definition(
        &self,
        raw: &Value,
        now: i64,
    ) -> ExecutorResult<ScheduledPromptDefinitionInput> {
        self.validate_definition_with_raw_prompt(raw, now, None)
    }

    pub(super) fn validate_definition_with_raw_prompt(
        &self,
        raw: &Value,
        now: i64,
        raw_prompt: Option<String>,
    ) -> ExecutorResult<ScheduledPromptDefinitionInput> {
        let mut definition =
            normalize_scheduled_prompt_definition_input(raw).ok_or_else(invalid_definition)?;
        definition.raw_prompt = raw_prompt;
        self.validate_normalized_definition(definition, now)
    }

    pub(super) fn validate_normalized_definition(
        &self,
        mut definition: ScheduledPromptDefinitionInput,
        now: i64,
    ) -> ExecutorResult<ScheduledPromptDefinitionInput> {
        let first_run_at = match &definition.schedule {
            ScheduledPromptScheduleInput::Once(schedule) => &schedule.run_at_utc,
            ScheduledPromptScheduleInput::Recurring(schedule) => &schedule.first_run_at_utc,
        };
        if parse_iso_timestamp(first_run_at).is_some_and(|time| time < next_minute(now)) {
            return Err(validation_error("The first run must be at least the next minute").into());
        }
        let validation = &self.deps.validation;
        let policy = match &mut definition.target {
            ScheduledPromptTarget::ExistingChat(target) => {
                let chat = validation
                    .get_chat(&target.chat_id)
                    .ok_or_else(chat_not_found)?;
                let policy = if validation
                    .has_agent(&chat.selection.agent_id, chat.executor_id.as_deref())
                {
                    Some(validation.chat_execution_policy(&target.chat_id)?)
                } else {
                    None
                };
                if policy != Some(AgentExecutionPolicy::Conversation)
                    && target.expected_selection.is_none()
                {
                    target.expected_selection = Some(chat.selection);
                }
                policy
            }
            ScheduledPromptTarget::NewChat(target) => {
                let executor = target.executor_id.as_deref();
                validation.assert_executor_ready(executor)?;
                if !validation.has_agent(&target.agent_id, executor) {
                    return Err(ScheduledPromptDomainError::new(
                        "UNSUPPORTED_AGENT",
                        format!("Unsupported agent: {}", target.agent_id),
                        422,
                    )
                    .into());
                }
                validation.assert_execution_mode_selection_supported(target)?;
                Some(validation.execution_policy(&target.agent_id, executor)?)
            }
        };
        if policy == Some(AgentExecutionPolicy::Conversation) {
            definition.prompt = trim(&definition.prompt).to_owned();
            if has_leading_slash_command(&definition.prompt) {
                return Err(invalid_definition().into());
            }
        }
        if !scheduled_prompt_fits_rendered_limit(&definition.prompt, None)? {
            return Err(invalid_definition().into());
        }
        if let Some(token) = &definition.raw_prompt {
            definition.raw_prompt = Some(garcon_js::json::map_json_string_chunks(
                token,
                |mut chunk, range| {
                    if policy == Some(AgentExecutionPolicy::Conversation) {
                        if range.start == 1 {
                            chunk = garcon_js::trim_start(chunk);
                        }
                        if range.end == token.len() - 1 {
                            chunk = garcon_js::trim_end(chunk);
                        }
                    }
                    Ok(chunk.to_owned())
                },
            )?);
        }
        Ok(definition)
    }

    pub(super) async fn validate_new_chat_target(
        &self,
        target: &NewChatScheduledPromptTarget,
    ) -> ExecutorResult<()> {
        let resolution = self
            .deps
            .inspect_project
            .inspect(target.project_path.clone(), target.executor_id.clone())
            .await;
        let canonical = match resolution? {
            ProjectResolution::Available {
                effective_project_key,
            } => effective_project_key,
            ProjectResolution::Unavailable {
                reason: ProjectUnavailableReason::OutsideBase,
            } => {
                return Err(ScheduledPromptDomainError::new(
                    "PROJECT_PATH_OUTSIDE_BASE",
                    "Project path is outside the allowed base directory",
                    403,
                )
                .into());
            }
            ProjectResolution::Unavailable { .. } => {
                return Err(ScheduledPromptDomainError::new(
                    "PROJECT_PATH_NOT_FOUND",
                    "Project path was not found",
                    404,
                )
                .into());
            }
        };
        let validation = &self.deps.validation;
        if validation.execution_policy(&target.agent_id, target.executor_id.as_deref())?
            == AgentExecutionPolicy::Conversation
            && let PreambleSelectionChoice::Explicit {
                ordered_preamble_ids,
            } = &target.preamble_choice
            && let Err(error) = validation.validate_explicit_preamble_selection(
                &canonical,
                target,
                ordered_preamble_ids,
            )
        {
            return Err(match as_domain_error(error.as_ref()) {
                Some(domain) => ScheduledPromptDomainError {
                    code: domain.code.as_str().into(),
                    message: domain.message.clone(),
                    status: domain.status,
                    retryable: domain.retryable,
                }
                .into(),
                None => error,
            });
        }
        Ok(())
    }

    pub(super) fn assert_current_selection(
        &self,
        target: &ScheduledPromptTarget,
    ) -> ExecutorResult<()> {
        if let ScheduledPromptTarget::ExistingChat(target) = target
            && let Some(expected) = &target.expected_selection
        {
            let chat = self
                .deps
                .validation
                .get_chat(&target.chat_id)
                .ok_or_else(chat_not_found)?;
            if !scheduled_prompt_selection_matches(expected, &chat.selection) {
                return Err(ScheduledPromptDomainError::new(
                    "SCHEDULED_PROMPT_SELECTION_CHANGED",
                    "Execution selection changed before scheduling. Check the chat mode and try again.", 409,
                ).into());
            }
        }
        Ok(())
    }
}
