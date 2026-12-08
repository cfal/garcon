use std::{collections::HashMap, sync::mpsc, time::Instant};

mod lifecycle;
pub(super) use lifecycle::{
    BoundedScanEvidence, CellEvidence, CellTrial, EnteredHold, TailPageEvidence, TrialSpec,
    TrialVariant, WarmWriterEvidence, WriterSettings, observe_sqlite, run_cell,
    wait_for_sqlite_hold,
};

use garcon_ledger::{contracts::transcript_view_id, storage_gate::IoKind, store::StageViewInput};
use rusqlite::{Connection, OpenFlags};
use tokio::task::JoinSet;

use super::{
    super::{http_runs::handoff_target, transcript_publication::Browser},
    wire::row_content,
    *,
};

const HELD_TRIALS: usize = 10;
const UNLOCKED_TRIALS: usize = 3;
const TICKS: usize = 24;
const FAMILIES: [&str; 3] = ["auth", "ping", "append"];
const KINDS: [IoKind; 6] = [
    IoKind::ColdOpen,
    IoKind::FullCheckpoint,
    IoKind::EvictionClose,
    IoKind::ExplicitClose,
    IoKind::WarmWriter,
    IoKind::BulkStage,
];
const EVICTION_TRIGGER: &str = "1111111111112220";
const STAGED_VIEW: &str = "storage-gate-staging";

fn barrier_at_entry(kind: IoKind) -> bool {
    matches!(
        kind,
        IoKind::EvictionClose | IoKind::ExplicitClose | IoKind::BulkStage
    )
}

#[derive(Clone, Copy)]
struct Probe {
    scheduled: Instant,
    sent: Instant,
    done: Option<Instant>,
    busy: bool,
    append: Option<AppendWitness>,
}

#[derive(Clone, Copy)]
struct AppendWitness {
    ordinal: u64,
    http: Instant,
    socket: Instant,
    durable: Instant,
}

impl Probe {
    fn receipt(self, recorder: &Recorder) -> Value {
        let scheduled = recorder.micros(self.scheduled);
        let completed = self.done.map(|done| recorder.micros(done));
        let latency = completed
            .map(|done| done - scheduled)
            .filter(|elapsed| *elapsed <= elapsed_us(SOCKET_TIMEOUT));
        json!({
            "scheduledUs": scheduled,
            "sentUs": recorder.micros(self.sent),
            "completedUs": completed,
            "progressLatencyUs": latency.filter(|_| !self.busy),
            "observedLatencyUs": latency,
            "refused": self.busy,
            "timedOut": latency.is_none() && !self.busy,
            "appendWitness": self.append.map(|append| json!({
                "ordinal": append.ordinal, "httpUs": recorder.micros(append.http),
                "socketUs": recorder.micros(append.socket), "durableUs": recorder.micros(append.durable),
            })),
        })
    }
}

struct HeldResult {
    release: Instant,
    unlocked: Instant,
    acquired: Option<Instant>,
    first: Instant,
    auth: Vec<Probe>,
    ping: Vec<Probe>,
    append: Vec<Probe>,
}

fn cell_kinds(diagnostic: bool) -> &'static [IoKind] {
    if diagnostic { &KINDS[..2] } else { &KINDS }
}

pub(super) async fn run(
    gate: &Gate<'_>,
    view: &str,
    diagnostic: bool,
    mut save: impl FnMut(Value),
) {
    for (group, &kind) in cell_kinds(diagnostic).iter().enumerate() {
        let mut fillers = Vec::new();
        let trigger_view = if kind == IoKind::EvictionClose {
            let trigger = gate.seed(EVICTION_TRIGGER).await;
            gate.store
                .close_chat_for_test(EVICTION_TRIGGER)
                .await
                .unwrap();
            Some(trigger)
        } else {
            None
        };
        for number in 0..HELD_TRIALS + UNLOCKED_TRIALS {
            let held = number < HELD_TRIALS;
            let chat = format!(
                "{:016}",
                1_111_111_111_120_000_u64 + SEED + (group * 100 + number) as u64
            );
            let a_view = gate.seed(&chat).await;
            let a_db = gate.database(&chat);
            let b_db = gate.database(HEALTHY_CHAT);
            if kind == IoKind::EvictionClose {
                fill_cache(gate, &mut fillers).await;
            }
            let b_ordinal = gate.store.high_watermark(HEALTHY_CHAT).unwrap().ordinal;
            match kind {
                IoKind::ColdOpen => gate.store.close_chat_for_test(&chat).await.unwrap(),
                IoKind::FullCheckpoint => {
                    gate.store.checkpoint_for_test(&chat).await.unwrap();
                }
                _ => {}
            }
            let writer_settings =
                (kind == IoKind::WarmWriter).then(|| read_writer_settings(gate, &chat));
            let (ready, prepared) = oneshot::channel();
            let (enter, entered) = mpsc::sync_channel(1);
            let (start, started) = oneshot::channel();
            let (release, wait_release) = mpsc::sync_channel(1);
            let block_at_entry = held && barrier_at_entry(kind);
            gate.recorder.take_slow_opens();
            gate.logs.0.lock().unwrap().clear();
            gate.recorder.arm_baseline(
                a_db.clone(),
                kind,
                enter,
                block_at_entry.then_some(wait_release),
            );
            let holder_path = a_db.clone();
            let holder = thread::spawn(move || {
                let holder = (held && !block_at_entry).then(|| acquire(&holder_path, kind));
                let acquired = holder.as_ref().map(|_| Instant::now());
                ready.send(()).unwrap();
                let at = entered
                    .recv_timeout(WAIT)
                    .expect("A never reached its ledger pragma");
                start.send(at).unwrap();
                thread::sleep((at + HOLD).saturating_duration_since(Instant::now()));
                if block_at_entry {
                    prove_entered_state(&holder_path, kind);
                }
                if let Some(holder) = &holder {
                    let pinned: i64 = holder
                        .query_row("SELECT count(*) FROM transcript_rows", [], |row| row.get(0))
                        .unwrap();
                    assert_eq!(pinned, 1, "the held transaction saw the new WAL frame");
                }
                let releasing = Instant::now();
                if let Some(holder) = holder {
                    holder.close().unwrap();
                }
                if block_at_entry {
                    release.send(()).unwrap();
                }
                (releasing, Instant::now(), acquired)
            });
            let client = gate.client.clone();
            let driver_view = view.to_owned();
            let prefix = format!("held-{group}-{number}");
            let probe_prefix = prefix.clone();
            let (sockets_ready, sockets_prepared) = oneshot::channel();
            let driver = tokio::spawn(on_driver(async move {
                let mut subscriber = client
                    .subscribe(HEALTHY_CHAT, &driver_view, b_ordinal)
                    .await;
                let (read, write) = client.socket().await.into_stream().into_split();
                let reader =
                    Connection::open_with_flags(b_db, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
                sockets_ready.send(()).unwrap();
                let first = timeout(WAIT, started)
                    .await
                    .expect("hold did not start")
                    .unwrap();
                let subscriber_work =
                    receive_rows(&mut subscriber, reader, &driver_view, b_ordinal);
                let control = run_probes(&client, &driver_view, &prefix, first, read, write);
                let ((auth, ping, answers), arrivals) = tokio::join!(control, subscriber_work);
                let mut arrivals = arrivals;
                let append = answers
                    .into_iter()
                    .map(|(mut probe, answer)| {
                        if let Some((ordinal, id)) = answer {
                            if let Some(arrival) = arrivals.remove(&ordinal) {
                                reconcile_append(&mut probe, ordinal, &id, arrival);
                            } else {
                                probe.done = None;
                            }
                        }
                        probe
                    })
                    .collect();
                let (release, unlocked, acquired) = holder.join().unwrap();
                HeldResult {
                    release,
                    unlocked,
                    acquired,
                    first,
                    auth,
                    ping,
                    append,
                }
            }));
            timeout(WAIT, prepared).await.unwrap().unwrap();
            timeout(WAIT, sockets_prepared).await.unwrap().unwrap();
            let mut warm_verified = None;
            match kind {
                IoKind::ColdOpen => {
                    let response = gate
                        .client
                        .request(
                            "GET",
                            &format!(
                                "chats/messages?chatId={chat}&transcriptViewId={}&limit=1",
                                a_view.as_str(),
                            ),
                            Value::Null,
                        )
                        .await;
                    assert_eq!(response["lastOrdinal"], 1);
                    assert_eq!(response["transcriptViewId"], a_view.as_str());
                }
                IoKind::FullCheckpoint => {
                    let producer = gate.ledger.open_producer(&chat, AGENT).unwrap();
                    producer
                        .sink()
                        .publish(AgentProducerEvent::Rows {
                            rows: vec![AgentProducedRow {
                                message: message(
                                    "assistant-message",
                                    RESULT_AT,
                                    "Synthetic new WAL frame",
                                ),
                                provider_meta: None,
                            }],
                        })
                        .unwrap();
                    assert_eq!(gate.store.high_watermark(&chat).unwrap().ordinal, 2);
                    gate.client.request("POST", "chats/agent-handoff", json!({
                        "chatId": chat, "clientRequestId": "storage-gate-handoff", "handoff": handoff_target(),
                    })).await;
                    assert!(
                        gate.store.high_watermark(&chat).unwrap().ordinal > 2,
                        "handoff did not append its boundary"
                    );
                }
                IoKind::EvictionClose => {
                    let view = trigger_view.as_ref().unwrap();
                    let answer = gate.client.request("GET", &format!("chats/messages?chatId={EVICTION_TRIGGER}&transcriptViewId={}&limit=1", view.as_str()), Value::Null).await;
                    assert_eq!(answer["lastOrdinal"], 1);
                    assert_last_close(&a_db, a_view.as_str());
                }
                IoKind::ExplicitClose => {
                    gate.store.close_chat_for_test(&chat).await.unwrap();
                    assert_last_close(&a_db, a_view.as_str());
                }
                IoKind::WarmWriter => {
                    let id = "held-warm-append-a";
                    let ordinal = gate.client.append(&chat, a_view.as_str(), id).await;
                    assert_eq!(ordinal, 2);
                    assert_eq!(gate.store.high_watermark(&chat).unwrap().ordinal, 2);
                    let reader =
                        Connection::open_with_flags(&a_db, OpenFlags::SQLITE_OPEN_READ_ONLY)
                            .unwrap();
                    let durable_id: String = reader.query_row("SELECT client_message_id FROM transcript_rows WHERE view_id = ? AND ordinal = 2",
                        [a_view.as_str()], |row| row.get(0)).unwrap();
                    assert_eq!(durable_id, id);
                    warm_verified = Some((ordinal, Instant::now()));
                }
                IoKind::BulkStage => stage(gate, &chat, &a_view).await,
                IoKind::PhysicalClose | IoKind::TrashRename | IoKind::ActivityBetweenPages => {
                    unreachable!("not a baseline I/O cell")
                }
            }
            let result = timeout(WAIT, driver).await.unwrap().unwrap();
            let receipts = gate.recorder.take_io();
            let [receipt] = receipts.as_slice() else {
                panic!("expected one storage operation receipt")
            };
            assert!(receipt.success && receipt.kind == kind);
            let hold_us = receipt.completed_us - receipt.entered_us;
            if held {
                assert!(
                    hold_us >= elapsed_us(HOLD - TICK),
                    "SQLite returned before the lock was released"
                );
            }
            let release_us = gate.recorder.micros(result.release);
            let start_us = gate.recorder.micros(result.first);
            let counts = |probes: &[Value]| {
                let (mut before, mut after, mut lost, mut refused) = (0, 0, 0, 0);
                for probe in probes {
                    if probe["refused"] == true {
                        refused += 1;
                        continue;
                    }
                    match probe["completedUs"]
                        .as_u64()
                        .filter(|_| probe["timedOut"] == false)
                    {
                        Some(at) if at < release_us => before += 1,
                        Some(_) => after += 1,
                        None => lost += 1,
                    }
                }
                json!({"beforeRelease": before, "afterRelease": after, "timeouts": lost, "refusals": refused})
            };
            let records = |probes: &[Probe]| {
                probes
                    .iter()
                    .map(|probe| probe.receipt(gate.recorder))
                    .collect::<Vec<_>>()
            };
            let auth = records(&result.auth);
            let ping = records(&result.ping);
            let append = records(&result.append);
            let traced_appends = if diagnostic {
                let mut rows = gate.recorder.take_rows();
                let receipts = result.append.iter().enumerate().map(|(index, probe)| {
                    let id = format!("{probe_prefix}-{index}");
                    let stamps = rows.remove(&id).unwrap_or_default();
                    json!({"requestId": id, "ordinal": probe.append.map(|append| append.ordinal),
                        "admittedUs": stamps.admission.map(|at| gate.recorder.micros(at)),
                        "commitStartedUs": stamps.commit_start.map(|at| gate.recorder.micros(at)),
                        "committedUs": stamps.commit.map(|at| gate.recorder.micros(at)),
                        "registeredUs": stamps.registration.map(|at| gate.recorder.micros(at)),
                        "trace": stamps.checkpoint_trace})
                }).collect::<Vec<_>>();
                assert!(
                    rows.is_empty(),
                    "checkpoint trace not joined to its request"
                );
                Some(receipts)
            } else {
                None
            };
            let stalls: Vec<_> = gate
                .logs
                .0
                .lock()
                .unwrap()
                .drain(..)
                .map(|(at, line)| json!({"atUs": gate.recorder.micros(at), "line": line}))
                .collect();
            let open_timings = gate.recorder.take_slow_opens();
            let warm_writer_lock = result.acquired.zip(warm_verified).map(
                |(acquired, (ordinal, verified))| {
                    json!({
                        "mode": "begin_immediate", "acquiredUs": gate.recorder.micros(acquired),
                        "verifiedUs": gate.recorder.micros(verified), "committedOrdinal": ordinal,
                    })
                },
            );
            let mut sqlite = serde_json::to_value(receipt).unwrap();
            sqlite["forcedInline"] = json!(false);
            save(json!({
                "kind": kind, "held": held, "trial": if held {number + 1} else {number + 1 - HELD_TRIALS},
                "enteredUs": start_us, "releasedUs": release_us, "unlockCompletedUs": gate.recorder.micros(result.unlocked), "sqlite": sqlite,
                "writerSettings": writer_settings, "warmWriterLock": warm_writer_lock,
                "appendCheckpointTraces": traced_appends,
                "slowOpenPhases": open_timings, "stalls": stalls,
                "counts": {"auth": counts(&auth), "ping": counts(&ping), "append": counts(&append)},
                "probes": {"auth": auth, "ping": ping, "append": append},
            }));
            gate.store.close_chat_for_test(&chat).await.unwrap();
            if kind == IoKind::EvictionClose {
                gate.store
                    .close_chat_for_test(EVICTION_TRIGGER)
                    .await
                    .unwrap();
                for filler in &fillers {
                    gate.store.close_chat_for_test(filler).await.unwrap();
                }
            }
        }
    }
}

fn acquire(path: &Path, kind: IoKind) -> Connection {
    let db = Connection::open(path).unwrap();
    let begin = match kind {
        IoKind::ColdOpen => "PRAGMA locking_mode = EXCLUSIVE",
        IoKind::FullCheckpoint => "BEGIN",
        IoKind::WarmWriter => "BEGIN IMMEDIATE",
        _ => unreachable!("controller-side barrier does not take an external SQLite lock"),
    };
    db.execute_batch(begin).unwrap();
    let seen: i64 = db
        .query_row("SELECT count(*) FROM transcript_rows", [], |row| row.get(0))
        .unwrap();
    assert_eq!(seen, 1);
    db
}

async fn fill_cache(gate: &Gate<'_>, fillers: &mut Vec<String>) {
    if fillers.is_empty() {
        let slots = gate
            .store
            .cache_size_for_storage_gate()
            .checked_sub(2)
            .unwrap();
        for number in 0..slots {
            let filler = format!("{:016}", 1_111_111_111_125_000_u64 + number as u64);
            gate.seed(&filler).await;
            fillers.push(filler);
        }
    } else {
        for filler in fillers {
            assert_eq!(gate.store.high_watermark(filler).unwrap().ordinal, 1);
        }
    }
}

fn assert_last_close(path: &Path, view: &str) {
    assert!(
        !path.with_file_name("ledger.sqlite-wal").exists(),
        "a live connection retained the WAL after last close"
    );
    let renamed = path.with_file_name("closed-ledger.sqlite");
    std::fs::rename(path, &renamed).expect("last close did not release the database for rename");
    std::fs::rename(renamed, path).unwrap();
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let count: i64 = db
        .query_row(
            "SELECT count(*) FROM transcript_rows WHERE view_id = ?",
            [view],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(
        count, 1,
        "the durable prefix was lost across close and reopen"
    );
}

fn prove_entered_state(path: &Path, kind: IoKind) {
    assert!(
        path.with_file_name("ledger.sqlite-wal").exists(),
        "no outstanding WAL at the hold"
    );
    if kind == IoKind::BulkStage {
        let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        let staged: i64 = db
            .query_row(
                "SELECT count(*) FROM transcript_rows WHERE view_id = ?",
                [STAGED_VIEW],
                |r| r.get(0),
            )
            .unwrap();
        let old: i64 = db.query_row("SELECT count(*) FROM transcript_rows JOIN transcript_views USING (view_id) WHERE status = 'current'", [], |r| r.get(0)).unwrap();
        assert_eq!(
            (staged, old),
            (0, 1),
            "an observer saw a half-written or prematurely published staging batch"
        );
    }
}

fn read_writer_settings(gate: &Gate<'_>, chat: &str) -> Value {
    gate.store.with_storage_gate_connection(chat, |db| {
        let value = |pragma| db.query_row(pragma, [], |row| row.get::<_, i64>(0));
        let journal: String = db.query_row("PRAGMA journal_mode", [], |row| row.get(0))?;
        Ok(json!({"journalMode": journal, "busyTimeoutMs": value("PRAGMA busy_timeout")?,
            "synchronous": value("PRAGMA synchronous")?, "autoCheckpointPages": value("PRAGMA wal_autocheckpoint")?}))
    }).unwrap()
}

async fn stage(gate: &Gate<'_>, chat: &str, current: &TranscriptViewId) {
    let view_id = transcript_view_id(STAGED_VIEW).unwrap();
    let rows: Vec<_> = (0..4)
        .map(|_| LedgerRowDraft {
            at: AT.into(),
            provider_meta: None,
            data: LedgerRowData::Session { detail: session() },
        })
        .collect();
    let staging = gate
        .store
        .stage_view_for_test(
            chat,
            StageViewInput {
                view_id: view_id.clone(),
                content_start_ordinal: 1,
                rows: &rows,
            },
        )
        .await
        .unwrap();
    let head = gate
        .store
        .with_pin_for_test(chat, |pinned| pinned.high_watermark(chat))
        .await
        .unwrap();
    assert_eq!(head.view_id, *current);
    let database =
        Connection::open_with_flags(gate.database(chat), OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let staged: i64 = database
        .query_row(
            "SELECT count(*) FROM transcript_rows WHERE view_id = ?",
            [STAGED_VIEW],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(staged, 4);
    drop((database, staging));
}

type Answer = (Probe, Option<(u64, String)>);

async fn run_probes(
    client: &Client,
    view: &str,
    prefix: &str,
    first: Instant,
    mut read: tokio::net::tcp::OwnedReadHalf,
    mut write: tokio::net::tcp::OwnedWriteHalf,
) -> (Vec<Probe>, Vec<Probe>, Vec<Answer>) {
    let pongs = async {
        let mut observed = HashMap::new();
        let deadline = tokio::time::Instant::from_std(first + HOLD + SOCKET_TIMEOUT);
        while observed.len() < TICKS {
            let Ok(frame) =
                tokio::time::timeout_at(deadline, Browser::receive_from(&mut read)).await
            else {
                break;
            };
            if frame["type"] == "ws-pong" {
                let index = frame["clientRequestId"]
                    .as_str()
                    .unwrap()
                    .parse::<usize>()
                    .unwrap();
                assert!(index < TICKS);
                assert!(
                    observed.insert(index, Instant::now()).is_none(),
                    "duplicate pong"
                );
            }
        }
        observed
    };
    let sends = async {
        let mut auth = JoinSet::new();
        let mut append = JoinSet::new();
        let mut ping = Vec::new();
        for i in 0..TICKS {
            let scheduled = first + TICK * i as u32;
            tokio::time::sleep_until(tokio::time::Instant::from_std(scheduled)).await;
            {
                let client = client.clone();
                auth.spawn(async move {
                    let sent = Instant::now();
                    let response = timeout(
                        SOCKET_TIMEOUT,
                        client.request("GET", "auth/user", Value::Null),
                    )
                    .await
                    .ok();
                    if let Some(response) = &response {
                        assert_eq!(response["user"]["username"], "storage-gate");
                    }
                    (
                        i,
                        Probe {
                            scheduled,
                            sent,
                            done: response.map(|_| Instant::now()),
                            busy: false,
                            append: None,
                        },
                    )
                });
            }
            {
                let client = client.clone();
                let id = format!("{prefix}-{i}");
                let view = view.to_owned();
                append.spawn(async move {
                    let sent = Instant::now();
                    let result = timeout(
                        SOCKET_TIMEOUT,
                        client.append_attempt(HEALTHY_CHAT, &view, &id),
                    )
                    .await
                    .ok();
                    (
                        i,
                        (
                            Probe {
                                scheduled,
                                sent,
                                done: result.map(|_| Instant::now()),
                                busy: result == Some(None),
                                append: None,
                            },
                            result.flatten().map(|ordinal| (ordinal, id)),
                        ),
                    )
                });
            }
            ping.push(Probe {
                scheduled,
                sent: Instant::now(),
                done: None,
                busy: false,
                append: None,
            });
            Browser::send_to(
                &mut write,
                json!({"type":"ws-ping", "clientRequestId": i.to_string(), "sentAt":0}),
            )
            .await;
        }
        (ordered(auth).await, ping, ordered(append).await)
    };
    let ((auth, mut ping, append), mut received) = tokio::join!(sends, pongs);
    for (i, probe) in ping.iter_mut().enumerate() {
        probe.done = received.remove(&i);
    }
    (auth, ping, append)
}

async fn ordered<T: 'static>(mut set: JoinSet<(usize, T)>) -> Vec<T> {
    let mut items = Vec::new();
    while let Some(value) = set.join_next().await {
        items.push(value.unwrap());
    }
    items.sort_unstable_by_key(|(i, _)| *i);
    items.into_iter().map(|(_, value)| value).collect()
}

struct Arrival {
    socket: Instant,
    durable: Instant,
    content: String,
    client_message_id: String,
}

fn reconcile_append(probe: &mut Probe, ordinal: u64, id: &str, arrival: Arrival) {
    assert_eq!(
        arrival.content,
        row_content(id),
        "wrong row on B's subscribed socket"
    );
    assert_eq!(
        arrival.client_message_id, id,
        "socket row differs from the committed row"
    );
    let http = probe
        .done
        .expect("an append reply supplied an ordinal but no timestamp");
    probe.done = Some(http.max(arrival.durable));
    probe.append = Some(AppendWitness {
        ordinal,
        http,
        socket: arrival.socket,
        durable: arrival.durable,
    });
}

fn verify_socket_row(
    reader: &Connection,
    view: &str,
    ordinal: u64,
    content: String,
    socket: Instant,
) -> Arrival {
    let client_message_id = reader
        .query_row(
            "SELECT client_message_id FROM transcript_rows WHERE view_id = ? AND ordinal = ?",
            (view, i64::try_from(ordinal).unwrap()),
            |row| row.get(0),
        )
        .expect("socket row was not visible from an independent SQLite connection");
    Arrival {
        socket,
        durable: Instant::now(),
        client_message_id,
        content,
    }
}

async fn receive_rows(
    browser: &mut Browser,
    reader: Connection,
    view: &str,
    mut ordinal: u64,
) -> HashMap<u64, Arrival> {
    let mut rows = HashMap::new();
    let deadline = tokio::time::Instant::now() + HOLD + SOCKET_TIMEOUT + Duration::from_secs(1);
    while rows.len() < TICKS {
        let Ok(frame) =
            tokio::time::timeout_at(deadline, browser.next_matching(&["chat-messages"])).await
        else {
            break;
        };
        let socket = Instant::now();
        if frame["chatId"] != HEALTHY_CHAT {
            continue;
        }
        assert_eq!(frame["transcriptViewId"], view);
        assert_eq!(frame["firstOrdinal"], ordinal + 1);
        for row in frame["messages"].as_array().unwrap() {
            ordinal += 1;
            assert_eq!(row["ordinal"], ordinal);
            rows.insert(
                ordinal,
                verify_socket_row(
                    &reader,
                    view,
                    ordinal,
                    row["message"]["content"].as_str().unwrap().to_owned(),
                    socket,
                ),
            );
        }
        assert_eq!(frame["lastOrdinal"], ordinal);
    }
    rows
}

#[test]
#[should_panic(expected = "socket row differs from the committed row")]
fn real_readback_rejects_a_wrong_durable_row_beneath_matching_http_and_socket_receipts() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("witness.sqlite");
    let writer = Connection::open(&path).unwrap();
    writer
        .execute_batch(
            "CREATE TABLE transcript_rows(view_id TEXT, ordinal INTEGER, client_message_id TEXT);
        INSERT INTO transcript_rows VALUES ('view', 2, 'wrong-row')",
        )
        .unwrap();
    let reader = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let start = Instant::now();
    let mut probe = Probe {
        scheduled: start,
        sent: start,
        done: Some(start),
        busy: false,
        append: None,
    };
    let arrival = verify_socket_row(
        &reader,
        "view",
        2,
        row_content("expected-row"),
        Instant::now(),
    );
    reconcile_append(&mut probe, 2, "expected-row", arrival);
}

pub(super) fn summarize(held_io: &Value) -> Value {
    let trials = held_io.as_array().unwrap();
    let mut seen = std::collections::HashSet::new();
    let kinds = trials
        .iter()
        .map(|trial| trial["kind"].as_str().unwrap())
        .filter(|kind| seen.insert(*kind));
    json!(
        kinds
            .map(|kind| {
                let cells = [true, false].map(|held| {
                    let trials: Vec<_> = trials
                        .iter()
                        .filter(|trial| trial["kind"] == kind && trial["held"] == held)
                        .collect();
                    let probes: serde_json::Map<_, _> = FAMILIES
                        .into_iter()
                        .map(|probe| {
                            let raw: Vec<_> = trials
                                .iter()
                                .flat_map(|trial| trial["probes"][probe].as_array().unwrap())
                                .collect();
                            let after: u64 = trials
                                .iter()
                                .map(|trial| {
                                    trial["counts"][probe]["afterRelease"].as_u64().unwrap()
                                })
                                .sum();
                            let before: u64 = trials
                                .iter()
                                .map(|trial| {
                                    trial["counts"][probe]["beforeRelease"].as_u64().unwrap()
                                })
                                .sum();
                            let refused = raw.iter().filter(|item| item["refused"] == true).count();
                            let timed_out =
                                raw.iter().filter(|item| item["timedOut"] == true).count();
                            let mut progress =
                                summary(raw.iter().map(|item| item["progressLatencyUs"].as_u64()));
                            let observed =
                                summary(raw.iter().map(|item| item["observedLatencyUs"].as_u64()));
                            progress["timeouts"] = json!(timed_out);
                            progress["refusals"] = json!(refused);
                            progress["beforeRelease"] = json!(before);
                            progress["afterRelease"] = json!(after);
                            progress["observedIncludingRefusals"] = observed;
                            progress["meets25MsP99"] = json!(
                                timed_out == 0
                                    && refused == 0
                                    && progress["p99Us"]
                                        .as_u64()
                                        .is_some_and(|value| value < 25_000)
                            );
                            (probe.into(), progress)
                        })
                        .collect();
                    json!({"held": held, "trials": trials.len(), "probes": probes})
                });
                json!({"kind": kind, "cells": cells})
            })
            .collect::<Vec<_>>()
    )
}
