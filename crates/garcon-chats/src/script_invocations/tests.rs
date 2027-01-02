use garcon_contract::script_result::MAX_SCRIPT_DIAGNOSTIC_BYTES;
use std::path::PathBuf;

use garcon_base::json_file_store::testing::fail_directory_sync;
use garcon_contract::{
    script::{ScriptObject, ScriptValue},
    script_result::ScriptResultStatus,
};
use garcon_interface::errors::{AgentCallError, AgentDeliveryOutcome};
use garcon_ledger::{
    contracts::transcript_view_id,
    store::{InitializeViewInput, TranscriptLedgerStore, TranscriptLedgerStoreOptions},
};
use tokio::{sync::Notify, task::LocalSet};

use super::*;

#[tokio::test(start_paused = true)]
async fn only_recorded_approval_time_extends_the_effect_and_state_deadline() {
    let start = Instant::now();
    let budget = ScriptBudget::new(start + INVOCATION_TIMEOUT);
    tokio::time::advance(Duration::from_secs(3)).await;
    let broker_started = Instant::now();
    tokio::time::advance(Duration::from_secs(43200)).await;
    budget.exclude_approval_wait(broker_started.elapsed());
    tokio::time::advance(Duration::from_secs(6)).await;
    assert_eq!(budget.deadline() - Instant::now(), Duration::from_secs(11));
}

#[derive(Default)]
struct Fake {
    requests: RefCell<Vec<(String, ScriptStepRequest)>>,
    replies: RefCell<VecDeque<ScriptStepReply>>,
    results: RefCell<Vec<(u64, ScriptResultEnvelope)>>,
    finished_with_current_disclosures: RefCell<Vec<bool>>,
    next: Notify,
    pause: Cell<bool>,
    unavailable_on_step: Cell<Option<usize>>,
    step_timed_out: Cell<bool>,
    busy_after: Cell<Option<(usize, AgentDeliveryOutcome)>>,
    stale: Cell<bool>,
    gate: Notify,
    signal: RefCell<Option<CancellationToken>>,
    host_outcomes: RefCell<VecDeque<ScriptHostOutcome>>,
    calls: Cell<usize>,
    deny_chat_id: Cell<bool>,
    finish_gate: RefCell<Option<Rc<Notify>>>,
    chat_data: Cell<bool>,
    host_approval_wait: Cell<Duration>,
    approval_summary: RefCell<Option<String>>,
    legacy_calls: RefCell<Vec<u64>>,
}

#[async_trait(?Send)]
impl ScriptInvocationPorts for Fake {
    fn is_current(&self, _origin: &ScriptInvocationOrigin) -> bool {
        !self.stale.get()
    }

    fn allows_chat_id(&self, _origin: &ScriptInvocationOrigin) -> bool {
        !self.deny_chat_id.get()
    }

    fn pending_approval_summary(&self, _chat: &str) -> Option<String> {
        self.approval_summary.borrow().clone()
    }

    fn allows_chat_data(&self, _origin: &ScriptInvocationOrigin) -> bool {
        self.chat_data.get()
    }

    async fn call(&self, request: ScriptHostRequest<'_>) -> ScriptHostOutcome {
        self.calls.set(self.calls.get() + 1);
        let pending = self.host_approval_wait.get();
        if !pending.is_zero() {
            tokio::time::advance(pending).await;
            request.budget.exclude_approval_wait(pending);
        }
        if let Err(error) = request.save_chat_data().await {
            return ScriptHostOutcome {
                answer: Err(error),
                ..ScriptHostOutcome::disabled()
            };
        }
        self.host_outcomes
            .borrow_mut()
            .pop_front()
            .unwrap_or_else(ScriptHostOutcome::disabled)
    }

    async fn legacy(
        &self,
        invocation: &ScriptInvocation,
        _: garcon_contract::garcon_commands::GarconEdgeCommand,
        _: &ScriptBudget,
        _: &CancellationToken,
    ) -> ExecutorResult<()> {
        self.legacy_calls.borrow_mut().push(invocation.ordinal);
        self.next.notify_one();
        if self.pause.get() {
            self.gate.notified().await;
        }
        Ok(())
    }

    async fn step(
        &self,
        origin: &ScriptInvocationOrigin,
        request: ScriptStepRequest,
        options: ExecutorCallOptions,
    ) -> ExecutorResult<ScriptStepReply> {
        self.requests
            .borrow_mut()
            .push((origin.scope.executor_id.clone(), request));
        self.signal.replace(options.signal);
        self.next.notify_one();
        if let Some((capacity, outcome)) = self.busy_after.get()
            && self.requests.borrow().len() > capacity
        {
            return Err(AgentCallError::with_code(
                outcome,
                "Executor busy",
                AgentIntegrationErrorCode::EXECUTOR_BUSY,
            )
            .into());
        }
        if self.pause.get() {
            self.gate.notified().await;
        }
        if self.unavailable_on_step.get() == Some(self.requests.borrow().len()) {
            return Err(if self.step_timed_out.get() {
                AgentCallError::with_code(
                    AgentDeliveryOutcome::Rejected,
                    "Script step timed out",
                    AgentIntegrationErrorCode::TIMEOUT,
                )
                .into()
            } else {
                "Script evaluator unavailable".into()
            });
        }
        Ok(self
            .replies
            .borrow_mut()
            .pop_front()
            .expect("scripted step"))
    }

    async fn finish(
        &self,
        invocation: &ScriptInvocation,
        result: ScriptResultEnvelope,
        _denial_cause: Option<garcon_contract::script_permissions::DenialCause>,
        disclosures: Vec<ScriptDisclosureGuard>,
        _signal: &CancellationToken,
    ) -> ExecutorResult<()> {
        self.finished_with_current_disclosures
            .borrow_mut()
            .push(disclosures.iter().all(|guard| guard()));
        self.results.borrow_mut().push((invocation.ordinal, result));
        self.next.notify_one();
        let gate = self.finish_gate.take();
        if let Some(gate) = gate {
            gate.notified().await;
        }
        Ok(())
    }
}

struct ChatDataFixture {
    ledger: Rc<TranscriptLedgerStore>,
    state: Rc<ScriptStateStore>,
    origin: ScriptInvocationOrigin,
    path: PathBuf,
    _root: tempfile::TempDir,
}

impl ChatDataFixture {
    async fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let ledger = Rc::new(
            TranscriptLedgerStore::new_managed(
                root.path().to_str().unwrap(),
                TranscriptLedgerStoreOptions::default(),
            )
            .unwrap(),
        );
        let mut origin = origin("synthetic-run");
        let chat = origin.ledger_key.chat_id();
        let pin = ledger.pin_chat_for_test(chat).await.unwrap();
        origin.ledger_key = ledger.capture_chat_key(chat).unwrap();
        origin.view_id = ledger
            .initialize_current_view(
                origin.ledger_key.chat_id(),
                InitializeViewInput {
                    view_id: Some(origin.view_id.clone()),
                    content_start_ordinal: 1,
                    rows: &[],
                },
            )
            .unwrap()
            .view_id;
        let path = ledger
            .directory_for_pin(&origin.ledger_key, &pin)
            .unwrap()
            .join("script_state.json");
        drop(pin);
        Self {
            state: ScriptStateStore::new(ledger.clone()),
            ledger,
            origin,
            path,
            _root: root,
        }
    }

    async fn close(&self, scripts: &ScriptInvocations) {
        scripts.shutdown();
        scripts.drain().await;
        self.ledger
            .delete_chat(&self.origin.ledger_key)
            .await
            .unwrap();
    }
}

#[derive(Default)]
struct UsageLog(RefCell<Vec<String>>);

impl Logger for UsageLog {
    fn debug(&self, _: &str) {}
    fn info(&self, line: &str) {
        self.0.borrow_mut().push(line.to_owned());
    }
    fn warn(&self, _: &str) {}
    fn error(&self, _: &str) {}
}

fn assert_failure(
    ports: &Fake,
    code: &str,
    phase: ScriptErrorPhase,
    status: ScriptResultStatus,
    chat_data: ScriptChatDataStatus,
) {
    let results = ports.results.borrow();
    let [(1, result)] = results.as_slice() else {
        panic!("expected one correlated invocation result");
    };
    let error = result
        .error
        .as_ref()
        .expect("the invocation reports a diagnostic");
    assert_eq!(error.code, code);
    assert_eq!(error.phase, phase);
    assert_eq!(result.status, status);
    assert_eq!(result.chat_data_status, chat_data);
    assert_eq!(result.value, ScriptReturn::Silent);
    assert_eq!(result.result_control().unwrap().effect_count, 0);
    assert!(result.to_agent_input().is_some());
}

#[tokio::test]
async fn corrupt_chat_data_refuses_invocation_before_worker_or_host_access() {
    LocalSet::new()
        .run_until(async {
            let fixture = ChatDataFixture::new().await;
            let corrupt = b"{";
            std::fs::write(&fixture.path, corrupt).unwrap();
            let ports = Rc::new(Fake::default());
            ports.chat_data.set(true);
            let log = Rc::new(UsageLog::default());
            let scripts = ScriptInvocations::with_usage(
                ports.clone(),
                Some(fixture.state.clone()),
                Rc::new(ScriptUsage::with_logger(log.clone())),
            );
            assert!(scripts.enqueue(&fixture.origin, 1, "", Ok("chat_data['saved'] = True")));
            wait_for(&ports, || !ports.results.borrow().is_empty()).await;
            assert_failure(
                &ports,
                "CHAT_DATA_CORRUPT",
                ScriptErrorPhase::ChatData,
                ScriptResultStatus::Error,
                ScriptChatDataStatus::Discarded,
            );
            assert!(ports.requests.borrow().is_empty());
            assert_eq!(ports.calls.get(), 0);
            assert_eq!(std::fs::read(&fixture.path).unwrap(), corrupt);
            assert!(
                log.0
                    .borrow()
                    .iter()
                    .any(|line| line == "chat_data_failure kind=Load count=1")
            );
            fixture.close(&scripts).await;
        })
        .await;
}

#[tokio::test]
async fn chat_data_commit_reports_conflict_or_unknown_without_replaying_the_script() {
    LocalSet::new().run_until(async {
        for conflict in [true, false] {
            let fixture = ChatDataFixture::new().await;
            let key = &fixture.origin.ledger_key;
            let view = &fixture.origin.view_id;
            let ports = Rc::new(Fake::default());
            ports.chat_data.set(true);
            ports.pause.set(true);
            let proposed = ScriptObject::from([("saved".into(), ScriptValue::Bool(true))]);
            let concurrent = ScriptObject::from([("other".into(), ScriptValue::Bool(true))]);
            ports.replies.borrow_mut().push_back(ScriptStepReply::Done {
                result: ScriptReturn::Value(ScriptValue::Bool(true)),
                chat_data: Some(proposed.clone()),
            });
            let log = Rc::new(UsageLog::default());
            let scripts = ScriptInvocations::with_usage(ports.clone(), Some(fixture.state.clone()), Rc::new(ScriptUsage::with_logger(log.clone())));
            assert!(scripts.enqueue(&fixture.origin, 1, "", Ok("chat_data['saved'] = True; return True")));
            wait_for(&ports, || ports.requests.borrow().len() == 1).await;
            assert!(matches!(&ports.requests.borrow()[0].1.profile, ScriptProfile::Interactive { chat_data: Some(data), .. } if data.is_empty()));
            let sync_fault = if conflict {
                let initial = fixture.state.load(key, view).await.unwrap();
                assert_eq!(fixture.state.commit(key, view, &initial, concurrent.clone(), Rc::new(|| true)).await.unwrap().revision, 1);
                None
            } else {
                Some(fail_directory_sync(fixture.path.parent().unwrap()))
            };
            ports.gate.notify_one();
            wait_for(&ports, || !ports.results.borrow().is_empty()).await;
            drop(sync_fault);
            let (code, status, chat_data, usage, saved) = if conflict {
                ("CHAT_DATA_CONFLICT", ScriptResultStatus::Error, ScriptChatDataStatus::Conflict, "CommitConflict", concurrent)
            } else {
                ("CHAT_DATA_WRITE_UNKNOWN", ScriptResultStatus::Unknown, ScriptChatDataStatus::Unknown, "CommitUnknown", proposed)
            };
            assert_failure(&ports, code, ScriptErrorPhase::ChatData, status, chat_data);
            assert_eq!(ports.requests.borrow().len(), 1);
            assert_eq!(ports.calls.get(), 0);
            let snapshot = fixture.state.load(key, view).await.unwrap();
            assert_eq!(snapshot.revision, 1);
            assert_eq!(snapshot.data, saved);
            assert!(log.0.borrow().iter().any(|line| line == &format!("chat_data_failure kind={usage} count=1")));
            fixture.close(&scripts).await;
        }
    }).await;
}

#[tokio::test]
async fn denied_chat_id_does_not_send_an_answer_or_dispatch_a_host_call() {
    LocalSet::new()
        .run_until(async {
            let ports = Rc::new(Fake::default());
            ports.deny_chat_id.set(true);
            ports.replies.borrow_mut().push_back(ScriptStepReply::Need {
                chat_data: None,
                index: 0,
                call: ScriptCall::ChatId,
            });
            let log = Rc::new(UsageLog::default());
            let scripts = ScriptInvocations::with_usage(
                ports.clone(),
                None,
                Rc::new(ScriptUsage::with_logger(log.clone())),
            );
            let origin = origin("synthetic-run");
            assert!(scripts.enqueue(&origin, 1, "", Ok("return chat_id()")));
            wait_for(&ports, || !ports.results.borrow().is_empty()).await;
            assert_failure(
                &ports,
                "PERMISSION_DENIED",
                ScriptErrorPhase::Host,
                ScriptResultStatus::Error,
                ScriptChatDataStatus::Unchanged,
            );
            {
                let results = ports.results.borrow();
                let error = results[0].1.error.as_ref().unwrap();
                assert_eq!(error.call_index, Some(0));
                assert_eq!(error.function.as_deref(), Some("chat_id"));
                assert!(
                    !results[0]
                        .1
                        .to_agent_input()
                        .unwrap()
                        .contains(origin.ledger_key.chat_id())
                );
            }
            assert_eq!(ports.requests.borrow().len(), 1);
            assert!(ports.requests.borrow()[0].1.answers.is_empty());
            assert_eq!(ports.calls.get(), 0);
            assert!(log.0.borrow().iter().any(|line| {
                line.starts_with("operation mode=Python family=ChatId ")
                    && line.contains("denied: 1")
            }));
            scripts.shutdown();
            scripts.drain().await;
        })
        .await;
}

#[tokio::test]
async fn sixteen_large_reads_replay_and_commit() {
    large_read_replay(false).await;
}

#[tokio::test]
async fn over_budget_reads_discard_chat_data_before_the_next_step() {
    large_read_replay(true).await;
}

async fn large_read_replay(over_budget: bool) {
    use garcon_contract::{
        chat_id::ChatId,
        chat_types::{AssistantMessage, ChatMessage},
        chat_view::TranscriptMessage,
        workspace_reads::{ReadChatRequest, ReadChatWindow},
    };

    LocalSet::new()
        .run_until(async {
            let fixture = ChatDataFixture::new().await;
            let ports = Rc::new(Fake::default());
            ports.chat_data.set(true);
            let chat_id: ChatId = fixture.origin.ledger_key.chat_id().parse().unwrap();
            let view_id = fixture.origin.view_id.to_string();
            let source = concat!(
                "chat_data['saved'] = True\n",
                "for i in range(1, 17): read_chat('1796000000000001', ordinal=i)\n",
                "return True"
            );
            let mut answers = Vec::new();
            for index in 0..16u32 {
                let ordinal = u64::from(index + 1);
                let read = ReadChatRequest {
                    text_limit: None,
                    chat_id: chat_id.clone(),
                    ordinal: Some(ordinal),
                    before: 0,
                    after: 0,
                    limit: None,
                    include_errors: false,
                    included_categories: Vec::new(),
                    transcript_view_id: None,
                };
                let mut window = ReadChatWindow {
                    chat_id: chat_id.clone(),
                    transcript_view_id: view_id.clone(),
                    messages: vec![garcon_contract::workspace_reads::ReadChatRow {
                        text_truncated: false,
                        entry: TranscriptMessage {
                            ordinal: garcon_js::Number(ordinal as f64),
                            message: ChatMessage::Assistant(AssistantMessage {
                                timestamp: "2030-01-01T00:00:00Z".into(),
                                content: String::new(),
                                questions: None,
                            }),
                        },
                    }],
                    truncated: false,
                };
                let call = ScriptCall::ReadChat(read.clone());
                let empty = ScriptAnswer {
                    index,
                    call_digest: call.digest().unwrap(),
                    outcome: ScriptOutcome::Success(ScriptCallResult::ReadChat(window.clone())),
                };
                let length = if index == 15 {
                    SCRIPT_MAX_PREFIX_BYTES + usize::from(over_budget)
                        - script_encoded_len(&answers, SCRIPT_MAX_PREFIX_BYTES).unwrap()
                        - 1
                        - script_encoded_len(&empty, SCRIPT_MAX_VALUE_BYTES).unwrap()
                } else {
                    SCRIPT_MAX_VALUE_BYTES - script_encoded_len(&empty.outcome, SCRIPT_MAX_VALUE_BYTES).unwrap()
                };
                let ChatMessage::Assistant(message) = &mut window.messages[0].entry.message else {
                    unreachable!()
                };
                message.content = "x".repeat(length);
                assert!(window.matches_request(&read));
                assert!(call.is_valid());
                let result = ScriptCallResult::ReadChat(window);
                let outcome = ScriptOutcome::Success(result.clone());
                assert!(script_fits_encoded(&outcome, SCRIPT_MAX_VALUE_BYTES));
                answers.push(ScriptAnswer { outcome, ..empty });
                ports.replies.borrow_mut().push_back(ScriptStepReply::Need {
                    chat_data: None,
                    index,
                    call,
                });
                ports
                    .host_outcomes
                    .borrow_mut()
                    .push_back(ScriptHostOutcome {
                        answer: Ok(result),
                        effect: None,
                        disclosure: None,
                        after_result: None,
                    });
            }
            ports.replies.borrow_mut().push_back(ScriptStepReply::Done {
                result: ScriptReturn::Value(ScriptValue::Bool(true)),
                chat_data: Some(ScriptObject::from([(
                    "saved".into(),
                    ScriptValue::Bool(true),
                )])),
            });
            assert!(script_fits_encoded(&answers[..15], SCRIPT_MAX_PREFIX_BYTES));
            assert_eq!(
                script_encoded_len(&answers, SCRIPT_MAX_PREFIX_BYTES + 1),
                Some(SCRIPT_MAX_PREFIX_BYTES + usize::from(over_budget))
            );
            assert!(script_fits_encoded(
                &ScriptStepRequest {
                    libraries: vec![],
                    version: SCRIPT_VERSION,
                    source: source.into(),
                    profile: ScriptProfile::Interactive {
                        chat_data: Some(ScriptObject::new()),
                        args: None,
                    },
                    answers: answers.clone(),
                },
                SCRIPT_MAX_STEP_BYTES
            ));

            let scripts =
                ScriptInvocations::with_chat_data(ports.clone(), Some(fixture.state.clone()));
            assert!(scripts.enqueue(&fixture.origin, 1, "", Ok(source)));
            wait_for(&ports, || !ports.results.borrow().is_empty()).await;
            if over_budget {
                assert_eq!(
                    ports.results.borrow()[0].1.error.as_ref().unwrap().message,
                    "Call answers exceed 1 MiB. Request smaller pages or split the work across blocks."
                );
                assert_failure(
                    &ports,
                    "SCRIPT_TOO_LARGE",
                    ScriptErrorPhase::Limit,
                    ScriptResultStatus::Error,
                    ScriptChatDataStatus::Discarded,
                );
            } else {
                assert_eq!(ports.results.borrow()[0].1.status, ScriptResultStatus::Ok);
            }
            {
                let requests = ports.requests.borrow();
                assert_eq!(requests.len(), if over_budget { 16 } else { 17 });
                for (index, (_, request)) in requests.iter().enumerate() {
                    assert_eq!(request.answers, answers[..index]);
                }
            }
            assert_eq!(ports.calls.get(), 16);
            assert!(ports.host_outcomes.borrow().is_empty());
            assert_eq!(ports.replies.borrow().len(), usize::from(over_budget));
            assert_eq!(fixture.path.exists(), !over_budget);
            fixture.close(&scripts).await;
        })
        .await;
}

#[tokio::test]
async fn revocation_during_a_step_blocks_the_next_host_call_using_that_answer() {
    check_revoked_answer(false).await;
}

#[tokio::test(start_paused = true)]
async fn revocation_during_executor_backoff_prevents_resending_the_answer() {
    check_revoked_answer(true).await;
}

async fn check_revoked_answer(busy: bool) {
    use garcon_contract::{
        chat_id::ChatId,
        script::{ScriptChatItem, ScriptChatListPage, ScriptChatReceipt, ScriptChildTarget},
    };

    LocalSet::new()
        .run_until(async {
            let fixture = ChatDataFixture::new().await;
            let ports = Rc::new(Fake::default());
            ports.chat_data.set(true);
            ports.pause.set(true);
            let child = ChatId::parse_str("1796000000000002").unwrap();
            let current = Rc::new(Cell::new(true));
            let answer = ScriptCallResult::ListChildChats(ScriptChatListPage {
                items: vec![ScriptChatItem {
                    reference: None,
                    chat_id: child.clone(),
                    executor_id: "remote-1".into(),
                    title: "Private fixture title".into(),
                    agent_id: "synthetic-provider".into(),
                    project_path: "/synthetic".into(),
                    phase: "idle".into(),
                    last_turn: None,
                    parent_chat_id: None,
                    model: None,
                    provider_id: None,
                    endpoint_id: None,
                    tags: Vec::new(),
                    created_at: None,
                    last_activity_at: None,
                    pinned: false,
                    unread: false,
                    archived: false,
                }],
                total: 1,
                next_offset: None,
            });
            ports.host_outcomes.borrow_mut().push_back(ScriptHostOutcome {
                answer: Ok(answer.clone()),
                effect: None,
                disclosure: Some(Rc::new({
                    let current = current.clone();
                    move || current.get()
                })),
                after_result: None,
            });
            ports.replies.borrow_mut().extend([
                ScriptStepReply::Need { chat_data: None, index: 0, call: ScriptCall::ListChildChats { limit: 10, offset: 0 } },
                ScriptStepReply::Need { chat_data: Some(ScriptObject::new()), index: 1, call: ScriptCall::StopChildChat(ScriptChildTarget { chat_id: child.clone() }) },
            ]);
            let scripts = ScriptInvocations::with_chat_data(ports.clone(), Some(fixture.state.clone()));
            assert!(scripts.enqueue(&fixture.origin, 1, "", Ok("roster = list_child_chats(limit=10); chat_data['child'] = roster['items'][0]['chat_id']; return stop_chat(chat_data['child'])")));
            wait_for(&ports, || ports.requests.borrow().len() == 1).await;
            if busy {
                ports.busy_after.set(Some((1, AgentDeliveryOutcome::NotDispatched)));
            }
            ports.gate.notify_one();
            wait_for(&ports, || ports.requests.borrow().len() == 2).await;
            assert_eq!(ports.requests.borrow()[1].1.answers[0].outcome, ScriptOutcome::Success(answer));
            ports.host_outcomes.borrow_mut().push_back(ScriptHostOutcome {
                answer: Ok(ScriptCallResult::StopChildChat(ScriptChatReceipt { chat_id: child.clone(), delivery: None })),
                effect: Some(ScriptEffect::StopChildChat { call_index: 1, status: ScriptEffectStatus::Accepted, chat_id: child.clone() }),
                disclosure: None,
                after_result: None,
            });
            current.set(false);
            ports.busy_after.set(None);
            assert!(ports.is_current(&fixture.origin));
            assert!(!fixture.origin.lifetime.is_cancelled());
            ports.gate.notify_one();

            wait_for(&ports, || !ports.results.borrow().is_empty()).await;
            assert_failure(&ports, "PERMISSION_DENIED", ScriptErrorPhase::Host, ScriptResultStatus::Error, ScriptChatDataStatus::Discarded);
            assert_eq!(*ports.finished_with_current_disclosures.borrow(), [false]);
            let result = ports.results.borrow()[0].1.to_agent_input().unwrap();
            assert!(!result.contains(child.as_str()));
            assert!(!result.contains("Private fixture title"));
            assert_eq!(ports.calls.get(), 1);
            assert_eq!(ports.host_outcomes.borrow().len(), 1);
            assert_eq!(ports.requests.borrow().len(), 2);
            assert!(!fixture.path.exists());
            fixture.close(&scripts).await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn simultaneous_chats_retry_only_undispatched_busy_steps() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let store = TranscriptLedgerStore::new_managed(
                root.path().to_str().unwrap(),
                TranscriptLedgerStoreOptions::default(),
            )
            .unwrap();
            let ports = Rc::new(Fake::default());
            ports
                .busy_after
                .set(Some((8, AgentDeliveryOutcome::NotDispatched)));
            ports.pause.set(true);
            let scripts = ScriptInvocations::new(ports.clone());
            for index in 0..12 {
                let mut chat = origin("run");
                chat.ledger_key = store
                    .register_chat_key(&format!("17960000000000{index:02}"))
                    .unwrap();
                ports
                    .replies
                    .borrow_mut()
                    .push_back(done(ScriptReturn::Value(ScriptValue::Bool(true))));
                assert!(scripts.enqueue(&chat, index + 1, "", Ok("return True")));
            }
            wait_for(&ports, || ports.requests.borrow().len() >= 12).await;
            ports.busy_after.set(None);
            ports.pause.set(false);
            ports.gate.notify_waiters();
            wait_for(&ports, || ports.results.borrow().len() == 12).await;
            assert_eq!(ports.requests.borrow().len(), 16);
            assert!(
                ports
                    .results
                    .borrow()
                    .iter()
                    .all(|(_, result)| result.status == ScriptResultStatus::Ok)
            );
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn busy_steps_respect_the_deadline_and_never_retry_uncertain_delivery() {
    LocalSet::new()
        .run_until(async {
            for (outcome, code, attempts) in [
                (AgentDeliveryOutcome::NotDispatched, "DEADLINE_EXCEEDED", 8),
                (AgentDeliveryOutcome::Unknown, "STEP_UNAVAILABLE", 1),
                (AgentDeliveryOutcome::Rejected, "STEP_UNAVAILABLE", 1),
            ] {
                let ports = Rc::new(Fake::default());
                ports.busy_after.set(Some((0, outcome)));
                let scripts = ScriptInvocations::new(ports.clone());
                assert!(scripts.enqueue(&origin("run"), 1, "", Ok("return 1")));
                wait_for(&ports, || !ports.requests.borrow().is_empty()).await;
                if outcome == AgentDeliveryOutcome::NotDispatched {
                    for (index, delay) in
                        [50, 100, 200, 400, 800, 1000, 1000].into_iter().enumerate()
                    {
                        let before = Instant::now();
                        wait_for(&ports, || ports.requests.borrow().len() == index + 2).await;
                        assert_eq!(before.elapsed(), Duration::from_millis(delay));
                    }
                }
                tokio::time::advance(STEP_TIMEOUT).await;
                wait_for(&ports, || !ports.results.borrow().is_empty()).await;
                assert_eq!(
                    ports.results.borrow()[0].1.error.as_ref().unwrap().code,
                    code
                );
                assert_eq!(ports.requests.borrow().len(), attempts);
            }
        })
        .await;
}

#[tokio::test]
async fn a_step_timeout_differs_from_an_unavailable_executor() {
    LocalSet::new()
        .run_until(async {
            for (timed_out, code) in [(true, "DEADLINE_EXCEEDED"), (false, "STEP_UNAVAILABLE")] {
                let ports = Rc::new(Fake::default());
                ports.unavailable_on_step.set(Some(1));
                ports.step_timed_out.set(timed_out);
                let scripts = ScriptInvocations::new(ports.clone());
                assert!(scripts.enqueue(&origin("run"), 1, "", Ok("return 1")));
                wait_for(&ports, || ports.results.borrow().len() == 1).await;
                assert_eq!(
                    ports.results.borrow()[0].1.error.as_ref().unwrap().code,
                    code
                );
            }
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn worker_loss_after_approval_preserves_evidence_without_replaying_the_call() {
    use garcon_contract::script::{ScriptChatReceipt, ScriptChildTarget};

    LocalSet::new()
        .run_until(async {
            let fixture = ChatDataFixture::new().await;
            let ports = Rc::new(Fake::default());
            ports.chat_data.set(true);
            ports.host_approval_wait.set(Duration::from_secs(45));
            ports.unavailable_on_step.set(Some(2));
            let child = garcon_contract::chat_id::ChatId::parse_str("1796000000000002").unwrap();
            ports.replies.borrow_mut().push_back(ScriptStepReply::Need {
                chat_data: Some(ScriptObject::from([(
                    "saved".into(),
                    ScriptValue::Bool(true),
                )])),
                index: 0,
                call: ScriptCall::StopChildChat(ScriptChildTarget {
                    chat_id: child.clone(),
                }),
            });
            ports
                .host_outcomes
                .borrow_mut()
                .push_back(ScriptHostOutcome {
                    answer: Ok(ScriptCallResult::StopChildChat(ScriptChatReceipt {
                        chat_id: child.clone(),
                        delivery: None,
                    })),
                    effect: Some(ScriptEffect::StopChildChat {
                        call_index: 0,
                        status: ScriptEffectStatus::Accepted,
                        chat_id: child,
                    }),
                    disclosure: None,
                    after_result: None,
                });
            let scripts =
                ScriptInvocations::with_chat_data(ports.clone(), Some(fixture.state.clone()));
            assert!(scripts.enqueue(
                &fixture.origin,
                1,
                "",
                Ok("chat_data['saved'] = True; return stop_chat('1796000000000002')")
            ));
            while ports.results.borrow().is_empty() {
                ports.next.notified().await;
            }
            assert_eq!(ports.calls.get(), 1);
            assert_eq!(ports.requests.borrow().len(), 2);
            assert_eq!(ports.requests.borrow()[1].1.answers.len(), 1);
            {
                let results = ports.results.borrow();
                let [(1, result)] = results.as_slice() else {
                    panic!("expected one result")
                };
                assert_eq!(result.error.as_ref().unwrap().code, "STEP_UNAVAILABLE");
                assert_eq!(result.chat_data_status, ScriptChatDataStatus::PartlySaved);
                assert_eq!(result.result_control().unwrap().effect_count, 1);
            }
            let saved = fixture
                .state
                .load(&fixture.origin.ledger_key, &fixture.origin.view_id)
                .await
                .unwrap();
            assert_eq!(saved.data["saved"], ScriptValue::Bool(true));
            fixture.close(&scripts).await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn approval_longer_than_the_initial_budget_still_commits_the_state() {
    use garcon_contract::script::ScriptChildTarget;
    LocalSet::new()
        .run_until(async {
            let fixture = ChatDataFixture::new().await;
            let ports = Rc::new(Fake::default());
            ports.chat_data.set(true);
            ports.host_approval_wait.set(Duration::from_secs(45));
            let child = garcon_contract::chat_id::ChatId::parse_str("1796000000000002").unwrap();
            ports
                .host_outcomes
                .borrow_mut()
                .push_back(ScriptHostOutcome {
                    answer: Ok(ScriptCallResult::StopChildChat(
                        garcon_contract::script::ScriptChatReceipt {
                            chat_id: child.clone(),
                            delivery: None,
                        },
                    )),
                    effect: None,
                    disclosure: None,
                    after_result: None,
                });
            let data = ScriptObject::from([("saved".into(), ScriptValue::Bool(true))]);
            ports.replies.borrow_mut().extend([
                ScriptStepReply::Need {
                    chat_data: Some(ScriptObject::new()),
                    index: 0,
                    call: ScriptCall::StopChildChat(ScriptChildTarget { chat_id: child }),
                },
                ScriptStepReply::Done {
                    result: ScriptReturn::Silent,
                    chat_data: Some(data.clone()),
                },
            ]);
            let scripts =
                ScriptInvocations::with_chat_data(ports.clone(), Some(fixture.state.clone()));
            assert!(scripts.enqueue(&fixture.origin, 1, "", Ok("chat_data['saved'] = True")));
            while ports.results.borrow().is_empty() {
                ports.next.notified().await;
            }
            assert_eq!(ports.results.borrow()[0].1.status, ScriptResultStatus::Ok);
            let saved = fixture
                .state
                .load(&fixture.origin.ledger_key, &fixture.origin.view_id)
                .await
                .unwrap();
            assert_eq!(saved.revision, 1);
            assert_eq!(saved.data, data);
            fixture.close(&scripts).await;
        })
        .await;
}

#[test]
fn full_run_of_max_recipient_message_receipts_fits_the_reserved_budget() {
    use garcon_contract::{
        chat_id::chat_id_from_epoch_microseconds,
        garcon_commands::MAX_GARCON_MESSAGE_RECIPIENTS,
        script_result::{ScriptEffectStatus, ScriptMessageEffect},
        transcript_notice_details::{InterAgentMessageFailureReason, InterAgentMessageResult},
    };
    let mut effects = Vec::new();
    for index in 0..SCRIPT_MAX_CALLS {
        let recipients = (0..MAX_GARCON_MESSAGE_RECIPIENTS)
            .map(|offset| {
                ScriptMessageEffect::from(InterAgentMessageResult::Failed {
                    chat_id: chat_id_from_epoch_microseconds(1796000000000001 + offset as u64)
                        .unwrap(),
                    reason: InterAgentMessageFailureReason::ServerShuttingDown,
                })
            })
            .collect();
        let effect = ScriptEffect::SendMessage {
            call_index: index as u32,
            status: ScriptEffectStatus::Rejected,
            recipients,
        };
        assert!(script_fits_encoded(&effect, MAX_EFFECT_BYTES_PER_CALL));
        effects.push(effect);
    }
    let view = "41a9eae5-d032-4acd-97d9-411408afc8ae".into();
    let result = ScriptResultEnvelope::failure(
        view,
        1,
        diagnostic(
            ScriptErrorPhase::Host,
            "DELIVERY_REFUSED",
            "Message refused.",
        ),
        ScriptChatDataStatus::Unchanged,
    )
    .with_effects(effects);
    assert!(result.to_agent_input().is_some());
}

#[tokio::test]
async fn early_child_evidence_waits_until_parent_result_delivery_settles() {
    use garcon_contract::{
        chat_id::ChatId,
        script::{ScriptChatReceipt, ScriptChildTarget},
        script_result::ScriptEffectStatus,
    };
    LocalSet::new()
        .run_until(async {
            let ports = Rc::new(Fake::default());
            let target = ChatId::parse_str("1796000000000002").unwrap();
            let gate = Rc::new(Notify::new());
            ports.finish_gate.replace(Some(gate.clone()));
            let notified = Rc::new(Cell::new(false));
            ports
                .host_outcomes
                .borrow_mut()
                .push_back(ScriptHostOutcome {
                    answer: Ok(ScriptCallResult::StopChildChat(ScriptChatReceipt {
                        chat_id: target.clone(),
                        delivery: None,
                    })),
                    effect: Some(ScriptEffect::StopChildChat {
                        call_index: 0,
                        status: ScriptEffectStatus::Accepted,
                        chat_id: target.clone(),
                    }),
                    disclosure: None,
                    after_result: Some(Box::new({
                        let notified = notified.clone();
                        move || notified.set(true)
                    })),
                });
            ports.replies.borrow_mut().extend([
                ScriptStepReply::Need {
                    chat_data: None,
                    index: 0,
                    call: ScriptCall::StopChildChat(ScriptChildTarget { chat_id: target }),
                },
                done(ScriptReturn::Value(ScriptValue::Bool(true))),
            ]);
            let scripts = ScriptInvocations::new(ports.clone());
            assert!(scripts.enqueue(&origin("run"), 1, "", Ok("return True")));
            wait_for(&ports, || ports.results.borrow().len() == 1).await;
            assert!(!notified.get());
            gate.notify_one();
            scripts.tasks.close();
            scripts.drain().await;
            assert!(notified.get());
        })
        .await;
}

fn legacy(scripts: &Rc<ScriptInvocations>, chat: &ScriptInvocationOrigin, ordinal: u64) -> bool {
    scripts.enqueue_legacy(
        chat,
        ordinal,
        "",
        garcon_contract::garcon_commands::GarconEdgeCommand::GetChatId,
    )
}

fn origin(run: &str) -> ScriptInvocationOrigin {
    let root = tempfile::tempdir().unwrap();
    let store = TranscriptLedgerStore::new_managed(
        root.path().to_str().unwrap(),
        TranscriptLedgerStoreOptions::default(),
    )
    .unwrap();
    ScriptInvocationOrigin {
        selection_revision: 0,
        libraries: Some(Rc::default()),
        ledger_key: store.register_chat_key("1796000000000001").unwrap(),
        view_id: transcript_view_id("41a9eae5-d032-4acd-97d9-411408afc8ae").unwrap(),
        run_id: run.to_owned(),
        ownership_epoch: "owner-1".into(),
        lifetime: CancellationToken::new(),
        reply_chain: Rc::default(),
        managed: false,
        legacy: false,
        profile: ScriptTurnProfile::Interactive,
        policy_revision: "1".into(),
        permissions: ScriptPermissions::default(),
        scope: AgentResourceScope {
            executor_id: "remote-1".into(),
            instance_id: "worker-1".into(),
            integration_id: "synthetic-provider".into(),
        },
    }
}

fn done(result: ScriptReturn) -> ScriptStepReply {
    ScriptStepReply::Done {
        result,
        chat_data: None,
    }
}

async fn wait_for(ports: &Fake, ready: impl Fn() -> bool) {
    tokio::time::timeout(Duration::from_secs(10), async {
        while !ready() {
            ports.next.notified().await;
        }
    })
    .await
    .expect("script task progressed");
}

#[tokio::test]
async fn sequential_chat_id_preserves_origin_and_result_order() {
    LocalSet::new()
        .run_until(async {
            let ports = Rc::new(Fake::default());
            let chat = origin("first-run");
            ports.replies.borrow_mut().extend([
                ScriptStepReply::Need {
                    chat_data: None,
                    index: 0,
                    call: ScriptCall::ChatId,
                },
                done(ScriptReturn::Value(ScriptValue::String(
                    chat.ledger_key.chat_id().into(),
                ))),
                done(ScriptReturn::Null),
            ]);
            let scripts = ScriptInvocations::new(ports.clone());
            assert!(scripts.enqueue(&chat, 7, "", Ok("return chat_id()")));
            wait_for(&ports, || ports.results.borrow().len() == 1).await;
            assert!(scripts.enqueue(&chat, 9, "", Ok("return None")));
            wait_for(&ports, || ports.results.borrow().len() == 2).await;
            let requests = ports.requests.borrow();
            assert_eq!(requests.len(), 3);
            assert!(requests.iter().all(|(id, _)| id == "remote-1"));
            assert!(requests[0].1.answers.is_empty());
            assert_eq!(
                requests[1].1.answers,
                vec![ScriptAnswer {
                    index: 0,
                    call_digest: ScriptCall::ChatId.digest().unwrap(),
                    outcome: ScriptOutcome::Success(ScriptCallResult::ChatId {
                        chat_id: chat.ledger_key.chat_id().into(),
                    }),
                }]
            );
            assert_eq!(requests[2].1.source, "return None");
            assert!(requests[2].1.answers.is_empty());
            let results = ports.results.borrow();
            assert_eq!(
                results
                    .iter()
                    .map(|(ordinal, _)| *ordinal)
                    .collect::<Vec<_>>(),
                [7, 9]
            );
            assert_eq!(
                results[0].1.value,
                ScriptReturn::Value(ScriptValue::String(chat.ledger_key.chat_id().into()))
            );
        })
        .await;
}

#[tokio::test]
async fn open_python_refuses_new_blocks_without_affecting_the_first_script() {
    LocalSet::new()
        .run_until(async {
            let ports = Rc::new(Fake::default());
            ports.pause.set(true);
            ports
                .replies
                .borrow_mut()
                .push_back(done(ScriptReturn::Value(ScriptValue::Bool(true))));
            let scripts = ScriptInvocations::new(ports.clone());
            let first = origin("first-run");
            assert!(scripts.enqueue_script(&first, "first", 1, "", Ok("return True"), None));
            assert!(scripts.enqueue_script(&first, "second", 2, "", Ok("return 2"), None));
            wait_for(&ports, || ports.results.borrow().len() == 1).await;
            assert_eq!(ports.results.borrow()[0].0, 2);
            let error = ports.results.borrow()[0].1.error.clone().unwrap();
            assert_eq!(error.code, "BUSY");
            assert_eq!(error.phase, ScriptErrorPhase::Host);
            assert_eq!(
                error.message,
                "This garcon-script was ignored. An earlier garcon-script in this chat is still running. Do not send another one until its result has arrived. It will arrive by itself."
            );
            assert_eq!(ports.requests.borrow().len(), 1);
            assert!(scripts.has_running_scripts(first.ledger_key.chat_id()));

            let summary = "é".repeat(300);
            ports.approval_summary.replace(Some(summary.clone()));
            let later = ScriptInvocationOrigin {
                run_id: "later-run".into(),
                ..first.clone()
            };
            assert!(scripts.enqueue_script(&later, "third", 3, "", Ok("return 3"), None));
            wait_for(&ports, || ports.results.borrow().len() == 2).await;
            assert_eq!(ports.results.borrow()[1].0, 3);
            let error = ports.results.borrow()[1].1.error.clone().unwrap();
            assert_eq!(error.code, "BUSY");
            assert!(error.message.contains("pending approval request"));
            assert!(error.message.contains("Tell the user that it is waiting for them."));
            assert!(error.message.contains(garcon_js::utf16::truncate(&summary, 240)));
            assert!(error.message.contains('…'));
            assert!(!error.message.contains(&summary));
            assert_eq!(ports.requests.borrow().len(), 1);
            assert!(!scripts.has_running_scripts(first.ledger_key.chat_id()));

            ports.approval_summary.replace(None);
            ports.pause.set(false);
            ports.gate.notify_one();
            wait_for(&ports, || ports.results.borrow().len() == 3).await;
            let results = ports.results.borrow();
            let first_result = results
                .iter()
                .find(|(ordinal, _)| *ordinal == 1)
                .unwrap();
            assert_eq!(first_result.1.status, ScriptResultStatus::Ok);
            assert_eq!(first_result.1.value, ScriptReturn::Value(ScriptValue::Bool(true)));
            assert_eq!(ports.requests.borrow().len(), 1);
        })
        .await;
}

#[tokio::test]
async fn stop_immediately_accepts_a_replacement_script() {
    LocalSet::new()
        .run_until(async {
            let ports = Rc::new(Fake::default());
            ports.pause.set(true);
            ports
                .replies
                .borrow_mut()
                .push_back(done(ScriptReturn::Null));
            let scripts = ScriptInvocations::new(ports.clone());
            let chat = origin("run");
            assert!(scripts.enqueue(&chat, 1, "", Ok("return 1")));
            wait_for(&ports, || ports.requests.borrow().len() == 1).await;
            scripts.discard_source(chat.ledger_key.chat_id());
            assert_eq!(scripts.running_count(), 0);
            assert!(scripts.enqueue(&chat, 2, "", Ok("return None")));
            ports.pause.set(false);
            scripts.tasks.close();
            scripts.drain().await;
            assert_eq!(ports.requests.borrow().len(), 2);
            assert_eq!(ports.results.borrow()[0].1.status, ScriptResultStatus::Ok);
        })
        .await;
}

#[tokio::test]
async fn a_limit_reply_and_busy_do_not_wait_for_the_silent_script() {
    LocalSet::new()
        .run_until(async {
            let ports = Rc::new(Fake::default());
            ports.pause.set(true);
            ports
                .replies
                .borrow_mut()
                .push_back(done(ScriptReturn::Silent));
            let scripts = ScriptInvocations::new(ports.clone());
            let mut chat = origin("run");
            chat.reply_chain = exhausted_chain();
            assert!(scripts.enqueue(&chat, 1, "", Ok("return")));
            wait_for(&ports, || ports.requests.borrow().len() == 1).await;
            ports.approval_summary.replace(Some("Synthetic".into()));
            assert!(scripts.enqueue(&chat, 2, "", Ok("return 2")));
            assert!(scripts.enqueue_limit_answer(
                &chat,
                "limit",
                26,
                "",
                chat.reply_chain.generation(),
                None
            ));
            wait_for(&ports, || ports.results.borrow().len() == 2).await;
            assert_eq!(
                ports.results.borrow()[1].1.error.as_ref().unwrap().code,
                COMMAND_LIMIT_ERROR_CODE
            );
            ports.pause.set(false);
            ports.gate.notify_one();
            scripts.tasks.close();
            scripts.drain().await;
            assert_eq!(ports.results.borrow()[2].1.value, ScriptReturn::Empty);
        })
        .await;
}

#[tokio::test]
async fn delivery_accepts_the_next_script_but_keeps_notices_behind_the_result() {
    LocalSet::new()
        .run_until(async {
            let ports = Rc::new(Fake::default());
            let gate = Rc::new(Notify::new());
            ports.finish_gate.replace(Some(gate.clone()));
            ports.replies.borrow_mut().extend([
                done(ScriptReturn::Value(ScriptValue::Bool(true))),
                done(ScriptReturn::Value(ScriptValue::Bool(false))),
            ]);
            let scripts = ScriptInvocations::new(ports.clone());
            let chat = origin("run");
            assert!(scripts.enqueue(&chat, 1, "", Ok("return True")));
            wait_for(&ports, || ports.results.borrow().len() == 1).await;
            assert!(scripts.has_running_scripts(chat.ledger_key.chat_id()));
            assert!(
                scripts
                    .activities
                    .has_running_chat(chat.ledger_key.chat_id())
            );
            assert!(scripts.enqueue(&chat, 2, "", Ok("return False")));
            assert_eq!(ports.requests.borrow().len(), 1);
            gate.notify_one();
            wait_for(&ports, || ports.results.borrow().len() == 2).await;
            assert!(
                ports
                    .results
                    .borrow()
                    .iter()
                    .all(|(_, result)| result.status == ScriptResultStatus::Ok)
            );
            scripts.tasks.close();
            scripts.drain().await;
        })
        .await;
}

#[tokio::test]
async fn waiting_cards_in_other_chats_do_not_consume_running_capacity() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let store = TranscriptLedgerStore::new_managed(
                root.path().to_str().unwrap(),
                TranscriptLedgerStoreOptions::default(),
            )
            .unwrap();
            let ports = Rc::new(Fake::default());
            ports.pause.set(true);
            ports
                .approval_summary
                .replace(Some("Synthetic approval".into()));
            let scripts = ScriptInvocations::new(ports.clone());
            for index in 0..MAX_REQUESTS {
                let mut chat = origin("run");
                chat.ledger_key = store
                    .register_chat_key(&format!("17960000000000{index:02}"))
                    .unwrap();
                assert!(scripts.enqueue(&chat, index as u64 + 1, "", Ok("return 1")));
                wait_for(&ports, || ports.requests.borrow().len() == index + 1).await;
            }
            assert_eq!(scripts.running_count(), 0);
            let mut next = origin("next-run");
            next.ledger_key = store.register_chat_key("1796000000000128").unwrap();
            ports.approval_summary.take();
            assert!(!scripts.enqueue(&next, 1, "", Ok("return 1")));
            ports
                .approval_summary
                .replace(Some("Synthetic approval".into()));
            assert!(scripts.enqueue(&next, 1, "", Ok("return 1")));
            wait_for(&ports, || ports.requests.borrow().len() == MAX_REQUESTS + 1).await;
            scripts.shutdown();
            scripts.drain().await;
        })
        .await;
}

#[tokio::test]
async fn legacy_commands_keep_their_fifo_around_an_open_python_script() {
    LocalSet::new()
        .run_until(async {
            let ports = Rc::new(Fake::default());
            ports.pause.set(true);
            ports
                .replies
                .borrow_mut()
                .push_back(done(ScriptReturn::Value(ScriptValue::Bool(true))));
            let scripts = ScriptInvocations::new(ports.clone());
            let chat = origin("run");
            assert!(scripts.enqueue(&chat, 1, "", Ok("return True")));
            wait_for(&ports, || ports.requests.borrow().len() == 1).await;
            assert!(legacy(&scripts, &chat, 10));
            assert!(scripts.enqueue(&chat, 2, "", Ok("return 2")));
            wait_for(&ports, || ports.results.borrow().len() == 1).await;
            assert_eq!(
                ports.results.borrow()[0].1.error.as_ref().unwrap().code,
                "BUSY"
            );
            ports.pause.set(false);
            ports.gate.notify_one();
            wait_for(&ports, || ports.legacy_calls.borrow().as_slice() == [10]).await;
            scripts.shutdown();
            scripts.drain().await;

            let ports = Rc::new(Fake::default());
            ports.pause.set(true);
            ports
                .replies
                .borrow_mut()
                .push_back(done(ScriptReturn::Value(ScriptValue::Bool(true))));
            let scripts = ScriptInvocations::new(ports.clone());
            assert!(legacy(&scripts, &chat, 20));
            wait_for(&ports, || ports.legacy_calls.borrow().as_slice() == [20]).await;
            assert!(scripts.enqueue(&chat, 21, "", Ok("return True")));
            assert!(scripts.enqueue(&chat, 22, "", Ok("return 2")));
            wait_for(&ports, || ports.results.borrow().len() == 1).await;
            assert_eq!(
                ports.results.borrow()[0].1.error.as_ref().unwrap().code,
                "BUSY"
            );
            ports.pause.set(false);
            ports.gate.notify_one();
            wait_for(&ports, || ports.requests.borrow().len() == 1).await;
            wait_for(&ports, || ports.results.borrow().len() == 2).await;
            assert!(ports.results.borrow().iter().any(|(ordinal, result)| {
                *ordinal == 21 && result.status == ScriptResultStatus::Ok
            }));
            scripts.shutdown();
            scripts.drain().await;
        })
        .await;
}

mod usage;

#[tokio::test]
async fn invalid_index_fails_without_another_step() {
    LocalSet::new()
        .run_until(async {
            let ports = Rc::new(Fake::default());
            ports.replies.borrow_mut().extend([ScriptStepReply::Need {
                chat_data: None,
                index: 1,
                call: ScriptCall::ChatId,
            }]);
            let scripts = ScriptInvocations::new(ports.clone());
            assert!(scripts.enqueue(&origin("run"), 1, "", Ok("return chat_id()")));
            wait_for(&ports, || !ports.results.borrow().is_empty()).await;
            assert_eq!(ports.requests.borrow().len(), 1);
            for (_, result) in ports.results.borrow().iter() {
                assert_eq!(result.status, ScriptResultStatus::Error);
                assert_eq!(result.error.as_ref().unwrap().code, "INVALID_STEP_REPLY");
            }
        })
        .await;
}

#[tokio::test]
async fn failure_discards_only_its_run_while_stop_discards_all_pending_legacy_work() {
    LocalSet::new()
        .run_until(async {
            for stop in [false, true] {
                let ports = Rc::new(Fake::default());
                ports.pause.set(true);
                let scripts = ScriptInvocations::new(ports.clone());
                let chat = origin("run");
                let next = ScriptInvocationOrigin {
                    run_id: "next-run".into(),
                    ..chat.clone()
                };
                assert!(scripts.enqueue(&chat, 1, "", Ok("return chat_id()")));
                wait_for(&ports, || ports.requests.borrow().len() == 1).await;
                for ordinal in 2..MAX_CHAT_REQUESTS as u64 {
                    assert!(legacy(&scripts, &chat, ordinal));
                }
                let next_ordinal = MAX_CHAT_REQUESTS as u64;
                assert!(legacy(&scripts, &next, next_ordinal));
                assert!(!legacy(&scripts, &chat, 99));
                ports.pause.set(false);
                let expected_ordinal = if stop {
                    scripts.discard_source(chat.ledger_key.chat_id());
                    let fresh = ScriptInvocationOrigin {
                        run_id: "after-stop".into(),
                        ..chat.clone()
                    };
                    assert!(legacy(&scripts, &fresh, 100));
                    100
                } else {
                    scripts.discard_run(chat.ledger_key.chat_id(), &chat.run_id);
                    next_ordinal
                };
                assert!(ports.signal.borrow().as_ref().unwrap().is_cancelled());
                wait_for(&ports, || {
                    ports.legacy_calls.borrow().contains(&expected_ordinal)
                })
                .await;
                assert_eq!(ports.legacy_calls.borrow().last(), Some(&expected_ordinal));
                assert_eq!(ports.requests.borrow().len(), 1);
                scripts.shutdown();
                scripts.drain().await;
            }
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn ownership_drift_during_executor_backoff_prevents_a_retry() {
    LocalSet::new()
        .run_until(async {
            let ports = Rc::new(Fake::default());
            ports
                .busy_after
                .set(Some((0, AgentDeliveryOutcome::NotDispatched)));
            let scripts = ScriptInvocations::new(ports.clone());
            assert!(scripts.enqueue(&origin("run"), 1, "", Ok("return 1")));
            wait_for(&ports, || !ports.requests.borrow().is_empty()).await;
            ports.stale.set(true);
            let signal = ports.signal.take().unwrap();
            signal.cancelled().await;
            assert_eq!(ports.requests.borrow().len(), 1);
            assert!(ports.results.borrow().is_empty());
        })
        .await;
}

#[tokio::test]
async fn ownership_drift_while_the_executor_waits_discards_the_reply() {
    LocalSet::new()
        .run_until(async {
            let ports = Rc::new(Fake::default());
            ports.pause.set(true);
            ports
                .replies
                .borrow_mut()
                .extend([done(ScriptReturn::Null), done(ScriptReturn::Silent)]);
            let scripts = ScriptInvocations::new(ports.clone());
            let chat = origin("run");
            assert!(scripts.enqueue(&chat, 1, "", Ok("return None")));
            wait_for(&ports, || ports.requests.borrow().len() == 1).await;
            ports.stale.set(true);
            ports.gate.notify_one();
            tokio::task::yield_now().await;
            assert!(ports.results.borrow().is_empty());
            assert!(!scripts.enqueue(&chat, 2, "", Ok("return")));
            scripts.shutdown();
            scripts.drain().await;
        })
        .await;
}

#[tokio::test]
async fn failed_steps_use_only_verified_pinned_library_locations() {
    LocalSet::new()
        .run_until(async {
            let ports = Rc::new(Fake::default());
            let mut chat = origin("run");
            chat.libraries = Some(
                vec![garcon_contract::script_library::ScriptLibrary {
                    data_unavailable: false,
                    data: None,
                    id: "team".into(),
                    group: "default".into(),
                    exports: vec!["report".into()],
                    source: "\ndef report():\n    return 1 / 0".into(),
                }]
                .into(),
            );
            let scripts = ScriptInvocations::new(ports.clone());
            let cases = [
                (Some("team"), Some(3)),
                (Some("other"), Some(3)),
                (Some("team"), Some(4)),
                (None, Some(3)),
                (Some("team"), None),
            ];
            for (index, (id, line)) in cases.into_iter().enumerate() {
                ports
                    .replies
                    .borrow_mut()
                    .push_back(ScriptStepReply::Failed {
                        code: ScriptErrorCode::Runtime,
                        library_id: id.map(str::to_owned),
                        line,
                        message: "Untrusted worker content other.py:9".into(),
                        detail: None,
                    });
                assert!(scripts.enqueue(&chat, index as u64 + 1, "", Ok("return report()")));
                wait_for(&ports, || ports.results.borrow().len() == index + 1).await;
            }
            let results = ports.results.borrow();
            let error = results[0].1.error.as_ref().unwrap();
            assert_eq!(error.line, Some(3));
            assert_eq!(
                error.message,
                "Python failed while running the script. Snippet team.py:3."
            );
            for (_, result) in &results[1..] {
                let error = result.error.as_ref().unwrap();
                assert_eq!(error.code, "INVALID_STEP_REPLY");
                assert_eq!(error.line, None);
                assert!(!error.message.contains("Untrusted"));
            }
        })
        .await;
}

#[test]
fn step_failures_name_the_reason_and_never_blame_the_executor() {
    use ScriptErrorPhase as Phase;
    use ScriptFailureDetail as Detail;
    let value = |name: &str, key: bool| {
        Some(Detail::ValueType {
            name: name.into(),
            key,
        })
    };
    for (code, detail, phase, name, message, function, call_index) in [
        (
            ScriptErrorCode::Syntax,
            None,
            Phase::Compile,
            "SYNTAX",
            "The script uses syntax that Garcon cannot run. Check for an unclosed string, a typo or an unsupported construct near the marked line.",
            None,
            None,
        ),
        (
            ScriptErrorCode::Runtime,
            None,
            Phase::Runtime,
            "RUNTIME",
            "Python failed while running the script.",
            None,
            None,
        ),
        (
            ScriptErrorCode::Runtime,
            Some(Detail::ScriptFailed {
                message: "Unknown alias: opsu".into(),
            }),
            Phase::Runtime,
            "SCRIPT_FAILED",
            "Unknown alias: opsu",
            None,
            None,
        ),
        (
            ScriptErrorCode::InvalidArgument,
            Some(Detail::Arguments {
                function: "fail".into(),
            }),
            Phase::Runtime,
            "INVALID_ARGUMENT",
            "Pass one nonblank string to `fail(message)`.",
            None,
            None,
        ),
        (
            ScriptErrorCode::InvalidArgument,
            value("NoneType", false),
            Phase::Runtime,
            "INVALID_ARGUMENT",
            "An argument is a `NoneType`, which a call cannot take. Pass strings, numbers, booleans, lists or dictionaries with string keys, and leave an optional argument out instead of passing None.",
            None,
            None,
        ),
        (
            ScriptErrorCode::InvalidArgument,
            value("int", true),
            Phase::Runtime,
            "INVALID_ARGUMENT",
            "A dictionary passed as an argument has a key of type `int`. Dictionary keys must be strings.",
            None,
            None,
        ),
        (
            ScriptErrorCode::InvalidArgument,
            Some(Detail::CallValueType {
                function: "list_child_chats".into(),
                name: "NoneType".into(),
                key: false,
            }),
            Phase::Runtime,
            "INVALID_ARGUMENT",
            "An argument is a `NoneType`, which a call cannot take. Pass strings, numbers, booleans, lists or dictionaries with string keys, and leave an optional argument out instead of passing None.",
            Some("list_child_chats"),
            Some(2),
        ),
        (
            ScriptErrorCode::InvalidArgument,
            Some(Detail::StringConversion {
                name: "NoneType".into(),
            }),
            Phase::Runtime,
            "INVALID_ARGUMENT",
            "`str()` cannot convert a `NoneType`. Pass a string, number or boolean instead.",
            None,
            None,
        ),
        (
            ScriptErrorCode::InvalidArgument,
            Some(Detail::NumberOperand { name: "str".into() }),
            Phase::Runtime,
            "INVALID_ARGUMENT",
            "The left operand of `%` is `str`, not a number. Use numeric operands, or join text with `+` and `str()`.",
            None,
            None,
        ),
        (
            ScriptErrorCode::InvalidArgument,
            Some(Detail::NonFiniteNumber),
            Phase::Runtime,
            "INVALID_ARGUMENT",
            "An argument is a non-finite float. Pass a finite number or a string.",
            None,
            None,
        ),
        (
            ScriptErrorCode::InvalidArgument,
            Some(Detail::IntegerRange),
            Phase::Runtime,
            "INVALID_ARGUMENT",
            "An argument is an integer outside the signed 64-bit range.",
            None,
            None,
        ),
        (
            ScriptErrorCode::InvalidArgument,
            Some(Detail::CallLimit),
            Phase::Runtime,
            "INVALID_ARGUMENT",
            "A script can make at most 64 calls. Split the work into several blocks.",
            None,
            None,
        ),
        (
            ScriptErrorCode::InvalidArgument,
            Some(Detail::Arguments {
                function: "create_schedule".into(),
            }),
            Phase::Runtime,
            "INVALID_ARGUMENT",
            "The arguments of `create_schedule` are invalid. For after and every use durations like \"15m\", \"2h\" or \"1d\", without seconds.",
            Some("create_schedule"),
            Some(2),
        ),
        (
            ScriptErrorCode::InvalidArgument,
            Some(Detail::Arguments {
                function: "tickets.create".into(),
            }),
            Phase::Runtime,
            "INVALID_ARGUMENT",
            "The arguments of `tickets.create` are invalid. Check their names, order, types and allowed combinations in your instructions.",
            Some("tickets.create"),
            Some(2),
        ),
        (
            ScriptErrorCode::InvalidArgument,
            None,
            Phase::Runtime,
            "INVALID_ARGUMENT",
            "A call has an invalid argument. Check the names, order and types of the arguments in your instructions.",
            None,
            None,
        ),
        (
            ScriptErrorCode::InvalidResult,
            value("range", false),
            Phase::Result,
            "INVALID_RESULT",
            "The return value contains a `range`, which a script cannot return. Return strings, numbers, booleans, lists or dictionaries with string keys, tuples or None.",
            None,
            None,
        ),
        (
            ScriptErrorCode::InvalidResult,
            value("int", true),
            Phase::Result,
            "INVALID_RESULT",
            "The return value contains a dictionary with a key of type `int`. Dictionary keys must be strings.",
            None,
            None,
        ),
        (
            ScriptErrorCode::InvalidResult,
            Some(Detail::NonFiniteNumber),
            Phase::Result,
            "INVALID_RESULT",
            "The return value contains a non-finite float. Return a finite number or a string.",
            None,
            None,
        ),
        (
            ScriptErrorCode::InvalidResult,
            Some(Detail::IntegerRange),
            Phase::Result,
            "INVALID_RESULT",
            "The return value contains an integer outside the signed 64-bit range. Return a smaller number or a string.",
            None,
            None,
        ),
        (
            ScriptErrorCode::InvalidResult,
            None,
            Phase::Result,
            "INVALID_RESULT",
            "The return value is not valid script data.",
            None,
            None,
        ),
        (
            ScriptErrorCode::ResultTooLarge,
            None,
            Phase::Result,
            "RESULT_TOO_LARGE",
            "A value is too large or nested too deeply. Keep each argument and the return value within 64 KiB and 32 levels, and return fewer or shorter fields.",
            None,
            None,
        ),
        (
            ScriptErrorCode::InvalidChatData,
            value("NoneType", false),
            Phase::ChatData,
            "INVALID_CHAT_DATA",
            "`chat_data` cannot store a `NoneType`. Store strings, numbers, booleans, lists or dictionaries with string keys.",
            None,
            None,
        ),
        (
            ScriptErrorCode::InvalidChatData,
            value("int", true),
            Phase::ChatData,
            "INVALID_CHAT_DATA",
            "`chat_data` cannot store a dictionary key of type `int`. Store strings, numbers, booleans, lists or dictionaries with string keys.",
            None,
            None,
        ),
        (
            ScriptErrorCode::InvalidChatData,
            Some(Detail::NonFiniteNumber),
            Phase::ChatData,
            "INVALID_CHAT_DATA",
            "`chat_data` cannot store a non-finite float. Store a finite number or a string.",
            None,
            None,
        ),
        (
            ScriptErrorCode::InvalidChatData,
            Some(Detail::IntegerRange),
            Phase::ChatData,
            "INVALID_CHAT_DATA",
            "`chat_data` cannot store an integer outside the signed 64-bit range.",
            None,
            None,
        ),
        (
            ScriptErrorCode::InvalidChatData,
            None,
            Phase::ChatData,
            "INVALID_CHAT_DATA",
            "`chat_data` is too large or nested too deeply. Keep it within 64 KiB and 32 levels.",
            None,
            None,
        ),
        (
            ScriptErrorCode::MemoryLimit,
            None,
            Phase::Limit,
            "MEMORY_LIMIT",
            "The script exceeded its memory limit. Work on smaller data.",
            None,
            None,
        ),
        (
            ScriptErrorCode::DepthLimit,
            None,
            Phase::Limit,
            "DEPTH_LIMIT",
            "The script exceeded its nesting limit.",
            None,
            None,
        ),
        (
            ScriptErrorCode::DeadlineExceeded,
            None,
            Phase::Limit,
            "DEADLINE_EXCEEDED",
            "The script ran out of time. Earlier effects are kept. Use fewer calls, smaller pages and no long loops.",
            None,
            None,
        ),
        (
            ScriptErrorCode::Cancelled,
            None,
            Phase::Transport,
            "CANCELLED",
            "The script was cancelled before it finished.",
            None,
            None,
        ),
        (
            ScriptErrorCode::HistoryMismatch,
            None,
            Phase::Transport,
            "HISTORY_MISMATCH",
            "The executor could not match the script's calls to the recorded answers. Check the receipts before running the block again.",
            None,
            None,
        ),
        (
            ScriptErrorCode::UnsupportedVersion,
            None,
            Phase::Transport,
            "UNSUPPORTED_VERSION",
            "The executor does not know this script version. Update it.",
            None,
            None,
        ),
        (
            ScriptErrorCode::HostRefused,
            None,
            Phase::Transport,
            "HOST_REFUSED",
            "An earlier call of the script was refused.",
            None,
            None,
        ),
        (
            ScriptErrorCode::HostUnknown,
            None,
            Phase::Transport,
            "HOST_UNKNOWN",
            "The outcome of an earlier call is unknown. Inspect the receipts before any retry.",
            None,
            None,
        ),
    ] {
        let error = step_failure(code, None, Some(3), detail.clone(), 2, "team");
        assert_eq!(
            (
                error.phase,
                error.code.as_str(),
                error.line,
                error.function.as_deref(),
                error.call_index
            ),
            (phase, name, Some(3), function, call_index),
            "{name}"
        );
        assert_eq!(error.message, message, "{name}");
        assert!(message.len() <= MAX_SCRIPT_DIAGNOSTIC_BYTES && !message.is_empty());
        assert_eq!(
            step_failure(code, Some("team"), Some(3), detail, 2, "team").message,
            format!("{message} Snippet team.py:3."),
            "{name}"
        );
    }
}

#[test]
fn syntax_failures_name_the_construct_and_replacement() {
    use ScriptSyntaxConstruct as Construct;
    for (construct, name, message) in [
        (
            Construct::Statement,
            Some("raise"),
            r#"Scripts cannot use `raise`. Use `fail("message")` instead."#,
        ),
        (
            Construct::Statement,
            Some("assert"),
            r#"Scripts cannot use `assert`. Use `fail("message")` instead."#,
        ),
        (
            Construct::Call,
            Some("print"),
            "Scripts cannot call `print`. Return the text instead.",
        ),
        (
            Construct::Call,
            Some("type"),
            "Scripts cannot call `type`. Call results have the documented types. Compare their values directly instead.",
        ),
        (
            Construct::Call,
            Some("isinstance"),
            "Scripts cannot call `isinstance`. Call results have the documented types. Compare their values directly instead.",
        ),
        (
            Construct::FString,
            None,
            "Scripts cannot use f-strings. Join text with `+` and `str()` instead.",
        ),
        (
            Construct::Statement,
            Some("try"),
            "Scripts cannot use `try`. A failed call ends the script with an error that says why. Check values with `if` instead.",
        ),
        (
            Construct::Statement,
            Some("import"),
            "Scripts cannot use `import`. Use the names already defined in the block instead.",
        ),
        (
            Construct::Lambda,
            None,
            "Scripts cannot use `lambda`. Define a function with `def` instead.",
        ),
        (
            Construct::Generator,
            None,
            "Scripts cannot use generator expressions. Use a list comprehension such as `[f(x) for x in items]` instead.",
        ),
        (
            Construct::Parameter,
            Some("chat_id"),
            "Function parameter `chat_id` is reserved or duplicated. Rename the parameter or remove the duplicate.",
        ),
        (
            Construct::CallBeforeDefinition,
            Some("f"),
            "Scripts cannot call `f` before its definition. Move the `def` above the call.",
        ),
        (
            Construct::Attribute,
            Some("chat.title"),
            "Scripts cannot use `chat.title`. Use `chat[\"title\"]` for a dictionary value instead.",
        ),
        (
            Construct::AugmentedAssign,
            None,
            "Scripts cannot use `%=`. Compute the value with `%` and assign it with `=` instead.",
        ),
    ] {
        let error = step_failure(
            ScriptErrorCode::Syntax,
            None,
            Some(4),
            Some(ScriptFailureDetail::Syntax {
                construct,
                name: name.map(str::to_owned),
            }),
            0,
            "print type isinstance try import del chat_id f chat.title",
        );
        assert_eq!(error.phase, ScriptErrorPhase::Compile);
        assert_eq!(error.code, "SYNTAX");
        assert_eq!(error.line, Some(4));
        assert_eq!(error.message, message);
        assert!(message.len() <= MAX_SCRIPT_DIAGNOSTIC_BYTES);
    }
    let error = step_failure(
        ScriptErrorCode::InvalidChatData,
        None,
        Some(2),
        Some(ScriptFailureDetail::Syntax {
            construct: Construct::Statement,
            name: Some("del".into()),
        }),
        0,
        "del",
    );
    assert_eq!(error.phase, ScriptErrorPhase::ChatData);
    assert_eq!(
        error.message,
        "`chat_data` cannot be deleted or replaced. Change its entries instead."
    );
}

#[test]
fn worker_names_are_fixed_or_present_in_the_script_source() {
    for (code, detail) in [
        (
            ScriptErrorCode::Syntax,
            ScriptFailureDetail::Syntax {
                construct: ScriptSyntaxConstruct::Call,
                name: Some("invented".into()),
            },
        ),
        (
            ScriptErrorCode::Syntax,
            ScriptFailureDetail::Syntax {
                construct: ScriptSyntaxConstruct::Statement,
                name: Some("invented".into()),
            },
        ),
        (
            ScriptErrorCode::InvalidResult,
            ScriptFailureDetail::ValueType {
                name: "inventedType".into(),
                key: false,
            },
        ),
    ] {
        let error = step_failure(code, None, Some(1), Some(detail), 0, "return x");
        assert!(!error.message.contains("invented"), "{error:?}");
    }
    let error = step_failure(
        ScriptErrorCode::Syntax,
        None,
        Some(1),
        Some(ScriptFailureDetail::Syntax {
            construct: ScriptSyntaxConstruct::Call,
            name: Some("invented".into()),
        }),
        0,
        "return invented()",
    );
    assert!(error.message.contains("`invented`"));
}

#[tokio::test]
async fn failed_steps_show_typed_details_but_refuse_malformed_ones() {
    LocalSet::new()
        .run_until(async {
            let ports = Rc::new(Fake::default());
            let scripts = ScriptInvocations::new(ports.clone());
            let details = [
                (
                    Some(ScriptFailureDetail::ValueType {
                        name: "range".into(),
                        key: false,
                    }),
                    Some("INVALID_RESULT"),
                    "The return value contains a `range`, which a script cannot return.",
                ),
                (
                    Some(ScriptFailureDetail::ValueType {
                        name: "bad name\n".into(),
                        key: false,
                    }),
                    Some("INVALID_STEP_REPLY"),
                    "The executor returned an invalid script step.",
                ),
                (
                    Some(ScriptFailureDetail::Arguments {
                        function: "not_a_function".into(),
                    }),
                    Some("INVALID_STEP_REPLY"),
                    "The executor returned an invalid script step.",
                ),
                (
                    None,
                    Some("INVALID_RESULT"),
                    "The return value is not valid script data.",
                ),
            ];
            for (index, (detail, _, _)) in details.iter().enumerate() {
                ports
                    .replies
                    .borrow_mut()
                    .push_back(ScriptStepReply::Failed {
                        code: ScriptErrorCode::InvalidResult,
                        library_id: None,
                        line: Some(1),
                        message: "Untrusted worker content".into(),
                        detail: detail.clone(),
                    });
                assert!(scripts.enqueue(&origin("run"), index as u64 + 1, "", Ok("x")));
                wait_for(&ports, || ports.results.borrow().len() == index + 1).await;
            }
            let results = ports.results.borrow();
            for ((_, code, text), (_, result)) in details.into_iter().zip(results.iter()) {
                let error = result.error.as_ref().unwrap();
                assert_eq!(code, Some(error.code.as_str()));
                assert_eq!(
                    error.line,
                    (code != Some("INVALID_STEP_REPLY")).then_some(1)
                );
                assert!(error.message.starts_with(text), "{error:?}");
                assert!(!error.message.contains("Untrusted"));
            }
        })
        .await;
}

fn exhausted_chain() -> Rc<ScriptReplyChain> {
    let chain = Rc::new(ScriptReplyChain::default());
    for _ in 0..MAX_COMMANDS_PER_INPUT {
        assert!(matches!(chain.admit(), ScriptAdmission::Run));
    }
    assert!(matches!(chain.admit(), ScriptAdmission::LimitReached));
    chain
}

#[test]
fn reply_chain_exhaustion_guard_tracks_generation_and_lifetime() {
    let chain = ScriptReplyChain::default();
    assert!(!chain.still_exhausted(chain.generation()));
    for _ in 0..MAX_COMMANDS_PER_INPUT {
        assert!(matches!(chain.admit(), ScriptAdmission::Run));
    }
    let budget_generation = chain.generation();
    assert!(!chain.still_exhausted(budget_generation));
    assert!(matches!(chain.admit(), ScriptAdmission::LimitReached));
    assert!(chain.still_exhausted(budget_generation));
    assert!(matches!(chain.admit(), ScriptAdmission::Refused));
    assert!(chain.still_exhausted(budget_generation));

    chain.restart_budget();
    assert!(!chain.still_exhausted(budget_generation));
    assert_ne!(chain.generation(), budget_generation);
    for _ in 0..=MAX_COMMANDS_PER_INPUT {
        chain.admit();
    }
    let next_generation = chain.generation();
    assert_eq!(next_generation, budget_generation + 1);
    assert!(chain.still_exhausted(next_generation));
    assert!(!chain.still_exhausted(budget_generation));

    chain.lifetime().cancel();
    assert!(!chain.still_exhausted(next_generation));
}

#[tokio::test]
async fn limit_answer_drops_when_budget_restarts_before_it_runs() {
    LocalSet::new()
        .run_until(async {
            let ports = Rc::new(Fake::default());
            ports.pause.set(true);
            let chain = exhausted_chain();
            let mut base = origin("synthetic-run");
            base.reply_chain = chain.clone();
            let scripts = ScriptInvocations::new(ports.clone());

            assert!(scripts.enqueue(&base, 1, "", Ok("return 1")));
            wait_for(&ports, || ports.requests.borrow().len() == 1).await;
            assert!(scripts.enqueue_limit_answer(
                &base,
                "00000000-0000-4000-8000-000000000026",
                2,
                "",
                chain.generation(),
                None,
            ));

            chain.restart_budget();
            assert!(!chain.still_exhausted(chain.generation().wrapping_sub(1)));

            ports
                .replies
                .borrow_mut()
                .push_back(done(ScriptReturn::Value(ScriptValue::Bool(true))));
            ports.pause.set(false);
            ports.gate.notify_waiters();
            scripts.tasks.close();
            scripts.drain().await;

            assert_eq!(ports.requests.borrow().len(), 1);
            let results = ports.results.borrow();
            assert_eq!(results.len(), 1);
            assert_eq!(results[0].0, 1);
        })
        .await;
}

#[test]
fn unknown_call_refusal_points_to_instructions_without_name_suggestions() {
    for name in [
        "list_children",
        "get_workflow",
        "list_workflows",
        "create_workflow",
        "update_workflow",
        "delete_workflow",
    ] {
        for (construct, expected_prefix) in [
            (
                ScriptSyntaxConstruct::Call,
                format!("Scripts cannot call `{name}`. "),
            ),
            (
                ScriptSyntaxConstruct::Name,
                format!("Scripts cannot use the name `{name}`. "),
            ),
        ] {
            let source = format!("return {name}()");
            let error = step_failure(
                ScriptErrorCode::Syntax,
                None,
                Some(1),
                Some(ScriptFailureDetail::Syntax {
                    construct,
                    name: Some(name.to_owned()),
                }),
                0,
                &source,
            );
            assert_eq!(error.code, "SYNTAX");
            assert_eq!(error.phase, ScriptErrorPhase::Compile);
            assert_eq!(
                error.message,
                format!(
                    "{expected_prefix}Use the functions and methods in your instructions instead."
                )
            );
        }
    }
}

#[test]
fn executor_cannot_write_for_another_preamble_or_a_group_without_that_operation() {
    let mut snapshots = HashMap::from([(
        "selected".into(),
        Ok(PreambleSnapshot {
            access: garcon_stores::preambles::store::data::DataAccess {
                title: "Example".into(),
                functions: vec![
                    ScriptFunction::GetPreambleData,
                    ScriptFunction::DeletePreambleData,
                ],
            },
            current_values: ScriptObject::new(),
        }),
    )]);
    for id in ["other", "selected"] {
        let call = ScriptCall::SetPreambleData {
            id: id.into(),
            key: "key".into(),
            value: ScriptValue::Bool(true),
        };
        assert!(preamble_write(&mut snapshots, &call).is_err());
    }
    let delete = ScriptCall::DeletePreambleData {
        id: "selected".into(),
        key: "key".into(),
    };
    assert!(preamble_write(&mut snapshots, &delete).unwrap().is_some());
}

#[tokio::test]
async fn middle_save_rechecks_stop_owner_rights_and_disclosure() {
    LocalSet::new()
        .run_until(async {
            let fixture = ChatDataFixture::new().await;
            let origin = &fixture.origin;
            let ports = Rc::new(Fake::default());
            let scripts =
                ScriptInvocations::with_chat_data(ports.clone(), Some(fixture.state.clone()));
            let budget = ScriptBudget::new(Instant::now() + INVOCATION_TIMEOUT);
            let load = || fixture.state.load(&origin.ledger_key, &origin.view_id);
            for reason in ["stop", "handoff", "withdrawn", "disclosure", "approved"] {
                let signal = CancellationToken::new();
                let state = ChatData {
                    scripts: &scripts,
                    store: &fixture.state,
                    origin,
                    signal: &signal,
                    budget: &budget,
                    saved: RefCell::new(load().await.unwrap()),
                    status: Cell::new(ScriptChatDataStatus::Unchanged),
                };
                let data = ScriptObject::from([("saved".into(), ScriptValue::Bool(true))]);
                if reason == "stop" {
                    signal.cancel();
                }
                ports.stale.set(reason == "handoff");
                ports.chat_data.set(reason != "withdrawn");
                let result = state
                    .save(data, Rc::new(move || reason != "disclosure"))
                    .await;
                assert_eq!(result.is_ok(), reason == "approved", "{reason}");
                assert_eq!(
                    load().await.unwrap().data.is_empty(),
                    reason != "approved",
                    "{reason}"
                );
            }
            fixture.close(&scripts).await;
        })
        .await;
}

#[tokio::test]
async fn disclosure_withdrawn_after_the_last_guard_keeps_the_known_save() {
    use garcon_contract::script::ScriptChatListPage;
    LocalSet::new()
        .run_until(async {
            let fixture = ChatDataFixture::new().await;
            let ports = Rc::new(Fake::default());
            ports.chat_data.set(true);
            let current = Rc::new(Cell::new(true));
            ports
                .host_outcomes
                .borrow_mut()
                .push_back(ScriptHostOutcome {
                    answer: Ok(ScriptCallResult::ListChildChats(ScriptChatListPage {
                        items: vec![],
                        total: 0,
                        next_offset: None,
                    })),
                    effect: None,
                    disclosure: Some(Rc::new({
                        let current = current.clone();
                        move || current.get()
                    })),
                    after_result: None,
                });
            let data = ScriptObject::from([("saved".into(), ScriptValue::Bool(true))]);
            ports.replies.borrow_mut().extend([
                ScriptStepReply::Need {
                    chat_data: None,
                    index: 0,
                    call: ScriptCall::ListChildChats {
                        limit: 10,
                        offset: 0,
                    },
                },
                ScriptStepReply::Done {
                    result: ScriptReturn::Null,
                    chat_data: Some(data.clone()),
                },
            ]);
            let scripts =
                ScriptInvocations::with_chat_data(ports.clone(), Some(fixture.state.clone()));
            let gate = garcon_base::json_file_store::testing::hold_rename(&fixture.path, 0);
            assert!(scripts.enqueue(
                &fixture.origin,
                1,
                "",
                Ok("list_child_chats(); chat_data['saved']=True; return None")
            ));
            gate.entered.await.unwrap();
            current.set(false);
            gate.release.send(Ok(())).unwrap();
            wait_for(&ports, || !ports.results.borrow().is_empty()).await;
            assert_eq!(
                ports.results.borrow()[0].1.chat_data_status,
                ScriptChatDataStatus::PartlySaved
            );
            assert_eq!(
                fixture
                    .state
                    .load(&fixture.origin.ledger_key, &fixture.origin.view_id)
                    .await
                    .unwrap()
                    .data,
                data
            );
            fixture.close(&scripts).await;
        })
        .await;
}

#[test]
fn stub_quotes_the_refusals_sent_before_execution() {
    let stub = include_str!("../../../../docs/garcon_script.pyi");
    for message in [command_limit_message(), open_script_message(None)] {
        assert!(stub.contains(&message));
    }
}
