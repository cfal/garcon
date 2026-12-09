use std::{
    io,
    os::unix::process::ExitStatusExt,
    path::{Path, PathBuf},
    process::Stdio,
    rc::Rc,
    time::{Duration, SystemTime},
};

use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper::Request;
use hyper_util::rt::TokioIo;
use serde_json::{Value, json};
use tokio::{
    fs,
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::{TcpStream, UnixListener},
    process::{Child, Command},
    time::timeout,
};

use crate::managed_local::{CONTROLLER, EXECUTOR};

#[path = "controller_crash/browser.rs"]
mod browser;
#[path = "controller_crash/model.rs"]
mod model;
#[path = "controller_crash/publication.rs"]
mod publication;
#[path = "controller_crash/remote.rs"]
mod remote;

const CHAT: &str = "1000000000000001";
const PARENT: &str = "1000000000000002";
const LIMIT: Duration = Duration::from_secs(120);
const ROWS: &str = "/api/v1/chats/rows";
const RUN: &str = "/api/v1/chats/run";
const QUEUE_ENTRIES: &str = "/api/v1/chats/queue/entries";

struct Workspace {
    _temp: tempfile::TempDir,
    root: PathBuf,
}

impl Workspace {
    async fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let workspace = Self {
            root: fs::canonicalize(temp.path()).await.unwrap(),
            _temp: temp,
        };
        for dir in ["home", "config", "workspace", "project"] {
            fs::create_dir(workspace.path(dir)).await.unwrap();
        }
        workspace
            .seed("workspace/workspace-version.json", json!({"version": 10}))
            .await;
        workspace
            .seed(
                "workspace/api-provider-assignments.json",
                json!({"version": 1, "revision": 0, "assignments": {}}),
            )
            .await;
        workspace
            .seed(
                "workspace/project-settings.json",
                json!({"features": {"transcriptSearch": {"enabled": false}}}),
            )
            .await;
        let chat = |epoch| {
            json!({
                "agentId": "direct-openai-compatible", "agentOwnershipEpoch": epoch,
                "agentSettingsById": {}, "projectPath": workspace.path("project"),
                "carryOverSegments": [], "nativeSeedReceipt": null,
                "carryOverMigrationQuarantine": null, "parentChatId": null, "lineage": null,
            })
        };
        workspace
            .seed(
                "workspace/chats.json",
                json!({"version": 6, "sessions": {
                    CHAT: chat("test-chat"), PARENT: chat("test-parent"),
                }}),
            )
            .await;
        workspace
    }

    fn path(&self, relative: &str) -> PathBuf {
        self.root.join(relative)
    }

    fn ledger_store(&self) -> Rc<garcon_ledger::store::TranscriptLedgerStore> {
        Rc::new(
            garcon_ledger::store::TranscriptLedgerStore::new_managed(
                self.path("workspace/transcript-ledgers").to_str().unwrap(),
                Default::default(),
            )
            .unwrap(),
        )
    }

    /// Reads the chat's current rows through a short-lived side store.
    async fn ledger_rows(&self, chat: &str) -> Vec<garcon_ledger::contracts::LedgerRow> {
        let store = self.ledger_store();
        tokio::task::LocalSet::new()
            .run_until(async {
                let rows = store
                    .with_pin_for_test(chat, |pinned| pinned.current_rows(chat))
                    .await
                    .unwrap();
                store.close_for_test().await.unwrap();
                rows
            })
            .await
    }

    async fn seed(&self, relative: &str, value: Value) {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(self.path(relative))
            .await
            .unwrap();
        file.write_all(&serde_json::to_vec(&value).unwrap())
            .await
            .unwrap();
        file.flush().await.unwrap();
    }

    async fn start(&self, gate: Option<&CrashGate>) -> Controller {
        self.start_on(0, gate).await
    }

    async fn restart(&self, port: u16) -> Controller {
        for directory in ["config", "workspace"] {
            self.age_lease(directory);
        }
        self.start_on(port, None).await
    }

    fn age_lease(&self, directory: &str) {
        // Match the original fixture: restart exercises normal stale-lock recovery.
        let lock = self
            .path(directory)
            .join(garcon_base::workspace_lease::WORKSPACE_LOCK_NAME);
        std::fs::File::open(lock)
            .unwrap()
            .set_modified(SystemTime::now() - Duration::from_secs(60))
            .unwrap();
    }

    async fn start_on(&self, port: u16, gate: Option<&CrashGate>) -> Controller {
        let mut command = Command::new(CONTROLLER);
        command
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap())
            .env("HOME", self.path("home"))
            .env("GARCON_EXECUTOR_BINARY", EXECUTOR)
            .env(
                "GARCON_WEB_BUILD_DIR",
                concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/web-build"),
            )
            .arg("--port")
            .arg(port.to_string())
            .args(["--bind-address", "127.0.0.1", "--disable-auth"])
            .arg("--config-dir")
            .arg(self.path("config"))
            .arg("--workspace-dir")
            .arg(self.path("workspace"))
            .arg("--project-base-dir")
            .arg(self.path("project"))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .kill_on_drop(true);
        if let Some(gate) = gate {
            command
                .env("GARCON_RS_TEST_GATE_PHASE", gate.phase)
                .env("GARCON_RS_TEST_GATE_TARGET", &gate.target)
                .env("GARCON_RS_TEST_GATE_SOCKET", &gate.socket);
        }
        let mut child = command.spawn().unwrap();
        let mut stdout = BufReader::new(child.stdout.take().unwrap());
        let mut output = String::new();
        let port = loop {
            let start = output.len();
            assert_ne!(
                stdout.read_line(&mut output).await.unwrap(),
                0,
                "controller exited: {output}"
            );
            if let Some((_, address)) = output[start..].split_once("Started at ") {
                break url::Url::parse(address.trim()).unwrap().port().unwrap();
            }
        };
        tokio::spawn(async move { tokio::io::copy(&mut stdout, &mut tokio::io::sink()).await });
        Controller { child, port }
    }
}

struct Controller {
    child: Child,
    port: u16,
}

impl Controller {
    async fn kill(&mut self) {
        self.child.start_kill().unwrap();
        assert_eq!(
            self.child.wait().await.unwrap().signal(),
            Some(libc::SIGKILL)
        );
    }

    async fn json(&self, method: &str, path: &str, body: Option<Value>) -> Value {
        self.response(200, method, path, body).await
    }

    async fn response(
        &self,
        expected: u16,
        method: &str,
        path: &str,
        body: Option<Value>,
    ) -> Value {
        let (status, value) = request(self.port, method, path, body).await.unwrap();
        assert_eq!(status, expected, "{method} {path}: {value}");
        value
    }

    async fn get(&self, path: &str) -> Value {
        self.json("GET", path, None).await
    }

    async fn chat(&self) -> Value {
        self.get("/api/v1/chats").await["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|chat| chat["id"] == CHAT)
            .unwrap()
            .clone()
    }
}

async fn request(
    port: u16,
    method: &str,
    path: &str,
    body: Option<Value>,
) -> io::Result<(u16, Value)> {
    let socket = TcpStream::connect(("127.0.0.1", port)).await?;
    let (mut client, connection) = hyper::client::conn::http1::handshake(TokioIo::new(socket))
        .await
        .map_err(io::Error::other)?;
    tokio::spawn(connection);
    let request = Request::builder()
        .method(method)
        .uri(path)
        .header("host", "localhost")
        .header("content-type", "application/json")
        .header("connection", "close")
        .body(Full::new(body.map_or_else(Bytes::new, |value| {
            serde_json::to_vec(&value).unwrap().into()
        })))
        .unwrap();
    let response = client
        .send_request(request)
        .await
        .map_err(io::Error::other)?;
    let status = response.status().as_u16();
    let bytes = response
        .into_body()
        .collect()
        .await
        .map_err(io::Error::other)?
        .to_bytes();
    Ok((
        status,
        garcon_js::json::from_slice(&bytes)
            .unwrap_or_else(|_| json!(String::from_utf8_lossy(&bytes))),
    ))
}

struct CrashGate {
    target: PathBuf,
    socket: PathBuf,
    phase: &'static str,
}

impl CrashGate {
    fn new(workspace: &Workspace, target: &str, phase: &'static str) -> Self {
        Self {
            target: workspace.path(target),
            socket: workspace.path("crash.sock"),
            phase,
        }
    }

    async fn kill_during(
        &self,
        controller: &mut Controller,
        method: &str,
        path: &str,
        body: Value,
    ) {
        let listener = UnixListener::bind(&self.socket).unwrap();
        let mut pending = std::pin::pin!(request(controller.port, method, path, Some(body)));
        let (held, _) = tokio::select! {
            result = &mut pending => panic!("{method} {path} finished before {}: {result:?}", self.phase),
            held = listener.accept() => held.unwrap(),
        };
        controller.kill().await;
        drop(held);
        assert!(
            pending.await.is_err(),
            "the killed controller acknowledged the request"
        );
    }

    async fn kill_during_scheduled_run(&self, controller: &mut Controller, body: Value) {
        let listener = UnixListener::bind(&self.socket).unwrap();
        let mut pending = std::pin::pin!(request(controller.port, "POST", RUN, Some(body)));
        let (held, acknowledged) = tokio::select! {
            result = &mut pending => {
                assert_accepted(result.unwrap());
                (listener.accept().await.unwrap().0, true)
            }
            held = listener.accept() => (held.unwrap().0, false),
        };
        controller.kill().await;
        drop(held);
        if !acknowledged && let Ok(response) = pending.await {
            assert_accepted(response);
        }
    }
}

fn assert_accepted((status, value): (u16, Value)) {
    assert_eq!(status, 202, "{value}");
    assert_eq!(value["status"], "accepted");
}

async fn read_json(path: &Path) -> Value {
    garcon_js::json::from_slice(&fs::read(path).await.unwrap()).unwrap()
}

#[tokio::test]
async fn controller_crash_during_chat_registry_replace_recovers_one_whole_version() {
    timeout(LIMIT, async {
        for (phase, renamed) in [("before-rename", false), ("after-rename", true)] {
            let workspace = Workspace::new().await;
            let gate = CrashGate::new(&workspace, "workspace/chats.json", phase);
            let mut original = workspace.start(Some(&gate)).await;
            assert_eq!(original.chat().await["parentChatId"], Value::Null);
            let before = read_json(&gate.target).await;
            let change = json!({"chatId": CHAT, "parentChatId": PARENT});
            gate.kill_during(&mut original, "PUT", "/api/v1/chats/parent", change.clone())
                .await;

            let expected = if renamed {
                let mut canonical = serde_json::to_value(
                    garcon_chats::registry_entry_codec::parse_registry(&before).unwrap(),
                )
                .unwrap();
                canonical["sessions"][CHAT]["parentChatId"] = json!(PARENT);
                canonical
            } else {
                before
            };
            assert_eq!(read_json(&gate.target).await, expected);
            let mut restarted = workspace.restart(0).await;
            assert_eq!(
                restarted.chat().await["parentChatId"],
                expected["sessions"][CHAT]["parentChatId"]
            );
            let retry = restarted
                .json("PUT", "/api/v1/chats/parent", Some(change))
                .await;
            assert_eq!(retry["changed"], !renamed);
            assert_eq!(restarted.chat().await["parentChatId"], PARENT);
            restarted.kill().await;
        }
    })
    .await
    .expect("crashing during chat registry replacement");
}

#[tokio::test]
async fn controller_crash_after_settings_rename_restores_the_archive_decision() {
    timeout(LIMIT, async {
        let workspace = Workspace::new().await;
        let gate = CrashGate::new(
            &workspace,
            "workspace/project-settings.json",
            "after-rename",
        );
        let mut original = workspace.start(Some(&gate)).await;
        assert_eq!(original.chat().await["isArchived"], false);
        let change = json!({"chatId": CHAT, "isArchived": true});
        gate.kill_during(
            &mut original,
            "PUT",
            "/api/v1/chats/archive",
            change.clone(),
        )
        .await;
        let disk = read_json(&gate.target).await;
        assert_eq!(disk["archivedChatIds"], json!([CHAT]));
        assert_eq!(disk["features"]["transcriptSearch"]["enabled"], false);

        let mut restarted = workspace.restart(0).await;
        assert_eq!(restarted.chat().await["isArchived"], true);
        let retry = restarted
            .json("PUT", "/api/v1/chats/archive", Some(change))
            .await;
        assert_eq!(retry["changed"], false);
        restarted.kill().await;
    })
    .await
    .expect("crashing after settings rename");
}

// Original committed-input retry: persistence-lifecycle.test.ts, TLV5-L04.04-SERVER-RESTART-01.
#[tokio::test]
async fn controller_crash_at_ledger_commit_preserves_only_committed_rows() {
    timeout(LIMIT, async {
        for (phase, committed) in [("before-commit", false), ("after-commit", true)] {
            let workspace = Workspace::new().await;
            let file = format!("workspace/transcript-ledgers/{CHAT}/ledger.sqlite");
            let gate = CrashGate::new(&workspace, &file, phase);
            let mut original = workspace.start(Some(&gate)).await;
            let target = original.get(&format!("{ROWS}?chatId={CHAT}")).await;
            let row = |id, content| json!({
                "chatId": CHAT, "transcriptViewId": target["transcriptViewId"],
                "clientRequestId": id, "clientMessageId": id,
                "presentation": {"style": "info"}, "format": "markdown", "disclosure": "collapsed",
                "content": content,
            });
            let durable = row("durable", "Synthetic durable row");
            let interrupted = row("interrupted", "Synthetic interrupted row");
            assert_eq!(original.json("POST", ROWS, Some(durable.clone())).await["status"], "appended");
            gate.kill_during(&mut original, "POST", ROWS, interrupted.clone()).await;

            let mut restarted = workspace.restart(0).await;
            let duplicate = restarted.json("POST", ROWS, Some(durable)).await;
            assert_eq!(duplicate["status"], "duplicate");
            let retry = restarted.json("POST", ROWS, Some(interrupted.clone())).await;
            assert_eq!(retry["status"], if committed { "duplicate" } else { "appended" });
            assert_eq!(retry["ordinal"].as_u64(), duplicate["ordinal"].as_u64().map(|ordinal| ordinal + 1));
            let duplicate = restarted.json("POST", ROWS, Some(interrupted)).await;
            assert_eq!(duplicate["status"], "duplicate");
            assert_eq!(duplicate["ordinal"], retry["ordinal"]);
            restarted.kill().await;
        }
    }).await.expect("crashing inside ledger append");
}

// Original restart policy: persistence-lifecycle.test.ts, TLV5-L03.04-SERVER-RESTART-01.
#[tokio::test]
async fn controller_crash_discards_queued_input_and_command_receipts_but_not_committed_input() {
    timeout(LIMIT, async {
        let workspace = Workspace::new().await;
        let mut model = model::Model::start().await;
        model.configure(&workspace, CHAT, "local").await;
        let mut original = workspace.start(None).await;
        let target = original.get(&format!("{ROWS}?chatId={CHAT}")).await;
        let run = run_input(&target["transcriptViewId"], "active", "Synthetic active input");
        let (accepted, held) = tokio::join!(original.response(202, "POST", RUN, Some(run.clone())), model.next());
        assert!(held.request.to_string().contains("Synthetic active input"));
        let receipt = format!("/api/v1/chats/turn-receipt?chatId={CHAT}&turnId={}", accepted["turnId"].as_str().unwrap());
        assert_eq!(original.get(&receipt).await["state"], "pending");
        assert_eq!(original.chat().await["isProcessing"], true);
        let queued = json!({"chatId":CHAT, "transcriptViewId":target["transcriptViewId"],
            "clientRequestId":"queued", "clientMessageId":"queued", "content":"Synthetic queued input"});
        let accepted_queue = original.response(202, "POST", QUEUE_ENTRIES, Some(queued.clone())).await;
        assert_eq!(accepted_queue["control"]["queue"]["entries"][0]["content"], "Synthetic queued input");
        original.kill().await;
        drop(held);

        let mut restarted = workspace.restart(0).await;
        assert_eq!(restarted.response(404, "GET", &receipt, None).await["errorCode"], "TURN_RECEIPT_NOT_FOUND");
        assert_empty_control(&restarted, &accepted_queue["control"]["serverInstanceId"]).await;
        let history_path = format!("/api/v1/chats/messages?chatId={CHAT}");
        let before_retry = restarted.get(&history_path).await;
        let messages = before_retry["messages"].as_array().unwrap();
        let user_inputs: Vec<_> = messages.iter().map(|row| &row["message"])
            .filter(|message| message["type"] == "user-message")
            .map(|message| message["content"].as_str().unwrap()).collect();
        assert_eq!(user_inputs, ["Synthetic active input"]);
        let retry = restarted.response(202, "POST", RUN, Some(run)).await;
        assert_eq!(retry["status"], "duplicate");
        assert_eq!(restarted.get(&history_path).await, before_retry);
        model.assert_idle();
        restarted.kill().await;
    }).await.expect("crashing with a pending turn and queue entry");
}

fn run_input(view: &Value, id: &str, text: &str) -> Value {
    json!({"chatId": CHAT, "transcriptViewId": view, "clientRequestId": id,
        "clientMessageId": id, "command": text})
}

// Original atomic boundary contract: preambles-scripted-boundaries.test.ts and ledger L3.
#[tokio::test]
async fn controller_crash_does_not_split_the_preamble_and_input_append_batch() {
    for (phase, committed) in [("before-commit", false), ("after-commit", true)] {
        timeout(LIMIT, async {
            let workspace = Workspace::new().await;
            let mut model = model::Model::start().await;
            model.configure(&workspace, CHAT, "local").await;
            let preamble = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
            workspace.seed("workspace/preambles.json", json!({"version":2,"revision":1,
                "retiredPreambleIds":[], "preambles":[{"id":preamble,"enabled":true,
                    "title":"Synthetic preamble","content":"Synthetic applied prefix",
                    "scope":{"type":"global"},"agentIds":[],"tagFilter":{"mode":"any","tags":[]},
                    "createdAt":"2026-01-01T00:00:00.000Z","updatedAt":"2026-01-01T00:00:00.000Z"}]})).await;
            let mut registry = read_json(&workspace.path("workspace/chats.json")).await;
            registry["sessions"][CHAT]["preambleSelection"] = json!({"revision":1,"orderedPreambleIds":[preamble]});
            registry["sessions"][CHAT]["pendingPreambleBoundary"] = json!({"kind":"new-chat","ownershipEpoch":"test-chat"});
            workspace.seed("workspace/chats.json", registry).await;
            let gate = CrashGate::new(&workspace, &format!("workspace/transcript-ledgers/{CHAT}/ledger.sqlite"), phase);
            let mut original = workspace.start(Some(&gate)).await;
            let target = original.get(&format!("{ROWS}?chatId={CHAT}")).await;
            let input = run_input(&target["transcriptViewId"], "batch", "Synthetic batch input");
            let path = format!("/api/v1/chats/messages?chatId={CHAT}");
            let baseline = original.get(&path).await;
            gate.kill_during_scheduled_run(&mut original, input.clone()).await;
            model.assert_idle();

            let mut restarted = workspace.restart(0).await;
            let recovered = restarted.get(&path).await;
            let baseline = baseline["messages"].as_array().unwrap();
            let rows = recovered["messages"].as_array().unwrap();
            assert_eq!(&rows[..baseline.len()], baseline);
            let added = &rows[baseline.len()..];
            if committed {
                assert_eq!(added.len(), 2, "{added:?}");
                assert!(added[0].to_string().contains("Preambles applied"), "{}", added[0]);
                assert_eq!(added[1]["message"]["type"], "user-message");
                assert_eq!(added[1]["message"]["content"], "Synthetic batch input");
                assert_eq!(added[1]["ordinal"].as_u64().unwrap(), added[0]["ordinal"].as_u64().unwrap() + 1);
                let retry = restarted.response(202, "POST", RUN, Some(input)).await;
                assert_eq!(retry["status"], "duplicate");
                assert_eq!(restarted.get(&path).await["messages"], recovered["messages"]);
                model.assert_idle();
            } else {
                assert!(added.is_empty(), "{added:?}");
                let (retry, held) = tokio::join!(restarted.response(202, "POST", RUN, Some(input)), model.next());
                assert_eq!(retry["status"], "accepted");
                assert!(held.request.to_string().contains("Synthetic applied prefix"), "{}", held.request);
                held.finish("Synthetic batch result");
            }
            restarted.kill().await;
        }).await.unwrap_or_else(|_| panic!("crashing at {phase} during the two-row input batch"));
    }
}

async fn assert_empty_control(controller: &Controller, previous: &Value) {
    let response = controller
        .get(&format!("/api/v1/chats/queue?chatId={CHAT}"))
        .await;
    let control = &response["control"];
    assert_ne!(
        control["serverInstanceId"].as_str().unwrap(),
        previous.as_str().unwrap()
    );
    assert_eq!(control["version"], 0);
    assert_eq!(control["updatedAt"], Value::Null);
    assert_eq!(
        control["queue"],
        json!({"entries":[], "steeringEntryId":null,
        "recentlyDispatched":[], "pause":null, "reorderRevision":0})
    );
    assert_eq!(controller.chat().await["isProcessing"], false);
}

// Original prepared-delete recovery: executor-reference-deletion.test.ts.
#[tokio::test]
async fn controller_crash_recovers_a_prepared_ownership_deletion() {
    timeout(LIMIT, async {
        let workspace = Workspace::new().await;
        let gate = CrashGate::new(&workspace, "workspace/chats.json", "before-rename");
        let mut original = workspace.start(Some(&gate)).await;
        original.get(&format!("{ROWS}?chatId={CHAT}")).await;
        let ledger = workspace.path(&format!(
            "workspace/transcript-ledgers/{CHAT}/ledger.sqlite"
        ));
        assert!(ledger.is_file());
        gate.kill_during(
            &mut original,
            "DELETE",
            "/api/v1/chats",
            json!({"chatId":CHAT}),
        )
        .await;
        let journal = workspace.path("workspace/agent-ownership-journal.json");
        let prepared = read_json(&journal).await;
        let intents = prepared["ownershipIntents"].as_array().unwrap();
        assert_eq!(intents.len(), 1);
        assert_eq!(intents[0]["kind"], "delete");
        assert_eq!(intents[0]["phase"], "prepared");
        assert_eq!(intents[0]["chatId"], CHAT);
        assert!(!read_json(&gate.target).await["sessions"][CHAT].is_null());
        assert!(ledger.is_file());

        let mut restarted = workspace.restart(0).await;
        assert_eq!(
            restarted
                .response(404, "GET", &format!("{ROWS}?chatId={CHAT}"), None)
                .await["errorCode"],
            "SESSION_NOT_FOUND"
        );
        assert!(read_json(&gate.target).await["sessions"][CHAT].is_null());
        assert!(!ledger.exists());
        assert!(!read_json(&gate.target).await["sessions"][PARENT].is_null());
        let recovered = read_json(&journal).await;
        assert!(
            recovered["ownershipIntents"]
                .as_array()
                .unwrap()
                .iter()
                .all(|intent| intent["phase"] != "prepared")
        );
        restarted.kill().await;
    })
    .await
    .expect("recovering a prepared ownership deletion");
}
