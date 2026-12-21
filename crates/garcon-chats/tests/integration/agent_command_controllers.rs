use std::{
    cell::{Cell, OnceCell, RefCell},
    rc::{Rc, Weak},
    time::Duration,
};

use async_trait::async_trait;
use futures::future::LocalBoxFuture;
use garcon_base::performance_clock::performance_now_ms;
use garcon_base::{interactive_deadline::INTERACTIVE_EXECUTOR_WAIT_MS, keyed_lock::KeyedLock};
use garcon_chats::{
    agent_child_turn_replies::{ChildTurnReceipt, ChildTurnTerminals},
    agent_command_composition::{
        AgentCommandComposition, AgentCommandCompositionOptions, AgentCommandLedgerNotices,
        AgentTicketCommands,
    },
    agent_command_replies::{
        AgentCommandContext, AgentCommandControl, AgentCommandNotice, AgentCommandNotices,
        AgentCommandReplyContext, AgentCommandSource, ServerControlDisposition, ServerControlInput,
    },
    agent_resume_controller::{
        AgentResumeCommands, AgentResumeController, AgentResumeFailure, AgentResumeFailureKind,
        AgentResumeRequest,
    },
    agent_schedule_controller::{
        AgentCommandScheduler, AgentScheduleController, AgentScheduleError,
    },
    agent_start_controller::{
        AcceptedAgentStart, AgentStartCommands, AgentStartController, AgentStartControllerOptions,
        AgentStartFailure, AgentStartRequest, AgentStartSelection,
    },
    agent_stop_controller::{AgentStopCommands, AgentStopController, AgentStopRequest},
    chat_id_allocator::ChatIdAllocator,
    chat_id_discovery_controller::{
        ChatIdDiscoveryController, ChatIdDiscoveryControllerOptions, ChatIdDiscoveryExecution,
        ChatIdDiscoveryRequest,
    },
    inter_agent_message_controller::{
        InterAgentControlOffer, InterAgentMessageAdoption, InterAgentMessageController,
        InterAgentMessageControllerOptions, InterAgentMessageExecution, InterAgentMessageRequest,
    },
    registry_contracts::ChatRegistryEntry,
    store::{ChatRegistry, NewChatRegistryEntry},
};
use garcon_contract::{
    agent_settings::create_empty_agent_settings,
    agents::AgentCatalog,
    chat_id::{ChatId, parse_chat_id},
    chat_parentage::{ChatLineage, ChatLineageKind},
    chat_types::{AssistantMessage, ChatMessage},
    error_codes::ErrorCode,
    garcon_agent_result::AgentPreambleRejectionReason,
    garcon_command_results::parse_garcon_command_result,
    garcon_commands::GarconEdgeCommand,
    garcon_resume_agent::parse_garcon_resume_agent,
    garcon_schedule::parse_garcon_schedule,
    garcon_start_agent::{GarconStartAgentCommand, parse_garcon_start_agent},
    garcon_stop_agent::parse_garcon_stop_agent,
    garcon_ticket_command::GarconTicketCommand,
    model_catalog::ModelCatalogResponse,
    preambles::ChatPreambleSelection,
    scheduled_prompts::{ScheduleForChatRequest, ScheduledPrompt},
    settings::{
        DEFAULT_REMOTE_FEATURE_SETTINGS, RemoteExecutionDefaults, default_execution_defaults,
    },
    start_selection::{ResolvedModelSelection, ResolvedStartSelection, StartSelectionError},
};
use garcon_interface::resources::ExecutorResult;
use garcon_interface::{
    domain_error::DomainError,
    producer::{AgentProducedRow, AgentProducerEvent},
};
use garcon_js::{ManualClock, OptionalNullable};
use garcon_ledger::{
    contracts::{LedgerRowData, TranscriptViewId, transcript_view_id},
    garcon_command_publication::{AgentCommandSource as CommittedSource, GarconCommandDispatch},
    service::{
        TranscriptCommitEvent, TranscriptCommitWork, TranscriptLedgerService,
        TranscriptLedgerServiceOptions,
    },
    store::{
        InitializeViewInput, LedgerKey, LedgerPin, TranscriptLedgerStore,
        TranscriptLedgerStoreOptions, WritablePinError,
    },
};
use serde_json::{Value, json};
use tokio::{
    sync::{mpsc, oneshot},
    task::LocalSet,
};
use tokio_util::{sync::CancellationToken, task::TaskTracker};

mod action_cases;

const SOURCE: &str = "1000000000000001";
const TARGET: &str = "1000000000000002";
const OTHER: &str = "1000000000000003";
const VIEW: &str = "11111111-1111-4111-8111-111111111111";
const NEXT_VIEW: &str = "22222222-2222-4222-8222-222222222222";
const SCHEDULE: &str = "33333333-3333-4333-8333-333333333333";
const AT: &str = "1970-01-01T00:00:00.000Z";
const EXECUTOR: &str = "44444444-4444-4444-8444-444444444444";

fn id(id: &str) -> ChatId {
    parse_chat_id(&json!(id)).unwrap()
}

fn source() -> AgentCommandSource {
    AgentCommandSource {
        chat_id: SOURCE.into(),
        view_id: transcript_view_id(VIEW).unwrap(),
        request_ordinal: 2,
        run_id: Some("fixture-run".into()),
        at: AT.into(),
    }
}

async fn until(mut condition: impl FnMut() -> bool) {
    tokio::time::timeout(Duration::from_secs(5), async {
        while !condition() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("operation settled");
}

#[derive(Default)]
struct Fixture {
    lock: Rc<KeyedLock>,
    events: RefCell<Vec<Value>>,
    control: RefCell<Vec<ServerControlInput>>,
    requests: RefCell<Vec<ScheduleForChatRequest>>,
    cancel: RefCell<Option<CancellationToken>>,
    active_turn: RefCell<Option<oneshot::Receiver<()>>>,
    other_active_turn: RefCell<Option<oneshot::Receiver<()>>>,
    next_view: Cell<bool>,
    target_removed: Cell<bool>,
    other_available: Cell<bool>,
    target_adoption_failure: Cell<bool>,
    messages_disabled: Cell<bool>,
    message_queued: Cell<bool>,
    target_receipt_failure: Cell<bool>,
    message_adoptions: Cell<usize>,
    message_offers: RefCell<Option<mpsc::UnboundedSender<String>>>,
    message_deadline: Cell<Option<f64>>,
    held_offer: Cell<Option<oneshot::Receiver<()>>>,
    on_message_offer: Cell<Option<Box<dyn FnOnce()>>>,
    message_queued_targets: RefCell<Vec<String>>,
    message_errors: RefCell<Vec<Value>>,
    message_tasks: TaskTracker,
    discovery_deliveries: Cell<usize>,
    failure: Cell<Option<ErrorCode>>,
    stop_remove: Cell<bool>,
    start: Rc<Cell<bool>>,
}

impl Fixture {
    fn context(self: &Rc<Self>) -> AgentCommandContext {
        AgentCommandContext {
            replies: AgentCommandReplyContext {
                chat_exists: Rc::new(|id| id == SOURCE),
                notices: self.clone(),
                execution: self.clone(),
                chat_mutation_lock: self.lock.clone(),
                clock: Rc::new(ManualClock::new(0)),
                tasks: Default::default(),
            },
            is_enabled: Rc::new(|| true),
        }
    }

    fn messages(self: &Rc<Self>) -> Rc<InterAgentMessageController> {
        self.messages_with_notices(self.clone())
    }

    fn messages_with_notices(
        self: &Rc<Self>,
        notices: Rc<dyn AgentCommandNotices>,
    ) -> Rc<InterAgentMessageController> {
        let fixture = self.clone();
        let features = self.clone();
        let diagnostics = self.clone();
        InterAgentMessageController::new(InterAgentMessageControllerOptions {
            chat_exists: Rc::new(move |id| {
                (id == TARGET && !fixture.target_removed.get())
                    || (id == OTHER && fixture.other_available.get())
            }),
            adoption: self.clone(),
            execution: self.clone(),
            notices,
            chat_mutation_lock: self.lock.clone(),
            is_enabled: Rc::new(move || !features.messages_disabled.get()),
            on_disposition: None,
            on_error: Some(Rc::new(move |error, context| {
                diagnostics.message_errors.borrow_mut().push(json!({
                    "error": error.to_string(), "sourceChatId": context.source_chat_id,
                    "targetChatId": context.target_chat_id, "phase": context.phase,
                }));
            })),
            tasks: self.message_tasks.clone(),
        })
    }

    async fn settle_messages(&self) {
        self.message_tasks.close();
        self.message_tasks.wait().await;
    }
}

impl AgentCommandNotices for Fixture {
    fn probe_existing_pinned<'a>(
        &'a self,
        _: &'a LedgerKey,
    ) -> LocalBoxFuture<'a, Result<Option<LedgerPin>, WritablePinError>> {
        Box::pin(std::future::ready(Ok(None)))
    }

    fn existing_current_view(&self, _: &str) -> ExecutorResult<Option<TranscriptViewId>> {
        Ok(Some(transcript_view_id(if self.next_view.get() {
            NEXT_VIEW
        } else {
            VIEW
        })?))
    }
    fn append_notice(
        &self,
        chat: &str,
        view: &TranscriptViewId,
        notice: AgentCommandNotice,
    ) -> ExecutorResult<()> {
        if chat == TARGET && self.target_receipt_failure.get() {
            return Err("Synthetic target receipt failure".into());
        }
        self.events.borrow_mut().push(json!({"chatId":chat,"viewId":view,"title":notice.title,"content":notice.content,"detail":notice.detail,"at":notice.at}));
        Ok(())
    }
}

#[async_trait(?Send)]
impl AgentCommandControl for Fixture {
    async fn deliver_server_control_input(
        &self,
        _: &str,
        input: ServerControlInput,
        _: &CancellationToken,
    ) -> ExecutorResult<ServerControlDisposition> {
        self.control.borrow_mut().push(input);
        Ok(ServerControlDisposition::Delivered)
    }
    async fn queue_server_control_input(
        &self,
        _: &str,
        _: ServerControlInput,
        _: &CancellationToken,
    ) -> ExecutorResult<ServerControlDisposition> {
        panic!("unexpected queue")
    }
}

#[async_trait(?Send)]
impl InterAgentMessageAdoption for Fixture {
    async fn ensure(
        &self,
        chat: &str,
        _: Option<&garcon_ledger::store::LedgerKey>,
        _: &CancellationToken,
    ) -> ExecutorResult<TranscriptViewId> {
        self.message_adoptions.update(|count| count + 1);
        if chat == TARGET && self.target_adoption_failure.get() {
            return Err("Synthetic target adoption failure".into());
        }
        Ok(transcript_view_id(if self.next_view.get() {
            NEXT_VIEW
        } else {
            VIEW
        })?)
    }
}

#[async_trait(?Send)]
impl InterAgentMessageExecution for Fixture {
    async fn offer_server_control_input(
        &self,
        chat: &str,
        input: ServerControlInput,
        signal: &CancellationToken,
        deadline: f64,
    ) -> ExecutorResult<InterAgentControlOffer> {
        assert!(deadline.is_finite());
        self.message_deadline.set(Some(deadline));
        self.control.borrow_mut().push(input);
        self.cancel.replace(Some(signal.clone()));
        if let Some(offers) = self.message_offers.borrow().as_ref() {
            offers.send(chat.into()).unwrap();
        }
        if let Some(release) = self.held_offer.take() {
            release.await?;
        }
        if let Some(on_offer) = self.on_message_offer.take() {
            on_offer();
        }
        if let Some(code) = self.failure.get() {
            return Err(DomainError::new(code, "fixture error", 409, false).into());
        }
        let active = if chat == OTHER {
            &self.other_active_turn
        } else {
            &self.active_turn
        };
        if let Some(settled) = active.take() {
            return Ok(InterAgentControlOffer::AfterTurn(Box::pin(async move {
                Ok(settled.await?)
            })));
        }
        Ok(if self.message_queued.get() {
            InterAgentControlOffer::Queued
        } else {
            InterAgentControlOffer::Delivered
        })
    }
    async fn queue_server_control_input(
        &self,
        chat: &str,
        input: ServerControlInput,
        _: &CancellationToken,
    ) -> ExecutorResult<()> {
        self.message_queued_targets.borrow_mut().push(chat.into());
        self.control.borrow_mut().push(input);
        Ok(())
    }
}

fn request(recipients: &[&str], hide_sender: bool) -> InterAgentMessageRequest {
    InterAgentMessageRequest {
        source_chat_id: SOURCE.into(),
        source_view_id: transcript_view_id(VIEW).unwrap(),
        request_at: AT.into(),
        recipients: recipients.iter().map(|chat| id(chat)).collect(),
        hide_sender,
        body: "fixture <&>".into(),
    }
}

async fn next_message_offer(offers: &mut mpsc::UnboundedReceiver<String>) -> String {
    tokio::time::timeout(Duration::from_secs(5), offers.recv())
        .await
        .expect("target reached its provider offer")
        .expect("offer observer remains registered")
}

#[derive(Default)]
struct MessageCommits {
    ordinals: Vec<u64>,
    outcomes: Vec<Value>,
}

async fn ready_message_commits(
    target: &str,
    adoption_fails: bool,
    discard: bool,
) -> MessageCommits {
    let root = tempfile::tempdir().unwrap();
    let store = Rc::new(
        TranscriptLedgerStore::new_managed(
            root.path().to_str().unwrap(),
            TranscriptLedgerStoreOptions::default(),
        )
        .unwrap(),
    );
    let mut pins = Vec::new();
    for chat in [SOURCE, TARGET] {
        pins.push(store.pin_chat_for_test(chat).await.unwrap());
        store
            .initialize_current_view(
                chat,
                InitializeViewInput {
                    view_id: Some(transcript_view_id(VIEW).unwrap()),
                    content_start_ordinal: 1,
                    rows: &[],
                },
            )
            .unwrap();
    }
    let controller = Rc::new(OnceCell::<Weak<InterAgentMessageController>>::new());
    let receiver = controller.clone();
    let service = Rc::new(TranscriptLedgerService::new(
        store.clone(),
        TranscriptLedgerServiceOptions {
            command_sink: Some(Rc::new(move |event| {
                let GarconCommandDispatch::InterAgentMessage {
                    source_chat_id,
                    source_view_id,
                    request_at,
                    recipients,
                    hide_sender,
                    body,
                    request_ordinal,
                    ..
                } = event
                else {
                    panic!("expected an inter-agent message request");
                };
                assert!(request_ordinal > 0);
                let messages = receiver.get().unwrap().upgrade().unwrap();
                messages.request(InterAgentMessageRequest {
                    source_chat_id: source_chat_id.into(),
                    source_view_id: source_view_id.clone(),
                    request_at: request_at.into(),
                    recipients: recipients.to_vec(),
                    hide_sender,
                    body: body.into(),
                });
                if discard {
                    messages.discard_source(source_chat_id);
                }
                Ok(())
            })),
            ..Default::default()
        },
    ));
    let fixture = Rc::new(Fixture::default());
    fixture.target_adoption_failure.set(adoption_fails);
    let messages = fixture.messages_with_notices(Rc::new(AgentCommandLedgerNotices {
        service: service.clone(),
        store,
    }));
    assert!(controller.set(Rc::downgrade(&messages)).is_ok());

    let commits = Rc::new(RefCell::new(MessageCommits::default()));
    let published = commits.clone();
    let _subscription = service.subscribe(Rc::new(move |event| {
        if let TranscriptCommitEvent::Rows { chat_id, rows, .. } = event.as_ref()
            && chat_id == SOURCE
        {
            let mut published = published.borrow_mut();
            for row in rows {
                published.ordinals.push(row.ordinal);
                if let LedgerRowData::Notice { detail, .. } = &row.data {
                    let detail = serde_json::to_value(detail).unwrap();
                    if detail["type"] == "inter-agent-message-outcome" {
                        published.outcomes.push(detail["results"].clone());
                    }
                }
            }
        }
        TranscriptCommitWork::Complete(Ok(()))
    }));
    let lease = service.open_producer(SOURCE, "fixture-provider").unwrap();
    service.begin_run(SOURCE, Some("fixture-run")).unwrap();
    lease.sink().publish(AgentProducerEvent::Rows {
        rows: vec![AgentProducedRow {
            message: ChatMessage::Assistant(AssistantMessage {
                timestamp: AT.into(),
                content: format!("<garcon-send-message to=\"{target}\" hide-sender=\"false\">\nfixture\n</garcon-send-message>"),
                questions: None,
            }),
            provider_meta: None,
        }],
    }).unwrap();
    fixture.settle_messages().await;
    service.drain_commit_notifications().await;
    commits.take()
}

#[tokio::test]
async fn notifies_the_triggering_commit_before_immediately_settled_message_outcomes() {
    LocalSet::new()
        .run_until(async {
            let mut observed = Vec::new();
            for (target, adoption_fails) in [
                (TARGET, false),
                (SOURCE, false),
                (OTHER, false),
                (TARGET, true),
            ] {
                observed.push(
                    ready_message_commits(target, adoption_fails, false)
                        .await
                        .ordinals,
                );
            }
            assert_eq!(observed, [vec![1, 2], vec![1, 2], vec![1, 2], vec![1, 2]]);
        })
        .await;
}

#[tokio::test]
async fn reports_a_target_without_a_ledger_chat_as_not_found() {
    LocalSet::new()
        .run_until(async {
            assert_eq!(
                ready_message_commits(OTHER, false, false).await.outcomes,
                [json!([{"chatId": OTHER, "status": "failed", "reason": "target-not-found"}])]
            );
        })
        .await;
}

#[tokio::test]
async fn discarding_the_source_immediately_after_request_suppresses_the_message_outcome() {
    LocalSet::new()
        .run_until(async {
            assert_eq!(
                ready_message_commits(SOURCE, false, true).await.ordinals,
                [1]
            );
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn starts_an_offers_interactive_deadline_when_it_asks_for_the_targets_lock() {
    LocalSet::new()
        .run_until(async {
            let f = Rc::new(Fixture::default());
            let messages = f.messages();
            let asked_at = f
                .lock
                .run_exclusive(
                    &format!("chat:{TARGET}"),
                    || async {
                        let asked_at = performance_now_ms();
                        messages.request(request(&[TARGET], false));
                        assert!(f.control.borrow().is_empty());
                        tokio::time::advance(Duration::from_secs(29)).await;
                        asked_at
                    },
                    None,
                )
                .await
                .unwrap();
            f.settle_messages().await;
            assert_eq!(
                f.message_deadline.get(),
                Some(asked_at + INTERACTIVE_EXECUTOR_WAIT_MS)
            );
        })
        .await;
}

#[tokio::test]
async fn records_a_disabled_outcome_without_adopting_or_delivering_to_targets() {
    LocalSet::new()
        .run_until(async {
            let f = Rc::new(Fixture::default());
            f.messages_disabled.set(true);
            f.messages().request(request(&[TARGET, OTHER], false));
            f.settle_messages().await;
            assert_eq!(f.message_adoptions.get(), 0);
            assert!(f.control.borrow().is_empty());
            assert_eq!(
                *f.events.borrow(),
                [json!({
                    "chatId": SOURCE, "viewId": VIEW, "title": "Inter-agent message",
                    "content": "fixture <&>", "at": AT,
                    "detail": { "type": "inter-agent-message-outcome",
                            "results": [
                                { "chatId": TARGET, "status": "failed", "reason": "disabled" },
                                { "chatId": OTHER, "status": "failed", "reason": "disabled" },
                            ] },
                })]
            );
        })
        .await;
}

#[tokio::test]
async fn delivers_the_exact_visible_sender_envelope_and_records_target_then_source_notices() {
    LocalSet::new().run_until(async {
        let f = Rc::new(Fixture::default());
        f.messages().request(request(&[TARGET], false));
        f.settle_messages().await;
        let controls = f.control.borrow();
        assert_eq!(controls.len(), 1);
        let control = &controls[0];
        let title = format!("Message from chat {SOURCE}");
        let received = json!({"type": "inter-agent-message-received", "fromChatId": SOURCE});
        assert_eq!(control.content, format!("<garcon-message from=\"{SOURCE}\">\nfixture <&>\n</garcon-message>"));
        assert_eq!((control.transcript_view_id.as_str(), control.created_at.as_str()), (VIEW, AT));
        let receipt = control.receipt.as_ref().unwrap();
        assert_eq!(receipt.title, title);
        assert_eq!(receipt.content, "fixture <&>");
        assert_eq!(serde_json::to_value(&receipt.detail).unwrap(), received);
        assert_eq!(*f.events.borrow(), [
            json!({"chatId": TARGET, "viewId": VIEW, "title": title, "content": "fixture <&>", "detail": received, "at": AT}),
            json!({"chatId": SOURCE, "viewId": VIEW, "title": "Inter-agent message", "content": "fixture <&>", "at": AT,
                "detail": {"type": "inter-agent-message-outcome", "results": [{"chatId": TARGET, "status": "delivered"}]}}),
        ]);
    }).await;
}

#[tokio::test]
async fn hides_sender_identity_and_reports_process_ephemeral_queue_admission_honestly() {
    LocalSet::new().run_until(async {
        let f = Rc::new(Fixture::default());
        f.message_queued.set(true);
        f.messages().request(request(&[TARGET], true));
        f.settle_messages().await;
        let controls = f.control.borrow();
        assert_eq!(controls.len(), 1);
        let control = &controls[0];
        assert_eq!(control.content, "<garcon-message>\nfixture <&>\n</garcon-message>");
        assert_eq!((control.transcript_view_id.as_str(), control.created_at.as_str()), (VIEW, AT));
        let receipt = control.receipt.as_ref().unwrap();
        assert_eq!(receipt.title, "Inter-agent message");
        assert_eq!(receipt.content, "fixture <&>");
        assert_eq!(serde_json::to_value(&receipt.detail).unwrap(), json!({
            "type": "inter-agent-message-received", "fromChatId": null,
        }));
        assert_eq!(*f.events.borrow(), [json!({
            "chatId": SOURCE, "viewId": VIEW, "title": "Inter-agent message",
            "content": "fixture <&>", "at": AT,
            "detail": {"type": "inter-agent-message-outcome", "results": [{"chatId": TARGET, "status": "queued"}]},
        })]);
    }).await;
}

#[tokio::test]
async fn keeps_an_accepted_delivery_successful_when_its_target_receipt_cannot_be_stored() {
    LocalSet::new()
        .run_until(async {
            let f = Rc::new(Fixture::default());
            f.target_receipt_failure.set(true);
            f.messages().request(request(&[TARGET], true));
            f.settle_messages().await;
            assert_eq!(f.control.borrow().len(), 1);
            let events = f.events.borrow();
            assert_eq!(events.len(), 1);
            assert_eq!(events[0]["chatId"], SOURCE);
            assert_eq!(
                events[0]["detail"]["results"],
                json!([{"chatId": TARGET, "status": "delivered"}])
            );
            assert_eq!(
                *f.message_errors.borrow(),
                [json!({
                    "error": "Synthetic target receipt failure", "sourceChatId": SOURCE,
                    "targetChatId": TARGET, "phase": "target-receipt",
                })]
            );
        })
        .await;
}

#[tokio::test]
async fn keeps_later_messages_to_a_target_behind_one_waiting_for_its_running_turn() {
    LocalSet::new()
        .run_until(async {
            let f = Rc::new(Fixture::default());
            let (offers, mut offered) = mpsc::unbounded_channel();
            f.message_offers.replace(Some(offers));
            let (settle, settled) = oneshot::channel();
            f.active_turn.replace(Some(settled));
            f.message_queued.set(true);
            let messages = f.messages();
            messages.request(InterAgentMessageRequest {
                body: "first".into(),
                ..request(&[TARGET], true)
            });
            assert_eq!(next_message_offer(&mut offered).await, TARGET);
            messages.request(InterAgentMessageRequest {
                body: "second".into(),
                ..request(&[TARGET], true)
            });
            assert_eq!(f.control.borrow().len(), 1);
            assert!(f.events.borrow().is_empty());
            settle.send(()).unwrap();
            f.settle_messages().await;
            let controls = f.control.borrow();
            assert_eq!(
                controls
                    .iter()
                    .map(|control| control.receipt.as_ref().unwrap().content.as_str())
                    .collect::<Vec<_>>(),
                ["first", "first", "second"]
            );
            let events = f.events.borrow();
            assert_eq!(events.len(), 2);
            let mut contents = Vec::new();
            for event in events.iter() {
                assert_eq!(event["chatId"], SOURCE);
                assert_eq!(
                    event["detail"]["results"],
                    json!([{"chatId": TARGET, "status": "queued"}])
                );
                contents.push(event["content"].as_str().unwrap());
            }
            contents.sort();
            assert_eq!(contents, ["first", "second"]);
        })
        .await;
}

#[tokio::test]
async fn checks_the_target_again_after_its_running_turn_settles() {
    LocalSet::new()
        .run_until(async {
            let f = Rc::new(Fixture::default());
            let (offers, mut offered) = mpsc::unbounded_channel();
            f.message_offers.replace(Some(offers));
            f.other_available.set(true);
            let (settle, settled) = oneshot::channel();
            let (settle_other, settled_other) = oneshot::channel();
            f.active_turn.replace(Some(settled));
            f.other_active_turn.replace(Some(settled_other));
            f.messages().request(request(&[TARGET, OTHER], true));
            let mut arrived = [
                next_message_offer(&mut offered).await,
                next_message_offer(&mut offered).await,
            ];
            arrived.sort();
            assert_eq!(arrived, [TARGET, OTHER]);
            assert_eq!(f.control.borrow().len(), 2);

            f.target_removed.set(true);
            f.next_view.set(true);
            settle.send(()).unwrap();
            settle_other.send(()).unwrap();
            f.settle_messages().await;
            assert_eq!(*f.message_queued_targets.borrow(), [OTHER]);
            let controls = f.control.borrow();
            assert_eq!(controls.len(), 3);
            assert_eq!(controls[2].transcript_view_id.as_str(), NEXT_VIEW);
            let events = f.events.borrow();
            assert_eq!(events.len(), 1);
            assert_eq!(events[0]["chatId"], SOURCE);
            assert_eq!(
                events[0]["detail"]["results"],
                json!([
                    {"chatId": TARGET, "status": "failed", "reason": "target-not-found"},
                    {"chatId": OTHER, "status": "queued"},
                ])
            );
        })
        .await;
}

#[tokio::test]
async fn classifies_adoption_failure_and_provider_rejection_without_target_receipts() {
    LocalSet::new()
        .run_until(async {
            let f = Rc::new(Fixture::default());
            f.other_available.set(true);
            f.target_adoption_failure.set(true);
            f.failure.set(Some(ErrorCode::STEER_PROVIDER_REJECTED));
            f.messages().request(request(&[TARGET, OTHER], false));
            f.settle_messages().await;
            assert_eq!(f.message_adoptions.get(), 2);
            assert_eq!(f.control.borrow().len(), 1);
            let events = f.events.borrow();
            assert_eq!(events.len(), 1);
            assert_eq!(events[0]["chatId"], SOURCE);
            assert_eq!(
                events[0]["detail"]["results"],
                json!([
                    {"chatId": TARGET, "status": "failed", "reason": "target-unavailable"},
                    {"chatId": OTHER, "status": "failed", "reason": "provider-rejected"},
                ])
            );
            assert_eq!(
                *f.message_errors.borrow(),
                [json!({
                    "error": "Synthetic target adoption failure", "sourceChatId": SOURCE,
                    "targetChatId": TARGET, "phase": "target-adoption",
                })]
            );
        })
        .await;
}

#[tokio::test]
async fn classifies_project_admission_failure_as_target_unavailable() {
    LocalSet::new()
        .run_until(async {
            let f = Rc::new(Fixture::default());
            f.failure.set(Some(ErrorCode::PROJECT_UNAVAILABLE));
            f.messages().request(request(&[TARGET], false));
            f.settle_messages().await;
            let events = f.events.borrow();
            assert_eq!(events.len(), 1);
            assert_eq!(events[0]["chatId"], SOURCE);
            assert_eq!(
                events[0]["detail"]["results"],
                json!([{"chatId": TARGET, "status": "failed", "reason": "target-unavailable"}])
            );
        })
        .await;
}

#[tokio::test]
async fn serializes_separate_commands_to_one_target_without_deduplicating_them() {
    LocalSet::new()
        .run_until(async {
            let f = Rc::new(Fixture::default());
            f.message_queued.set(true);
            let (release, released) = oneshot::channel();
            f.held_offer.set(Some(released));
            let (offers, mut offered) = mpsc::unbounded_channel();
            f.message_offers.replace(Some(offers));
            let messages = f.messages();
            messages.request(InterAgentMessageRequest {
                body: "first".into(),
                ..request(&[TARGET], true)
            });
            assert_eq!(next_message_offer(&mut offered).await, TARGET);
            messages.request(InterAgentMessageRequest {
                body: "second".into(),
                ..request(&[TARGET], true)
            });
            assert_eq!(f.control.borrow().len(), 1);
            assert!(f.events.borrow().is_empty());
            release.send(()).unwrap();
            f.settle_messages().await;
            assert_eq!(
                f.control
                    .borrow()
                    .iter()
                    .map(|input| input.receipt.as_ref().unwrap().content.as_str())
                    .collect::<Vec<_>>(),
                ["first", "second"]
            );
            assert_eq!(f.events.borrow().len(), 2);
        })
        .await;
}

#[tokio::test]
async fn aborts_source_reporting_without_retracting_target_owned_accepted_work() {
    LocalSet::new()
        .run_until(async {
            let f = Rc::new(Fixture::default());
            f.message_queued.set(true);
            let messages = f.messages();
            let weak = Rc::downgrade(&messages);
            let accepted = Rc::new(Cell::new(false));
            let target = accepted.clone();
            f.on_message_offer.set(Some(Box::new(move || {
                target.set(true);
                weak.upgrade().unwrap().discard_source(SOURCE);
            })));
            messages.request(request(&[TARGET], true));
            f.settle_messages().await;
            assert!(accepted.get());
            assert!(f.cancel.borrow().as_ref().unwrap().is_cancelled());
            assert_eq!(f.control.borrow().len(), 1);
            assert!(f.events.borrow().is_empty());
        })
        .await;
}

#[tokio::test]
async fn fans_out_independently_and_preserves_recipient_order_in_one_partial_outcome() {
    LocalSet::new()
        .run_until(async {
            let fixture = Rc::new(Fixture::default());
            fixture
                .messages()
                .request(request(&[OTHER, TARGET, SOURCE], false));
            until(|| fixture.events.borrow().len() == 2).await;
            let control = fixture.control.borrow();
            assert_eq!(
                control[0].content,
                "<garcon-message from=\"1000000000000001\">\nfixture <&>\n</garcon-message>"
            );
            let rows = fixture.events.borrow();
            assert_eq!(
                rows[0]["detail"],
                json!({"type":"inter-agent-message-received","fromChatId":SOURCE})
            );
            assert_eq!(
                rows[1]["detail"],
                json!({"type":"inter-agent-message-outcome","results":[
                    {"chatId":OTHER,"status":"failed","reason":"target-not-found"},
                    {"chatId":TARGET,"status":"delivered"},
                    {"chatId":SOURCE,"status":"failed","reason":"self-send"},
                ]})
            );
        })
        .await;
}

#[tokio::test]
async fn waits_for_a_running_turn_without_holding_the_target_lock_then_queues_to_the_current_view()
{
    LocalSet::new().run_until(async {
        let fixture = Rc::new(Fixture::default());
        let (settle, settled) = oneshot::channel();
        fixture.active_turn.replace(Some(settled));
        let messages = fixture.messages();
        messages.request(request(&[TARGET], true));
        until(|| fixture.control.borrow().len() == 1).await;
        let target_key = format!("chat:{TARGET}");
        tokio::time::timeout(Duration::from_secs(5), fixture.lock.run_exclusive(&target_key, || async {
            fixture.next_view.set(true);
            settle.send(()).unwrap();
        }, None)).await.unwrap().unwrap();
        until(|| fixture.events.borrow().len() == 1).await;
        let controls = fixture.control.borrow();
        assert_eq!(controls[0].transcript_view_id.as_str(), VIEW);
        assert_eq!(controls[1].transcript_view_id.as_str(), NEXT_VIEW);
        assert_eq!(serde_json::to_value(&controls[1].receipt.as_ref().unwrap().detail).unwrap()["fromChatId"], Value::Null);
        assert_eq!(fixture.events.borrow()[0]["detail"]["results"][0]["status"], "queued");
    }).await;
}

#[tokio::test]
async fn classifies_provider_rejection_and_discards_a_waiter_without_receipts() {
    LocalSet::new()
        .run_until(async {
            let fixture = Rc::new(Fixture::default());
            fixture
                .failure
                .set(Some(ErrorCode::STEER_PROVIDER_REJECTED));
            let messages = fixture.messages();
            messages.request(request(&[TARGET], true));
            until(|| fixture.events.borrow().len() == 1).await;
            assert_eq!(
                fixture.events.borrow()[0]["detail"]["results"][0]["reason"],
                "provider-rejected"
            );
            fixture.failure.set(None);
            let (settle, settled) = oneshot::channel();
            fixture.active_turn.replace(Some(settled));
            messages.request(request(&[TARGET], true));
            until(|| fixture.control.borrow().len() == 2).await;
            messages.discard_source(SOURCE);
            assert!(fixture.cancel.borrow().as_ref().unwrap().is_cancelled());
            settle.send(()).unwrap();
            tokio::task::yield_now().await;
            assert_eq!(fixture.control.borrow().len(), 2);
            assert_eq!(fixture.events.borrow().len(), 1);
        })
        .await;
}

#[async_trait(?Send)]
impl AgentCommandScheduler for Fixture {
    async fn schedule_for_chat(
        &self,
        request: ScheduleForChatRequest,
    ) -> Result<ScheduledPrompt, AgentScheduleError> {
        self.requests.borrow_mut().push(request);
        Err(AgentScheduleError::OutcomeUnknown {
            schedule_id: SCHEDULE.into(),
            cause: "fixture persistence uncertainty".into(),
        })
    }
}

impl AgentTicketCommands for Fixture {
    fn request(&self, _: AgentCommandSource, _: GarconTicketCommand) -> ExecutorResult<()> {
        panic!("unexpected ticket command")
    }
    fn discard_source(&self, _: &str) {}
    fn shutdown(&self) {}
}

#[tokio::test]
async fn dispatches_committed_requests_using_current_feature_settings() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let registry = ChatRegistry::open(root.path()).await.unwrap();
            registry
                .add_chat(NewChatRegistryEntry::new(
                    id(SOURCE),
                    "codex".into(),
                    "fixture-model".into(),
                    "/fixture".into(),
                    ChatPreambleSelection {
                        revision: 0,
                        ordered_preamble_ids: Vec::new(),
                    },
                ))
                .unwrap();
            let fixture = Rc::new(Fixture::default());
            let root_feature = Rc::new(Cell::new(true));
            let composition = AgentCommandComposition::default();
            let cmd = GarconEdgeCommand::Schedule(
                parse_garcon_schedule("<garcon-schedule in=\"5m\" />").unwrap(),
            );
            let view = transcript_view_id(VIEW).unwrap();
            let dispatch = || GarconCommandDispatch::Request {
                source: CommittedSource {
                    chat_id: SOURCE,
                    view_id: &view,
                    request_ordinal: 2,
                    run_id: None,
                    at: AT,
                },
                command: &cmd,
            };
            assert_eq!(
                composition.dispatch(dispatch()).unwrap_err().to_string(),
                "Agent schedule controller is not initialized"
            );
            composition
                .initialize(AgentCommandCompositionOptions {
                    registry,
                    adoption: fixture.clone(),
                    control: fixture.clone(),
                    message_execution: fixture.clone(),
                    discovery_execution: fixture.clone(),
                    notices: fixture.clone(),
                    chat_mutation_lock: fixture.lock.clone(),
                    clock: Rc::new(ManualClock::new(0)),
                    settings: Rc::new({
                        let flag = root_feature.clone();
                        move || {
                            let mut settings = DEFAULT_REMOTE_FEATURE_SETTINGS.agent_commands;
                            settings.enabled = flag.get();
                            settings.schedule = true;
                            settings
                        }
                    }),
                    execution_defaults: Rc::new(|| RemoteExecutionDefaults {
                        global: default_execution_defaults(),
                        by_agent: Default::default(),
                    }),
                    selection: fixture.clone(),
                    start_commands: fixture.clone(),
                    resume_commands: fixture.clone(),
                    stop_commands: fixture.clone(),
                    turns: fixture.clone(),
                    chat_ids: Rc::new(ChatIdAllocator::new(Rc::new(ManualClock::new(
                        1_000_000_001_000,
                    )))),
                    scheduler: fixture.clone(),
                    tickets: Box::new({
                        let fixture = fixture.clone();
                        move |_| fixture
                    }),
                })
                .unwrap();
            root_feature.set(false);
            composition.dispatch(dispatch()).unwrap();
            until(|| !fixture.control.borrow().is_empty()).await;
            assert_eq!(fixture.events.borrow()[0]["detail"]["reason"], "disabled");
            assert!(fixture.requests.borrow().is_empty());
            root_feature.set(true);
            composition.dispatch(dispatch()).unwrap();
            until(|| fixture.control.borrow().len() == 2).await;
            assert_eq!(fixture.requests.borrow().len(), 1);
            assert_eq!(
                fixture.events.borrow()[1]["detail"]["status"],
                "outcome-unknown"
            );
            composition.shutdown();
        })
        .await;
}

#[tokio::test]
async fn schedules_only_the_source_chat_and_preserves_the_unknown_outcome() {
    LocalSet::new().run_until(async {
        let fixture = Rc::new(Fixture::default());
        let controller = AgentScheduleController::new(fixture.context(), fixture.clone());
        let command = parse_garcon_schedule("<garcon-schedule in=\"5m\" />").unwrap();
        controller.request(source(), command);
        until(|| !fixture.control.borrow().is_empty()).await;
        assert_eq!(serde_json::to_value(&fixture.requests.borrow()[0]).unwrap(), json!({"chatId":SOURCE,"firstRun":{"type":"after","minutes":5},"intervalMinutes":null,"endAtUtc":null,"busyBehavior":"queue","prompt":"<garcon-schedule-action />"}));
        let control = fixture.control.borrow();
        let result = parse_garcon_command_result(&control[0].content).unwrap();
        assert_eq!(serde_json::to_value(result).unwrap(), json!({"type":"agent-schedule-outcome","requestViewId":VIEW,"requestOrdinal":2,"status":"outcome-unknown","scheduleId":SCHEDULE}));
    }).await;
}

impl ChatIdDiscoveryExecution for Fixture {
    fn deliver_control_input(
        &self,
        request: ChatIdDiscoveryRequest<ChatId>,
        content: String,
        _: CancellationToken,
        on_control_run: Rc<dyn Fn(String)>,
    ) -> ExecutorResult<LocalBoxFuture<'static, ExecutorResult<()>>> {
        assert_eq!(request.chat_id, id(SOURCE));
        assert_eq!(
            content,
            garcon_contract::chat_id_discovery::chat_id_disclosure_content(&request.chat_id)
        );
        self.discovery_deliveries
            .set(self.discovery_deliveries.get() + 1);
        on_control_run("control-run".into());
        Ok(Box::pin(async { Ok(()) }))
    }
}

#[tokio::test]
async fn tlv5_chat_id_discovery_06_records_one_disabled_notice_without_delivery() {
    LocalSet::new()
        .run_until(async {
            let fixture = Rc::new(Fixture::default());
            let tasks = TaskTracker::new();
            let controller = ChatIdDiscoveryController::new(ChatIdDiscoveryControllerOptions {
                execution: fixture.clone(),
                notices: fixture.clone(),
                is_enabled: Rc::new(|| false),
                on_error: None,
                tasks: tasks.clone(),
            });
            controller.request(ChatIdDiscoveryRequest {
                chat_id: SOURCE.into(),
                view_id: transcript_view_id(VIEW).unwrap(),
                run_id: Some("initial-run".into()),
                at: AT.into(),
            });
            tasks.close();
            tasks.wait().await;
            assert_eq!(fixture.discovery_deliveries.get(), 0);
            assert_eq!(
                fixture.events.borrow().as_slice(),
                [json!({
                    "chatId": SOURCE,
                    "viewId": VIEW,
                    "title": "Chat ID auto-discovery",
                    "content": "Chat ID auto-discovery is disabled.",
                    "detail": { "type": "chat-id-discovery-failure", "reason": "disabled" },
                    "at": AT,
                })]
            );
        })
        .await;
}

#[tokio::test]
async fn discovery_checks_enablement_before_rejecting_an_invalid_chat_id() {
    for (enabled, reason) in [(false, "disabled"), (true, "delivery-failed")] {
        let fixture = Rc::new(Fixture::default());
        let controller = ChatIdDiscoveryController::new(ChatIdDiscoveryControllerOptions {
            execution: fixture.clone(),
            notices: fixture.clone(),
            is_enabled: Rc::new(move || enabled),
            on_error: None,
            tasks: Default::default(),
        });
        controller.request(ChatIdDiscoveryRequest {
            chat_id: "invalid".into(),
            view_id: transcript_view_id(VIEW).unwrap(),
            run_id: None,
            at: AT.into(),
        });
        assert_eq!(fixture.discovery_deliveries.get(), 0);
        let events = fixture.events.borrow();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0]["chatId"], "invalid");
        assert_eq!(events[0]["detail"]["reason"], reason);
    }
}

#[tokio::test]
async fn suppresses_uncorrelated_markers_after_its_control_turn() {
    LocalSet::new()
        .run_until(async {
            let fixture = Rc::new(Fixture::default());
            let controller = ChatIdDiscoveryController::new(ChatIdDiscoveryControllerOptions {
                execution: fixture.clone(),
                notices: fixture.clone(),
                is_enabled: Rc::new(|| true),
                on_error: None,
                tasks: Default::default(),
            });
            let mut input = ChatIdDiscoveryRequest {
                chat_id: SOURCE.into(),
                view_id: transcript_view_id(VIEW).unwrap(),
                run_id: Some("initial-run".into()),
                at: AT.into(),
            };
            controller.request(input.clone());
            until(|| fixture.events.borrow().len() == 1).await;
            input.run_id = Some("control-run".into());
            controller.request(input.clone());
            controller.note_user_input(SOURCE, &transcript_view_id(NEXT_VIEW).unwrap());
            controller.request(input.clone());
            input.run_id = None;
            controller.request(input.clone());
            controller.note_user_input(SOURCE, &input.view_id);
            controller.request(input.clone());
            tokio::task::yield_now().await;
            assert_eq!(fixture.discovery_deliveries.get(), 1);
            assert_eq!(fixture.events.borrow().len(), 1);
            assert_eq!(
                fixture.events.borrow()[0]["detail"]["type"],
                "chat-id-disclosure"
            );
            input.run_id = Some("control-run".into());
            controller.request(input.clone());
            until(|| fixture.events.borrow().len() == 2).await;
            assert_eq!(fixture.discovery_deliveries.get(), 2);

            controller.discard(SOURCE);
            input.run_id = None;
            controller.request(input);
            until(|| fixture.events.borrow().len() == 3).await;
            assert_eq!(fixture.discovery_deliveries.get(), 3);
        })
        .await;
}

impl ChildTurnTerminals for Fixture {
    fn wait_for_turn_terminal(
        &self,
        _: &str,
        _: &str,
        _: CancellationToken,
    ) -> LocalBoxFuture<'static, ExecutorResult<Option<ChildTurnReceipt>>> {
        panic!("unexpected terminal observation")
    }
}

#[async_trait(?Send)]
impl AgentStartSelection for Fixture {
    async fn catalog(
        &self,
        agent_id: &str,
        executor_id: &str,
    ) -> ExecutorResult<ModelCatalogResponse> {
        assert_eq!((agent_id, executor_id), ("codex", EXECUTOR));
        Ok(ModelCatalogResponse {
            catalog: AgentCatalog {
                agents: Vec::new(),
                api_providers: Vec::new(),
            },
        })
    }

    fn resolve(
        &self,
        _: &ModelCatalogResponse,
        _: &GarconStartAgentCommand,
        _: &RemoteExecutionDefaults,
        parent: &ChatRegistryEntry,
    ) -> Result<ResolvedStartSelection, StartSelectionError> {
        Ok(ResolvedStartSelection {
            model_selection: ResolvedModelSelection {
                model: parent.model.clone(),
                api_provider_id: None,
                model_endpoint_id: None,
                model_protocol: None,
            },
            permission_mode: parent.permission_mode,
            thinking_mode: parent.thinking_mode,
            agent_settings: create_empty_agent_settings(&parent.agent_id),
        })
    }
}

#[async_trait(?Send)]
impl AgentStartCommands for Fixture {
    async fn submit_agent_command_start_locked(
        &self,
        input: AgentStartRequest<'_>,
        _: &CancellationToken,
        _: f64,
    ) -> Result<AcceptedAgentStart, AgentStartFailure> {
        assert_eq!(
            (input.parent_chat_id, input.executor_id, input.project_path),
            (SOURCE, EXECUTOR, "/fixture")
        );
        assert_eq!(input.selection.model_selection.model, "fixture-model");
        let snapshot = input.transcript_snapshot.unwrap();
        assert_eq!(
            (
                snapshot.source_chat_id,
                snapshot.view_id.as_str(),
                snapshot.ordinal
            ),
            (SOURCE, VIEW, 2)
        );
        self.next_view.set(true);
        let started = self.start.clone();
        Ok(AcceptedAgentStart {
            turn_id: "fixture-turn".into(),
            start: Box::new(move || started.set(true)),
        })
    }
}

#[tokio::test]
async fn opens_the_accepted_gate_even_if_parent_reporting_is_stale() {
    LocalSet::new().run_until(async {
        let root = tempfile::tempdir().unwrap();
        let registry = ChatRegistry::open(root.path()).await.unwrap();
        let mut new = NewChatRegistryEntry::new(id(SOURCE), "codex".into(), "fixture-model".into(), "/fixture".into(), ChatPreambleSelection { revision: 0, ordered_preamble_ids: Vec::new() });
        new.entry.executor_id = OptionalNullable::some(EXECUTOR.into());
        registry.add_chat(new).unwrap();
        let fixture = Rc::new(Fixture::default());
        let controller = AgentStartController::new(AgentStartControllerOptions {
            context: fixture.context(), registry, selection: fixture.clone(), commands: fixture.clone(),
            execution_defaults: Rc::new(|| RemoteExecutionDefaults { global: default_execution_defaults(), by_agent: Default::default() }),
            chat_ids: Rc::new(ChatIdAllocator::new(Rc::new(ManualClock::new(1_000_000_001_000)))),
            turns: fixture.clone(),
                new_id: Rc::new(|| "fixture-id".into()),
        });
        controller.request(source(), parse_garcon_start_agent("<garcon-start-agent ref=\"fixture\" async=\"true\" fork=\"true\">\nfixture\n</garcon-start-agent>").unwrap());
        until(|| fixture.start.get()).await;
        assert!(fixture.events.borrow().is_empty());
        assert!(fixture.control.borrow().is_empty());
    }).await;
}

#[async_trait(?Send)]
impl AgentResumeCommands for Fixture {
    async fn submit_agent_command_resume_locked(
        &self,
        _: AgentResumeRequest<'_>,
        _: &CancellationToken,
        _: f64,
    ) -> Result<String, AgentResumeFailure> {
        panic!("unexpected resume")
    }
}

#[async_trait(?Send)]
impl AgentStopCommands for Fixture {
    async fn submit_agent_command_stop_locked(
        &self,
        input: AgentStopRequest<'_>,
        _: &CancellationToken,
    ) -> ExecutorResult<()> {
        assert_eq!(input.chat_id, TARGET);
        self.stop_remove.set(input.remove);
        Ok(())
    }
}

#[tokio::test]
async fn rejects_non_delegated_resume_and_only_stops_a_direct_child() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let registry = ChatRegistry::open(root.path()).await.unwrap();
            let mut new = NewChatRegistryEntry::new(
                id(TARGET),
                "codex".into(),
                "fixture-model".into(),
                "/fixture".into(),
                ChatPreambleSelection {
                    revision: 0,
                    ordered_preamble_ids: Vec::new(),
                },
            );
            new.entry.parent_chat_id = Some(id(SOURCE));
            registry.add_chat(new).unwrap();
            let fixture = Rc::new(Fixture::default());
            let starts = AgentResumeController::new(
                fixture.context(),
                registry.clone(),
                fixture.clone(),
                fixture.clone(),
                Rc::new(|| "fixture-request".into()),
            );
            starts.request(
                source(),
                parse_garcon_resume_agent(&format!(
                    "<garcon-resume-agent ref=\"fixture\" chat-id=\"{OTHER}\">\nfixture\n</garcon-resume-agent>"
                ))
                .unwrap(),
            );
            let stops = AgentStopController::new(fixture.context(), registry, fixture.clone());
            stops.request(
                source(),
                parse_garcon_stop_agent(&format!(
                    "<garcon-stop-agent chat-id=\"{SOURCE}\" remove=\"true\" />"
                ))
                .unwrap(),
            );
            stops.request(
                source(),
                parse_garcon_stop_agent(&format!(
                    "<garcon-stop-agent chat-id=\"{TARGET}\" remove=\"true\" />"
                ))
                .unwrap(),
            );
            until(|| fixture.stop_remove.get() && !fixture.control.borrow().is_empty()).await;
            assert_eq!(
                fixture.events.borrow()[0]["detail"]["reason"],
                "not-delegated"
            );
        })
        .await;
}

fn stop_chat(chat: &str, parent: Option<&str>) -> NewChatRegistryEntry {
    let mut new = NewChatRegistryEntry::new(
        id(chat),
        "codex".into(),
        "fixture-model".into(),
        "/fixture".into(),
        ChatPreambleSelection {
            revision: 0,
            ordered_preamble_ids: Vec::new(),
        },
    );
    new.entry.parent_chat_id = parent.map(id);
    new
}

fn request_child_resume(controller: &AgentResumeController) {
    controller.request(source(), parse_garcon_resume_agent(&format!(
        "<garcon-resume-agent ref=\"fixture\" chat-id=\"{TARGET}\">\nSynthetic follow-up.\n</garcon-resume-agent>"
    )).unwrap());
}

#[tokio::test]
async fn rejects_a_nondelegated_edge_without_taking_a_foreign_lock() {
    LocalSet::new()
        .run_until(async {
            for (parent, lineage) in [
                (None, None),
                (Some(OTHER), None),
                (None, Some(ChatLineageKind::Fork)),
                (None, Some(ChatLineageKind::Handoff)),
            ] {
                let root = tempfile::tempdir().unwrap();
                let registry = ChatRegistry::open(root.path()).await.unwrap();
                registry.add_chat(stop_chat(SOURCE, None)).unwrap();
                let mut target = stop_chat(TARGET, parent);
                target.entry.lineage = lineage.map(|kind| ChatLineage {
                    source_chat_id: id(SOURCE),
                    kind,
                    transcript_view_id: VIEW.into(),
                    ordinal: 3,
                });
                registry.add_chat(target).unwrap();
                registry.flush().await.unwrap();
                let probe = Rc::new(Fixture::default());
                let context = probe.context();
                let tasks = context.replies.tasks.clone();
                let resume = AgentResumeController::new(
                    context,
                    registry,
                    probe.clone(),
                    probe.clone(),
                    Rc::new(|| "unused".into()),
                );
                probe
                    .lock
                    .run_exclusive(
                        &format!("chat:{TARGET}"),
                        || async {
                            request_child_resume(&resume);
                            tasks.close();
                            tokio::time::timeout(Duration::from_secs(5), tasks.wait())
                                .await
                                .expect("foreign target lock must not delay the rejection");
                        },
                        None,
                    )
                    .await
                    .unwrap();
                let replies = probe.control.borrow();
                assert_eq!(replies.len(), 1);
                let detail =
                    serde_json::to_value(parse_garcon_command_result(&replies[0].content).unwrap())
                        .unwrap();
                assert_eq!(detail["status"], "rejected");
                assert_eq!(detail["reason"], "not-delegated");
                assert!(detail.get("chatId").is_none());
            }
        })
        .await;
}

struct ResumeRefusal {
    lock: Rc<KeyedLock>,
    failure: Cell<Option<AgentResumeFailureKind>>,
    called: Cell<bool>,
}

#[async_trait(?Send)]
impl AgentResumeCommands for ResumeRefusal {
    async fn submit_agent_command_resume_locked(
        &self,
        input: AgentResumeRequest<'_>,
        _: &CancellationToken,
        _: f64,
    ) -> Result<String, AgentResumeFailure> {
        assert!(!self.called.replace(true));
        assert_eq!((input.source_chat_id, input.chat_id), (SOURCE, TARGET));
        assert!(chat_lock_is_held(&self.lock, SOURCE).await);
        assert!(chat_lock_is_held(&self.lock, TARGET).await);
        Err(AgentResumeFailure {
            kind: self.failure.take().unwrap(),
            cause: "Synthetic admission refusal".into(),
        })
    }
}

#[tokio::test]
async fn preserves_the_authorized_child_after_busy_or_preamble_rejection() {
    LocalSet::new()
        .run_until(async {
            for (kind, status, reason) in [
                (
                    AgentResumeFailureKind::DomainOrValidation(ErrorCode::SESSION_BUSY),
                    "rejected",
                    "busy",
                ),
                (
                    AgentResumeFailureKind::DomainOrValidation(ErrorCode::MODEL_SELECTION_ERROR),
                    "rejected",
                    "invalid-configuration",
                ),
                (
                    AgentResumeFailureKind::Preamble(
                        AgentPreambleRejectionReason::SlashCommandBlocked,
                    ),
                    "preamble-rejected",
                    "slash-command-blocked",
                ),
                (
                    AgentResumeFailureKind::Preamble(
                        AgentPreambleRejectionReason::CompositionInvalid,
                    ),
                    "preamble-rejected",
                    "composition-invalid",
                ),
            ] {
                let root = tempfile::tempdir().unwrap();
                let registry = ChatRegistry::open(root.path()).await.unwrap();
                registry.add_chat(stop_chat(SOURCE, None)).unwrap();
                registry.add_chat(stop_chat(TARGET, Some(SOURCE))).unwrap();
                registry.flush().await.unwrap();
                let probe = Rc::new(Fixture::default());
                let commands = Rc::new(ResumeRefusal {
                    lock: probe.lock.clone(),
                    failure: Cell::new(Some(kind)),
                    called: Cell::new(false),
                });
                let context = probe.context();
                let tasks = context.replies.tasks.clone();
                let resume = AgentResumeController::new(
                    context,
                    registry.clone(),
                    commands.clone(),
                    probe.clone(),
                    Rc::new(|| "fixture-id".into()),
                );
                request_child_resume(&resume);
                tasks.close();
                tasks.wait().await;
                assert!(commands.called.get());
                let replies = probe.control.borrow();
                assert_eq!(replies.len(), 1);
                let detail =
                    serde_json::to_value(parse_garcon_command_result(&replies[0].content).unwrap())
                        .unwrap();
                assert_eq!(detail["status"], status);
                assert_eq!(detail["reason"], reason);
                assert_eq!(detail["chatId"], TARGET);
                assert_eq!(
                    registry.get_chat(TARGET).unwrap().parent_chat_id,
                    Some(id(SOURCE))
                );
            }
        })
        .await;
}

#[derive(Debug, PartialEq, Eq)]
struct StopCall {
    source: String,
    view: TranscriptViewId,
    target: String,
    remove: bool,
    locked: [bool; 2],
}

impl StopCall {
    fn expected(remove: bool) -> Self {
        Self {
            source: SOURCE.into(),
            view: transcript_view_id(VIEW).unwrap(),
            target: TARGET.into(),
            remove,
            locked: [true, true],
        }
    }
}

type StopHold = (oneshot::Sender<CancellationToken>, oneshot::Receiver<()>);

#[derive(Default)]
struct StopProbe {
    lock: Rc<KeyedLock>,
    calls: RefCell<Vec<StopCall>>,
    hold: RefCell<Option<StopHold>>,
    completed: Cell<usize>,
}

async fn chat_lock_is_held(lock: &KeyedLock, chat: &str) -> bool {
    let key = format!("chat:{chat}");
    let mut probe = std::pin::pin!(lock.run_exclusive(&key, || async {}, None));
    futures::poll!(&mut probe).is_pending()
}

#[async_trait(?Send)]
impl AgentStopCommands for StopProbe {
    async fn submit_agent_command_stop_locked(
        &self,
        input: AgentStopRequest<'_>,
        signal: &CancellationToken,
    ) -> ExecutorResult<()> {
        let locked = [
            chat_lock_is_held(&self.lock, input.source_chat_id).await,
            chat_lock_is_held(&self.lock, input.chat_id).await,
        ];
        self.calls.borrow_mut().push(StopCall {
            source: input.source_chat_id.into(),
            view: input.source_view_id.clone(),
            target: input.chat_id.into(),
            remove: input.remove,
            locked,
        });
        let hold = self.hold.borrow_mut().take();
        if let Some((entered, finish)) = hold {
            entered.send(signal.clone()).unwrap();
            finish.await.unwrap();
        }
        self.completed.set(self.completed.get() + 1);
        Ok(())
    }
}

struct StopHarness {
    fixture: Rc<Fixture>,
    registry: Rc<ChatRegistry>,
    source_exists: Rc<Cell<bool>>,
    enabled: Rc<Cell<bool>>,
    tasks: TaskTracker,
    commands: Rc<StopProbe>,
    controller: AgentStopController,
    _root: tempfile::TempDir,
}

impl StopHarness {
    async fn new(target: Option<NewChatRegistryEntry>) -> Self {
        let root = tempfile::tempdir().unwrap();
        let registry = ChatRegistry::open(root.path()).await.unwrap();
        assert!(registry.add_chat(stop_chat(SOURCE, None)).unwrap());
        assert!(registry.add_chat(stop_chat(OTHER, None)).unwrap());
        if let Some(entry) = target {
            assert!(registry.add_chat(entry).unwrap());
        }
        registry.flush().await.unwrap();
        let fixture = Rc::new(Fixture::default());
        let source_exists = Rc::new(Cell::new(true));
        let enabled = Rc::new(Cell::new(true));
        let mut context = fixture.context();
        let live_source = source_exists.clone();
        context.replies.chat_exists = Rc::new(move |chat| chat == SOURCE && live_source.get());
        let feature = enabled.clone();
        context.is_enabled = Rc::new(move || feature.get());
        let tasks = context.replies.tasks.clone();
        let commands = Rc::new(StopProbe {
            lock: fixture.lock.clone(),
            ..Default::default()
        });
        let controller = AgentStopController::new(context, registry.clone(), commands.clone());
        Self {
            fixture,
            registry,
            source_exists,
            enabled,
            tasks,
            commands,
            controller,
            _root: root,
        }
    }

    fn request(&self, chat: &str, remove: bool) {
        self.controller.request(
            source(),
            parse_garcon_stop_agent(&format!(
                "<garcon-stop-agent chat-id=\"{chat}\" remove=\"{remove}\" />"
            ))
            .unwrap(),
        );
    }

    async fn drain(&self) {
        self.tasks.close();
        self.tasks.wait().await;
    }

    fn assert_no_reply(&self) {
        assert!(self.fixture.events.borrow().is_empty());
        assert!(self.fixture.control.borrow().is_empty());
    }
}

#[tokio::test]
async fn stops_with_remove_under_both_locks_without_a_reply() {
    LocalSet::new()
        .run_until(async {
            for remove in [false, true] {
                let h = StopHarness::new(Some(stop_chat(TARGET, Some(SOURCE)))).await;
                h.request(TARGET, remove);
                h.drain().await;
                assert_eq!(*h.commands.calls.borrow(), [StopCall::expected(remove)]);
                assert_eq!(h.commands.completed.get(), 1);
                h.assert_no_reply();
            }
        })
        .await;
}

#[tokio::test]
async fn rejects_an_unauthorized_target_before_acquiring_a_foreign_lock() {
    LocalSet::new()
        .run_until(async {
            for (target, lineage) in [
                (None, None),
                (Some(stop_chat(TARGET, None)), None),
                (Some(stop_chat(TARGET, Some(OTHER))), None),
                (Some(stop_chat(TARGET, None)), Some(ChatLineageKind::Fork)),
                (
                    Some(stop_chat(TARGET, None)),
                    Some(ChatLineageKind::Handoff),
                ),
            ] {
                let h = StopHarness::new(target.map(|mut entry| {
                    entry.entry.lineage = lineage.map(|kind| ChatLineage {
                        source_chat_id: id(SOURCE),
                        kind,
                        transcript_view_id: VIEW.into(),
                        ordinal: 3,
                    });
                    entry
                }))
                .await;
                h.fixture
                    .lock
                    .run_exclusive(
                        &format!("chat:{TARGET}"),
                        || async {
                            h.request(TARGET, true);
                            assert_eq!(h.tasks.len(), 1);
                            tokio::time::timeout(Duration::from_secs(5), h.drain())
                                .await
                                .expect(
                                    "unauthorized stop must settle while the foreign lock is held",
                                );
                        },
                        None,
                    )
                    .await
                    .unwrap();
                assert!(h.commands.calls.borrow().is_empty());
                h.assert_no_reply();
            }
        })
        .await;
}

#[tokio::test]
async fn revalidates_after_waiting_for_locks() {
    LocalSet::new()
        .run_until(async {
            for change in [
                "relationship",
                "source",
                "view",
                "disabled",
                "discard",
                "shutdown",
            ] {
                let h = StopHarness::new(Some(stop_chat(TARGET, Some(SOURCE)))).await;
                h.fixture
                    .lock
                    .run_exclusive(
                        &format!("chat:{TARGET}"),
                        || async {
                            h.request(TARGET, true);
                            tokio::time::timeout(Duration::from_secs(5), async {
                                while !chat_lock_is_held(&h.fixture.lock, SOURCE).await {
                                    tokio::task::yield_now().await;
                                }
                            })
                            .await
                            .expect("stop reached the target lock");
                            assert!(h.commands.calls.borrow().is_empty());
                            match change {
                                "relationship" => {
                                    h.registry
                                        .set_delegation_parent_phased(TARGET, None)
                                        .await
                                        .unwrap()
                                        .unwrap();
                                }
                                "source" => h.source_exists.set(false),
                                "view" => h.fixture.next_view.set(true),
                                "disabled" => h.enabled.set(false),
                                "discard" => h.controller.discard_source(SOURCE),
                                "shutdown" => h.controller.shutdown(),
                                _ => unreachable!(),
                            }
                        },
                        None,
                    )
                    .await
                    .unwrap();
                h.drain().await;
                assert!(
                    h.commands.calls.borrow().is_empty(),
                    "invalid after {change}"
                );
                h.assert_no_reply();
            }
        })
        .await;
}

#[tokio::test]
async fn rejects_self_delegation_and_continues_admitted_deletion_despite_source_cancellation() {
    LocalSet::new()
        .run_until(async {
            let h = StopHarness::new(Some(stop_chat(TARGET, Some(SOURCE)))).await;
            h.request(SOURCE, true);
            h.drain().await;
            assert!(h.commands.calls.borrow().is_empty());
            h.tasks.reopen();

            let (entered, admitted) = oneshot::channel();
            let (finish, hold) = oneshot::channel();
            h.commands.hold.replace(Some((entered, hold)));
            h.request(TARGET, true);
            let signal = tokio::time::timeout(Duration::from_secs(5), admitted)
                .await
                .unwrap()
                .unwrap();
            h.controller.discard_source(SOURCE);
            assert!(signal.is_cancelled());
            assert_eq!(h.commands.completed.get(), 0);
            assert_eq!(*h.commands.calls.borrow(), [StopCall::expected(true)]);
            finish.send(()).unwrap();
            h.drain().await;
            assert_eq!(h.commands.completed.get(), 1);
            h.assert_no_reply();
        })
        .await;
}
