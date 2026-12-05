use std::sync::mpsc;

use garcon_ledger::storage_gate::IoKind;
use rusqlite::{Connection, OpenFlags};

use super::{
    held::{CellEvidence, CellTrial, EnteredHold, WarmWriterEvidence, WriterSettings, run_cell},
    lifecycle_report::LifecycleCapture,
    wire::verify_rows,
    *,
};

const CELL: &str = "warm_writer";
const APPEND_ID: &str = "held-warm-append-a";

#[allow(dead_code, reason = "registered by the cumulative lifecycle capture")]
pub(super) async fn capture(gate: &Gate<'_>, healthy_view: &str, capture: &mut LifecycleCapture) {
    run(gate, healthy_view, |trial| capture.save_trial(trial)).await;
}

async fn run(gate: &Gate<'_>, healthy_view: &str, save: impl FnMut(Value)) {
    assert!(gate.store.uses_managed_residency());
    run_cell(
        gate,
        healthy_view,
        CELL,
        &[],
        async |trial| {
            assert!(!trial.force_inline, "the stock writer already runs inline");
            let chat = format!(
                "{:016}",
                2_111_111_111_119_000u64 + u64::from(trial.held) * 20 + trial.number as u64,
            );
            let view = gate.seed(&chat).await;
            let key = gate.store.capture_chat_key(&chat).unwrap();
            let pin = gate.store.pin_installed(&key).unwrap();
            assert_eq!(gate.store.high_watermark(&chat).unwrap().ordinal, 1);
            let settings = gate
                .store
                .with_storage_gate_connection(&chat, |db| {
                    let integer = |sql| db.query_row(sql, [], |row| row.get(0));
                    Ok(WriterSettings {
                        journal_mode: db.query_row("PRAGMA journal_mode", [], |row| row.get(0))?,
                        synchronous: integer("PRAGMA synchronous")?,
                        busy_timeout_ms: integer("PRAGMA busy_timeout")?,
                        auto_checkpoint_pages: integer("PRAGMA wal_autocheckpoint")?,
                    })
                })
                .unwrap();
            assert_eq!(settings.journal_mode, "wal");
            assert_eq!(settings.synchronous, 1);
            assert_eq!(settings.busy_timeout_ms, 5_000);
            assert_eq!(settings.auto_checkpoint_pages, 1_000);

            let path = gate.database(&chat);
            let locked = if trial.held {
                let path = path.clone();
                let view = view.clone();
                Some(
                    tokio::task::spawn_blocking(move || {
                        let db =
                            Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE)
                                .unwrap();
                        db.execute_batch("BEGIN IMMEDIATE").unwrap();
                        let acquired = Instant::now();
                        assert_prefix(&db, view.as_str());
                        (db, acquired)
                    })
                    .await
                    .unwrap(),
                )
            } else {
                None
            };
            let acquired = locked.as_ref().map(|(_, acquired)| *acquired);
            let (enter, entered) = mpsc::sync_channel(1);
            gate.recorder.arm(path.clone(), IoKind::WarmWriter, enter);
            let held_view = view.clone();
            CellTrial {
                entered: Box::pin(async move {
                    let at = entered
                        .recv_timeout(WAIT)
                        .expect("A did not enter its warm append");
                    assert!(acquired.is_none_or(|acquired| acquired <= at));
                    EnteredHold {
                        at,
                        release: Box::new(move || {
                            if let Some((db, _)) = locked {
                                assert_prefix(&db, held_view.as_str());
                                db.execute_batch("ROLLBACK").unwrap();
                                db.close().unwrap();
                            }
                        }),
                    }
                }),
                run: Box::pin(async move {
                    let ordinal = gate.client.append(&chat, view.as_str(), APPEND_ID).await;
                    assert_eq!(ordinal, 2);
                    assert_eq!(gate.store.high_watermark(&chat).unwrap().ordinal, ordinal);
                    drop(pin);
                    let verified = tokio::task::spawn_blocking(move || {
                        let db =
                            Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
                                .unwrap();
                        verify_rows(&db, view.as_str(), &[(ordinal, APPEND_ID.into())]);
                        db.close().unwrap();
                        Instant::now()
                    })
                    .await
                    .unwrap();
                    CellEvidence::WarmWriter {
                        settings,
                        competing_writer: acquired.map(|acquired| WarmWriterEvidence {
                            acquired,
                            verified,
                            committed_ordinal: ordinal,
                        }),
                    }
                }),
            }
        },
        save,
    )
    .await;
}

fn assert_prefix(db: &Connection, view: &str) {
    let seen: i64 = db
        .query_row(
            "SELECT count(*) FROM transcript_rows WHERE view_id = ?",
            [view],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(seen, 1, "the competing transaction saw the new WAL frame");
}

#[tokio::test]
#[ignore = "opt-in stock warm writer qualification"]
async fn stock_warm_writer_blocks_serving_then_recovers() {
    use super::physical_lifecycle::{serving_gate, start_managed_controller};

    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let _marker = Recorder::shared().mark_controller_loop();
            let controller = start_managed_controller(root.path(), 10).await;
            let gate = serving_gate(&controller, root.path()).await;
            let view = gate.seed(HEALTHY_CHAT).await;
            let mut trials = Vec::new();
            run(&gate, view.as_str(), |trial| trials.push(trial)).await;
            controller.shutdown().await.unwrap();

            assert_eq!(
                trials.iter().filter(|trial| trial["held"] == true).count(),
                10
            );
            assert_eq!(
                trials.iter().filter(|trial| trial["held"] == false).count(),
                3
            );
            for trial in trials {
                let held = trial["held"].as_bool().unwrap();
                let sqlite = &trial["sqlite"];
                assert_eq!(sqlite["kind"], CELL);
                assert_eq!(sqlite["enteredOnLoop"], true);
                assert_eq!(sqlite["forcedInline"], false);
                assert_eq!(sqlite["success"], true);
                let entered = trial["enteredUs"].as_u64().unwrap();
                let released = trial["releasedUs"].as_u64().unwrap();
                let completed = sqlite["completedUs"].as_u64().unwrap();
                if held {
                    let lock = &trial["warmWriterLock"];
                    assert_eq!(lock["mode"], "begin_immediate");
                    assert!(lock["acquiredUs"].as_u64().unwrap() <= entered);
                    assert!(completed >= released);
                    assert!(lock["verifiedUs"].as_u64().unwrap() >= completed);
                    assert_eq!(lock["committedOrdinal"], 2);
                } else {
                    assert!(trial["warmWriterLock"].is_null());
                    assert!(
                        completed < released,
                        "unlocked SQLite did not settle promptly"
                    );
                }
                let mut worst = 0;
                for family in ["auth", "ping", "append"] {
                    let counts = &trial["counts"][family];
                    assert_eq!(counts["refusals"], 0, "{family}: {counts}");
                    assert_eq!(counts["timeouts"], 0, "{family}: {counts}");
                    assert_eq!(counts["beforeRelease"], if held { 0 } else { 24 });
                    assert_eq!(counts["afterRelease"], if held { 24 } else { 0 });
                    let samples = trial["probes"][family].as_array().unwrap();
                    assert_eq!(samples.len(), 24);
                    if !held {
                        for sample in samples {
                            worst = worst.max(sample["progressLatencyUs"].as_u64().unwrap());
                        }
                    }
                }
                if !held {
                    assert!(worst < 25_000, "unlocked probe took {worst} us");
                }
                eprintln!(
                    "held={held} trial={} counts={} unlocked_max_us={worst}",
                    trial["trial"], trial["counts"]
                );
            }
        })
        .await;
}
