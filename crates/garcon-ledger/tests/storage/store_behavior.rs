use std::{path::Path, process::Command, rc::Rc, time::Instant};

use garcon_contract::{
    chat_types::{AssistantMessage, ChatMessage, UserMessage},
    cli_presentation::{CliBodyDisclosure, CliRowFormat},
    preambles::{PREAMBLE_COMBINED_MAX_LENGTH, PendingPreambleBoundary, Preamble},
};
use garcon_interface::producer::AgentRunFailureDetail;
use garcon_js::json::from_slice;
use garcon_ledger::{
    contracts::{
        AppendChatRowRequest, AppendInputRequest, LedgerCliRowNoticeDetail, LedgerNoticeDetail,
        LedgerRowData, LedgerRowDraft, LedgerUserInputDetail, RunOrigin, RunOutcome,
        TranscriptView, transcript_view_id,
    },
    errors::{LedgerError, safe_fence_diagnostic},
    input_submission::input_detail,
    store::{InitializeViewInput, TranscriptLedgerStore, TranscriptLedgerStoreOptions},
};
use serde_json::{Value, json};

const AT: &str = "2026-11-28T09:00:00.000Z";

fn store(root: &Path) -> TranscriptLedgerStore {
    TranscriptLedgerStore::new(
        root.to_str().unwrap(),
        TranscriptLedgerStoreOptions {
            create_view_id: Some(Rc::new(|| transcript_view_id("view-test").unwrap())),
            now: Some(Rc::new(|| Ok(AT.into()))),
            connection_cache_size: Some(1),
            ..Default::default()
        },
    )
    .unwrap()
}

fn initialize(
    store: &TranscriptLedgerStore,
    chat: &str,
    rows: &[LedgerRowDraft],
) -> TranscriptView {
    store
        .initialize_current_view(
            chat,
            InitializeViewInput {
                view_id: None,
                content_start_ordinal: 1,
                rows,
            },
        )
        .unwrap()
}

fn assistant(text: &str) -> LedgerRowDraft {
    LedgerRowDraft {
        at: AT.into(),
        provider_meta: None,
        data: LedgerRowData::ProviderRow {
            message: ChatMessage::Assistant(AssistantMessage {
                timestamp: AT.into(),
                content: text.into(),
                questions: None,
            }),
        },
    }
}

fn run_ended(outcome: RunOutcome) -> LedgerRowDraft {
    LedgerRowDraft {
        at: AT.into(),
        provider_meta: None,
        data: LedgerRowData::RunEnded {
            outcome,
            origin: RunOrigin::Core,
            error: (outcome == RunOutcome::Failed).then(|| AgentRunFailureDetail {
                code: "SYNTHETIC_FAILURE".into(),
                message: Some("Synthetic failed run".into()),
            }),
        },
    }
}

fn input(id: &str, content: &str) -> LedgerUserInputDetail {
    input_detail(
        UserMessage {
            timestamp: AT.into(),
            content: content.into(),
            images: None,
            metadata: None,
            presentation: None,
        },
        Vec::new(),
        Some(id.into()),
        false,
    )
}

fn request<'a>(
    view: &'a TranscriptView,
    detail: &'a LedgerUserInputDetail,
) -> AppendInputRequest<'a> {
    AppendInputRequest {
        view_id: &view.view_id,
        at: AT,
        detail,
        excluded_ordinals: None,
        preamble_boundary: None,
        preambles: &[],
    }
}

#[test]
fn preamble_expansion_and_combination_keep_their_original_fence_cause_names() {
    let names = [
        "{{chat_id}}".repeat(PREAMBLE_COMBINED_MAX_LENGTH / 16 + 1),
        "x".repeat(PREAMBLE_COMBINED_MAX_LENGTH / 2),
    ]
    .map(|content| {
        let temp = tempfile::tempdir().unwrap();
        let store = store(temp.path());
        let chat_id = "1234567890123456";
        let view = initialize(&store, chat_id, &[]);
        let mut preamble: Preamble = serde_json::from_value(json!({
            "id": "01234567-0123-4123-8123-012345678901",
            "enabled": true, "title": "Synthetic", "content": content,
            "scope": {"type": "global"}, "agentIds": [],
            "tagFilter": {"mode": "any", "tags": []},
            "createdAt": AT, "updatedAt": AT,
        }))
        .unwrap();
        let first = preamble.clone();
        preamble.id =
            serde_json::from_value(json!("01234567-0123-4123-8123-012345678902")).unwrap();
        let error = store
            .append_input_and_compose(
                chat_id,
                AppendInputRequest {
                    preamble_boundary: Some(&PendingPreambleBoundary::NewChat {
                        ownership_epoch: "synthetic-epoch".into(),
                    }),
                    preambles: &[first, preamble],
                    ..request(&view, &input("synthetic-input", "synthetic content"))
                },
            )
            .unwrap_err();
        assert!(
            store
                .page(chat_id, &view.view_id, 10, None)
                .unwrap()
                .rows
                .is_empty()
        );
        safe_fence_diagnostic(error.as_ref()).cause_name
    });
    assert_eq!(names, ["TemplateExpansionTooLongError", "RangeError"]);
}

// TLV5-L02.01-STORE-UNIT-01
#[test]
fn commits_atomic_batches_with_dense_view_local_ordinals() {
    let temp = tempfile::tempdir().unwrap();
    let store = store(temp.path());
    assert!(store.existing_current_view("ledger").unwrap().is_none());
    assert!(
        !temp.path().join("ledger").exists(),
        "the lookup must not create storage"
    );
    let view = initialize(&store, "ledger", &[]);
    let part = store
        .append(
            "ledger",
            &view.view_id,
            &[assistant("same"), assistant("same")],
        )
        .unwrap();
    assert_eq!(
        part.iter().map(|row| row.ordinal).collect::<Vec<_>>(),
        [1, 2]
    );
    let third = store
        .append("ledger", &view.view_id, &[assistant("later")])
        .unwrap();
    assert_eq!(third[0].ordinal, 3);
    let newest = store.page("ledger", &view.view_id, 2, None).unwrap();
    assert_eq!(newest.next_before, Some(2));
    assert_eq!(newest.rows, [part[1].clone(), third[0].clone()]);
    let oldest = store
        .page("ledger", &view.view_id, 2, newest.next_before)
        .unwrap();
    assert_eq!(oldest.next_before, None);
    assert_eq!(oldest.rows, [part[0].clone()]);
    let other = initialize(&store, "other", &[]);
    assert_eq!(
        store
            .append("other", &other.view_id, &[assistant("other")])
            .unwrap()[0]
            .ordinal,
        1
    );
    assert_eq!(
        store
            .append("ledger", &view.view_id, &[assistant("after LRU reopen")])
            .unwrap()[0]
            .ordinal,
        4
    );
    let checkpoint = store.checkpoint_for_handoff("ledger").unwrap();
    assert_eq!(checkpoint.ordinal, 4);
    assert_eq!(checkpoint.log_frames, checkpoint.checkpointed_frames);
}

// TLV5-L11.05-STORE-UNIT-02
#[test]
fn preserves_a_write_fence_across_lru_eviction() {
    let temp = tempfile::tempdir().unwrap();
    let store = store(temp.path());
    let view = initialize(&store, "ledger", &[]);
    let draft = LedgerRowDraft {
        at: AT.into(),
        provider_meta: None,
        data: LedgerRowData::UserInput {
            detail: input("submission", "first"),
        },
    };
    store
        .append("ledger", &view.view_id, std::slice::from_ref(&draft))
        .unwrap();
    let error = store
        .append("ledger", &view.view_id, &[assistant("rolled back"), draft])
        .unwrap_err();
    assert_eq!(
        safe_fence_diagnostic(error.as_ref()).cause_code,
        "SQLITE_CONSTRAINT_UNIQUE"
    );
    initialize(&store, "other", &[]);
    assert_eq!(
        store
            .page("ledger", &view.view_id, 10, None)
            .unwrap()
            .rows
            .len(),
        1
    );
    assert!(matches!(
        store
            .append("ledger", &view.view_id, &[assistant("must never append")])
            .unwrap_err()
            .downcast_ref::<LedgerError>(),
        Some(LedgerError::Fenced { .. })
    ));
    assert!(store.checkpoint_for_handoff("ledger").is_err());
}

// TLV5-L04.04-CORE-UNIT-01
#[test]
fn deduplicates_a_committed_submission_without_redispatching_it() {
    let temp = tempfile::tempdir().unwrap();
    let store = store(temp.path());
    let view = initialize(&store, "ledger", &[]);
    let detail = input("submission", "first");
    let first = store
        .append_input_and_compose("ledger", request(&view, &detail))
        .unwrap();
    assert!(first.inserted);
    assert_eq!(first.prompt, std::slice::from_ref(&first.input));
    let retry = store
        .append_input_and_compose("ledger", request(&view, &detail))
        .unwrap();
    assert_eq!(retry.input, first.input);
    assert!(!retry.inserted);
    assert!(retry.prompt.is_empty());
    assert!(retry.committed_rows.is_empty());
    let other = input("submission", "changed");
    let error = store
        .append_input_and_compose("ledger", request(&view, &other))
        .unwrap_err();
    assert!(matches!(
        error.downcast_ref::<LedgerError>(),
        Some(LedgerError::SubmissionConflict { .. })
    ));
    let second = store
        .append_input_and_compose("ledger", request(&view, &input("second", "second")))
        .unwrap();
    assert_eq!(second.input.ordinal, 2);
    assert_eq!(second.prompt, [first.input, second.input.clone()]);
}

#[test]
fn qualifies_submission_retries_by_canonical_attachment_identity() {
    let temp = tempfile::tempdir().unwrap();
    let initial = store(temp.path());
    let view = initialize(&initial, "ledger", &[]);
    let mut detail = input("message-one", "same text");
    detail.attachments = garcon_js::json::from_str(
        r#"[{"kind":"image","data":"data:image/png;base64,YQ==","name":"diagram.png","mimeType":"image/png"}]"#,
    )
    .unwrap();
    let committed = initial
        .append_input_and_compose("ledger", request(&view, &detail))
        .unwrap();
    assert!(committed.inserted);
    initial.close().unwrap();

    let reopened = store(temp.path());
    detail.attachments = garcon_js::json::from_str(
        r#"[{"mimeType":"image/png","name":"diagram.png","data":"data:image/png;base64,YQ==","kind":"image"}]"#,
    )
    .unwrap();
    let retry = reopened
        .append_input_and_compose("ledger", request(&view, &detail))
        .unwrap();
    assert_eq!(retry.input, committed.input);
    assert!(!retry.inserted);
    assert!(retry.prompt.is_empty());
    assert!(retry.committed_rows.is_empty());

    detail.attachments[0].data = "data:image/png;base64,Yg==".into();
    let rejected = reopened
        .append_input_and_compose("ledger", request(&view, &detail))
        .unwrap_err();
    assert!(matches!(
        rejected.downcast_ref::<LedgerError>(),
        Some(LedgerError::SubmissionConflict { client_message_id }) if client_message_id == "message-one"
    ));
    let stored = reopened.page("ledger", &view.view_id, 10, None).unwrap();
    assert_eq!(stored.rows, [committed.input]);
}

#[test]
fn tlv5_chat_row_02_appends_and_deduplicates_chat_rows_without_fencing() {
    let temp = tempfile::tempdir().unwrap();
    let ledger = store(temp.path());
    let view = initialize(&ledger, "ledger", &[]);
    let original = LedgerCliRowNoticeDetail {
        client_message_id: "chat-row-1".into(),
        presentation: json!({"style": "notice"}).into(),
        format: CliRowFormat::Plain,
        disclosure: CliBodyDisclosure::Expanded,
        title: Some("Deployment".into()),
    };
    let message = "  notice content\n";
    let submit = |at: &str, message: &str, detail: &LedgerCliRowNoticeDetail| {
        ledger.append_chat_row_for_test(
            "ledger",
            AppendChatRowRequest {
                view_id: &view.view_id,
                at,
                message,
                detail,
            },
        )
    };
    let first = submit(
        AT,
        message,
        &LedgerCliRowNoticeDetail {
            title: Some("  Deployment  ".into()),
            ..original.clone()
        },
    )
    .unwrap();
    assert!(first.inserted);
    assert_eq!((first.row.ordinal, first.row.at.as_str()), (1, AT));
    assert!(matches!(&first.row.data, LedgerRowData::Notice {
        message: stored, detail: LedgerNoticeDetail::CliRow(detail),
    } if stored == message && detail == &original));
    let retry = submit("2026-11-28T09:00:01.000Z", message, &original).unwrap();
    assert!(!retry.inserted);
    assert_eq!(retry.row, first.row);

    let differences = [
        LedgerCliRowNoticeDetail {
            title: Some("Different title".into()),
            ..original.clone()
        },
        LedgerCliRowNoticeDetail {
            format: CliRowFormat::Markdown,
            ..original.clone()
        },
        LedgerCliRowNoticeDetail {
            disclosure: CliBodyDisclosure::Collapsed,
            ..original.clone()
        },
        LedgerCliRowNoticeDetail {
            presentation: json!({"style": "custom", "customStyle": {
                "lightAccent": "#7c3aed", "darkAccent": "#c4b5fd",
            }})
            .into(),
            ..original.clone()
        },
    ];
    for error in differences
        .iter()
        .map(|detail| submit(AT, message, detail).unwrap_err())
        .chain([
            submit(AT, "changed", &original).unwrap_err(),
            ledger
                .append_input_and_compose(
                    "ledger",
                    request(&view, &input("chat-row-1", "user collision")),
                )
                .unwrap_err(),
        ])
    {
        assert!(matches!(error.downcast_ref::<LedgerError>(), Some(
            LedgerError::SubmissionConflict { client_message_id }
        ) if client_message_id == "chat-row-1"));
    }
    let second = submit(
        AT,
        message,
        &LedgerCliRowNoticeDetail {
            client_message_id: "chat-row-2".into(),
            presentation: json!({"style": "info"}).into(),
            title: None,
            ..original
        },
    )
    .unwrap();
    assert!(second.inserted);
    assert_eq!(second.row.ordinal, 2);
    ledger.close().unwrap();
    assert_eq!(
        store(temp.path()).current_rows("ledger").unwrap(),
        [first.row, second.row]
    );
}

#[test]
fn rejects_a_chat_row_collision_with_an_existing_user_input_without_fencing() {
    let temp = tempfile::tempdir().unwrap();
    let store = store(temp.path());
    let view = initialize(&store, "ledger", &[]);
    let committed = store
        .append_input_and_compose(
            "ledger",
            request(&view, &input("message-one", "user input")),
        )
        .unwrap();
    let rejected = store
        .append_chat_row_for_test(
            "ledger",
            AppendChatRowRequest {
                view_id: &view.view_id,
                at: AT,
                message: "error content",
                detail: &LedgerCliRowNoticeDetail {
                    client_message_id: "message-one".into(),
                    presentation: json!({"style": "error"}).into(),
                    format: CliRowFormat::Plain,
                    disclosure: CliBodyDisclosure::Expanded,
                    title: None,
                },
            },
        )
        .unwrap_err();
    assert!(matches!(
        rejected.downcast_ref::<LedgerError>(),
        Some(LedgerError::SubmissionConflict { client_message_id }) if client_message_id == "message-one"
    ));
    let next = store
        .append("ledger", &view.view_id, &[assistant("still healthy")])
        .unwrap();
    assert_eq!(next[0].ordinal, 2);
    let stored = store.page("ledger", &view.view_id, 10, None).unwrap();
    assert_eq!(stored.rows, [committed.input, next[0].clone()]);
}

#[test]
fn composes_unanswered_inputs_through_interruptions_and_stops_at_provider_engagement() {
    let temp = tempfile::tempdir().unwrap();
    let store = store(temp.path());
    let view = initialize(&store, "ledger", &[]);
    let first = store
        .append_input_and_compose("ledger", request(&view, &input("a", "A")))
        .unwrap();
    store
        .append(
            "ledger",
            &view.view_id,
            &[run_ended(RunOutcome::Interrupted)],
        )
        .unwrap();
    let second = store
        .append_input_and_compose("ledger", request(&view, &input("b", "B")))
        .unwrap();
    assert_eq!(second.prompt, [first.input, second.input.clone()]);

    store
        .append("ledger", &view.view_id, &[assistant("answer")])
        .unwrap();
    let third = store
        .append_input_and_compose("ledger", request(&view, &input("c", "C")))
        .unwrap();
    assert_eq!(third.prompt, std::slice::from_ref(&third.input));

    let mut steer = input("steer", "steer");
    steer.steer = true;
    let steered = store
        .append_input_and_compose("ledger", request(&view, &steer))
        .unwrap();
    assert_eq!(steered.prompt, std::slice::from_ref(&steered.input));
}

fn assert_resend_stops_at(outcome: RunOutcome) {
    let temp = tempfile::tempdir().unwrap();
    let store = store(temp.path());
    let view = initialize(&store, "ledger", &[]);
    let first = store
        .append_input_and_compose("ledger", request(&view, &input("a", "A")))
        .unwrap();
    assert_eq!(store.resend_candidates("ledger").unwrap(), [first.input]);
    store
        .append("ledger", &view.view_id, &[run_ended(outcome)])
        .unwrap();
    assert!(store.resend_candidates("ledger").unwrap().is_empty());
    let next = store
        .append_input_and_compose("ledger", request(&view, &input("b", "B")))
        .unwrap();
    assert_eq!(next.prompt, std::slice::from_ref(&next.input));
}

#[test]
fn stops_the_resend_scan_at_a_finished_run() {
    assert_resend_stops_at(RunOutcome::Finished);
}

#[test]
fn stops_the_resend_scan_at_a_failed_run() {
    assert_resend_stops_at(RunOutcome::Failed);
}

#[test]
fn collects_a_prior_steer_in_the_next_turn_after_sending_it_alone() {
    let temp = tempfile::tempdir().unwrap();
    let store = store(temp.path());
    let view = initialize(&store, "ledger", &[assistant("earlier answer")]);
    let mut detail = input("steer", "steer");
    detail.steer = true;
    let steer = store
        .append_input_and_compose("ledger", request(&view, &detail))
        .unwrap();
    assert_eq!(steer.prompt, std::slice::from_ref(&steer.input));
    let next = store
        .append_input_and_compose("ledger", request(&view, &input("next", "next")))
        .unwrap();
    assert_eq!(next.prompt, [steer.input, next.input.clone()]);
}

#[test]
fn in_flight_provider_output_after_a_steer_stops_the_next_resend_scan() {
    let temp = tempfile::tempdir().unwrap();
    let store = store(temp.path());
    let view = initialize(&store, "ledger", &[assistant("earlier answer")]);
    let mut detail = input("steer", "steer");
    detail.steer = true;
    let steer = store
        .append_input_and_compose("ledger", request(&view, &detail))
        .unwrap();
    assert_eq!(store.resend_candidates("ledger").unwrap(), [steer.input]);
    store
        .append("ledger", &view.view_id, &[assistant("in-flight output")])
        .unwrap();
    assert!(store.resend_candidates("ledger").unwrap().is_empty());
    let next = store
        .append_input_and_compose("ledger", request(&view, &input("next", "next")))
        .unwrap();
    assert_eq!(next.prompt, std::slice::from_ref(&next.input));
}

#[test]
fn native_store_can_append_to_a_bun_created_view_and_bun_reads_the_result() {
    let temp = tempfile::tempdir().unwrap();
    let bun = |action| {
        let output = Command::new("bun")
            .args([
                concat!(env!("CARGO_MANIFEST_DIR"), "/tests/codec_store_oracle.ts"),
                action,
            ])
            .arg(temp.path())
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        from_slice::<Value>(&output.stdout).unwrap()
    };
    let before = bun("write");
    let rust = store(temp.path());
    let view = rust.current_view("synthetic-chat").unwrap().unwrap();
    let page = rust
        .page("synthetic-chat", &view.view_id, 10, None)
        .unwrap();
    assert_eq!(
        from_slice::<Value>(&serde_json::to_vec(&page.rows).unwrap()).unwrap(),
        before
    );
    let added = rust
        .append("synthetic-chat", &view.view_id, &[assistant("Rust append")])
        .unwrap();
    assert_eq!(added[0].ordinal, 4);
    rust.close().unwrap();
    let mut expected = page.rows;
    expected.extend(added);
    assert_eq!(
        bun("read"),
        from_slice::<Value>(&serde_json::to_vec(&expected).unwrap()).unwrap()
    );
}

#[test]
fn append_and_compose_scans_past_a_long_transparent_suffix_in_one_call() {
    let temp = tempfile::tempdir().unwrap();
    let store = store(temp.path());
    let notice = LedgerRowDraft {
        at: AT.into(),
        provider_meta: None,
        data: LedgerRowData::Notice {
            message: "Synthetic notice".into(),
            detail: LedgerNoticeDetail::Other(
                serde_json::json!({ "type": "chat-id-request" }).into(),
            ),
        },
    };
    let drafts = vec![notice; 20_000];
    let view = initialize(&store, "ledger", &drafts);
    initialize(&store, "bun", &drafts);
    store.current_view("ledger").unwrap();
    let detail = input("next", "next input");
    let started = Instant::now();
    let result = store
        .append_input_and_compose("ledger", request(&view, &detail))
        .unwrap();
    eprintln!(
        "Rust append-and-compose with 20,000 transparent rows: {:.2} ms",
        started.elapsed().as_secs_f64() * 1000.0
    );
    assert_eq!(result.input.ordinal, 20_001);
    assert_eq!(result.prompt, std::slice::from_ref(&result.input));
    store.close().unwrap();
    let original = Command::new("bun")
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/store_append_oracle.ts"
        ))
        .arg(temp.path())
        .arg("bun")
        .output()
        .unwrap();
    assert!(
        original.status.success(),
        "{}",
        String::from_utf8_lossy(&original.stderr)
    );
    eprint!("{}", String::from_utf8_lossy(&original.stderr));
    assert_eq!(
        from_slice::<Value>(&original.stdout).unwrap(),
        from_slice::<Value>(&serde_json::to_vec(&result).unwrap()).unwrap()
    );
}
