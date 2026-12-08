use std::rc::Rc;
use std::{future::ready, path::Path, time::Duration};

use garcon_base::errors::error_metadata;
use garcon_chats::{
    transcript_export::TranscriptExportDocumentRequest,
    transcript_rendering::TranscriptRenderingWorker,
};
use garcon_contract::{
    chat_export_contracts::{TranscriptExportFormat, parse_transcript_export_response},
    chat_types::parse_chat_message,
};
use garcon_interface::producer::{AgentEstablishedSession, AgentRunFailureDetail};
use garcon_ledger::{
    codec::StoredLedgerRow,
    contracts::{LedgerRowData, LedgerRowDraft, RunOrigin, RunOutcome, transcript_view_id},
    errors::UNDECODABLE_LEDGER_ROW,
    store::{InitializeViewInput, TranscriptLedgerStore},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

const CHAT: &str = "1795856400000000";
const AT: &str = "2026-11-28T09:00:00.000Z";
const VIEW: &str = "export-view";

fn store(root: &Path) -> Rc<TranscriptLedgerStore> {
    Rc::new(TranscriptLedgerStore::new_managed(root.to_str().unwrap(), Default::default()).unwrap())
}

async fn native_write(root: &Path) {
    write_rows(root, 8).await;
}

async fn write_rows(root: &Path, count: usize) {
    let store = store(root);
    let store_pin = store.pin_chat_for_test(CHAT).await.unwrap();
    let data = [
        json!({"type":"user-message","content":"literal ```` prompt","metadata":{"contentMode":"literal"}}),
        json!({"type":"command-output","commandId":"command","channel":"stdout","format":"markdown","content":"# partial heading","context":{"executorId":"local","projectPath":"/fixture"},"offset":0}),
        json!({"type":"transcript-notice","content":"Gap","detail":{"type":"publication-gap"}}),
        json!({"type":"command-result","commandId":"command","result":{"outcome":"finished","exitCode":0,"signal":null,"capture":"complete","cwd":{"kind":"reported","path":"/fixture"}}}),
        json!({"type":"bash-tool-use","toolId":"tool","command":"echo synthetic"}),
        json!({"type":"tool-result","toolId":"tool","content":{"b":["data:image/png;base64,c2VjcmV0",{"type":"image","data":"private-body"}],"2":"numbered"},"isError":false}),
    ]
    .into_iter()
    .map(|mut raw| {
        raw["timestamp"] = json!(AT);
        LedgerRowData::ProviderRow { message: parse_chat_message(&raw).unwrap().unwrap() }
    })
    .chain([
        LedgerRowData::RunEnded { outcome: RunOutcome::Failed, origin: RunOrigin::Core,
            error: Some(AgentRunFailureDetail { code: "FIXTURE_FAILED".into(), message: Some("Synthetic failure".into()) }) },
        LedgerRowData::Session { detail: AgentEstablishedSession { agent_session_id: "fixture-native-id".into(), native_session: None, native_seed_receipt: None } },
    ]).chain((8..count).map(|index| LedgerRowData::ProviderRow {
        message: parse_chat_message(&json!({
            "type":"assistant-message", "timestamp":AT,
            "content":format!("Synthetic output {index} {}", "content ".repeat(12)),
        })).unwrap().unwrap(),
    }));
    let rows: Vec<_> = data
        .map(|data| LedgerRowDraft {
            at: AT.into(),
            provider_meta: Some(json!({"private":"fixture-provider-metadata"}).into()),
            data,
        })
        .collect();
    store
        .initialize_current_view(
            CHAT,
            InitializeViewInput {
                view_id: Some(transcript_view_id(VIEW).unwrap()),
                content_start_ordinal: 1,
                rows: &rows,
            },
        )
        .unwrap();
    drop(store_pin);
    store.close_for_test().await.unwrap();
}

fn request(format: TranscriptExportFormat, last_ordinal: u64) -> TranscriptExportDocumentRequest {
    serde_json::from_value(json!({
        "chat": {"id": CHAT, "title": "Fixture <&>\r\n title", "agentId": "codex", "model": "fixture`model"},
        "transcriptViewId": VIEW, "lastOrdinal": last_ordinal, "generatedAt": AT,
        "format": format, "exclusions": ["diagnostics"],
    })).unwrap()
}

async fn native_export(root: &Path) -> Vec<Vec<u8>> {
    let store = store(root);
    let store_pin = store.pin_chat_for_test(CHAT).await.unwrap();
    let watermark = store.high_watermark(CHAT).unwrap();
    let rendering = TranscriptRenderingWorker::new();
    let mut outputs = Vec::new();
    for format in [
        TranscriptExportFormat::Markdown,
        TranscriptExportFormat::Xml,
    ] {
        let rows = store
            .with_stored_rows_through(CHAT, &watermark, |rows| ready(Ok(rows)), None)
            .await
            .unwrap();
        let request = request(format, watermark.ordinal);

        let start = tokio::time::Instant::now();
        let mut last = start;
        let mut gap = Duration::ZERO;
        let interval = Duration::from_millis(1);
        let mut heartbeat = tokio::time::interval_at(start + interval, interval);
        let mut ticks = 0;
        heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let future = rendering.render_transcript_export(request, rows, None);
        tokio::pin!(future);
        let bytes = loop {
            tokio::select! {
                result = &mut future => break result.unwrap(),
                _ = heartbeat.tick() => {
                    ticks += 1;
                    gap = gap.max(last.elapsed());
                    last = tokio::time::Instant::now();
                }
            }
        };
        if watermark.ordinal == 30_000 {
            let gap = gap.max(last.elapsed());
            assert!(
                ticks > 0 && gap < Duration::from_millis(100),
                "{format:?}: {ticks} ticks, largest gap {gap:?}"
            );
        }
        eprintln!(
            "Rust {format:?}, {} stored rows: {:.2} ms, max timer gap {:.2} ms",
            watermark.ordinal,
            start.elapsed().as_secs_f64() * 1000.0,
            gap.max(last.elapsed()).as_secs_f64() * 1000.0
        );
        outputs.push(bytes);
    }
    rendering.close();
    drop(store_pin);
    store.close_for_test().await.unwrap();
    outputs
}

fn assert_export(expected: &[Vec<u8>], actual: &[Vec<u8>]) {
    for (bun, rust) in expected.iter().zip(actual) {
        if bun != rust {
            let first = bun
                .iter()
                .zip(rust)
                .position(|(a, b)| a != b)
                .unwrap_or(bun.len().min(rust.len()));
            let around = |bytes: &[u8]| {
                String::from_utf8_lossy(
                    &bytes[first.saturating_sub(50)..(first + 100).min(bytes.len())],
                )
                .into_owned()
            };
            panic!(
                "Different at byte {first}\nBun:  {}\nRust: {}",
                around(bun),
                around(rust)
            );
        }
        let data: Value = garcon_js::json::from_slice(rust).unwrap();
        let response = parse_transcript_export_response(&data).unwrap();
        assert_eq!(response.omitted[0].count, 2);
        for private in [
            "fixture-native-id",
            "fixture-provider-metadata",
            "c2VjcmV0",
            "private-body",
        ] {
            assert!(!response.document.contains(private));
        }
    }
}

// TLV5-L01.02-CORE-EXPORT-01: bytes and privacy from both ledger writers.
#[tokio::test]
async fn export_bytes_match_bun_on_ledgers_from_both_writers() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let original = tempfile::tempdir().unwrap();
            let dir = original.path().join(CHAT);
            std::fs::create_dir(&dir).unwrap();
            std::fs::write(
                dir.join("ledger.sqlite"),
                include_bytes!(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/tests/fixtures/transcript-export-ledger.sqlite"
                )),
            )
            .unwrap();
            let expected: Vec<_> = include_str!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/fixtures/transcript-export-write.jsonl"
            ))
            .lines()
            .map(|line| line.as_bytes().to_vec())
            .collect();
            assert_export(&expected, &native_export(original.path()).await);
            let native = tempfile::tempdir().unwrap();
            native_write(native.path()).await;
            assert_export(&expected, &native_export(native.path()).await);
        })
        .await;
}

#[tokio::test]
async fn preserves_the_row_decode_code_through_the_worker_for_the_read_fence() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let broken = StoredLedgerRow {
                view_id: VIEW.into(),
                ordinal: garcon_js::Number(1.0),
                kind: "provider-row".into(),
                at: AT.into(),
                client_message_id: None,
                payload_json: "{broken".into(),
            };
            let worker = TranscriptRenderingWorker::new();
            let error = worker
                .render_transcript_export(
                    request(TranscriptExportFormat::Xml, 1),
                    vec![broken],
                    None,
                )
                .await
                .unwrap_err();
            assert_eq!(error.to_string(), "Stored transcript row is invalid");
            assert_eq!(
                error_metadata(error.as_ref()).code,
                Some(UNDECODABLE_LEDGER_ROW)
            );
            assert!(
                worker
                    .render_transcript_export(request(TranscriptExportFormat::Xml, 0), vec![], None)
                    .await
                    .is_ok()
            );
        })
        .await;
}

#[tokio::test]
#[ignore = "release-only 30,000-row render; run with --include-ignored"]
async fn long_transcript_render_responsiveness_matches_bun() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            write_rows(root.path(), 30_000).await;
            let actual = native_export(root.path()).await;
            assert_eq!(actual.len(), 2);
            let mut digest = Sha256::new();
            for artifact in actual {
                digest.update(artifact);
                digest.update(b"\n");
            }
            assert_eq!(
                format!("{:x}", digest.finalize()),
                "26e3a2a3c7e5aa5e7a421117d0712d26c18ac246f0c83cb9a58ddf028bceba23"
            );
        })
        .await;
}
