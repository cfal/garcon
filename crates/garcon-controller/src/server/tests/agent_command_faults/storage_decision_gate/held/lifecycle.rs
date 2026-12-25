use std::{future::Future, path::PathBuf, pin::Pin};

use garcon_ledger::storage_gate::{IoReceipt, StorageIoHold};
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
    pub release: Box<dyn FnOnce() -> Instant + Send>,
    pub release_on_settlement: Option<Pin<Box<dyn Future<Output = Instant> + Send>>>,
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
    pub unlocked: Instant,
    pub verified: Instant,
    pub committed_ordinal: u64,
    pub refused_and_read_at: Option<Instant>,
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
    recorder: &Recorder,
    path: PathBuf,
    kind: IoKind,
) -> Pin<Box<dyn Future<Output = EnteredHold> + Send>> {
    let (entered, receive) = mpsc::sync_channel(1);
    recorder.observe_next_io(path, kind, entered);
    Box::pin(async move {
        EnteredHold {
            at: receive.recv_timeout(WAIT).expect("SQLite did not enter"),
            release: Box::new(Instant::now),
            release_on_settlement: None,
        }
    })
}

pub(in super::super) fn wait_for_sqlite_hold(
    mut hold: StorageIoHold,
) -> Pin<Box<dyn Future<Output = EnteredHold> + Send>> {
    Box::pin(async move {
        EnteredHold {
            at: hold.entered().await.expect("SQLite hold did not enter"),
            release: Box::new(move || {
                let released = Instant::now();
                hold.release();
                released
            }),
            release_on_settlement: None,
        }
    })
}

async fn healthy_high_watermark(store: &Rc<TranscriptLedgerStore>) -> u64 {
    let _pin = {
        let key = store.capture_chat_key(HEALTHY_CHAT).unwrap();
        store
            .probe_existing_pinned(&key)
            .await
            .unwrap()
            .expect("healthy ledger disappeared")
    };
    store.high_watermark(HEALTHY_CHAT).unwrap().ordinal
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
            let b_ordinal = healthy_high_watermark(&gate.store).await;
            let CellTrial { entered, run } = arm(spec).await;
            assert!(
                gate.recorder.take_io().is_empty(),
                "unconsumed storage hold receipt"
            );
            gate.recorder.take_slow_opens();
            gate.logs.0.lock().unwrap().clear();
            let prefix = format!("lifecycle-{id}-{held}-{number}");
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

async fn drain_managed_fixture(store: Rc<TranscriptLedgerStore>, root: &Path, chat: &str) {
    let wal = root.join(chat).join("ledger-v4.sqlite-wal");
    assert!(wal.try_exists().unwrap(), "fixture writer was not open");
    let ledger = TranscriptLedgerService::new(store, Default::default());
    timeout(WAIT, ledger.drain_managed_for_shutdown())
        .await
        .expect("managed fixture drain did not settle")
        .unwrap();
    assert!(!wal.try_exists().unwrap(), "fixture writer did not close");
}

#[tokio::test]
async fn healthy_watermark_releases_the_managed_pin_before_the_trial() {
    LocalSet::new()
        .run_until(async {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path().to_str().unwrap();
            let store =
                Rc::new(TranscriptLedgerStore::new_managed(root, Default::default()).unwrap());
            let key = store.register_chat_key(HEALTHY_CHAT).unwrap();
            let pin = store.ensure_open_pinned(&key).await.unwrap();
            store
                .initialize_current_view(
                    HEALTHY_CHAT,
                    InitializeViewInput {
                        view_id: None,
                        content_start_ordinal: 1,
                        rows: &[LedgerRowDraft {
                            at: AT.into(),
                            provider_meta: None,
                            data: LedgerRowData::Session { detail: session() },
                        }],
                    },
                )
                .unwrap();
            drop(pin);
            assert!(store.high_watermark(HEALTHY_CHAT).is_err());
            assert_eq!(healthy_high_watermark(&store).await, 1);
            assert!(
                store.high_watermark(HEALTHY_CHAT).is_err(),
                "driver leaked a managed pin"
            );
            drain_managed_fixture(store, dir.path(), HEALTHY_CHAT).await;
        })
        .await;
}

struct ResultSet {
    entered: Instant,
    released: Instant,
    unlocked: Instant,
    auth: Vec<Probe>,
    ping: Vec<Probe>,
    append: Vec<Probe>,
}

fn sqlite_hold_receipt(
    receipts: &[IoReceipt],
    cell: &str,
    trial: TrialSpec,
    entered: u64,
    released: u64,
) -> Value {
    let [receipt] = receipts else {
        panic!("expected exactly one SQLite hold receipt for {cell}")
    };
    assert_eq!(
        receipt.entered_us, entered,
        "hold and SQLite receipt differ for {cell}"
    );
    let live_reader = trial.variant == Some("live-reader")
        && matches!(cell, "Delete and recreate" | "Handoff FULL");
    if cell == "last_run_outcome" || live_reader {
        assert_eq!(
            receipt.kind,
            IoKind::ActivityBetweenPages,
            "wrong live-reader hold for {cell}"
        );
        assert!(
            receipt.success
                && receipt.entered_on_loop == trial.force_inline
                && (!live_reader || !trial.force_inline),
            "{cell} did not witness the live reader on its blocking worker"
        );
        assert!(
            receipt.completed_us >= if trial.held { released } else { entered },
            "{cell} joined the activity reader before releasing its hold"
        );
    }
    let mut sqlite = serde_json::to_value(receipt).unwrap();
    sqlite["forcedInline"] = json!(trial.force_inline);
    sqlite
}

#[tokio::test]
async fn live_activity_reader_receipt_covers_physical_join() {
    use garcon_base::panic_containment::test_fault;
    use garcon_ledger::{contracts::LedgerNoticeDetail, fault_points};

    LocalSet::new()
        .run_until(async {
            let dir = tempfile::tempdir().unwrap();
            let recorder = Recorder::install(dir.path());
            let _loop_marker = recorder.mark_controller_loop();
            let store = Rc::new(
                TranscriptLedgerStore::new_managed(
                    dir.path().to_str().unwrap(),
                    Default::default(),
                )
                .unwrap(),
            );
            let chat = "synthetic-activity";
            let key = store.register_chat_key(chat).unwrap();
            let pin = store.ensure_open_pinned(&key).await.unwrap();
            let row = LedgerRowDraft {
                at: AT.into(),
                provider_meta: None,
                data: LedgerRowData::Notice {
                    message: "Synthetic notice".into(),
                    detail: LedgerNoticeDetail::Other(json!({}).into()),
                },
            };
            let view = store
                .initialize_current_view(
                    chat,
                    InitializeViewInput {
                        view_id: None,
                        content_start_ordinal: 1,
                        rows: &vec![row; 257],
                    },
                )
                .unwrap()
                .view_id;
            let mut hold = store
                .hold_next_activity_between_pages_for_test(chat)
                .unwrap();
            let mut held_after_release = test_fault::hold(
                fault_points::ACTIVITY_BETWEEN_PAGES,
                &store.ledger_directory_for_test(chat),
            );

            let mut read = std::pin::pin!(store.last_run_outcome(chat, &view));
            let entered = tokio::select! {
                at = timeout(WAIT, hold.entered()) => at.unwrap().unwrap(),
                _ = &mut read => panic!("reader settled before entering its shared page hold"),
            };
            let mut retire = std::pin::pin!(store.retire_activity_readers(chat));
            assert!(futures::poll!(retire.as_mut()).is_pending());
            let released = Instant::now();
            hold.release();
            timeout(WAIT, held_after_release.entered()).await.unwrap();
            assert!(
                recorder.take_io().is_empty(),
                "releasing the page hold reported a physical join"
            );
            assert!(
                futures::poll!(retire.as_mut()).is_pending(),
                "retirement returned while the worker was still live"
            );

            let join_allowed = Instant::now();
            held_after_release.release();
            let retired = timeout(WAIT, retire).await.unwrap();
            let receipts = recorder.take_io();
            let trial = TrialSpec {
                number: 1,
                held: true,
                variant: Some("live-reader"),
                force_inline: false,
            };
            for cell in ["Delete and recreate", "Handoff FULL"] {
                let sqlite = sqlite_hold_receipt(
                    &receipts,
                    cell,
                    trial,
                    recorder.micros(entered),
                    recorder.micros(released),
                );
                assert_eq!(sqlite["kind"], "activity_between_pages");
                assert!(sqlite["completedUs"].as_u64().unwrap() >= recorder.micros(join_allowed));
            }
            assert_eq!(
                read.await.unwrap_err().to_string(),
                "Ledger activity read was retired"
            );
            drop(retired);
            drop(pin);
            drain_managed_fixture(store.clone(), dir.path(), chat).await;
        })
        .await;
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
    garcon_ledger::ledger_inspection::attach_tail_rows(&db).unwrap();
    ready.send(()).unwrap();
    let EnteredHold {
        at,
        release,
        release_on_settlement,
    } = timeout(WAIT, entered)
        .await
        .expect("cell never entered its hold");
    let release_at = async {
        let released = if let Some(settled) = release_on_settlement {
            let mut settled = settled;
            timeout(WAIT, async {
                tokio::select! {
                    () = tokio::time::sleep_until(tokio::time::Instant::from_std(at + HOLD)) => settled.await,
                    released = &mut settled => released,
                }
            })
            .await
            .expect("cell operation did not release its hold")
        } else {
            tokio::time::sleep_until(tokio::time::Instant::from_std(at + HOLD)).await;
            release()
        };
        (released, Instant::now())
    };
    let receive = receive_rows(&mut subscriber, db, &view, ordinal);
    let ((auth, ping, answers), mut arrivals, (released, unlocked)) = tokio::join!(
        run_probes(&client, &view, &prefix, at, read, write),
        receive,
        release_at
    );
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
        let serialize = |probes: Vec<Probe>| {
            probes
                .into_iter()
                .map(|probe| probe.receipt(&gate.recorder))
                .collect::<Vec<_>>()
        };
        let auth = serialize(self.auth);
        let ping = serialize(self.ping);
        let append = serialize(self.append);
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
                report["sqlite"] =
                    sqlite_hold_receipt(&receipts, cell, trial, at(self.entered), released);
                if let CellEvidence::WarmWriter {
                    settings,
                    competing_writer,
                } = evidence
                {
                    report["writerSettings"] = json!(settings);
                    if let Some(lock) = competing_writer {
                        assert!(self.released <= lock.unlocked && lock.unlocked <= self.unlocked);
                        assert!(lock.verified >= lock.unlocked);
                        report["unlockCompletedUs"] = json!(at(lock.unlocked));
                        let mut witness = json!({"mode": "begin_immediate", "acquiredUs": at(lock.acquired),
                            "verifiedUs": at(lock.verified), "committedOrdinal": lock.committed_ordinal, "status": 200});
                        if let Some(refused_and_read_at) = lock.refused_and_read_at {
                            assert!(
                                refused_and_read_at < self.released,
                                "A did not refuse the write and read the prior row before release"
                            );
                            witness["status"] = json!(422);
                            witness["errorCode"] = json!("TRANSCRIPT_UNAVAILABLE");
                            witness["priorRowsReadable"] = json!(true);
                        }
                        report["warmWriterLock"] = witness;
                    } else {
                        report["warmWriterLock"] = Value::Null;
                    }
                    let sqlite = &report["sqlite"];
                    assert_eq!(sqlite["kind"], "warm_writer");
                    assert_eq!(sqlite["enteredOnLoop"], true);
                    assert_eq!(sqlite["success"], !trial.held || trial.force_inline);
                    let completed = sqlite["completedUs"].as_u64().unwrap();
                    if trial.force_inline {
                        assert!(
                            completed >= released,
                            "the inverse warm writer completed before release"
                        );
                    } else {
                        assert!(
                            completed < released,
                            "the warm writer did not complete before release"
                        );
                    }
                }
            }
        }
        report
    }
}
