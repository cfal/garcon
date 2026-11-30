use garcon_contract::scheduled_prompts::{
    ExistingChatScheduledPromptTarget, OneOffScheduledPromptSchedule, ScheduledPromptBusyBehavior,
    ScheduledPromptSchedule, ScheduledPromptTarget,
};
use garcon_stores::scheduled_prompts::store::ScheduledPromptDomainError;

use super::*;

#[derive(Debug, PartialEq)]
enum Action {
    Schedule(Value),
    Notice(Value),
    Reply(Value),
}

struct ScheduleProbe {
    actions: RefCell<Vec<Action>>,
    outcome: Cell<Option<Result<ScheduledPrompt, AgentScheduleError>>>,
}

#[async_trait(?Send)]
impl AgentCommandScheduler for ScheduleProbe {
    async fn schedule_for_chat(
        &self,
        request: ScheduleForChatRequest,
    ) -> Result<ScheduledPrompt, AgentScheduleError> {
        self.actions
            .borrow_mut()
            .push(Action::Schedule(serde_json::to_value(request).unwrap()));
        self.outcome
            .take()
            .expect("one request cannot schedule a second time")
    }
}

impl AgentCommandNotices for ScheduleProbe {
    fn existing_current_view(&self, chat: &str) -> LedgerResult<Option<TranscriptViewId>> {
        assert_eq!(chat, SOURCE);
        Ok(Some(transcript_view_id(VIEW).unwrap()))
    }

    fn append_notice(
        &self,
        chat: &str,
        view: &TranscriptViewId,
        notice: AgentCommandNotice,
    ) -> LedgerResult<()> {
        assert_eq!((chat, view.as_str()), (SOURCE, VIEW));
        self.actions
            .borrow_mut()
            .push(Action::Notice(serde_json::to_value(notice.detail)?));
        Ok(())
    }
}

#[async_trait(?Send)]
impl AgentCommandControl for ScheduleProbe {
    async fn deliver_server_control_input(
        &self,
        chat: &str,
        input: ServerControlInput,
        _: &CancellationToken,
    ) -> LedgerResult<ServerControlDisposition> {
        assert_eq!((chat, input.transcript_view_id.as_str()), (SOURCE, VIEW));
        assert!(input.receipt.is_none());
        self.actions
            .borrow_mut()
            .push(Action::Reply(serde_json::to_value(
                parse_garcon_command_result(&input.content).unwrap(),
            )?));
        Ok(ServerControlDisposition::Queued)
    }

    async fn queue_server_control_input(
        &self,
        _: &str,
        _: ServerControlInput,
        _: &CancellationToken,
    ) -> LedgerResult<ServerControlDisposition> {
        panic!("schedule results use the control delivery path")
    }
}

async fn schedule_once(outcome: Result<ScheduledPrompt, AgentScheduleError>) -> Vec<Action> {
    let probe = Rc::new(ScheduleProbe {
        actions: RefCell::default(),
        outcome: Cell::new(Some(outcome)),
    });
    let tasks = TaskTracker::new();
    let controller = AgentScheduleController::new(
        AgentCommandContext {
            replies: AgentCommandReplyContext {
                chat_exists: Rc::new(|chat| chat == SOURCE),
                notices: probe.clone(),
                execution: probe.clone(),
                chat_mutation_lock: Rc::default(),
                clock: Rc::new(ManualClock::new(0)),
                tasks: tasks.clone(),
            },
            is_enabled: Rc::new(|| true),
        },
        probe.clone(),
    );
    controller.request(
        source(),
        parse_garcon_schedule("<garcon-schedule in=\"5m\" />").unwrap(),
    );
    tasks.close();
    tasks.wait().await;
    probe.actions.take()
}

#[tokio::test]
async fn schedules_only_the_source_chat_with_an_exact_action_wrapper_and_no_configuration_fields() {
    LocalSet::new()
        .run_until(async {
            let prompt = ScheduledPrompt {
                id: SCHEDULE.into(),
                enabled: true,
                name: None,
                schedule: ScheduledPromptSchedule::Once(OneOffScheduledPromptSchedule {
                    next_run_at: "1970-01-01T00:05:00.000Z".into(),
                }),
                target: ScheduledPromptTarget::ExistingChat(ExistingChatScheduledPromptTarget {
                    chat_id: SOURCE.into(),
                    busy_behavior: ScheduledPromptBusyBehavior::Queue,
                    expected_selection: None,
                }),
                prompt: "<garcon-schedule-action />".into(),
                created_at: AT.into(),
                updated_at: AT.into(),
                from_definition: false,
            };
            let actions = schedule_once(Ok(prompt)).await;
            let [
                Action::Schedule(request),
                Action::Notice(notice),
                Action::Reply(reply),
            ] = actions.as_slice()
            else {
                panic!("schedule must persist once, then record and deliver: {actions:?}");
            };
            assert_eq!(
                request,
                &json!({
                    "chatId": SOURCE, "firstRun": { "type": "after", "minutes": 5 },
                    "intervalMinutes": null, "endAtUtc": null, "busyBehavior": "queue",
                    "prompt": "<garcon-schedule-action />",
                })
            );
            assert_eq!(notice, reply);
            assert_eq!(notice["status"], "created");
            assert_eq!(notice["scheduleId"], SCHEDULE);
            assert_eq!(notice["intervalMinutes"], Value::Null);
            assert_eq!(notice["requestViewId"], VIEW);
            assert_eq!(notice["requestOrdinal"], source().request_ordinal);
        })
        .await;
}

#[tokio::test]
async fn reports_schedule_failure_without_retry() {
    LocalSet::new()
        .run_until(async {
            let failures = [
                (
                    AgentScheduleError::Failed(
                        ScheduledPromptDomainError::new(
                            "SCHEDULED_PROMPT_LIMIT_REACHED",
                            "Synthetic limit",
                            409,
                        )
                        .into(),
                    ),
                    "failed",
                    Some("limit-reached"),
                ),
                (
                    AgentScheduleError::Failed(
                        ScheduledPromptDomainError::new(
                            "SCHEDULED_PROMPT_VALIDATION_FAILED",
                            "Synthetic validation failure",
                            400,
                        )
                        .into(),
                    ),
                    "failed",
                    Some("invalid-schedule"),
                ),
                (
                    AgentScheduleError::OutcomeUnknown {
                        schedule_id: SCHEDULE.into(),
                        cause: "Synthetic post-write failure".into(),
                    },
                    "outcome-unknown",
                    None,
                ),
            ];
            for (failure, status, reason) in failures {
                let actions = schedule_once(Err(failure)).await;
                let [
                    Action::Schedule(_),
                    Action::Notice(notice),
                    Action::Reply(reply),
                ] = actions.as_slice()
                else {
                    panic!(
                        "schedule failure writes exactly one outcome and one reply: {actions:?}"
                    );
                };
                assert_eq!(notice, reply);
                assert_eq!(notice["status"], status);
                assert_eq!(notice["reason"].as_str(), reason);
                assert_eq!(
                    notice["scheduleId"].as_str(),
                    (status == "outcome-unknown").then_some(SCHEDULE)
                );
            }
        })
        .await;
}
