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
    contracts::{LedgerAgentSwitchDetail, LedgerRowData, LedgerRowDraft, transcript_view_id},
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
const FROM_EXECUTOR: &str = "11111111-1111-4111-8111-111111111111";
const TO_EXECUTOR: &str = "22222222-2222-4222-8222-222222222222";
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
    serve(
        trust_proxy,
        app_title,
        async |workspace| publish(workspace, large).await,
        check,
    )
    .await;
}

async fn serve(
    trust_proxy: bool,
    app_title: Option<&str>,
    share: impl AsyncFnOnce(&Path) -> String,
    check: impl AsyncFnOnce(&Fixture),
) {
    LocalSet::new().run_until(async {
        let root = tempfile::tempdir().unwrap();
        let mut config = config(root.path());
        config.auth_disabled = true;
        config.http_compression_enabled = false;
        config.trust_proxy_enabled = trust_proxy;
        config.public_url = Some("https://example.invalid/".into());
        let build = root.path().join("web");
        fs::create_dir(&build).await.unwrap();
        fs::write(build.join("index.html"), format!(
            "<html><head><base href=\"{RUNTIME_BASE_PATH_TOKEN}/\"><title>Old</title><meta name=\"apple-mobile-web-app-title\" content=\"Old\" /></head><body></body></html>"
        )).await.unwrap();

        config.web_build = garcon_controller::config::WebBuildSource::Directory(build);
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
        let token = share(workspace).await;
        let workspace = workspace.to_owned();
        let server = start_controller(config).await;
        let f = Fixture { server, token, workspace };
        check(&f).await;
        f.server.shutdown().await.unwrap();
    }).await;
}

async fn stored_revision_two(workspace: &Path, messages: &[Value], stale: &str) -> String {
    let token = "stored-revision-two";
    fs::create_dir(workspace.join("shares")).await.unwrap();
    let entry = json!({
        "shareToken": token,
        "chatId": CHAT,
        "title": "Synthetic stored share",
        "agentId": "codex",
        "model": "synthetic-model",
        "projectPath": SENTINEL,
        "sharedAt": AT,
        "artifactRevision": 2
    });
    let index = json!({"version": 2, "shares": {(token): entry.clone()}});
    fs::write(
        workspace.join("shared-chats.json"),
        garcon_js::json::stringify(&index),
    )
    .await
    .unwrap();
    let mut header = entry;
    header["messageCount"] = json!(messages.len());
    let mut snapshot = garcon_js::json::stringify(&header);
    for message in messages {
        snapshot.push('\n');
        snapshot.push_str(&garcon_js::json::stringify(message));
    }
    fs::write(
        workspace.join("shares").join(format!("{token}.ndjson")),
        snapshot,
    )
    .await
    .unwrap();
    fs::write(workspace.join("shares").join(format!("{token}.txt")), stale)
        .await
        .unwrap();
    token.to_owned()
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
    let mut rows = [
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
    ]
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
    .into_iter()
    .collect::<Vec<_>>();
    rows.push(LedgerRowDraft {
        at: AT.into(),
        provider_meta: None,
        data: LedgerRowData::AgentSwitch {
            detail: LedgerAgentSwitchDetail {
                from_executor_id: Some(FROM_EXECUTOR.into()),
                to_executor_id: Some(TO_EXECUTOR.into()),
                from_agent_id: "claude".into(),
                to_agent_id: "codex".into(),
                from_model: Some("model-a".into()),
                to_model: Some("model-b".into()),
            },
        },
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
            &CHAT.parse().unwrap(),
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

    async fn public_representations(&self) -> Vec<Reply> {
        vec![
            self.get(&format!("/api/v1/shared?token={}", self.token), None, None)
                .await,
            self.get(&self.transcript(), None, None).await,
            self.get(&self.canonical(), Some("text/plain"), None).await,
            self.get(&self.canonical(), Some("text/html"), None).await,
        ]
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
            json!({"success":false,"error":"Share not found","errorCode":"SHARE_NOT_FOUND","retryable":false}),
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
            assert!(!reply.body.contains(FROM_EXECUTOR));
            assert!(!reply.body.contains(TO_EXECUTOR));
            if accept == Some("text/plain") || path == f.transcript() {
                assert!(
                    reply
                        .body
                        .contains("Switched agent from claude (model-a) to codex (model-b)"),
                    "{path}"
                );
            }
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
                let switch = messages.last().unwrap();
                assert_eq!(switch["type"], "agent-switch");
                assert!(switch.get("fromExecutorId").is_none());
                assert!(switch.get("toExecutorId").is_none());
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

const THREAD_A: &str = "11111111-1111-4111-8111-111111111111";
const THREAD_B: &str = "22222222-2222-4222-8222-222222222222";
const THREAD_INTERNAL: &str = "33333333-3333-4333-8333-333333333333";
const FINGERPRINT: &str = "codex-subagent:private-fingerprint";
const SECRET_TOKEN: &str = "SECRET_TOKEN_7b2e";

fn answered(answers: Value) -> Value {
    json!({"type":"ask-user-question-response","outcome":"answered","answers":answers})
}

fn withheld(id: &str) -> Value {
    json!({"questionId": id, "selectedOptionIds":[], "text":"Answer withheld"})
}

fn codex_questions() -> Value {
    json!([
        {"id":"mode","prompt":"Which mode?","options":[
            {"id":"option-0","label":"Fast","description":"Quick path"},
            {"id":"option-1","label":"Careful","description":"Detailed path"}],
         "header":"Mode","allowFreeText":true,"allowNotes":true,"isSecret":false},
        {"id":"token","prompt":"Access token?","options":[],"allowFreeText":true,"allowNotes":true,"isSecret":true}
    ])
}

fn codex_live_rows() -> Vec<Value> {
    vec![
        json!({"type":"permission-request","timestamp":AT,"permissionOccurrenceId":"occurrence-questions",
            "requestedTool":{"type":"ask-user-question-tool-use","timestamp":AT,"toolId":"item-questions",
                "questions":codex_questions()}}),
        json!({"type":"permission-resolved","timestamp":AT,"permissionOccurrenceId":"occurrence-questions",
            "allowed":true,"questionResponse":answered(json!([
                {"questionId":"mode","selectedOptionIds":["option-1"],"text":"PUBLIC_NOTE"},
                {"questionId":"token","selectedOptionIds":[],"text":SECRET_TOKEN}]))}),
        json!({"type":"tool-result","timestamp":AT,"toolId":"item-questions","isError":false,
            "content":{"answers":{
                "mode":{"answers":["Careful","user_note: PUBLIC_NOTE"]},
                "token":{"answers":[SECRET_TOKEN]}}}}),
        json!({"type":"codex-subagent-tool-use","timestamp":AT,"toolId":"item-send","action":"send_input",
            "details":{"target":THREAD_A,"message":"Inspect","agentStates":{(THREAD_A):{"status":"running"}}}}),
        json!({"type":"tool-result","timestamp":AT,"toolId":"item-send","isError":false,
            "content":{(THREAD_A):{"status":"completed","message":"Done"}}}),
        json!({"type":"codex-subagent-tool-use","timestamp":AT,"toolId":"item-wait","action":"wait_agent",
            "details":{"targets":[THREAD_A,THREAD_B],"agentStates":{
                (THREAD_A):{"status":"completed"},
                (THREAD_B):{"status":"errored","message":"Failed"}}}}),
        json!({"type":"tool-result","timestamp":AT,"toolId":"item-wait","isError":false,
            "content":{(THREAD_A):{"status":"completed"},(THREAD_B):{"status":"errored","message":"Failed"}}}),
        json!({"type":"assistant-message","timestamp":AT,
            "content":format!("Agent {THREAD_A} finished; {THREAD_B} failed.")}),
    ]
}

fn codex_older_rows() -> Vec<Value> {
    vec![
        json!({"type":"ask-user-question-tool-use","timestamp":AT,"toolId":"call-questions",
            "questions":codex_questions()}),
        json!({"type":"tool-result","timestamp":AT,"toolId":"call-questions","isError":false,"content":{
            "answers":{
                "mode":{"answers":["Careful","user_note:  Only tests\n "]},
                "token":{"answers":[SECRET_TOKEN]}},
            "toolUseResult":{
                "answers":{"mode":["Careful"],"token":[SECRET_TOKEN]},
                "textAnswers":{"mode":" Only tests\n "}}}}),
        json!({"type":"codex-subagent-tool-use","timestamp":AT,"toolId":"call-v1-spawn","action":"spawn_agent",
            "details":{"message":"inspect this repo","forkContext":true}}),
        json!({"type":"tool-result","timestamp":AT,"toolId":"call-v1-spawn","isError":false,
            "content":{"agent_id":THREAD_A,"nickname":"reviewer"}}),
        json!({"type":"codex-subagent-tool-use","timestamp":AT,"toolId":"activity-1","action":"agent_status",
            "details":{"target":THREAD_A,"threadId":THREAD_INTERNAL,
                "agentStates":{(THREAD_A):{"status":"running"}},"lifecycleSource":"structured"}}),
        json!({"type":"codex-subagent-tool-use","timestamp":AT,"toolId":"worker-final-v1","action":"agent_status",
            "details":{"target":THREAD_A,"agentStates":{(THREAD_A):{"status":"completed"}},
                "lifecycleSource":"legacy","sourceFingerprint":FINGERPRINT}}),
        json!({"type":"tool-result","timestamp":AT,"toolId":"call-v1-send","isError":true,
            "content":format!("agent {THREAD_B} not found")}),
        json!({"type":"codex-subagent-tool-use","timestamp":AT,"toolId":"call-v1-wait","action":"wait_agent",
            "details":{"targets":[THREAD_B],"agentStates":{}}}),
    ]
}

fn claude_rows() -> Vec<Value> {
    vec![
        json!({"type":"ask-user-question-tool-use","timestamp":AT,"toolId":"toolu_synthetic","title":"Release",
            "questions":[{"id":"Which release?","prompt":"Which release?","header":"Release","options":[
                {"id":"Minor","label":"Minor","description":"Patch fixes","preview":"1.2.3"}],"allowMultiple":false}]}),
        json!({"type":"tool-result","timestamp":AT,"toolId":"toolu_synthetic","isError":false,
            "content":"User has answered your questions: \"Release\"=\"Minor\""}),
    ]
}

fn fx_rows() -> Vec<Value> {
    vec![
        json!({"type":"ask-user-question-tool-use","timestamp":AT,"toolId":"fx-question-call",
            "questions":[{"id":"question-1","prompt":"Ship?","options":[],"allowMultiple":false,"allowFreeText":true}]}),
        json!({"type":"tool-result","timestamp":AT,"toolId":"fx-question-call","isError":false,"content":{
            "raw":"[{\"question\":\"Ship?\",\"answer\":\"PUBLIC_FX\"}]",
            "toolUseResult":{"answers":{"question-1":"PUBLIC_FX"}}}}),
    ]
}

fn opencode_rows() -> Vec<Value> {
    vec![
        json!({"type":"permission-request","timestamp":AT,"permissionOccurrenceId":"ope-question",
            "requestedTool":{"type":"ask-user-question-tool-use","timestamp":AT,"toolId":"call-question",
                "questions":[{"id":"question-1","prompt":"Deploy?","header":"Deploy","options":[
                    {"id":"question-1-option-1","label":"Yes","description":"Ship it"}],"allowMultiple":false}]}}),
        json!({"type":"permission-resolved","timestamp":AT,"permissionOccurrenceId":"ope-question","allowed":true,
            "questionResponse":answered(json!([
                {"questionId":"question-1","selectedOptionIds":["question-1-option-1"]}]))}),
        json!({"type":"tool-result","timestamp":AT,"toolId":"call-question","isError":false,"content":{"raw":"Yes"}}),
    ]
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
        json!({"type":"opencode-wait-tool-use","timestamp":AT,"toolId":"wait-1"}),
        json!({"type":"opencode-cancel-tool-use","timestamp":AT,"toolId":"call-cancel",
            "ids":[SESSION_ID, SHELL_ID]}),
        json!({"type":"tool-result","timestamp":AT,"toolId":"call-cancel","isError":false,
            "content":format!(
                "Cancelled {SESSION_ID}.\nNo running background work with id {SHELL_ID}.")}),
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

fn opencode_cancel_public_rows(rows: &[Value]) {
    assert_eq!(rows[0]["type"], "opencode-wait-tool-use");
    assert_eq!(
        rows[1]["ids"],
        json!(["Background work 1", "Background work 2"])
    );
    assert_eq!(
        rows[2]["content"],
        "Cancelled Background work 1.\nNo running background work with id Background work 2."
    );
    assert_eq!(
        rows[3]["content"],
        "<background-result kind=\"image\" id=\"Background work 3\">Synthetic image</background-result>"
    );
    assert_eq!(
        rows[4]["content"],
        "<background-result kind=\"video\" id=\"Background work 4\">Synthetic video</background-result>"
    );
    assert_eq!(
        rows[5]["content"],
        "Command Background work 5; run Background work 6; first automation Background work 7; second Background work 8."
    );
    assert_eq!(rows[6]["ids"], json!(["Background work 3 "]));
    assert_eq!(
        rows[7]["content"],
        "_Background work 3_ __Background work 4__ msg_fork_notice_Background work 9"
    );
}

fn opencode_subagent_rows() -> Vec<Value> {
    vec![
        json!({"type":"task-tool-use","timestamp":AT,"toolId":"task-1","subagentType":"reviewer",
            "description":"Synthetic review","prompt":"Review the synthetic module"}),
        json!({"type":"tool-result","timestamp":AT,"toolId":"task-1","isError":false,
            "content":format!("The subagent is working in the background (sessionID: {SESSION_ID}).")}),
        json!({"type":"task-tool-use","timestamp":AT,"toolId":"task-2","subagentType":"reviewer",
            "prompt":"Check the synthetic edge case","resume":SESSION_ID}),
        json!({"type":"tool-result","timestamp":AT,"toolId":"task-1","isError":false,
            "content":format!(
                "<background-result kind=\"subagent\" id=\"{SESSION_ID}\">\nSynthetic report\n</background-result>")}),
        json!({"type":"assistant-message","timestamp":AT,
            "content":format!("The reviewer {SESSION_ID} found nothing.")}),
    ]
}

fn opencode_subagent_public_rows(rows: &[Value]) {
    assert_eq!(
        rows[1]["content"],
        "The subagent is working in the background (sessionID: Background work 1)."
    );
    assert_eq!(rows[2]["resume"], "Background work 1");
    assert_eq!(
        rows[3]["content"],
        "<background-result kind=\"subagent\" id=\"Background work 1\">\nSynthetic report\n</background-result>"
    );
    assert_eq!(
        rows[4]["content"],
        "The reviewer Background work 1 found nothing."
    );
}

struct ProviderCase {
    name: &'static str,
    messages: Vec<Value>,
    unchanged: bool,
    forbidden: Vec<&'static str>,
    kept_in_rows: Vec<&'static str>,
    kept_in_text: Vec<&'static str>,
    check: Option<fn(&[Value])>,
}

fn live_public_rows(rows: &[Value]) {
    let rebuilt = answered(json!([
        {"questionId":"mode","selectedOptionIds":["option-1"],"text":"PUBLIC_NOTE"},
        withheld("token")
    ]));
    assert_eq!(rows[1]["questionResponse"], rebuilt);
    assert_eq!(rows[2]["content"], rebuilt);
    assert_eq!(rows[3]["details"]["target"], "Agent 1");
    assert_eq!(
        rows[3]["details"]["agentStates"]["Agent 1"]["status"],
        "running"
    );
    assert_eq!(rows[4]["content"]["Agent 1"]["message"], "Done");
    assert_eq!(rows[5]["details"]["targets"], json!(["Agent 1", "Agent 2"]));
    assert_eq!(rows[6]["content"]["Agent 2"]["status"], "errored");
    assert_eq!(
        rows[7]["content"],
        "Agent Agent 1 finished; Agent 2 failed."
    );
}

fn older_public_rows(rows: &[Value]) {
    assert_eq!(
        rows[1]["content"],
        answered(json!([
            {"questionId":"mode","selectedOptionIds":["option-1"],"text":" Only tests\n "},
            withheld("token")
        ]))
    );
    assert_eq!(
        rows[3]["content"],
        json!({"agent_id":"Agent 1","nickname":"reviewer"})
    );
    assert_eq!(rows[4]["details"]["target"], "Agent 1");
    assert!(rows[4]["details"].get("threadId").is_none());
    assert_eq!(rows[5]["details"]["target"], "Agent 1");
    assert!(rows[5]["details"].get("sourceFingerprint").is_none());
    assert_eq!(rows[6]["content"], "agent Agent 2 not found");
    assert_eq!(rows[7]["details"]["targets"], json!(["Agent 2"]));
}

fn provider_cases() -> Vec<ProviderCase> {
    vec![
        ProviderCase {
            name: "codex live",
            messages: codex_live_rows(),
            unchanged: false,
            forbidden: vec![SECRET_TOKEN, THREAD_A, THREAD_B],
            kept_in_rows: vec!["PUBLIC_NOTE", "Answer withheld", "Agent 1", "Agent 2"],
            kept_in_text: vec![
                "- Which mode?: Careful; PUBLIC_NOTE",
                "- Access token?: Answer withheld",
                "Targets: Agent 1, Agent 2",
                "Agent Agent 1 finished; Agent 2 failed.",
            ],
            check: Some(live_public_rows),
        },
        ProviderCase {
            name: "codex older transcript",
            messages: codex_older_rows(),
            unchanged: false,
            forbidden: vec![
                SECRET_TOKEN,
                THREAD_A,
                THREAD_B,
                THREAD_INTERNAL,
                FINGERPRINT,
            ],
            kept_in_rows: vec![
                "Only tests",
                "Answer withheld",
                "Agent 1",
                "Agent 2",
                "reviewer",
            ],
            kept_in_text: vec![
                "- Which mode?: Careful; Only tests",
                "- Access token?: Answer withheld",
                "Agent 1",
                "agent Agent 2 not found",
            ],
            check: Some(older_public_rows),
        },
        ProviderCase {
            name: "claude",
            messages: claude_rows(),
            unchanged: true,
            forbidden: vec![],
            kept_in_rows: vec!["Minor"],
            kept_in_text: vec!["Which release?", "Minor"],
            check: None,
        },
        ProviderCase {
            name: "fx",
            messages: fx_rows(),
            unchanged: true,
            forbidden: vec![],
            kept_in_rows: vec!["PUBLIC_FX"],
            kept_in_text: vec!["Ship?", "PUBLIC_FX"],
            check: None,
        },
        ProviderCase {
            name: "opencode",
            messages: opencode_rows(),
            unchanged: true,
            forbidden: vec![],
            kept_in_rows: vec!["question-1-option-1"],
            kept_in_text: vec!["Deploy?: Yes"],
            check: None,
        },
        ProviderCase {
            name: "opencode cancel",
            messages: opencode_cancel_rows(),
            unchanged: false,
            forbidden: vec![
                SESSION_ID,
                SHELL_ID,
                SCRIPT_ID,
                SCRIPT_RUN_ID,
                IMAGE_ID,
                VIDEO_ID,
                AUTOMATION_ID,
            ],
            kept_in_rows: vec![
                "Background work 1",
                "Background work 2",
                "Background work 3",
                "Background work 4",
                "Background work 5",
                "Background work 6",
                "Background work 7",
                "Background work 8",
            ],
            kept_in_text: vec![
                "Wait for background work",
                "Cancel background work",
                "Cancelled Background work 1.",
                "No running background work with id Background work 2.",
                "Background work 7",
                "Background work 8",
                "msg_fork_notice_Background work 9",
            ],
            check: Some(opencode_cancel_public_rows),
        },
        ProviderCase {
            name: "opencode subagent",
            messages: opencode_subagent_rows(),
            unchanged: false,
            forbidden: vec![SESSION_ID],
            kept_in_rows: vec!["Background work 1"],
            kept_in_text: vec![
                "sessionID: Background work 1",
                "The reviewer Background work 1 found nothing.",
            ],
            check: Some(opencode_subagent_public_rows),
        },
    ]
}

fn public_rows(body: &str) -> Vec<Value> {
    let body: Value = garcon_js::json::from_str(body).unwrap();
    body["snapshot"]["messages"].as_array().unwrap().clone()
}

#[tokio::test]
async fn stored_revision_two_shares_are_rebuilt_from_provider_rows_before_every_public_read() {
    for case in provider_cases() {
        let case = &case;
        let stale: String = case.forbidden.join(" stale ");
        serve(
            false,
            None,
            async |workspace| stored_revision_two(workspace, &case.messages, &stale).await,
            async move |f| {
                let replies = f.public_representations().await;
                for reply in &replies {
                    assert_eq!(reply.status, 200, "{}", case.name);
                    for forbidden in &case.forbidden {
                        assert!(
                            !reply.body.contains(forbidden),
                            "{}: {forbidden} reached a public response",
                            case.name
                        );
                    }
                }
                let rows = public_rows(&replies[0].body);
                assert_eq!(rows.len(), case.messages.len(), "{}", case.name);
                if case.unchanged {
                    assert_eq!(rows, case.messages, "{}", case.name);
                }
                for kept in &case.kept_in_rows {
                    assert!(
                        replies[0].body.contains(kept),
                        "{} rows lack {kept}",
                        case.name
                    );
                }
                for kept in &case.kept_in_text {
                    for reply in &replies[1..3] {
                        assert!(reply.body.contains(kept), "{} text lacks {kept}", case.name);
                    }
                }
                if let Some(check) = case.check {
                    check(&rows);
                }
            },
        )
        .await;
    }
}

#[tokio::test]
async fn a_marker_in_every_field_of_a_secret_answer_never_reaches_a_public_response() {
    let marker = "MARKER_5f1c0d9e";
    let mut messages = codex_older_rows();
    let content = messages[1]["content"].as_object_mut().unwrap();
    content["answers"]["token"] = json!({"answers":[marker, format!("user_note: {marker}")]});
    content["toolUseResult"]["answers"]["token"] = json!([marker]);
    content["toolUseResult"]["textAnswers"]["token"] = json!(marker);
    content["toolUseResult"]["unexpected"] = json!({"nested": marker});
    for field in ["raw", "content", "items", "rawOutput", "unexpected"] {
        content.insert(field.into(), json!(format!("{field} {marker}")));
    }
    messages.push(json!({"type":"permission-resolved","timestamp":AT,
        "permissionOccurrenceId":"untracked","allowed":true,
        "questionResponse":answered(json!([
            {"questionId":marker,"selectedOptionIds":[marker],"text":marker}]))}));
    let rows = &messages;
    let stale = format!("stale text {marker}");
    serve(
        false,
        None,
        async |workspace| stored_revision_two(workspace, rows, &stale).await,
        async move |f| {
            for reply in f.public_representations().await {
                assert_eq!(reply.status, 200);
                assert!(!reply.body.contains(marker), "{}", reply.body);
            }
        },
    )
    .await;
}
