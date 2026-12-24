use garcon_chats::store::ChatRemovalReason;
use garcon_contract::scheduled_prompts::{
    ExistingChatScheduledPromptTarget, OneOffScheduledPromptSchedule, ScheduledPromptBusyBehavior,
    ScheduledPromptSchedule, ScheduledPromptTarget,
};
use garcon_interface::resources::ExecutorResult;
use garcon_stores::scheduled_prompts::store::ScheduledPromptDomainError;

use super::*;

#[derive(Debug, PartialEq)]
enum Action {
    Start(String),
    Schedule(Value),
    Notice(Value),
    Reply(Value),
}

#[derive(Default)]
struct ActionProbe {
    actions: RefCell<Vec<Action>>,
    outcome: Cell<Option<Result<ScheduledPrompt, AgentScheduleError>>>,
    next_view: Cell<bool>,
    disabled: Cell<bool>,
    notice_fails: Cell<bool>,
    reply_fails: Cell<bool>,
    reply_entered: Cell<Option<oneshot::Sender<()>>>,
    started: Rc<Cell<usize>>,
}

#[async_trait(?Send)]
impl AgentCommandScheduler for ActionProbe {
    async fn schedule_for_chat(
        &self,
        request: ScheduleForChatRequest,
    ) -> Result<ScheduledPrompt, AgentScheduleError> {
        self.actions
            .borrow_mut()
            .push(Action::Schedule(serde_json::to_value(request).unwrap()));
        self.outcome
            .take()
            .unwrap_or_else(|| Ok(scheduled_prompt()))
    }
}

impl AgentCommandNotices for ActionProbe {
    fn probe_existing_pinned<'a>(
        &'a self,
        _: &'a LedgerKey,
    ) -> LocalBoxFuture<'a, Result<Option<LedgerPin>, WritablePinError>> {
        Box::pin(std::future::ready(Ok(None)))
    }

    fn existing_current_view(&self, chat: &str) -> ExecutorResult<Option<TranscriptViewId>> {
        assert_eq!(chat, SOURCE);
        let view = if self.next_view.get() {
            NEXT_VIEW
        } else {
            VIEW
        };
        Ok(Some(transcript_view_id(view).unwrap()))
    }

    fn append_notice(
        &self,
        chat: &str,
        view: &TranscriptViewId,
        notice: AgentCommandNotice,
    ) -> ExecutorResult<()> {
        assert_eq!((chat, view.as_str()), (SOURCE, VIEW));
        self.actions
            .borrow_mut()
            .push(Action::Notice(serde_json::to_value(notice.detail)?));
        if self.notice_fails.get() {
            return Err("Synthetic notice failure".into());
        }
        Ok(())
    }
}

#[async_trait(?Send)]
impl AgentCommandControl for ActionProbe {
    async fn deliver_server_control_input(
        &self,
        chat: &str,
        input: ServerControlInput,
        signal: &CancellationToken,
    ) -> ExecutorResult<ServerControlDisposition> {
        assert_eq!((chat, input.transcript_view_id.as_str()), (SOURCE, VIEW));
        assert!(input.receipt.is_none());
        self.actions
            .borrow_mut()
            .push(Action::Reply(serde_json::to_value(
                parse_garcon_command_result(&input.content).unwrap(),
            )?));
        if let Some(entered) = self.reply_entered.take() {
            entered.send(()).unwrap();
            signal.cancelled().await;
        }
        if self.reply_fails.get() {
            return Err("Synthetic delivery failure".into());
        }
        Ok(ServerControlDisposition::Queued)
    }

    async fn queue_server_control_input(
        &self,
        _: &str,
        _: ServerControlInput,
        _: &CancellationToken,
    ) -> ExecutorResult<ServerControlDisposition> {
        panic!("schedule results use the control delivery path")
    }
}

async fn schedule_once(outcome: Result<ScheduledPrompt, AgentScheduleError>) -> Vec<Action> {
    let probe = Rc::new(ActionProbe {
        outcome: Cell::new(Some(outcome)),
        ..Default::default()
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

fn scheduled_prompt() -> ScheduledPrompt {
    ScheduledPrompt {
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
    }
}

#[tokio::test]
async fn schedules_only_the_source_chat_with_an_exact_action_wrapper_and_no_configuration_fields() {
    LocalSet::new()
        .run_until(async {
            let actions = schedule_once(Ok(scheduled_prompt())).await;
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

struct StartAdmission {
    probe: Rc<ActionProbe>,
    registry: Rc<ChatRegistry>,
}

#[async_trait(?Send)]
impl AgentStartCommands for StartAdmission {
    async fn submit_agent_command_start_locked(
        &self,
        input: AgentStartRequest<'_>,
        _: &CancellationToken,
        _: f64,
    ) -> Result<AcceptedAgentStart, AgentStartFailure> {
        self.registry
            .add_chat(chat_entry(input.chat_id))
            .expect("the allocated child can be retained");
        self.probe
            .actions
            .borrow_mut()
            .push(Action::Start(input.chat_id.to_owned()));
        let started = self.probe.started.clone();
        Ok(AcceptedAgentStart {
            turn_id: input.chat_id.to_owned(),
            start: Box::new(move || started.set(started.get() + 1)),
        })
    }
}

fn chat_entry(chat_id: &str) -> NewChatRegistryEntry {
    let mut entry = NewChatRegistryEntry::new(
        id(chat_id),
        "codex".into(),
        "fixture-model".into(),
        "/fixture".into(),
        ChatPreambleSelection {
            revision: 0,
            ordered_preamble_ids: vec![],
        },
    );
    entry.entry.executor_id = OptionalNullable::some(EXECUTOR.into());
    entry
}

#[derive(Clone, Copy, Debug)]
enum ActionKind {
    Start,
    Schedule,
}

impl ActionKind {
    const BOTH: [Self; 2] = [Self::Start, Self::Schedule];
}

struct ActionFixture {
    _root: tempfile::TempDir,
    registry: Rc<ChatRegistry>,
    probe: Rc<ActionProbe>,
    lock: Rc<KeyedLock>,
    tasks: TaskTracker,
    start: AgentStartController,
    schedule: AgentScheduleController,
}

impl ActionFixture {
    async fn open() -> Self {
        let root = tempfile::tempdir().unwrap();
        let registry = ChatRegistry::open(root.path()).await.unwrap();
        registry.add_chat(chat_entry(SOURCE)).unwrap();
        let probe = Rc::new(ActionProbe::default());
        let lock = Rc::new(KeyedLock::default());
        let tasks = TaskTracker::new();
        let context = AgentCommandContext {
            replies: AgentCommandReplyContext {
                chat_exists: Rc::new({
                    let registry = registry.clone();
                    move |chat_id| registry.has_chat(chat_id)
                }),
                notices: probe.clone(),
                execution: probe.clone(),
                chat_mutation_lock: lock.clone(),
                clock: Rc::new(ManualClock::new(0)),
                tasks: tasks.clone(),
            },
            is_enabled: Rc::new({
                let probe = probe.clone();
                move || !probe.disabled.get()
            }),
        };
        let selection = Rc::new(Fixture::default());
        let start = AgentStartController::new(AgentStartControllerOptions {
            context: context.clone(),
            registry: registry.clone(),
            selection: selection.clone(),
            commands: Rc::new(StartAdmission {
                probe: probe.clone(),
                registry: registry.clone(),
            }),
            execution_defaults: Rc::new(|| RemoteExecutionDefaults {
                global: default_execution_defaults(),
                by_agent: Default::default(),
            }),
            chat_ids: Rc::new(ChatIdAllocator::new(Rc::new(ManualClock::new(
                1_000_000_001_000,
            )))),
            turns: selection,
            new_id: Rc::new(|| "fixture-id".into()),
        });
        let schedule = AgentScheduleController::new(context, probe.clone());
        Self {
            _root: root,
            registry,
            probe,
            lock,
            tasks,
            start,
            schedule,
        }
    }

    fn request(&self, kind: ActionKind, ordinal: u64) {
        let mut source = source();
        source.request_ordinal = ordinal;
        match kind {
            ActionKind::Start => self.start.request(
                source,
                parse_garcon_start_agent(
                    "<garcon-start-agent ref=\"fixture\" async=\"true\">\nSynthetic prompt\n</garcon-start-agent>",
                )
                .unwrap(),
            ),
            ActionKind::Schedule => self
                .schedule
                .request(source, parse_garcon_schedule("<garcon-schedule in=\"5m\" />").unwrap()),
        }
    }

    fn shutdown(&self, kind: ActionKind) {
        match kind {
            ActionKind::Start => self.start.shutdown(),
            ActionKind::Schedule => self.schedule.shutdown(),
        }
    }

    fn discard_source(&self, kind: ActionKind) {
        match kind {
            ActionKind::Start => self.start.discard_source(SOURCE),
            ActionKind::Schedule => self.schedule.discard_source(SOURCE),
        }
    }

    async fn drain(&self) {
        self.tasks.close();
        tokio::time::timeout(Duration::from_secs(5), self.tasks.wait())
            .await
            .expect("all admitted action work settled");
        self.tasks.reopen();
        self.registry.flush().await.unwrap();
    }

    fn assert_admissions(&self, kind: ActionKind, count: usize) {
        let actions = self.probe.actions.borrow();
        let admissions = actions
            .iter()
            .filter(|action| match (kind, action) {
                (ActionKind::Start, Action::Start(child)) => {
                    assert!(self.registry.has_chat(child), "accepted child was removed");
                    true
                }
                (ActionKind::Schedule, Action::Schedule(_)) => true,
                _ => false,
            })
            .count();
        assert_eq!(admissions, count, "{kind:?}: {actions:?}");
        if matches!(kind, ActionKind::Start) {
            assert_eq!(self.probe.started.get(), count);
        }
    }
}

#[tokio::test]
async fn rejects_new_requests_permanently_after_shutdown() {
    LocalSet::new()
        .run_until(async {
            for kind in ActionKind::BOTH {
                let fixture = ActionFixture::open().await;
                for ordinal in [2, 4] {
                    fixture.shutdown(kind);
                    fixture.request(kind, ordinal);
                    fixture.drain().await;
                }
                assert!(fixture.probe.actions.borrow().is_empty(), "{kind:?}");
            }
        })
        .await;
}

#[tokio::test]
async fn disabled_stale_deleted_discarded_and_shutdown_sources_never_mutate() {
    LocalSet::new()
        .run_until(async {
            for kind in ActionKind::BOTH {
                for condition in ["disabled", "stale", "deleted", "discarded", "shutdown"] {
                    let fixture = ActionFixture::open().await;
                    match condition {
                        "disabled" => fixture.probe.disabled.set(true),
                        "stale" => fixture.probe.next_view.set(true),
                        "deleted" => {
                            assert!(
                                fixture
                                    .registry
                                    .remove_chat(SOURCE, ChatRemovalReason::UserDeletion)
                                    .unwrap()
                            );
                        }
                        _ => {}
                    }
                    fixture.request(kind, 2);
                    match condition {
                        "discarded" => fixture.discard_source(kind),
                        "shutdown" => fixture.shutdown(kind),
                        _ => {}
                    }
                    fixture.drain().await;
                    fixture.assert_admissions(kind, 0);
                    let actions = fixture.probe.actions.borrow();
                    if condition == "disabled" {
                        let [Action::Notice(notice), Action::Reply(reply)] = actions.as_slice()
                        else {
                            panic!("{kind:?}: expected only a disabled outcome, got {actions:?}");
                        };
                        assert_eq!(notice, reply);
                        assert_eq!(notice["reason"], "disabled");
                    } else {
                        assert!(actions.is_empty(), "{kind:?} {condition}: {actions:?}");
                    }
                }
            }
        })
        .await;
}

#[tokio::test]
async fn sequential_same_run_commands_remain_separate_occurrences() {
    LocalSet::new()
        .run_until(async {
            for kind in ActionKind::BOTH {
                let fixture = ActionFixture::open().await;
                for ordinal in [2, 4] {
                    fixture.request(kind, ordinal);
                    fixture.drain().await;
                }
                fixture.assert_admissions(kind, 2);
                let actions = fixture.probe.actions.borrow();
                let [
                    _,
                    Action::Notice(first),
                    Action::Reply(first_reply),
                    _,
                    Action::Notice(second),
                    Action::Reply(second_reply),
                ] = actions.as_slice()
                else {
                    panic!("{kind:?}: expected two distinct action outcomes, got {actions:?}");
                };
                assert_eq!((first, second), (first_reply, second_reply));
                assert_eq!(
                    (
                        first["requestOrdinal"].as_u64(),
                        second["requestOrdinal"].as_u64()
                    ),
                    (Some(2), Some(4))
                );
                if matches!(kind, ActionKind::Start) {
                    assert_ne!(first["chatId"], second["chatId"]);
                }
            }
        })
        .await;
}

#[tokio::test]
async fn notice_and_reply_failures_never_repeat_or_compensate_accepted_work() {
    LocalSet::new()
        .run_until(async {
            for kind in ActionKind::BOTH {
                for notice_fails in [true, false] {
                    let fixture = ActionFixture::open().await;
                    fixture.probe.notice_fails.set(notice_fails);
                    fixture.probe.reply_fails.set(!notice_fails);
                    fixture.request(kind, 2);
                    fixture.drain().await;
                    fixture.assert_admissions(kind, 1);
                    let actions = fixture.probe.actions.borrow();
                    assert!(
                        if notice_fails {
                            matches!(actions.as_slice(), [_, Action::Notice(_)])
                        } else {
                            matches!(actions.as_slice(), [_, Action::Notice(_), Action::Reply(_)])
                        },
                        "{kind:?}: {actions:?}"
                    );
                }
            }
        })
        .await;
}

#[tokio::test]
async fn reply_delivery_releases_mutation_ownership_and_is_abortable() {
    LocalSet::new()
        .run_until(async {
            for kind in ActionKind::BOTH {
                let fixture = ActionFixture::open().await;
                let (entered, held_reply) = oneshot::channel();
                fixture.probe.reply_entered.set(Some(entered));
                fixture.request(kind, 2);
                tokio::time::timeout(Duration::from_secs(5), held_reply)
                    .await
                    .expect("reply reached delivery")
                    .unwrap();
                tokio::time::timeout(
                    Duration::from_secs(5),
                    fixture.lock.run_exclusive(
                        &format!("chat:{SOURCE}"),
                        || async {
                            fixture.probe.next_view.set(true);
                            fixture.discard_source(kind);
                        },
                        None,
                    ),
                )
                .await
                .expect("a held reply cannot retain the source mutation lock")
                .unwrap();
                fixture.drain().await;
                fixture.assert_admissions(kind, 1);
                assert!(matches!(
                    fixture.probe.actions.borrow().as_slice(),
                    [_, Action::Notice(_), Action::Reply(_)]
                ));
            }
        })
        .await;
}
