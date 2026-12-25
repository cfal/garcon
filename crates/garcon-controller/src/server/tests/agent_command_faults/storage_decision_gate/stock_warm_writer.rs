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
const FENCED_APPEND_ID: &str = "warm-append-after-unlock";

pub(super) async fn capture(gate: &Gate<'_>, healthy_view: &str, capture: &mut LifecycleCapture) {
    run(gate, healthy_view, |trial| capture.save_trial(trial)).await;
}

async fn run(gate: &Gate<'_>, healthy_view: &str, save: impl FnMut(Value)) {
    run_cell(
        gate,
        healthy_view,
        CELL,
        &[],
        async |trial| {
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
                    if trial.force_inline {
                        db.execute_batch("PRAGMA busy_timeout = 5000")?;
                    }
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
            assert_eq!(
                settings.busy_timeout_ms,
                if trial.force_inline { 5_000 } else { 0 }
            );
            assert_eq!(settings.auto_checkpoint_pages, 0);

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
            gate.recorder
                .observe_next_io(path.clone(), IoKind::WarmWriter, enter);
            let held_view = view.clone();
            let (unlocked, after_unlock) = oneshot::channel();
            CellTrial {
                entered: Box::pin(async move {
                    let at = entered
                        .recv_timeout(WAIT)
                        .expect("A did not enter its warm append");
                    assert!(acquired.is_none_or(|acquired| acquired <= at));
                    EnteredHold {
                        at,
                        release: Box::new(move || {
                            let released = Instant::now();
                            if let Some((db, _)) = locked {
                                assert_prefix(&db, held_view.as_str());
                                db.execute_batch("ROLLBACK").unwrap();
                                db.close().unwrap();
                                unlocked.send(Instant::now()).unwrap();
                            }
                            released
                        }),
                        release_on_settlement: None,
                    }
                }),
                run: Box::pin(async move {
                    let fail_fast = trial.held && !trial.force_inline;
                    let (ordinal, refused_and_read_at) = if fail_fast {
                        assert_write_fenced(gate, &chat, view.as_str(), APPEND_ID).await;
                        assert_eq!(gate.store.high_watermark(&chat).unwrap().ordinal, 1);
                        gate.store
                            .with_storage_gate_connection(&chat, |db| {
                                assert_prefix(db, view.as_str());
                                Ok(())
                            })
                            .unwrap();
                        (1, Some(Instant::now()))
                    } else {
                        let ordinal = gate.client.append(&chat, view.as_str(), APPEND_ID).await;
                        assert_eq!(ordinal, 2);
                        assert_eq!(gate.store.high_watermark(&chat).unwrap().ordinal, ordinal);
                        (ordinal, None)
                    };
                    let physically_unlocked = if trial.held {
                        Some(
                            after_unlock
                                .await
                                .expect("the competing writer did not close"),
                        )
                    } else {
                        None
                    };
                    if fail_fast {
                        assert_write_fenced(gate, &chat, view.as_str(), FENCED_APPEND_ID).await;
                    }
                    let verified = tokio::task::spawn_blocking(move || {
                        let db =
                            Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
                                .unwrap();
                        if fail_fast {
                            assert_prefix(&db, view.as_str());
                        } else {
                            verify_rows(&db, view.as_str(), &[(ordinal, APPEND_ID.into())]);
                        }
                        db.close().unwrap();
                        Instant::now()
                    })
                    .await
                    .unwrap();
                    drop(pin);
                    CellEvidence::WarmWriter {
                        settings,
                        competing_writer: acquired.zip(physically_unlocked).map(
                            |(acquired, unlocked)| WarmWriterEvidence {
                                acquired,
                                unlocked,
                                verified,
                                committed_ordinal: ordinal,
                                refused_and_read_at,
                            },
                        ),
                    }
                }),
            }
        },
        save,
    )
    .await;
}

async fn assert_write_fenced(gate: &Gate<'_>, chat: &str, view: &str, id: &str) {
    let (status, reply) = gate.client.append_reply(chat, view, id).await;
    assert_eq!(status, 422, "{reply}");
    assert_eq!(reply["errorCode"], "TRANSCRIPT_UNAVAILABLE");
    assert_eq!(reply["retryable"], false);
}

fn assert_prefix(db: &Connection, view: &str) {
    garcon_ledger::ledger_inspection::attach_tail_rows(db).unwrap();
    let seen: (i64, Option<i64>, Option<i64>) = db
        .query_row(
            "SELECT count(*), min(ordinal), max(ordinal) FROM ledger_rows WHERE view_id = ?",
            [view],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert_eq!(seen, (1, Some(1), Some(1)), "the durable prefix changed");
}

#[tokio::test]
#[ignore = "opt-in warm writer latency qualification, which parallel test load pushes past its serving threshold"]
async fn warm_writer_fails_fast_and_preserves_serving_unless_busy_wait_restored() {
    use super::physical_lifecycle::{serving_gate, start_managed_controller};

    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let recorder = Recorder::install(root.path());
            let _marker = recorder.mark_controller_loop();
            let controller = start_managed_controller(root.path(), 10).await;
            let gate = serving_gate(&controller, root.path()).await;
            let view = gate.seed(HEALTHY_CHAT).await;
            let control = std::env::var("GARCON_GATE_LIFECYCLE_INLINE_CONTROL").ok();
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
                let forced = held && control.as_deref() == Some(CELL);
                let sqlite = &trial["sqlite"];
                assert_eq!(sqlite["kind"], CELL);
                assert_eq!(sqlite["enteredOnLoop"], true);
                assert_eq!(sqlite["forcedInline"], forced);
                assert_eq!(sqlite["success"], !held || forced);
                assert_eq!(
                    trial["writerSettings"]["busyTimeoutMs"],
                    if forced { 5000 } else { 0 }
                );
                assert_eq!(trial["writerSettings"]["autoCheckpointPages"], 0);
                let entered = trial["enteredUs"].as_u64().unwrap();
                let released = trial["releasedUs"].as_u64().unwrap();
                let completed = sqlite["completedUs"].as_u64().unwrap();
                if held {
                    let lock = &trial["warmWriterLock"];
                    assert_eq!(lock["mode"], "begin_immediate");
                    assert!(lock["acquiredUs"].as_u64().unwrap() <= entered);
                    let unlocked = trial["unlockCompletedUs"].as_u64().unwrap();
                    assert!(lock["verifiedUs"].as_u64().unwrap() >= unlocked.max(completed));
                    if forced {
                        assert!(completed >= released);
                        assert_eq!(lock["status"], 200);
                        assert_eq!(lock["committedOrdinal"], 2);
                    } else {
                        assert!(completed < released);
                        assert_eq!(lock["status"], 422);
                        assert_eq!(lock["errorCode"], "TRANSCRIPT_UNAVAILABLE");
                        assert_eq!(lock["priorRowsReadable"], true);
                        assert_eq!(lock["committedOrdinal"], 1);
                    }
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
                    assert_eq!(counts["beforeRelease"], if forced { 0 } else { 24 });
                    assert_eq!(counts["afterRelease"], if forced { 24 } else { 0 });
                    let samples = trial["probes"][family].as_array().unwrap();
                    assert_eq!(samples.len(), 24);
                    if !forced {
                        for sample in samples {
                            worst = worst.max(sample["progressLatencyUs"].as_u64().unwrap());
                        }
                    }
                }
                if !forced {
                    assert!(worst < 25_000, "serving probe took {worst} us");
                }
                eprintln!(
                    "held={held} forced={forced} trial={} lock={} counts={} serving_max_us={worst}",
                    trial["trial"], trial["warmWriterLock"], trial["counts"]
                );
            }
        })
        .await;
}
