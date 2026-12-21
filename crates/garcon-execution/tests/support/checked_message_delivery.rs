use std::collections::BTreeMap;

use async_trait::async_trait;
use futures::future::LocalBoxFuture;
use garcon_chats::{
    agent_command_replies::{
        AgentCommandNotice, AgentCommandNotices, ServerControlDisposition, ServerControlInput,
    },
    inter_agent_message_controller::{
        CheckedMessage, CheckedMessageGuards, CheckedMessageOrigin, InterAgentControlOffer,
        InterAgentMessageAdoption, InterAgentMessageController, InterAgentMessageControllerOptions,
        InterAgentMessageExecution, WorkflowMessageCheck,
    },
};
use garcon_contract::{
    chat_id::ChatId,
    script_result::{ScriptMessageEffect, ScriptMessageEffectStatus},
    transcript_notice_details::{InterAgentMessageFailureReason, InterAgentMessageResult},
    workflow_workspace::{WorkflowWorkspaceCall, WorkflowWorkspaceResult},
};
use garcon_execution::{
    agent_command_ports::AgentCommandQueue, types::ChatExecutionCommands,
    workflow_control::WorkflowControlCheck,
};
use garcon_interface::domain_error::as_domain_error;
use garcon_interface::resources::ExecutorResult;
use garcon_ledger::{
    contracts::{TranscriptViewId, transcript_view_id},
    store::{
        InitializeViewInput, LedgerKey, LedgerKeyError, LedgerPin, TranscriptLedgerStore,
        WritablePinError,
    },
};
use tokio::sync::Notify;

use super::{
    CHAT, CancellationToken, Cell, Duration, ErrorCode, KeyedLock, LocalSet, Rc, TIME, VIEW,
    fixture, identity, json, run,
};

fn input() -> ServerControlInput {
    ServerControlInput {
        content: "Synthetic check".into(),
        transcript_view_id: transcript_view_id(VIEW).unwrap(),
        created_at: TIME.into(),
        receipt: None,
    }
}

pub(crate) async fn queued_workflow_launch_check(
    chat: &ChatId,
    view: TranscriptViewId,
    check: WorkflowMessageCheck,
) -> WorkflowControlCheck {
    let (execution, _) = fixture("checked-not-steerable");
    let active = execution
        .reserve_direct_turn(chat, &identity("first"))
        .unwrap();
    let admitted = AgentCommandQueue(execution.clone())
        .offer_checked_message(
            chat,
            ServerControlInput {
                transcript_view_id: view,
                ..input()
            },
            &CancellationToken::new(),
            1000.0,
            CheckedMessageGuards {
                admission: Rc::new(|| true),
                workflow: Some(check),
            },
        )
        .await
        .unwrap();
    assert_eq!(admitted, ServerControlDisposition::Queued);
    let mut control = execution.read_chat_execution_control(chat).await.unwrap();
    let guard = control.control_entries.remove(0).workflow_guard.unwrap();
    execution.begin_shutdown();
    execution.release_direct_turn(&active).await.unwrap();
    guard
}

#[tokio::test]
async fn checked_send_queues_immediately_on_a_long_turn_or_manual_pause() {
    LocalSet::new().run_until(async {
        for (scenario, steer_calls, paused) in [
            ("checked-not-steerable", 0, false),
            ("checked-not-sent", 1, false),
            ("hidden-paused", 0, true),
        ] {
            let (execution, ports) = fixture(scenario);
            let active = execution.reserve_direct_turn(&super::coordinator_chat_id(), &identity("first")).unwrap();
            let adapter = AgentCommandQueue(execution.clone());
            let sending = async {
                ports.launched.notified().await;
                let signal = CancellationToken::new();
                if scenario == "checked-not-steerable" {
                    assert!(matches!(
                        adapter.offer_server_control_input(CHAT, input(), &signal, 1000.0)
                            .await.unwrap(),
                        InterAgentControlOffer::AfterTurn(_)
                    ));
                }
                let disposition = tokio::time::timeout(Duration::from_secs(1),
                    adapter.offer_checked_message(CHAT, input(), &signal, 1000.0,
                        CheckedMessageGuards { admission: Rc::new(|| true), workflow: None }))
                    .await.unwrap().unwrap();
                assert_eq!(disposition, ServerControlDisposition::Queued);
                assert!(execution.owns_execution(CHAT));
                let control = execution.read_chat_execution_control(CHAT).await.unwrap();
                assert_eq!(control.pause.is_some(), paused);
                assert!(matches!(&control.control_entries[..], [entry] if entry.input.content == "Synthetic check"));
                assert_eq!(ports.steer_deadlines.borrow().len(), steer_calls);
                execution.begin_shutdown();
                ports.released.notify_one();
            };
            tokio::time::timeout(Duration::from_secs(5), async {
                let (turn, ()) = tokio::join!(run(&execution, active), sending);
                turn.unwrap();
                execution.wait_for_dispatches().await.unwrap();
            }).await.unwrap();
        }
    }).await;
}

#[tokio::test]
async fn paused_workflow_send_waits_out_run_fence_and_only_delivers_if_still_current() {
    LocalSet::new().run_until(async {
        for (revoked, target_changed) in [(false, false), (true, false), (false, true)] {
            let (execution, ports) = fixture("checked-not-steerable");
            let chat = ChatId::parse_str("1700000000000001").unwrap();
            let active = execution.reserve_direct_turn(&chat, &identity("first")).unwrap();
            let transient = Rc::new(Cell::new(false));
            let target_current = Rc::new(Cell::new(true));
            let cancelled = CancellationToken::new();
            let entered = Rc::new(Notify::new());
            let released = Rc::new(Notify::new());
            let guard = WorkflowMessageCheck::new(
                chat.clone(),
                transcript_view_id(VIEW).unwrap(),
                {
                    let cancelled = cancelled.clone();
                    let target_current = target_current.clone();
                    move || !cancelled.is_cancelled() && target_current.get()
                },
            ).with_fence_wait(Rc::new({
                let transient = transient.clone();
                let entered = entered.clone();
                let released = released.clone();
                let cancelled = cancelled.clone();
                move || -> Option<LocalBoxFuture<'static, ()>> {
                    if !transient.get() {
                        return None;
                    }
                    let entered = entered.clone();
                    let released = released.clone();
                    let cancelled = cancelled.clone();
                    Some(Box::pin(async move {
                        entered.notify_one();
                        tokio::select! {
                            () = released.notified() => {},
                            () = cancelled.cancelled() => {},
                        }
                    }))
                }
            }));
            let adapter = AgentCommandQueue(execution.clone());
            let signal = CancellationToken::new();
            let offer = || adapter.offer_checked_message(&chat, input(), &signal, 1000.0, CheckedMessageGuards {
                admission: Rc::new({
                    let transient = transient.clone();
                    move || !transient.get()
                }),
                workflow: Some(guard.clone()),
            });
            assert_eq!(offer().await.unwrap(), ServerControlDisposition::Queued);
            let pause = execution.pause_chat_queue(&chat).await.unwrap().pause.unwrap();
            execution.release_direct_turn(&active).await.unwrap();
            transient.set(true);
            execution.resume_chat_queue(&chat, &pause.id).await.unwrap();
            let mut drain = Box::pin(execution.trigger_drain(&chat));
            tokio::time::timeout(Duration::from_secs(3), async {
                tokio::select! {
                    result = &mut drain => panic!("The drain settled before fence resolution: {result:?}"),
                    () = entered.notified() => {},
                }
                let pending = execution.read_chat_execution_control(&chat).await.unwrap();
                assert_eq!(pending.control_entries.len(), 1);
                assert!(ports.effects.borrow().is_empty());
                ports.selection_lock.run_exclusive(&format!("chat:{chat}"), || async {}, None).await.unwrap();
                assert!(offer().await.is_err());
                if revoked {
                    cancelled.cancel();
                } else {
                    target_current.set(!target_changed);
                    transient.set(false);
                    released.notify_one();
                }
                ports.released.notify_one();
                drain.await.unwrap();
            }).await.unwrap();
            assert!(execution.read_chat_execution_control(&chat).await.unwrap().control_entries.is_empty());
            let effects = ports.effects.borrow();
            if revoked || target_changed {
                assert!(effects.is_empty(), "{effects:?}");
            } else {
                assert!(matches!(&effects[..], [receipt, delivery] if receipt[0] == "receipt" && delivery[0] == "run"));
            }
        }
    }).await;
}

#[tokio::test]
async fn guarded_queue_survives_admission_end_but_not_workflow_stop_or_target_change() {
    LocalSet::new()
        .run_until(async {
            for (stop, target_changed) in [(false, false), (true, false), (false, true)] {
                let (execution, ports) = fixture("checked-not-steerable");
                let chat = ChatId::parse_str("1700000000000001").unwrap();
                let active = execution.reserve_direct_turn(&chat, &identity("first")).unwrap();
                let invocation = CancellationToken::new();
                let stopped = CancellationToken::new();
                let target_current = Rc::new(Cell::new(true));
                let message = input();
                let guard = WorkflowMessageCheck::new(
                    chat.clone(),
                    message.transcript_view_id.clone(),
                    {
                        let stopped = stopped.clone();
                        let target_current = target_current.clone();
                        move || !stopped.is_cancelled() && target_current.get()
                    },
                );
                let disposition = AgentCommandQueue(execution.clone())
                    .offer_checked_message(
                        &chat,
                        message,
                        &invocation,
                        1000.0,
                        CheckedMessageGuards {
                            admission: Rc::new({
                                let invocation = invocation.clone();
                                move || !invocation.is_cancelled()
                            }),
                            workflow: Some(guard),
                        },
                    )
                    .await
                    .unwrap();
                assert_eq!(disposition, ServerControlDisposition::Queued);
                let pending = execution.read_chat_execution_control(&chat).await.unwrap();
                assert!(matches!(&pending.control_entries[..], [entry]
                    if entry.workflow_guard.is_some() && entry.script_guard.is_none()));
                invocation.cancel();
                if stop {
                    stopped.cancel();
                }
                if target_changed {
                    target_current.set(false);
                }
                ports.released.notify_one();
                tokio::time::timeout(Duration::from_secs(3), execution.release_direct_turn(&active))
                    .await.unwrap().unwrap();
                let pending = execution.read_chat_execution_control(&chat).await.unwrap();
                assert!(pending.control_entries.is_empty());
                let effects = ports.effects.borrow();
                if stop || target_changed {
                    assert!(effects.is_empty(), "{effects:?}");
                } else {
                    assert!(matches!(&effects[..], [receipt, run]
                        if receipt[0] == "receipt" && run[0] == "run" && run[1] == "Synthetic check"));
                }
            }
        })
        .await;
}

#[tokio::test]
async fn legacy_offer_exposes_unknown_steer_as_domain_error_without_queueing() {
    LocalSet::new()
        .run_until(async {
            let (execution, ports) = fixture("checked-unknown");
            let active = execution
                .reserve_direct_turn(&super::coordinator_chat_id(), &identity("first"))
                .unwrap();
            let adapter = AgentCommandQueue(execution.clone());
            let error = adapter
                .offer_server_control_input(CHAT, input(), &CancellationToken::new(), 1000.0)
                .await
                .err()
                .unwrap();
            assert_eq!(
                as_domain_error(error.as_ref()).unwrap().code,
                ErrorCode::STEER_OUTCOME_UNKNOWN
            );
            assert_eq!(*ports.effects.borrow(), [json!(["steer"])]);
            assert!(
                execution
                    .read_chat_execution_control(CHAT)
                    .await
                    .unwrap()
                    .control_entries
                    .is_empty()
            );
            execution.release_direct_turn(&active).await.unwrap();
        })
        .await;
}

struct LedgerViews {
    store: Rc<TranscriptLedgerStore>,
    adoptions: Cell<usize>,
    notices: Cell<usize>,
}

impl AgentCommandNotices for LedgerViews {
    fn capture_chat_key(&self, chat: &str) -> Result<Option<LedgerKey>, LedgerKeyError> {
        self.store.capture_chat_key(chat).map(Some)
    }

    fn probe_existing_pinned<'a>(
        &'a self,
        key: &'a LedgerKey,
    ) -> LocalBoxFuture<'a, Result<Option<LedgerPin>, WritablePinError>> {
        Box::pin(async move { Ok(self.store.probe_existing_pinned(key).await?) })
    }

    fn existing_current_view(&self, chat: &str) -> ExecutorResult<Option<TranscriptViewId>> {
        Ok(self
            .store
            .existing_current_view(chat)?
            .map(|view| view.view_id))
    }

    fn append_notice(
        &self,
        _: &str,
        _: &TranscriptViewId,
        _: AgentCommandNotice,
    ) -> ExecutorResult<()> {
        self.notices.set(self.notices.get() + 1);
        Ok(())
    }
}

#[async_trait(?Send)]
impl InterAgentMessageAdoption for LedgerViews {
    async fn ensure(
        &self,
        chat: &str,
        _: Option<&LedgerKey>,
        _: &CancellationToken,
    ) -> ExecutorResult<TranscriptViewId> {
        self.adoptions.set(self.adoptions.get() + 1);
        self.existing_current_view(chat)?
            .ok_or_else(|| "Synthetic view missing".into())
    }
}

#[tokio::test]
async fn checked_fanout_preserves_unknown_steer_and_does_not_attempt_remaining_targets() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let recipients =
                ["1700000000000001", "1700000000000002"].map(|id| ChatId::parse_str(id).unwrap());
            let store = Rc::new(
                TranscriptLedgerStore::new_managed(
                    root.path().to_str().unwrap(),
                    Default::default(),
                )
                .unwrap(),
            );
            for id in &recipients {
                store
                    .seed_view_for_test(
                        id,
                        InitializeViewInput {
                            view_id: Some(transcript_view_id(VIEW).unwrap()),
                            content_start_ordinal: 1,
                            rows: &[],
                        },
                    )
                    .await
                    .unwrap();
            }
            let views = Rc::new(LedgerViews {
                store,
                adoptions: Cell::default(),
                notices: Cell::default(),
            });
            let (execution, ports) = fixture("checked-unknown");
            let active = execution
                .reserve_direct_turn(&recipients[0], &identity("first"))
                .unwrap();
            let messages = InterAgentMessageController::new(InterAgentMessageControllerOptions {
                chat_exists: Rc::new(|_| true),
                adoption: views.clone(),
                execution: Rc::new(AgentCommandQueue(execution.clone())),
                notices: views.clone(),
                chat_mutation_lock: Rc::new(KeyedLock::new()),
                is_enabled: Rc::new(|| true),
                on_disposition: None,
                on_error: None,
                tasks: Default::default(),
            });
            let guards: BTreeMap<_, _> = recipients
                .iter()
                .map(|chat| {
                    (
                        chat.clone(),
                        WorkflowMessageCheck::new(
                            chat.clone(),
                            transcript_view_id(VIEW).unwrap(),
                            || true,
                        ),
                    )
                })
                .collect();
            let results = messages
                .send_checked(
                    CheckedMessage {
                        origin: CheckedMessageOrigin::Workflow {
                            run_id: "run-00000000000000000000000000000001",
                            guards: &guards,
                        },
                        recipients: &recipients,
                        body: "Synthetic fanout",
                        at: TIME,
                    },
                    &CancellationToken::new(),
                    Rc::new(|| true),
                )
                .await
                .unwrap();
            assert_eq!(
                results,
                [
                    InterAgentMessageResult::Failed {
                        chat_id: recipients[0].clone(),
                        reason: InterAgentMessageFailureReason::DeliveryUnknown
                    },
                    InterAgentMessageResult::Failed {
                        chat_id: recipients[1].clone(),
                        reason: InterAgentMessageFailureReason::NotAttempted
                    },
                ]
            );
            let effects: Vec<ScriptMessageEffect> = results.into_iter().map(Into::into).collect();
            assert_eq!(effects[0].status, ScriptMessageEffectStatus::Unknown);
            assert_eq!(effects[0].reason.as_deref(), Some("delivery-unknown"));
            assert_eq!(effects[1].status, ScriptMessageEffectStatus::Rejected);
            assert_eq!(effects[1].reason.as_deref(), Some("not-attempted"));
            let result = WorkflowWorkspaceResult::SendMessage {
                recipients: effects,
            };
            assert!(result.has_uncertain_effect());
            assert!(
                WorkflowWorkspaceCall::SendMessage {
                    recipients: recipients.to_vec(),
                    body: "Synthetic fanout".into(),
                }
                .accepts(&result)
            );
            assert_eq!(views.adoptions.get(), 0);
            assert_eq!(views.notices.get(), 0);
            assert_eq!(*ports.effects.borrow(), [json!(["steer"])]);
            for id in &recipients {
                assert!(
                    execution
                        .read_chat_execution_control(id)
                        .await
                        .unwrap()
                        .control_entries
                        .is_empty()
                );
            }
            execution.release_direct_turn(&active).await.unwrap();
            views.store.close_for_test().await.unwrap();
        })
        .await;
}
