use garcon_base::log::{LogLevel, LogMethod, ScopedLogger, Sink};
use garcon_cases::{CaseError, replay, unknown};
use garcon_contract::chat_types::{AssistantMessage, AssistantProgressMessage, UserMessage};
use garcon_interface::producer::AgentRunFailureDetail;
use garcon_ledger::contracts::{
    LedgerRow, LedgerUserInputDetail, RunOrigin, TranscriptView, TranscriptViewStatus,
    transcript_view_id,
};
use serde::Deserialize;
use serde_json::json;
use std::{cell::Cell, time::Duration};
use tokio::{sync::oneshot, task::LocalSet};

use super::*;

const AT: &str = "2024-01-01T00:00:00Z";

#[derive(Deserialize)]
#[serde(untagged)]
enum Text {
    String(String),
    Repeated { repeat: String, count: usize },
}

impl Text {
    fn take(self) -> String {
        match self {
            Self::String(content) => content,
            Self::Repeated { repeat, count } => repeat.repeat(count),
        }
    }
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Settings {
    title: Option<Text>,
    first_message: Option<String>,
    project_path: Option<String>,
    agent_id: Option<String>,
    recipient: Option<String>,
    policy: Option<AgentExecutionPolicy>,
    enabled: Option<bool>,
    configured: Option<bool>,
    missing: Option<bool>,
}

impl AttentionHost for Settings {
    fn telegram_enabled(&self) -> Fallible<bool> {
        Ok(self.enabled.unwrap_or(true))
    }

    fn recipient_chat_id(&self) -> String {
        self.recipient.clone().unwrap_or_else(|| "99999".to_owned())
    }

    fn chat(&self, _: &str) -> Option<AttentionChat> {
        (!self.missing.unwrap_or(false)).then(|| AttentionChat {
            agent_id: self.agent_id.clone().unwrap_or_else(|| "claude".to_owned()),
            project_path: self
                .project_path
                .clone()
                .unwrap_or_else(|| "/home/user/repo".to_owned()),
        })
    }

    fn chat_execution_policy(&self, _: &str) -> Fallible<AgentExecutionPolicy> {
        Ok(self.policy.unwrap_or(AgentExecutionPolicy::Conversation))
    }

    fn chat_name(&self, _: &str) -> Option<String> {
        match self.title.as_ref()? {
            Text::String(title) => Some(title.clone()),
            Text::Repeated { repeat, count } => Some(repeat.repeat(*count)),
        }
    }

    fn first_message(&self, _: &str) -> Option<String> {
        self.first_message.clone()
    }
}

struct Script {
    configured: bool,
    delivered: bool,
    sent: RefCell<Vec<(String, String, &'static str)>>,
}

impl AttentionTelegram for Script {
    fn is_configured(&self) -> bool {
        self.configured
    }

    fn send_html(&self, recipient: &str, html: &str) -> Pin<Box<dyn Future<Output = bool>>> {
        self.sent
            .borrow_mut()
            .push((recipient.to_owned(), html.to_owned(), "HTML"));
        Box::pin(std::future::ready(self.delivered))
    }
}

#[derive(Clone, Default)]
struct DeliveryLog(Rc<RefCell<Vec<(LogMethod, String)>>>);

impl Sink for DeliveryLog {
    fn write(&self, method: LogMethod, line: &str) {
        self.0.borrow_mut().push((method, line.to_owned()));
    }
}

#[tokio::test]
async fn logs_the_garcon_chat_id_when_telegram_delivery_fails() {
    LocalSet::new()
        .run_until(async {
            let recipient = "telegram-recipient-1";
            let chat = "garcon-chat-1";
            let script = Rc::new(Script {
                configured: true,
                delivered: false,
                sent: RefCell::default(),
            });
            let logs = DeliveryLog::default();
            let mut tracker = AttentionTracker::new(
                Rc::new(Settings {
                    recipient: Some(recipient.into()),
                    ..Settings::default()
                }),
                script.clone(),
            );
            tracker.logger = Rc::new(ScopedLogger::with_sink(
                "notifications:attention-tracker",
                LogLevel::Debug,
                logs.clone(),
            ));
            event(
                &tracker,
                Action {
                    chat: Some(chat.into()),
                    event: Event::Finished { text: None, turn: None },
                },
            );
            tracker.chat_idle(chat);
            tracker.stop();
            tracker.drain().await;

            let sent = script.sent.borrow();
            assert_eq!(sent.len(), 1);
            assert_eq!(sent[0].0, recipient);
            assert_eq!(
                *logs.0.borrow(),
                [(LogMethod::Warn, format!(
                    "[notifications:attention-tracker] attention: telegram delivery failed for chat {chat}"
                ))]
            );
        })
        .await;
}

struct ParkedDelivery {
    gate: RefCell<Option<(oneshot::Sender<()>, oneshot::Receiver<()>)>>,
    delivered: Rc<Cell<bool>>,
}

impl AttentionTelegram for ParkedDelivery {
    fn is_configured(&self) -> bool {
        true
    }

    fn send_html(&self, _: &str, _: &str) -> Pin<Box<dyn Future<Output = bool>>> {
        let (started, release) = self.gate.take().expect("one delivery");
        let delivered = self.delivered.clone();
        Box::pin(async move {
            started.send(()).unwrap();
            release.await.unwrap();
            delivered.set(true);
            true
        })
    }
}

#[tokio::test(start_paused = true)]
async fn shutdown_drains_an_admitted_delivery_and_rejects_new_deliveries() {
    LocalSet::new()
        .run_until(async {
            let (started, entered) = oneshot::channel();
            let (release, gate) = oneshot::channel();
            let delivered = Rc::new(Cell::new(false));
            let tracker = AttentionTracker::new(
                Rc::new(Settings::default()),
                Rc::new(ParkedDelivery {
                    gate: RefCell::new(Some((started, gate))),
                    delivered: delivered.clone(),
                }),
            );
            tracker.notify(
                "chat",
                Some("Test prompt"),
                Some("Test answer"),
                None,
                || true,
            );
            tokio::time::timeout(Duration::from_secs(5), entered)
                .await
                .unwrap()
                .unwrap();
            tracker.stop();
            tracker.notify("chat", Some("Too late"), None, None, || true);
            assert!(
                tokio::time::timeout(Duration::ZERO, tracker.drain())
                    .await
                    .is_err()
            );
            assert!(!delivered.get());
            release.send(()).unwrap();
            tokio::time::timeout(Duration::from_secs(5), tracker.drain())
                .await
                .unwrap();
            assert!(delivered.get());
        })
        .await;
}

#[derive(Deserialize)]
struct Action {
    chat: Option<String>,
    #[serde(flatten)]
    event: Event,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
enum Event {
    Input {
        text: Text,
        #[serde(default)]
        steer: bool,
    },
    Assistant {
        text: Text,
    },
    Failure {
        text: Text,
        turn: Option<String>,
    },
    Finished {
        text: Option<Text>,
        turn: Option<String>,
    },
    Failed {
        text: Option<Text>,
        turn: Option<String>,
        code: Option<String>,
    },
    Interrupted {
        turn: Option<String>,
    },
    Stop {
        outcome: ChatStopOutcome,
        turn: Option<String>,
    },
    Permission {
        id: String,
        #[serde(default)]
        inert: bool,
    },
    Cancelled {
        id: String,
    },
    Idle,
    Remove,
    Replace,
}

fn event(tracker: &AttentionTracker, action: Action) {
    let chat = action.chat.as_deref().unwrap_or("c1");
    let view_id = transcript_view_id("view-1").unwrap();
    let row = |data| LedgerRow {
        view_id: view_id.clone(),
        ordinal: 1,
        at: AT.to_owned(),
        provider_meta: None,
        data,
    };
    let rows = |data| {
        tracker.transcript_committed(&TranscriptCommitEvent::Rows {
            chat_id: chat.to_owned(),
            view_id: view_id.clone(),
            rows: vec![row(data)],
            queued_input: false,
        })
    };
    let ended = |turn: Option<String>, outcome, error, final_response| {
        tracker.transcript_committed(&TranscriptCommitEvent::RunEnded {
            chat_id: chat.to_owned(),
            view_id: view_id.clone(),
            run_id: turn.unwrap_or_else(|| "run-1".to_owned()),
            row: Box::new(row(LedgerRowData::RunEnded {
                outcome,
                origin: RunOrigin::Provider,
                error,
            })),
            final_response,
            working_directory: None,
        });
    };
    let permission = |data, inert: bool| {
        tracker.transcript_committed(&TranscriptCommitEvent::Permission {
            chat_id: chat.to_owned(),
            view_id: view_id.clone(),
            run_id: (!inert).then(|| "run-1".to_owned()),
            row: Box::new(row(data)),
        });
    };
    match action.event {
        Event::Input { text, steer } => rows(LedgerRowData::UserInput {
            detail: LedgerUserInputDetail {
                client_message_id: None,
                message: UserMessage {
                    timestamp: AT.to_owned(),
                    content: text.take(),
                    images: None,
                    metadata: None,
                    presentation: None,
                },
                attachments: Vec::new(),
                steer,
                preamble_boundary: None,
                preamble_prefix_receipt: None,
            },
        }),
        Event::Assistant { text } => rows(LedgerRowData::ProviderRow {
            message: ChatMessage::Assistant(AssistantMessage {
                timestamp: AT.to_owned(),
                content: text.take(),
                questions: None,
            }),
        }),
        Event::Finished { text, turn } => ended(
            turn,
            RunOutcome::Finished,
            None,
            text.map(|text| AgentFinalResponse::Text { text: text.take() }),
        ),
        Event::Failed { text, turn, code } => ended(
            turn,
            RunOutcome::Failed,
            code.map(|code| AgentRunFailureDetail {
                code,
                message: text.map(Text::take),
            }),
            None,
        ),
        Event::Interrupted { turn } => ended(turn, RunOutcome::Interrupted, None, None),
        Event::Permission { id, inert } => permission(
            LedgerRowData::PermissionRequested {
                lifecycle: LedgerPermissionLifecycle::Requested {
                    permission_occurrence_id: id,
                    requested_tool: LedgerPermissionTool::ToolUse(Box::new(
                        ToolUseChatMessage::Bash {
                            timestamp: AT.to_owned(),
                            tool_id: "tool-1".to_owned(),
                            command: "true".to_owned(),
                            description: None,
                        },
                    )),
                    options: Vec::new(),
                    reason: None,
                },
            },
            inert,
        ),
        Event::Cancelled { id } => permission(
            LedgerRowData::PermissionCancelled {
                lifecycle: LedgerPermissionLifecycle::Cancelled {
                    permission_occurrence_id: id,
                    reason: None,
                },
            },
            false,
        ),
        Event::Failure { text, turn } => tracker.turn_failed(chat, &text.take(), turn.as_deref()),
        Event::Stop { outcome, turn } => tracker.session_stopped(chat, outcome, turn.as_deref()),
        Event::Idle => tracker.chat_idle(chat),
        Event::Remove => tracker.chat_removed(chat),
        Event::Replace => tracker.transcript_committed(&TranscriptCommitEvent::ViewReplaced {
            chat_id: chat.to_owned(),
            previous_view_id: view_id,
            view: TranscriptView {
                view_id: transcript_view_id("view-2").unwrap(),
                status: TranscriptViewStatus::Current,
                created_at: AT.to_owned(),
                content_start_ordinal: 1,
            },
        }),
    }
}

#[test]
fn original_attention_tracker_cases_match() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    replay(
        concat!(env!("CARGO_MANIFEST_DIR"), "/tests/cases/attention-tracker"),
        |function, args| {
            if function != "attention" {
                return Err(CaseError::unhandled(function));
            }
            let settings: Settings =
                serde_json::from_value(unknown(function, args.first())?.into_owned()).unwrap();
            let actions: Vec<Action> =
                serde_json::from_value(unknown(function, args.get(1))?.into_owned()).unwrap();
            let script = Rc::new(Script {
                configured: settings.configured.unwrap_or(true),
                delivered: true,
                sent: RefCell::default(),
            });
            let tracker = AttentionTracker::new(Rc::new(settings), script.clone());
            let local = LocalSet::new();
            runtime.block_on(local.run_until(async {
                for action in actions {
                    event(&tracker, action);
                    tokio::task::yield_now().await;
                }
            }));
            runtime.block_on(local);
            Ok(json!(script.sent.take()))
        },
    );
}

#[tokio::test]
async fn progress_updates_stay_out_of_notification_excerpts() {
    LocalSet::new()
        .run_until(async {
            for (kind, quoted) in [("assistant", true), ("assistant-progress", false)] {
                let script = Rc::new(Script {
                    configured: true,
                    delivered: true,
                    sent: RefCell::default(),
                });
                let tracker = AttentionTracker::new(Rc::new(Settings::default()), script.clone());
                let action = |value: serde_json::Value| {
                    event(&tracker, serde_json::from_value(value).unwrap());
                };
                action(json!({"chat":"c1","kind":"input","text":"Synthetic prompt"}));
                if kind == "assistant-progress" {
                    let view_id = transcript_view_id("view-1").unwrap();
                    tracker.transcript_committed(&TranscriptCommitEvent::Rows {
                        chat_id: "c1".to_owned(),
                        view_id: view_id.clone(),
                        rows: vec![LedgerRow {
                            view_id,
                            ordinal: 1,
                            at: AT.to_owned(),
                            provider_meta: None,
                            data: LedgerRowData::ProviderRow {
                                message: ChatMessage::AssistantProgress(AssistantProgressMessage {
                                    timestamp: AT.to_owned(),
                                    content: "Synthetic interim text".to_owned(),
                                }),
                            },
                        }],
                        queued_input: false,
                    });
                } else {
                    action(json!({"chat":"c1","kind":"assistant","text":"Synthetic interim text"}));
                }
                action(json!({"chat":"c1","kind":"finished","text":null,"turn":"run-1"}));
                action(json!({"chat":"c1","kind":"idle"}));
                tracker.stop();
                tracker.drain().await;
                let sent = script.sent.borrow();
                assert_eq!(sent.len(), 1, "{kind}");
                assert!(
                    sent[0].1.contains("Synthetic prompt"),
                    "{kind}: {}",
                    sent[0].1
                );
                assert_eq!(
                    sent[0].1.contains("Synthetic interim text"),
                    quoted,
                    "{kind}: {}",
                    sent[0].1
                );
            }
        })
        .await;
}

#[test]
fn replaces_half_surrogates_at_the_boundary() {
    assert_eq!(truncate("a\u{1f600}bc", 3), "a\u{fffd}\u{2026}");
}

pub(crate) fn script_probe() -> (
    Rc<AttentionTracker>,
    tokio::sync::mpsc::UnboundedReceiver<String>,
) {
    struct Probe(tokio::sync::mpsc::UnboundedSender<String>);
    impl AttentionTelegram for Probe {
        fn is_configured(&self) -> bool {
            true
        }

        fn send_html(&self, _: &str, html: &str) -> Pin<Box<dyn Future<Output = bool>>> {
            Box::pin(std::future::ready(self.0.send(html.to_owned()).is_ok()))
        }
    }
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let tracker = AttentionTracker::new(Rc::new(Settings::default()), Rc::new(Probe(tx)));
    (Rc::new(tracker), rx)
}
