use std::cell::Cell;

use async_trait::async_trait;
use futures::{FutureExt, future::LocalBoxFuture};
use garcon_base::keyed_lock::KeyedLock;
use garcon_chats::{
    agent_child_turn_replies::{
        AgentChildTurnReplies, ChildAdmission, ChildTurnReceipt, ChildTurnTerminals,
    },
    agent_command_replies::{
        AgentCommandContext, AgentCommandControl, AgentCommandNotice, AgentCommandNotices,
        AgentCommandReplyContext, AgentCommandSource, ServerControlDisposition, ServerControlInput,
    },
    agent_resume_controller::{
        AgentResumeCommands, AgentResumeController, AgentResumeFailure, AgentResumeRequest,
    },
    agent_start_controller::{
        AcceptedAgentStart, AgentStartCommands, AgentStartController, AgentStartControllerOptions,
        AgentStartFailure, AgentStartRequest, AgentStartSelection,
    },
    chat_id_allocator::ChatIdAllocator,
    registry_contracts::ChatRegistryEntry,
    store::{ChatRegistry, NewChatRegistryEntry},
};
use garcon_contract::{
    agent_settings::create_empty_agent_settings,
    agents::AgentCatalog,
    chat_id::ChatId,
    error_codes::ErrorCode,
    garcon_command_results::{
        AgentCommandOutcomeNoticeDetail, parse_agent_command_outcome, parse_garcon_command_result,
    },
    garcon_resume_agent::parse_garcon_resume_agent,
    garcon_start_agent::{GarconStartAgentCommand, parse_garcon_start_agent},
    model_catalog::ModelCatalogResponse,
    preambles::ChatPreambleSelection,
    settings::{RemoteExecutionDefaults, default_execution_defaults},
    start_selection::{ResolvedModelSelection, ResolvedStartSelection, StartSelectionError},
};
use garcon_interface::resources::ExecutorResult;
use garcon_ledger::{
    contracts::{TranscriptViewId, transcript_view_id},
    store::{LedgerKey, LedgerPin, WritablePinError},
};
use tokio::{
    sync::{Notify, oneshot},
    task::LocalSet,
    time::timeout,
};
use tokio_util::task::TaskTracker;

use super::*;

const PARENT: &str = "9000000000000000";
const CHILD: &str = "1000000000000000";
const OTHER_PARENT: &str = "2000000000000000";
const VIEW: &str = "00000000-0000-4000-8000-000000000001";
const TURN: &str = "synthetic-child-turn";
const AT: &str = "1970-01-01T00:00:01.000Z";
const MODES: [&str; 2] = ["agent-start-outcome", "agent-resume-outcome"];
const WAIT: Duration = Duration::from_secs(5);

#[derive(Default)]
struct Probe {
    view: RefCell<Option<TranscriptViewId>>,
    fail_view: Cell<bool>,
    notices: RefCell<Vec<Value>>,
    notice_content: RefCell<Vec<String>>,
    delivered: RefCell<Vec<Value>>,
    delivery: Notify,
    acknowledged: CancellationToken,
    hold_acknowledgment: Cell<Option<oneshot::Receiver<()>>>,
    fail_notice: Cell<bool>,
}

impl AgentCommandNotices for Probe {
    fn probe_existing_pinned<'a>(
        &'a self,
        _: &'a LedgerKey,
    ) -> LocalBoxFuture<'a, Result<Option<LedgerPin>, WritablePinError>> {
        Box::pin(std::future::ready(Ok(None)))
    }

    fn existing_current_view(&self, chat: &str) -> ExecutorResult<Option<TranscriptViewId>> {
        assert_eq!(chat, PARENT);
        if self.fail_view.get() {
            return Err("Synthetic parent view failure".into());
        }
        Ok(self.view.borrow().clone())
    }

    fn append_notice(
        &self,
        chat: &str,
        view: &TranscriptViewId,
        notice: AgentCommandNotice,
    ) -> ExecutorResult<()> {
        assert_eq!((chat, view.as_str()), (PARENT, VIEW));
        if self.fail_notice.replace(false) {
            return Err("Synthetic admission notice failure".into());
        }
        self.notices
            .borrow_mut()
            .push(serde_json::to_value(notice.detail)?);
        self.notice_content.borrow_mut().push(notice.content);
        Ok(())
    }
}

#[async_trait(?Send)]
impl AgentCommandControl for Probe {
    async fn deliver_server_control_input(
        &self,
        chat: &str,
        input: ServerControlInput,
        _: &CancellationToken,
    ) -> ExecutorResult<ServerControlDisposition> {
        assert_eq!((chat, input.transcript_view_id.as_str()), (PARENT, VIEW));
        assert!(input.receipt.is_none());
        let result = parse_garcon_command_result(&input.content).unwrap();
        self.delivered
            .borrow_mut()
            .push(serde_json::to_value(result)?);
        self.acknowledged.cancel();
        self.delivery.notify_one();
        if let Some(held) = self.hold_acknowledgment.take() {
            held.await?;
            return Err("Synthetic acknowledgment failure".into());
        }
        Ok(ServerControlDisposition::Queued)
    }

    async fn queue_server_control_input(
        &self,
        _: &str,
        _: ServerControlInput,
        _: &CancellationToken,
    ) -> ExecutorResult<ServerControlDisposition> {
        panic!("child outcomes deliver through the captured parent")
    }
}

struct Turns {
    ledger: CommandLedger,
    waits: RefCell<Vec<(String, String)>>,
    observing: CancellationToken,
    signal: RefCell<Option<CancellationToken>>,
}

impl ChildTurnTerminals for Turns {
    fn wait_for_turn_terminal(
        &self,
        chat: &str,
        turn: &str,
        signal: CancellationToken,
    ) -> LocalBoxFuture<'static, ExecutorResult<Option<ChildTurnReceipt>>> {
        self.waits.borrow_mut().push((chat.into(), turn.into()));
        self.signal.replace(Some(signal.clone()));
        let wait = ChildTurnTerminals::wait_for_turn_terminal(&self.ledger, chat, turn, signal);
        self.observing.cancel();
        wait
    }
}

struct Harness {
    replies: AgentChildTurnReplies,
    context: AgentCommandContext,
    probe: Rc<Probe>,
    turns: Rc<Turns>,
    source_exists: Rc<Cell<bool>>,
    enabled: Rc<Cell<bool>>,
    tasks: TaskTracker,
}

impl Harness {
    fn new() -> Self {
        let probe = Rc::new(Probe {
            view: RefCell::new(Some(transcript_view_id(VIEW).unwrap())),
            ..Probe::default()
        });
        let source_exists = Rc::new(Cell::new(true));
        let current = source_exists.clone();
        let turns = Rc::new(Turns {
            ledger: ledger(CommandLedgerOptions {
                record_limit: Some(1.0),
                ..Default::default()
            }),
            waits: RefCell::default(),
            observing: CancellationToken::new(),
            signal: RefCell::default(),
        });
        let tasks = TaskTracker::new();
        let enabled = Rc::new(Cell::new(true));
        let context = AgentCommandContext {
            replies: AgentCommandReplyContext {
                chat_exists: Rc::new(move |chat| chat == PARENT && current.get()),
                notices: probe.clone(),
                execution: probe.clone(),
                chat_mutation_lock: Rc::default(),
                clock: Rc::new(ManualClock::new(1_000)),
                tasks: tasks.clone(),
            },
            is_enabled: Rc::new({
                let enabled = enabled.clone();
                move || enabled.get()
            }),
        };
        let replies = AgentChildTurnReplies::new(context.clone(), turns.clone());
        Self {
            replies,
            context,
            probe,
            turns,
            source_exists,
            enabled,
            tasks,
        }
    }

    async fn accept(&self, turn: &str) -> CommandLedgerRecord {
        let mut request = input("agent-run", turn, Some(turn));
        request.chat_id = CHILD.into();
        let LedgerAcceptResult::Accepted { record } =
            self.turns.ledger.accept(&request).await.unwrap()
        else {
            panic!("fresh child command must be admitted");
        };
        record
    }

    async fn finish(
        &self,
        record: &CommandLedgerRecord,
        turn: &str,
        output: Option<&str>,
        status: CommandTerminalStatus,
        interruption: Option<InterruptionReason>,
    ) {
        let ledger = &self.turns.ledger;
        let output = output.map(|text| AgentFinalResponse::Text { text: text.into() });
        ledger
            .set_turn_result(&record.chat_id, turn, output.as_ref())
            .await
            .unwrap()
            .unwrap();
        let changes = (status == CommandTerminalStatus::Failed).then(|| {
            Change::Detail(Detail::ErrorCode(Some(
                ErrorCode::INTERNAL_ERROR.as_str().into(),
            )))
        });
        ledger
            .settle_terminal(&record.key, status, changes)
            .await
            .unwrap()
            .unwrap();
        ledger
            .mark_public_terminal(&record.chat_id, turn, interruption)
            .await
            .unwrap()
            .unwrap();
    }

    fn launch(&self, mode: &str) {
        let source = AgentCommandSource {
            chat_id: PARENT.into(),
            view_id: transcript_view_id(VIEW).unwrap(),
            request_ordinal: 3,
            run_id: Some("synthetic-parent-turn".into()),
            at: AT.into(),
        };
        let detail = parse_agent_command_outcome(&json!({
            "type": mode, "ref": "task", "async": false, "requestViewId": VIEW,
            "requestOrdinal": 3, "status": "accepted", "chatId": CHILD,
        }))
        .unwrap();
        let replies = self.replies.replies().clone();
        self.replies
            .launch_child(source.clone(), move |_| async move {
                let recorded = replies.record(&source, detail.clone()).is_some();
                let AgentCommandOutcomeNoticeDetail::Child(detail) = detail else {
                    panic!("admission must be a child outcome");
                };
                Ok(Some(ChildAdmission {
                    detail,
                    turn_id: Some(TURN.into()),
                    recorded,
                    start: None,
                }))
            });
    }

    async fn acknowledged(&self) {
        tokio::time::timeout(Duration::from_secs(5), self.probe.acknowledged.cancelled())
            .await
            .expect("admission result reaches its delivery");
    }

    async fn drain(&self) {
        self.settle().await;
        assert_eq!(
            *self.turns.waits.borrow(),
            [(CHILD.to_owned(), TURN.to_owned())]
        );
    }

    async fn settle(&self) {
        self.tasks.close();
        tokio::time::timeout(Duration::from_secs(5), self.tasks.wait())
            .await
            .expect("child reporting settles");
    }

    async fn delivered(&self, count: usize) {
        timeout(WAIT, async {
            while self.probe.delivered.borrow().len() < count {
                self.probe.delivery.notified().await;
            }
        })
        .await
        .expect("requested result reaches delivery");
    }
}

#[derive(Debug)]
struct StartGate {
    wait_count: usize,
    notice_count: usize,
    locks_released: bool,
}

struct Admissions {
    registry: Rc<ChatRegistry>,
    turns: Rc<Turns>,
    probe: Rc<Probe>,
    lock: Rc<KeyedLock>,
    records: RefCell<Vec<CommandLedgerRecord>>,
    after_admission: Cell<Option<Box<dyn FnOnce()>>>,
    gate: Cell<Option<oneshot::Sender<StartGate>>>,
    opened: Rc<Cell<usize>>,
}

impl Admissions {
    async fn accept(&self, chat: &str, request: &str) -> String {
        let turn = if self.records.borrow().is_empty() {
            TURN
        } else {
            "second-child-turn"
        };
        let mut request = input("agent-run", request, Some(turn));
        request.chat_id = chat.into();
        let LedgerAcceptResult::Accepted { record } =
            self.turns.ledger.accept(&request).await.unwrap()
        else {
            panic!("admissions with different request identities must remain separate");
        };
        self.records.borrow_mut().push(record);
        if let Some(callback) = self.after_admission.take() {
            callback();
        }
        turn.into()
    }
}

#[async_trait(?Send)]
impl AgentStartCommands for Admissions {
    async fn submit_agent_command_start_locked(
        &self,
        request: AgentStartRequest<'_>,
        _: &CancellationToken,
        _: f64,
    ) -> Result<AcceptedAgentStart, AgentStartFailure> {
        self.registry
            .add_chat(registry_entry(request.chat_id, Some(PARENT)))
            .unwrap();
        let turn_id = self
            .accept(request.chat_id, &request.client_request_id)
            .await;
        let child = request.chat_id.to_owned();
        let (notices, turns, lock, opened, gate) = (
            self.probe.clone(),
            self.turns.clone(),
            self.lock.clone(),
            self.opened.clone(),
            self.gate.take(),
        );
        Ok(AcceptedAgentStart {
            turn_id,
            start: Box::new(move || {
                opened.set(opened.get() + 1);
                if let Some(send) = gate {
                    let locks_released = lock
                        .run_exclusive_many(
                            &[&format!("chat:{PARENT}"), &format!("chat:{child}")],
                            || async {},
                        )
                        .now_or_never()
                        .is_some();
                    send.send(StartGate {
                        wait_count: turns.waits.borrow().len(),
                        notice_count: notices.notices.borrow().len(),
                        locks_released,
                    })
                    .expect("the test awaits the accepted gate");
                }
            }),
        })
    }
}

#[async_trait(?Send)]
impl AgentResumeCommands for Admissions {
    async fn submit_agent_command_resume_locked(
        &self,
        request: AgentResumeRequest<'_>,
        _: &CancellationToken,
        _: f64,
    ) -> Result<String, AgentResumeFailure> {
        Ok(self
            .accept(request.chat_id, &request.client_request_id)
            .await)
    }
}

#[async_trait(?Send)]
impl AgentStartSelection for Admissions {
    async fn catalog(&self, _: &str, _: &str) -> ExecutorResult<ModelCatalogResponse> {
        Ok(ModelCatalogResponse {
            catalog: AgentCatalog {
                agents: vec![],
                api_providers: vec![],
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

fn registry_entry(chat: &str, parent: Option<&str>) -> NewChatRegistryEntry {
    let mut entry = NewChatRegistryEntry::new(
        ChatId::parse_str(chat).unwrap(),
        "test".into(),
        "test-model".into(),
        "/synthetic".into(),
        ChatPreambleSelection {
            revision: 0,
            ordered_preamble_ids: vec![],
        },
    );
    entry.entry.parent_chat_id = parent.map(|id| ChatId::parse_str(id).unwrap());
    entry
}

struct ControllerHarness {
    _root: tempfile::TempDir,
    harness: Harness,
    admissions: Rc<Admissions>,
    start: Rc<AgentStartController>,
    resume: AgentResumeController,
}

impl ControllerHarness {
    async fn open(mode: &str) -> Self {
        let root = tempfile::tempdir().unwrap();
        let registry = ChatRegistry::open(root.path()).await.unwrap();
        registry.add_chat(registry_entry(PARENT, None)).unwrap();
        registry
            .add_chat(registry_entry(OTHER_PARENT, None))
            .unwrap();
        if mode == "agent-resume-outcome" {
            registry
                .add_chat(registry_entry(CHILD, Some(PARENT)))
                .unwrap();
        }
        registry.flush().await.unwrap();
        let harness = Harness::new();
        let admissions = Rc::new(Admissions {
            registry: registry.clone(),
            turns: harness.turns.clone(),
            probe: harness.probe.clone(),
            lock: harness.context.replies.chat_mutation_lock.clone(),
            records: RefCell::default(),
            after_admission: Cell::default(),
            gate: Cell::default(),
            opened: Rc::default(),
        });
        let new_id: Rc<dyn Fn() -> String> = Rc::new({
            let index = Cell::new(0);
            move || {
                index.set(index.get() + 1);
                format!("synthetic-id-{}", index.get())
            }
        });
        let start = Rc::new(AgentStartController::new(AgentStartControllerOptions {
            context: harness.context.clone(),
            registry: registry.clone(),
            selection: admissions.clone(),
            execution_defaults: Rc::new(|| RemoteExecutionDefaults {
                global: default_execution_defaults(),
                by_agent: Default::default(),
            }),
            commands: admissions.clone(),
            chat_ids: Rc::new(ChatIdAllocator::new(Rc::new(ManualClock::new(
                1_000_000_000_000,
            )))),
            turns: harness.turns.clone(),
            new_id: new_id.clone(),
        }));
        let resume = AgentResumeController::new(
            harness.context.clone(),
            registry,
            admissions.clone(),
            harness.turns.clone(),
            new_id,
        );
        Self {
            _root: root,
            harness,
            admissions,
            start,
            resume,
        }
    }

    fn request(&self, mode: &str, is_async: bool, ordinal: u64) {
        let source = AgentCommandSource {
            chat_id: PARENT.into(),
            view_id: transcript_view_id(VIEW).unwrap(),
            request_ordinal: ordinal,
            run_id: Some("synthetic-parent-run".into()),
            at: AT.into(),
        };
        if mode == "agent-start-outcome" {
            self.start.request(source, parse_garcon_start_agent(&format!(
                "<garcon-start-agent ref=\"task\" async=\"{is_async}\">Synthetic task.</garcon-start-agent>"
            )).unwrap());
        } else {
            self.resume.request(source, parse_garcon_resume_agent(&format!(
                "<garcon-resume-agent ref=\"task\" async=\"{is_async}\" chat-id=\"{CHILD}\">Synthetic follow-up.</garcon-resume-agent>"
            )).unwrap());
        }
    }

    fn observe_gate(&self) -> oneshot::Receiver<StartGate> {
        let (send, opened) = oneshot::channel();
        self.admissions.gate.set(Some(send));
        opened
    }

    async fn finish(&self, index: usize, output: &str) {
        let record = self.admissions.records.borrow()[index].clone();
        self.harness
            .finish(
                &record,
                record.turn_id.as_deref().unwrap(),
                Some(output),
                CommandTerminalStatus::Finished,
                None,
            )
            .await;
    }

    async fn settle(&self) {
        self.harness.settle().await;
        self.admissions.registry.flush().await.unwrap();
    }
}

#[tokio::test]
async fn keeps_the_admitted_completion_recipient_after_delegation_is_replaced_or_cleared() {
    LocalSet::new()
        .run_until(async {
            for mode in MODES {
                for parent in [Some(OTHER_PARENT), None] {
                    let f = ControllerHarness::open(mode).await;
                    f.request(mode, false, 3);
                    f.harness.delivered(1).await;
                    let parent = parent.map(|id| ChatId::parse_str(id).unwrap());
                    f.admissions
                        .registry
                        .set_delegation_parent_phased(CHILD, parent.clone())
                        .await
                        .unwrap()
                        .unwrap();
                    assert_eq!(
                        f.admissions
                            .registry
                            .get_chat(CHILD)
                            .unwrap()
                            .parent_chat_id,
                        parent
                    );
                    f.finish(0, "Synthetic captured result.").await;
                    f.settle().await;
                    let deliveries = f.harness.probe.delivered.borrow();
                    assert_eq!(deliveries.len(), 2);
                    assert_eq!(deliveries[1]["status"], "completed");
                    assert_eq!(deliveries[1]["chatId"], CHILD);
                    assert_eq!(
                        deliveries[1]["output"]["text"],
                        "Synthetic captured result."
                    );
                    assert_eq!(f.admissions.records.borrow().len(), 1);
                }
            }
        })
        .await;
}

#[tokio::test]
async fn acknowledges_before_reporting_only_the_exact_turn_and_releases_both_locks_before_waiting()
{
    LocalSet::new()
        .run_until(async {
            for mode in MODES {
                let f = ControllerHarness::open(mode).await;
                f.request(mode, false, 3);
                f.harness.delivered(1).await;
                assert_eq!(
                    f.harness.probe.delivered.borrow()[0],
                    json!({
                        "type": mode, "ref": "task", "async": false, "requestViewId": VIEW,
                        "requestOrdinal": 3, "status": "accepted", "chatId": CHILD,
                    })
                );
                timeout(
                    WAIT,
                    f.admissions.lock.run_exclusive_many(
                        &[&format!("chat:{PARENT}"), &format!("chat:{CHILD}")],
                        || async {},
                    ),
                )
                .await
                .expect("receipt waiting does not hold either chat lock");
                assert_eq!(
                    *f.harness.turns.waits.borrow(),
                    [(CHILD.to_owned(), TURN.to_owned())]
                );
                f.harness.enabled.set(false);
                let other = f.harness.accept("unrelated-turn").await;
                f.harness
                    .finish(
                        &other,
                        "unrelated-turn",
                        Some("Unrelated result"),
                        CommandTerminalStatus::Finished,
                        None,
                    )
                    .await;
                assert_eq!(f.harness.probe.delivered.borrow().len(), 1);
                let answer = "First answer.\n\nSecond answer.";
                f.finish(0, answer).await;
                f.settle().await;
                let deliveries = f.harness.probe.delivered.borrow();
                assert_eq!(deliveries.len(), 2);
                assert_eq!(deliveries[1]["status"], "completed");
                assert_eq!(
                    deliveries[1]["output"],
                    json!({
                        "availability": "available", "completeness": "complete", "text": answer,
                    })
                );
                let notices = f.harness.probe.notices.borrow();
                assert_eq!(notices.len(), 2);
                assert_eq!(notices[0]["status"], "accepted");
                assert_eq!(notices[1]["status"], "completed");
                assert!(f.harness.probe.notice_content.borrow()[1].contains(answer));
            }
        })
        .await;
}

#[tokio::test]
async fn async_requests_register_no_waiter_and_repeated_refs_do_not_deduplicate_admission() {
    LocalSet::new()
        .run_until(async {
            for mode in MODES {
                let f = ControllerHarness::open(mode).await;
                f.request(mode, true, 3);
                f.harness.delivered(1).await;
                f.finish(0, "First synthetic answer.").await;
                f.request(mode, true, 5);
                f.settle().await;
                let records = f.admissions.records.borrow();
                assert_eq!(records.len(), 2);
                assert_ne!(records[0].client_request_id, records[1].client_request_id);
                assert!(f.harness.turns.waits.borrow().is_empty());
                let notices = f.harness.probe.notices.borrow();
                assert_eq!(notices.len(), 2);
                for (notice, ordinal) in notices.iter().zip([3, 5]) {
                    assert_eq!(notice["ref"], "task");
                    assert_eq!(notice["status"], "accepted");
                    assert_eq!(notice["requestOrdinal"], ordinal);
                }
            }
        })
        .await;
}

#[tokio::test]
async fn starts_an_accepted_child_after_a_parent_view_read_fails() {
    LocalSet::new()
        .run_until(async {
            for is_async in [false, true] {
                let f = ControllerHarness::open(MODES[0]).await;
                let probe = f.harness.probe.clone();
                f.admissions
                    .after_admission
                    .set(Some(Box::new(move || probe.fail_view.set(true))));
                let opened = f.observe_gate();
                f.request(MODES[0], is_async, 3);
                let gate = timeout(WAIT, opened).await.unwrap().unwrap();
                assert!(gate.locks_released);
                assert_eq!(gate.wait_count, usize::from(!is_async));
                assert_eq!(gate.notice_count, 0);
                f.start.shutdown();
                f.settle().await;
                assert_eq!(f.admissions.opened.get(), 1);
                assert_eq!(f.admissions.records.borrow().len(), 1);
                assert!(f.harness.probe.notices.borrow().is_empty());
                assert!(f.harness.probe.delivered.borrow().is_empty());
            }
        })
        .await;
}

#[tokio::test]
async fn records_acceptance_releases_locks_and_captures_the_receipt_before_fast_child_eviction() {
    LocalSet::new()
        .run_until(async {
            let f = ControllerHarness::open(MODES[0]).await;
            let opened = f.observe_gate();
            let (release, held) = oneshot::channel();
            f.harness.probe.hold_acknowledgment.set(Some(held));
            f.request(MODES[0], false, 3);
            let gate = timeout(WAIT, opened).await.unwrap().unwrap();
            assert!(gate.locks_released);
            assert_eq!(gate.wait_count, 1);
            assert_eq!(gate.notice_count, 1);
            assert_eq!(f.harness.probe.notices.borrow()[0]["status"], "accepted");
            f.harness.delivered(1).await;
            f.finish(0, "Immediate child result.").await;
            let other = f.harness.accept("evicting-turn").await;
            f.harness
                .finish(
                    &other,
                    "evicting-turn",
                    None,
                    CommandTerminalStatus::Finished,
                    None,
                )
                .await;
            assert!(
                f.harness
                    .turns
                    .ledger
                    .get_turn_record(CHILD, TURN)
                    .await
                    .is_none()
            );
            assert_eq!(f.harness.probe.delivered.borrow().len(), 1);
            release.send(()).unwrap();
            f.settle().await;
            let deliveries = f.harness.probe.delivered.borrow();
            assert_eq!(deliveries.len(), 2);
            assert_eq!(deliveries[0]["status"], "accepted");
            assert_eq!(deliveries[1]["status"], "completed");
            assert_eq!(deliveries[1]["output"]["text"], "Immediate child result.");
        })
        .await;
}

#[tokio::test]
async fn opens_the_accepted_gate_even_if_parent_reporting_is_cancelled() {
    LocalSet::new()
        .run_until(async {
            for discard in [false, true] {
                let f = ControllerHarness::open(MODES[0]).await;
                let start = f.start.clone();
                let probe = f.harness.probe.clone();
                f.admissions.after_admission.set(Some(Box::new(move || {
                    if discard {
                        start.discard_source(PARENT);
                    } else {
                        probe
                            .view
                            .replace(Some(transcript_view_id("replacement-view").unwrap()));
                    }
                })));
                let opened = f.observe_gate();
                f.request(MODES[0], false, 3);
                let gate = timeout(WAIT, opened).await.unwrap().unwrap();
                assert!(gate.locks_released);
                assert_eq!(gate.notice_count, 0);
                f.start.shutdown();
                f.settle().await;
                assert_eq!(f.admissions.records.borrow().len(), 1);
                assert_eq!(f.admissions.opened.get(), 1);
                assert!(f.harness.probe.notices.borrow().is_empty());
                assert!(f.harness.probe.delivered.borrow().is_empty());
            }
        })
        .await;
}

#[tokio::test]
async fn captures_a_fast_child_and_survives_held_failed_acknowledgment_plus_receipt_removal() {
    LocalSet::new()
        .run_until(async {
            for mode in MODES {
                let f = Harness::new();
                let child = f.accept(TURN).await;
                f.finish(
                    &child,
                    TURN,
                    Some("Synthetic captured result."),
                    CommandTerminalStatus::Finished,
                    None,
                )
                .await;
                let (release, held) = oneshot::channel();
                f.probe.hold_acknowledgment.set(Some(held));
                f.launch(mode);
                f.acknowledged().await;
                let later = f.accept("later").await;
                f.finish(&later, "later", None, CommandTerminalStatus::Finished, None)
                    .await;
                assert!(f.turns.ledger.get_turn_record(CHILD, TURN).await.is_none());
                assert_eq!(f.probe.notices.borrow()[0]["status"], "accepted");
                assert_eq!(f.probe.notices.borrow().len(), 1);
                release.send(()).unwrap();
                f.drain().await;
                let delivered = f.probe.delivered.borrow();
                assert_eq!(delivered.len(), 2);
                assert_eq!(delivered[0]["status"], "accepted");
                assert_eq!(delivered[1]["status"], "completed");
                assert_eq!(delivered[1]["output"]["text"], "Synthetic captured result.");
            }
        })
        .await;
}

#[tokio::test]
async fn failed_admission_notice_does_not_suppress_the_independent_completion() {
    LocalSet::new()
        .run_until(async {
            for mode in MODES {
                let f = Harness::new();
                let child = f.accept(TURN).await;
                f.probe.fail_notice.set(true);
                f.launch(mode);
                tokio::time::timeout(Duration::from_secs(5), f.turns.observing.cancelled())
                    .await
                    .expect("completion waiter is installed even without admission notice");
                f.finish(
                    &child,
                    TURN,
                    Some("Synthetic completion."),
                    CommandTerminalStatus::Finished,
                    None,
                )
                .await;
                f.drain().await;
                let delivered = f.probe.delivered.borrow();
                assert_eq!(delivered.len(), 1);
                assert_eq!(delivered[0]["status"], "completed");
                assert_eq!(delivered[0]["output"]["text"], "Synthetic completion.");
            }
        })
        .await;
}

#[tokio::test]
async fn cancels_reporting_never_child_work() {
    LocalSet::new()
        .run_until(async {
            for mode in MODES {
                for fence in ["discard", "shutdown", "replace", "delete"] {
                    let f = Harness::new();
                    let child = f.accept(TURN).await;
                    f.launch(mode);
                    f.acknowledged().await;
                    let signal = f.turns.signal.borrow().clone().unwrap();
                    match fence {
                        "replace" => {
                            f.probe.view.replace(Some(
                                transcript_view_id("00000000-0000-4000-8000-000000000002").unwrap(),
                            ));
                        }
                        "delete" => f.source_exists.set(false),
                        _ => {}
                    }
                    if fence == "shutdown" {
                        f.replies.replies().shutdown();
                    } else {
                        f.replies.replies().discard_source(PARENT);
                    }
                    assert!(signal.is_cancelled(), "{fence}");
                    f.finish(
                        &child,
                        TURN,
                        Some("Synthetic retained child result."),
                        CommandTerminalStatus::Finished,
                        None,
                    )
                    .await;
                    if fence == "shutdown" {
                        f.launch(mode);
                    }
                    f.drain().await;
                    assert_eq!(f.probe.notices.borrow().len(), 1, "{fence}");
                    assert_eq!(f.probe.delivered.borrow().len(), 1, "{fence}");
                    assert!(
                        f.turns
                            .ledger
                            .get_turn_record(CHILD, TURN)
                            .await
                            .unwrap()
                            .public_terminal_at()
                            .is_some()
                    );
                }
            }
        })
        .await;
}

#[tokio::test]
async fn reports_public_failed_and_interrupted_receipts_without_partial_output() {
    LocalSet::new()
        .run_until(async {
            for mode in MODES {
                for (status, interruption, expected) in [
                    (CommandTerminalStatus::Failed, None, "failed"),
                    (
                        CommandTerminalStatus::Finished,
                        Some(InterruptionReason::UserStop),
                        "interrupted",
                    ),
                    (
                        CommandTerminalStatus::Finished,
                        Some(InterruptionReason::ChatDeleted),
                        "interrupted",
                    ),
                ] {
                    let f = Harness::new();
                    let child = f.accept(TURN).await;
                    f.launch(mode);
                    f.acknowledged().await;
                    f.finish(
                        &child,
                        TURN,
                        Some("Synthetic partial output."),
                        status,
                        interruption,
                    )
                    .await;
                    f.drain().await;
                    let delivered = f.probe.delivered.borrow();
                    assert_eq!(delivered.len(), 2);
                    assert_eq!(delivered[1]["status"], expected);
                    assert_eq!(
                        delivered[1]["output"],
                        json!({"availability":"unavailable","reason":"no-final-response"})
                    );
                }
            }
        })
        .await;
}

#[tokio::test]
async fn preserves_empty_versus_missing_final_responses() {
    LocalSet::new()
        .run_until(async {
            for mode in MODES {
                for (output, expected) in [
                    (
                        Some(""),
                        json!({"availability":"available","completeness":"complete","text":""}),
                    ),
                    (
                        None,
                        json!({"availability":"unavailable","reason":"no-final-response"}),
                    ),
                ] {
                    let f = Harness::new();
                    let child = f.accept(TURN).await;
                    f.launch(mode);
                    f.acknowledged().await;
                    f.finish(&child, TURN, output, CommandTerminalStatus::Finished, None)
                        .await;
                    f.drain().await;
                    let delivered = f.probe.delivered.borrow();
                    assert_eq!(delivered.len(), 2);
                    assert_eq!(delivered[1]["status"], "completed");
                    assert_eq!(delivered[1]["output"], expected);
                }
            }
        })
        .await;
}
