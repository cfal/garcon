use std::{future::ready, rc::Rc};

use futures::future::LocalBoxFuture;
use garcon_contract::{
    chat_export_contracts::TranscriptExportFormat,
    chat_types::{AssistantMessage, ChatMessage},
    error_codes::ErrorCode,
};
use garcon_interface::domain_error::as_domain_error;
use garcon_ledger::{
    contracts::{LedgerRowData, LedgerRowDraft, TranscriptView},
    sqlite_operations::LedgerResult,
    store::{InitializeViewInput, LedgerKey, TranscriptLedgerStore, TranscriptReadSignal},
    view_reader::{StoredTranscriptSnapshot, TranscriptViewAdoption, TranscriptViewReader},
};

use super::*;
use crate::{
    handoff_artifact::{HandoffRenderRequest, render_stored_handoff},
    transcript_export::{
        TranscriptExportChatMetadata, TranscriptExportDocumentRequest, render_stored_export,
        with_document_snapshot,
    },
};

const CHAT: &str = "1785337200123456";
const AT: &str = "2026-01-01T00:00:00.000Z";

struct ExistingView(TranscriptView);

impl TranscriptViewAdoption for ExistingView {
    fn ensure<'a>(
        &'a self,
        _: &'a LedgerKey,
        _: Option<TranscriptReadSignal<'a>>,
    ) -> LocalBoxFuture<'a, LedgerResult<TranscriptView>> {
        Box::pin(ready(Ok(self.0.clone())))
    }
}

fn row(content: &str) -> LedgerRowDraft {
    LedgerRowDraft {
        at: AT.into(),
        data: LedgerRowData::ProviderRow {
            message: ChatMessage::Assistant(AssistantMessage {
                timestamp: AT.into(),
                content: content.into(),
                questions: None,
            }),
        },
        provider_meta: None,
    }
}

fn metadata() -> TranscriptExportChatMetadata {
    TranscriptExportChatMetadata {
        id: ChatId::parse_str(CHAT).unwrap(),
        title: "Synthetic chat".into(),
        agent_id: "shell".into(),
        model: None,
    }
}

fn export(snapshot: StoredTranscriptSnapshot, stop: &CancellationToken) -> Vec<u8> {
    render_stored_export(
        TranscriptExportDocumentRequest {
            chat: metadata(),
            transcript_view_id: snapshot.transcript_view_id.to_string(),
            last_ordinal: snapshot.last_ordinal,
            generated_at: AT.into(),
            format: TranscriptExportFormat::Markdown,
            exclusions: vec![],
        },
        snapshot.rows,
        stop,
    )
    .unwrap()
}

fn handoff(snapshot: StoredTranscriptSnapshot, stop: &CancellationToken) -> Vec<u8> {
    let rendered = render_stored_handoff(
        HandoffRenderRequest {
            chat: metadata(),
            transcript_view_id: snapshot.transcript_view_id.to_string(),
            last_ordinal: snapshot.last_ordinal,
            context_window_tokens: 500_000,
        },
        snapshot.rows,
        stop,
    )
    .unwrap()
    .unwrap();
    garcon_js::json::to_vec(&rendered.into_response(metadata().id, AT.into())).unwrap()
}

async fn assert_growth(render: fn(StoredTranscriptSnapshot, &CancellationToken) -> Vec<u8>) {
    let root = tempfile::tempdir().unwrap();
    let store = Rc::new(
        TranscriptLedgerStore::new_managed(root.path().to_str().unwrap(), Default::default())
            .unwrap(),
    );
    let pin = store.pin_chat_for_test(CHAT).await.unwrap();
    let view = store
        .initialize_current_view(
            CHAT,
            InitializeViewInput {
                view_id: None,
                content_start_ordinal: 1,
                rows: &[row("Initial synthetic text")],
            },
        )
        .unwrap();
    let reader = TranscriptViewReader::new(store.clone(), Rc::new(ExistingView(view.clone())));
    let stop = CancellationToken::new();
    let mut request = DocumentPageRequest {
        chat_id: metadata().id,
        view_id: view.view_id.to_string(),
        binding: [1; 32],
        cursor: None,
        limit_bytes: 8,
    };
    let project = |snapshot| ready(Ok(render(snapshot, &stop)));
    let original = with_document_snapshot(&reader, Some(&request), CHAT, project, &stop)
        .await
        .unwrap();
    let expected: Document = garcon_js::json::from_slice(&original).unwrap();
    let first = request.extract(original, &stop).unwrap().unwrap();
    request.cursor = Some(first.next_cursor.unwrap());
    store
        .append(CHAT, &view.view_id, &[row("Later synthetic text")])
        .unwrap();
    let latest = with_document_snapshot(&reader, None, CHAT, project, &stop)
        .await
        .unwrap();
    let latest: Document = garcon_js::json::from_slice(&latest).unwrap();
    assert!(latest.last_ordinal > expected.last_ordinal);
    assert_ne!(latest.document, expected.document);
    request.limit_bytes = SCRIPT_DOCUMENT_PAGE_BYTES;
    let resumed = with_document_snapshot(&reader, Some(&request), CHAT, project, &stop)
        .await
        .unwrap();
    let second = request.extract(resumed, &stop).unwrap().unwrap();
    assert_eq!(first.document + &second.document, expected.document);
    assert!(second.next_cursor.is_none());

    let cursor = request.cursor.clone().unwrap();
    request
        .cursor
        .as_mut()
        .unwrap()
        .replace_range(16..32, "ffffffffffffffff");
    let error = with_document_snapshot(&reader, Some(&request), CHAT, project, &stop)
        .await
        .unwrap_err();
    assert_eq!(
        as_domain_error(error.as_ref()).unwrap().code,
        ErrorCode::STALE_TRANSCRIPT_VIEW
    );
    request.cursor = Some(cursor);
    request.view_id = "replaced".into();
    let error = with_document_snapshot(&reader, Some(&request), CHAT, project, &stop)
        .await
        .unwrap_err();
    assert_eq!(
        as_domain_error(error.as_ref()).unwrap().code,
        ErrorCode::STALE_TRANSCRIPT_VIEW
    );
    reader.close();
    drop(pin);
    store.close_for_test().await.unwrap();
}

#[tokio::test]
async fn export_continuation_ignores_later_appends() {
    tokio::task::LocalSet::new()
        .run_until(assert_growth(export))
        .await;
}

#[tokio::test]
async fn handoff_continuation_ignores_later_appends() {
    tokio::task::LocalSet::new()
        .run_until(assert_growth(handoff))
        .await;
}
