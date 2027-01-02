use super::*;
use garcon_base::event_loop::EventLoopSteps;
use garcon_contract::{
    garcon_schedule::garcon_schedule_action_content, schedule_duration::schedule_in_run_at,
    scheduled_prompts::*, script::*,
};
use garcon_execution::scheduled_prompts::scheduler::{
    ChatScheduleRead, ScheduledPromptCreationOutcomeUnknownError, ScheduledPromptScheduler,
};
use garcon_stores::scheduled_prompts::store::{
    ScheduledPromptDomainError, ScheduledPromptWriteError, next_run_at,
};

#[derive(serde::Serialize)]
pub(super) struct Target {
    chat: String,
    selection: ScheduledPromptExecutionSelection,
}

impl Target {
    fn capture(chats: &ChatRegistry, chat: &str) -> Option<Self> {
        let entry = chats.get_chat(chat)?;
        Some(Self {
            chat: chat.into(),
            selection: ScheduledPromptExecutionSelection {
                agent_id: entry.agent_id,
                agent_ownership_epoch: Some(entry.agent_ownership_epoch),
                model: Some(entry.model),
            },
        })
    }

    fn current(&self, chats: &ChatRegistry) -> bool {
        Self::capture(chats, &self.chat).is_some_and(|now| now.selection == self.selection)
    }

    fn check_read(&self, authority: &Authorized, chats: &ChatRegistry) -> ExecutorResult<()> {
        recheck(authority)?;
        if !self.current(chats) {
            return Err(LockAborted.into());
        }
        Ok(())
    }

    async fn disclose(
        self,
        index: u32,
        chats: Rc<ChatRegistry>,
        authority: &Authorized,
        result: ScriptCallResult,
    ) -> Result<ScriptHostOutcome, ScriptResultError> {
        if !script_fits_encoded(&result, SCRIPT_MAX_VALUE_BYTES) {
            return Err(read_error(index));
        }
        authority
            .run_read(index, Rc::new(move || self.current(&chats)), |_| async {
                Ok(result)
            })
            .await
    }

    fn summary(&self, prompt: &ScheduledPrompt) -> Option<ScriptScheduleSummary> {
        self.project(prompt)?;
        Some(ScriptScheduleSummary {
            schedule_id: prompt.id.clone(),
            enabled: prompt.enabled,
            next_run_at: next_run_at(&prompt.schedule).into(),
        })
    }

    async fn summaries(
        positions: Vec<usize>,
        project: impl Fn(usize) -> Option<ScriptScheduleSummary>,
        check: impl Fn() -> ExecutorResult<()>,
    ) -> ExecutorResult<Vec<ScriptScheduleSummary>> {
        let mut steps = EventLoopSteps::new("Project script schedules");
        let mut summaries = Vec::new();
        for position in positions {
            if let Some(summary) = project(position) {
                summaries.push(summary);
            }
            if steps.due() {
                steps.next().await;
                check()?;
            }
        }
        Ok(summaries)
    }

    fn definition(
        &self,
        input: &ScriptSchedule,
        now_ms: i64,
    ) -> ExecutorResult<ScheduledPromptDefinitionInput> {
        if !input.is_valid() {
            return Err(LockAborted.into());
        }
        let first = match &input.first_run {
            ScheduleForChatFirstRun::At { at_utc } => at_utc.clone(),
            ScheduleForChatFirstRun::After { minutes } => schedule_in_run_at(now_ms, minutes.0)?,
            ScheduleForChatFirstRun::AfterInterval => {
                schedule_in_run_at(now_ms, input.interval_minutes.ok_or(LockAborted)? as f64)?
            }
        };
        if input.end_at.as_ref().is_some_and(|end| end < &first) {
            return Err(LockAborted.into());
        }
        let schedule = match input.interval_minutes {
            None => ScheduledPromptScheduleInput::Once(OneOffScheduleInput { run_at_utc: first }),
            Some(interval_minutes) => {
                ScheduledPromptScheduleInput::Recurring(RecurringScheduleInput {
                    first_run_at_utc: first,
                    interval_minutes,
                    end_at_utc: input.end_at.clone(),
                })
            }
        };
        Ok(ScheduledPromptDefinitionInput {
            schedule,
            target: ScheduledPromptTarget::ExistingChat(ExistingChatScheduledPromptTarget {
                chat_id: self.chat.clone(),
                busy_behavior: input.busy,
                expected_selection: Some(self.selection.clone()),
            }),
            prompt: garcon_schedule_action_content(&input.body),
            name: None,
        })
    }

    fn project(&self, prompt: &ScheduledPrompt) -> Option<ScriptSchedule> {
        let ScheduledPromptTarget::ExistingChat(target) = &prompt.target else {
            return None;
        };
        if target.chat_id != self.chat
            || target.expected_selection.as_ref() != Some(&self.selection)
        {
            return None;
        }
        ScriptSchedule::from_stored_prompt(prompt)
    }
}

fn history(
    schedules: Vec<ScriptScheduleSummary>,
    run_log: Vec<ScheduledPromptRunLogEntry>,
    chat: &str,
    input: &ScriptScheduleHistory,
) -> ScriptScheduleHistoryResult {
    let ids = schedules
        .into_iter()
        .map(|p| p.schedule_id)
        .collect::<HashSet<_>>();
    let items = run_log
        .into_iter()
        .rev()
        .filter_map(|entry| {
            let schedule_id = entry.scheduled_prompt_id?;
            if !ids.contains(schedule_id.as_str())
                || input
                    .schedule_id
                    .as_ref()
                    .is_some_and(|id| *id != schedule_id)
                || entry.chat_id.as_deref().is_some_and(|id| id != chat)
                || entry.workflow_run_id.is_some()
                || entry.at.len() > 40
            {
                return None;
            }
            Some(ScriptScheduleRun {
                schedule_id,
                at: entry.at,
                outcome: entry.outcome,
            })
        })
        .take(input.limit.unwrap_or(20) as usize)
        .collect();
    ScriptScheduleHistoryResult { items }
}

fn refused(index: u32) -> ScriptResultError {
    workspace_error(
        index,
        "SCHEDULE_REFUSED",
        "The schedule operation was refused. Check the schedule and revision.",
    )
}

fn unknown_schedule(index: u32, id: &str) -> ScriptResultError {
    workspace_error(
        index,
        "SCHEDULE_OUTCOME_UNKNOWN",
        &format!(
            "The change to schedule {id} could not be confirmed. Check list_schedules before trying again."
        ),
    )
}

fn recheck(authority: &Authorized) -> ExecutorResult<()> {
    authority.check()?;
    if authority
        .proof
        .borrow()
        .as_ref()
        .is_some_and(|proof| proof())
    {
        Ok(())
    } else {
        Err(LockAborted.into())
    }
}

impl Operations {
    async fn authorize_schedule_read(
        &self,
        request: &ScriptHostRequest<'_>,
        input: &impl serde::Serialize,
    ) -> Result<(Target, Authorized), ScriptResultError> {
        let key = None;
        self.preflight(request, &[])?;
        let chat = request.invocation.origin.ledger_key.chat_id();
        let error = || read_error(request.index);
        let chats = self.scope.chats.clone();
        let target = Target::capture(&chats, chat).ok_or_else(error)?;
        let query = (chat, &target.selection, input);
        let authority = self
            .authorize_workspace(
                request,
                key,
                request.call.function().name(),
                vec![
                    format!("Chat {chat}"),
                    approval_preview(
                        serde_json::to_string(&target.selection).map_err(|_| error())?,
                    ),
                    approval_preview(serde_json::to_string(input).map_err(|_| error())?),
                ],
                digest(&query).map_err(|_| error())?,
            )
            .await?;
        authority.admit().map_err(|_| error())?;
        target.check_read(&authority, &chats).map_err(|_| error())?;
        Ok((target, authority))
    }

    async fn read_schedules(
        &self,
        request: &ScriptHostRequest<'_>,
        input: &impl serde::Serialize,
        read: ChatScheduleRead<'_>,
        project: impl FnOnce(
            &Target,
            u64,
            Vec<ScriptScheduleSummary>,
            Vec<ScheduledPromptRunLogEntry>,
        ) -> ScriptCallResult,
    ) -> Result<ScriptHostOutcome, ScriptResultError> {
        let (target, authority) = self.authorize_schedule_read(request, input).await?;
        let error = || read_error(request.index);
        let chats = self.scope.chats.clone();
        let check = || target.check_read(&authority, &chats);
        let index = self
            .scheduled
            .script_scheduler()
            .chat_index_after_reconciliation_checked(&target.chat, read, check)
            .await
            .map_err(|_| error())?;
        let revision = index.revision;
        let schedules = Target::summaries(
            index.positions,
            |position| {
                self.scheduled
                    .project_script_schedule(revision, position, |prompt| target.summary(prompt))
            },
            || {
                check()?;
                if self.scheduled.script_revision() != revision {
                    return Err(LockAborted.into());
                }
                Ok(())
            },
        )
        .await
        .map_err(|_| error())?;
        let result = project(&target, revision, schedules, index.run_log);
        target
            .disclose(request.index, chats, &authority, result)
            .await
    }

    pub(in crate::chat_surface::agent_commands::scripts::operations) async fn list_schedules(
        &self,
        request: &ScriptHostRequest<'_>,
        input: &ScriptListSchedules,
    ) -> Result<ScriptHostOutcome, ScriptResultError> {
        self.read_schedules(
            request,
            input,
            ChatScheduleRead::List,
            |_, revision, schedules, _| {
                let total = schedules.len();
                let offset = input.offset.unwrap_or_default();
                let items: Vec<_> = schedules
                    .into_iter()
                    .skip(offset as usize)
                    .take(input.limit.unwrap_or(20) as usize)
                    .collect();
                let end = offset as usize + items.len();
                ScriptCallResult::ListSchedules(ScriptListSchedulesResult {
                    revision,
                    total,
                    items,
                    next_offset: if end < total {
                        u32::try_from(end).ok()
                    } else {
                        None
                    },
                })
            },
        )
        .await
    }

    pub(in crate::chat_surface::agent_commands::scripts::operations) async fn get_schedule(
        &self,
        request: &ScriptHostRequest<'_>,
        input: &ScriptGetSchedule,
    ) -> Result<ScriptHostOutcome, ScriptResultError> {
        let (target, authority) = self.authorize_schedule_read(request, input).await?;
        let error = || read_error(request.index);
        let chats = self.scope.chats.clone();
        let check = || target.check_read(&authority, &chats);
        let (revision, prompt) = self
            .scheduled
            .script_scheduler()
            .read_after_reconciliation_checked(check, || {
                (
                    self.scheduled.script_revision(),
                    self.scheduled.script_schedule(&input.schedule_id),
                )
            })
            .await
            .map_err(|_| error())?;
        let prompt = prompt.ok_or_else(error)?;
        let definition = target.project(&prompt).ok_or_else(error)?;
        let result = ScriptCallResult::GetSchedule(ScriptGetScheduleResult {
            revision,
            schedule_id: prompt.id,
            enabled: prompt.enabled,
            next_run_at: next_run_at(&prompt.schedule).into(),
            body: definition.body,
            busy: definition.busy,
            interval_minutes: definition.interval_minutes,
            end_at: definition.end_at,
        });
        target
            .disclose(request.index, chats, &authority, result)
            .await
    }

    pub(in crate::chat_surface::agent_commands::scripts::operations) async fn schedule_history(
        &self,
        request: &ScriptHostRequest<'_>,
        input: &ScriptScheduleHistory,
    ) -> Result<ScriptHostOutcome, ScriptResultError> {
        self.read_schedules(
            request,
            input,
            ChatScheduleRead::History(input.schedule_id.as_deref()),
            |target, _, schedules, run_log| {
                ScriptCallResult::ScheduleHistory(history(schedules, run_log, &target.chat, input))
            },
        )
        .await
    }
    pub(super) fn schedule_target(
        &self,
        request: &ScriptHostRequest<'_>,
        rules: &[ScriptPermissionKey],
    ) -> Result<Target, ScriptResultError> {
        self.preflight(request, rules)?;
        let chat = request.invocation.origin.ledger_key.chat_id();
        Target::capture(&self.scope.chats, chat)
            .filter(|target| self.schedule_target_current(target, rules))
            .ok_or_else(|| refused(request.index))
    }

    pub(super) fn schedule_target_current(
        &self,
        target: &Target,
        rules: &[ScriptPermissionKey],
    ) -> bool {
        target.current(&self.scope.chats)
            && (!rules.contains(&ScriptPermissionKey::Schedules)
                || matches!(
                    garcon_execution::registered_execution_commands::chat_execution_policy(
                        &self.scope.chats,
                        &self.directory,
                        &target.chat
                    ),
                    Ok(garcon_contract::agents::AgentExecutionPolicy::Conversation)
                ))
    }

    pub(in crate::chat_surface::agent_commands::scripts::operations) async fn change_schedule(
        &self,
        request: &ScriptHostRequest<'_>,
        change: Change<'_>,
    ) -> Result<ScriptHostOutcome, ScriptResultError> {
        let function = request.call.function();
        let rules = workspace_rules(function);
        let target = self.schedule_target(request, &rules)?;
        let index = request.index;
        let error = || refused(index);
        let chat = request.invocation.origin.ledger_key.chat_id();
        let chats = self.scope.chats.clone();
        let (id, revision) = match change {
            Change::Create(input) => (None, input.expected_revision),
            Change::Update(input) => (Some(&input.schedule_id), input.expected_revision),
            Change::Enable(input) | Change::Disable(input) | Change::Delete(input) => {
                (Some(&input.schedule_id), input.expected_revision)
            }
        };
        let revision_current =
            || revision.is_none_or(|expected| expected == self.scheduled.script_revision());
        let (previous, enabled) = if let Some(id) = id {
            let prompt = self.scheduled.script_schedule(id).ok_or_else(error)?;
            (
                Some(target.project(&prompt).ok_or_else(error)?),
                prompt.enabled,
            )
        } else {
            (None, true)
        };
        if !revision_current() {
            return Err(error());
        }
        let details = change
            .approval_details(&target, revision, previous.as_ref(), enabled)
            .map_err(|_| error())?;
        let authority = self
            .authorize_workspace_rules(
                request,
                rules,
                function.name(),
                details,
                digest(&(chat, &target.selection, revision, enabled, &previous))
                    .map_err(|_| error())?,
            )
            .await?;
        authority.admit().map_err(|_| error())?;
        let check = || -> ExecutorResult<()> {
            recheck(&authority)?;
            if !self.schedule_target_current(&target, &authority.operation.rules)
                || !revision_current()
            {
                return Err(LockAborted.into());
            }
            if let Some(id) = id
                && (self.scheduled.has_schedule_grant(id)
                    || (revision.is_none()
                        && !self.scheduled.script_schedule(id).is_some_and(|prompt| {
                            prompt.enabled == enabled && target.project(&prompt) == previous
                        })))
            {
                return Err(LockAborted.into());
            }
            Ok(())
        };
        check().map_err(|_| error())?;
        let revision_before = self.scheduled.script_revision();
        let result = change
            .apply(
                self.scheduled.script_scheduler(),
                &target,
                self.scheduled.script_now_ms(),
                check,
            )
            .await;
        let mut outcome = schedule_result(
            index,
            function,
            id.map(String::as_str),
            self.scheduled.script_revision() != revision_before,
            result,
        );
        outcome.disclosure = authority.take_disclosure(Rc::new(move || target.current(&chats)));
        Ok(outcome)
    }
}

fn schedule_result(
    index: u32,
    function: ScriptFunction,
    id: Option<&str>,
    revision_changed: bool,
    result: ExecutorResult<ScriptCallResult>,
) -> ScriptHostOutcome {
    let target_id = match &result {
        Ok(ScriptCallResult::CreateSchedule(created)) => Some(created.schedule_id.clone()),
        Err(cause) if id.is_none() => cause
            .downcast_ref::<ScheduledPromptCreationOutcomeUnknownError>()
            .map(|error| error.schedule_id.clone()),
        _ => id.map(str::to_owned),
    };
    let (answer, status) = match result {
        Ok(answer) => (Ok(answer), ScriptEffectStatus::Accepted),
        Err(cause)
            if cause.is::<ScheduledPromptDomainError>()
                || cause.is::<LockAborted>()
                || (id.is_none() && !cause.is::<ScheduledPromptCreationOutcomeUnknownError>())
                || (!revision_changed
                    && cause
                        .downcast_ref::<ScheduledPromptWriteError>()
                        .is_some_and(|failure| !failure.renamed)) =>
        {
            (Err(refused(index)), ScriptEffectStatus::Rejected)
        }
        Err(_) => (
            Err(unknown_schedule(
                index,
                target_id.as_deref().unwrap_or_default(),
            )),
            ScriptEffectStatus::Unknown,
        ),
    };
    ScriptHostOutcome {
        answer,
        disclosure: None,
        after_result: None,
        effect: Some(workspace_effect(index, function, status, target_id)),
    }
}

#[derive(Clone, Copy)]
pub(in crate::chat_surface::agent_commands::scripts::operations) enum Change<'a> {
    Create(&'a ScriptCreateSchedule),
    Update(&'a ScriptUpdateSchedule),
    Enable(&'a ScriptEnableSchedule),
    Disable(&'a ScriptDisableSchedule),
    Delete(&'a ScriptDeleteSchedule),
}

impl Change<'_> {
    fn approval_details(
        self,
        target: &Target,
        revision: Option<u64>,
        previous: Option<&ScriptSchedule>,
        enabled: bool,
    ) -> ExecutorResult<Vec<String>> {
        let status = if enabled { "enabled" } else { "disabled" };
        let (id, definition, transition) = match self {
            Self::Create(input) => ("new", &input.definition, "enabled".to_owned()),
            Self::Update(input) => (
                input.schedule_id.as_str(),
                &input.definition,
                format!("remains {status}"),
            ),
            Self::Enable(input) => (
                input.schedule_id.as_str(),
                previous.ok_or(LockAborted)?,
                format!("{status} to enabled"),
            ),
            Self::Disable(input) => (
                input.schedule_id.as_str(),
                previous.ok_or(LockAborted)?,
                format!("{status} to disabled"),
            ),
            Self::Delete(input) => (
                input.schedule_id.as_str(),
                previous.ok_or(LockAborted)?,
                format!("{status} to deleted"),
            ),
        };
        let mut details = vec![
            format!("Chat {}", target.chat),
            match revision {
                Some(revision) => format!("Schedule {id}, revision {revision}, {transition}"),
                None => format!("Schedule {id}, {transition}"),
            },
            format!(
                "First run {}, interval minutes {}, end at {}",
                serde_json::to_string(&definition.first_run)?,
                serde_json::to_string(&definition.interval_minutes)?,
                serde_json::to_string(&definition.end_at)?
            ),
            format!("Busy behavior {}", serde_json::to_string(&definition.busy)?),
            approval_preview(serde_json::to_string(&target.selection)?),
        ];
        if matches!(self, Self::Create(_) | Self::Update(_) | Self::Enable(_)) {
            details.push(approval_preview(serde_json::to_string(&definition.body)?));
        }
        Ok(details)
    }

    async fn apply(
        self,
        scheduler: &Rc<ScheduledPromptScheduler>,
        target: &Target,
        now_ms: i64,
        check: impl Fn() -> ExecutorResult<()>,
    ) -> ExecutorResult<ScriptCallResult> {
        let receipt = |schedule_id: String, revision| ScriptUpdateScheduleResult {
            schedule_id,
            revision,
        };
        Ok(match self {
            Self::Create(input) => {
                let raw = serde_json::to_value(target.definition(&input.definition, now_ms)?)?;
                let created = scheduler
                    .create_checked(input.expected_revision, &raw, check)
                    .await?;
                ScriptCallResult::CreateSchedule(ScriptCreateScheduleResult {
                    schedule_id: created.scheduled_prompt.id,
                    revision: created.snapshot.revision,
                    next_run_at: next_run_at(&created.scheduled_prompt.schedule).into(),
                })
            }
            Self::Update(input) => {
                let raw = serde_json::to_value(target.definition(&input.definition, now_ms)?)?;
                let snapshot = scheduler
                    .update_checked(&input.schedule_id, input.expected_revision, &raw, check)
                    .await?;
                ScriptCallResult::UpdateSchedule(receipt(
                    input.schedule_id.clone(),
                    snapshot.revision,
                ))
            }
            Self::Enable(input) | Self::Disable(input) => {
                let enabled = matches!(self, Self::Enable(_));
                let snapshot = scheduler
                    .set_enabled_with_revision(
                        &input.schedule_id,
                        enabled,
                        input.expected_revision,
                        check,
                    )
                    .await?;
                let result = receipt(input.schedule_id.clone(), snapshot.revision);
                if enabled {
                    ScriptCallResult::EnableSchedule(result)
                } else {
                    ScriptCallResult::DisableSchedule(result)
                }
            }
            Self::Delete(input) => {
                let snapshot = scheduler
                    .remove_with_revision(&input.schedule_id, input.expected_revision, check)
                    .await?;
                ScriptCallResult::DeleteSchedule(receipt(
                    input.schedule_id.clone(),
                    snapshot.revision,
                ))
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uncertain_creation_identifies_the_schedule_in_the_error_and_effect() {
        let cause = ScheduledPromptCreationOutcomeUnknownError::new(
            "schedule-1".into(),
            "sync failed".into(),
        );
        let function = ScriptFunction::CreateSchedule;
        let outcome = schedule_result(2, function, None, true, Err(cause.into()));
        let error = outcome.answer.unwrap_err();
        assert_eq!(error.code, "SCHEDULE_OUTCOME_UNKNOWN");
        assert!(error.message.contains("schedule-1"));
        assert!(error.message.contains("list_schedules"));
        assert_eq!(
            outcome.effect,
            Some(workspace_effect(
                2,
                function,
                ScriptEffectStatus::Unknown,
                Some("schedule-1".into())
            ))
        );
    }

    fn target() -> Target {
        Target {
            chat: "123".into(),
            selection: ScheduledPromptExecutionSelection {
                agent_id: "agent".into(),
                agent_ownership_epoch: Some("epoch".into()),
                model: Some("model".into()),
            },
        }
    }
    fn prompt() -> ScheduledPrompt {
        let input = ScriptSchedule {
            interval_minutes: None,
            end_at: None,
            first_run: ScheduleForChatFirstRun::At {
                at_utc: "2030-01-01T00:00:00.000Z".into(),
            },
            busy: ScheduledPromptBusyBehavior::Queue,
            body: "<test>".into(),
        };
        let raw = serde_json::to_value(target().definition(&input, 0).unwrap()).unwrap();
        let definition = normalize_scheduled_prompt_definition_input(&raw).unwrap();
        ScheduledPrompt {
            id: "safe".into(),
            enabled: true,
            name: None,
            schedule: ScheduledPromptSchedule::Once(OneOffScheduledPromptSchedule {
                next_run_at: "2030-01-01T00:00:00.000Z".into(),
            }),
            target: definition.target,
            prompt: definition.prompt,
            created_at: String::new(),
            updated_at: String::new(),
            from_definition: true,
        }
    }
    #[test]
    fn relative_timing_rounds_from_admission_and_keeps_the_selection() {
        let target = target();
        let mut input = ScriptSchedule {
            first_run: ScheduleForChatFirstRun::After {
                minutes: garcon_js::Number(5.0),
            },
            interval_minutes: None,
            end_at: None,
            busy: ScheduledPromptBusyBehavior::Queue,
            body: String::new(),
        };
        let once = target.definition(&input, 1).unwrap();
        assert_eq!(
            once.schedule,
            ScheduledPromptScheduleInput::Once(OneOffScheduleInput {
                run_at_utc: "1970-01-01T00:06:00.000Z".into(),
            })
        );
        assert_eq!(once.target, prompt().target);
        assert_eq!(once.prompt, garcon_schedule_action_content(""));
        assert!(target.definition(&input, i64::MAX).is_err());

        input.first_run = ScheduleForChatFirstRun::AfterInterval;
        assert!(target.definition(&input, 1).is_err());
        input.interval_minutes = Some(15);
        input.end_at = Some("2030-01-01T00:16:00.000Z".into());
        let now = 1_893_456_000_001;
        let recurring = target.definition(&input, now).unwrap();
        assert_eq!(
            recurring.schedule,
            ScheduledPromptScheduleInput::Recurring(RecurringScheduleInput {
                first_run_at_utc: input.end_at.clone().unwrap(),
                interval_minutes: 15,
                end_at_utc: input.end_at.clone(),
            })
        );
        assert!(target.definition(&input, now + 60_000).is_err());
        let create = ScriptCreateSchedule {
            definition: input,
            expected_revision: Some(3),
        };
        let details = Change::Create(&create)
            .approval_details(&target, Some(3), None, true)
            .unwrap()
            .join("\n");
        assert!(details.contains("after-interval"));
        assert!(details.contains("interval minutes 15"));
        assert!(details.contains("2030-01-01T00:16:00.000Z"));
        assert!(details.contains("epoch"));
    }

    #[tokio::test]
    async fn projecting_large_schedules_yields_and_rechecks_authority() {
        let mut large = prompt();
        large.prompt = garcon_schedule_action_content(&"x".repeat(60 * 1024));
        let mut prompts = vec![large; 500];
        for (i, prompt) in prompts.iter_mut().enumerate() {
            prompt.id = format!("schedule-{i}");
            if i % 2 == 1
                && let ScheduledPromptTarget::ExistingChat(chat) = &mut prompt.target
            {
                chat.chat_id = "456".into();
            }
        }
        let heartbeat = std::cell::Cell::new(false);
        let rechecked = std::cell::Cell::new(false);
        let target = target();
        let read = Target::summaries(
            (0..prompts.len()).collect(),
            |position| target.summary(&prompts[position]),
            || {
                rechecked.set(heartbeat.get());
                Ok(())
            },
        );
        let (result, ()) = tokio::join!(biased; read, async { heartbeat.set(true) });
        let summaries = result.unwrap();
        assert!(rechecked.get());
        assert_eq!(summaries.len(), 250);
        assert_eq!(summaries[249].schedule_id, "schedule-498");
    }

    #[test]
    fn only_projects_wrapped_actions_pinned_to_current_chat_and_selection() {
        let mut entry = prompt();
        assert_eq!(target().project(&entry).unwrap().body, "<test>");
        let mut other = target();
        other.chat = "456".into();
        assert!(other.project(&entry).is_none());
        let mut stale = target();
        stale.selection.agent_ownership_epoch = Some("other".into());
        assert!(stale.project(&entry).is_none());
        entry.prompt = "arbitrary".into();
        assert!(target().project(&entry).is_none());
    }
    #[test]
    fn summaries_require_canonical_actions_and_valid_schedule_fields() {
        let target = target();
        let mut entry = prompt();
        assert!(target.summary(&entry).is_some());
        entry.id = "unsafe/id".into();
        assert!(target.summary(&entry).is_none());
        entry = prompt();
        entry.name = Some("named".into());
        assert!(target.summary(&entry).is_none());
        entry = prompt();
        entry.prompt = garcon_schedule_action_content("text").replace('\n', "");
        assert!(target.summary(&entry).is_none());
        entry.prompt = garcon_schedule_action_content(&"x".repeat(SCRIPT_MAX_VALUE_BYTES));
        assert!(target.summary(&entry).is_none());
        entry = prompt();
        entry.schedule = ScheduledPromptSchedule::Recurring(RecurringScheduledPromptSchedule {
            next_run_at: "2030-01-01T00:00:00.000Z".into(),
            interval_minutes: 60,
            end_at: Some("2029-01-01T00:00:00.000Z".into()),
        });
        assert!(target.summary(&entry).is_none());
    }

    #[test]
    fn history_filters_before_limiting_and_omits_private_details() {
        let run = |id: &str, at: &str| ScheduledPromptRunLogEntry {
            at: at.into(),
            scheduled_prompt_id: Some(id.into()),
            prompt_label: Some("private".into()),
            outcome: ScheduledPromptRunOutcome::Sent,
            chat_id: Some("123".into()),
            workflow_run_id: None,
            message: "private".into(),
        };
        let schedules = vec![ScriptScheduleSummary {
            schedule_id: "safe".into(),
            enabled: true,
            next_run_at: "2030-01-01T00:00:00.000Z".into(),
        }];
        let run_log = vec![
            run("safe", "first"),
            run("completed", "second"),
            ScheduledPromptRunLogEntry {
                chat_id: Some("456".into()),
                ..run("safe", "third")
            },
            ScheduledPromptRunLogEntry {
                workflow_run_id: Some("workflow".into()),
                ..run("safe", "fourth")
            },
        ];
        assert!(
            history(
                schedules.clone(),
                run_log.clone(),
                "123",
                &ScriptScheduleHistory {
                    limit: None,
                    schedule_id: Some("completed".into())
                }
            )
            .items
            .is_empty()
        );
        let result = history(
            schedules,
            run_log,
            "123",
            &ScriptScheduleHistory {
                limit: Some(1),
                schedule_id: None,
            },
        );
        assert_eq!(
            serde_json::to_value(result).unwrap(),
            serde_json::json!({"items":[{"at":"first","schedule_id":"safe","outcome":"sent"}]})
        );
    }

    #[test]
    fn approvals_keep_timing_and_status_visible_for_long_prompts() {
        let target = target();
        let mut definition = target.project(&prompt()).unwrap();
        definition.body = "abc".repeat(6000);
        let input = ScriptEnableSchedule {
            schedule_id: "safe".into(),
            expected_revision: Some(3),
        };
        let details = Change::Enable(&input)
            .approval_details(&target, Some(3), Some(&definition), false)
            .unwrap();
        let text = details.join("\n");
        assert!(text.len() < 12 * 1024);
        assert!(text.contains("Chat 123"));
        assert!(text.contains("Schedule safe, revision 3, disabled to enabled"));
        assert!(text.contains("2030-01-01T00:00:00.000Z"));
        assert!(!text.contains(&definition.body));
    }
}
