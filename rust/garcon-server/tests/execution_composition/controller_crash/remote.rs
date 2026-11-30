use garcon_base::executor_connection_url::{create_executor_secret, parse_connection_url};
use garcon_contract::cli_presentation::{CliBodyDisclosure, CliRowFormat};
use garcon_ledger::{
    contracts::{
        LedgerCliRowNoticeDetail, LedgerNoticeDetail, LedgerRowData, LedgerRowDraft, RunOrigin,
        RunOutcome,
    },
    store::InitializeViewInput,
};
use tokio::process::ChildStdout;
use url::Url;

use super::*;

const REMOTE: &str = "33333333-3333-4333-8333-333333333333";
const DETACHED_ANSWER: &str = "Synthetic output persisted by the detached worker";

struct Worker {
    child: Child,
    stdout: BufReader<ChildStdout>,
}

impl Worker {
    fn command(workspace: &Workspace) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_garcon-server"));
        command
            .arg("executor")
            .env_clear()
            .env("GARCON_RS_CONTROLLER", "native")
            .env("PATH", std::env::var_os("PATH").unwrap())
            .env("HOME", workspace.path("home"))
            .arg("--config-dir")
            .arg(workspace.path("worker-config"))
            .arg("--project-base-dir")
            .arg(workspace.path("project"))
            .arg("--no-tls")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .kill_on_drop(true);
        command
    }

    fn spawn(mut command: Command) -> Self {
        let mut child = command.spawn().unwrap();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        Self { child, stdout }
    }

    async fn frame(&mut self, kind: &str) -> Value {
        let mut line = String::new();
        loop {
            assert_ne!(
                self.stdout.read_line(&mut line).await.unwrap(),
                0,
                "worker exited waiting for {kind}"
            );
            if let Ok(frame) = garcon_js::json::from_str::<Value>(&line)
                && frame["type"] == kind
            {
                return frame;
            }
            line.clear();
        }
    }

    fn start_listener(workspace: &Workspace, port: u16) -> Self {
        let mut command = Self::command(workspace);
        command.args(["--listen", &port.to_string(), "--bind-address", "0.0.0.0"]);
        Self::spawn(command)
    }

    async fn listen(workspace: &Workspace) -> (Self, Url, String) {
        let mut worker = Self::start_listener(workspace, 0);
        let frame = worker.frame("executor-listening").await;
        let mut address = Url::parse(frame["url"].as_str().unwrap()).unwrap();
        address.set_host(Some("127.0.0.1")).unwrap();
        let reveal = Command::new(env!("CARGO_BIN_EXE_garcon-server"))
            .env("GARCON_RS_CONTROLLER", "native")
            .args([
                "executor",
                "connection-url",
                "--no-tls",
                "--advertise-url",
                address.as_str(),
            ])
            .arg("--config-dir")
            .arg(workspace.path("worker-config"))
            .output()
            .await
            .unwrap();
        assert!(
            reveal.status.success(),
            "{}",
            String::from_utf8_lossy(&reveal.stderr)
        );
        let connection =
            parse_connection_url(std::str::from_utf8(&reveal.stdout).unwrap().trim()).unwrap();
        (
            worker,
            Url::parse(&connection.socket_url).unwrap(),
            connection.secret,
        )
    }

    fn dial(workspace: &Workspace, port: u16, secret: &str) -> Self {
        let mut command = Self::command(workspace);
        command.env(
            "GARCON_CONTROLLER_URL",
            format!("ws://127.0.0.1:{port}/executor/{REMOTE}#secret={secret}"),
        );
        Self::spawn(command)
    }

    async fn stop(&mut self) {
        let pid = self.child.id().unwrap().to_string();
        let status = Command::new("kill")
            .args(["-TERM", &pid])
            .status()
            .await
            .unwrap();
        assert!(status.success());
        assert!(self.child.wait().await.unwrap().success());
    }

    async fn kill(&mut self) {
        self.child.start_kill().unwrap();
        assert_eq!(
            self.child.wait().await.unwrap().signal(),
            Some(libc::SIGKILL)
        );
    }
}

enum WorkerRestart {
    Listen(u16),
    Dial(String),
}

impl WorkerRestart {
    fn spawn(&self, workspace: &Workspace, controller: &Controller) -> Worker {
        match self {
            Self::Listen(port) => Worker::start_listener(workspace, *port),
            Self::Dial(secret) => Worker::dial(workspace, controller.port, secret),
        }
    }
}

async fn start_remote(
    workspace: &Workspace,
    controller_dials: bool,
) -> (Controller, Worker, WorkerRestart) {
    let (worker, connection, secret, restart) = if controller_dials {
        let (worker, target, secret) = Worker::listen(workspace).await;
        let port = target.port().unwrap();
        (
            Some(worker),
            json!({"kind":"controller-connects", "targetUrl":target.as_str()}),
            secret,
            WorkerRestart::Listen(port),
        )
    } else {
        let secret = create_executor_secret().unwrap();
        (
            None,
            json!({"kind":"executor-connects", "advertisedUrl":null}),
            secret.clone(),
            WorkerRestart::Dial(secret),
        )
    };
    workspace
        .seed(
            "workspace/executors.json",
            json!({"version":1,"executors":[{
                "id":REMOTE, "label":"Crash fixture", "enabled":true, "noTls":true,
                "secret":secret, "connection":connection,
            }]}),
        )
        .await;
    let controller = workspace.start(None).await;
    let worker = worker.unwrap_or_else(|| restart.spawn(workspace, &controller));
    (controller, worker, restart)
}

async fn await_remote_ready(controller: &Controller) {
    await_remote_status(controller, |entry| entry["availability"] == "ready").await;
}

async fn await_remote_status(controller: &Controller, matches: impl Fn(&Value) -> bool) {
    loop {
        let body = controller.get("/api/v1/executors").await;
        if body["executors"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["id"] == REMOTE && matches(entry))
        {
            return;
        }
        tokio::task::yield_now().await;
    }
}

async fn await_native_source(controller: &Controller) -> PathBuf {
    let path = format!("/api/v1/chats/details?chatId={CHAT}");
    loop {
        let details = controller.get(&path).await;
        if details["agentSessionId"].is_string() {
            let source = &details["transcriptSource"];
            assert_eq!(source["kind"], "filesystem-path", "{details}");
            return source["value"].as_str().unwrap().into();
        }
        tokio::task::yield_now().await;
    }
}

async fn settled_receipt(controller: &Controller, accepted: &Value) -> Value {
    let path = format!(
        "/api/v1/chats/turn-receipt?chatId={CHAT}&turnId={}",
        accepted["turnId"].as_str().unwrap(),
    );
    loop {
        let outcome = controller.get(&path).await;
        if outcome["state"] != "pending" {
            return outcome;
        }
        tokio::task::yield_now().await;
    }
}

fn assert_native_turn_still_running(reply: &Value) {
    assert_eq!(reply["type"], "client-request-error", "{reply}");
    assert_eq!(reply["code"], "HISTORY_LOAD_FAILED", "{reply}");
    assert!(
        reply["message"]
            .as_str()
            .unwrap()
            .contains("turn is still running"),
        "{reply}"
    );
}

async fn await_native_answer(path: &Path) {
    loop {
        let jsonl = fs::read_to_string(path).await.unwrap();
        if let Some((complete, _)) = jsonl.rsplit_once('\n')
            && complete.lines().any(|line| {
                let record: Value = garcon_js::json::from_str(line).unwrap();
                record["type"] == "assistant" && record["content"] == DETACHED_ANSWER
            })
        {
            return;
        }
        tokio::task::yield_now().await;
    }
}

async fn append_note(controller: &Controller, view: &Value, id: &str) -> u64 {
    let row = controller
        .json(
            "POST",
            ROWS,
            Some(json!({
                "chatId": CHAT, "transcriptViewId": view,
                "clientRequestId": id, "clientMessageId": id,
                "presentation": {"style": "info"}, "format": "plain", "disclosure": "expanded",
                "content": id,
            })),
        )
        .await;
    assert_eq!(row["status"], "appended");
    assert_eq!(&row["transcriptViewId"], view);
    row["ordinal"].as_u64().unwrap()
}

fn assert_same_earlier_page(expected: &Value, actual: &Value) {
    // Appends move the head watermark, not the older page or its addresses.
    for field in [
        "transcriptViewId",
        "messages",
        "pageOldestOrdinal",
        "pageNewestOrdinal",
        "nextBeforeOrdinal",
        "hasMore",
    ] {
        assert_eq!(actual[field], expected[field], "{field}");
    }
}

fn seed_replay_prefix(workspace: &Workspace) {
    let store = workspace.ledger_store();
    let rows: Vec<_> = (1..=205)
        .map(|ordinal| LedgerRowDraft {
            at: "2026-01-01T00:00:00.000Z".into(),
            provider_meta: None,
            data: LedgerRowData::Notice {
                message: format!("Synthetic replay row {ordinal}"),
                detail: LedgerNoticeDetail::CliRow(LedgerCliRowNoticeDetail {
                    client_message_id: format!("seed-{ordinal}"),
                    presentation: json!({"style":"info"}).into(),
                    format: CliRowFormat::Plain,
                    disclosure: CliBodyDisclosure::Expanded,
                    title: None,
                }),
            },
        })
        .collect();
    store
        .initialize_current_view(
            CHAT,
            InitializeViewInput {
                view_id: None,
                content_start_ordinal: 1,
                rows: &rows,
            },
        )
        .unwrap();
}

// Extends the worker-crash case from executor-restart.test.ts with a live replay continuation.
#[tokio::test]
async fn tlv5_replay_02_continues_the_captured_view_across_a_release_worker_restart() {
    for controller_dials in [true, false] {
        timeout(LIMIT, async {
            let workspace = Workspace::new().await;
            let mut model = model::Model::start().await;
            model.configure(&workspace, CHAT, REMOTE).await;
            seed_replay_prefix(&workspace);
            let (mut controller, mut worker, restart) =
                start_remote(&workspace, controller_dials).await;
            let original_worker = worker.frame("executor-connected").await;
            await_remote_ready(&controller).await;
            let view =
                controller.get(&format!("{ROWS}?chatId={CHAT}")).await["transcriptViewId"].clone();
            let (accepted, held) = tokio::join!(
                controller.response(
                    202,
                    "POST",
                    RUN,
                    Some(run_input(
                        &view,
                        "old-worker",
                        "Synthetic old worker prompt"
                    ))
                ),
                model.next()
            );
            assert!(
                held.request
                    .to_string()
                    .contains("Synthetic old worker prompt")
            );

            let path = format!("/api/v1/chats/messages?chatId={CHAT}");
            let page = controller.get(&format!("{path}&limit=200")).await;
            let before = page["nextBeforeOrdinal"].as_u64().unwrap();
            let cursor = format!(
                "{path}&limit=1&transcriptViewId={}&beforeOrdinal={before}",
                view.as_str().unwrap()
            );
            let older_page = controller.get(&cursor).await;
            assert_eq!(older_page["messages"].as_array().unwrap().len(), 1);

            let mut browser = browser::Browser::connect(&controller).await;
            let first = browser
                .replay("first", view.as_str().unwrap(), 0, None)
                .await;
            let through = first["throughOrdinal"].as_u64().unwrap();
            let after = first["nextAfterOrdinal"].as_u64().unwrap();
            assert_eq!(first["hasMore"], true);
            assert_eq!(through, page["lastOrdinal"].as_u64().unwrap());
            assert_eq!(after, garcon_contract::chat_view::CHAT_MESSAGES_MAX_LIMIT);
            let tail: Vec<_> = page["messages"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|row| row["ordinal"].as_u64().unwrap() > after)
                .cloned()
                .collect();
            assert!(!tail.is_empty());

            worker.kill().await;
            drop(held);
            workspace.age_lease("worker-config/executor");
            let mut replacement = restart.spawn(&workspace, &controller);
            let new_worker = replacement.frame("executor-connected").await;
            assert_eq!(new_worker["executorId"], original_worker["executorId"]);
            assert_ne!(new_worker["runtimeId"], original_worker["runtimeId"]);
            await_remote_ready(&controller).await;
            let failed = settled_receipt(&controller, &accepted).await;
            assert_eq!(failed["state"], "failed", "{failed}");
            assert_eq!(failed["errorCode"], "INTERNAL_ERROR", "{failed}");
            assert_eq!(
                failed["error"],
                garcon_base::executor_disconnect::EXECUTOR_DISCONNECTED_MID_TURN
            );
            let rows = workspace.ledger_store().current_rows(CHAT).unwrap();
            let terminals: Vec<_> = rows
                .iter()
                .filter_map(|row| match &row.data {
                    LedgerRowData::RunEnded {
                        outcome,
                        origin,
                        error,
                    } => Some((*outcome, *origin, error.as_ref())),
                    _ => None,
                })
                .collect();
            let [(RunOutcome::Failed, RunOrigin::Core, Some(error))] = terminals.as_slice() else {
                panic!("expected one durable worker-loss terminal: {terminals:?}");
            };
            assert_eq!(error.code, "OUTCOME_UNKNOWN");
            let without_reply = controller.get(&path).await;
            assert!(
                !without_reply["messages"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|row| { row["message"]["type"] == "assistant-message" })
            );
            model.assert_idle();

            let (accepted, held) = tokio::join!(
                controller.response(
                    202,
                    "POST",
                    RUN,
                    Some(run_input(
                        &view,
                        "new-worker",
                        "Synthetic replacement worker prompt"
                    ))
                ),
                model.next()
            );
            assert!(
                held.request
                    .to_string()
                    .contains("Synthetic replacement worker prompt")
            );
            held.finish("Synthetic replacement worker result");
            let completed = settled_receipt(&controller, &accepted).await;
            assert_eq!(completed["state"], "completed", "{completed}");
            let newest = controller.get(&path).await;
            assert!(newest["lastOrdinal"].as_u64().unwrap() > through);
            assert!(newest["messages"].as_array().unwrap().iter().any(|row| {
                row["message"]["content"] == "Synthetic replacement worker result"
                    && row["ordinal"].as_u64().unwrap() > through
            }));
            assert_same_earlier_page(&older_page, &controller.get(&cursor).await);
            let continued = browser
                .replay("continued", view.as_str().unwrap(), after, Some(through))
                .await;
            assert_eq!(continued["throughOrdinal"], through);
            assert_eq!(continued["nextAfterOrdinal"], through);
            assert_eq!(continued["hasMore"], false);
            assert_eq!(continued["messages"].as_array().unwrap(), &tail);
            model.assert_idle();
            controller.kill().await;
            replacement.stop().await;
        })
        .await
        .unwrap_or_else(|_| {
            panic!("replaying across worker SIGKILL (controller dials: {controller_dials})")
        });
    }
}

// Original: executor-restart.test.ts, controller restart keeps native work alive ... (both dial directions).
#[tokio::test]
async fn controller_crash_leaves_remote_turn_alive_but_fences_its_old_controller_in_both_directions()
 {
    for controller_dials in [true, false] {
        timeout(LIMIT, async {
            let workspace = Workspace::new().await;
            seed_replay_prefix(&workspace);
            let mut model = model::Model::start().await;
            model.configure(&workspace, CHAT, REMOTE).await;
            let (mut original, mut worker, _) = start_remote(&workspace, controller_dials).await;
            let first = worker.frame("executor-connected").await;
            assert_eq!(first["executorId"], REMOTE);
            await_remote_ready(&original).await;

            let target = original.get(&format!("{ROWS}?chatId={CHAT}")).await;
            let view = &target["transcriptViewId"];
            let history_path = format!("/api/v1/chats/messages?chatId={CHAT}");
            let newest_path = format!("{history_path}&limit=1");
            let first_ordinal = append_note(&original, view, "before-cursor").await;
            let second_ordinal = append_note(&original, view, "cursor-head").await;
            let newest = original.get(&newest_path).await;
            assert_eq!(newest["messages"][0]["ordinal"], second_ordinal);
            assert_eq!(newest["nextBeforeOrdinal"], second_ordinal);
            assert_eq!(newest["hasMore"], true);
            let earlier_path = format!(
                "{newest_path}&transcriptViewId={}&beforeOrdinal={}",
                view.as_str().unwrap(),
                newest["nextBeforeOrdinal"].as_u64().unwrap(),
            );
            let earlier = original.get(&earlier_path).await;
            assert_eq!(earlier["messages"].as_array().unwrap().len(), 1);
            assert_eq!(earlier["messages"][0]["ordinal"], first_ordinal);
            assert_eq!(earlier["hasMore"], true);

            let active = run_input(view, "remote-active", "Synthetic remote input");
            let (accepted, held) = tokio::join!(
                original.response(202, "POST", RUN, Some(active)),
                model.next()
            );
            assert!(held.request.to_string().contains("Synthetic remote input"));
            let receipt = format!(
                "/api/v1/chats/turn-receipt?chatId={CHAT}&turnId={}",
                accepted["turnId"].as_str().unwrap()
            );
            assert_eq!(original.get(&receipt).await["state"], "pending");
            let queue = original
                .response(
                    202,
                    "POST",
                    QUEUE_ENTRIES,
                    Some(json!({
                        "chatId":CHAT, "transcriptViewId":view, "clientRequestId":"remote-queue",
                        "clientMessageId":"remote-queue", "content":"Synthetic lost remote queue",
                    })),
                )
                .await;
            assert_eq!(
                queue["control"]["queue"]["entries"]
                    .as_array()
                    .unwrap()
                    .len(),
                1
            );
            let native_session = await_native_source(&original).await;
            assert!(native_session.starts_with(workspace.path("worker-config")));
            let before = original.get(&history_path).await;
            assert!(before["lastOrdinal"].as_u64().unwrap() > second_ordinal);
            assert_same_earlier_page(&earlier, &original.get(&earlier_path).await);
            let before_rows = workspace.ledger_store().current_rows(CHAT).unwrap();
            assert_eq!(before_rows.last().unwrap().ordinal, before["lastOrdinal"]);
            assert!(
                !before_rows
                    .iter()
                    .any(|row| matches!(row.data, LedgerRowData::RunEnded { .. }))
            );
            let mut before_browser = browser::Browser::connect(&original).await;
            let view_id = view.as_str().unwrap();
            let first_replay = before_browser
                .replay("before-controller-crash", view_id, 0, None)
                .await;
            assert_eq!(first_replay["hasMore"], true);
            let through = first_replay["throughOrdinal"].as_u64().unwrap();
            let after = first_replay["nextAfterOrdinal"].as_u64().unwrap();
            assert_eq!(through, before["lastOrdinal"]);
            assert_eq!(after, garcon_contract::chat_view::CHAT_MESSAGES_MAX_LIMIT);
            let tail: Vec<_> = before["messages"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|row| row["ordinal"].as_u64().unwrap() > after)
                .cloned()
                .collect();
            assert!(!tail.is_empty());
            let port = original.port;
            original.kill().await;
            drop(before_browser);

            let mut restarted = workspace.restart(port).await;
            let replacement = worker.frame("executor-connected").await;
            assert_eq!(replacement["runtimeId"], first["runtimeId"]);
            assert_eq!(replacement["executorId"], REMOTE);
            await_remote_ready(&restarted).await;
            assert_empty_control(&restarted, &queue["control"]["serverInstanceId"]).await;
            assert_eq!(
                restarted.response(404, "GET", &receipt, None).await["errorCode"],
                "TURN_RECEIPT_NOT_FOUND"
            );
            let history = restarted.get(&history_path).await;
            assert_eq!(history["transcriptViewId"], before["transcriptViewId"]);
            assert_eq!(history["messages"], before["messages"]);
            assert_eq!(history["lastOrdinal"], before["lastOrdinal"]);
            assert_eq!(
                workspace.ledger_store().current_rows(CHAT).unwrap(),
                before_rows
            );
            assert_same_earlier_page(&earlier, &restarted.get(&earlier_path).await);

            await_remote_status(&restarted, |entry| entry["bulk"]["availability"] == "ready").await;
            let mut browser = browser::Browser::connect(&restarted).await;
            assert_native_turn_still_running(&browser.reload("reload-while-detached").await);
            let blocked = restarted
                .response(
                    202,
                    "POST",
                    RUN,
                    Some(run_input(view, "overlap", "Synthetic overlapping input")),
                )
                .await;
            let failed = settled_receipt(&restarted, &blocked).await;
            assert_eq!(failed["state"], "failed", "{failed}");
            assert!(
                failed["error"]
                    .as_str()
                    .unwrap()
                    .contains("earlier turn is still running"),
                "{failed}"
            );
            let appended = append_note(&restarted, view, "after-restart").await;
            let newest = restarted.get(&newest_path).await;
            assert_eq!(newest["messages"][0]["ordinal"], appended);
            assert!(appended > through);
            assert_same_earlier_page(&earlier, &restarted.get(&earlier_path).await);
            let continued = browser
                .replay(
                    "continue-after-controller-crash",
                    view_id,
                    after,
                    Some(through),
                )
                .await;
            assert_eq!(continued["throughOrdinal"], through);
            assert_eq!(continued["nextAfterOrdinal"], through);
            assert_eq!(continued["hasMore"], false);
            assert_eq!(continued["messages"].as_array().unwrap(), &tail);
            model.assert_idle();
            let before_release = restarted.get(&history_path).await;
            let before_release_rows = workspace.ledger_store().current_rows(CHAT).unwrap();
            held.finish(DETACHED_ANSWER);
            await_native_answer(&native_session).await;
            assert_eq!(restarted.get(&history_path).await, before_release);
            assert_eq!(
                workspace.ledger_store().current_rows(CHAT).unwrap(),
                before_release_rows
            );

            let reloaded = loop {
                let result = browser.reload("reload-detached-answer").await;
                if result["type"] == "chat-reloaded" {
                    break result;
                }
                // A complete native record can be visible before finalization clears busy.
                assert_native_turn_still_running(&result);
            };
            assert_ne!(&reloaded["transcriptViewId"], view);
            let reloaded_history = restarted.get(&history_path).await;
            assert_eq!(
                reloaded_history["transcriptViewId"],
                reloaded["transcriptViewId"]
            );
            assert_eq!(reloaded_history["messages"], reloaded["messages"]);
            assert_eq!(
                reloaded["messages"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter(|row| {
                        row["message"]["type"] == "assistant-message"
                            && row["message"]["content"] == DETACHED_ANSWER
                    })
                    .count(),
                1,
                "{reloaded}"
            );
            model.assert_idle();
            restarted.kill().await;
            worker.stop().await;
        })
        .await
        .unwrap_or_else(|_| {
            panic!("crashing controller with remote work (controller dials: {controller_dials})")
        });
    }
}
