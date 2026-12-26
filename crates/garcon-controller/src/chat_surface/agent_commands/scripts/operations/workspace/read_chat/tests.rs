use std::{cell::RefCell, future::Future};

use garcon_contract::{
    chat_types::{AssistantMessage, ChatMessage},
    script_permissions::{
        DecideScriptApprovalRequest, EffectiveScriptRule, ScriptApprovalDecision,
        ScriptApprovalPresentation, ScriptPermissionValue, ScriptTurnProfile,
    },
};
use garcon_js::clock::ManualClock;
use garcon_ledger::{
    contracts::{LedgerRowData, LedgerRowDraft, transcript_view_id},
    store::{InitializeViewInput, StageViewInput},
};
use serde_json::json;
use tokio::task::LocalSet;

use crate::script_permissions::broker::{
    CurrentScriptPolicy, ScriptApprovalBroker, ScriptOperation, ScriptOrigin, ScriptPolicyStamp,
};

use super::*;

const CHAT: &str = "1796000000000300";
const SOURCE: &str = "1796000000000301";
const OFFLINE: &str = "00000000-0000-4000-8000-000000000003";
const OTHER: &str = "00000000-0000-4000-8000-000000000004";
const VIEW: &str = "00000000-0000-4000-8000-000000000005";
const AT: &str = "2026-01-01T00:00:00.000Z";
const BODY: &str = "Synthetic controller-owned history";

struct Fixture {
    registry: Rc<ChatRegistry>,
    store: Rc<TranscriptLedgerStore>,
    input: ReadChatRequest,
    _root: tempfile::TempDir,
}

fn initial_view(rows: &[LedgerRowDraft]) -> InitializeViewInput<'_> {
    InitializeViewInput {
        view_id: Some(transcript_view_id(VIEW).unwrap()),
        content_start_ordinal: 1,
        rows,
    }
}

impl Fixture {
    async fn new(body: Option<&str>) -> Self {
        let root = tempfile::tempdir().unwrap();
        let ledger_root = root.path().join("transcript-ledgers");
        let ledger_path = ledger_root.to_str().unwrap();
        if let Some(body) = body {
            TranscriptLedgerStore::seed_on_disk_for_test(
                ledger_path,
                Default::default(),
                CHAT,
                initial_view(&[LedgerRowDraft {
                    at: AT.into(),
                    data: LedgerRowData::ProviderRow {
                        message: ChatMessage::Assistant(AssistantMessage {
                            timestamp: AT.into(),
                            content: body.into(),
                            questions: None,
                        }),
                    },
                    provider_meta: None,
                }]),
            )
            .await
            .unwrap();
        }
        tokio::fs::write(root.path().join("chats.json"), json!({
            "version": 6, "sessions": {
                (CHAT): {
                    "agentId": "claude", "agentOwnershipEpoch": "fixture-epoch", "agentSettingsById": {},
                    "projectPath": "/synthetic", "executorId": OFFLINE, "carryOverSegments": [],
                    "nativeSeedReceipt": null, "carryOverMigrationQuarantine": null,
                    "parentChatId": null, "lineage": null
                }
            }
        }).to_string()).await.unwrap();
        let registry = ChatRegistry::open(root.path()).await.unwrap();
        let store =
            Rc::new(TranscriptLedgerStore::new_managed(ledger_path, Default::default()).unwrap());
        store.register_chat_key(CHAT).unwrap();
        let input = ReadChatRequest {
            text_limit: None,
            chat_id: ChatId::parse_str(CHAT).unwrap(),
            ordinal: None,
            before: 0,
            after: 0,
            limit: Some(1),
            included_categories: vec![],
            transcript_view_id: Some(VIEW.into()),
        };
        Self {
            _root: root,
            registry,
            store,
            input,
        }
    }

    async fn capture(&self) -> Option<TranscriptTarget> {
        TranscriptTarget::capture(&self.registry, &self.store, &self.input.chat_id, || true).await
    }

    async fn move_to(&self, executor: &str) {
        self.registry
            .install_agent_ownership(
                CHAT,
                Some(executor.to_owned()),
                "/synthetic".into(),
                Default::default(),
            )
            .await
            .unwrap()
            .unwrap();
    }

    async fn replace_view(&self) {
        self.store
            .replace_view_for_test(
                CHAT,
                StageViewInput {
                    view_id: transcript_view_id("00000000-0000-4000-8000-000000000006").unwrap(),
                    content_start_ordinal: 1,
                    rows: &[],
                },
            )
            .await
            .unwrap();
    }

    async fn recreate_ledger_with_same_view(&self) {
        self.store.delete_chat_for_test(CHAT).await.unwrap();
        self.store
            .seed_view_for_test(CHAT, initial_view(&[]))
            .await
            .unwrap();
    }

    async fn close(self) {
        self.registry.drain().await;
        self.store.close_for_test().await.unwrap();
    }
}

struct Approval {
    broker: Rc<ScriptApprovalBroker>,
    origin: ScriptOrigin,
    stamp: ScriptPolicyStamp,
    signal: CancellationToken,
}

impl Approval {
    fn new() -> Self {
        let stamp = ScriptPolicyStamp {
            workspace_generation: "synthetic".into(),
            executor_generation: "emitting-worker".into(),
            chat_generation: 1,
        };
        let broker = Rc::new(ScriptApprovalBroker::with_activities(
            Rc::new({
                let stamp = stamp.clone();
                move |_| {
                    Some(CurrentScriptPolicy {
                        stamp: stamp.clone(),
                        effective: garcon_contract::script_permissions::EffectiveScriptPolicy {
                            enabled: true,
                            rules: [(
                                ScriptPermissionKey::ReadChats,
                                EffectiveScriptRule {
                                    value: ScriptPermissionValue::Ask,
                                    constraint: None,
                                },
                            )]
                            .into_iter()
                            .collect(),
                        },
                    })
                }
            }),
            Rc::new(|_| ()),
            Rc::new(ManualClock::new(300_000)),
            garcon_chats::script_activities::ScriptActivityStore::no_notify(),
        ));
        let origin = ScriptOrigin {
            chat_id: ChatId::parse_str(SOURCE).unwrap(),
            transcript_view_id: "synthetic-source-view".into(),
            agent_ownership_epoch: "synthetic-source-owner".into(),
            executor_id: "local".into(),
            turn_id: "synthetic-source-turn".into(),
            profile: ScriptTurnProfile::Interactive,
            legacy: false,
        };
        Self {
            broker,
            origin,
            stamp,
            signal: CancellationToken::new(),
        }
    }

    async fn approve(
        &self,
        fixture: &Fixture,
        captured: &TranscriptTarget,
        drift: impl Future<Output = ()>,
    ) -> Authorized {
        let exact_digest = captured.binding(&fixture.input).unwrap();
        let operation = ScriptOperation {
            request_ordinal: 1,
            call_index: 0,
            rules: vec![ScriptPermissionKey::ReadChats],
            exact_digest,
            session_scope_digest: Some(exact_digest),
            presentation: ScriptApprovalPresentation {
                workflow: None,
                summary: "Read a synthetic transcript".into(),
                details: vec![CHAT.into()],
            },
        };
        let deadline = Instant::now() + std::time::Duration::from_secs(10);
        let policy = self.broker.snapshot(&self.origin).unwrap();
        let mut pending =
            Box::pin(
                self.broker
                    .authorize(&policy, operation.clone(), deadline, &self.signal),
            );
        assert!(futures::poll!(&mut pending).is_pending());
        let card = self.broker.views(&self.origin, &self.stamp).0.unwrap();
        drift.await;
        self.broker
            .decide(DecideScriptApprovalRequest {
                chat_id: self.origin.chat_id.clone(),
                approval_id: card.approval_id,
                decision: ScriptApprovalDecision::AllowSession,
            })
            .unwrap();
        Authorized {
            list_executor: Some("local".into()),
            approvals: self.broker.clone(),
            operation,
            permit: RefCell::new(Some(pending.await.unwrap())),
            proof: RefCell::default(),
            prior_disclosure: Rc::new(|| true),
            replaced: Rc::default(),
            deadline,
            check: Rc::new({
                let signal = self.signal.clone();
                move || !signal.is_cancelled()
            }),
        }
    }

    fn grants(&self) -> usize {
        self.broker.views(&self.origin, &self.stamp).1.len()
    }
}

#[tokio::test]
async fn reads_seeded_offline_target_from_a_cold_controller_ledger() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new(Some(BODY)).await;
            assert!(fixture.store.existing_current_view(CHAT).is_err());
            let target = fixture.capture().await.unwrap();
            assert_eq!(target.owner.executor_id, OFFLINE);
            let approval = Approval::new();
            let authorized = approval
                .approve(&fixture, &target, std::future::ready(()))
                .await;
            let outcome = target
                .read(
                    (&fixture.registry, &fixture.store),
                    &fixture.input,
                    &authorized,
                    Rc::new(|| true),
                    &approval.signal,
                    0,
                )
                .await
                .unwrap();
            let ScriptCallResult::ReadChat(window) = outcome.answer.unwrap() else {
                panic!("Expected transcript window");
            };
            let disclosure = outcome.disclosure.unwrap();
            assert_eq!(window.transcript_view_id, VIEW);
            assert_eq!(window.messages.len(), 1);
            assert!(matches!(&window.messages[0].entry.message, ChatMessage::Assistant(message) if message.content == BODY));
            assert!(disclosure());
            assert_eq!(approval.grants(), 1);
            super::super::tests::add_chat(&fixture.registry, "1796000000000310", None);
            let current = fixture.capture().await.unwrap();
            let mut operation = authorized.operation.clone();
            operation.exact_digest = current.binding(&fixture.input).unwrap();
            operation.session_scope_digest = Some(operation.exact_digest);
            let policy = approval.broker.snapshot(&approval.origin).unwrap();
            let retry = approval.broker.authorize(&policy, operation, authorized.deadline, &approval.signal);
            assert!(matches!(futures::poll!(Box::pin(retry)), std::task::Poll::Ready(Ok(_))));
            fixture.move_to(OTHER).await;
            fixture.move_to(OFFLINE).await;
            assert!(!disclosure());
            drop(disclosure);
            fixture.close().await;
        })
        .await;
}

#[tokio::test]
async fn repinning_uses_the_remaining_budget_after_approval() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new(Some(BODY)).await;
            let target = fixture.capture().await.unwrap();
            let approval = Approval::new();
            let mut authority = approval
                .approve(&fixture, &target, std::future::ready(()))
                .await;
            tokio::time::pause();
            let wait = std::time::Duration::from_secs(21);
            tokio::time::advance(wait).await;
            assert!(
                target
                    .pin_authorized(
                        &fixture.registry,
                        &fixture.store,
                        &authority,
                        || true,
                        &approval.signal
                    )
                    .await
                    .is_none()
            );
            authority.deadline += wait;
            tokio::time::resume();
            let pin = target
                .pin_authorized(
                    &fixture.registry,
                    &fixture.store,
                    &authority,
                    || true,
                    &approval.signal,
                )
                .await
                .unwrap();
            drop(pin);
            fixture.close().await;
        })
        .await;
}

#[tokio::test]
async fn unavailable_history_leaves_no_ledger_to_approve() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new(None).await;
            assert!(fixture.capture().await.is_none());
            assert!(fixture.store.existing_current_view(CHAT).unwrap().is_none());
            assert!(
                !fixture
                    .store
                    .ledger_directory_for_test(CHAT)
                    .join("ledger-v4.sqlite")
                    .exists()
            );
            fixture.close().await;
        })
        .await;
}

#[tokio::test]
async fn ownership_aba_and_view_or_ledger_replacement_during_approval_refuse_disclosure() {
    enum Drift {
        Ownership,
        View,
        Incarnation,
    }
    LocalSet::new()
        .run_until(async {
            for drift in [Drift::Ownership, Drift::View, Drift::Incarnation] {
                let fixture = Fixture::new(Some(BODY)).await;
                let target = fixture.capture().await.unwrap();
                let before = target.binding(&fixture.input).unwrap();
                let approval = Approval::new();
                let authorized = approval
                    .approve(&fixture, &target, async {
                        match drift {
                            Drift::Ownership => {
                                fixture.move_to(OTHER).await;
                                fixture.move_to(OFFLINE).await;
                            }
                            Drift::View => fixture.replace_view().await,
                            Drift::Incarnation => fixture.recreate_ledger_with_same_view().await,
                        }
                    })
                    .await;
                let current = TranscriptTarget::capture(
                    &fixture.registry,
                    &fixture.store,
                    &fixture.input.chat_id,
                    || true,
                )
                .await
                .unwrap();
                assert_ne!(before, current.binding(&fixture.input).unwrap());
                let outcome = target
                    .read(
                        (&fixture.registry, &fixture.store),
                        &fixture.input,
                        &authorized,
                        Rc::new(|| true),
                        &approval.signal,
                        0,
                    )
                    .await;
                assert!(matches!(outcome, Err(error) if error.code == "WORKSPACE_READ_REFUSED"));
                assert_eq!(approval.grants(), 0);
                fixture.close().await;
            }
        })
        .await;
}

#[tokio::test]
async fn authorized_explicit_stale_view_and_oversized_anchor_report_safe_script_codes() {
    LocalSet::new()
        .run_until(async {
            let oversized = "x".repeat(garcon_contract::script::SCRIPT_MAX_VALUE_BYTES);
            for (expected, code) in [
                ("synthetic-stale-view", "STALE_TRANSCRIPT_VIEW"),
                (VIEW, "RESULT_TOO_LARGE"),
            ] {
                let mut fixture = Fixture::new(Some(&oversized)).await;
                fixture.input.ordinal = Some(1);
                fixture.input.limit = None;
                fixture.input.transcript_view_id = Some(expected.into());
                let target = fixture.capture().await.unwrap();
                let approval = Approval::new();
                let authorized = approval
                    .approve(&fixture, &target, std::future::ready(()))
                    .await;
                let outcome = target
                    .read(
                        (&fixture.registry, &fixture.store),
                        &fixture.input,
                        &authorized,
                        Rc::new(|| true),
                        &approval.signal,
                        0,
                    )
                    .await
                    .unwrap();
                let error = outcome.answer.unwrap_err();
                assert_eq!(error.code, code);
                if code == "RESULT_TOO_LARGE" {
                    assert!(error.message.contains("56 KiB"));
                    assert!(error.message.contains("text_limit"));
                    assert!(error.message.contains("export_chat"));
                }
                assert!(!error.message.contains(CHAT));
                assert!(!error.message.contains(VIEW));
                let disclosure = outcome.disclosure.unwrap();
                assert!(disclosure());
                approval.signal.cancel();
                assert!(!disclosure());
                drop(disclosure);
                fixture.close().await;
            }
        })
        .await;
}

#[tokio::test]
async fn stored_tool_output_shares_one_text_budget_per_message() {
    use garcon_contract::{
        chat_types::ToolResultMessage, transcript_entry_categories::TranscriptEntryOptionalCategory,
    };
    LocalSet::new()
        .run_until(async {
            let mut fixture = Fixture::new(None).await;
            let long = "界é".repeat(20000);
            let rows = [
                json!({"raw":long}),
                json!({"items":[
                    {"type":"text","text":"a"},
                    {"type":"content","content":{"type":"text","text":long}}
                ]}),
            ]
            .into_iter()
            .enumerate()
            .map(|(i, content)| LedgerRowDraft {
                at: AT.into(),
                provider_meta: None,
                data: LedgerRowData::ProviderRow {
                    message: ChatMessage::ToolResult(ToolResultMessage::new(
                        AT.into(),
                        format!("tool-{i}"),
                        garcon_js::json::Opaque::from_value(content),
                        false,
                        None,
                    )),
                },
            })
            .collect::<Vec<_>>();
            fixture
                .store
                .seed_view_for_test(CHAT, initial_view(&rows))
                .await
                .unwrap();
            fixture.input.limit = Some(2);
            fixture.input.text_limit = Some(3);
            fixture.input.included_categories = vec![TranscriptEntryOptionalCategory::ToolResults];
            let target = fixture.capture().await.unwrap();
            let approval = Approval::new();
            let authorized = approval
                .approve(&fixture, &target, std::future::ready(()))
                .await;
            let outcome = target
                .read(
                    (&fixture.registry, &fixture.store),
                    &fixture.input,
                    &authorized,
                    Rc::new(|| true),
                    &approval.signal,
                    0,
                )
                .await
                .unwrap();
            let ScriptCallResult::ReadChat(window) = outcome.answer.unwrap() else {
                panic!("expected chat")
            };
            assert_eq!(window.messages.len(), 2);
            assert!(window.messages.iter().all(|row| row.text_truncated));
            let entries = serde_json::to_value(window.messages).unwrap();
            assert_eq!(entries[0]["message"]["content"]["raw"], "界é界");
            let items = &entries[1]["message"]["content"]["items"];
            assert_eq!(items[0]["text"], "a");
            assert_eq!(items[1]["content"]["text"], "界é");
            fixture.close().await;
        })
        .await;
}
