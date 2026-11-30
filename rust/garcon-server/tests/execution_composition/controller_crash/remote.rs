use garcon_base::executor_connection_url::{create_executor_secret, parse_connection_url};
use tokio::process::ChildStdout;
use url::Url;

use super::*;

const REMOTE: &str = "33333333-3333-4333-8333-333333333333";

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

    async fn listen(workspace: &Workspace) -> (Self, String, String) {
        let mut command = Self::command(workspace);
        command.args(["--listen", "0", "--bind-address", "0.0.0.0"]);
        let mut worker = Self::spawn(command);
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
        (worker, connection.socket_url, connection.secret)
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
}

async fn await_remote_ready(controller: &Controller) {
    loop {
        let body = controller.get("/api/v1/executors").await;
        if body["executors"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["id"] == REMOTE && entry["availability"] == "ready")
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

// Original: executor-restart.test.ts, controller restart keeps native work alive ... (both dial directions).
#[tokio::test]
async fn controller_crash_leaves_remote_turn_alive_but_fences_its_old_controller_in_both_directions()
 {
    for controller_dials in [true, false] {
        timeout(LIMIT, async {
            let workspace = Workspace::new().await;
            let mut model = model::Model::start().await;
            model.configure(&workspace, CHAT, REMOTE).await;
            let (worker, connection, secret) = if controller_dials {
                let (worker, target, secret) = Worker::listen(&workspace).await;
                (
                    Some(worker),
                    json!({"kind":"controller-connects", "targetUrl":target}),
                    secret,
                )
            } else {
                (
                    None,
                    json!({"kind":"executor-connects", "advertisedUrl":null}),
                    create_executor_secret().unwrap(),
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
            let mut original = workspace.start(None).await;
            let mut worker =
                worker.unwrap_or_else(|| Worker::dial(&workspace, original.port, &secret));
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
            assert_eq!(earlier["hasMore"], false);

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
            let before = original.get(&history_path).await;
            assert!(before["lastOrdinal"].as_u64().unwrap() > second_ordinal);
            assert_same_earlier_page(&earlier, &original.get(&earlier_path).await);
            let port = original.port;
            original.kill().await;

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
            assert_same_earlier_page(&earlier, &restarted.get(&earlier_path).await);

            let blocked = restarted
                .response(
                    202,
                    "POST",
                    RUN,
                    Some(run_input(view, "overlap", "Synthetic overlapping input")),
                )
                .await;
            let receipt = format!(
                "/api/v1/chats/turn-receipt?chatId={CHAT}&turnId={}",
                blocked["turnId"].as_str().unwrap()
            );
            let failed = loop {
                let outcome = restarted.get(&receipt).await;
                if outcome["state"] != "pending" {
                    break outcome;
                }
                tokio::task::yield_now().await;
            };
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
            assert!(appended > history["lastOrdinal"].as_u64().unwrap());
            assert_same_earlier_page(&earlier, &restarted.get(&earlier_path).await);
            model.assert_idle();
            drop(held);
            restarted.kill().await;
            worker.stop().await;
        })
        .await
        .unwrap_or_else(|_| {
            panic!("crashing controller with remote work (controller dials: {controller_dials})")
        });
    }
}
