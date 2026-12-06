use std::{cell::RefCell, path::Path, time::Duration};

use futures::future::LocalBoxFuture;
use garcon_cases::{CaseError, replay, unknown};
use garcon_chats::store::ChatRegistry;
use garcon_contract::queue_state::{QueueEntryKind, QueuePause, QueuePauseKind};
use garcon_js::OptionalNullable;
use garcon_ledger::{
    contracts::{TranscriptView, TranscriptViewStatus, transcript_view_id},
    sqlite_operations::LedgerResult,
    store::TranscriptReadSignal,
    view_reader::TranscriptViewAdoption,
};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::{sync::oneshot, task::LocalSet};

use crate::{
    command_support::{require_message_id, require_request_id},
    control_state::{
        StoredQueueEntry, StoredQueueEntryStatus, empty_stored_chat_execution_control,
    },
};

use super::*;

const CHAT: &str = "1000000000000001";
const VIEW: &str = "view-1";
const AT: &str = "2030-01-01T12:00:00.000Z";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Case {
    input: Input,
    policy: Option<String>,
    #[serde(default = "absent_selection")]
    selection: OptionalNullable<ScheduledPromptExecutionSelection>,
    blocked: Option<String>,
    replace_model_under_lock: Option<String>,
}

fn absent_selection() -> OptionalNullable<ScheduledPromptExecutionSelection> {
    OptionalNullable::ABSENT
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Input {
    chat_id: Option<String>,
    transcript_view_id: Option<String>,
    command: Option<String>,
    raw_command: Option<String>,
    busy_behavior: Option<ScheduledPromptBusyBehavior>,
    expected_selection: Option<ScheduledPromptExecutionSelection>,
    client_request_id: Option<String>,
    client_message_id: Option<String>,
}

#[derive(Default)]
struct View(RefCell<Vec<Value>>);

impl TranscriptViewAdoption for View {
    fn ensure<'a>(
        &'a self,
        key: &'a garcon_ledger::store::LedgerKey,
        signal: Option<TranscriptReadSignal<'a>>,
    ) -> LocalBoxFuture<'a, LedgerResult<TranscriptView>> {
        self.ensure_unmanaged(key.chat_id(), signal)
    }

    fn ensure_unmanaged<'a>(
        &'a self,
        chat: &'a str,
        _: Option<TranscriptReadSignal<'a>>,
    ) -> LocalBoxFuture<'a, LedgerResult<TranscriptView>> {
        Box::pin(async move {
            assert_eq!(chat, CHAT);
            self.0.borrow_mut().push(json!("current-view"));
            Ok(TranscriptView {
                view_id: transcript_view_id(VIEW).unwrap(),
                status: TranscriptViewStatus::Current,
                created_at: AT.into(),
                content_start_ordinal: 1,
            })
        })
    }
}

struct Fixture {
    support: CommandSupport,
    view: Rc<View>,
    selection: RefCell<Option<ScheduledPromptExecutionSelection>>,
    policy: AgentExecutionPolicy,
    blocked: Option<String>,
}

#[async_trait(?Send)]
impl LockedScheduledSend for Fixture {
    fn selection(&self, chat: &str) -> Option<ScheduledPromptExecutionSelection> {
        if chat != CHAT {
            return None;
        }
        self.selection.borrow().clone()
    }

    fn execution_policy(&self, chat: &str) -> ExecutionOperationResult<AgentExecutionPolicy> {
        assert_eq!(chat, CHAT);
        Ok(self.policy)
    }

    async fn current_view(&self, chat: &str) -> ExecutionOperationResult<String> {
        Ok(self
            .support
            .current_transcript_view(chat)
            .await?
            .view_id
            .to_string())
    }

    async fn assert_current_view(&self, chat: &str, view: &str) -> ExecutionOperationResult<()> {
        self.support
            .assert_current_transcript_view(chat, view)
            .await
    }

    fn owns_execution(&self, _: &str) -> bool {
        self.blocked.as_deref() == Some("busy")
    }

    async fn read_control(
        &self,
        _: &str,
    ) -> ExecutionOperationResult<StoredChatExecutionControlState> {
        let mut control = empty_stored_chat_execution_control("fixture");
        match self.blocked.as_deref() {
            Some("paused") => {
                control.pause = Some(QueuePause {
                    id: "pause".into(),
                    kind: QueuePauseKind::Manual {
                        paused_at: AT.into(),
                    },
                })
            }
            Some("queued") => control.entries.push(StoredQueueEntry {
                owner: None,
                raw_content: None,
                id: "existing".into(),
                content: "existing".into(),
                kind: QueueEntryKind::Turn,
                images: Vec::new(),
                revision: 1,
                status: StoredQueueEntryStatus::Queued,
                created_at: AT.into(),
                updated_at: AT.into(),
                submission: None,
            }),
            _ => (),
        }
        Ok(control)
    }

    async fn enqueue(
        &self,
        input: QueueEntryCreateCommandRequest,
        raw_command: Option<String>,
        deadline: f64,
    ) -> ExecutionOperationResult<String> {
        assert_eq!(input.chat_id.as_str(), CHAT);
        assert!(deadline.is_finite());
        let entry = "entry-1";
        let mut call = json!({
            "entry": entry, "content": input.content, "message": input.client_message_id, "view": input.transcript_view_id,
        });
        if let Some(raw) = raw_command {
            call["rawCommand"] = json!(raw);
        }
        self.view.0.borrow_mut().push(call);
        Ok(entry.into())
    }

    async fn run(&self, input: ScheduledRun, deadline: f64) -> ExecutionOperationResult<()> {
        assert_eq!(input.chat_id.as_str(), CHAT);
        assert!(deadline.is_finite());
        let mut call = json!({
            "command": input.command, "request": require_request_id(&input.client_request_id)?,
            "message": require_message_id(&input.client_message_id)?, "view": input.transcript_view_id,
        });
        if let Some(raw) = input.raw_command {
            call["rawCommand"] = json!(raw);
        }
        self.view.0.borrow_mut().push(call);
        Ok(())
    }
}

async fn run_case(test: Case) -> Value {
    let root = tempfile::tempdir().unwrap();
    let view = Rc::new(View::default());
    let transcripts = Rc::new(
        garcon_ledger::store::TranscriptLedgerStore::new_managed(
            root.path().to_str().unwrap(),
            Default::default(),
        )
        .unwrap(),
    );
    transcripts.register_chat_key(CHAT).unwrap();
    let support = CommandSupport {
        chats: ChatRegistry::open(root.path()).await.unwrap(),
        adoption: view.clone(),
        transcripts,
        chat_mutation_lock: Rc::default(),
        now: Rc::new(|| 0.0),
        tasks: Default::default(),
    };
    let selection = if test.selection.is_absent() {
        Some(ScheduledPromptExecutionSelection {
            agent_id: "shell".into(),
            agent_ownership_epoch: Some("epoch-1".into()),
            model: Some("notes".into()),
        })
    } else {
        test.selection.as_option().cloned()
    };
    let fixture = Rc::new(Fixture {
        support: support.clone(),
        view: view.clone(),
        selection: RefCell::new(selection),
        policy: if test.policy.as_deref() == Some("literal") {
            AgentExecutionPolicy::Literal
        } else {
            AgentExecutionPolicy::Conversation
        },
        blocked: test.blocked,
    });
    let input = ScheduledExistingChatInput {
        raw_command: test.input.raw_command,
        chat_id: test.input.chat_id.unwrap_or_else(|| CHAT.into()),
        command: test
            .input
            .command
            .unwrap_or_else(|| "  scheduled input  \n".into()),
        busy_behavior: test
            .input
            .busy_behavior
            .unwrap_or(ScheduledPromptBusyBehavior::Queue),
        client_request_id: test
            .input
            .client_request_id
            .unwrap_or_else(|| "scheduled-request".into()),
        client_message_id: test
            .input
            .client_message_id
            .unwrap_or_else(|| "scheduled-message".into()),
        expected_selection: test.input.expected_selection,
        transcript_view_id: test.input.transcript_view_id,
    };
    let result = if let Some(model) = test.replace_model_under_lock {
        let (entered, locked) = oneshot::channel();
        let (release, released) = oneshot::channel();
        let setting = tokio::task::spawn_local({
            let fixture = fixture.clone();
            async move {
                fixture
                    .support
                    .chat_mutation_lock
                    .run_exclusive(
                        &format!("chat:{CHAT}"),
                        || async {
                            entered.send(()).unwrap();
                            released.await.unwrap();
                            fixture.selection.borrow_mut().as_mut().unwrap().model = Some(model);
                        },
                        None,
                    )
                    .await
                    .unwrap();
            }
        });
        locked.await.unwrap();
        let pending = submit(&support, fixture.clone(), input);
        let (result, ()) = tokio::join!(pending, async {
            tokio::task::yield_now().await;
            release.send(()).unwrap();
            setting.await.unwrap();
        });
        result
    } else {
        submit(&support, fixture, input).await
    };
    match result {
        Ok(outcome) => json!({"outcome": outcome, "calls": &*view.0.borrow()}),
        Err(error) => {
            let error = error.downcast_ref::<CommandValidationError>().unwrap();
            json!({"error": {"code": error.code.as_str(), "message": error.message, "status": error.status}, "calls": &*view.0.borrow()})
        }
    }
}

#[tokio::test]
async fn scheduled_surrogate_reaches_both_direct_and_queued_delivery() {
    let source = r#""Shell source \ud800""#;
    for blocked in [None, Some("busy")] {
        let result = run_case(
            serde_json::from_value(json!({
                "input": {
                    "command": "Shell source \u{fffd}", "rawCommand": source,
                    "expectedSelection": { "agentId": "shell", "agentOwnershipEpoch": "epoch-1", "model": "notes" },
                },
                "policy": "literal", "blocked": blocked,
            }))
            .unwrap(),
        )
        .await;
        let calls = result["calls"].as_array().unwrap();
        assert_eq!(calls.last().unwrap()["rawCommand"], source);
        assert_eq!(
            result["outcome"]["type"],
            if blocked.is_some() { "queued" } else { "sent" }
        );
    }
}

#[test]
fn scheduled_sends_match_the_original() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let cases = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/cases/scheduled-send-commands");
    replay(cases, |function, args| {
        if function != "runScheduledSend" {
            return Err(CaseError::unhandled(function));
        }
        let input = unknown(function, args.first())?;
        let case = serde_json::from_value(input.into_owned())
            .map_err(|error| CaseError::undeliverable(error.to_string()))?;
        Ok(LocalSet::new().block_on(&runtime, async {
            tokio::time::timeout(Duration::from_secs(5), run_case(case))
                .await
                .unwrap()
        }))
    });
}
