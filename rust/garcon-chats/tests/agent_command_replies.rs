use std::{
    cell::{Cell, RefCell},
    process::Stdio,
    rc::Rc,
};

use async_trait::async_trait;
use garcon_cases::{CaseError, replay, round_tripped, text};
use garcon_chats::{
    agent_child_turn_replies::{
        AgentChildTurnReplies, ChildAdmission, ChildTurnReceipt, ChildTurnTerminals,
    },
    agent_command_rejections::AgentCommandRejections,
    agent_command_replies::{
        AgentCommandContext, AgentCommandControl, AgentCommandNotice, AgentCommandNotices,
        AgentCommandReplies, AgentCommandReplyContext, AgentCommandSource,
        GarconCommandRejectionSource, ServerControlDisposition, ServerControlInput,
    },
    agent_delegation::is_direct_delegated_child,
    agent_start_progress::AgentStartProgress,
};
use garcon_contract::{
    agent_start_progress::AgentStartProgressPhase,
    garcon_command_envelope::GARCON_ENVELOPE_COMMANDS,
    garcon_command_rejection::{
        GarconCommandIssue, GarconCommandIssueEdge, GarconCommandIssueReason,
    },
    garcon_command_results::AgentCommandOutcomeNoticeDetail,
    garcon_command_results::parse_agent_command_outcome,
    settings::DEFAULT_REMOTE_FEATURE_SETTINGS,
};
use garcon_js::ManualClock;
use garcon_ledger::{
    contracts::{TranscriptViewId, transcript_view_id},
    service::TranscriptLedgerService,
    sqlite_operations::LedgerResult,
    store::TranscriptLedgerStore,
};
use serde_json::{Value, json};
use tokio::{io::AsyncWriteExt, process::Command, task::LocalSet};
use tokio_util::sync::CancellationToken;

const CHAT: &str = "1000000000000001";
const VIEW: &str = "11111111-1111-4111-8111-111111111111";

#[test]
fn recorded_direct_child_checks_match() {
    replay(
        concat!(env!("CARGO_MANIFEST_DIR"), "/tests/cases/agent-delegation"),
        |function, args| {
            if function != "isDirectDelegatedChild" {
                return Err(CaseError::unhandled(function));
            }
            let string = |i| {
                text(function, args.get(i))?
                    .ok_or_else(|| CaseError::undeliverable("expected a string"))
            };
            let target = round_tripped(function, args.get(2))?;
            Ok(json!(is_direct_delegated_child(
                string(0)?,
                string(1)?,
                target
                    .as_deref()
                    .and_then(|target| target["parentChatId"].as_str())
            )))
        },
    );
}

struct Fixture {
    view: RefCell<Option<TranscriptViewId>>,
    events: RefCell<Vec<Value>>,
    signals: RefCell<Vec<CancellationToken>>,
    hold: Cell<bool>,
    fail: Cell<bool>,
}

impl Fixture {
    fn context(self: &Rc<Self>) -> AgentCommandReplyContext {
        AgentCommandReplyContext {
            chat_exists: Rc::new(|chat_id| chat_id == CHAT),
            notices: self.clone(),
            execution: self.clone(),
            chat_mutation_lock: Rc::default(),
            clock: Rc::new(ManualClock::new(0)),
            tasks: Default::default(),
        }
    }

    fn capture(&self, chat_id: &str, input: ServerControlInput, signal: &CancellationToken) {
        self.signals.borrow_mut().push(signal.clone());
        assert_eq!(input.created_at, "1970-01-01T00:00:00.000Z");
        self.events
            .borrow_mut()
            .push(json!({ "chatId": chat_id, "content": input.content,
            "transcriptViewId": input.transcript_view_id, "receipt": input.receipt }));
    }
}

impl Default for Fixture {
    fn default() -> Self {
        Self {
            view: RefCell::new(Some(transcript_view_id(VIEW).unwrap())),
            events: RefCell::default(),
            signals: RefCell::default(),
            hold: Cell::new(false),
            fail: Cell::new(false),
        }
    }
}

impl AgentCommandNotices for Fixture {
    fn existing_current_view(&self, _: &str) -> LedgerResult<Option<TranscriptViewId>> {
        Ok(self.view.borrow().clone())
    }

    fn append_notice(
        &self,
        chat_id: &str,
        view_id: &TranscriptViewId,
        notice: AgentCommandNotice,
    ) -> LedgerResult<()> {
        if notice.at.is_some() {
            assert_eq!(notice.at.as_deref(), Some("1970-01-01T00:00:00.000Z"));
        }
        self.events.borrow_mut().push(
            json!({ "chatId": chat_id, "viewId": view_id, "title": notice.title,
            "content": notice.content, "detail": notice.detail }),
        );
        Ok(())
    }
}

#[async_trait(?Send)]
impl AgentCommandControl for Fixture {
    async fn deliver_server_control_input(
        &self,
        chat_id: &str,
        input: ServerControlInput,
        signal: &CancellationToken,
    ) -> LedgerResult<ServerControlDisposition> {
        self.capture(chat_id, input, signal);
        Ok(ServerControlDisposition::Delivered)
    }

    async fn queue_server_control_input(
        &self,
        chat_id: &str,
        input: ServerControlInput,
        signal: &CancellationToken,
    ) -> LedgerResult<ServerControlDisposition> {
        self.capture(chat_id, input, signal);
        if self.hold.get() {
            signal.cancelled().await;
        }
        if self.fail.get() {
            return Err("Synthetic delivery failure".into());
        }
        Ok(ServerControlDisposition::Queued)
    }
}

fn candidates() -> Vec<GarconCommandIssue> {
    [
        ("ticket-create", GarconCommandIssueEdge::Leading),
        ("resume-agent", GarconCommandIssueEdge::Trailing),
    ]
    .into_iter()
    .map(|(name, edge)| GarconCommandIssue {
        command: *GARCON_ENVELOPE_COMMANDS
            .iter()
            .find(|command| command.as_str() == name)
            .unwrap(),
        reason: GarconCommandIssueReason::Malformed,
        edge,
    })
    .collect()
}

fn rejection_source() -> GarconCommandRejectionSource {
    GarconCommandRejectionSource {
        chat_id: CHAT.to_owned(),
        view_id: transcript_view_id(VIEW).unwrap(),
        notice_ordinal: 2,
    }
}

fn rejections(fixture: &Rc<Fixture>) -> AgentCommandRejections {
    AgentCommandRejections::new(
        fixture.context(),
        Rc::new(|| {
            let mut settings = DEFAULT_REMOTE_FEATURE_SETTINGS.agent_commands;
            settings.tickets = false;
            settings
        }),
    )
}

async fn oracle(input: Value) -> Vec<u8> {
    let mut child = Command::new("bun")
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/oracles/agent-command-replies.ts"
        ))
        .env("GARCON_LOG_LEVEL", "silent")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    stdin
        .write_all(&serde_json::to_vec(&input).unwrap())
        .await
        .unwrap();
    drop(stdin);
    let output = child.wait_with_output().await.unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    output.stdout
}

#[tokio::test]
async fn reply_and_rejection_match_original_bytes() {
    LocalSet::new().run_until(async {
        let fixture = Rc::new(Fixture::default());
        let rejections = rejections(&fixture);
        rejections.reject(rejection_source(), candidates());
        tokio::task::yield_now().await;
        let expected = oracle(json!({ "source": { "chatId": CHAT, "viewId": VIEW, "noticeOrdinal": 2 }, "issues": candidates() })).await;
        assert_eq!(serde_json::to_vec(&fixture.events.take()).unwrap(), expected);
        rejections.shutdown();

        let source = AgentCommandSource { chat_id: CHAT.to_owned(), view_id: transcript_view_id(VIEW).unwrap(), request_ordinal: 3,
            run_id: None, at: "1970-01-01T00:00:00.000Z".to_owned() };
        let detail = json!({ "type":"agent-start-outcome", "ref":"synthetic", "async":false, "requestViewId": VIEW,
            "requestOrdinal":3, "status":"completed", "chatId":"1000000000000002", "output": { "availability":"available", "completeness":"complete", "text":"x < y & z\nnext" } });
        let replies = AgentCommandReplies::new(fixture.context());
        let recorded = replies.record(&source, parse_agent_command_outcome(&detail).unwrap()).unwrap();
        replies.deliver(&source, &recorded, &CancellationToken::new()).await;
        let expected = oracle(json!({ "source": source, "detail": detail })).await;
        assert_eq!(serde_json::to_vec(&fixture.events.take()).unwrap(), expected);
    }).await;
}

#[tokio::test]
async fn fences_stale_and_discarded_rejections_and_does_not_retry() {
    LocalSet::new()
        .run_until(async {
            let fixture = Rc::new(Fixture::default());
            let rejections = rejections(&fixture);
            let old = fixture.view.take();
            rejections.reject(rejection_source(), candidates());
            tokio::task::yield_now().await;
            assert!(fixture.events.borrow().is_empty());
            fixture.view.replace(old);
            rejections.reject(rejection_source(), candidates());
            rejections.discard_source(CHAT);
            tokio::task::yield_now().await;
            assert!(fixture.events.borrow().is_empty());

            fixture.hold.set(true);
            fixture.fail.set(true);
            rejections.reject(rejection_source(), candidates());
            tokio::task::yield_now().await;
            assert_eq!(fixture.events.borrow().len(), 1);
            rejections.shutdown();
            assert!(fixture.signals.borrow()[0].is_cancelled());
            tokio::task::yield_now().await;
            rejections.reject(rejection_source(), candidates());
            tokio::task::yield_now().await;
            assert_eq!(fixture.events.borrow().len(), 1);
        })
        .await;
}

struct Terminals {
    waiting: Rc<Cell<bool>>,
}

impl ChildTurnTerminals for Terminals {
    fn wait_for_turn_terminal(
        &self,
        chat_id: &str,
        turn_id: &str,
        _: CancellationToken,
    ) -> futures::future::LocalBoxFuture<'static, LedgerResult<Option<ChildTurnReceipt>>> {
        assert_eq!((chat_id, turn_id), ("1000000000000002", "synthetic-turn"));
        self.waiting.set(true);
        Box::pin(async { Ok(Some(ChildTurnReceipt::Expired)) })
    }
}

#[tokio::test]
async fn observes_terminal_before_dispatch_and_records_it_after_acceptance() {
    LocalSet::new().run_until(async {
        let fixture = Rc::new(Fixture::default());
        let context = AgentCommandContext { replies: fixture.context(), is_enabled: Rc::new(|| true) };
        let waiting = Rc::new(Cell::new(false));
        let replies = AgentChildTurnReplies::new(context, Rc::new(Terminals { waiting: waiting.clone() }));
        let source = AgentCommandSource { chat_id: CHAT.to_owned(), view_id: transcript_view_id(VIEW).unwrap(), request_ordinal: 3,
            run_id: None, at: "1970-01-01T00:00:00.000Z".to_owned() };
        let detail = parse_agent_command_outcome(&json!({ "type":"agent-start-outcome", "ref":"synthetic", "async":false,
            "requestViewId":VIEW, "requestOrdinal":3, "status":"accepted", "chatId":"1000000000000002" })).unwrap();
        let AgentCommandOutcomeNoticeDetail::Child(detail) = detail else { panic!("expected child detail"); };
        replies.launch_child(source, |_| async move {
            Ok(Some(ChildAdmission { detail, turn_id: Some("synthetic-turn".to_owned()), recorded: true,
                start: Some(Box::new(move || assert!(waiting.get()))) }))
        });
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while fixture.events.borrow().len() < 3 { tokio::task::yield_now().await; }
        }).await.unwrap();
        let rows = fixture.events.borrow();
        assert!(rows[0]["content"].as_str().unwrap().contains("status=\"accepted\""));
        assert_eq!(rows[1]["detail"]["reason"], "receipt-expired");
        assert!(rows[2]["content"].as_str().unwrap().contains("status=\"result-unavailable\""));
    }).await;
}

#[tokio::test]
async fn records_interruption_once_and_rejects_late_phases() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let store = Rc::new(
                TranscriptLedgerStore::new(&root.path().to_string_lossy(), Default::default())
                    .unwrap(),
            );
            let ledger = TranscriptLedgerService::new(store, Default::default());
            let fixture = Rc::new(Fixture::default());
            let signal = CancellationToken::new();
            let progress = AgentStartProgress::new(
                fixture.clone(),
                &ledger,
                CHAT,
                "synthetic-turn",
                signal.clone(),
                Default::default(),
            )
            .unwrap();
            progress
                .report(AgentStartProgressPhase::PreparingContext, None)
                .unwrap();
            signal.cancel();
            progress
                .report(AgentStartProgressPhase::StartingAgent, None)
                .unwrap();
            let error: Box<dyn std::error::Error> = "Synthetic private failure".into();
            progress.fail(error.as_ref());
            tokio::task::yield_now().await;
            tokio::task::yield_now().await;
            let rows = fixture.events.borrow();
            let phases: Vec<_> = rows
                .iter()
                .map(|row| row["detail"]["phase"].as_str().unwrap())
                .collect();
            assert_eq!(phases, ["preparing-context", "interrupted"]);
            assert_eq!(rows[1]["content"], "Agent startup was interrupted.");
        })
        .await;
}
