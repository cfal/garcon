use std::{future::ready, path::PathBuf, rc::Rc};

use garcon_chats::{
    shares::render_share_rows,
    store::{ChatRegistry, NewChatRegistryEntry},
    transcript_rendering::TranscriptRenderingWorker,
};
use garcon_contract::{
    chat_id::ChatId, chat_types::parse_chat_message, preambles::ChatPreambleSelection,
    runtime_shell::RUNTIME_BASE_PATH_TOKEN, share_types::SharedChatOrigin,
};
use garcon_controller::workspace_version::open_workspace;
use garcon_ledger::{
    contracts::{LedgerRowData, LedgerRowDraft, transcript_view_id},
    store::{InitializeViewInput, TranscriptLedgerStore},
};
use garcon_stores::{
    settings::{SettingsStore, SettingsStoreOptions},
    shares::{SharePublication, ShareStore, ShareStoreOptions},
};
use serde_json::json;
use tokio::fs;

use super::*;

const CHAT: &str = "1795856400000000";
const TITLE: &str = "Synthetic share <asset>";
const ANSWER: &str = "Synthetic test output passed";
const SENTINEL: &str = "/private/share-project";
const AT: &str = "2026-11-28T09:00:00.000Z";

struct Reply {
    status: u16,
    head: String,
    body: String,
}

impl Reply {
    fn header(&self, name: &str) -> Option<&str> {
        self.head
            .lines()
            .filter_map(|line| line.split_once(':'))
            .find_map(|(key, value)| key.eq_ignore_ascii_case(name).then(|| value.trim()))
    }

    fn assert_public_headers(&self) {
        assert_eq!(
            self.header("x-robots-tag"),
            Some("noindex, nofollow, noarchive")
        );
        assert_eq!(self.header("referrer-policy"), Some("no-referrer"));
    }
}

struct Fixture {
    server: Controller,
    token: String,
    workspace: PathBuf,
}

async fn live(
    trust_proxy: bool,
    large: bool,
    app_title: Option<&str>,
    check: impl AsyncFnOnce(&Fixture),
) {
    LocalSet::new().run_until(async {
        let root = tempfile::tempdir().unwrap();
        let mut config = config(root.path());
        config.auth_disabled = true;
        // The original representation assertions run below the compression wrapper.
        config.http_compression_enabled = false;
        config.trust_proxy_enabled = trust_proxy;
        config.public_url = Some("https://example.invalid/".into());
        config.web_build_dir = root.path().join("web").to_str().unwrap().into();
        fs::create_dir(&config.web_build_dir).await.unwrap();
        fs::write(Path::new(&config.web_build_dir).join("index.html"), format!(
            "<html><head><base href=\"{RUNTIME_BASE_PATH_TOKEN}/\"><title>Old</title><meta name=\"apple-mobile-web-app-title\" content=\"Old\" /></head><body></body></html>"
        )).await.unwrap();

        let workspace = Path::new(&config.workspace_dir);
        fs::create_dir_all(workspace).await.unwrap();
        open_workspace(workspace).await.unwrap();
        let registry = ChatRegistry::open(workspace).await.unwrap();
        assert!(registry.add_chat(NewChatRegistryEntry::new(
            ChatId::parse_str(CHAT).unwrap(), "codex".into(), "synthetic-model".into(), SENTINEL.into(),
            ChatPreambleSelection { revision: 0, ordered_preamble_ids: vec![] },
        )).unwrap());
        registry.flush().await.unwrap();
        registry.drain().await;
        if let Some(app_title) = app_title {
            let settings = SettingsStore::open(&config.workspace_dir, SettingsStoreOptions::default()).await.unwrap();
            settings.set_ui_settings(json!({"appIdentity":{"title":app_title}}).as_object().unwrap()).await.unwrap();
        }
        let token = publish(workspace, large).await;
        let workspace = workspace.to_owned();
        let local = Executor::start(ExecutorOptions {
            executor_id: LOCAL_EXECUTOR_ID.into(),
            project_base_path: config.project_base_path.clone(),
            terminal_runtime_id: None, user_shell: None, child_environment: None, integrations: None,
        }).await.unwrap();
        let server = Controller::start(config, local.api()).await.unwrap();
        let f = Fixture { server, token, workspace };
        check(&f).await;
        f.server.shutdown().await.unwrap();
    }).await;
}

async fn publish(workspace: &Path, large: bool) -> String {
    let store = Rc::new(
        TranscriptLedgerStore::new_managed(
            workspace.join("transcript-ledgers").to_str().unwrap(),
            Default::default(),
        )
        .unwrap(),
    );
    let pin = store.pin_chat_for_test(CHAT).await.unwrap();
    let content = if large {
        ANSWER.repeat(100_000)
    } else {
        ANSWER.into()
    };
    let rows = [
        json!({"type":"user-message","content":"Synthetic input"}),
        json!({"type":"command-output","commandId":"synthetic","channel":"stdout","format":"plain",
            "content":"Synthetic output","context":{"executorId":"local","projectPath":SENTINEL},"offset":0}),
        json!({"type":"command-result","commandId":"synthetic","result":{
            "outcome":"finished","exitCode":0,"signal":null,"capture":"complete",
            "cwd":{"kind":"reported","path":format!("{SENTINEL}/packages")},
        }}),
        json!({"type":"assistant-message","content":content}),
        json!({"type":"bash-tool-use","toolId":"tool-1","command":"echo synthetic"}),
        json!({"type":"tool-result","toolId":"tool-1","content":{"raw":"Synthetic tool result"},"isError":false}),
    ].map(|mut raw| {
        raw["timestamp"] = json!(AT);
        LedgerRowDraft {
            at: AT.into(), provider_meta: None, data: LedgerRowData::ProviderRow {
                message: parse_chat_message(&raw).unwrap().unwrap(),
            },
        }
    });
    store
        .initialize_current_view(
            CHAT,
            InitializeViewInput {
                view_id: Some(transcript_view_id("synthetic-view").unwrap()),
                content_start_ordinal: 2,
                rows: &rows,
            },
        )
        .unwrap();
    let watermark = store.high_watermark(CHAT).unwrap();
    let stored = store
        .with_stored_rows_through(CHAT, &watermark, |rows| ready(Ok(rows)), None)
        .await
        .unwrap();
    drop(pin);
    store.close_for_test().await.unwrap();
    let shares = ShareStore::new(
        workspace,
        ShareStoreOptions::new(Rc::new(TranscriptRenderingWorker::new())),
    );
    shares.init().await.unwrap();
    shares
        .publish(
            CHAT,
            SharePublication {
                chat_id: CHAT.into(),
                title: TITLE.into(),
                agent_id: "codex".into(),
                model: "synthetic-model".into(),
                project_path: SENTINEL.into(),
                shared_at: AT.into(),
                origin: Some(SharedChatOrigin {
                    transcript_view_id: "synthetic-view".into(),
                    last_ordinal: rows.len() as u64,
                }),
                content_start_ordinal: 2,
            },
            render_share_rows(stored),
            None,
        )
        .await
        .unwrap()
        .share_token
}

impl Fixture {
    async fn get(&self, path: &str, accept: Option<&str>, forwarded: Option<&str>) -> Reply {
        let wire = timeout(Duration::from_secs(5), async {
            let mut socket = TcpStream::connect(SocketAddr::from((
                [127, 0, 0, 1],
                self.server.address.port(),
            )))
            .await
            .unwrap();
            let mut query =
                format!("GET {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n");
            if let Some(accept) = accept {
                query.push_str(&format!("Accept: {accept}\r\n"));
            }
            if let Some(address) = forwarded {
                query.push_str(&format!("X-Forwarded-For: {address}\r\n"));
            }
            query.push_str("\r\n");
            socket.write_all(query.as_bytes()).await.unwrap();
            let mut wire = String::new();
            socket.read_to_string(&mut wire).await.unwrap();
            wire
        })
        .await
        .unwrap();
        let (head, body) = wire.split_once("\r\n\r\n").unwrap();
        let status = head
            .split_ascii_whitespace()
            .nth(1)
            .unwrap()
            .parse()
            .unwrap();
        Reply {
            status,
            head: head.into(),
            body: body.into(),
        }
    }

    fn canonical(&self) -> String {
        format!("/shared/{}", self.token)
    }
    fn transcript(&self) -> String {
        format!("/shared/llm/{}", self.token)
    }
}

#[tokio::test]
async fn renders_plain_text_transcript_at_shared_llm_token() {
    live(false, false, None, async |f| {
        let reply = f.get(&f.transcript(), None, None).await;
        assert_eq!(reply.status, 200);
        assert!(
            reply
                .header("content-type")
                .unwrap()
                .starts_with("text/plain")
        );
        assert!(reply.body.contains(&format!("Title: {TITLE}")));
        assert!(reply.body.contains(&format!("[User] {AT}")));
        assert!(reply.body.contains(&format!("[Tool Result] {AT}")));
        assert!(reply.body.contains("Synthetic tool result"));
        assert!(reply.body.contains(ANSWER));
    })
    .await;
}

#[tokio::test]
async fn returns_404_when_the_shared_transcript_does_not_exist() {
    live(false, false, None, async |f| {
        let reply = f.get("/shared/llm/missing-token", None, None).await;
        assert_eq!(reply.status, 404);
        assert_eq!(
            garcon_js::json::from_str::<Value>(&reply.body).unwrap()["error"],
            "Share not found"
        );
    })
    .await;
}

#[tokio::test]
async fn answers_malformed_percent_encoded_share_tokens_exactly_like_unknown_ones() {
    live(false, false, None, async |f| {
        let malformed = f.get("/shared/llm/%", None, None).await;
        let unknown = f.get("/shared/llm/missing-token", None, None).await;
        assert_eq!(malformed.status, 404);
        assert_eq!(unknown.status, malformed.status);
        assert_eq!(unknown.body, malformed.body);
        assert_eq!(
            unknown.header("cache-control"),
            malformed.header("cache-control")
        );
    })
    .await;
}

#[tokio::test]
async fn answers_missing_malformed_and_unknown_tokens_identically_through_the_real_store() {
    live(false, false, None, async |f| {
        let endpoint = "/api/v1/shared";
        let missing = f.get(endpoint, None, None).await;
        assert_eq!(missing.status, 404);
        assert_eq!(
            garcon_js::json::from_str::<Value>(&missing.body).unwrap(),
            json!({"success":false,"error":"Share not found","errorCode":"VALIDATION_FAILED","retryable":false}),
        );
        for invalid in [
            String::new(), "..%2F..%2Fsynthetic".into(), "__proto__".into(),
            "has%20space%00".into(), "x".repeat(4096), "A".repeat(32),
        ] {
            let reply = f.get(&format!("{endpoint}?token={invalid}"), None, None).await;
            assert_eq!(reply.status, missing.status);
            assert_eq!(reply.body, missing.body);
            for header in ["content-type", "cache-control", "x-robots-tag", "referrer-policy"] {
                assert_eq!(reply.header(header), missing.header(header), "{header}");
            }
        }
        assert_eq!(f.get(&format!("{endpoint}?token={}", f.token), None, None).await.status, 200);
    }).await;
}

#[tokio::test]
async fn keeps_s_s_out_of_search_indexes_and_referrers() {
    live(false, false, None, async |f| {
        let json = format!("/api/v1/shared?token={}", f.token);
        let canonical = f.canonical();
        let text = f.transcript();
        for (path, accept) in [
            (json.as_str(), None),
            ("/api/v1/shared?token=missing-token", None),
            (canonical.as_str(), Some("text/html")),
            (canonical.as_str(), None),
            ("/shared/missing-token", Some("text/html")),
            (text.as_str(), None),
            ("/shared/llm/missing-token", None),
        ] {
            f.get(path, accept, None).await.assert_public_headers();
        }
    })
    .await;
}

#[tokio::test]
async fn serves_the_production_limiter_with_429_and_retry_after_after_the_configured_misses_on_any_public_route()
 {
    live(true, false, None, async |f| {
        let exhausted = Some("192.0.2.1");
        for i in 0..60 {
            assert_eq!(
                f.get(
                    &format!("/api/v1/shared?token=missing-{i}"),
                    None,
                    exhausted
                )
                .await
                .status,
                404
            );
        }
        let existing = format!("/api/v1/shared?token={}", f.token);
        let mut artifacts = Vec::new();
        for extension in ["ndjson", "txt"] {
            let path = f
                .workspace
                .join("shares")
                .join(format!("{}.{extension}", f.token));
            let backup = path.with_extension(format!("{extension}.saved"));
            fs::rename(&path, &backup).await.unwrap();
            fs::create_dir(&path).await.unwrap();
            artifacts.push((path, backup));
        }
        for path in [
            "/api/v1/shared?token=missing".into(),
            "/api/v1/shared".into(),
            existing.clone(),
            f.canonical(),
            f.transcript(),
        ] {
            let reply = f.get(&path, Some("text/html"), exhausted).await;
            assert_eq!(reply.status, 429, "{path}");
            reply.assert_public_headers();
            assert_eq!(reply.header("retry-after"), Some("60"));
            assert_eq!(
                reply.header("cache-control"),
                Some("no-cache, no-store, must-revalidate")
            );
            assert_eq!(
                garcon_js::json::from_str::<Value>(&reply.body).unwrap(),
                json!({
                    "success":false,"error":"Too many requests. Please try again later.",
                    "errorCode":"RATE_LIMITED","retryable":true,
                })
            );
        }
        for (path, backup) in artifacts {
            fs::remove_dir(&path).await.unwrap();
            fs::rename(backup, path).await.unwrap();
        }
        assert_eq!(f.get(&existing, None, Some("192.0.2.2")).await.status, 200);
    })
    .await;
}

#[tokio::test]
async fn keys_clients_by_forwarded_address_only_when_the_proxy_is_trusted() {
    for trust_proxy in [true, false] {
        live(trust_proxy, false, None, async |f| {
            let path = "/api/v1/shared?token=missing";
            let first = Some("198.51.100.1");
            let second = Some("198.51.100.2");
            for _ in 0..60 {
                assert_eq!(f.get(path, None, first).await.status, 404);
            }
            assert_eq!(f.get(path, None, first).await.status, 429);
            assert_eq!(
                f.get(path, None, second).await.status,
                if trust_proxy { 404 } else { 429 }
            );
        })
        .await;
    }
}

#[tokio::test]
async fn withholds_execution_context_and_the_project_path_from_every_public_representation() {
    live(false, false, None, async |f| {
        for (path, accept) in [
            (format!("/api/v1/shared?token={}", f.token), None),
            (f.canonical(), Some("text/html")),
            (f.canonical(), Some("text/plain")),
            (f.transcript(), None),
        ] {
            let reply = f.get(&path, accept, None).await;
            assert_eq!(reply.status, 200);
            assert!(!reply.body.contains(SENTINEL));
            assert!(!reply.body.contains("executorId"));
            assert!(!reply.body.contains("projectPath"));
            if path.starts_with("/api/v1/shared?") {
                let body: Value = garcon_js::json::from_str(&reply.body).unwrap();
                let snapshot = &body["snapshot"];
                let mut fields: Vec<_> = snapshot
                    .as_object()
                    .unwrap()
                    .keys()
                    .map(String::as_str)
                    .collect();
                fields.sort_unstable();
                assert_eq!(
                    fields,
                    [
                        "agentId",
                        "frozenMessageCount",
                        "messages",
                        "model",
                        "shareToken",
                        "sharedAt",
                        "title"
                    ]
                );
                assert_eq!(snapshot["frozenMessageCount"], 1);
                let messages = snapshot["messages"].as_array().unwrap();
                assert_eq!(messages[1]["type"], "command-output");
                assert_eq!(messages[1]["content"], "Synthetic output");
                assert_eq!(messages[1].get("context"), Some(&Value::Null));
                assert_eq!(messages[2]["type"], "command-result");
                assert_eq!(messages[2]["result"]["cwd"], json!({"kind":"withheld"}));
            }
        }
    })
    .await;
}

#[tokio::test]
async fn serves_bounded_html_with_metadata_and_machine_readable_transcript_links() {
    live(false, false, None, async |f| {
        let reply = f.get(&f.canonical(), Some("text/html"), None).await;
        let body = &reply.body;
        assert_eq!(reply.status, 200);
        assert!(
            reply
                .header("content-type")
                .unwrap()
                .starts_with("text/html")
        );
        assert!(
            body.contains(
                "<meta property=\"og:title\" content=\"Synthetic share &lt;asset&gt;\" />"
            )
        );
        assert!(body.contains("<meta property=\"og:site_name\" content=\"Garcon\" />"));
        assert!(body.contains(&format!(
            "<meta property=\"og:url\" content=\"https://example.invalid{}\" />",
            f.canonical()
        )));
        assert!(body.contains("rel=\"alternate\" type=\"text/plain\""));
        assert!(body.contains(&format!("href=\"{}\"", f.transcript())));
        assert_eq!(
            reply.header("link").unwrap(),
            format!(
                "<{}>; rel=\"alternate\"; type=\"text/plain\"",
                f.transcript()
            )
        );
        assert_eq!(reply.header("vary"), Some("Accept"));
        assert!(body.contains("Read the full plain-text transcript"));
        assert!(!body.contains(ANSWER));
    })
    .await;
}

#[tokio::test]
async fn keeps_canonical_html_size_independent_of_transcript_size() {
    live(false, true, None, async |f| {
        let reply = f.get(&f.canonical(), Some("text/html"), None).await;
        assert_eq!(reply.status, 200);
        assert!(reply.body.len() < 100_000);
        assert!(!reply.body.contains(ANSWER));
    })
    .await;
}

#[tokio::test]
async fn serves_plain_text_from_the_canonical_url_when_explicitly_requested() {
    live(false, false, None, async |f| {
        let reply = f.get(&f.canonical(), Some("text/plain"), None).await;
        assert_eq!(reply.status, 200);
        assert!(
            reply
                .header("content-type")
                .unwrap()
                .starts_with("text/plain")
        );
        assert_eq!(reply.header("vary"), Some("Accept"));
        assert!(reply.body.contains(ANSWER));
    })
    .await;
}

#[tokio::test]
async fn negotiates_weighted_and_generic_accept_headers_without_serving_rejected_types() {
    live(false, false, None, async |f| {
        for (accept, status, kind) in [
            (None, 200, Some("text/plain")),
            (Some("*/*"), 200, Some("text/plain")),
            (Some("text/plain;q=0"), 406, None),
            (
                Some("text/plain;q=1, text/html;q=0"),
                200,
                Some("text/plain"),
            ),
            (
                Some("text/plain;q=0.5, text/html;q=0.9"),
                200,
                Some("text/html"),
            ),
            (Some("text/html, */*;q=0.8"), 200, Some("text/html")),
        ] {
            let reply = f.get(&f.canonical(), accept, None).await;
            assert_eq!(reply.status, status, "{accept:?}");
            assert_eq!(reply.header("vary"), Some("Accept"));
            if let Some(kind) = kind {
                assert!(reply.header("content-type").unwrap().starts_with(kind));
            }
        }
    })
    .await;
}

#[tokio::test]
async fn uses_the_remote_app_title_in_shared_page_metadata() {
    live(false, false, Some("Garcon - Work"), async |f| {
        let reply = f.get(&f.canonical(), Some("text/html"), None).await;
        assert_eq!(reply.status, 200);
        assert!(
            reply
                .body
                .contains("<title>Synthetic share &lt;asset&gt; \u{b7} Garcon - Work</title>")
        );
        assert!(
            reply
                .body
                .contains("<meta property=\"og:site_name\" content=\"Garcon - Work\" />")
        );
        assert!(
            reply
                .body
                .contains("<meta name=\"apple-mobile-web-app-title\" content=\"Garcon - Work\" />")
        );
    })
    .await;
}

#[tokio::test]
async fn html_escapes_snapshot_content_to_prevent_markup_injection() {
    live(false, false, None, async |f| {
        let reply = f.get(&f.canonical(), Some("text/html"), None).await;
        assert_eq!(reply.status, 200);
        assert!(!reply.body.contains(TITLE));
        assert!(reply.body.contains("Synthetic share &lt;asset&gt;"));
    })
    .await;
}

#[tokio::test]
async fn serves_the_not_found_path_without_throwing_when_the_token_is_unknown() {
    live(false, false, None, async |f| {
        let reply = f.get("/shared/missing-token", None, None).await;
        assert!([200, 404].contains(&reply.status));
        assert!(!reply.body.contains(ANSWER));
    })
    .await;
}
