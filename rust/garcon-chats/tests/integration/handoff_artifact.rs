use std::{future::ready, path::Path, process::Command, time::Duration};

use garcon_chats::{
    handoff_artifact::{HandoffFitting, HandoffRenderRequest},
    token_fitting::client::TokenFittingWorker,
};
use garcon_contract::chat_types::parse_chat_message;
use garcon_ledger::{
    contracts::{LedgerRowData, LedgerRowDraft, transcript_view_id},
    store::{InitializeViewInput, TranscriptLedgerStore},
};
use serde_json::json;

const CHAT: &str = "1795856400000000";
const VIEW: &str = "handoff-view";
const AT: &str = "2026-11-28T09:00:00.000Z";

fn bun(root: &Path, mode: &str, size: usize) -> Vec<Vec<u8>> {
    let output = Command::new("bun")
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/oracles/handoff-artifact.ts"
        ))
        .arg(mode)
        .arg(root)
        .arg(size.to_string())
        .output()
        .unwrap();
    eprint!("{}", String::from_utf8_lossy(&output.stderr));
    assert!(output.status.success());
    output
        .stdout
        .strip_suffix(b"\n")
        .unwrap()
        .split(|&byte| byte == b'\n')
        .map(<[u8]>::to_vec)
        .collect()
}

fn ledger(path: &Path) -> TranscriptLedgerStore {
    TranscriptLedgerStore::new(path.to_str().unwrap(), Default::default()).unwrap()
}

fn write(path: &Path) {
    let store = ledger(path);
    let rows = [
        json!({"type":"user-message","content":"literal `prompt`","metadata":{"contentMode":"literal"}}),
        json!({"type":"bash-tool-use","toolId":"tool","command":"echo synthetic"}),
        json!({"type":"tool-result","toolId":"tool","content":{"output":"private-tool-result"},"isError":false}),
        json!({"type":"transcript-notice","content":"Lost output","detail":{"type":"publication-gap"}}),
        json!({"type":"transcript-notice","content":"Carried summary","detail":{"type":"handoff-summary"}}),
        json!({"type":"assistant-message","content": format!("{} data:text/plain,private-payload", "Synthetic answer ".repeat(333))}),
    ].map(|mut raw| {
        raw["timestamp"] = json!(AT);
        LedgerRowDraft { at: AT.into(), provider_meta: None, data: LedgerRowData::ProviderRow { message: parse_chat_message(&raw).unwrap().unwrap() } }
    });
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
    store.close().unwrap();
}

async fn render(root: &Path) -> Vec<Vec<u8>> {
    tokio::task::LocalSet::new()
        .run_until(render_in_local_set(root))
        .await
}

async fn render_in_local_set(root: &Path) -> Vec<Vec<u8>> {
    let store = ledger(root);
    let head = store.high_watermark(CHAT).unwrap();
    let worker = TokenFittingWorker::new();
    let mut outputs = Vec::new();
    let windows: &[u32] = if head.ordinal > 6 {
        &[32_768]
    } else {
        &[1_024, 32_768]
    };
    for &window in windows {
        let rows = store
            .with_stored_rows_through(CHAT, &head, |rows| ready(Ok(rows)), None)
            .await
            .unwrap();
        let request: HandoffRenderRequest = serde_json::from_value(
            json!({ "chat":{"id":CHAT,"title":"Fixture <&>","agentId":"codex","model":"fixture"},
            "transcriptViewId":VIEW,"lastOrdinal":head.ordinal,"contextWindowTokens":window }),
        )
        .unwrap();
        let start = tokio::time::Instant::now();
        let mut last = start;
        let mut gap = Duration::ZERO;
        let mut heartbeat = tokio::time::interval(Duration::from_millis(1));
        heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let future = worker.render_handoff_artifact(request, rows, None);
        tokio::pin!(future);
        let artifact = loop {
            tokio::select! {
                result = &mut future => break result.unwrap().unwrap(),
                _ = heartbeat.tick() => { gap = gap.max(last.elapsed()); last = tokio::time::Instant::now(); }
            }
        };
        eprintln!(
            "Rust handoff {}: {:.2} ms, gap {:.2} ms",
            head.ordinal,
            start.elapsed().as_secs_f64() * 1000.0,
            gap.max(last.elapsed()).as_secs_f64() * 1000.0
        );
        assert!(artifact.document.contains("<publication-gap>"));
        assert!(!artifact.document.contains("private-tool-result"));
        assert!(!artifact.document.contains("private-payload"));
        assert!(artifact.estimated_tokens <= artifact.usable_token_budget);
        outputs.push(serde_json::to_vec(&artifact).unwrap());
    }
    store.close().unwrap();
    outputs
}

fn equal(expected: &[Vec<u8>], actual: &[Vec<u8>]) {
    assert_eq!(expected.len(), actual.len());
    for (expected, actual) in expected.iter().zip(actual) {
        if expected == actual {
            continue;
        }
        let index = expected
            .iter()
            .zip(actual)
            .position(|(a, b)| a != b)
            .unwrap_or(expected.len().min(actual.len()));
        let excerpt = |bytes: &[u8]| {
            String::from_utf8_lossy(&bytes[index.saturating_sub(35)..bytes.len().min(index + 100)])
                .into_owned()
        };
        panic!(
            "Byte {index}:\nBun  {}\nRust {}",
            excerpt(expected),
            excerpt(actual)
        );
    }
}

#[tokio::test]
async fn handoff_artifacts_match_bun_on_ledgers_from_both_writers() {
    let original = tempfile::tempdir().unwrap();
    let expected = bun(original.path(), "write", 6);
    equal(&expected, &render(original.path()).await);
    let native = tempfile::tempdir().unwrap();
    write(native.path());
    equal(&expected, &bun(native.path(), "read", 6));
    equal(&expected, &render(native.path()).await);
}

#[tokio::test]
#[ignore = "release-only 30,000-row comparison with Bun, run with --include-ignored by the rust-parity.yml release step and the gate; the event-loop gap is printed, not asserted"]
async fn long_handoff_matches_bun() {
    let root = tempfile::tempdir().unwrap();
    let expected = bun(root.path(), "write", 30_000);
    equal(&expected, &render(root.path()).await);
}
