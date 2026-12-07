use std::{fs, path::Path, rc::Rc, time::Duration};

use garcon_base::{
    domain_error::as_domain_error,
    errors::{ErrorInput, error_metadata},
    http_error::json_error_from_unknown,
    keyed_lock::LockAborted,
};
use garcon_chats::{
    carryover::{
        garbage_collector::{CarryOverGarbageCollector, CarryOverGarbageCollectorDeps},
        segment_types::SeedSanitationOutcome,
        transcript_store::{
            CarryOverStoreError, CarryOverTranscriptStore, PrepareCarryOverSegmentRequest,
            PreparedCarryOverSegment,
        },
    },
    registry_contracts::CarryOverSegmentRef,
    registry_entry_codec::parse_carry_over_segment_refs,
};
use garcon_contract::{
    chat_types::{
        AssistantMessage, ChatMessage, TranscriptNoticeMessage, UserMessage, parse_chat_messages,
    },
    error_codes::ErrorCode,
    transcript_notice_details::TranscriptNoticeDetail,
};
use garcon_js::json;
use garcon_ledger::adoption::{CarryoverQuarantine, TranscriptFrozenHistory};
use indexmap::IndexSet;
use serde_json::{Value, json};
use tempfile::tempdir;
use tokio::task::LocalSet;
use tokio_util::sync::CancellationToken;

const FIRST: &str = "11111111-1111-4111-8111-111111111111";
const SECOND: &str = "22222222-2222-4222-8222-222222222222";
const TIME: &str = "2026-01-01T00:00:00.000Z";

#[tokio::test]
async fn adoption_reads_the_captured_archive_and_preserves_errors_across_erasure() {
    let dir = tempdir().unwrap();
    restore_fixture(dir.path());
    let original: Value = garcon_js::json::from_str(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/carryover-store-write.json"
    )))
    .unwrap();
    let store = CarryOverTranscriptStore::new(dir.path(), Default::default());
    let adapter: &dyn TranscriptFrozenHistory<Vec<CarryOverSegmentRef>> = &store;
    let refs = parse_carry_over_segment_refs(&original["refs"]).unwrap();
    let revision = adapter.revision(&refs, None);
    assert_eq!(revision, original["page"]["revision"]);
    let quarantine = CarryoverQuarantine {
        artifact_id: original["quarantine"]["artifactId"]
            .as_str()
            .unwrap()
            .into(),
        error_code: original["quarantine"]["errorCode"].as_str().unwrap().into(),
    };
    assert_eq!(
        adapter.revision(&refs, Some(&quarantine)),
        original["quarantinedRevision"]
    );
    let captured_cutoff = parse_carry_over_segment_refs(&original["cutoff"]).unwrap();
    let loaded = adapter
        .load_all(&captured_cutoff, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(loaded, [user("Synthetic question")]);

    let signal = CancellationToken::new();
    signal.cancel();
    let error = adapter
        .load_all(&captured_cutoff, signal)
        .await
        .unwrap_err();
    assert!(error.is::<LockAborted>());

    let missing = vec![reference("33333333-3333-4333-8333-333333333333", 1)];
    let error = adapter
        .load_all(&missing, CancellationToken::new())
        .await
        .unwrap_err();
    let metadata = error_metadata(error.as_ref());
    assert_eq!(
        metadata.code,
        Some(ErrorCode::CARRYOVER_HISTORY_UNAVAILABLE.as_str())
    );
    assert_eq!(metadata.name, "CarryOverHistoryUnavailableError");
    assert_eq!(error.to_string(), "Archived chat history is unavailable.");
    assert_eq!(as_domain_error(error.as_ref()).unwrap().status, 422);
}

fn restore_fixture(root: &Path) {
    std::fs::create_dir_all(
        root.join("carryover-transcripts/segments/11111111-1111-4111-8111-111111111111"),
    )
    .unwrap();
    std::fs::create_dir_all(
        root.join("carryover-transcripts/segments/11111111-1111-4111-8111-111111111111/pages"),
    )
    .unwrap();
    std::fs::write(root.join("carryover-transcripts/segments/11111111-1111-4111-8111-111111111111/pages/000000.json.br"), include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/carryover-segment/carryover-transcripts/segments/11111111-1111-4111-8111-111111111111/pages/000000.json.br"))).unwrap();
    std::fs::write(root.join("carryover-transcripts/segments/11111111-1111-4111-8111-111111111111/segment.json"), include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/carryover-segment/carryover-transcripts/segments/11111111-1111-4111-8111-111111111111/segment.json"))).unwrap();
}

fn user(content: &str) -> ChatMessage {
    ChatMessage::User(UserMessage {
        timestamp: TIME.into(),
        content: content.into(),
        images: None,
        metadata: None,
        presentation: None,
    })
}

fn reference(id: &str, count: u64) -> CarryOverSegmentRef {
    CarryOverSegmentRef {
        id: id.into(),
        agent_id: "a".into(),
        model: "alpha".into(),
        captured_at: TIME.into(),
        stored_message_count: count,
        visible_message_count: count,
        trailing_handoff: None,
    }
}

async fn prepare(
    store: &CarryOverTranscriptStore,
    operation: &str,
    id: &str,
    messages: Vec<ChatMessage>,
) -> PreparedCarryOverSegment {
    store
        .prepare_segment(PrepareCarryOverSegmentRequest {
            operation_id: operation,
            id,
            seed_sanitation: SeedSanitationOutcome::StrippedExact,
            messages,
            signal: None,
        })
        .await
        .unwrap()
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn failed_page_write_abandons_the_segment_at_the_page_boundary() {
    use garcon_cases::child_test::{file_size_limited_test_dir, run_file_size_limited_test};
    use garcon_chats::carryover::page_codec::{
        decode_carry_over_page, encode_carry_over_pages, write_encoded_carry_over_page,
    };
    use std::io::ErrorKind;

    let messages = vec![user("Synthetic page")];
    let page = encode_carry_over_pages(messages.clone(), None)
        .await
        .unwrap()
        .remove(0);
    if let Some(dir) = file_size_limited_test_dir() {
        let path = dir.join("page.br");
        let result = write_encoded_carry_over_page(&path, &page).await;
        let length = fs::metadata(path).unwrap().len();
        assert!(
            matches!(&result, Err(error) if error.kind() == ErrorKind::FileTooLarge),
            "expected the page write error, got {result:?}; page length: {length}"
        );
        assert_eq!(length, 0);
        let store = CarryOverTranscriptStore::new(&dir, Default::default());
        store.initialize().await.unwrap();
        let result = store
            .prepare_segment(PrepareCarryOverSegmentRequest {
                operation_id: "failed-page",
                id: FIRST,
                seed_sanitation: SeedSanitationOutcome::StrippedExact,
                messages,
                signal: None,
            })
            .await;
        assert!(matches!(
            result,
            Err(CarryOverStoreError::Io(error)) if error.kind() == ErrorKind::FileTooLarge
        ));
        assert!(store.writer_roots().is_empty());
        let archive = dir.join("carryover-transcripts");
        assert!(!archive.join("segments").join(FIRST).exists());
        for operation in fs::read_dir(archive.join("tmp")).unwrap() {
            assert_eq!(fs::read_dir(operation.unwrap().path()).unwrap().count(), 0);
        }
        return;
    }
    let dir = tempdir().unwrap();
    run_file_size_limited_test(
        "carryover_store::failed_page_write_abandons_the_segment_at_the_page_boundary",
        dir.path(),
    )
    .await;
    let store = CarryOverTranscriptStore::new(dir.path(), Default::default());
    let prepared = prepare(&store, "failed-page", FIRST, messages.clone()).await;
    prepared.commit().await.unwrap();
    let index = store.read_index(FIRST).await.unwrap();
    let page_path = dir
        .path()
        .join("carryover-transcripts/segments")
        .join(FIRST)
        .join(&index.pages[0].file);
    assert_eq!(
        decode_carry_over_page(&page_path, &index.pages[0], None)
            .await
            .unwrap(),
        messages,
    );
}

#[tokio::test]
async fn archived_segments_round_trip_the_real_writers_and_cutoffs() {
    let bun_dir = tempdir().unwrap();
    restore_fixture(bun_dir.path());
    let original: Value = garcon_js::json::from_str(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/carryover-store-write.json"
    )))
    .unwrap();
    let original_store = CarryOverTranscriptStore::new(bun_dir.path(), Default::default());
    original_store.initialize().await.unwrap();
    let references = parse_carry_over_segment_refs(&original["refs"]).unwrap();
    let messages = parse_chat_messages(&original["messages"]).unwrap();
    original_store
        .assert_available(&references, None)
        .await
        .unwrap();
    original_store
        .verify_segment(&references[0], None)
        .await
        .unwrap();
    let full = original_store.load_all(&references, None).await.unwrap();
    let page = original_store
        .load_page(&references, 1, 2, None)
        .await
        .unwrap();
    let cutoff = original_store.resolve_cutoff(&references, 1);
    let index = original_store.read_index(FIRST).await.unwrap();
    assert_eq!(
        serde_json::to_vec(&full).unwrap(),
        serde_json::to_vec(&original["full"]).unwrap()
    );
    assert_eq!(
        serde_json::to_vec(&page.messages).unwrap(),
        serde_json::to_vec(&original["page"]["messages"]).unwrap()
    );
    assert_eq!(
        json!({
            "total": page.total, "offset": page.offset, "limit": page.limit,
            "hasMore": page.has_more, "revision": page.revision,
        }),
        json!({
            "total": original["page"]["total"], "offset": original["page"]["offset"],
            "limit": original["page"]["limit"], "hasMore": original["page"]["hasMore"],
            "revision": original["page"]["revision"],
        })
    );
    assert_eq!(
        serde_json::to_vec(&cutoff).unwrap(),
        serde_json::to_vec(&original["cutoff"]).unwrap()
    );
    assert_eq!(original_store.resolve_cutoff(&references, 4), references);
    assert_eq!(
        serde_json::to_vec(&*index).unwrap(),
        serde_json::to_vec(&original["index"]).unwrap()
    );

    let rust_dir = tempdir().unwrap();
    let rust_store = CarryOverTranscriptStore::new(rust_dir.path(), Default::default());
    rust_store.initialize().await.unwrap();
    let staged = prepare(&rust_store, "synthetic-op", FIRST, messages).await;
    staged.commit().await.unwrap();
    staged.release_root();
    let reopened = CarryOverTranscriptStore::new(rust_dir.path(), Default::default());
    reopened.initialize().await.unwrap();
    assert_eq!(
        serde_json::to_value(reopened.load_all(&references, None).await.unwrap()).unwrap(),
        original["full"]
    );
    let page = reopened.load_page(&references, 1, 2, None).await.unwrap();
    assert_eq!(
        serde_json::to_value(page.messages).unwrap(),
        original["page"]["messages"]
    );
    assert_eq!(page.revision, original["page"]["revision"]);
    let readback = serde_json::to_value(&*reopened.read_index(FIRST).await.unwrap()).unwrap();
    assert_eq!(
        original["index"]["canonicalMessagesSha256"],
        readback["canonicalMessagesSha256"]
    );
}

#[tokio::test]
async fn staged_failures_retain_writer_ownership_and_identical_reuse_does_not_remove_the_artifact()
{
    let dir = tempdir().unwrap();
    let store = CarryOverTranscriptStore::new(dir.path(), Default::default());
    store.initialize().await.unwrap();
    let first = prepare(&store, "first", FIRST, vec![user("same")]).await;
    let segments = dir.path().join("carryover-transcripts/segments");
    let parked = dir.path().join("parked-segments");
    fs::rename(&segments, &parked).unwrap();
    assert!(matches!(
        first.commit().await,
        Err(CarryOverStoreError::Io(_))
    ));
    assert!(store.writer_roots().contains(FIRST));
    fs::rename(&parked, &segments).unwrap();
    first.commit().await.unwrap();
    first.release_root();
    let reused = prepare(&store, "idempotent", FIRST, vec![user("same")]).await;
    reused.commit().await.unwrap();
    reused.discard().await.unwrap();
    assert_eq!(
        store.load_all(&[reference(FIRST, 1)], None).await.unwrap(),
        [user("same")]
    );
    let conflict = prepare(&store, "conflict", FIRST, vec![user("different")]).await;
    assert!(matches!(
        conflict.commit().await,
        Err(CarryOverStoreError::Collision(_))
    ));
    conflict.discard().await.unwrap();
    assert!(segments.join(FIRST).exists());
}

#[tokio::test]
async fn preserves_one_gap_and_asks_when_projection_eviction_leaves_the_lossless_archive_unchanged()
{
    let dir = tempdir().unwrap();
    let store = CarryOverTranscriptStore::new(dir.path(), Default::default());
    store.initialize().await.unwrap();
    let gap = ChatMessage::Notice(TranscriptNoticeMessage {
        timestamp: TIME.into(),
        content: "Some synthetic output was lost".into(),
        detail: Some(TranscriptNoticeDetail::PublicationGap),
        title: None,
    });
    let history = vec![
        gap.clone(),
        user("old ask"),
        ChatMessage::Assistant(AssistantMessage {
            timestamp: TIME.into(),
            content: "x".repeat(8000),
            questions: None,
        }),
        gap.clone(),
        user("new ask"),
    ];
    let staged = prepare(&store, "projection", FIRST, history.clone()).await;
    staged.commit().await.unwrap();
    staged.release_root();
    let refs = [reference(FIRST, history.len() as u64)];
    assert_eq!(
        store
            .load_projection_source(&refs, Some(200), None)
            .await
            .unwrap(),
        [gap, user("old ask"), user("new ask")],
    );
    assert_eq!(store.load_all(&refs, None).await.unwrap(), history);
    let abort = CancellationToken::new();
    abort.cancel();
    assert!(
        store
            .load_all(&refs, Some(&abort))
            .await
            .unwrap_err()
            .is::<LockAborted>()
    );

    let index = store.read_index(FIRST).await.unwrap();
    let path = dir
        .path()
        .join("carryover-transcripts/segments")
        .join(FIRST)
        .join(&index.pages[0].file);
    fs::write(path, b"corrupt").unwrap();
    let erased = store.load_all(&refs, None).await.unwrap_err();
    let response =
        json_error_from_unknown(ErrorInput::Error(erased.as_ref()), None, None, None).unwrap();
    let body: Value = json::from_slice(response.body()).unwrap();
    assert_eq!(response.status(), 422, "{body}");
    assert_eq!(body["errorCode"], "CARRYOVER_HISTORY_UNAVAILABLE");
    assert_eq!(body["retryable"], false);
    let domain = as_domain_error(erased.as_ref()).unwrap();
    assert_eq!(domain.code, ErrorCode::CARRYOVER_HISTORY_UNAVAILABLE);
    assert_eq!(domain.kind.name(), "CarryOverHistoryUnavailableError");
    assert!(std::error::Error::source(domain).is_some());
    let error = store.assert_available(&refs, None).await.unwrap_err();
    assert_eq!(
        as_domain_error(error.as_ref()).unwrap().code,
        ErrorCode::CARRYOVER_HISTORY_UNAVAILABLE
    );
}

#[tokio::test(start_paused = true)]
async fn sweep_keeps_shared_and_journal_roots_and_coalesces_delayed_work() {
    LocalSet::new()
        .run_until(async {
            use std::cell::{Cell, RefCell};
            let dir = tempdir().unwrap();
            let store = CarryOverTranscriptStore::new(dir.path(), Default::default());
            store.initialize().await.unwrap();
            for id in [FIRST, SECOND] {
                let prepared = prepare(&store, "sweep", id, vec![user(id)]).await;
                prepared.commit().await.unwrap();
                prepared.release_root();
            }
            let refs = Rc::new(RefCell::new(vec![reference(FIRST, 1), reference(FIRST, 1)]));
            let roots = Rc::new(RefCell::new(IndexSet::from([SECOND.into()])));
            let sweeps = Rc::new(Cell::new(0));
            let collector = CarryOverGarbageCollector::new(CarryOverGarbageCollectorDeps {
                store: store.clone(),
                registry_segments: {
                    let refs = refs.clone();
                    Rc::new(move || refs.borrow().clone())
                },
                journal_roots: {
                    let (roots, sweeps) = (roots.clone(), sweeps.clone());
                    Rc::new(move || {
                        sweeps.set(sweeps.get() + 1);
                        roots.borrow().clone()
                    })
                },
            });
            collector.initialize().await.unwrap();
            assert_eq!(sweeps.get(), 2);
            refs.borrow_mut().pop();
            collector.sweep().await.unwrap();
            assert_eq!(
                store
                    .load_all(&[reference(FIRST, 1)], None)
                    .await
                    .unwrap()
                    .len(),
                1
            );
            refs.borrow_mut().clear();
            collector.schedule();
            collector.schedule();
            tokio::time::advance(Duration::from_millis(999)).await;
            assert_eq!(sweeps.get(), 3);
            tokio::time::advance(Duration::from_millis(1)).await;
            tokio::task::yield_now().await;
            collector.sweep().await.unwrap();
            assert_eq!(sweeps.get(), 5);
            let segments = dir.path().join("carryover-transcripts/segments");
            assert!(!segments.join(FIRST).exists());
            assert!(segments.join(SECOND).exists());
            roots.borrow_mut().clear();
            collector.schedule();
            collector.shutdown();
            tokio::time::advance(Duration::from_secs(1)).await;
            assert_eq!(sweeps.get(), 5);
            assert!(segments.join(SECOND).exists());
            collector.schedule();
            tokio::time::advance(Duration::from_secs(1)).await;
            while sweeps.get() == 5 {
                tokio::task::yield_now().await;
            }
            collector.shutdown();
            collector.drain().await;
            assert!(!segments.join(SECOND).exists());
        })
        .await;
}
