use std::{collections::HashMap, sync::mpsc, time::Instant};

use garcon_ledger::storage_gate::IoKind;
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
    first: Instant,
    auth: Vec<Probe>,
    ping: Vec<Probe>,
    append: Vec<Probe>,
}

pub(super) async fn run(gate: &Gate<'_>, view: &str, mut save: impl FnMut(Value)) {
    for (group, kind) in [IoKind::ColdOpen, IoKind::FullCheckpoint]
        .into_iter()
        .enumerate()
    {
        for number in 0..HELD_TRIALS + UNLOCKED_TRIALS {
            let held = number < HELD_TRIALS;
            let chat = format!(
                "{:016}",
                1_111_111_111_120_000_u64 + SEED + (group * 100 + number) as u64
            );
            let a_view = gate.seed(&chat).await;
            let a_db = gate.database(&chat);
            let b_db = gate.database(HEALTHY_CHAT);
            let b_ordinal = gate.store.high_watermark(HEALTHY_CHAT).unwrap().ordinal;
            if kind == IoKind::ColdOpen {
                gate.store.close_chat(&chat).unwrap();
            } else {
                gate.store.checkpoint_for_handoff(&chat).unwrap();
            }
            let (ready, prepared) = oneshot::channel();
            let (enter, entered) = mpsc::sync_channel(1);
            let (start, started) = oneshot::channel();
            gate.recorder.take_slow_opens();
            gate.logs.0.lock().unwrap().clear();
            gate.recorder.arm(a_db.clone(), kind, enter);
            let holder = thread::spawn(move || {
                let holder = held.then(|| acquire(&a_db, kind));
                ready.send(()).unwrap();
                let at = entered
                    .recv_timeout(WAIT)
                    .expect("A never reached its ledger pragma");
                start.send(at).unwrap();
                thread::sleep((at + HOLD).saturating_duration_since(Instant::now()));
                if let Some(holder) = &holder {
                    let pinned: i64 = holder
                        .query_row("SELECT count(*) FROM transcript_rows", [], |row| row.get(0))
                        .unwrap();
                    assert_eq!(pinned, 1, "the held transaction saw the new WAL frame");
                }
                let release = Instant::now();
                if let Some(holder) = holder {
                    holder.close().unwrap();
                }
                (release, Instant::now())
            });
            let client = gate.client.clone();
            let driver_view = view.to_owned();
            let prefix = format!("held-{group}-{number}");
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
                                assert_eq!(
                                    arrival.content,
                                    row_content(&id),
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
                            } else {
                                probe.done = None;
                            }
                        }
                        probe
                    })
                    .collect();
                let (release, unlocked) = holder.join().unwrap();
                HeldResult {
                    release,
                    unlocked,
                    first,
                    auth,
                    ping,
                    append,
                }
            }));
            timeout(WAIT, prepared).await.unwrap().unwrap();
            timeout(WAIT, sockets_prepared).await.unwrap().unwrap();
            let response = match kind {
                IoKind::ColdOpen => {
                    gate.client
                        .request(
                            "GET",
                            &format!(
                                "chats/messages?chatId={chat}&transcriptViewId={}&limit=1",
                                a_view.as_str(),
                            ),
                            Value::Null,
                        )
                        .await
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
                    })).await
                }
            };
            if kind == IoKind::ColdOpen {
                assert_eq!(response["lastOrdinal"], 1);
                assert_eq!(response["transcriptViewId"], a_view.as_str());
            } else {
                assert!(
                    gate.store.high_watermark(&chat).unwrap().ordinal > 2,
                    "handoff did not append its boundary"
                );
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
            let stalls: Vec<_> = gate
                .logs
                .0
                .lock()
                .unwrap()
                .drain(..)
                .map(|(at, line)| json!({"atUs": gate.recorder.micros(at), "line": line}))
                .collect();
            let open_timings = gate.recorder.take_slow_opens();
            save(json!({
                "kind": kind, "held": held, "trial": if held {number + 1} else {number + 1 - HELD_TRIALS},
                "enteredUs": start_us, "releasedUs": release_us, "unlockCompletedUs": gate.recorder.micros(result.unlocked), "sqlite": receipt,
                "slowOpenPhases": open_timings, "stalls": stalls,
                "counts": {"auth": counts(&auth), "ping": counts(&ping), "append": counts(&append)},
                "probes": {"auth": auth, "ping": ping, "append": append},
            }));
        }
    }
}

fn acquire(path: &Path, kind: IoKind) -> Connection {
    let db = Connection::open(path).unwrap();
    let begin = match kind {
        IoKind::ColdOpen => "PRAGMA locking_mode = EXCLUSIVE",
        IoKind::FullCheckpoint => "BEGIN",
    };
    db.execute_batch(begin).unwrap();
    let seen: i64 = db
        .query_row("SELECT count(*) FROM transcript_rows", [], |row| row.get(0))
        .unwrap();
    assert_eq!(seen, 1);
    db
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
            let client_message_id = reader.query_row(
                "SELECT client_message_id FROM transcript_rows WHERE view_id = ? AND ordinal = ?",
                (view, i64::try_from(ordinal).unwrap()), |row| row.get(0),
            ).expect("socket row was not visible from an independent SQLite connection");
            rows.insert(
                ordinal,
                Arrival {
                    socket,
                    durable: Instant::now(),
                    client_message_id,
                    content: row["message"]["content"].as_str().unwrap().to_owned(),
                },
            );
        }
        assert_eq!(frame["lastOrdinal"], ordinal);
    }
    rows
}

pub(super) fn summarize(held_io: &Value) -> Value {
    let trials = held_io.as_array().unwrap();
    json!(["cold_open", "full_checkpoint"].map(|kind| {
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
                        .map(|trial| trial["counts"][probe]["afterRelease"].as_u64().unwrap())
                        .sum();
                    let before: u64 = trials
                        .iter()
                        .map(|trial| trial["counts"][probe]["beforeRelease"].as_u64().unwrap())
                        .sum();
                    let refused = raw.iter().filter(|item| item["refused"] == true).count();
                    let timed_out = raw.iter().filter(|item| item["timedOut"] == true).count();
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
    }))
}
