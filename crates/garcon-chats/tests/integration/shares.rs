use std::{future::ready, path::Path, rc::Rc, sync::Arc, time::Duration};

use garcon_chats::{
    shares::{page::SharePage, render_share_rows},
    transcript_rendering::TranscriptRenderingWorker,
};
use garcon_contract::{
    chat_types::parse_chat_message,
    cli_presentation::{CliBodyDisclosure, CliRowFormat},
    share_types::SharedChatOrigin,
};
use garcon_js::clock::ManualClock;
use garcon_ledger::{
    codec::StoredLedgerRow,
    contracts::{
        AppendChatRowRequest, LedgerCliRowNoticeDetail, LedgerNoticeDetail, LedgerRowData,
        LedgerRowDraft, transcript_view_id,
    },
    store::{InitializeViewInput, TranscriptLedgerStore},
};
use garcon_stores::shares::{
    ShareIndexEntry, SharePublication, ShareRendering, ShareSnapshotHeader, ShareStore,
    ShareStoreOptions,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

const CHAT: &str = "1795856400000000";
const AT: &str = "2026-11-28T09:00:00.000Z";
const VIEW: &str = "share-view";
const SHELL: &str = "<html><head><title>Old</title><meta name=\"apple-mobile-web-app-title\" content=\"Old\" /></head><body class=\"fixture\"></body></html>";

fn ledger(root: &Path) -> Rc<TranscriptLedgerStore> {
    Rc::new(
        TranscriptLedgerStore::new_managed(
            root.join("ledgers").to_str().unwrap(),
            Default::default(),
        )
        .unwrap(),
    )
}

async fn write(root: &Path) {
    write_rows(root, 4).await;
}

async fn write_rows(root: &Path, count: usize) {
    let store = ledger(root);
    let store_pin = store.pin_chat_for_test(CHAT).await.unwrap();
    let messages = [
        json!({"type":"user-message","content":"synthetic input"}),
        json!({"type":"command-output","commandId":"synthetic","channel":"stdout","format":"plain","content":"output","context":{"executorId":"local","projectPath":"/private-fixture"},"offset":0}),
        json!({"type":"command-result","commandId":"synthetic","result":{"outcome":"finished","exitCode":0,"signal":null,"capture":"complete","cwd":{"kind":"reported","path":"/private-fixture"}}}),
        json!({"type":"assistant-message","content":"synthetic answer"}),
    ];
    let rows: Vec<_> = messages.into_iter().chain((4..count).map(|index| {
        json!({"type":"assistant-message","content":format!("Synthetic answer {index} {}", "row ".repeat(24))})
    })).map(|mut raw| {
        raw["timestamp"] = json!(AT);
        LedgerRowDraft { at: AT.into(), provider_meta: None, data: LedgerRowData::ProviderRow { message: parse_chat_message(&raw).unwrap().unwrap() } }
    }).collect();
    store
        .initialize_current_view(
            CHAT,
            InitializeViewInput {
                view_id: Some(transcript_view_id(VIEW).unwrap()),
                content_start_ordinal: 3,
                rows: &rows,
            },
        )
        .unwrap();
    drop(store_pin);
    store.close_for_test().await.unwrap();
}

async fn stored_rows(root: &Path) -> Vec<StoredLedgerRow> {
    let store = ledger(root);
    let store_pin = store.pin_existing_for_test(CHAT).await.unwrap();
    let head = store.high_watermark(CHAT).unwrap();
    let rows = store
        .with_stored_rows_through(CHAT, &head, |rows| ready(Ok(rows)), None)
        .await
        .unwrap();
    drop(store_pin);
    store.close_for_test().await.unwrap();
    rows
}

fn publication(last_ordinal: u64) -> SharePublication {
    SharePublication {
        chat_id: CHAT.into(),
        title: "Synthetic <&> share".into(),
        agent_id: "codex".into(),
        model: "fixture".into(),
        project_path: "/workspace".into(),
        shared_at: AT.into(),
        origin: Some(SharedChatOrigin {
            transcript_view_id: VIEW.into(),
            last_ordinal,
        }),
        content_start_ordinal: 3,
    }
}

async fn publish_for(store: &ShareStore, chat_id: &str, rows: &[StoredLedgerRow]) -> String {
    let mut request = publication(rows.len() as u64);
    request.chat_id = chat_id.into();
    store
        .publish(
            &chat_id.parse().unwrap(),
            request,
            render_share_rows(rows.to_vec()),
            None,
        )
        .await
        .unwrap()
        .share_token
}

#[tokio::test]
async fn retains_the_title_only_preamble_application_in_a_share_snapshot() {
    tokio::task::LocalSet::new()
        .run_until(async {
    let root = tempfile::tempdir().unwrap();
    let source = ledger(root.path());
    let source_pin = source.pin_chat_for_test(CHAT).await.unwrap();
    let detail = json!({"type":"preamble-application", "preambles":[{
        "id":"3502b645-222b-49d2-ac39-1c91f9fb1174", "title":"Synthetic conventions"
    }]});
    source
        .initialize_current_view(
            CHAT,
            InitializeViewInput {
                view_id: Some(transcript_view_id(VIEW).unwrap()),
                content_start_ordinal: 1,
                rows: &[LedgerRowDraft {
                    at: AT.into(),
                    provider_meta: None,
                    data: LedgerRowData::Notice {
                        message: "Preambles applied".into(),
                        detail: LedgerNoticeDetail::Other(detail.clone().into()),
                    },
                }],
            },
        )
        .unwrap();
    drop(source_pin);
    source.close_for_test().await.unwrap();

    let renderer = Rc::new(TranscriptRenderingWorker::new());
    let shares = ShareStore::new(root.path(), ShareStoreOptions::new(renderer.clone()));
    shares.init().await.unwrap();
    let mut request = publication(1);
    request.content_start_ordinal = 1;
    let token = shares
        .publish(
            &CHAT.parse().unwrap(),
            request,
            render_share_rows(stored_rows(root.path()).await),
            None,
        )
        .await
        .unwrap()
        .share_token;
    let page = shares.get_messages(&token, None).await.unwrap().unwrap();
    assert_eq!(page.messages.len(), 1);
    assert_eq!(
        garcon_js::json::from_str::<Value>(&page.messages[0]).unwrap(),
        json!({"type":"transcript-notice", "timestamp":AT, "content":"Preambles applied", "detail":detail})
    );
    renderer.close();
})
        .await;
}

#[tokio::test]
async fn omits_plain_first_prompt_senders_from_delivered_share_messages() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let source = ledger(root.path());
            let source_pin = source.pin_chat_for_test(CHAT).await.unwrap();
            let messages = [
                json!({
                    "type":"user-message", "content":"Synthetic first prompt",
                    "metadata":{
                        "clientMessageId":"synthetic-first-id",
                        "interAgentMessage":{"fromChatId":"1787974832309199","format":"plain"},
                    },
                }),
                json!({
                    "type":"user-message", "content":"Synthetic envelope follow-up",
                    "metadata":{"interAgentMessage":{"fromChatId":"1787974832309199","format":"envelope"}},
                }),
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
            source
                .initialize_current_view(
                    CHAT,
                    InitializeViewInput {
                        view_id: Some(transcript_view_id(VIEW).unwrap()),
                        content_start_ordinal: 1,
                        rows: &rows,
                    },
                )
                .unwrap();
            drop(source_pin);
            source.close_for_test().await.unwrap();

            let renderer = Rc::new(TranscriptRenderingWorker::new());
            let shares = ShareStore::new(root.path(), ShareStoreOptions::new(renderer.clone()));
            shares.init().await.unwrap();
            let mut request = publication(2);
            request.content_start_ordinal = 1;
            let token = shares
                .publish(
                    &CHAT.parse().unwrap(),
                    request,
                    render_share_rows(stored_rows(root.path()).await),
                    None,
                )
                .await
                .unwrap()
                .share_token;
            let page = shares.get_messages(&token, None).await.unwrap().unwrap();
            assert_eq!(page.messages.len(), 2);
            let first = garcon_js::json::from_str::<Value>(&page.messages[0]).unwrap();
            assert!(first["metadata"]["interAgentMessage"].is_null());
            assert_eq!(first["metadata"]["clientMessageId"], "synthetic-first-id");
            assert!(!first.to_string().contains("1787974832309199"));
            let second = garcon_js::json::from_str::<Value>(&page.messages[1]).unwrap();
            assert_eq!(
                second["metadata"]["interAgentMessage"]["fromChatId"],
                "1787974832309199"
            );
            renderer.close();
        })
        .await;
}

#[tokio::test]
async fn does_not_cache_snapshots_exceeding_the_byte_budget() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            write(root.path()).await;
            let mut options = ShareStoreOptions::new(Rc::new(TranscriptRenderingWorker::new()));
            options.cache_bytes = 1;
            let store = ShareStore::new(root.path(), options);
            store.init().await.unwrap();
            let token = publish_for(&store, CHAT, &stored_rows(root.path()).await).await;

            let first = store.get_messages(&token, None).await.unwrap().unwrap();
            let second = store.get_messages(&token, None).await.unwrap().unwrap();
            assert!(!first.messages.is_empty());
            assert_eq!(first.messages, second.messages);
            assert!(!Arc::ptr_eq(&first, &second));
        })
        .await;
}

#[tokio::test]
async fn evicts_least_recently_read_snapshots_when_their_combined_bytes_exceed_the_budget() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            write(root.path()).await;
            let rows = stored_rows(root.path()).await;
            let rendering = Rc::new(TranscriptRenderingWorker::new());
            let writer = ShareStore::new(root.path(), ShareStoreOptions::new(rendering.clone()));
            writer.init().await.unwrap();
            let a = publish_for(&writer, CHAT, &rows).await;
            let b = publish_for(&writer, "1795856400000001", &rows).await;
            let c = publish_for(&writer, "1795856400000002", &rows).await;
            let clock = Rc::new(ManualClock::new(0));
            let mut options = ShareStoreOptions::new(rendering);
            let snapshot_bytes = root
                .path()
                .join("shares")
                .join(format!("{a}.ndjson"))
                .metadata()
                .unwrap()
                .len();
            options.cache_bytes = 5 * usize::try_from(snapshot_bytes).unwrap();
            options.clock = clock.clone();
            let store = ShareStore::new(root.path(), options);
            store.init().await.unwrap();

            let first_a = store.get_messages(&a, None).await.unwrap().unwrap();
            clock.advance(1);
            let first_b = store.get_messages(&b, None).await.unwrap().unwrap();
            clock.advance(1);
            let accessed_a = store.get_messages(&a, None).await.unwrap().unwrap();
            assert!(Arc::ptr_eq(&first_a, &accessed_a));
            clock.advance(1);
            let first_c = store.get_messages(&c, None).await.unwrap().unwrap();
            assert!(Arc::ptr_eq(
                &first_c,
                &store.get_messages(&c, None).await.unwrap().unwrap()
            ));
            assert!(Arc::ptr_eq(
                &first_a,
                &store.get_messages(&a, None).await.unwrap().unwrap()
            ));
            let reread_b = store.get_messages(&b, None).await.unwrap().unwrap();
            assert!(!Arc::ptr_eq(&first_b, &reread_b));
            assert_eq!(first_b.messages, reread_b.messages);
        })
        .await;
}

#[tokio::test]
async fn rejects_paged_snapshots_with_a_truncated_message_count() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            write(root.path()).await;
            let store = ShareStore::new(
                root.path(),
                ShareStoreOptions::new(Rc::new(TranscriptRenderingWorker::new())),
            );
            store.init().await.unwrap();
            let token = publish_for(&store, CHAT, &stored_rows(root.path()).await).await;
            let path = root.path().join("shares").join(format!("{token}.ndjson"));
            let snapshot = std::fs::read_to_string(&path).unwrap();
            let body = snapshot.trim_end_matches('\n');
            let (shorter, _) = body.rsplit_once('\n').unwrap();
            for invalid in [shorter, &format!("{body}\n{{}}")] {
                std::fs::write(&path, invalid).unwrap();
                assert!(
                    store
                        .get_messages(&token, Some(&|_| 0..1))
                        .await
                        .unwrap()
                        .is_none()
                );
            }

            std::fs::write(&path, snapshot).unwrap();
            let page = store
                .get_messages(&token, Some(&|_| 0..1))
                .await
                .unwrap()
                .unwrap();
            assert_eq!(page.messages.len(), 1);
        })
        .await;
}

async fn render(root: &Path) -> Value {
    let rows = stored_rows(root).await;
    let count = rows.len() as u64;
    let p = publication(count);
    let header = ShareSnapshotHeader {
        entry: ShareIndexEntry {
            share_token: "fixture".into(),
            chat_id: p.chat_id,
            title: p.title,
            agent_id: p.agent_id,
            model: p.model,
            project_path: p.project_path,
            shared_at: p.shared_at,
        },
        origin: p.origin,
        message_count: 0,
        frozen_message_count: None,
    };
    let worker = TranscriptRenderingWorker::new();
    let start = tokio::time::Instant::now();
    let mut last = start;
    let mut gap = Duration::ZERO;
    let interval = Duration::from_millis(1);
    let mut heartbeat = tokio::time::interval_at(start + interval, interval);
    let mut ticks = 0;
    heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let future = worker.render_share_snapshot(
        header,
        p.content_start_ordinal,
        render_share_rows(rows),
        None,
    );
    tokio::pin!(future);
    let artifacts = loop {
        tokio::select! {
            result = &mut future => break result.unwrap(),
            _ = heartbeat.tick() => { ticks += 1; gap = gap.max(last.elapsed()); last = tokio::time::Instant::now(); }
        }
    };
    if count == 30_000 {
        let gap = gap.max(last.elapsed());
        assert!(
            ticks > 0 && gap < Duration::from_millis(100),
            "share: {ticks} ticks, largest gap {gap:?}"
        );
    }
    eprintln!(
        "Rust share {count}: {:.2} ms, gap {:.2} ms",
        start.elapsed().as_secs_f64() * 1000.0,
        gap.max(last.elapsed()).as_secs_f64() * 1000.0
    );
    let page = SharePage {
        snapshot: &artifacts.header,
        token: "fixture",
        canonical_url: "https://fixture.test/g/shared/synthetic",
        app_title: "Garage <$>",
        app_title_version: 3,
        base_path: "/g",
    };
    let output = json!({ "snapshot": String::from_utf8(artifacts.snapshot).unwrap(), "text": String::from_utf8(artifacts.text).unwrap(), "html": page.inject(SHELL), "standalone": page.standalone() });
    assert!(
        !output["snapshot"]
            .as_str()
            .unwrap()
            .contains("/private-fixture")
    );
    assert_eq!(artifacts.header.frozen_message_count, Some(2));
    output
}

#[tokio::test]
async fn share_artifacts_match_bun_on_ledgers_from_both_writers() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let original = tempfile::tempdir().unwrap();
            let dir = original.path().join("ledgers").join(CHAT);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(
                dir.join("ledger.sqlite"),
                include_bytes!(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/tests/fixtures/shares-ledger.sqlite"
                )),
            )
            .unwrap();
            let expected: Value = garcon_js::json::from_str(include_str!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/fixtures/shares-write.json"
            )))
            .unwrap();
            assert_eq!(render(original.path()).await, expected);
            let native = tempfile::tempdir().unwrap();
            write(native.path()).await;
            assert_eq!(render(native.path()).await, expected);
        })
        .await;
}

#[tokio::test]
async fn both_stores_read_the_others_artifacts_and_revoke_without_the_ledger() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            write(root.path()).await;
            let token = "synthetic_placeholder_share_link";
            let shares = root.path().join("shares");
            std::fs::create_dir(&shares).unwrap();
            std::fs::write(
                root.path().join("shared-chats.json"),
                include_str!(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/tests/fixtures/shares-published-index.json"
                )),
            )
            .unwrap();
            std::fs::write(
                shares.join(format!("{token}.ndjson")),
                include_str!(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/tests/fixtures/shares-published-snapshot.ndjson"
                ))
                .trim_end_matches('\n'),
            )
            .unwrap();
            std::fs::write(
                shares.join(format!("{token}.txt")),
                include_str!(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/tests/fixtures/shares-published-text.txt"
                ))
                .trim_end_matches('\n'),
            )
            .unwrap();
            let store = ShareStore::new(
                root.path(),
                ShareStoreOptions::new(Rc::new(TranscriptRenderingWorker::new())),
            );
            store.init().await.unwrap();
            assert_eq!(
                store
                    .get_header(token)
                    .await
                    .unwrap()
                    .unwrap()
                    .frozen_message_count,
                Some(2)
            );
            let selected = store
                .get_messages(token, Some(&|_| 1..3))
                .await
                .unwrap()
                .unwrap();
            assert_eq!(selected.messages.len(), 2);
            assert!(selected.messages[1].contains("withheld"));
            let entry = store
                .publish(
                    &CHAT.parse().unwrap(),
                    publication(4),
                    render_share_rows(stored_rows(root.path()).await),
                    None,
                )
                .await
                .unwrap();
            assert_eq!(entry.share_token, token);
            std::fs::remove_dir_all(root.path().join("ledgers")).unwrap();
            let expected: Value = garcon_js::json::from_str(include_str!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/fixtures/shares-published-page.json"
            )))
            .unwrap();
            let reopened = ShareStore::new(
                root.path(),
                ShareStoreOptions::new(Rc::new(TranscriptRenderingWorker::new())),
            );
            reopened.init().await.unwrap();
            let page = reopened
                .get_messages(token, Some(&|_| 1..3))
                .await
                .unwrap()
                .unwrap();
            assert_eq!(expected["page"]["messages"], json!(page.messages));
            assert_eq!(page.messages, selected.messages);
            assert_eq!(
                std::fs::read_to_string(reopened.get_text_path(token).await.unwrap().unwrap())
                    .unwrap(),
                expected["text"].as_str().unwrap()
            );
            assert!(store.revoke_share_by_chat_id(CHAT).await.unwrap());
            assert!(store.get_text_path(token).await.unwrap().is_none());
        })
        .await;
}

#[tokio::test]
async fn tlv5_chat_row_07_preserves_the_exact_published_cli_row_and_its_origin() {
    tokio::task::LocalSet::new()
        .run_until(async {
    let root = tempfile::tempdir().unwrap();
    let source = ledger(root.path());
    let source_pin = source.pin_chat_for_test(CHAT).await.unwrap();
    let view = transcript_view_id(VIEW).unwrap();
    source
        .initialize_current_view(
            CHAT,
            InitializeViewInput {
                view_id: Some(view.clone()),
                content_start_ordinal: 1,
                rows: &[],
            },
        )
        .unwrap();
    let content = "  **Synthetic custom.**\nSecond line.\n";
    let presentation = json!({
        "style": "custom", "customStyle": { "lightAccent": "#7c3aed", "darkAccent": "#c4b5fd" },
    });
    let row = source
        .append_chat_row(
            CHAT,
            AppendChatRowRequest {
                view_id: &view,
                at: AT,
                message: content,
                detail: &LedgerCliRowNoticeDetail {
                    client_message_id: "synthetic-cli-row".into(),
                    presentation: presentation.clone().into(),
                    format: CliRowFormat::Markdown,
                    disclosure: CliBodyDisclosure::Collapsed,
                    title: Some("Synthetic deployment".into()),
                },
            },
        )
        .unwrap();
    assert_eq!(row.row.ordinal, 1);
    drop(source_pin);
    source.close_for_test().await.unwrap();

    let open_store = || {
        ShareStore::new(
            root.path(),
            ShareStoreOptions::new(Rc::new(TranscriptRenderingWorker::new())),
        )
    };
    let shares = open_store();
    shares.init().await.unwrap();
    let mut request = publication(row.row.ordinal);
    request.content_start_ordinal = 1;
    let token = shares
        .publish(
            &CHAT.parse().unwrap(),
            request,
            render_share_rows(stored_rows(root.path()).await),
            None,
        )
        .await
        .unwrap()
        .share_token;
    drop(shares);
    std::fs::remove_dir_all(root.path().join("ledgers")).unwrap();

    let shares = open_store();
    shares.init().await.unwrap();
    let header = shares.get_header(&token).await.unwrap().unwrap();
    let origin = header.origin.unwrap();
    assert_eq!(
        (origin.transcript_view_id.as_str(), origin.last_ordinal),
        (VIEW, 1)
    );
    assert_eq!(header.message_count, 1);
    let page = shares.get_messages(&token, None).await.unwrap().unwrap();
    assert_eq!(page.messages.len(), 1);
    let message: Value = garcon_js::json::from_str(&page.messages[0]).unwrap();
    assert_eq!(
        message,
        json!({
            "type": "cli-row", "timestamp": AT, "content": content, "presentation": presentation,
            "format": "markdown", "disclosure": "collapsed", "title": "Synthetic deployment",
        })
    );
    let path = shares.get_text_path(&token).await.unwrap().unwrap();
    let text = tokio::fs::read_to_string(path).await.unwrap();
    assert!(text.contains(&format!(
        "[CLI Custom \u{2014} Synthetic deployment] {AT}\n{content}"
    )));
})
        .await;
}

#[tokio::test]
async fn legacy_share_is_rendered_again_before_any_public_read() {
    tokio::task::LocalSet::new()
        .run_until(async {
    let root = tempfile::tempdir().unwrap();
    let legacy = json!({
        "version": 1,
        "shares": {"fixture": {
            "shareToken": "fixture", "chatId": CHAT, "title": "Old title", "agentId": "codex",
            "model": "fixture", "projectPath": "/workspace", "sharedAt": AT,
            "messages": [{"type":"command-output","timestamp": AT,"commandId":"synthetic","channel":"stdout",
            "format":"plain","content":"public","offset":0,"context":{"executorId":"local","projectPath":"/private-fixture"}}]
        }}
    });
    std::fs::write(
        root.path().join("shared-chats.json"),
        garcon_js::json::stringify(&legacy),
    )
    .unwrap();
    let store = ShareStore::new(
        root.path(),
        ShareStoreOptions::new(Rc::new(TranscriptRenderingWorker::new())),
    );
    store.init().await.unwrap();
    assert!(root.path().join("shares/fixture.json").exists());
    let page = store
        .get_messages("fixture", Some(&|_| 0..1))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(page.header.message_count, 1);
    assert!(!page.messages[0].contains("/private-fixture"));
    assert!(page.messages[0].contains("\"context\":null"));
    assert!(!root.path().join("shares/fixture.json").exists());
    let text = store.get_text_path("fixture").await.unwrap().unwrap();
    assert!(std::fs::read_to_string(text).unwrap().contains("\npublic"));
})
        .await;
}

#[tokio::test]
async fn a_failed_index_rename_does_not_publish_or_revoke_a_share_in_memory() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            write(root.path()).await;
            let store = ShareStore::new(
                root.path(),
                ShareStoreOptions::new(Rc::new(TranscriptRenderingWorker::new())),
            );
            store.init().await.unwrap();
            let path = root.path().join("shared-chats.json");
            std::fs::create_dir(&path).unwrap();
            assert!(
                store
                    .publish(
                        &CHAT.parse().unwrap(),
                        publication(4),
                        render_share_rows(stored_rows(root.path()).await),
                        None
                    )
                    .await
                    .is_err()
            );
            assert!(store.get_entry_by_chat_id(CHAT).unwrap().is_none());
            std::fs::remove_dir(&path).unwrap();
            let entry = store
                .publish(
                    &CHAT.parse().unwrap(),
                    publication(4),
                    render_share_rows(stored_rows(root.path()).await),
                    None,
                )
                .await
                .unwrap();
            std::fs::remove_file(&path).unwrap();
            std::fs::create_dir(&path).unwrap();
            assert!(store.revoke_share_by_chat_id(CHAT).await.is_err());
            assert_eq!(store.get_entry_by_chat_id(CHAT).unwrap().unwrap(), entry);
            assert!(
                store
                    .get_text_path(&entry.share_token)
                    .await
                    .unwrap()
                    .unwrap()
                    .exists()
            );
        })
        .await;
}

#[tokio::test]
async fn persists_revocation_before_snapshot_cleanup_can_fail() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            write(root.path()).await;
            let rendering = Rc::new(TranscriptRenderingWorker::new());
            let store = ShareStore::new(root.path(), ShareStoreOptions::new(rendering.clone()));
            store.init().await.unwrap();
            let token = publish_for(&store, CHAT, &stored_rows(root.path()).await).await;
            assert!(store.get_messages(&token, None).await.unwrap().is_some());
            let text = store.get_text_path(&token).await.unwrap().unwrap();
            let snapshot = text.with_extension("ndjson");
            std::fs::remove_file(&snapshot).unwrap();
            std::fs::create_dir(&snapshot).unwrap();

            assert!(store.revoke_share_by_chat_id(CHAT).await.is_err());
            assert!(snapshot.is_dir());
            assert!(text.is_file());
            assert!(store.get_entry_by_chat_id(CHAT).unwrap().is_none());
            assert!(store.get_messages(&token, None).await.unwrap().is_none());
            assert!(store.get_text_path(&token).await.unwrap().is_none());

            let restarted = ShareStore::new(root.path(), ShareStoreOptions::new(rendering));
            restarted.init().await.unwrap();
            assert!(restarted.get_entry_by_chat_id(CHAT).unwrap().is_none());
            assert!(
                restarted
                    .get_messages(&token, None)
                    .await
                    .unwrap()
                    .is_none()
            );
            assert!(restarted.get_text_path(&token).await.unwrap().is_none());
        })
        .await;
}

#[cfg(unix)]
fn permissions(path: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    path.metadata().unwrap().permissions().mode() & 0o777
}

#[cfg(unix)]
#[tokio::test]
async fn stores_the_share_index_snapshot_and_plain_text_with_owner_only_permissions() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            write(root.path()).await;
            let store = ShareStore::new(
                root.path(),
                ShareStoreOptions::new(Rc::new(TranscriptRenderingWorker::new())),
            );
            store.init().await.unwrap();
            let token = publish_for(&store, CHAT, &stored_rows(root.path()).await).await;
            let text = store.get_text_path(&token).await.unwrap().unwrap();
            assert_eq!(permissions(&root.path().join("shares")), 0o700);
            for path in [
                root.path().join("shared-chats.json"),
                text.with_extension("ndjson"),
                text,
            ] {
                assert_eq!(permissions(&path), 0o600, "{}", path.display());
            }
        })
        .await;
}

#[cfg(unix)]
#[tokio::test]
async fn repairs_permissions_on_an_existing_share_index_directory_and_snapshot() {
    tokio::task::LocalSet::new()
        .run_until(async {
            use std::os::unix::fs::PermissionsExt;

            let root = tempfile::tempdir().unwrap();
            write(root.path()).await;
            let rendering = Rc::new(TranscriptRenderingWorker::new());
            let store = ShareStore::new(root.path(), ShareStoreOptions::new(rendering.clone()));
            store.init().await.unwrap();
            let token = publish_for(&store, CHAT, &stored_rows(root.path()).await).await;
            let directory = root.path().join("shares");
            let index = root.path().join("shared-chats.json");
            let snapshot = directory.join(format!("{token}.ndjson"));
            for (path, mode) in [(&directory, 0o755), (&index, 0o644), (&snapshot, 0o644)] {
                std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
            }

            let fresh = ShareStore::new(root.path(), ShareStoreOptions::new(rendering));
            fresh.init().await.unwrap();
            assert_eq!(permissions(&directory), 0o700);
            assert_eq!(permissions(&index), 0o600);
            assert!(
                fresh
                    .get_messages(&token, Some(&|_| 0..1))
                    .await
                    .unwrap()
                    .is_some()
            );
            assert_eq!(permissions(&snapshot), 0o600);
        })
        .await;
}

#[tokio::test]
#[ignore = "release-only 30,000-row render; run with --include-ignored"]
async fn long_share_render_matches_bun() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            write_rows(root.path(), 30_000).await;
            let actual = render(root.path()).await;
            for (field, expected) in [
                (
                    "snapshot",
                    "cee2806f4cad5a1beaab4e911e3170496a4d51df2e8c9d6c9e7ae173877526db",
                ),
                (
                    "text",
                    "2a69ca1fb1f120850f9748e898f5e180c3c72256ba0cb8c295e90e9cdb541924",
                ),
                (
                    "html",
                    "c6d392ba5c767cdb898d9fb7669946c57d90cdd07af8f279cc9b2df398fd5bbe",
                ),
                (
                    "standalone",
                    "a1f77c3456803c70c76eaaa09c61b2e32d407df520e14e867ed9079c72e1ee0e",
                ),
            ] {
                assert_eq!(
                    format!("{:x}", Sha256::digest(actual[field].as_str().unwrap())),
                    expected,
                    "{field}"
                );
            }
        })
        .await;
}
