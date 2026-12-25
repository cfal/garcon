use crate::{
    contracts::{LedgerCliRowNoticeDetail, LedgerRow, TranscriptView},
    errors::LedgerError,
    presentation::ledger_rows_to_messages,
    projection::{frozen_conversation_drafts, message_for_conversation_row},
    service::{TranscriptCommitEvent, TranscriptCommitWork},
    store::TranscriptLedgerStoreOptions,
};
use garcon_contract::{
    chat_types::{ErrorMessage, parse_chat_message},
    cli_presentation::{CliBodyDisclosure, CliRowFormat},
};
use garcon_interface::producer::{AgentProducedRow, AgentProducerEvent};
use rusqlite::Connection;

use super::*;

const NATIVE: &str = "Synthetic native prompt";
const ANSWER: &str = "Synthetic native answer";
const BOUNDARY: &str = "Synthetic visible boundary prompt";

fn draft(data: LedgerRowData) -> LedgerRowDraft {
    LedgerRowDraft {
        at: AT.into(),
        provider_meta: None,
        data,
    }
}

fn input(content: &str, client_message_id: &str) -> LedgerRowDraft {
    draft(LedgerRowData::UserInput {
        detail: LedgerUserInputDetail {
            client_message_id: Some(client_message_id.into()),
            message: user(content.into()),
            attachments: vec![],
            steer: false,
            preamble_boundary: None,
            preamble_prefix_receipt: None,
        },
    })
}

fn output(content: &str) -> LedgerRowDraft {
    draft(LedgerRowData::ProviderRow {
        message: assistant(content),
    })
}

fn current_drafts() -> [LedgerRowDraft; 3] {
    [
        draft(LedgerRowData::Session {
            detail: AgentEstablishedSession {
                native_seed_receipt: None,
                ..session()
            },
        }),
        input("Synthetic old current prompt", "old-current"),
        output("Synthetic old current answer"),
    ]
}

async fn plain(root: &Path, frozen_extra: Vec<LedgerRowDraft>) -> Fixture {
    let counter = Cell::new(0);
    let store = Rc::new(
        TranscriptLedgerStore::new_managed(
            root.to_str().unwrap(),
            TranscriptLedgerStoreOptions {
                now: Some(Rc::new(|| Ok(AT.into()))),
                create_view_id: Some(Rc::new(move || {
                    let next = counter.get() + 1;
                    counter.set(next);
                    transcript_view_id(&format!("replacement-view-{next}")).unwrap()
                })),
                ..Default::default()
            },
        )
        .unwrap(),
    );
    let mut frozen = vec![
        input("Synthetic frozen prompt", "frozen-1"),
        output("Synthetic frozen answer"),
    ];
    frozen.extend(frozen_extra);
    let boundary = frozen.len() as u64 + 1;
    frozen.extend(current_drafts());
    let f = fixture_with_rows(store, &frozen, boundary).await;
    f.registry.pending.take();
    f
}

fn batch(messages: Vec<ChatMessage>) -> LedgerResult<Vec<AgentImportedTranscriptRow>> {
    Ok(messages
        .into_iter()
        .map(|message| AgentImportedTranscriptRow {
            message,
            provider_meta: None,
        })
        .collect())
}

impl Fixture {
    fn native(&self, chunks: NativeChunks) {
        self.history.chunks.set(Some(chunks));
    }

    fn regular_native(&self) {
        self.native(vec![batch(vec![
            ChatMessage::User(user(NATIVE.into())),
            assistant(ANSWER),
        ])]);
    }

    async fn cutover(&self) -> LedgerResult<TranscriptView> {
        self.reload_with(TranscriptReloadOptions::default()).await
    }

    fn append(&self, rows: &[LedgerRowDraft]) -> Vec<LedgerRow> {
        let current = self.store.current_view(CHAT).unwrap().unwrap();
        self.store.append(CHAT, &current.view_id, rows).unwrap()
    }

    fn contents(&self) -> Vec<String> {
        self.store
            .current_rows(CHAT)
            .unwrap()
            .iter()
            .filter_map(message_for_conversation_row)
            .map(|message| match message {
                ChatMessage::User(message) => message.content,
                ChatMessage::Assistant(message) => message.content,
                _ => panic!("the fixture expects text conversation rows"),
            })
            .collect()
    }

    async fn finish(&self) {
        self.pin.take();
        self.reload.drain().await;
        self.ledger.drain_commit_notifications().await;
        self.ledger.drain_managed_for_shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn atomically_repeats_replacement_while_preserving_one_frozen_conversation_prefix() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let f = plain(root.path(), vec![]).await;
            let mut previous = transcript_view_id(SOURCE).unwrap();
            let mut lease = f.ledger.open_producer(CHAT, "shell").unwrap();
            for _ in 0..2 {
                f.regular_native();
                let replaced = f.cutover().await.unwrap();
                assert_ne!(replaced.view_id, previous);
                assert_eq!(replaced.content_start_ordinal, 3);
                assert!(f.store.replay_rows(CHAT, &previous, 0, 0, 1).is_err());
                assert!(
                    f.store
                        .replay_rows(CHAT, &transcript_view_id(SOURCE).unwrap(), 0, 0, 1)
                        .is_err()
                );
                let rows = f.store.current_rows(CHAT).unwrap();
                assert_eq!(
                    rows.iter().map(|row| row.data.kind()).collect::<Vec<_>>(),
                    [
                        "user-input",
                        "provider-row",
                        "session",
                        "user-input",
                        "provider-row"
                    ]
                );
                let ids: Vec<_> = rows
                    .iter()
                    .filter_map(|row| match &row.data {
                        LedgerRowData::UserInput { detail } => {
                            Some(detail.client_message_id.as_deref())
                        }
                        _ => None,
                    })
                    .collect();
                assert_eq!(ids, [Some("frozen-1"), None]);
                assert_eq!(
                    f.contents(),
                    [
                        "Synthetic frozen prompt",
                        "Synthetic frozen answer",
                        NATIVE,
                        ANSWER
                    ]
                );
                assert!(
                    matches!(f.store.current_session(CHAT).unwrap().unwrap().data,
                LedgerRowData::Session { detail } if detail.agent_session_id == SESSION)
                );
                assert!(lease.closed());
                lease = f.reopened_lease.borrow().as_ref().unwrap().clone();
                assert!(!lease.closed());
                previous = replaced.view_id;
            }
            f.finish().await;
        })
        .await;
}

#[tokio::test]
async fn reports_progress_per_native_batch_before_saving() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let f = plain(root.path(), vec![]).await;
            f.native(vec![
                batch(vec![ChatMessage::User(user(NATIVE.into()))]),
                batch(vec![assistant(ANSWER), assistant("Synthetic follow-up")]),
            ]);
            let progress = Rc::new(RefCell::new(Vec::new()));
            f.reload_with(TranscriptReloadOptions {
                on_progress: Some(Rc::new({
                    let progress = progress.clone();
                    move |update| {
                        progress.borrow_mut().push((update.phase, update.rows));
                        Ok(())
                    }
                })),
                ..Default::default()
            })
            .await
            .unwrap();
            use ChatReloadPhase::{Reading, Saving};
            assert_eq!(
                *progress.borrow(),
                [(Reading, 0), (Reading, 1), (Reading, 3), (Saving, 3)]
            );
            f.finish().await;
        })
        .await;
}

#[tokio::test]
async fn leaves_the_old_view_current_and_reopens_its_producer_on_native_iteration_failure() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let f = plain(root.path(), vec![]).await;
            let old_lease = f.ledger.open_producer(CHAT, "shell").unwrap();
            let before = f.store.current_rows(CHAT).unwrap();
            f.native(vec![
                batch(vec![ChatMessage::User(user(NATIVE.into()))]),
                Err("Synthetic native iteration failure".into()),
            ]);
            assert_eq!(
                f.cutover().await.unwrap_err().to_string(),
                "Synthetic native iteration failure"
            );
            assert_eq!(f.store.current_rows(CHAT).unwrap(), before);
            assert!(old_lease.closed());
            let reopened = f.reopened_lease.borrow().as_ref().unwrap().clone();
            assert!(!reopened.closed());
            reopened
                .sink()
                .publish(AgentProducerEvent::Rows {
                    rows: vec![AgentProducedRow {
                        message: assistant("Synthetic output after failed reload"),
                        provider_meta: None,
                    }],
                })
                .unwrap();
            assert_eq!(
                f.contents().last().unwrap(),
                "Synthetic output after failed reload"
            );
            assert_eq!(
                f.store
                    .current_view(CHAT)
                    .unwrap()
                    .unwrap()
                    .view_id
                    .as_str(),
                SOURCE
            );
            f.finish().await;
        })
        .await;
}

#[tokio::test]
async fn retries_only_the_selected_history_and_keeps_a_native_unanswered_tail() {
    LocalSet::new().run_until(async {
        let root = tempfile::tempdir().unwrap();
        let f = plain(root.path(), vec![]).await;
        let missing = std::fs::File::open(root.path().join("missing-native.jsonl")).unwrap_err();
        f.native(vec![Err(missing.into())]);
        let error = f.cutover().await.unwrap_err();
        assert_eq!(error.downcast_ref::<std::io::Error>().unwrap().kind(), std::io::ErrorKind::NotFound);
        assert_eq!(f.store.current_view(CHAT).unwrap().unwrap().view_id.as_str(), SOURCE);

        f.native(vec![batch(vec![ChatMessage::User(user(NATIVE.into()))])]);
        let first = f.cutover().await.unwrap();
        assert_eq!(f.contents(), ["Synthetic frozen prompt", "Synthetic frozen answer", NATIVE]);
        let resend = f.store.resend_candidates(CHAT).unwrap();
        assert!(matches!(resend.as_slice(), [row] if row.ordinal == 4
            && matches!(&row.data, LedgerRowData::UserInput { detail }
                if detail.message.content == NATIVE && detail.attachments.is_empty())));
        assert!(!serde_json::to_string(&f.store.current_rows(CHAT).unwrap()).unwrap().contains("inter-agent-send-request"));

        let command = "<garcon-send-message to=\"1787974832309199\" hide-sender=\"false\">\nSynthetic message body\n</garcon-send-message>";
        f.native(vec![batch(vec![ChatMessage::User(user(NATIVE.into())), assistant(command)])]);
        let second = f.cutover().await.unwrap();
        assert_ne!(first.view_id, second.view_id);
        let rows = f.store.current_rows(CHAT).unwrap();
        let notices = rows.iter().filter_map(|row| match &row.data {
            LedgerRowData::Notice { detail: LedgerNoticeDetail::Other(detail), .. } => Some(detail.as_value()),
            _ => None,
        }).collect::<Vec<_>>();
        assert_eq!(notices, [&json!({
            "type": "inter-agent-send-request", "recipients": ["1787974832309199"],
            "hideSender": false, "body": "Synthetic message body",
        })]);
        assert_eq!(f.history.loads.get(), 3);
        f.finish().await;
    }).await;
}

#[tokio::test]
async fn cuts_over_validly_empty_history_and_uses_the_late_session_fact() {
    LocalSet::new()
        .run_until(async {
            for late_session in [false, true] {
                let root = tempfile::tempdir().unwrap();
                let f = plain(root.path(), vec![]).await;
                let mut established = AgentEstablishedSession {
                    native_seed_receipt: None,
                    ..session()
                };
                if late_session {
                    let lease = f.ledger.open_producer(CHAT, "shell").unwrap();
                    f.ledger.begin_run(CHAT, Some("synthetic-run")).unwrap();
                    f.ledger.interrupt_run(CHAT).unwrap().unwrap();
                    established.agent_session_id = "late-native-session".into();
                    established.native_session.as_mut().unwrap().value =
                        json!({"nativeId": "late-native-id"}).into();
                    lease
                        .sink()
                        .publish(AgentProducerEvent::Session {
                            session: established.clone(),
                        })
                        .unwrap();
                }
                f.native(vec![batch(vec![])]);
                let view = f.cutover().await.unwrap();
                assert_ne!(view.view_id.as_str(), SOURCE);
                assert_eq!(view.content_start_ordinal, 3);
                assert_eq!(
                    f.contents(),
                    ["Synthetic frozen prompt", "Synthetic frozen answer"]
                );
                assert_eq!(
                    f.store
                        .current_rows(CHAT)
                        .unwrap()
                        .iter()
                        .map(|row| row.data.kind())
                        .collect::<Vec<_>>(),
                    ["user-input", "provider-row", "session"]
                );
                let request = f.history.requests.borrow()[0].clone();
                assert_eq!(
                    request.agent_session_id.as_deref(),
                    Some(established.agent_session_id.as_str())
                );
                assert_eq!(request.native_session, established.native_session);
                assert!(
                    matches!(f.store.current_session(CHAT).unwrap().unwrap().data,
                LedgerRowData::Session { detail } if detail == established)
                );
                assert!(
                    f.store
                        .replay_rows(CHAT, &transcript_view_id(SOURCE).unwrap(), 0, 0, 1)
                        .is_err()
                );
                f.finish().await;
            }
        })
        .await;
}

fn notice(message: &str, detail: Value) -> LedgerRowDraft {
    draft(LedgerRowData::Notice {
        message: message.into(),
        detail: LedgerNoticeDetail::Other(detail.into()),
    })
}

#[tokio::test]
async fn reopens_the_old_view_producer_when_reload_cutover_rolls_back() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let f = plain(root.path(), vec![]).await;
            let lease = f.ledger.open_producer(CHAT, "shell").unwrap();
            let before = f.store.current_rows(CHAT).unwrap();
            let db = Connection::open(root.path().join(CHAT).join("ledger-v4.sqlite")).unwrap();
            db.execute_batch(
                "
                CREATE TRIGGER reject_demotion BEFORE UPDATE OF status ON transcript_views
                WHEN OLD.status = 'current' AND NEW.status = 'staging'
                BEGIN SELECT RAISE(ABORT, 'synthetic cutover rollback'); END;
            ",
            )
            .unwrap();
            let replacements = Rc::new(Cell::new(0));
            let _subscription = f.ledger.subscribe(Rc::new({
                let replacements = replacements.clone();
                move |event| {
                    if matches!(&*event, TranscriptCommitEvent::ViewReplaced { .. }) {
                        replacements.set(replacements.get() + 1);
                    }
                    TranscriptCommitWork::Complete(Ok(()))
                }
            }));
            f.regular_native();
            let failure = f.cutover().await.unwrap_err();
            assert!(matches!(
                failure.downcast_ref::<LedgerError>(),
                Some(LedgerError::Fenced { .. })
            ));
            assert_eq!(f.store.current_rows(CHAT).unwrap(), before);
            f.ledger.drain_commit_notifications().await;
            assert_eq!(replacements.get(), 0);
            assert!(lease.closed());
            let reopened = f.reopened_lease.borrow().as_ref().unwrap().clone();
            assert!(!reopened.closed());
            let error = reopened
                .sink()
                .publish(AgentProducerEvent::Rows {
                    rows: vec![AgentProducedRow {
                        message: assistant("Synthetic fenced output"),
                        provider_meta: None,
                    }],
                })
                .unwrap_err();
            assert!(matches!(
                error.downcast_ref::<LedgerError>(),
                Some(LedgerError::Fenced { .. })
            ));
            assert_eq!(f.store.current_rows(CHAT).unwrap(), before);
            f.finish().await;
        })
        .await;
}

#[tokio::test]
async fn copies_publication_gap_and_command_evidence_through_a_fork_seed_and_repeated_reload() {
    LocalSet::new().run_until(async {
        let messages = [
            json!({"type": "command-output", "timestamp": AT, "commandId": "command-1", "channel": "stdout",
                "format": "markdown", "content": "```text\nSynthetic prefix", "offset": 0,
                "context": {"executorId": "local", "projectPath": "/synthetic"}}),
            json!({"type": "transcript-notice", "timestamp": AT, "content": "Reload native history.",
                "title": "Output not delivered", "detail": {"type": "publication-gap"}}),
            json!({"type": "command-result", "timestamp": AT, "commandId": "command-1",
                "result": {"outcome": "finished", "exitCode": 0, "signal": null, "capture": "complete",
                    "cwd": {"kind": "reported", "path": "/synthetic"}}}),
        ].map(|message| parse_chat_message(&message).unwrap().expect("known evidence message"));
        let frozen = messages.iter().cloned().map(|message| match message {
            ChatMessage::Notice(notice) => draft(LedgerRowData::Notice {
                message: notice.content,
                detail: LedgerNoticeDetail::Other(
                    json!({"type": "publication-gap", "title": notice.title}).into(),
                ),
            }),
            message => draft(LedgerRowData::ProviderRow { message }),
        }).collect();
        let root = tempfile::tempdir().unwrap();
        let f = plain(root.path(), frozen).await;
        let drafts = frozen_conversation_drafts(
            &f.store.current_rows(CHAT).unwrap(),
            &transcript_view_id("fork-view").unwrap(),
        );
        let fork = f.store.pin_chat_for_test("fork-1").await.unwrap();
        f.store.initialize_current_view("fork-1", InitializeViewInput {
            view_id: Some(transcript_view_id("fork-view").unwrap()),
            content_start_ordinal: drafts.len() as u64 + 1, rows: &drafts,
        }).unwrap();
        let evidence = |chat| ledger_rows_to_messages(chat, &f.store.current_rows(chat).unwrap())
            .into_iter().filter(|message| matches!(message, ChatMessage::CommandOutput(_) | ChatMessage::CommandResult(_) | ChatMessage::Notice(_)))
            .collect::<Vec<_>>();
        assert_eq!(evidence("fork-1"), messages);
        for _ in 0..2 {
            f.regular_native();
            f.cutover().await.unwrap();
            assert_eq!(evidence(CHAT), messages);
        }
        drop(fork);
        f.finish().await;
    }).await;
}

fn dropped_rows(label: &str) -> Vec<LedgerRowDraft> {
    let cli = |style: &str| {
        draft(LedgerRowData::Notice {
            message: format!("Synthetic {label} CLI {style}"),
            detail: LedgerNoticeDetail::CliRow(LedgerCliRowNoticeDetail {
                client_message_id: format!("{label}-{style}"),
                presentation: json!({"style": style}).into(),
                format: CliRowFormat::Plain,
                disclosure: CliBodyDisclosure::Expanded,
                title: None,
            }),
        })
    };
    vec![
        cli("notice"),
        cli("error"),
        draft(LedgerRowData::ProviderRow {
            message: ChatMessage::Error(ErrorMessage {
                timestamp: AT.into(),
                content: format!("Synthetic {label} provider error"),
            }),
        }),
    ]
}

#[tokio::test]
async fn retains_quarantine_but_drops_ordinary_notices_cli_rows_and_provider_errors() {
    LocalSet::new().run_until(async {
        let quarantine = json!({"type": "carryover-migration-quarantine", "artifactId": "artifact-1", "errorCode": "CARRYOVER_PARSE_FAILED"});
        let mut frozen = dropped_rows("frozen");
        frozen.push(notice("Synthetic frozen ordinary notice", json!({"type": "ordinary-notice"})));
        frozen.push(notice("Synthetic quarantine", quarantine.clone()));
        let root = tempfile::tempdir().unwrap();
        let f = plain(root.path(), frozen).await;
        f.append(&dropped_rows("current"));
        f.regular_native();
        let replacement = f.cutover().await.unwrap();
        assert_eq!(replacement.content_start_ordinal, 4);
        let rows = f.store.current_rows(CHAT).unwrap();
        let notices: Vec<_> = rows.iter().filter(|row| matches!(row.data, LedgerRowData::Notice { .. })).collect();
        assert!(matches!(notices.as_slice(), [row] if matches!(&row.data,
            LedgerRowData::Notice { message, detail: LedgerNoticeDetail::Other(detail) }
            if message == "Synthetic quarantine" && detail.as_value() == &quarantine)));
        let encoded = serde_json::to_string(&rows).unwrap();
        for removed in ["frozen CLI", "current CLI", "frozen provider error", "current provider error", "ordinary-notice"] {
            assert!(!encoded.contains(removed), "{encoded}");
        }
        f.finish().await;
    }).await;
}

fn boundary_drafts(prompt: &str) -> Vec<LedgerRowDraft> {
    let mut row = input(prompt, "boundary-id");
    let LedgerRowData::UserInput { detail } = &mut row.data else {
        unreachable!()
    };
    detail.preamble_boundary = Some(boundary());
    detail.preamble_prefix_receipt = Some(preamble().receipt);
    vec![
        notice(
            "Preambles applied",
            json!({
                "type": "preamble-application",
                "preambles": [{"id": "3502b645-222b-49d2-ac39-1c91f9fb1174", "title": "Synthetic rules"}],
            }),
        ),
        row,
    ]
}

fn prefixed(prompt: &str) -> ChatMessage {
    ChatMessage::User(user(format!("{}{prompt}", preamble().prefix)))
}

fn assert_reconstructed(f: &Fixture, prompt: &str) {
    let rows = f.store.current_rows(CHAT).unwrap();
    let [notice, input] = rows
        .windows(2)
        .find(|window| {
            matches!(&window[0].data,
        LedgerRowData::Notice { detail: LedgerNoticeDetail::Other(detail), .. }
        if detail.as_value()["type"] == "preamble-application")
        })
        .unwrap()
    else {
        unreachable!()
    };
    let expected = boundary_drafts(prompt);
    assert_eq!(notice.data, expected[0].data);
    assert!(matches!(&input.data, LedgerRowData::UserInput { detail }
        if detail.message.content == prompt && detail.preamble_boundary == Some(boundary())
            && detail.preamble_prefix_receipt == Some(preamble().receipt)));
    assert!(
        !serde_json::to_string(&rows)
            .unwrap()
            .contains("Synthetic private preamble")
    );
}

#[tokio::test]
async fn preserves_completed_preamble_evidence_until_native_history_catches_up_and_across_reloads()
{
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let f = plain(root.path(), vec![]).await;
            let mut drafts = boundary_drafts(BOUNDARY);
            drafts.push(output("Synthetic completed live answer"));
            drafts.push(draft(LedgerRowData::RunEnded {
                outcome: RunOutcome::Finished,
                origin: RunOrigin::Provider,
                error: None,
            }));
            f.append(&drafts);
            let before = f.store.current_rows(CHAT).unwrap();
            f.regular_native();
            let error = f.cutover().await.unwrap_err();
            let error = as_domain_error(error.as_ref()).unwrap();
            assert_eq!(
                (error.code, error.retryable),
                (ErrorCode::HISTORY_LOAD_FAILED, true)
            );
            assert_eq!(f.store.current_rows(CHAT).unwrap(), before);
            for _ in 0..2 {
                f.native(vec![batch(vec![
                    ChatMessage::User(user(NATIVE.into())),
                    assistant(ANSWER),
                    prefixed(BOUNDARY),
                    assistant("Synthetic completed native answer"),
                ])]);
                f.cutover().await.unwrap();
                assert_reconstructed(&f, BOUNDARY);
            }
            assert_eq!(f.history.loads.get(), 3);
            f.finish().await;
        })
        .await;
}

#[tokio::test]
async fn preserves_receipts_across_repeated_reload_of_control_shaped_boundary_inputs() {
    LocalSet::new().run_until(async {
        for (native_prompt, stored_prompt) in [
            (
                "<garcon-chat-id>1787836573296800</garcon-chat-id>",
                "<garcon-chat-id>1787836573296800</garcon-chat-id>",
            ),
            (
                "<garcon-message from=\"1787974832309199\">\nSynthetic message body\n</garcon-message>",
                "Synthetic message body",
            ),
        ] {
            let root = tempfile::tempdir().unwrap();
            let f = plain(root.path(), vec![]).await;
            f.append(&boundary_drafts(native_prompt));
            for _ in 0..2 {
                f.native(vec![batch(vec![prefixed(native_prompt)])]);
                f.cutover().await.unwrap();
                assert_reconstructed(&f, stored_prompt);
            }
            f.finish().await;
        }
    }).await;
}

#[tokio::test]
async fn accepts_history_without_an_unlaunched_boundary_and_clears_a_zero_match_proof_before_reading()
 {
    LocalSet::new()
        .run_until(async {
            for zero_match in [false, true] {
                let root = tempfile::tempdir().unwrap();
                let f = plain(root.path(), vec![]).await;
                if zero_match {
                    let boundary = PendingPreambleBoundary::Fork {
                        ownership_epoch: "owner-1".into(),
                    };
                    let mut row = input(BOUNDARY, "zero-match-boundary");
                    let LedgerRowData::UserInput { detail } = &mut row.data else {
                        unreachable!()
                    };
                    detail.preamble_boundary = Some(boundary.clone());
                    f.registry.pending.replace(Some(boundary));
                    f.append(&[row]);
                } else {
                    f.append(&boundary_drafts(BOUNDARY));
                }
                f.regular_native();
                let registry = f.registry.clone();
                let history = f.history.clone();
                f.reload_with(TranscriptReloadOptions {
                    on_progress: Some(Rc::new(move |update| {
                        if update.phase == ChatReloadPhase::Reading && update.rows == 0 {
                            assert!(registry.pending.borrow().is_none());
                            assert_eq!(registry.clears.get(), usize::from(zero_match));
                            assert_eq!(registry.flushes.get(), 1);
                            assert_eq!(history.loads.get(), 0);
                        }
                        Ok(())
                    })),
                    ..Default::default()
                })
                .await
                .unwrap();
                assert_eq!(
                    f.contents(),
                    [
                        "Synthetic frozen prompt",
                        "Synthetic frozen answer",
                        NATIVE,
                        ANSWER
                    ]
                );
                let encoded = serde_json::to_string(&f.store.current_rows(CHAT).unwrap()).unwrap();
                for private in [
                    "preamble-application",
                    BOUNDARY,
                    "Synthetic private preamble",
                ] {
                    assert!(!encoded.contains(private), "{encoded}");
                }
                f.finish().await;
            }
        })
        .await;
}
