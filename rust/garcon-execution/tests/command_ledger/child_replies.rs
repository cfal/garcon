use std::cell::Cell;

use async_trait::async_trait;
use futures::future::LocalBoxFuture;
use garcon_chats::{
    agent_child_turn_replies::{
        AgentChildTurnReplies, ChildAdmission, ChildTurnReceipt, ChildTurnTerminals,
    },
    agent_command_replies::{
        AgentCommandContext, AgentCommandControl, AgentCommandNotice, AgentCommandNotices,
        AgentCommandReplyContext, AgentCommandSource, ServerControlDisposition, ServerControlInput,
    },
};
use garcon_contract::{
    error_codes::ErrorCode,
    garcon_command_results::{
        AgentCommandOutcomeNoticeDetail, parse_agent_command_outcome, parse_garcon_command_result,
    },
};
use garcon_ledger::{
    contracts::{TranscriptViewId, transcript_view_id},
    sqlite_operations::LedgerResult,
};
use tokio::{sync::oneshot, task::LocalSet};
use tokio_util::task::TaskTracker;

use super::*;

const PARENT: &str = "9000000000000000";
const CHILD: &str = "1000000000000000";
const VIEW: &str = "00000000-0000-4000-8000-000000000001";
const TURN: &str = "synthetic-child-turn";
const AT: &str = "1970-01-01T00:00:01.000Z";
const MODES: [&str; 2] = ["agent-start-outcome", "agent-resume-outcome"];

#[derive(Default)]
struct Probe {
    view: RefCell<Option<TranscriptViewId>>,
    notices: RefCell<Vec<Value>>,
    delivered: RefCell<Vec<Value>>,
    acknowledged: CancellationToken,
    hold_acknowledgment: Cell<Option<oneshot::Receiver<()>>>,
    fail_notice: Cell<bool>,
}

impl AgentCommandNotices for Probe {
    fn existing_current_view(&self, chat: &str) -> LedgerResult<Option<TranscriptViewId>> {
        assert_eq!(chat, PARENT);
        Ok(self.view.borrow().clone())
    }

    fn append_notice(
        &self,
        chat: &str,
        view: &TranscriptViewId,
        notice: AgentCommandNotice,
    ) -> LedgerResult<()> {
        assert_eq!((chat, view.as_str()), (PARENT, VIEW));
        if self.fail_notice.replace(false) {
            return Err("Synthetic admission notice failure".into());
        }
        self.notices
            .borrow_mut()
            .push(serde_json::to_value(notice.detail)?);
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
    ) -> LedgerResult<ServerControlDisposition> {
        assert_eq!((chat, input.transcript_view_id.as_str()), (PARENT, VIEW));
        assert!(input.receipt.is_none());
        let result = parse_garcon_command_result(&input.content).unwrap();
        self.delivered
            .borrow_mut()
            .push(serde_json::to_value(result)?);
        self.acknowledged.cancel();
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
    ) -> LedgerResult<ServerControlDisposition> {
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
    ) -> LocalBoxFuture<'static, LedgerResult<Option<ChildTurnReceipt>>> {
        self.waits.borrow_mut().push((chat.into(), turn.into()));
        self.signal.replace(Some(signal.clone()));
        let wait = ChildTurnTerminals::wait_for_turn_terminal(&self.ledger, chat, turn, signal);
        self.observing.cancel();
        wait
    }
}

struct Harness {
    replies: AgentChildTurnReplies,
    probe: Rc<Probe>,
    turns: Rc<Turns>,
    source_exists: Rc<Cell<bool>>,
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
        let replies = AgentChildTurnReplies::new(
            AgentCommandContext {
                replies: AgentCommandReplyContext {
                    chat_exists: Rc::new(move |chat| chat == PARENT && current.get()),
                    notices: probe.clone(),
                    execution: probe.clone(),
                    chat_mutation_lock: Rc::default(),
                    clock: Rc::new(ManualClock::new(1_000)),
                    tasks: tasks.clone(),
                },
                is_enabled: Rc::new(|| true),
            },
            turns.clone(),
        );
        Self {
            replies,
            probe,
            turns,
            source_exists,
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
            .set_turn_result(CHILD, turn, output.as_ref())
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
            .mark_public_terminal(CHILD, turn, interruption)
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
        self.tasks.close();
        tokio::time::timeout(Duration::from_secs(5), self.tasks.wait())
            .await
            .expect("child reporting settles");
        assert_eq!(
            *self.turns.waits.borrow(),
            [(CHILD.to_owned(), TURN.to_owned())]
        );
    }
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
