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

fn write_revision_two_share(
    root: &Path,
    token: &str,
    messages: &[Value],
    text: &str,
) -> std::io::Result<()> {
    std::fs::create_dir(root.join("shares"))?;
    let entry = json!({
        "shareToken": token,
        "chatId": CHAT,
        "title": "Synthetic stored share",
        "agentId": "claude",
        "model": "synthetic-model",
        "projectPath": "/workspace",
        "sharedAt": AT,
        "artifactRevision": 2
    });
    let index = json!({"version": 2, "shares": {(token): entry.clone()}});
    std::fs::write(
        root.join("shared-chats.json"),
        garcon_js::json::stringify(&index),
    )?;
    let mut header = entry;
    header["messageCount"] = json!(messages.len());
    let mut snapshot = garcon_js::json::stringify(&header);
    for message in messages {
        snapshot.push('\n');
        snapshot.push_str(&garcon_js::json::stringify(message));
    }
    std::fs::write(
        root.join("shares").join(format!("{token}.ndjson")),
        snapshot,
    )?;
    std::fs::write(root.join("shares").join(format!("{token}.txt")), text)
}

fn agent_switch() -> Value {
    json!({
        "type": "agent-switch",
        "timestamp": AT,
        "fromAgentId": "claude",
        "toAgentId": "codex",
        "fromModel": "model-a",
        "toModel": "model-b",
        "fromExecutorId": "11111111-1111-4111-8111-111111111111",
        "toExecutorId": "22222222-2222-4222-8222-222222222222"
    })
}

async fn inspect_revision_two(messages: &[Value], check: impl FnOnce(&[String], &str)) {
    let root = tempfile::tempdir().unwrap();
    let token = "review-revision-two";
    write_revision_two_share(root.path(), token, messages, "stale text").unwrap();
    let rendering = Rc::new(TranscriptRenderingWorker::new());
    let store = ShareStore::new(root.path(), ShareStoreOptions::new(rendering.clone()));
    store.init().await.unwrap();
    let page = store.get_messages(token, None).await.unwrap().unwrap();
    let text = std::fs::read_to_string(store.get_text_path(token).await.unwrap().unwrap()).unwrap();
    check(&page.messages, &text);
    rendering.close();
}

fn parsed_rows(page: &[String]) -> Vec<Value> {
    page.iter()
        .map(|message| garcon_js::json::from_str(message).unwrap())
        .collect()
}

const THREAD_A: &str = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
const THREAD_B: &str = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";
const THREAD_INTERNAL: &str = "cccccccc-cccc-4ccc-8ccc-cccccccccccc";
const THREAD_FINGERPRINT: &str = "codex-subagent:private-fingerprint";

fn codex_call(action: &str, details: Value) -> Value {
    json!({
        "type": "codex-subagent-tool-use",
        "timestamp": AT,
        "toolId": "collab-tool",
        "action": action,
        "details": details
    })
}

fn codex_result(states: Value) -> Value {
    json!({
        "type": "tool-result",
        "timestamp": AT,
        "toolId": "collab-tool",
        "content": states,
        "isError": false
    })
}

#[tokio::test]
async fn revision_two_codex_thread_ids_become_share_local_agent_labels() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let single_states = json!({(THREAD_A): {"status":"completed","message":"Done"}});
            let multiple_states = json!({
                (THREAD_A): {"status":"running"},
                (THREAD_B): {"status":"completed","message":"Reviewed"}
            });
            let messages = vec![
                codex_call(
                    "send_input",
                    json!({
                        "target": THREAD_A,
                        "agentStates": single_states,
                        "threadId": THREAD_INTERNAL,
                        "sourceFingerprint": THREAD_FINGERPRINT
                    }),
                ),
                codex_result(single_states.clone()),
                codex_call(
                    "wait_agent",
                    json!({
                        "targets": [THREAD_A, THREAD_B],
                        "agentStates": multiple_states,
                        "threadId": THREAD_INTERNAL,
                        "sourceFingerprint": THREAD_FINGERPRINT
                    }),
                ),
                codex_result(multiple_states.clone()),
            ];
            inspect_revision_two(&messages, |page, text| {
                let rows = parsed_rows(page);
                assert_eq!(rows[0]["details"]["target"], "Agent 1");
                assert_eq!(
                    rows[0]["details"]["agentStates"]["Agent 1"]["status"],
                    "completed"
                );
                assert!(rows[0]["details"].get("threadId").is_none());
                assert!(rows[0]["details"].get("sourceFingerprint").is_none());
                assert!(rows[1]["content"].get(THREAD_A).is_none());
                assert_eq!(rows[1]["content"]["Agent 1"]["message"], "Done");
                assert_eq!(rows[2]["details"]["targets"], json!(["Agent 1", "Agent 2"]));
                assert!(rows[2]["details"]["agentStates"].get(THREAD_A).is_none());
                assert!(rows[2]["details"]["agentStates"].get(THREAD_B).is_none());
                assert_eq!(
                    rows[2]["details"]["agentStates"]["Agent 2"]["message"],
                    "Reviewed"
                );
                assert!(rows[3]["content"].get(THREAD_A).is_none());
                assert!(rows[3]["content"].get(THREAD_B).is_none());
                assert_eq!(rows[3]["content"]["Agent 2"]["message"], "Reviewed");
                for forbidden in [THREAD_A, THREAD_B, THREAD_INTERNAL, THREAD_FINGERPRINT] {
                    assert!(
                        !page.join("\n").contains(forbidden),
                        "page contains {forbidden}"
                    );
                    assert!(!text.contains(forbidden), "text contains {forbidden}");
                }
                assert!(text.contains("Target: Agent 1"));
                assert!(text.contains("Targets: Agent 1, Agent 2"));
                assert!(text.contains("- Agent 1: completed"));
                assert!(text.contains("- Agent 2: completed"));
            })
            .await;
        })
        .await;
}

#[tokio::test]
async fn public_workflow_report_omits_private_run_link() {
    tokio::task::LocalSet::new().run_until(async {
        let id = "1783725900000124";
        let report = json!({"type":"transcript-notice","timestamp":AT,"title":"Workflow report",
            "content":"Workflow stopped.","detail":{"type":"inter-agent-message-received","fromChatId":null,"fromRunId":id}});
        inspect_revision_two(&[report], |page,text| {
            assert_eq!(parsed_rows(page)[0]["content"],"Workflow stopped.");
            assert!(!page.join("").contains(id));
            assert!(!text.contains(id));
        }).await;
    }).await;
}

#[tokio::test]
async fn revision_two_malformed_ticket_notices_use_generic_public_content() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let detail = json!({
                "type": "ticket-command-outcome",
                "command": "list",
                "context": {"filters": {"assignee": {"kind":"executor","executorId":THREAD_A}}},
                "requestOrdinal": 1,
                "status": "ok"
            });
            let mut unknown_field = detail.clone();
            unknown_field["requestViewId"] = json!(THREAD_B);
            unknown_field["unexpected"] = json!(true);
            let messages = [detail, unknown_field]
                .into_iter()
                .map(|detail| {
                    json!({
                        "type": "transcript-notice",
                        "timestamp": AT,
                        "content": format!("Listed tickets with filters assignee \"executor {THREAD_A}\""),
                        "detail": detail
                    })
                })
                .collect::<Vec<_>>();
            inspect_revision_two(&messages, |page, text| {
                let rows = parsed_rows(page);
                assert_eq!(rows.len(), 2);
                for row in rows {
                    assert_eq!(row["content"], "Ticket command outcome");
                    assert!(row.get("detail").is_none());
                }
                assert!(!page.join("\n").contains(THREAD_A));
                assert!(!text.contains(THREAD_A));
                assert_eq!(text.matches("Ticket command outcome").count(), 2);
            })
            .await;
        })
        .await;
}

#[tokio::test]
async fn revision_two_question_answers_are_rebuilt_from_the_known_questions() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let answered = |answers: Value| {
                json!({"type":"ask-user-question-response","outcome":"answered","answers":answers})
            };
            let public_answers = answered(json!([
                {"questionId":"mode","selectedOptionIds":["option-1"],"text":"PUBLIC_NOTE"},
                {"questionId":"other","selectedOptionIds":[],"text":"UNFLAGGED_ANSWER"},
                {"questionId":"token","selectedOptionIds":[],"text":"Answer withheld"}
            ]));
            let messages = vec![
                json!({
                    "type": "permission-request",
                    "timestamp": AT,
                    "permissionOccurrenceId": "questions",
                    "requestedTool": {
                        "type": "ask-user-question-tool-use",
                        "timestamp": AT,
                        "toolId": "question-tool",
                        "questions": [
                            {"id":"mode","prompt":"Which mode?","options":[
                                {"id":"option-0","label":"Fast"},{"id":"option-1","label":"Careful"}],
                             "allowFreeText":true,"allowNotes":true,"isSecret":false},
                            {"id":"other","prompt":"Anything else?","options":[],"allowFreeText":true,"isSecret":false},
                            {"id":"token","prompt":"Access token?","options":[],"allowFreeText":true,"isSecret":true}
                        ]
                    }
                }),
                json!({
                    "type": "permission-resolved",
                    "timestamp": AT,
                    "permissionOccurrenceId": "questions",
                    "allowed": true,
                    "questionResponse": answered(json!([
                        {"questionId":"mode","selectedOptionIds":["option-1"],"text":"PUBLIC_NOTE"},
                        {"questionId":"token","selectedOptionIds":[],"text":"SECRET_ANSWER"},
                        {"questionId":"other","selectedOptionIds":[],"text":"UNFLAGGED_ANSWER"}
                    ]))
                }),
                json!({
                    "type": "tool-result",
                    "timestamp": AT,
                    "toolId": "question-tool",
                    "content": {"answers":{
                        "mode":{"answers":["Careful","user_note: PUBLIC_NOTE"]},
                        "other":{"answers":["UNFLAGGED_ANSWER"]},
                        "token":{"answers":["SECRET_ANSWER"]}}},
                    "isError": false
                }),
                json!({
                    "type": "permission-resolved",
                    "timestamp": AT,
                    "permissionOccurrenceId": "untracked",
                    "allowed": true,
                    "questionResponse": answered(json!([
                        {"questionId":"untracked","selectedOptionIds":[],"text":"UNTRACKED_ANSWER"}
                    ]))
                }),
            ];
            inspect_revision_two(&messages, |page, text| {
                let rows = parsed_rows(page);
                assert_eq!(rows[1]["questionResponse"], public_answers);
                assert_eq!(rows[2]["content"], public_answers);
                assert_eq!(
                    rows[3]["questionResponse"],
                    answered(json!([
                        {"questionId":"withheld","selectedOptionIds":[],"text":"Answer withheld"}
                    ]))
                );
                for forbidden in ["SECRET_ANSWER", "UNTRACKED_ANSWER"] {
                    assert!(!page.join("\n").contains(forbidden), "page contains {forbidden}");
                    assert!(!text.contains(forbidden), "text contains {forbidden}");
                }
                assert!(page.join("\n").contains("PUBLIC_NOTE"));
                assert!(page.join("\n").contains("UNFLAGGED_ANSWER"));
                assert!(text.contains("- Which mode?: Careful; PUBLIC_NOTE"));
                assert!(text.contains("- Anything else?: UNFLAGGED_ANSWER"));
                assert!(text.contains("- Access token?: Answer withheld"));
            })
            .await;
        })
        .await;
}

#[tokio::test]
async fn revision_two_mcp_prefixed_unknown_tools_drop_their_input() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let messages = vec![json!({
                "type": "unknown-tool-use",
                "timestamp": AT,
                "toolId": "mcp-tool",
                "rawName": "mcp__github__create_issue",
                "input": {"title":"OPAQUE_MCP_INPUT"}
            })];
            inspect_revision_two(&messages, |page, text| {
                let rows = parsed_rows(page);
                assert_eq!(rows[0]["input"], json!({}));
                assert!(!page.join("\n").contains("OPAQUE_MCP_INPUT"));
                assert!(!text.contains("OPAQUE_MCP_INPUT"));
                assert!(text.contains("MCP tool github.create_issue"));
            })
            .await;
        })
        .await;
}

const SESSION_ID: &str = "ses_019c45f7853aK3mZ9pQwErTyUi";
const SHELL_ID: &str = "sh_019c45f7853bXyZa1B2c3D4eFZ";
const SCRIPT_ID: &str = "cm_019c45f7853fBCd5E6f7G8hIjZ";
const SCRIPT_RUN_ID: &str = "cmr_019c45f78540Cd6E7f8G9hIjKZ";
const IMAGE_ID: &str = "image_019c45f7853dYzAb3C4d5E6fGZ";
const VIDEO_ID: &str = "video_019c45f7853eZABc4D5e6F7gHZ";
const AUTOMATION_ID: &str = "019c45f78541De7F8gH9iJkLmZ";

fn opencode_cancel_rows() -> Vec<Value> {
    vec![
        json!({
            "type": "opencode-cancel-tool-use",
            "timestamp": AT,
            "toolId": "cancel-1",
            "ids": [SESSION_ID, SHELL_ID]
        }),
        json!({
            "type": "tool-result",
            "timestamp": AT,
            "toolId": "cancel-1",
            "content": format!("Cancelled {SESSION_ID}.\n{SHELL_ID} had already finished."),
            "isError": false
        }),
        json!({"type":"tool-result","timestamp":AT,"toolId":"image-1","isError":false,
            "content":format!("<background-result kind=\"image\" id=\"{IMAGE_ID}\">Synthetic image</background-result>")}),
        json!({"type":"tool-result","timestamp":AT,"toolId":"video-1","isError":false,
            "content":format!("<background-result kind=\"video\" id=\"{VIDEO_ID}\">Synthetic video</background-result>")}),
        json!({"type":"assistant-message","timestamp":AT,
            "content":format!("Command {SCRIPT_ID}; run {SCRIPT_RUN_ID}; first automation ses_aut_{AUTOMATION_ID}_1; second ses_aut_{AUTOMATION_ID}_2.")}),
        json!({"type":"opencode-cancel-tool-use","timestamp":AT,"toolId":"cancel-2",
            "ids":[format!("{IMAGE_ID} ")]}),
        json!({"type":"assistant-message","timestamp":AT,
            "content":format!("_{IMAGE_ID}_ __{VIDEO_ID}__ msg_fork_notice_ses_aut_{AUTOMATION_ID}_3")}),
    ]
}

fn assert_opencode_cancel_labels(rows: &[Value], text: &str) {
    assert_eq!(
        rows[0]["ids"],
        json!(["Background work 1", "Background work 2"])
    );
    assert_eq!(
        rows[1]["content"],
        "Cancelled Background work 1.\nBackground work 2 had already finished."
    );
    assert!(text.contains("Cancelled Background work 1."));
    assert!(text.contains("Background work 2 had already finished."));
    assert_eq!(
        rows[2]["content"],
        "<background-result kind=\"image\" id=\"Background work 3\">Synthetic image</background-result>"
    );
    assert_eq!(
        rows[3]["content"],
        "<background-result kind=\"video\" id=\"Background work 4\">Synthetic video</background-result>"
    );
    assert_eq!(
        rows[4]["content"],
        "Command Background work 5; run Background work 6; first automation Background work 7; second Background work 8."
    );
    assert_eq!(rows[5]["ids"], json!(["Background work 3 "]));
    assert_eq!(
        rows[6]["content"],
        "_Background work 3_ __Background work 4__ msg_fork_notice_Background work 9"
    );
    assert!(text.contains("Background work 7"));
    assert!(text.contains("Background work 8"));
    assert!(text.contains("msg_fork_notice_Background work 9"));
    let rows = garcon_js::json::stringify(&Value::Array(rows.to_vec()));
    for id in [
        SESSION_ID,
        SHELL_ID,
        SCRIPT_ID,
        SCRIPT_RUN_ID,
        IMAGE_ID,
        VIDEO_ID,
        AUTOMATION_ID,
        "ses_",
        "sh_",
        "cm_",
        "cmr_",
        "image_",
        "video_",
        "ses_aut_",
    ] {
        assert!(!text.contains(id), "text contains {id}");
        assert!(!rows.contains(id), "rows contain {id}");
    }
}

#[tokio::test]
async fn stored_opencode_cancel_ids_become_labels_in_both_snapshot_formats() {
    tokio::task::LocalSet::new()
        .run_until(async {
            inspect_revision_two(&opencode_cancel_rows(), |page, text| {
                assert_opencode_cancel_labels(&parsed_rows(page), text);
            })
            .await;

            let root = tempfile::tempdir().unwrap();
            let legacy = json!({
                "version": 1,
                "shares": {"fixture": {
                    "shareToken": "fixture", "chatId": CHAT, "title": "Old title",
                    "agentId": "opencode", "model": "fixture", "projectPath": "/workspace",
                    "sharedAt": AT, "messages": opencode_cancel_rows()
                }}
            });
            std::fs::write(
                root.path().join("shared-chats.json"),
                garcon_js::json::stringify(&legacy),
            )
            .unwrap();
            let rendering = Rc::new(TranscriptRenderingWorker::new());
            let store = ShareStore::new(root.path(), ShareStoreOptions::new(rendering.clone()));
            store.init().await.unwrap();
            let page = store.get_messages("fixture", None).await.unwrap().unwrap();
            let text =
                std::fs::read_to_string(store.get_text_path("fixture").await.unwrap().unwrap())
                    .unwrap();
            assert_opencode_cancel_labels(&parsed_rows(&page.messages), &text);
            rendering.close();
        })
        .await;
}

fn started(session: &str) -> String {
    format!(
        "The subagent is working in the background (sessionID: {session}). You will receive a <background-result kind=\"subagent\"> message when it goes idle."
    )
}

fn reported(session: &str) -> String {
    format!(
        "<background-result kind=\"subagent\" id=\"{session}\">\nSynthetic report\n</background-result>"
    )
}

fn opencode_subagent_rows() -> Vec<Value> {
    vec![
        json!({
            "type": "task-tool-use",
            "timestamp": AT,
            "toolId": "task-1",
            "subagentType": "reviewer",
            "description": "Synthetic review",
            "prompt": "Review the synthetic module"
        }),
        json!({
            "type": "tool-result",
            "timestamp": AT,
            "toolId": "task-1",
            "content": started(SESSION_ID),
            "isError": false
        }),
        json!({
            "type": "task-tool-use",
            "timestamp": AT,
            "toolId": "task-2",
            "subagentType": "reviewer",
            "prompt": "Check the synthetic edge case",
            "resume": SESSION_ID
        }),
        json!({
            "type": "tool-result",
            "timestamp": AT,
            "toolId": "task-2",
            "content": format!("The subagent is working in the background (sessionID: {SESSION_ID})."),
            "isError": false
        }),
        json!({
            "type": "tool-result",
            "timestamp": AT,
            "toolId": "task-1",
            "content": reported(SESSION_ID),
            "isError": false
        }),
        json!({
            "type": "assistant-message",
            "timestamp": AT,
            "content": format!("The reviewer {SESSION_ID} found nothing.")
        }),
    ]
}

fn assert_opencode_session_labels(rows: &[Value], text: &str) {
    assert_eq!(rows[1]["content"], started("Background work 1"));
    assert_eq!(rows[2]["resume"], "Background work 1");
    assert_eq!(rows[4]["content"], reported("Background work 1"));
    assert_eq!(
        rows[5]["content"],
        "The reviewer Background work 1 found nothing."
    );
    assert!(text.contains("sessionID: Background work 1"));
    assert!(text.contains("The reviewer Background work 1 found nothing."));
    let rows = garcon_js::json::stringify(&Value::Array(rows.to_vec()));
    for id in [SESSION_ID, "ses_"] {
        assert!(!text.contains(id), "text contains {id}");
        assert!(!rows.contains(id), "rows contain {id}");
    }
}

#[tokio::test]
async fn stored_opencode_session_ids_become_labels_in_both_snapshot_formats() {
    tokio::task::LocalSet::new()
        .run_until(async {
            inspect_revision_two(&opencode_subagent_rows(), |page, text| {
                assert_opencode_session_labels(&parsed_rows(page), text);
            })
            .await;

            let root = tempfile::tempdir().unwrap();
            let legacy = json!({
                "version": 1,
                "shares": {"fixture": {
                    "shareToken": "fixture", "chatId": CHAT, "title": "Old title",
                    "agentId": "opencode", "model": "fixture", "projectPath": "/workspace",
                    "sharedAt": AT, "messages": opencode_subagent_rows()
                }}
            });
            std::fs::write(
                root.path().join("shared-chats.json"),
                garcon_js::json::stringify(&legacy),
            )
            .unwrap();
            let rendering = Rc::new(TranscriptRenderingWorker::new());
            let store = ShareStore::new(root.path(), ShareStoreOptions::new(rendering.clone()));
            store.init().await.unwrap();
            let page = store.get_messages("fixture", None).await.unwrap().unwrap();
            let text =
                std::fs::read_to_string(store.get_text_path("fixture").await.unwrap().unwrap())
                    .unwrap();
            assert_opencode_session_labels(&parsed_rows(&page.messages), &text);
            rendering.close();
        })
        .await;
}

#[tokio::test]
async fn revision_two_agent_switches_are_redacted_before_the_next_public_read() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let token = "revision-two-agent-switch";
            write_revision_two_share(
                root.path(),
                token,
                &[agent_switch()],
                "Title: Synthetic stored share\n\nfromExecutorId 11111111-1111-4111-8111-111111111111 toExecutorId 22222222-2222-4222-8222-222222222222",
            )
            .unwrap();
            let rendering = Rc::new(TranscriptRenderingWorker::new());
            let store = ShareStore::new(root.path(), ShareStoreOptions::new(rendering.clone()));
            store.init().await.unwrap();

            let page = store.get_messages(token, None).await.unwrap().unwrap();
            let page_text = page.messages.join("\n");
            assert!(!page_text.contains("ExecutorId"));
            assert!(!page_text.contains("11111111-1111-4111-8111-111111111111"));
            assert!(!page_text.contains("22222222-2222-4222-8222-222222222222"));
            let switch: Value = garcon_js::json::from_str(&page.messages[0]).unwrap();
            assert_eq!(switch["type"], "agent-switch");
            assert!(switch.get("fromExecutorId").is_none());
            assert!(switch.get("toExecutorId").is_none());

            let text_path = store.get_text_path(token).await.unwrap().unwrap();
            let text = std::fs::read_to_string(text_path).unwrap();
            assert!(text.contains("[Agent Switch]"));
            assert!(text.contains("Switched agent from claude (model-a) to codex (model-b)"));
            assert!(!text.contains("ExecutorId"));
            assert!(!text.contains("11111111-1111-4111-8111-111111111111"));
            assert!(!text.contains("22222222-2222-4222-8222-222222222222"));
            let index: Value = garcon_js::json::from_str(
                &std::fs::read_to_string(root.path().join("shared-chats.json")).unwrap(),
            )
            .unwrap();
            assert_eq!(index["shares"][token]["artifactRevision"], 3);
            rendering.close();
        })
        .await;
}

#[tokio::test]
async fn failed_revision_upgrade_does_not_serve_the_old_text() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let token = "failed-revision-upgrade";
            write_revision_two_share(
                root.path(),
                token,
                &[agent_switch()],
                "11111111-1111-4111-8111-111111111111 22222222-2222-4222-8222-222222222222",
            )
            .unwrap();
            let snapshot = root.path().join("shares").join(format!("{token}.ndjson"));
            std::fs::remove_file(&snapshot).unwrap();
            std::fs::create_dir(&snapshot).unwrap();
            let rendering = Rc::new(TranscriptRenderingWorker::new());
            let store = ShareStore::new(root.path(), ShareStoreOptions::new(rendering.clone()));
            store.init().await.unwrap();

            assert!(store.get_messages(token, None).await.is_err());
            assert!(store.get_text_path(token).await.is_err());
            rendering.close();
        })
        .await;
}

#[tokio::test]
async fn failed_revision_upgrade_write_does_not_serve_the_old_snapshot() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let token = "failed-revision-write";
            write_revision_two_share(
                root.path(),
                token,
                &[agent_switch()],
                "stale text with 11111111-1111-4111-8111-111111111111",
            )
            .unwrap();
            let text = root.path().join("shares").join(format!("{token}.txt"));
            std::fs::remove_file(&text).unwrap();
            std::fs::create_dir(&text).unwrap();
            let rendering = Rc::new(TranscriptRenderingWorker::new());
            let store = ShareStore::new(root.path(), ShareStoreOptions::new(rendering.clone()));
            store.init().await.unwrap();

            assert!(store.get_messages(token, None).await.is_err());
            assert!(store.get_text_path(token).await.is_err());
            rendering.close();
        })
        .await;
}

#[tokio::test]
async fn large_revision_upgrade_leaves_the_event_loop_responsive() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let token = "large-revision-upgrade";
            let mut messages = Vec::with_capacity(5_001);
            messages.push(agent_switch());
            messages.extend((0..5_000).map(|index| {
                json!({"type":"assistant-message","timestamp":AT,"content":format!("Synthetic answer {index} {}", "row ".repeat(24))})
            }));
            write_revision_two_share(root.path(), token, &messages, "stale text").unwrap();
            let rendering = Rc::new(TranscriptRenderingWorker::new());
            let store = ShareStore::new(root.path(), ShareStoreOptions::new(rendering.clone()));
            store.init().await.unwrap();

            let start = tokio::time::Instant::now();
            let mut last = start;
            let mut gap = Duration::ZERO;
            let interval = Duration::from_millis(1);
            let mut heartbeat = tokio::time::interval_at(start + interval, interval);
            heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            let mut ticks = 0;
            let future = store.get_messages(token, None);
            tokio::pin!(future);
            let page = loop {
                tokio::select! {
                    result = &mut future => break result.unwrap().unwrap(),
                    _ = heartbeat.tick() => {
                        ticks += 1;
                        gap = gap.max(last.elapsed());
                        last = tokio::time::Instant::now();
                    }
                }
            };
            gap = gap.max(last.elapsed());
            assert_eq!(page.messages.len(), messages.len());
            assert!(ticks > 0, "share upgrade did not yield to the event loop");
            assert!(
                gap < Duration::from_millis(250),
                "share upgrade blocked the event loop for {gap:?}"
            );
            eprintln!(
                "Rust share upgrade {}: {:.2} ms, gap {:.2} ms",
                messages.len(),
                start.elapsed().as_secs_f64() * 1000.0,
                gap.as_secs_f64() * 1000.0
            );
            rendering.close();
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
