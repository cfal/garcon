use super::*;
use garcon_contract::{
    garcon_schedule::{garcon_schedule_action_content, parse_garcon_schedule_action},
    schedule_duration::schedule_in_run_at,
    scheduled_prompts::*,
    script::*,
};
use garcon_execution::scheduled_prompts::scheduler::{
    ScheduledPromptCreationOutcomeUnknownError, ScheduledPromptScheduler,
};
use garcon_stores::scheduled_prompts::store::{
    ScheduledPromptDomainError, ScheduledPromptWriteError, next_run_at,
};

struct Target {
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
            || prompt.name.is_some()
            || !(ScriptGetSchedule {
                schedule_id: prompt.id.clone(),
            })
            .is_valid()
        {
            return None;
        }
        let action = parse_garcon_schedule_action(&prompt.prompt)?;
        if garcon_schedule_action_content(&action.body) != prompt.prompt {
            return None;
        }
        let (interval_minutes, end_at) = match &prompt.schedule {
            ScheduledPromptSchedule::Once(_) => (None, None),
            ScheduledPromptSchedule::Recurring(s) => (Some(s.interval_minutes), s.end_at.clone()),
        };
        let definition = ScriptSchedule {
            first_run: ScheduleForChatFirstRun::At {
                at_utc: next_run_at(&prompt.schedule).into(),
            },
            interval_minutes,
            end_at,
            busy: target.busy_behavior,
            body: action.body,
        };
        definition.is_valid().then_some(definition)
    }
}

fn history(
    snapshot: ScheduledPromptsSnapshot,
    chat: &str,
    input: &ScriptScheduleHistory,
) -> ScriptScheduleHistoryResult {
    let ids = snapshot
        .prompts
        .iter()
        .map(|p| p.id.as_str())
        .collect::<HashSet<_>>();
    let items = snapshot
        .run_log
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
    async fn read_schedules(
        &self,
        request: &ScriptHostRequest<'_>,
        input: &impl serde::Serialize,
        project: impl FnOnce(&Target, ScheduledPromptsSnapshot) -> Option<ScriptCallResult>,
    ) -> Result<ScriptHostOutcome, ScriptResultError> {
        let key = ScriptPermissionKey::ReadSchedules;
        if self.preflight(request, &[key])?.profile != ScriptTurnProfile::Interactive {
            return Err(read_error(request.index));
        }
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
        let check = || -> ExecutorResult<()> {
            recheck(&authority)?;
            if !target.current(&chats) {
                return Err(LockAborted.into());
            }
            Ok(())
        };
        check().map_err(|_| error())?;
        let mut snapshot = self
            .scheduled
            .script_scheduler()
            .snapshot_after_reconciliation_checked(check)
            .await
            .map_err(|_| error())?;
        check().map_err(|_| error())?;
        snapshot
            .prompts
            .retain(|p| !self.scheduled.has_schedule_grant(&p.id) && target.project(p).is_some());
        let result = project(&target, snapshot).ok_or_else(error)?;
        if !script_fits_encoded(&result, SCRIPT_MAX_VALUE_BYTES) {
            return Err(error());
        }
        authority
            .run_read(
                request.index,
                Rc::new(move || target.current(&chats)),
                |_| async { Ok(result) },
            )
            .await
    }

    pub(in crate::chat_surface::agent_commands::scripts::operations) async fn list_schedules(
        &self,
        request: &ScriptHostRequest<'_>,
        input: &ScriptListSchedules,
    ) -> Result<ScriptHostOutcome, ScriptResultError> {
        self.read_schedules(request, input, |_, snapshot| {
            let total = snapshot.prompts.len();
            let items = snapshot
                .prompts
                .into_iter()
                .skip(input.offset.unwrap_or_default() as usize)
                .take(input.limit.unwrap_or(20) as usize)
                .map(|p| ScriptScheduleSummary {
                    schedule_id: p.id,
                    enabled: p.enabled,
                    next_run_at: next_run_at(&p.schedule).into(),
                })
                .collect();
            Some(ScriptCallResult::ListSchedules(ScriptListSchedulesResult {
                revision: snapshot.revision,
                total,
                items,
            }))
        })
        .await
    }

    pub(in crate::chat_surface::agent_commands::scripts::operations) async fn get_schedule(
        &self,
        request: &ScriptHostRequest<'_>,
        input: &ScriptGetSchedule,
    ) -> Result<ScriptHostOutcome, ScriptResultError> {
        self.read_schedules(request, input, |target, snapshot| {
            let prompt = snapshot
                .prompts
                .iter()
                .find(|p| p.id == input.schedule_id)?;
            let definition = target.project(prompt)?;
            Some(ScriptCallResult::GetSchedule(ScriptGetScheduleResult {
                revision: snapshot.revision,
                schedule_id: prompt.id.clone(),
                enabled: prompt.enabled,
                next_run_at: next_run_at(&prompt.schedule).into(),
                body: definition.body,
                busy: definition.busy,
                interval_minutes: definition.interval_minutes,
                end_at: definition.end_at,
            }))
        })
        .await
    }

    pub(in crate::chat_surface::agent_commands::scripts::operations) async fn schedule_history(
        &self,
        request: &ScriptHostRequest<'_>,
        input: &ScriptScheduleHistory,
    ) -> Result<ScriptHostOutcome, ScriptResultError> {
        self.read_schedules(request, input, |target, snapshot| {
            Some(ScriptCallResult::ScheduleHistory(history(
                snapshot,
                &target.chat,
                input,
            )))
        })
        .await
    }
    pub(in crate::chat_surface::agent_commands::scripts::operations) async fn create_schedule(
        &self,
        request: &ScriptHostRequest<'_>,
        input: &ScriptCreateSchedule,
    ) -> Result<ScriptHostOutcome, ScriptResultError> {
        self.change_schedule(request, Change::Create(input)).await
    }
    pub(in crate::chat_surface::agent_commands::scripts::operations) async fn update_schedule(
        &self,
        request: &ScriptHostRequest<'_>,
        input: &ScriptUpdateSchedule,
    ) -> Result<ScriptHostOutcome, ScriptResultError> {
        self.change_schedule(request, Change::Update(input)).await
    }
    pub(in crate::chat_surface::agent_commands::scripts::operations) async fn enable_schedule(
        &self,
        request: &ScriptHostRequest<'_>,
        input: &ScriptEnableSchedule,
    ) -> Result<ScriptHostOutcome, ScriptResultError> {
        self.change_schedule(request, Change::Enable(input)).await
    }
    pub(in crate::chat_surface::agent_commands::scripts::operations) async fn disable_schedule(
        &self,
        request: &ScriptHostRequest<'_>,
        input: &ScriptDisableSchedule,
    ) -> Result<ScriptHostOutcome, ScriptResultError> {
        self.change_schedule(request, Change::Disable(input)).await
    }
    pub(in crate::chat_surface::agent_commands::scripts::operations) async fn delete_schedule(
        &self,
        request: &ScriptHostRequest<'_>,
        input: &ScriptDeleteSchedule,
    ) -> Result<ScriptHostOutcome, ScriptResultError> {
        self.change_schedule(request, Change::Delete(input)).await
    }

    async fn change_schedule(
        &self,
        request: &ScriptHostRequest<'_>,
        change: Change<'_>,
    ) -> Result<ScriptHostOutcome, ScriptResultError> {
        let mut rules = vec![ScriptPermissionKey::ManageSchedules];
        let schedules_turn = matches!(
            change,
            Change::Create(_) | Change::Update(_) | Change::Enable(_)
        );
        if schedules_turn {
            rules.push(ScriptPermissionKey::Schedule)
        }
        if self.preflight(request, &rules)?.profile != ScriptTurnProfile::Interactive {
            return Err(refused(request.index));
        }
        let index = request.index;
        let error = || refused(index);
        let chat = request.invocation.origin.ledger_key.chat_id();
        let chats = self.scope.chats.clone();
        let target = Target::capture(&chats, chat).ok_or_else(error)?;
        let allowed_target = || {
            !schedules_turn
                || matches!(
                    garcon_execution::registered_execution_commands::chat_execution_policy(
                        &chats,
                        &self.directory,
                        chat
                    ),
                    Ok(garcon_contract::agents::AgentExecutionPolicy::Conversation)
                )
        };
        if !allowed_target() {
            return Err(error());
        }
        let (id, revision) = match change {
            Change::Create(input) => (
                None,
                input
                    .expected_revision
                    .unwrap_or_else(|| self.scheduled.script_revision()),
            ),
            Change::Update(input) => (Some(&input.schedule_id), input.expected_revision),
            Change::Enable(input) | Change::Disable(input) | Change::Delete(input) => {
                (Some(&input.schedule_id), input.expected_revision)
            }
        };
        let (previous, enabled) = if let Some(id) = id {
            let prompt = self.scheduled.script_schedule(id).ok_or_else(error)?;
            (
                Some(target.project(&prompt).ok_or_else(error)?),
                prompt.enabled,
            )
        } else {
            (None, true)
        };
        if revision != self.scheduled.script_revision() {
            return Err(error());
        }
        let function = request.call.function();
        let details = change
            .approval_details(&target, revision, previous.as_ref(), enabled)
            .map_err(|_| error())?;
        let authority = self
            .authorize_workspace_rules(
                request,
                rules,
                function.name(),
                details,
                digest(&(chat, &target.selection, revision, previous)).map_err(|_| error())?,
            )
            .await?;
        authority.admit().map_err(|_| error())?;
        let check = || -> ExecutorResult<()> {
            recheck(&authority)?;
            if !allowed_target()
                || !target.current(&chats)
                || revision != self.scheduled.script_revision()
            {
                return Err(LockAborted.into());
            }
            if let Some(id) = id
                && self.scheduled.has_schedule_grant(id)
            {
                return Err(LockAborted.into());
            }
            Ok(())
        };
        check().map_err(|_| error())?;
        let result = change
            .apply(
                self.scheduled.script_scheduler(),
                &target,
                revision,
                self.scheduled.script_now_ms(),
                check,
            )
            .await;
        let (answer, status) = match result {
            Ok(answer) => (Ok(answer), ScriptEffectStatus::Accepted),
            Err(cause)
                if cause.is::<ScheduledPromptDomainError>()
                    || cause.is::<LockAborted>()
                    || (matches!(change, Change::Create(_))
                        && !cause.is::<ScheduledPromptCreationOutcomeUnknownError>())
                    || (self.scheduled.script_revision() == revision
                        && cause
                            .downcast_ref::<ScheduledPromptWriteError>()
                            .is_some_and(|failure| !failure.renamed)) =>
            {
                (Err(error()), ScriptEffectStatus::Rejected)
            }
            Err(_) => (
                Err(workspace_error(
                    index,
                    "SCHEDULE_OUTCOME_UNKNOWN",
                    "The schedule change could not be confirmed.",
                )),
                ScriptEffectStatus::Unknown,
            ),
        };
        let disclosure = authority.proof.take().map(|proof| {
            let source = authority.check.clone();
            Rc::new(move || source() && proof() && target.current(&chats)) as ScriptDisclosureGuard
        });
        Ok(ScriptHostOutcome {
            answer,
            disclosure,
            after_result: None,
            effect: Some(workspace_effect(index, function, status)),
        })
    }
}

#[derive(Clone, Copy)]
enum Change<'a> {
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
        revision: u64,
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
            format!("Schedule {id}, revision {revision}, {transition}"),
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
        revision: u64,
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
                let created = scheduler.create_checked(revision, &raw, check).await?;
                ScriptCallResult::CreateSchedule(ScriptCreateScheduleResult {
                    schedule_id: created.scheduled_prompt.id,
                    revision: created.snapshot.revision,
                    next_run_at: next_run_at(&created.scheduled_prompt.schedule).into(),
                })
            }
            Self::Update(input) => {
                let raw = serde_json::to_value(target.definition(&input.definition, now_ms)?)?;
                let snapshot = scheduler
                    .update_checked(&input.schedule_id, revision, &raw, check)
                    .await?;
                ScriptCallResult::UpdateSchedule(receipt(
                    input.schedule_id.clone(),
                    snapshot.revision,
                ))
            }
            Self::Enable(input) | Self::Disable(input) => {
                let enabled = matches!(self, Self::Enable(_));
                let snapshot = scheduler
                    .set_enabled_checked(
                        SetScheduledPromptEnabledRequest {
                            id: input.schedule_id.clone(),
                            expected_revision: revision,
                            enabled,
                        },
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
                    .remove_checked(
                        RemoveScheduledPromptRequest {
                            id: input.schedule_id.clone(),
                            expected_revision: revision,
                        },
                        check,
                    )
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
            .approval_details(&target, 3, None, true)
            .unwrap()
            .join("\n");
        assert!(details.contains("after-interval"));
        assert!(details.contains("interval minutes 15"));
        assert!(details.contains("2030-01-01T00:16:00.000Z"));
        assert!(details.contains("epoch"));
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
        let snapshot = ScheduledPromptsSnapshot {
            revision: 1,
            prompts: vec![prompt()],
            run_log: vec![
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
            ],
        };
        assert!(
            history(
                snapshot.clone(),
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
            snapshot,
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
            expected_revision: 3,
        };
        let details = Change::Enable(&input)
            .approval_details(&target, 3, Some(&definition), false)
            .unwrap();
        let text = details.join("\n");
        assert!(text.len() < 12 * 1024);
        assert!(text.contains("Chat 123"));
        assert!(text.contains("Schedule safe, revision 3, disabled to enabled"));
        assert!(text.contains("2030-01-01T00:00:00.000Z"));
        assert!(!text.contains(&definition.body));
    }
}
