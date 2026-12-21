use super::*;
use garcon_remote_client::reference_writes::ExecutorReferenceWrites;

fn selection(prompt: &ScheduledPrompt) -> Option<&ScheduledPromptExecutionSelection> {
    match &prompt.target {
        ScheduledPromptTarget::ExistingChat(target) => target.expected_selection.as_ref(),
        _ => panic!("expected an existing-chat schedule"),
    }
}

fn change_enabled(
    id: &str,
    expected_revision: u64,
    enabled: bool,
) -> SetScheduledPromptEnabledRequest {
    SetScheduledPromptEnabledRequest {
        id: id.into(),
        expected_revision,
        enabled,
    }
}

#[tokio::test]
async fn checks_expanded_schedule_limits_for_every_execution_policy() {
    let suffix = "{{chat_id}}";
    let prompt = format!(
        "{}{suffix}",
        "x".repeat(SCHEDULED_PROMPT_MAX_LENGTH - suffix.len())
    );
    let request = json!({"chatId": "123", "duration": "1h", "prompt": prompt});
    let f = Fixture::new().await;
    for policy in [
        AgentExecutionPolicy::Conversation,
        AgentExecutionPolicy::Literal,
    ] {
        f.validation.policy.set(policy);
        let error = f.scheduler.schedule_in(&request, None).await.unwrap_err();
        assert_eq!(code(error.as_ref()), "SCHEDULED_PROMPT_VALIDATION_FAILED");
    }
    assert!(f.store.list().is_empty());
    assert_eq!(f.store.revision(), 0);
}

#[tokio::test]
async fn creates_a_server_timed_one_off_prompt_for_the_current_chat_with_skip_behavior() {
    let now = "2029-07-10T12:00:45.000Z";
    let occurrence = "2029-07-10T12:02:00.000Z";
    let f = Fixture::unstarted(date_parse(now).unwrap());
    f.store.init().await.unwrap();
    let created = f
        .scheduler
        .schedule_in(
            &json!({
                "chatId":" 123 ", "duration":"1m", "prompt":"  Check the build  ",
            }),
            Some(f.clock.now_ms()),
        )
        .await
        .unwrap();
    let prompt = &created.scheduled_prompt;
    let ScheduledPromptSchedule::Once(schedule) = &prompt.schedule else {
        panic!("one-off")
    };
    let ScheduledPromptTarget::ExistingChat(target) = &prompt.target else {
        panic!("existing chat")
    };
    assert_eq!(schedule.next_run_at, occurrence);
    assert_eq!(target.chat_id, "123");
    assert_eq!(target.busy_behavior, ScheduledPromptBusyBehavior::Skip);
    assert!(target.expected_selection.is_none());
    assert_eq!(prompt.prompt, "Check the build");
    assert_eq!(prompt.created_at, now);
    assert_eq!(created.snapshot.revision, 1);
    assert_eq!(
        created.snapshot.prompts.as_slice(),
        std::slice::from_ref(prompt)
    );
    assert!(!f.cron.at(occurrence).stopped.get());
    assert_eq!(f.cron.jobs.borrow().len(), 1);
    assert_eq!(
        *f.invalidations.borrow(),
        [ScheduledPromptsInvalidationReason::Created]
    );
}

#[tokio::test]
async fn rejects_invalid_schedule_in_duration_prompt_and_chat_inputs_with_typed_errors() {
    let f = Fixture::new().await;
    for (key, value, expected, status) in [
        (
            "duration",
            json!("2m10s"),
            "SCHEDULE_IN_SUB_MINUTE_UNSUPPORTED",
            400,
        ),
        (
            "duration",
            json!("365d1m"),
            "SCHEDULE_IN_DURATION_TOO_LONG",
            400,
        ),
        (
            "prompt",
            json!("/compact"),
            "SCHEDULED_PROMPT_VALIDATION_FAILED",
            400,
        ),
        ("chatId", json!("missing"), "SESSION_NOT_FOUND", 404),
        ("duration", json!(3), "SCHEDULE_IN_DURATION_REQUIRED", 400),
    ] {
        let mut request = json!({"chatId":"123", "duration":"1m", "prompt":"Check the build"});
        request[key] = value;
        let error = f.scheduler.schedule_in(&request, None).await.unwrap_err();
        let error = error.downcast_ref::<ScheduledPromptDomainError>().unwrap();
        assert_eq!(error.code, expected);
        assert_eq!(error.status, status);
    }
    assert!(f.store.list().is_empty());
}

#[tokio::test]
async fn validates_the_same_chat_runtime_boundary_independently_of_the_command_parser() {
    let f = Fixture::new().await;
    let (now, end) = ("2030-01-01T12:00:20.000Z", "2030-01-02T12:00:00.000Z");
    let at = |at_utc: &str| ScheduleForChatFirstRun::At {
        at_utc: at_utc.into(),
    };
    let after = |minutes| ScheduleForChatFirstRun::After {
        minutes: garcon_js::Number(minutes),
    };
    let every = ScheduleForChatFirstRun::AfterInterval;
    for (first_run, interval_minutes, end_at) in [
        (after(366.0 * 1440.0), Some(5), None),
        (after(1.5), Some(5), None),
        (after(0.0), Some(5), None),
        (every.clone(), None, None),
        (every.clone(), Some(0), None),
        (every.clone(), Some(3650 * 1440 + 1), None),
        (every, Some(5), Some("invalid")),
        (at("2030-01-01T12:00:00.000Z"), Some(5), None),
        (at("2030-01-01T12:01:01.000Z"), Some(5), None),
        (after(1.0), None, Some(end)),
    ] {
        let mut request = same_chat_request();
        request.first_run = first_run;
        request.interval_minutes = interval_minutes;
        request.end_at_utc = end_at.map(str::to_owned);
        let error = f
            .scheduler
            .schedule_for_chat(&request, date_parse(now))
            .await
            .unwrap_err();
        assert_eq!(
            code(error.as_ref()),
            "SCHEDULED_PROMPT_VALIDATION_FAILED",
            "{request:?}"
        );
    }
    assert!(f.store.list().is_empty());
    assert_eq!(f.store.revision(), 0);
}

#[tokio::test]
async fn keeps_the_current_cron_handle_active_when_an_edit_conflicts() {
    let f = Fixture::new().await;
    let created = f.scheduler.create(0, &definition(FIRST)).await.unwrap();
    let id = &created.scheduled_prompt.id;
    let current = f.cron.at(FIRST);
    let error = f
        .scheduler
        .update(id, 0, &definition(SECOND))
        .await
        .unwrap_err();
    assert_eq!(code(error.as_ref()), "SCHEDULED_PROMPT_REVISION_CONFLICT");
    assert_eq!(f.store.list(), [created.scheduled_prompt]);
    assert!(!current.stopped.get());
    f.time(FIRST);
    (current.callback)().await;
    assert_eq!(f.dispatcher.calls.borrow().len(), 1);
}

#[tokio::test]
async fn persists_an_hourly_recurring_definition_and_registers_its_first_run() {
    let f = Fixture::new().await;
    let first = "2030-01-01T09:15:00.000Z";
    let mut raw = definition(first);
    raw["schedule"]["intervalMinutes"] = json!(360);
    let created = f.scheduler.create(0, &raw).await.unwrap();
    let prompt = &created.scheduled_prompt;
    let ScheduledPromptSchedule::Recurring(schedule) = &prompt.schedule else {
        panic!("recurring")
    };
    assert_eq!(schedule.interval_minutes, 360);
    assert_eq!(schedule.next_run_at, first);
    assert_eq!(
        created.snapshot.prompts.as_slice(),
        std::slice::from_ref(prompt)
    );
    assert!(!f.cron.at(first).stopped.get());
    f.store.init().await.unwrap();
    assert_eq!(f.store.get(&prompt.id).as_ref(), Some(prompt));
}

#[tokio::test]
async fn names_one_off_runs_after_prompts_that_claiming_and_reconciliation_removed() {
    let f = Fixture::unstarted(date_parse("2030-01-01T08:30:00.000Z").unwrap());
    f.store.init().await.unwrap();
    for (revision, (id, at, text)) in [
        ("missed-once", "2030-01-01T06:00:00.000Z", "Rotate the keys"),
        ("run-once", FIRST, "Ship the release\nThen announce it"),
    ]
    .into_iter()
    .enumerate()
    {
        let mut prompt = stored_prompt(id, json!({"type":"once", "nextRunAt":at}));
        prompt.prompt = text.into();
        f.store.create(prompt, revision as u64).await.unwrap();
    }
    f.scheduler.start(f.clock.now_ms()).await.unwrap();
    assert!(f.store.get("missed-once").is_none());
    let store = f.store.clone();
    f.dispatcher.before.replace(Some(Rc::new(move || {
        assert!(store.get("run-once").is_none())
    })));
    f.time(FIRST);
    (f.cron.at(FIRST).callback)().await;
    let snapshot = f.scheduler.snapshot_after_reconciliation().await.unwrap();
    let summary: Vec<_> = snapshot
        .run_log
        .iter()
        .map(|run| {
            (
                run.scheduled_prompt_id.as_deref(),
                run.prompt_label.as_deref(),
                run.outcome,
            )
        })
        .collect();
    assert_eq!(
        summary,
        [
            (
                Some("missed-once"),
                Some("Rotate the keys"),
                ScheduledPromptRunOutcome::Missed
            ),
            (
                Some("run-once"),
                Some("Ship the release"),
                ScheduledPromptRunOutcome::Sent
            ),
        ]
    );
    assert!(snapshot.prompts.is_empty());
}

#[tokio::test]
async fn keeps_the_label_a_run_was_recorded_with_after_its_prompt_is_edited_and_removed() {
    let f = Fixture::new().await;
    let mut raw = definition(FIRST);
    raw["prompt"] = json!("Continue the work");
    let created = f.scheduler.create(0, &raw).await.unwrap();
    let id = &created.scheduled_prompt.id;
    f.time(FIRST);
    (f.cron.at(FIRST).callback)().await;
    let before = f.scheduler.snapshot_after_reconciliation().await.unwrap();
    assert_eq!(before.run_log.len(), 1);
    let run = &before.run_log[0];
    assert_eq!(run.scheduled_prompt_id.as_deref(), Some(id.as_str()));
    assert_eq!(run.prompt_label.as_deref(), Some("Continue the work"));
    assert_eq!(run.outcome, ScheduledPromptRunOutcome::Sent);
    raw = definition(SECOND);
    raw["prompt"] = json!("Renamed work");
    let edited = f.scheduler.update(id, before.revision, &raw).await.unwrap();
    assert_eq!(edited.prompts[0].prompt, "Renamed work");
    assert_eq!(edited.run_log, before.run_log);
    let removed = f
        .scheduler
        .remove(RemoveScheduledPromptRequest {
            id: id.clone(),
            expected_revision: edited.revision,
        })
        .await
        .unwrap();
    assert!(removed.prompts.is_empty());
    assert_eq!(removed.run_log, before.run_log);
}

#[tokio::test]
async fn captures_literal_selections_for_settings_and_schedule_action_creation_too() {
    let f = Fixture::new().await;
    f.validation.policy.set(AgentExecutionPolicy::Literal);
    let captured = f.validation.selection.borrow().clone();
    let settings = f.scheduler.create(0, &definition(SECOND)).await.unwrap();
    let action = f
        .scheduler
        .schedule_for_chat(&same_chat_request(), None)
        .await
        .unwrap();
    assert_eq!(selection(&settings.scheduled_prompt), Some(&captured));
    assert_eq!(selection(&action.scheduled_prompt), Some(&captured));
    assert_eq!(
        f.store.list(),
        [settings.scheduled_prompt, action.scheduled_prompt]
    );
}

#[tokio::test]
async fn checked_same_chat_schedule_refusal_leaves_no_definition() {
    let f = Fixture::new().await;
    let called = Cell::new(false);
    let request = same_chat_request();
    let result = f
        .scheduler
        .schedule_for_chat_checked(&request, None, || {
            called.set(true);
            Err(garcon_base::errors::abort_error())
        })
        .await;
    assert!(called.get());
    assert!(result.is_err());
    assert!(f.store.list().is_empty());
    assert_eq!(f.store.revision(), 0);

    let created = f.scheduler.schedule_for_chat(&request, None).await.unwrap();
    assert_eq!(f.store.list(), [created.scheduled_prompt]);
}

#[tokio::test]
async fn captures_the_current_literal_selection_when_editing_an_unguarded_schedule() {
    let f = Fixture::new().await;
    let original = f.scheduler.create(0, &definition(FIRST)).await.unwrap();
    assert_eq!(selection(&original.scheduled_prompt), None);
    f.validation.policy.set(AgentExecutionPolicy::Literal);
    f.validation.selection.borrow_mut().model = Some("notes-markdown".into());
    let id = original.scheduled_prompt.id;
    let edited = f
        .scheduler
        .update(&id, 1, &definition(SECOND))
        .await
        .unwrap();
    assert_eq!(
        selection(&edited.prompts[0]),
        Some(&*f.validation.selection.borrow())
    );
    assert_eq!(f.store.get(&id).unwrap(), edited.prompts[0]);
}

#[tokio::test]
async fn retains_task_names_and_title_templates_through_create_edit_and_clearing() {
    let f = Fixture::new().await;
    let mut raw = new_chat_definition(FIRST);
    raw["name"] = json!("  Daily review  ");
    raw["target"]["chatTitleTemplate"] = json!("Review {{current_date}}");
    let created = f.scheduler.create(0, &raw).await.unwrap();
    let id = &created.scheduled_prompt.id;
    let check = |prompt: &ScheduledPrompt, name: Option<&str>, title: Option<&str>| {
        let ScheduledPromptTarget::NewChat(target) = &prompt.target else {
            panic!("new chat")
        };
        assert_eq!(prompt.name.as_deref(), name);
        assert_eq!(target.chat_title_template.as_deref(), title);
    };
    check(
        &created.scheduled_prompt,
        Some("Daily review"),
        Some("Review {{current_date}}"),
    );
    raw["name"] = json!("Edited review");
    let edited = f.scheduler.update(id, 1, &raw).await.unwrap();
    check(
        &edited.prompts[0],
        Some("Edited review"),
        Some("Review {{current_date}}"),
    );
    f.scheduler
        .update(id, 2, &new_chat_definition(FIRST))
        .await
        .unwrap();
    f.store.init().await.unwrap();
    check(&f.store.get(id).unwrap(), None, None);
}

#[tokio::test]
async fn preserves_literal_schedules_from_both_user_and_agent_admission() {
    let f = Fixture::new().await;
    f.validation.policy.set(AgentExecutionPolicy::Literal);
    let source = "/markdown printf \"{{chat_id}}\"  \n";
    let from_user = f
        .scheduler
        .schedule_in(
            &json!({
                "chatId": "123", "duration": "1h", "prompt": source,
            }),
            None,
        )
        .await
        .unwrap();
    let mut request = same_chat_request();
    request.busy_behavior = ScheduledPromptBusyBehavior::Queue;
    request.prompt = "Conversational action".into();
    let from_agent = f.scheduler.schedule_for_chat(&request, None).await.unwrap();
    assert_eq!(from_user.scheduled_prompt.prompt, source);
    assert_eq!(from_agent.scheduled_prompt.prompt, "Conversational action");
    assert_eq!(
        f.store.list(),
        [from_user.scheduled_prompt, from_agent.scheduled_prompt]
    );
}

#[tokio::test]
async fn creates_and_edits_existing_chat_schedules_without_a_cold_executor_inventory() {
    let f = Fixture::new().await;
    f.validation.unknown.set(true);
    f.validation.unready.set(true);
    f.inspector.disconnect.set(true);
    let source = "  /usr/bin/printf \"{{chat_id}}\"  \n";
    let mut raw = definition(FIRST);
    raw["prompt"] = json!(source);
    let created = f.scheduler.create(0, &raw).await.unwrap();
    let id = &created.scheduled_prompt.id;
    let captured = f.validation.selection.borrow().clone();
    assert_eq!(created.scheduled_prompt.prompt, source);
    assert_eq!(selection(&created.scheduled_prompt), Some(&captured));
    let revised = format!("{source}\n");
    raw["prompt"] = json!(revised);
    let edited = f.scheduler.update(id, 1, &raw).await.unwrap();
    assert_eq!(edited.prompts[0].prompt, revised);
    assert_eq!(selection(&edited.prompts[0]), Some(&captured));
    assert_eq!(f.store.get(id).unwrap(), edited.prompts[0]);
    assert_eq!(f.validation.chat_policy_calls.get(), 0);
    raw["prompt"] = json!("x".repeat(SCHEDULED_PROMPT_MAX_LENGTH + 1));
    let error = f.scheduler.create(2, &raw).await.unwrap_err();
    assert_eq!(code(error.as_ref()), "SCHEDULED_PROMPT_VALIDATION_FAILED");
    assert_eq!(f.store.revision(), 2);
}

#[tokio::test]
async fn checks_conversation_expansion_after_trimming_but_preserves_literal_source_for_validation()
{
    let f = Fixture::new().await;
    let suffix = "{{chat_id}} ";
    let prompt = format!(
        "{}{}{suffix}",
        " ".repeat(100),
        "x".repeat(SCHEDULED_PROMPT_MAX_LENGTH - 100 - suffix.len())
    );
    let request = |prompt: &str| json!({"chatId": "123", "duration": "1h", "prompt": prompt});
    let created = f
        .scheduler
        .schedule_in(&request(&prompt), None)
        .await
        .unwrap();
    assert_eq!(created.scheduled_prompt.prompt, prompt.trim());
    f.validation.policy.set(AgentExecutionPolicy::Literal);
    let error = f
        .scheduler
        .schedule_in(&request(&prompt), None)
        .await
        .unwrap_err();
    assert_eq!(code(error.as_ref()), "SCHEDULED_PROMPT_VALIDATION_FAILED");
    assert_eq!(f.store.list(), [created.scheduled_prompt]);
}

#[tokio::test]
async fn validates_preamble_composition_only_when_it_will_be_applied() {
    for policy in [
        AgentExecutionPolicy::Conversation,
        AgentExecutionPolicy::Literal,
    ] {
        let f = Fixture::new().await;
        f.validation.policy.set(policy);
        f.validation.reject_preambles.set(true);
        let mut raw = new_chat_definition(FIRST);
        raw["target"]["preambleChoice"]["orderedPreambleIds"] = json!([
            "00000000-0000-4000-8000-000000000001",
            "00000000-0000-4000-8000-000000000002"
        ]);
        let created = f.scheduler.create(0, &raw).await;
        if policy == AgentExecutionPolicy::Literal {
            assert!(created.is_ok());
            assert_eq!(f.validation.preamble_calls.get(), 0);
            assert_eq!(f.store.list().len(), 1);
        } else {
            let error = created.unwrap_err();
            let error = error.downcast_ref::<ScheduledPromptDomainError>().unwrap();
            assert_eq!(
                error.code.as_str(),
                "PREAMBLE_SELECTION_COMPOSITION_INVALID"
            );
            assert_eq!(error.status, 422);
            assert_eq!(f.validation.preamble_calls.get(), 1);
            assert!(f.store.list().is_empty());
        }
    }
}

#[derive(Default)]
struct HeldRollback {
    writes: Cell<usize>,
    entered: Notify,
    release: Notify,
}

#[async_trait::async_trait(?Send)]
impl ScheduledPromptWriter for HeldRollback {
    async fn write(
        &self,
        path: &std::path::Path,
        file: &ScheduledPromptsFile,
    ) -> Result<(), ScheduledPromptWriteError> {
        let write = self.writes.get() + 1;
        self.writes.set(write);
        if write == 3 {
            self.entered.notify_one();
            self.release.notified().await;
        }
        ScheduledPromptWriter::write(&JsonFileStore::default(), path, file).await
    }
}

#[tokio::test]
async fn restores_a_retained_previous_executor_after_registration_failure() {
    for error_code in [ErrorCode::EXECUTOR_NOT_FOUND, ErrorCode::EXECUTOR_IN_USE] {
        let writable = Rc::new(Cell::new(true));
        let references = Rc::new(ExecutorReferenceWrites::new({
            let writable = writable.clone();
            move |id| {
                assert_eq!(id, REMOTE);
                if writable.get() {
                    return Ok(());
                }
                let status = if error_code == ErrorCode::EXECUTOR_NOT_FOUND {
                    404
                } else {
                    409
                };
                Err(
                    DomainError::new(error_code, "Synthetic unavailable executor", status, false)
                        .into(),
                )
            }
        }));
        let writer = Rc::new(HeldRollback::default());
        let workspace = tempfile::tempdir().unwrap();
        let clock = Rc::new(ManualClock::new(
            date_parse("2030-01-01T08:00:00.000Z").unwrap(),
        ));
        let options = || ScheduledPromptStoreOptions {
            retain_executor_references: Some(references.retention_callback()),
            ..Default::default()
        };
        let store = Rc::new(ScheduledPromptStore::with_writer(
            workspace.path().to_str().unwrap(),
            options(),
            clock.clone(),
            writer.clone(),
        ));
        let f = Fixture::with_store(workspace, store, clock.clone());
        f.scheduler.start(clock.now_ms()).await.unwrap();
        let raw = new_chat_definition(FIRST);
        let created = f.scheduler.create(0, &raw).await.unwrap();
        let id = &created.scheduled_prompt.id;
        let mut change = new_chat_definition(SECOND);
        change["target"]
            .as_object_mut()
            .unwrap()
            .remove("executorId");
        writable.set(false);
        f.cron.fail.set(true);
        let observe = async {
            writer.entered.notified().await;
            let candidate = f.store.get(id).unwrap();
            let ScheduledPromptTarget::NewChat(target) = &candidate.target else {
                panic!("new chat")
            };
            assert!(target.executor_id.as_deref().is_none());
            assert_eq!(
                references.assert_no_writes(REMOTE).unwrap_err().code,
                ErrorCode::EXECUTOR_IN_USE
            );
            writer.release.notify_one();
        };
        let (updated, ()) = tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(
                f.scheduler.update(id, created.snapshot.revision, &change),
                observe
            )
        })
        .await
        .unwrap();
        assert_eq!(
            updated.unwrap_err().to_string(),
            "Synthetic cron registration failure"
        );
        assert_eq!(f.store.get(id).unwrap(), created.scheduled_prompt);
        assert!(!f.cron.at(FIRST).stopped.get());
        let reopened =
            ScheduledPromptStore::new(f.workspace.path().to_str().unwrap(), options(), clock);
        reopened.init().await.unwrap();
        assert_eq!(reopened.get(id).unwrap(), created.scheduled_prompt);
        references.assert_no_writes(REMOTE).unwrap();
    }
}

#[tokio::test]
async fn defaults_on_persists_pauses_across_restart_and_fences_stale_cron_callbacks() {
    let f = Fixture::new().await;
    let created = f.scheduler.create(0, &definition(FIRST)).await.unwrap();
    let id = &created.scheduled_prompt.id;
    assert!(created.scheduled_prompt.enabled);
    let old = f.cron.at(FIRST);
    let paused = f
        .scheduler
        .set_enabled(change_enabled(id, 1, false))
        .await
        .unwrap();
    assert!(!paused.prompts[0].enabled);
    assert!(old.stopped.get());
    f.time(FIRST);
    (old.callback)().await;
    assert_eq!(next_run_at(&f.store.get(id).unwrap().schedule), FIRST);
    assert!(f.store.claim_occurrence(id, FIRST).await.unwrap().is_none());
    assert!(f.dispatcher.calls.borrow().is_empty());
    f.scheduler.stop();
    f.store.init().await.unwrap();
    f.time("2030-01-02T00:00:00.000Z");
    f.scheduler.start(f.clock.now_ms()).await.unwrap();
    let snapshot = f.scheduler.snapshot_after_reconciliation().await.unwrap();
    assert_eq!(snapshot.prompts, paused.prompts);
    assert!(snapshot.run_log.is_empty());
}

#[tokio::test]
async fn resumes_the_original_recurring_cadence_strictly_in_the_future_without_catch_up() {
    let f = Fixture::new().await;
    let mut paused = stored_prompt(
        "repeat",
        json!({"type":"recurring", "nextRunAt":FIRST, "intervalMinutes": 60, "endAt":null}),
    );
    paused.enabled = false;
    f.store.create(paused, 0).await.unwrap();
    f.time("2030-01-01T12:00:30.000Z");
    let resumed = f
        .scheduler
        .set_enabled(change_enabled("repeat", 1, true))
        .await
        .unwrap();
    let next = "2030-01-01T13:00:00.000Z";
    assert!(resumed.prompts[0].enabled);
    assert_eq!(next_run_at(&resumed.prompts[0].schedule), next);
    assert!(!f.cron.at(next).stopped.get());
    assert_eq!(f.cron.jobs.borrow().len(), 2);
    assert!(resumed.run_log.is_empty());
    assert!(f.dispatcher.calls.borrow().is_empty());
}

#[tokio::test]
async fn retains_overdue_paused_one_offs_and_expired_recurrence_until_their_dates_are_edited() {
    let f = Fixture::new().await;
    f.time("2030-01-02T00:00:00.000Z");
    let mut one_off = stored_prompt("once", json!({"type":"once", "nextRunAt":FIRST}));
    one_off.enabled = false;
    let mut recurring = stored_prompt(
        "repeat",
        json!({"type":"recurring", "nextRunAt":FIRST, "intervalMinutes":60, "endAt":SECOND}),
    );
    recurring.enabled = false;
    f.store.create(one_off.clone(), 0).await.unwrap();
    f.store.create(recurring.clone(), 1).await.unwrap();
    let snapshot = f.scheduler.snapshot_after_reconciliation().await.unwrap();
    assert_eq!(snapshot.prompts, [one_off, recurring]);
    for (id, message) in [
        ("once", "Choose a future run time"),
        ("repeat", "Update the end date"),
    ] {
        let error = f
            .scheduler
            .set_enabled(change_enabled(id, 2, true))
            .await
            .unwrap_err();
        assert!(error.to_string().contains(message), "{error}");
    }
    assert_eq!(f.store.list(), snapshot.prompts);
    assert_eq!(f.store.revision(), 2);
    assert!(snapshot.run_log.is_empty());
}

#[tokio::test]
async fn preserves_a_pause_through_editing_and_rejects_stale_revisions() {
    let f = Fixture::new().await;
    let created = f.scheduler.create(0, &definition(FIRST)).await.unwrap();
    let id = &created.scheduled_prompt.id;
    f.scheduler
        .set_enabled(change_enabled(id, 1, false))
        .await
        .unwrap();
    let edited = f
        .scheduler
        .update(id, 2, &definition(SECOND))
        .await
        .unwrap();
    assert!(!edited.prompts[0].enabled);
    assert_eq!(next_run_at(&edited.prompts[0].schedule), SECOND);
    let error = f
        .scheduler
        .set_enabled(change_enabled(id, 2, true))
        .await
        .unwrap_err();
    assert_eq!(code(error.as_ref()), "SCHEDULED_PROMPT_REVISION_CONFLICT");
    assert_eq!(f.store.get(id).unwrap(), edited.prompts[0]);
    assert_eq!(f.store.revision(), 3);
    assert_eq!(
        f.cron.jobs.borrow().len(),
        2,
        "only the hourly job and original occurrence registered"
    );
}
