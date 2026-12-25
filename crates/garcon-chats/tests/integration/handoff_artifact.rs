use std::rc::Rc;
use std::{future::ready, path::Path, time::Duration};

use garcon_chats::{
    handoff_artifact::HandoffRenderRequest, token_fitting::client::TokenFittingWorker,
};
use garcon_contract::{
    chat_handoff_artifact_contracts::ChatHandoffArtifactResponse, chat_id::ChatId,
    chat_types::parse_chat_message, strict_json,
};
use garcon_ledger::{
    contracts::{LedgerRowData, LedgerRowDraft, transcript_view_id},
    store::{InitializeViewInput, TranscriptLedgerStore},
};
use serde_json::json;
use sha2::{Digest, Sha256};

const CHAT: &str = "1795856400000000";
const VIEW: &str = "handoff-view";
const AT: &str = "2026-11-28T09:00:00.000Z";

fn ledger(path: &Path) -> Rc<TranscriptLedgerStore> {
    Rc::new(TranscriptLedgerStore::new_managed(path.to_str().unwrap(), Default::default()).unwrap())
}

async fn write(path: &Path) {
    write_rows(path, 6).await;
}

async fn write_rows(path: &Path, count: usize) {
    let store = ledger(path);
    let store_pin = store.pin_chat_for_test(CHAT).await.unwrap();
    let messages = [
        json!({"type":"user-message","content":"literal `prompt`","metadata":{"contentMode":"literal"}}),
        json!({"type":"bash-tool-use","toolId":"tool","command":"echo synthetic"}),
        json!({"type":"tool-result","toolId":"tool","content":{"output":"private-tool-result"},"isError":false}),
        json!({"type":"transcript-notice","content":"Lost output","detail":{"type":"publication-gap"}}),
        json!({"type":"transcript-notice","content":"Carried summary","detail":{"type":"handoff-summary"}}),
        json!({"type":"assistant-message","content": format!("{} data:text/plain,private-payload", "Synthetic answer ".repeat(333))}),
    ];
    let rows: Vec<_> = messages.into_iter().chain((6..count).map(|index| {
        if index % 5 == 0 {
            json!({"type":"user-message","content":format!("Synthetic input {index}")})
        } else {
            json!({"type":"assistant-message","content":format!("Synthetic output {index} {}", "content ".repeat(10))})
        }
    })).map(|mut raw| {
        raw["timestamp"] = json!(AT);
        LedgerRowDraft { at: AT.into(), provider_meta: None, data: LedgerRowData::ProviderRow { message: parse_chat_message(&raw).unwrap().unwrap() } }
    }).collect();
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

async fn render(root: &Path) -> Vec<Vec<u8>> {
    tokio::task::LocalSet::new()
        .run_until(render_in_local_set(root))
        .await
}

async fn render_in_local_set(root: &Path) -> Vec<Vec<u8>> {
    let store = ledger(root);
    let store_pin = store.pin_existing_for_test(CHAT).await.unwrap();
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
        let interval = Duration::from_millis(1);
        let mut heartbeat = tokio::time::interval_at(start + interval, interval);
        let mut ticks = 0;
        heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let future = worker.render_handoff_artifact(request, rows, None);
        tokio::pin!(future);
        let artifact = loop {
            tokio::select! {
                result = &mut future => break result.unwrap().unwrap(),
                _ = heartbeat.tick() => { ticks += 1; gap = gap.max(last.elapsed()); last = tokio::time::Instant::now(); }
            }
        };
        if head.ordinal == 30_000 {
            let gap = gap.max(last.elapsed());
            assert!(
                ticks > 0 && gap < Duration::from_millis(100),
                "handoff: {ticks} ticks, largest gap {gap:?}"
            );
        }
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
        let response = artifact.into_response(ChatId::parse_str(CHAT).unwrap(), AT.into());
        assert_eq!(
            strict_json::decode::<ChatHandoffArtifactResponse>(
                &garcon_js::json::to_value(&response).unwrap()
            )
            .unwrap(),
            response
        );
    }
    drop(store_pin);
    store.close_for_test().await.unwrap();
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
    tokio::task::LocalSet::new()
        .run_until(async {
            let original = tempfile::tempdir().unwrap();
            let dir = original.path().join(CHAT);
            std::fs::create_dir(&dir).unwrap();
            std::fs::write(
                dir.join("ledger.sqlite"),
                include_bytes!(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/tests/fixtures/handoff-artifact-ledger.sqlite"
                )),
            )
            .unwrap();
            let expected: Vec<_> = include_str!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/fixtures/handoff-artifact-write.jsonl"
            ))
            .lines()
            .map(|line| line.as_bytes().to_vec())
            .collect();
            equal(&expected, &render(original.path()).await);
            let native = tempfile::tempdir().unwrap();
            write(native.path()).await;
            equal(&expected, &render(native.path()).await);
        })
        .await;
}

#[tokio::test]
async fn handoff_artifacts_carry_progress_updates_as_a_marked_element() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let store = ledger(root.path());
            let store_pin = store.pin_chat_for_test(CHAT).await.unwrap();
            let messages = [
                json!({"type":"user-message","content":"Synthetic prompt"}),
                json!({"type":"assistant-progress","content":"Synthetic progress <note>"}),
                json!({"type":"assistant-message","content":"Synthetic answer"}),
                json!({"type":"transcript-notice","content":"Lost output","detail":{"type":"publication-gap"}}),
            ];
            let rows: Vec<_> = messages
                .into_iter()
                .map(|mut raw| {
                    raw["timestamp"] = json!(AT);
                    LedgerRowDraft {
                        at: AT.into(),
                        provider_meta: None,
                        data: LedgerRowData::ProviderRow {
                            message: parse_chat_message(&raw).unwrap().unwrap(),
                        },
                    }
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
            for artifact in render(root.path()).await {
                let artifact: serde_json::Value = garcon_js::json::from_slice(&artifact).unwrap();
                let document = artifact["document"].as_str().unwrap();
                assert!(
                    document.contains(concat!(
                        "    <assistant-progress ordinal=\"2\">\n",
                        "      <text>Synthetic progress &lt;note&gt;</text>\n",
                        "    </assistant-progress>\n",
                    )),
                    "{document}"
                );
                assert!(
                    document.contains(concat!(
                        "    <assistant ordinal=\"3\">\n",
                        "      <text>Synthetic answer</text>\n",
                        "    </assistant>\n",
                    )),
                    "{document}"
                );
                assert_eq!(artifact["includedEntryCount"], 3, "{document}");
                assert_eq!(artifact["budgetOmittedEntryCount"], 0, "{document}");
            }
        })
        .await;
}

#[tokio::test]
async fn handoff_artifacts_preserve_inter_agent_senders() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let store = ledger(root.path());
            let store_pin = store.pin_chat_for_test(CHAT).await.unwrap();
            let messages = [
                json!({
                    "type":"user-message", "content":"Synthetic named follow-up",
                    "metadata":{"interAgentMessage":{"fromChatId":"1787974832309199","format":"envelope"}},
                }),
                json!({
                    "type":"user-message", "content":"Synthetic hidden follow-up",
                    "metadata":{"interAgentMessage":{"fromChatId":null,"format":"envelope"}},
                }),
                json!({"type":"transcript-notice","content":"Lost output","detail":{"type":"publication-gap"}}),
            ];
            let rows: Vec<_> = messages
                .into_iter()
                .map(|mut raw| {
                    raw["timestamp"] = json!(AT);
                    LedgerRowDraft {
                        at: AT.into(),
                        provider_meta: None,
                        data: LedgerRowData::ProviderRow {
                            message: parse_chat_message(&raw).unwrap().unwrap(),
                        },
                    }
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
            for artifact in render(root.path()).await {
                let artifact: serde_json::Value = garcon_js::json::from_slice(&artifact).unwrap();
                let document = artifact["document"].as_str().unwrap();
                assert!(document.contains("from=\"1787974832309199\""), "{document}");
                assert!(document.contains("from=\"another chat\""), "{document}");
                assert!(document.contains("Synthetic named follow-up"), "{document}");
                assert!(document.contains("Synthetic hidden follow-up"), "{document}");
                assert!(!document.contains("<garcon-message"), "{document}");
            }
        })
        .await;
}

#[tokio::test]
#[ignore = "release-only 30,000-row render; run with --include-ignored"]
async fn long_handoff_matches_bun() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            write_rows(root.path(), 30_000).await;
            let [artifact]: [Vec<u8>; 1] = render(root.path()).await.try_into().unwrap();
            let mut digest = Sha256::new_with_prefix(artifact);
            digest.update(b"\n");
            assert_eq!(
                format!("{:x}", digest.finalize()),
                "aa0613b3aa3916182f7cf476837ba19234bf28921d75ca3b8e8a17efb85350c7"
            );
        })
        .await;
}
