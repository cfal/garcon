#![allow(dead_code, reason = "lifecycle leaves register against this driver")]

use std::{future::Future, path::PathBuf, pin::Pin};

use garcon_ledger::storage_gate::StorageIoHold;
use rusqlite::params;
use serde::Serialize;

use super::*;

pub(in super::super) struct TrialVariant {
    pub name: &'static str,
    pub inline_control: bool,
}

#[derive(Clone, Copy)]
pub(in super::super) struct TrialSpec {
    pub number: usize,
    pub held: bool,
    pub variant: Option<&'static str>,
    pub force_inline: bool,
}

pub(in super::super) struct CellTrial<'a> {
    pub entered: Pin<Box<dyn Future<Output = EnteredHold> + Send>>,
    pub run: Pin<Box<dyn Future<Output = CellEvidence> + 'a>>,
}

pub(in super::super) struct EnteredHold {
    pub at: Instant,
    pub release: Box<dyn FnOnce() + Send>,
}

pub(in super::super) enum CellEvidence {
    Sqlite,
    WarmWriter {
        settings: WriterSettings,
        competing_writer: Option<WarmWriterEvidence>,
    },
    BoundedScan(BoundedScanEvidence),
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(in super::super) struct WriterSettings {
    pub journal_mode: String,
    pub synchronous: i64,
    pub busy_timeout_ms: i64,
    pub auto_checkpoint_pages: i64,
}

pub(in super::super) struct WarmWriterEvidence {
    pub acquired: Instant,
    pub verified: Instant,
    pub committed_ordinal: u64,
}

pub(in super::super) struct TailPageEvidence {
    pub started: Instant,
    pub completed: Instant,
    pub entered_on_loop: bool,
    pub rows: usize,
    pub after_ordinal: u64,
    pub last_ordinal: u64,
    pub through_ordinal: u64,
}

pub(in super::super) struct BoundedScanEvidence {
    pub page: TailPageEvidence,
    pub resumed: Instant,
    pub next_page_entered: Instant,
    pub next_page_after_ordinal: u64,
    pub completed: Instant,
}

pub(in super::super) fn observe_sqlite(
    recorder: &'static Recorder,
    path: PathBuf,
    kind: IoKind,
) -> Pin<Box<dyn Future<Output = EnteredHold> + Send>> {
    let (entered, receive) = mpsc::sync_channel(1);
    recorder.arm(path, kind, entered);
    Box::pin(async move {
        EnteredHold {
            at: receive.recv_timeout(WAIT).expect("SQLite did not enter"),
            release: Box::new(|| ()),
        }
    })
}

pub(in super::super) fn wait_for_sqlite_hold(
    mut hold: StorageIoHold,
) -> Pin<Box<dyn Future<Output = EnteredHold> + Send>> {
    Box::pin(async move {
        EnteredHold {
            at: hold.entered().await.expect("SQLite hold did not enter"),
            release: Box::new(move || hold.release()),
        }
    })
}

pub(in super::super) async fn run_cell<'a>(
    gate: &Gate<'_>,
    healthy_view: &str,
    cell: &'static str,
    variants: &'static [TrialVariant],
    mut arm: impl AsyncFnMut(TrialSpec) -> CellTrial<'a>,
    mut save: impl FnMut(Value),
) {
    assert!(variants.len() <= UNLOCKED_TRIALS);
    let control = std::env::var("GARCON_GATE_LIFECYCLE_INLINE_CONTROL").ok();
    let id: String = cell
        .bytes()
        .map(|byte| {
            if byte.is_ascii_alphanumeric() {
                char::from(byte.to_ascii_lowercase())
            } else {
                '-'
            }
        })
        .collect();
    for (held, count) in [(true, HELD_TRIALS), (false, UNLOCKED_TRIALS)] {
        for number in 1..=count {
            let variant = variants.iter().cycle().nth(number - 1);
            let spec = TrialSpec {
                number,
                held,
                variant: variant.map(|variant| variant.name),
                force_inline: held
                    && control.as_deref() == Some(cell)
                    && variant.is_none_or(|variant| variant.inline_control),
            };
            let CellTrial { entered, run } = arm(spec).await;
            assert!(
                gate.recorder.take_io().is_empty(),
                "unconsumed storage hold receipt"
            );
            gate.recorder.take_slow_opens();
            gate.logs.0.lock().unwrap().clear();
            let prefix = format!("lifecycle-{id}-{held}-{number}");
            let b_ordinal = gate.store.high_watermark(HEALTHY_CHAT).unwrap().ordinal;
            let (ready, prepared) = oneshot::channel();
            let client = gate.client.clone();
            let view = healthy_view.to_owned();
            let db = gate.database(HEALTHY_CHAT);
            let driver = tokio::spawn(on_driver(async move {
                measure(client, view, db, b_ordinal, prefix, entered, ready).await
            }));
            timeout(WAIT, prepared)
                .await
                .expect("cell driver did not prepare sockets")
                .unwrap();
            let evidence = timeout(WAIT, run)
                .await
                .expect("cell operation did not settle");
            let result = timeout(WAIT, driver)
                .await
                .expect("cell probe driver did not settle")
                .unwrap();
            save(result.receipt(gate, cell, spec, evidence));
        }
    }
}

struct ResultSet {
    entered: Instant,
    released: Instant,
    unlocked: Instant,
    auth: Vec<Probe>,
    ping: Vec<Probe>,
    append: Vec<(Probe, Option<AppendWitness>)>,
}

#[derive(Clone, Copy)]
struct AppendWitness {
    ordinal: u64,
    http: Instant,
    socket: Instant,
    durable: Instant,
}

async fn measure(
    client: Client,
    view: String,
    db: PathBuf,
    ordinal: u64,
    prefix: String,
    entered: impl Future<Output = EnteredHold>,
    ready: oneshot::Sender<()>,
) -> ResultSet {
    let mut subscriber = client.subscribe(HEALTHY_CHAT, &view, ordinal).await;
    let (read, write) = client.socket().await.into_stream().into_split();
    let db = Connection::open_with_flags(db, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    ready.send(()).unwrap();
    let EnteredHold { at, release } = timeout(WAIT, entered)
        .await
        .expect("cell never entered its hold");
    let release_at = async {
        tokio::time::sleep_until(tokio::time::Instant::from_std(at + HOLD)).await;
        let released = Instant::now();
        release();
        (released, Instant::now())
    };
    let durable_view = view.clone();
    let receive =
        receive_rows(&mut subscriber, &view, ordinal, move |_, ordinal, _| {
            let durable_id: String = db.query_row(
            "SELECT client_message_id FROM transcript_rows WHERE view_id = ? AND ordinal = ?",
            params![&durable_view, i64::try_from(ordinal).unwrap()], |row| row.get(0),
        ).expect("socket row was not visible on the independent SQLite connection");
            (durable_id, Instant::now())
        });
    let ((auth, ping, answers), mut arrivals, (released, unlocked)) = tokio::join!(
        run_probes(&client, &view, &prefix, at, read, write),
        receive,
        release_at
    );
    let append = answers
        .into_iter()
        .map(|(mut probe, answer)| {
            let witness = answer.and_then(|(ordinal, id)| {
                let (socket, content, (durable_id, durable)) = arrivals.remove(&ordinal)?;
                assert_eq!(
                    durable_id, id,
                    "independent SQLite row differs from the HTTP append"
                );
                assert_eq!(
                    content,
                    row_content(&id),
                    "subscribed socket row differs from the HTTP append"
                );
                Some(AppendWitness {
                    ordinal,
                    http: probe.done.unwrap(),
                    socket,
                    durable,
                })
            });
            if !probe.busy {
                probe.done = witness.map(|row| row.http.max(row.durable));
            }
            (probe, witness)
        })
        .collect();
    ResultSet {
        entered: at,
        released,
        unlocked,
        auth,
        ping,
        append,
    }
}

impl ResultSet {
    fn receipt(
        self,
        gate: &Gate<'_>,
        cell: &str,
        trial: TrialSpec,
        evidence: CellEvidence,
    ) -> Value {
        let at = |instant| gate.recorder.micros(instant);
        let released = at(self.released);
        let serialize = |probe: Probe, append: Option<AppendWitness>| {
            let scheduled = at(probe.scheduled);
            let done = probe.done.map(at);
            let observed = done
                .map(|completion| completion - scheduled)
                .filter(|latency| *latency <= elapsed_us(SOCKET_TIMEOUT));
            json!({"scheduledUs": scheduled, "sentUs": at(probe.sent), "completedUs": done,
                "progressLatencyUs": observed.filter(|_| !probe.busy), "observedLatencyUs": observed,
                "timedOut": observed.is_none() && !probe.busy, "refused": probe.busy,
                "appendWitness": append.map(|row| json!({"ordinal": row.ordinal, "httpUs": at(row.http),
                    "socketUs": at(row.socket), "durableUs": at(row.durable)}))})
        };
        let auth: Vec<_> = self
            .auth
            .into_iter()
            .map(|probe| serialize(probe, None))
            .collect();
        let ping: Vec<_> = self
            .ping
            .into_iter()
            .map(|probe| serialize(probe, None))
            .collect();
        let append: Vec<_> = self
            .append
            .into_iter()
            .map(|(probe, row)| serialize(probe, row))
            .collect();
        let counts = |probes: &[Value]| {
            let before = probes
                .iter()
                .filter(|probe| {
                    probe["progressLatencyUs"].is_number()
                        && probe["completedUs"].as_u64().unwrap() < released
                })
                .count();
            let progress = probes
                .iter()
                .filter(|probe| probe["progressLatencyUs"].is_number())
                .count();
            json!({"beforeRelease": before, "afterRelease": progress - before,
                "refusals": probes.iter().filter(|probe| probe["refused"] == true).count(),
                "timeouts": probes.iter().filter(|probe| probe["timedOut"] == true).count()})
        };
        let stalls: Vec<_> = gate
            .logs
            .0
            .lock()
            .unwrap()
            .drain(..)
            .map(|(when, line)| json!({"atUs": at(when), "line": line}))
            .collect();
        let mut report = json!({"kind": cell, "variant": trial.variant, "held": trial.held, "trial": trial.number,
            "enteredUs": at(self.entered), "releasedUs": released, "unlockCompletedUs": at(self.unlocked),
            "stalls": stalls, "slowOpenPhases": gate.recorder.take_slow_opens(),
            "counts": {"auth": counts(&auth), "ping": counts(&ping), "append": counts(&append)},
            "probes": {"auth": auth, "ping": ping, "append": append}});
        let receipts = gate.recorder.take_io();
        match evidence {
            CellEvidence::BoundedScan(scan) => {
                assert!(
                    receipts.is_empty(),
                    "between-page hold was reported as SQLite I/O"
                );
                report["boundedScan"] = json!({"kind": "between-pages", "success": true, "enteredUs": at(self.entered),
                    "completedUs": at(scan.completed), "resumedUs": at(scan.resumed), "nextPageEnteredUs": at(scan.next_page_entered),
                    "nextPageAfterOrdinal": scan.next_page_after_ordinal, "page": {"startedUs": at(scan.page.started),
                    "completedUs": at(scan.page.completed), "enteredOnLoop": scan.page.entered_on_loop, "rows": scan.page.rows,
                    "afterOrdinal": scan.page.after_ordinal, "lastOrdinal": scan.page.last_ordinal, "throughOrdinal": scan.page.through_ordinal}});
            }
            evidence => {
                let [receipt] = receipts.as_slice() else {
                    panic!("expected exactly one SQLite hold receipt for {cell}")
                };
                assert_eq!(
                    receipt.entered_us,
                    at(self.entered),
                    "hold and SQLite receipt differ for {cell}"
                );
                let mut sqlite = serde_json::to_value(receipt).unwrap();
                sqlite["forcedInline"] = json!(trial.force_inline);
                report["sqlite"] = sqlite;
                if let CellEvidence::WarmWriter {
                    settings,
                    competing_writer,
                } = evidence
                {
                    report["writerSettings"] = json!(settings);
                    report["warmWriterLock"] = json!(competing_writer.map(|lock| json!({"mode": "begin_immediate",
                        "acquiredUs": at(lock.acquired), "verifiedUs": at(lock.verified), "committedOrdinal": lock.committed_ordinal})));
                }
            }
        }
        report
    }
}

#[tokio::test]
#[ignore = "runs the timed loopback cell driver in isolation"]
async fn captures_real_probe_stages_for_a_physical_close_cell() {
    use garcon_ledger::{
        connection_entry::ConnectionCloseAttempt,
        connection_setup::{LedgerSynchronous, close_connection, open_connection},
        storage_gate::hold_io_for_test,
    };

    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let recorder = Recorder::install();
            let _loop_marker = recorder.mark_controller_loop();
            let logs = Logs::default();
            let mut config = config(root.path());
            config.project_base_path = root.path().to_str().unwrap().into();
            let local = Local::new(
                config.project_base_path.clone(),
                &Rc::new(Provider::default()),
            );
            let controller = Controller::start_with_resources(
                config,
                async move |_| Ok(Some(Rc::new(local) as Rc<dyn ExecutionRuntimeApi>)),
                ControllerResources::default(),
                Rc::new(logs.clone()),
                bind_listener,
            )
            .await
            .unwrap();
            let commands = &controller.chats().execution.start_commands;
            let gate = Gate {
                controller: &controller,
                root: root.path(),
                client: Client::register(controller.address).await,
                logs,
                recorder,
                store: commands.transcript_store.clone(),
                ledger: commands.transcript_service.clone(),
            };
            let healthy = gate.seed(HEALTHY_CHAT).await;
            let mut trials = Vec::new();
            run_cell(
                &gate,
                healthy.as_str(),
                "Explicit last close",
                &[],
                async |trial| {
                    let db = open_connection(
                        root.path().to_str().unwrap(),
                        "1111111111111091",
                        LedgerSynchronous::Normal,
                        &Default::default(),
                    )
                    .unwrap();
                    let path = PathBuf::from(db.db.path().unwrap());
                    let entered = if trial.held {
                        wait_for_sqlite_hold(hold_io_for_test(IoKind::PhysicalClose, path).unwrap())
                    } else {
                        observe_sqlite(recorder, path, IoKind::PhysicalClose)
                    };
                    CellTrial {
                        entered,
                        run: Box::pin(async move {
                            assert!(
                                tokio::task::spawn_blocking(move || matches!(
                                    close_connection(db),
                                    ConnectionCloseAttempt::Closed {
                                        checkpoint_failure: None
                                    }
                                ))
                                .await
                                .unwrap()
                            );
                            CellEvidence::Sqlite
                        }),
                    }
                },
                |trial| trials.push(trial),
            )
            .await;
            assert_eq!(trials.len(), HELD_TRIALS + UNLOCKED_TRIALS);
            for trial in &trials {
                assert_eq!(trial["sqlite"]["kind"], "physical_close");
                assert_eq!(trial["sqlite"]["enteredOnLoop"], false);
                for family in FAMILIES {
                    assert_eq!(trial["probes"][family].as_array().unwrap().len(), TICKS);
                    assert!(trial["counts"][family]["beforeRelease"].as_u64().unwrap() > 0);
                    assert_eq!(trial["counts"][family]["timeouts"], 0);
                    assert_eq!(trial["counts"][family]["refusals"], 0);
                }
                for append in trial["probes"]["append"].as_array().unwrap() {
                    let row = &append["appendWitness"];
                    assert!(row["ordinal"].as_u64().is_some());
                    let (http, durable) = (
                        row["httpUs"].as_u64().unwrap(),
                        row["durableUs"].as_u64().unwrap(),
                    );
                    assert_eq!(append["completedUs"], http.max(durable));
                }
            }
            let trials = json!(trials);
            let summaries = summarize(&trials);
            assert_eq!(summaries[0]["cells"][0]["trials"], HELD_TRIALS);
            assert_eq!(summaries[0]["cells"][1]["trials"], UNLOCKED_TRIALS);
            controller.shutdown().await.unwrap();
        })
        .await;
}
