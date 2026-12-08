use std::rc::Rc;

use garcon_contract::{
    chat_export_contracts::TranscriptExportFormat, chat_id::ChatId,
    handoff_sizing::DEFAULT_HANDOFF_CONTEXT_WINDOW_TOKENS, preambles::ChatPreambleSelection,
};
use garcon_js::{Number, json};
use garcon_ledger::{
    codec::{StoredLedgerRow, decode_stored_ledger_row},
    contracts::{LedgerRowData, LedgerRowDraft},
    store::{InitializeViewInput, TranscriptLedgerStore},
};
use garcon_stores::shares::{ShareIndexEntry, ShareSnapshotFormat, ShareSnapshotHeader};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::{
    handoff_artifact::{HandoffRenderRequest, render_stored_handoff},
    metadata_store::{MetadataTranscriptSource, ledger_transcript_source::LedgerMetadataSource},
    shares::{render_stored_share, upgrade_share},
    store::NewChatRegistryEntry,
    token_fitting::carryover::{CarryoverAssessment, assess_carryover},
    transcript_export::{
        TranscriptExportChatMetadata, TranscriptExportDocumentRequest, render_stored_export,
    },
};

const AT: &str = "2026-01-01T00:00:00.000Z";
const CHAT: &str = "1783725900000200";
const VIEW: &str = "synthetic-deep-view";
const PRIVATE_IMAGE: &str = "synthetic-image-bytes";

fn on_small_stack(check: impl FnOnce() + Send + 'static) {
    std::thread::Builder::new()
        .stack_size(1024 * 1024)
        .spawn(check)
        .unwrap()
        .join()
        .unwrap();
}

fn deep_row(tool_use: bool) -> StoredLedgerRow {
    let (kind, key, leaf) = if tool_use {
        (
            "write-stdin-tool-use",
            "input",
            r#"{"data":"synthetic leaf"}"#,
        )
    } else {
        (
            "tool-result",
            "content",
            r#"{"type":"image","data":"synthetic-image-bytes"}"#,
        )
    };
    // The ledger envelope, message, and leaf object consume three levels.
    let depth = json::MAX_JSON_DEPTH - 3;
    let nested = format!(
        "{}{leaf}{}",
        r#"{"nested":"#.repeat(depth),
        "}".repeat(depth)
    );
    StoredLedgerRow {
        view_id: VIEW.into(),
        ordinal: Number(1.0),
        kind: "provider-row".into(),
        at: AT.into(),
        client_message_id: None,
        payload_json: format!(
            r#"{{"providerMeta":null,"value":{{"type":"{kind}","timestamp":"{AT}","toolId":"synthetic-tool","{key}":{nested}}}}}"#
        ),
    }
}

fn metadata() -> TranscriptExportChatMetadata {
    TranscriptExportChatMetadata {
        id: ChatId::parse_str(CHAT).unwrap(),
        title: "Synthetic chat".into(),
        agent_id: "test".into(),
        model: Some("synthetic-model".into()),
    }
}

#[test]
fn export_redacts_the_deepest_image_on_a_small_worker_stack() {
    on_small_stack(|| {
        let output = render_stored_export(
            TranscriptExportDocumentRequest {
                chat: metadata(),
                transcript_view_id: VIEW.into(),
                last_ordinal: 1,
                generated_at: AT.into(),
                format: TranscriptExportFormat::Xml,
                exclusions: vec![],
            },
            vec![deep_row(false)],
            &CancellationToken::new(),
        )
        .unwrap();
        let output: Value = json::from_slice(&output).unwrap();
        assert_eq!(output["entryCount"], 1);
        let document = output["document"].as_str().unwrap();
        assert!(document.contains("[image body omitted from export]"));
        assert!(!document.contains(PRIVATE_IMAGE));
    });
}

#[test]
fn shares_publish_and_upgrade_a_depth_limit_row_on_a_small_worker_stack() {
    on_small_stack(|| {
        let header = ShareSnapshotHeader {
            entry: ShareIndexEntry {
                share_token: "synthetic-share".into(),
                chat_id: CHAT.into(),
                title: "Synthetic".into(),
                agent_id: "test".into(),
                model: "synthetic-model".into(),
                project_path: "/repo".into(),
                shared_at: AT.into(),
            },
            origin: None,
            message_count: 1,
            frozen_message_count: None,
        };
        let stop = CancellationToken::new();
        let share = render_stored_share(header, 1, vec![deep_row(false)], &stop).unwrap();
        assert_eq!(share.header.message_count, 1);
        let snapshot = std::str::from_utf8(&share.snapshot).unwrap();
        let (header, message) = snapshot.split_once('\n').unwrap();
        assert!(message.contains(PRIVATE_IMAGE));

        let legacy = format!(
            r#"{},"messages":[{message}]}}"#,
            header.strip_suffix('}').unwrap(),
        );
        let upgraded = upgrade_share(
            "synthetic-share",
            ShareSnapshotFormat::Document,
            legacy.as_bytes(),
            &stop,
        )
        .unwrap()
        .unwrap();
        assert_eq!(upgraded.header.message_count, 1);
        assert!(
            std::str::from_utf8(&upgraded.snapshot)
                .unwrap()
                .contains(PRIVATE_IMAGE)
        );
        assert!(
            std::str::from_utf8(&upgraded.text)
                .unwrap()
                .contains("Tool Result")
        );
    });
}

#[test]
fn handoff_artifact_fits_a_depth_limit_tool_call_on_a_small_worker_stack() {
    on_small_stack(|| {
        let artifact = render_stored_handoff(
            HandoffRenderRequest {
                chat: metadata(),
                transcript_view_id: VIEW.into(),
                last_ordinal: 1,
                context_window_tokens: DEFAULT_HANDOFF_CONTEXT_WINDOW_TOKENS,
            },
            vec![deep_row(true)],
            &CancellationToken::new(),
        )
        .unwrap()
        .unwrap();
        assert_eq!(artifact.included_entry_count, 1);
        assert_eq!(artifact.abridged_entry_count, 1);
        assert!(artifact.document.contains("write-stdin-tool-use"));
    });
}

#[test]
fn cold_preview_decodes_a_depth_limit_row_on_a_small_stack() {
    on_small_stack(|| {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(tokio::task::LocalSet::new().run_until(async {
            let directory = tempfile::tempdir().unwrap();
            let store = Rc::new(
                TranscriptLedgerStore::new_managed(
                    directory.path().to_str().unwrap(),
                    Default::default(),
                )
                .unwrap(),
            );
            let row = decode_stored_ledger_row(&deep_row(false)).unwrap();
            let _pin = store.pin_chat_for_test(CHAT).await.unwrap();
            store
                .initialize_current_view(
                    CHAT,
                    InitializeViewInput {
                        view_id: Some(row.view_id),
                        content_start_ordinal: 1,
                        rows: &[LedgerRowDraft {
                            at: row.at,
                            data: row.data,
                            provider_meta: row.provider_meta,
                        }],
                    },
                )
                .unwrap();
            let chat = ChatId::parse_str(CHAT).unwrap();
            let entry = NewChatRegistryEntry::new(
                chat.clone(),
                "test".into(),
                "synthetic-model".into(),
                "/repo".into(),
                ChatPreambleSelection {
                    revision: 0,
                    ordered_preamble_ids: vec![],
                },
            )
            .entry;
            let source = LedgerMetadataSource::new(store.clone());
            let preview = source
                .existing_preview(&entry, &chat)
                .unwrap()
                .unwrap()
                .preview
                .unwrap();
            assert_eq!(preview.last_message.as_deref(), Some("tool-result"));
        }));
    });
}

#[test]
fn token_fitting_projects_a_depth_limit_tool_call_on_a_small_worker_stack() {
    on_small_stack(|| {
        let row = decode_stored_ledger_row(&deep_row(true)).unwrap();
        let LedgerRowData::ProviderRow { message } = row.data else {
            panic!("expected a tool call");
        };
        let CarryoverAssessment::Complete { context } = assess_carryover(&[message]).unwrap()
        else {
            panic!("expected a bounded summary of the tool call");
        };
        assert!(context.prefix.contains("write-stdin"));
        assert!(context.prefix.contains("nested"));
    });
}
