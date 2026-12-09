use std::{collections::HashMap, sync::mpsc, time::Instant};

mod lifecycle;
pub(super) use lifecycle::{
    BoundedScanEvidence, CellEvidence, CellTrial, EnteredHold, TailPageEvidence, TrialSpec,
    TrialVariant, WarmWriterEvidence, WriterSettings, observe_sqlite, run_cell,
    wait_for_sqlite_hold,
};

use garcon_ledger::storage_gate::IoKind;
use rusqlite::{Connection, OpenFlags};
use tokio::task::JoinSet;

use super::{super::transcript_publication::Browser, wire::row_content, *};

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
