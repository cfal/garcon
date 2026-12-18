use std::{
    io::{PipeWriter, Write, pipe},
    process::Stdio,
};

use garcon_contract::{
    chat_types::ChatMessage,
    executor_connection_url::{executor_connection_url, parse_connection_url},
};
use garcon_ledger::{
    codec::{StoredLedgerRow, decode_ledger_row},
    contracts::{LedgerPermissionLifecycle, RunOrigin},
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, BufReader},
    process::{Child, ChildStdout, Command},
};

use super::{super::super::transcript_publication::Browser, *};

const PEER_EXE: &str = "GARCON_GATE_CALLBACK_PEER_EXE";
const REMOTE_AGENT: &str = "fixture";
const OCCURRENCE: &str = "synthetic-permission";
const READY: &str = "GARCON_CALLBACK_PEER_READY";
const LISTENING: &str = "GARCON_CALLBACK_PEER_LISTENING ";
const SOURCE: &str = "GARCON_CALLBACK_PEER_SOURCE ";
const CHILD: &str = "GARCON_CALLBACK_PEER_CHILD ";

#[derive(Clone, Copy, Debug)]
pub(in super::super) enum DialDirection {
    ControllerDials,
    WorkerDials,
}

impl DialDirection {
    fn enrollment(self) -> &'static str {
        match self {
            Self::ControllerDials => "controller-connects",
            Self::WorkerDials => "executor-connects",
        }
    }
}

struct BoundTurn {
    chat: String,
    binding: String,
    run: String,
}

struct Peer {
    child: Child,
    output: BufReader<ChildStdout>,
    executor: String,
    instance: String,
    project: tempfile::TempDir,
}

impl Peer {
    async fn connect(
        gate: &Gate<'_>,
        executable: &Path,
        direction: DialDirection,
        source_chat: &str,
    ) -> (Self, PipeWriter) {
        let project = tempfile::tempdir_in(gate.root).unwrap();
        let port = gate.controller.address.port();
        let registered = gate.client.request("POST", "executors", json!({
            "direction": "executor-connects", "label": format!("Callback fixture {source_chat}"),
            "noTls": true, "advertisedUrl": format!("ws://127.0.0.1:{port}/fixture/executor/{{executorId}}"),
        })).await;
        let executor = registered["id"].as_str().unwrap().to_owned();
        let pair = parse_connection_url(registered["connectionUrl"].as_str().unwrap()).unwrap();
        let (input, mut stdin) = pipe().unwrap();
        let mut command = Command::new(executable);
        command
            .args([
                "--ignored",
                "--exact",
                "callback_worker::serve_held_callbacks",
                "--nocapture",
            ])
            .env(
                "GARCON_CALLBACK_PEER_PROJECT",
                project.path().canonicalize().unwrap(),
            )
            .env("GARCON_CALLBACK_PEER_SECRET", &pair.secret)
            .env_remove("GARCON_CALLBACK_PEER_DIAL")
            .stdin(Stdio::from(input))
            .stdout(Stdio::piped())
            .kill_on_drop(true);
        if matches!(direction, DialDirection::WorkerDials) {
            command.env("GARCON_CALLBACK_PEER_DIAL", &pair.socket_url);
        }
        let mut child = command
            .spawn()
            .expect("start the matching callback worker test executable");
        let mut output = BufReader::new(child.stdout.take().unwrap());
        let listen = if matches!(direction, DialDirection::ControllerDials) {
            Some(marker(&mut output, LISTENING).await)
        } else {
            None
        };
        stdin.write_all(format!("{executor}\n").as_bytes()).unwrap();
        assert_eq!(marker(&mut output, READY).await, "");
        if let Some(listen) = listen {
            let url = executor_connection_url(&listen, &pair.secret).unwrap();
            gate.client.request("PATCH", &format!("executors/{executor}"), json!({
                "connection": {"direction":"controller-connects", "connectionUrl":url, "noTls":true},
            })).await;
        }
        let snapshot = timeout(WAIT, async {
            loop {
                let snapshot = executor_snapshot(&gate.client, &executor).await;
                if snapshot["availability"] == "ready"
                    && snapshot["bulk"]["availability"] == "ready"
                {
                    break snapshot;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("authenticated paired executor did not become ready");
        assert_eq!(snapshot["kind"], "remote");
        assert_eq!(snapshot["direction"], direction.enrollment());
        let instance = snapshot["instanceId"].as_str().unwrap().to_owned();
        assert!(!instance.is_empty());
        (
            Self {
                child,
                output,
                executor,
                instance,
                project,
            },
            stdin,
        )
    }

    async fn turn(&mut self, prefix: &str) -> BoundTurn {
        let line = marker(&mut self.output, prefix).await;
        let fields: Vec<_> = line.split_ascii_whitespace().collect();
        let [executor, chat, binding, run] = fields.as_slice() else {
            panic!("invalid bound turn receipt for {prefix}");
        };
        assert_eq!(*executor, self.executor);
        ChatId::parse_str(chat).unwrap();
        uuid::Uuid::parse_str(binding).unwrap();
        BoundTurn {
            chat: (*chat).to_owned(),
            binding: (*binding).to_owned(),
            run: (*run).to_owned(),
        }
    }

    async fn reap(mut self, stdin: PipeWriter) {
        drop(stdin);
        let mut tail = String::new();
        let (exit, _) = timeout(Duration::from_secs(15), async {
            tokio::try_join!(self.child.wait(), self.output.read_to_string(&mut tail))
        })
        .await
        .expect("callback worker did not exit after EOF")
        .unwrap();
        assert!(
            exit.success() && tail.contains("test result: ok. 1 passed;"),
            "{exit}: {tail}"
        );
    }
}

async fn marker(output: &mut BufReader<ChildStdout>, prefix: &str) -> String {
    timeout(WAIT, async {
        let mut line = String::new();
        loop {
            line.clear();
            assert_ne!(
                output.read_line(&mut line).await.unwrap(),
                0,
                "worker exited before {prefix}"
            );
            if let Some(value) = line.trim_end_matches(['\r', '\n']).strip_prefix(prefix) {
                return value.to_owned();
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("worker did not report {prefix}"))
}

async fn executor_snapshot(client: &Client, executor: &str) -> Value {
    let response = client.request("GET", "executors", Value::Null).await;
    response["executors"]
        .as_array()
        .unwrap()
        .iter()
        .find(|target| target["id"] == executor)
        .expect("enrolled worker disappeared")
        .clone()
}

pub(in super::super) async fn arm_remote<'a>(
    gate: &'a Gate<'_>,
    executable: &Path,
    direction: DialDirection,
    cold: &'a TranscriptViewId,
    spec: TrialSpec,
) -> CellTrial<'a> {
    arm_remote_trial(gate, executable, direction, cold, spec, None).await
}

async fn arm_remote_trial<'a>(
    gate: &'a Gate<'_>,
    executable: &Path,
    direction: DialDirection,
    cold: &'a TranscriptViewId,
    spec: TrialSpec,
    settled: Option<oneshot::Sender<()>>,
) -> CellTrial<'a> {
    assert_eq!(spec.variant, Some("remote"));
    enable_script_delegation(&gate.client).await;
    let source_chat = format!(
        "{:016}",
        1_111_111_111_130_000_u64
            + 4 * spec.number as u64
            + 2 * u64::from(spec.held)
            + u64::from(matches!(direction, DialDirection::WorkerDials))
    );
    let (mut peer, mut stdin) = Peer::connect(gate, executable, direction, &source_chat).await;
    let (status, response) = gate.client.exchange("POST", "chats/start", json!({
        "origin":"interactive", "chatId":source_chat, "executorId":peer.executor, "agentId":REMOTE_AGENT,
        "projectPath":peer.project.path().canonicalize().unwrap(), "model":"fixture",
        "permissionMode":"default", "thinkingMode":"none",
        "agentSettings":{"ownerId":REMOTE_AGENT, "schemaVersion":1, "values":{}},
        "clientRequestId":"remote-lease-start", "clientMessageId":"remote-lease-input",
        "command":"Start the fixed source",
    })).await;
    assert_eq!(status, 202, "{response}");
    assert_eq!(response["chatId"], source_chat);
    assert_eq!(response["chat"]["executorId"], peer.executor);
    let source = peer.turn(SOURCE).await;
    assert_eq!(source.chat, source_chat);
    assert_eq!(response["turnId"], source.run);
    let snapshot = timeout(WAIT, async {
        loop {
            let response = gate
                .client
                .request(
                    "GET",
                    &format!("chats/snapshot?chatId={source_chat}"),
                    Value::Null,
                )
                .await;
            assert_eq!(response["chat"]["executorId"], peer.executor);
            if response["transientFeed"]["rows"]
                .as_array()
                .unwrap()
                .iter()
                .any(|row| {
                    row["permissionOccurrenceId"] == OCCURRENCE && row["runId"] == source.run
                })
            {
                break response;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("bound source permission was not visible on the controller");
    let server_instance = snapshot["control"]["serverInstanceId"]
        .as_str()
        .unwrap()
        .to_owned();
    let source_view = active_view(gate, &source);
    assert_eq!(
        snapshot["transientFeed"]["transcriptViewId"],
        source_view.as_str()
    );
    let source_head = gate.store.high_watermark(&source.chat).unwrap().ordinal;
    let source_browser = gate
        .client
        .subscribe(&source.chat, source_view.as_str(), source_head)
        .await;

    let cold_key = gate.store.capture_chat_key(COLD).unwrap();
    gate.store.evict_if_idle(&cold_key).await.unwrap();
    assert!(gate.store.pin_installed(&cold_key).is_err());
    let entered = if spec.force_inline {
        wait_for_sqlite_hold(
            gate.store
                .hold_next_io_on_loop_for_test(COLD, InlineIoKind::ColdOpen)
                .unwrap(),
        )
    } else if spec.held {
        wait_for_sqlite_hold(gate.store.hold_next_cold_open_for_test(COLD).unwrap())
    } else {
        observe_sqlite(&gate.recorder, gate.database(COLD), IoKind::ColdOpen)
    };
    let (latched, latch) = oneshot::channel();
    let released = Arc::new(AtomicBool::new(false));
    CellTrial {
        entered: Box::pin({
            let released = released.clone();
            async move {
                let hold = entered.await;
                stdin.write_all(b"R").unwrap();
                latched.send(stdin).unwrap();
                EnteredHold {
                    at: hold.at,
                    release: Box::new(move || {
                        released.store(true, Ordering::Release);
                        (hold.release)();
                    }),
                }
            }
        }),
        run: Box::pin(async move {
            let before = gate.recorder.loop_io();
            let lookup = tokio::spawn({
                let client = gate.client.clone();
                let url = format!("chats/messages?chatId={COLD}&limit=1&transcriptViewId={cold}");
                async move { client.request("GET", &url, Value::Null).await }
            });
            let stdin = timeout(WAIT, latch).await.unwrap().unwrap();
            timeout(WAIT, async {
                while gate.store.high_watermark(&source.chat).unwrap().ordinal < source_head + 2 {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .expect("source rows were not committed");
            let child = peer.turn(CHILD).await;
            assert_ne!(child.chat, source.chat);
            assert_ne!(child.run, source.run);
            assert_ne!(child.binding, source.binding);
            let chats = gate.client.request("GET", "chats", Value::Null).await;
            let entry = chats["sessions"]
                .as_array()
                .unwrap()
                .iter()
                .find(|entry| entry["id"] == child.chat)
                .expect("bound child was not registered");
            assert_eq!(entry["executorId"], peer.executor);
            assert_eq!(entry["parentChatId"], source.chat);
            let child_view = active_view(gate, &child);
            let child_head = gate.store.high_watermark(&child.chat).unwrap().ordinal;
            let child_browser = gate
                .client
                .subscribe(&child.chat, child_view.as_str(), child_head)
                .await;
            for chat in [&source.chat, &child.chat] {
                let key = gate.store.capture_chat_key(chat).unwrap();
                gate.store.evict_if_idle(&key).await.unwrap();
                drop(gate.store.pin_installed(&key).unwrap());
            }

            let decision = gate
                .client
                .request(
                    "POST",
                    "chats/permissions/decision",
                    json!({
                        "clientRequestId":"remote-lease-decision", "chatId":source.chat,
                        "permissionOccurrenceId":OCCURRENCE, "allow":true, "alwaysAllow":false,
                        "control": { "serverInstanceId":server_instance, "chatId":source.chat,
                            "runId":source.run, "permissionOccurrenceId":OCCURRENCE },
                    }),
                )
                .await;
            assert_eq!(decision["status"], "accepted");
            let source_stop = stop_on_wire(gate, &source, &source_view, source_browser).await;
            let child_stop = stop_on_wire(gate, &child, &child_view, child_browser).await;
            let source_disk = disk_rows(gate, &source.chat, &source_view);
            let child_disk = disk_rows(gate, &child.chat, &child_view);
            check_stopped_row(&source_disk, source_stop.terminal);
            check_stopped_row(&child_disk, child_stop.terminal);
            let request = only_ordinal(&source_disk, |row| {
                super::super::super::notice_value(row)
                    .is_some_and(|detail| detail["type"] == "script-request")
            });
            let following = only_ordinal(&source_disk, |row| {
                matches!(&row.data,
                LedgerRowData::ProviderRow { message: ChatMessage::Assistant(message) } if message.content == NEXT)
            });
            let permission = only_ordinal(&source_disk, |row| {
                matches!(&row.data,
                LedgerRowData::PermissionResolved { lifecycle: LedgerPermissionLifecycle::Resolved {
                    permission_occurrence_id, decision,
                }} if permission_occurrence_id == OCCURRENCE && decision.allow)
            });
            assert_eq!(source_stop.following, Some(following));
            assert_eq!(request, source_head + 1);
            assert_eq!(request + 1, following);
            assert!(following < permission && permission < source_stop.terminal);
            let starting = only_ordinal(&child_disk, |row| {
                super::super::super::notice_value(row)
                    .is_some_and(|notice| notice["phase"] == "starting-agent")
            });
            assert!(starting < child_stop.terminal);
            let snapshot = executor_snapshot(&gate.client, &peer.executor).await;
            assert_eq!(snapshot["instanceId"], peer.instance);
            assert_eq!(snapshot["availability"], "ready");

            if spec.held && !spec.force_inline {
                assert!(
                    !released.load(Ordering::Acquire) && !lookup.is_finished(),
                    "{direction:?}: remote callback settlements escaped the cold-open hold"
                );
            }
            if let Some(settled) = settled {
                settled.send(()).unwrap();
            }
            assert_eq!(
                timeout(WAIT, lookup).await.unwrap().unwrap()["transcriptViewId"],
                cold.as_str()
            );
            let after = gate.recorder.loop_io();
            assert_eq!(after.opens_in_callback, before.opens_in_callback);
            assert_eq!(after.closes_in_callback, before.closes_in_callback);
            assert_eq!(
                after.opens_on_loop,
                before.opens_on_loop + u64::from(spec.force_inline)
            );
            assert_eq!(after.closes_on_loop, before.closes_on_loop);
            assert_eq!(after.handle_drops_on_loop, before.handle_drops_on_loop);
            eprintln!(
                "remote lease {direction:?} executor={} source={} binding={} run={} first={request} following={following} permission={permission} stop={} child={} binding={} run={} starting={starting} stop={}",
                peer.executor,
                source.chat,
                source.binding,
                source.run,
                source_stop.terminal,
                child.chat,
                child.binding,
                child.run,
                child_stop.terminal
            );
            peer.reap(stdin).await;
            CellEvidence::Sqlite
        }),
    }
}

fn active_view(gate: &Gate<'_>, turn: &BoundTurn) -> TranscriptViewId {
    assert_eq!(
        gate.ledger.active_run_id(&turn.chat).as_deref(),
        Some(turn.run.as_str())
    );
    gate.store
        .existing_current_view(&turn.chat)
        .unwrap()
        .unwrap()
        .view_id
}

struct WireStop {
    following: Option<u64>,
    terminal: u64,
}

async fn stop_on_wire(
    gate: &Gate<'_>,
    turn: &BoundTurn,
    view: &TranscriptViewId,
    mut browser: Browser,
) -> WireStop {
    let stop = gate
        .client
        .request(
            "POST",
            "chats/stop",
            json!({
                "chatId":turn.chat, "clientRequestId":"remote-lease-stop", "agentId":REMOTE_AGENT,
            }),
        )
        .await;
    assert_eq!(stop["outcome"], "interrupt-requested");
    let stop = timeout(WAIT, async {
        let mut following = None;
        let mut terminal = None;
        loop {
            let event = browser
                .next_matching(&["chat-messages", "chat-session-stopped"])
                .await;
            if event["chatId"] != turn.chat {
                continue;
            }
            if event["type"] == "chat-session-stopped" {
                assert_eq!(event["outcome"], "interrupt-requested");
                assert_eq!(event["intent"], "stop");
                break WireStop {
                    following,
                    terminal: terminal.expect("Stop overtook the exact turn's terminal rows"),
                };
            }
            assert_eq!(event["transcriptViewId"], view.as_str());
            if event["turnId"] == turn.run {
                terminal = event["lastOrdinal"].as_u64();
            }
            for row in event["messages"].as_array().unwrap() {
                if row["message"]["content"] == NEXT {
                    assert!(
                        following
                            .replace(row["ordinal"].as_u64().unwrap())
                            .is_none()
                    );
                }
            }
        }
    })
    .await
    .expect("Stop was not delivered to the subscribed socket");
    let receipt = gate
        .client
        .request(
            "GET",
            &format!(
                "chats/turn-receipt?chatId={}&turnId={}",
                turn.chat, turn.run
            ),
            Value::Null,
        )
        .await;
    assert_eq!(receipt["chatId"], turn.chat);
    assert_eq!(receipt["turnId"], turn.run);
    assert_eq!(receipt["state"], "interrupted");
    assert_eq!(receipt["reason"], "user-stop");
    stop
}

fn disk_rows(gate: &Gate<'_>, chat: &str, view: &TranscriptViewId) -> Vec<LedgerRow> {
    let db =
        Connection::open_with_flags(gate.database(chat), OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    garcon_ledger::ledger_inspection::attach_tail_rows(&db).unwrap();
    let mut stmt = db.prepare("SELECT ordinal, kind, at, client_message_id, payload_json FROM ledger_rows WHERE view_id = ? ORDER BY ordinal").unwrap();
    let rows: Vec<_> = stmt
        .query_map([view.as_str()], |row| {
            Ok(StoredLedgerRow {
                ordinal: garcon_js::Number(row.get::<_, i64>(0)? as f64),
                kind: row.get(1)?,
                at: row.get(2)?,
                client_message_id: row.get(3)?,
                payload_json: row.get(4)?,
                view_id: view.to_string(),
            })
        })
        .unwrap()
        .map(|row| decode_ledger_row(&row.unwrap()).unwrap())
        .collect();
    assert!(rows.iter().map(|row| row.ordinal).eq(1..=rows.len() as u64));
    rows
}

fn only_ordinal(rows: &[LedgerRow], select: impl Fn(&LedgerRow) -> bool) -> u64 {
    let ordinals: Vec<_> = rows
        .iter()
        .filter(|row| select(row))
        .map(|row| row.ordinal)
        .collect();
    let [ordinal] = ordinals.as_slice() else {
        panic!("wanted exactly one matching disk row, got {ordinals:?}");
    };
    *ordinal
}

fn check_stopped_row(rows: &[LedgerRow], wire_ordinal: u64) {
    let disk_ordinal = only_ordinal(rows, |row| {
        matches!(
            &row.data,
            LedgerRowData::RunEnded {
                outcome: RunOutcome::Interrupted,
                origin: RunOrigin::Core,
                ..
            }
        )
    });
    assert_eq!(disk_ordinal, wire_ordinal);
}

#[tokio::test]
#[ignore = "requires the matching callback worker test executable"]
async fn held_remote_callbacks_keep_the_two_bound_terminals_in_both_directions() {
    let executable =
        std::env::var_os(PEER_EXE).expect("set the Cargo-selected callback peer executable");
    let root = tempfile::tempdir().unwrap();
    LocalSet::new()
        .run_until(async {
            let recorder = Recorder::install(root.path());
            let _marker = recorder.mark_controller_loop();
            let logs = Logs::default();
            let resources = ControllerResources::default();
            let controller = Controller::start_with_resources(
                config(root.path()),
                async move |_| Ok(None),
                resources,
                Rc::new(logs.clone()),
                bind_listener,
            )
            .await
            .unwrap();
            let surface = controller.chats();
            let commands = &surface.execution.start_commands;
            let gate = Gate {
                controller: &controller,
                root: root.path(),
                store: commands.transcript_store.clone(),
                ledger: commands.transcript_service.clone(),
                recorder: Recorder::clone(&recorder),
                client: Client::register(controller.address).await,
                logs,
            };
            let (_, cold) = seed_writer(&gate, COLD).await;
            use DialDirection::{ControllerDials, WorkerDials};
            for (direction, number, held) in [
                (ControllerDials, 1, true),
                (WorkerDials, 1, true),
                (ControllerDials, 2, true),
                (WorkerDials, 2, true),
                (ControllerDials, 1, false),
                (WorkerDials, 1, false),
            ] {
                let (settled, evidence) = oneshot::channel();
                let CellTrial { entered, run } = arm_remote_trial(
                    &gate,
                    Path::new(&executable),
                    direction,
                    &cold,
                    TrialSpec {
                        number,
                        held,
                        variant: Some("remote"),
                        force_inline: false,
                    },
                    held.then_some(settled),
                )
                .await;
                let driver = tokio::spawn(on_driver(async move {
                    let hold = entered.await;
                    let result = if held {
                        Some(timeout(WAIT, evidence).await)
                    } else {
                        None
                    };
                    (hold.release)();
                    if let Some(result) = result {
                        result
                            .expect("callback evidence did not settle during the real hold")
                            .unwrap();
                    }
                    hold.at
                }));
                let (result, entry) = timeout(WAIT * 3, async { tokio::join!(run, driver) })
                    .await
                    .unwrap();
                assert!(matches!(result, CellEvidence::Sqlite));
                let receipts = recorder.take_io();
                let [receipt] = receipts.as_slice() else {
                    panic!("expected only the selected cold open: {}", json!(receipts));
                };
                assert_eq!(receipt.kind, IoKind::ColdOpen);
                assert_eq!(receipt.entered_us, recorder.micros(entry.unwrap()));
                assert!(receipt.success && !receipt.entered_on_loop);
                eprintln!("callback enrollment {direction:?} trial={number} held={held} passed");
            }
            controller.shutdown().await.unwrap();
        })
        .await;
}
