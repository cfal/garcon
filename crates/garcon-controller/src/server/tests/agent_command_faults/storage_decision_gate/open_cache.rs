#![allow(dead_code, reason = "registered by the shared lifecycle capture")]

use std::{future::Future, pin::Pin};

use garcon_ledger::{
    storage_gate::{InlineIoKind, IoKind},
    store::{LedgerAdmissionError, LedgerKey},
};
use rusqlite::{Connection, OpenFlags};

use super::{
    held::{
        CellEvidence, CellTrial, EnteredHold, TrialSpec, TrialVariant, observe_sqlite, run_cell,
        wait_for_sqlite_hold,
    },
    lifecycle_report::LifecycleCapture,
    physical_lifecycle::seed_writer,
    *,
};

const COLD: &str = "Cold open / probe";
const CHECKOUT: &str = "Checkout, pins and view mirror";
const EXISTING: &[TrialVariant] = &[TrialVariant {
    name: "existing-only",
    inline_control: true,
}];
const TARGET: &str = "1111111111111171";
const PROTECTED: &str = "1111111111111172";
const PRESSURE: &str = "1111111111111173";
const RETIRED: &str = "1111111111111174";
const MISSING: &str = "1111111111111175";

// This is only the existing-only slice. A complete cold-open cell also needs the
// managed public create route to reach and complete keyed genesis.
pub(super) async fn capture_cold_existing_only(
    gate: &Gate<'_>,
    healthy: &TranscriptViewId,
    capture: &mut LifecycleCapture,
) {
    cold_existing_trials(gate, healthy, |trial| capture.save_trial(trial)).await;
}

pub(super) async fn capture_checkout_producer_pin(
    gate: &Gate<'_>,
    healthy: &TranscriptViewId,
    capture: &mut LifecycleCapture,
) {
    checkout_trials(gate, healthy, |trial| capture.save_trial(trial)).await;
}

fn cold_hold(
    gate: &Gate<'_>,
    chat: &str,
    trial: TrialSpec,
) -> Pin<Box<dyn Future<Output = EnteredHold> + Send>> {
    if trial.force_inline {
        wait_for_sqlite_hold(
            gate.store
                .hold_next_io_on_loop_for_test(chat, InlineIoKind::ColdOpen)
                .unwrap(),
        )
    } else if trial.held {
        wait_for_sqlite_hold(gate.store.hold_next_cold_open_for_test(chat).unwrap())
    } else {
        observe_sqlite(gate.recorder, gate.database(chat), IoKind::ColdOpen)
    }
}

fn physical_opens(gate: &Gate<'_>) -> u64 {
    let counts = &json!(gate.recorder.sqlite_threads())["open"];
    counts["onLoop"].as_u64().unwrap_or(0) + counts["offLoop"].as_u64().unwrap_or(0)
}

fn admission(error: &(dyn std::error::Error + 'static), expected: LedgerAdmissionError) {
    assert_eq!(
        error.downcast_ref::<LedgerAdmissionError>(),
        Some(&expected)
    );
}

async fn cold_existing_trials(
    gate: &Gate<'_>,
    healthy: &TranscriptViewId,
    save: impl FnMut(Value),
) {
    assert!(gate.store.uses_managed_residency());
    // B is the warm probe control; a pin on B does not protect the victim.
    let healthy_key = gate.store.capture_chat_key(HEALTHY_CHAT).unwrap();
    let _healthy = gate
        .store
        .probe_existing_pinned(&healthy_key)
        .await
        .unwrap()
        .unwrap();
    let (key, view) = seed_writer(gate, TARGET).await;
    assert_missing_and_retired(gate).await;
    run_cell(
        gate,
        healthy.as_str(),
        COLD,
        EXISTING,
        async |trial| {
            gate.store.evict_if_idle(&key).await.unwrap();
            let entered = cold_hold(gate, TARGET, trial);
            let (seen, at_pragma) = oneshot::channel();
            let entered = Box::pin(async move {
                let hold = entered.await;
                seen.send(()).unwrap();
                hold
            });
            let (key, view) = (&key, &view);
            CellTrial {
                entered,
                run: Box::pin(async move {
                    let before = physical_opens(gate);
                    let path =
                        format!("chats/messages?chatId={TARGET}&transcriptViewId={view}&limit=1");
                    let lookup = gate.client.request("GET", &path, Value::Null);
                    let waiter = async {
                        at_pragma.await.unwrap();
                        let mut waiter = std::pin::pin!(gate.store.probe_existing_pinned(key));
                        if trial.held && !trial.force_inline {
                            assert!(
                                futures::poll!(waiter.as_mut()).is_pending(),
                                "the second waiter did not join the held flight"
                            );
                        }
                        waiter
                            .await
                            .unwrap()
                            .expect("existing-only waiter lost the ledger")
                    };
                    let (reply, pin) = tokio::join!(lookup, waiter);
                    assert_eq!(reply["chatId"], TARGET);
                    assert_eq!(reply["transcriptViewId"], view.as_str());
                    assert_eq!(
                        gate.store
                            .current_view_for_pin(key, &pin)
                            .unwrap()
                            .unwrap()
                            .view_id,
                        *view
                    );
                    assert_eq!(
                        physical_opens(gate),
                        before + 1,
                        "two waiters opened more than one writer"
                    );
                    CellEvidence::Sqlite
                }),
            }
        },
        save,
    )
    .await;
}

async fn assert_missing_and_retired(gate: &Gate<'_>) {
    let missing = gate.store.register_chat_key(MISSING).unwrap();
    let opens = physical_opens(gate);
    assert!(
        gate.store
            .probe_existing_pinned(&missing)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        !gate
            .database(MISSING)
            .parent()
            .unwrap()
            .try_exists()
            .unwrap()
    );
    assert_eq!(physical_opens(gate), opens);

    let old = gate.store.register_chat_key(RETIRED).unwrap();
    let pin = gate.store.ensure_open_pinned(&old).await.unwrap();
    let old_view = initialize_empty(gate, RETIRED);
    drop(pin);
    gate.store.evict_if_idle(&old).await.unwrap();
    let mut hold = gate.store.hold_next_cold_open_for_test(RETIRED).unwrap();
    let mut abandoned = Box::pin(gate.store.probe_existing_pinned(&old));
    assert!(futures::poll!(&mut abandoned).is_pending());
    timeout(WAIT, hold.entered()).await.unwrap().unwrap();
    let mut late = Box::pin(gate.store.probe_existing_pinned(&old));
    assert!(futures::poll!(&mut late).is_pending());
    drop(abandoned);
    let mut delete = Box::pin(gate.store.delete_chat(&old));
    assert!(futures::poll!(&mut delete).is_pending());
    assert!(
        gate.store.register_chat_key(RETIRED).is_err(),
        "admitted successor before physical retirement"
    );
    hold.release();
    timeout(WAIT, delete).await.unwrap().unwrap();
    assert!(
        !gate
            .database(RETIRED)
            .parent()
            .unwrap()
            .try_exists()
            .unwrap()
    );
    let receipts = gate.recorder.take_io();
    assert_eq!(receipts.len(), 1);
    assert_eq!(receipts[0].kind, IoKind::ColdOpen);
    assert!(receipts[0].success && !receipts[0].entered_on_loop);

    let successor = gate.store.register_chat_key(RETIRED).unwrap();
    assert_ne!(old, successor);
    let pin = gate.store.ensure_open_pinned(&successor).await.unwrap();
    assert!(
        gate.store
            .current_view_for_pin(&successor, &pin)
            .unwrap()
            .is_none()
    );
    let new_view = initialize_empty(gate, RETIRED);
    assert_ne!(old_view, new_view);
    let Err(error) = timeout(WAIT, late).await.unwrap() else {
        panic!("retired waiter reached the successor")
    };
    admission(error.as_ref(), LedgerAdmissionError::Retired);
    assert_eq!(
        gate.store
            .current_view_for_pin(&successor, &pin)
            .unwrap()
            .unwrap()
            .view_id,
        new_view
    );
    assert_eq!(
        disk_current(&gate.database(RETIRED)),
        (new_view.to_string(), 1)
    );
}

fn initialize_empty(gate: &Gate<'_>, chat: &str) -> TranscriptViewId {
    gate.store
        .initialize_current_view(
            chat,
            InitializeViewInput {
                view_id: None,
                content_start_ordinal: 1,
                rows: &[],
            },
        )
        .unwrap()
        .view_id
}

fn disk_current(database: &Path) -> (String, u64) {
    let db = Connection::open_with_flags(database, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let (view, boundary) = db
        .query_row(
            "SELECT view_id, content_start_ordinal FROM transcript_views WHERE status = 'current'",
            [],
            |row| Ok((row.get(0)?, row.get::<_, i64>(1)?)),
        )
        .unwrap();
    (view, u64::try_from(boundary).unwrap())
}

async fn evict_under_pressure(gate: &Gate<'_>, victim: &LedgerKey, pressure: &LedgerKey) {
    let victim_pin = gate
        .store
        .probe_existing_pinned(victim)
        .await
        .unwrap()
        .unwrap();
    let pressure_pin = gate.store.ensure_open_pinned(pressure).await.unwrap();
    let mut hold = gate
        .store
        .hold_next_physical_close_for_test(TARGET)
        .unwrap();
    drop(victim_pin);
    drop(pressure_pin);
    timeout(WAIT, hold.entered()).await.unwrap().unwrap();
    let opens = physical_opens(gate);
    let mut queued = Box::pin(gate.store.probe_existing_pinned(victim));
    assert!(
        futures::poll!(&mut queued).is_pending(),
        "the checkout admitted a second writer"
    );
    let Err(error) = gate.store.pin_installed(victim) else {
        panic!("the checked-out writer was still installed")
    };
    admission(error.as_ref(), LedgerAdmissionError::CheckoutBusy);
    assert_eq!(physical_opens(gate), opens);
    drop(queued);
    hold.release();
    timeout(WAIT, async {
        loop {
            let Err(error) = gate.store.pin_installed(victim) else {
                panic!("evicted writer was reinstalled")
            };
            if error.downcast_ref() == Some(&LedgerAdmissionError::NotInstalled) {
                break;
            }
            admission(error.as_ref(), LedgerAdmissionError::CheckoutBusy);
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the LRU checkout did not close");
    let receipts = gate.recorder.take_io();
    assert_eq!(receipts.len(), 1);
    assert_eq!(receipts[0].kind, IoKind::PhysicalClose);
    assert!(receipts[0].success && !receipts[0].entered_on_loop);
    assert_eq!(
        physical_opens(gate),
        opens,
        "a second writer opened during checkout"
    );
}

async fn checkout_trials(gate: &Gate<'_>, healthy: &TranscriptViewId, save: impl FnMut(Value)) {
    assert!(gate.store.uses_managed_residency());
    assert_eq!(gate.store.cache_size_for_storage_gate(), 1);
    let healthy_key = gate.store.capture_chat_key(HEALTHY_CHAT).unwrap();
    let _healthy = gate
        .store
        .probe_existing_pinned(&healthy_key)
        .await
        .unwrap()
        .unwrap();
    let (protected, _) = seed_writer(gate, PROTECTED).await;
    let pin = gate.store.pin_installed(&protected).unwrap();
    gate.store
        .with_storage_gate_connection(PROTECTED, |db| {
            db.execute_batch(
                "CREATE TEMP TABLE pin_witness(id); INSERT INTO pin_witness VALUES(1)",
            )?;
            Ok(())
        })
        .unwrap();
    let producer = gate.ledger.open_producer(PROTECTED, AGENT).unwrap();
    drop(pin);
    let (key, view) = seed_writer(gate, TARGET).await;
    let pin = gate.store.pin_installed(&key).unwrap();
    let expected = gate.store.advance_content_start(TARGET, &view, 2).unwrap();
    drop(pin);
    let pressure = gate.store.register_chat_key(PRESSURE).unwrap();
    let database = gate.database(TARGET);
    run_cell(
        gate,
        healthy.as_str(),
        CHECKOUT,
        &[],
        async |trial| {
            evict_under_pressure(gate, &key, &pressure).await;
            assert_eq!(
                gate.store.existing_current_view(TARGET).unwrap(),
                Some(expected.clone())
            );
            assert_eq!(
                disk_current(&database),
                (expected.view_id.to_string(), expected.content_start_ordinal)
            );
            assert_eq!(
                gate.store
                    .with_storage_gate_connection(PROTECTED, |db| {
                        Ok(db.query_row("SELECT id FROM pin_witness", [], |row| {
                            row.get::<_, i64>(0)
                        })?)
                    })
                    .unwrap(),
                1,
                "producer lost its pinned writer"
            );
            let entered = cold_hold(gate, TARGET, trial);
            let (key, expected, database) = (&key, &expected, &database);
            CellTrial {
                entered,
                run: Box::pin(async move {
                    let before = physical_opens(gate);
                    let pin = gate
                        .store
                        .probe_existing_pinned(key)
                        .await
                        .unwrap()
                        .unwrap();
                    assert_eq!(
                        gate.store.current_view_for_pin(key, &pin).unwrap().as_ref(),
                        Some(expected)
                    );
                    assert_eq!(
                        gate.store.existing_current_view(TARGET).unwrap().as_ref(),
                        Some(expected)
                    );
                    assert_eq!(
                        disk_current(database),
                        (expected.view_id.to_string(), expected.content_start_ordinal)
                    );
                    gate.store
                        .with_storage_gate_connection(TARGET, |db| {
                            let journal: String =
                                db.pragma_query_value(None, "journal_mode", |row| row.get(0))?;
                            assert_eq!(journal, "wal");
                            for (name, expected) in [
                                ("synchronous", 1),
                                ("foreign_keys", 1),
                                ("busy_timeout", 5000),
                                ("wal_autocheckpoint", 1000),
                            ] {
                                assert_eq!(
                                    db.pragma_query_value(None, name, |row| row.get::<_, i64>(0))?,
                                    expected,
                                    "writer {name}"
                                );
                            }
                            Ok(())
                        })
                        .unwrap();
                    assert_eq!(physical_opens(gate), before + 1);
                    CellEvidence::Sqlite
                }),
            }
        },
        save,
    )
    .await;
    producer.close().unwrap();
}

#[cfg(test)]
mod tests {
    use super::{
        super::physical_lifecycle::{serving_gate, start_managed_controller},
        *,
    };

    fn check_trial(trial: Value) {
        let forced = trial["held"] == true
            && std::env::var("GARCON_GATE_LIFECYCLE_INLINE_CONTROL")
                .is_ok_and(|cell| trial["kind"] == cell);
        assert_eq!(trial["sqlite"]["kind"], "cold_open");
        assert_eq!(trial["sqlite"]["success"], true);
        assert_eq!(trial["sqlite"]["forcedInline"], forced);
        assert_eq!(trial["sqlite"]["enteredOnLoop"], forced);
        let release = trial["releasedUs"].as_u64().unwrap();
        for family in ["auth", "ping", "append"] {
            let samples = trial["probes"][family].as_array().unwrap();
            assert_eq!(samples.len(), 24);
            assert!(
                samples
                    .iter()
                    .all(|sample| sample["timedOut"] == false && sample["refused"] == false),
                "{family}: {trial}"
            );
            assert_eq!(
                trial["counts"][family]["beforeRelease"] == 0,
                forced,
                "{family}: {trial}"
            );
            if forced {
                for sample in samples {
                    assert!(sample["sentUs"].as_u64().unwrap() < release);
                    if family == "append" {
                        let append = &sample["appendWitness"];
                        assert!(
                            append["httpUs"]
                                .as_u64()
                                .unwrap()
                                .min(append["socketUs"].as_u64().unwrap())
                                >= release
                        );
                    }
                }
            }
        }
    }

    #[tokio::test]
    #[ignore = "uses the exclusive storage gate recorder"]
    async fn existing_http_lookup_and_its_joined_waiter_share_a_cold_writer() {
        LocalSet::new()
            .run_until(async {
                let root = tempfile::tempdir().unwrap();
                let _loop_marker = Recorder::shared().mark_controller_loop();
                let controller = start_managed_controller(root.path(), 1).await;
                let gate = serving_gate(&controller, root.path()).await;
                let (_, healthy) = seed_writer(&gate, HEALTHY_CHAT).await;
                cold_existing_trials(&gate, &healthy, check_trial).await;
                controller.shutdown().await.unwrap();
            })
            .await;
    }

    #[tokio::test]
    #[ignore = "uses the exclusive storage gate recorder"]
    async fn authorized_create_and_an_existing_only_waiter_share_the_new_writer() {
        LocalSet::new()
            .run_until(async {
                let root = tempfile::tempdir().unwrap();
                let _loop_marker = Recorder::shared().mark_controller_loop();
                let controller = start_managed_controller(root.path(), 1).await;
                let gate = serving_gate(&controller, root.path()).await;
                let prospective = gate.store.reserve_prospective_chat(TARGET).await.unwrap();
                let key = prospective.key().clone();
                assert!(
                    gate.store
                        .probe_existing_pinned(&key)
                        .await
                        .unwrap()
                        .is_none()
                );
                assert!(
                    !gate
                        .database(TARGET)
                        .parent()
                        .unwrap()
                        .try_exists()
                        .unwrap()
                );
                assert_eq!(gate.store.register_chat_key(TARGET).unwrap(), key);
                let before = physical_opens(&gate);
                let mut hold = gate.store.hold_next_cold_open_for_test(TARGET).unwrap();
                let mut create = std::pin::pin!(gate.store.ensure_open_pinned(&key));
                assert!(futures::poll!(create.as_mut()).is_pending());
                timeout(WAIT, hold.entered()).await.unwrap().unwrap();
                let mut lookup = std::pin::pin!(gate.store.probe_existing_pinned(&key));
                assert!(futures::poll!(lookup.as_mut()).is_pending());
                hold.release();
                let (creator, reader) = timeout(WAIT, async { tokio::join!(create, lookup) })
                    .await
                    .unwrap();
                let (creator, reader) = (creator.unwrap(), reader.unwrap().unwrap());
                assert!(
                    gate.store
                        .current_view_for_pin(&key, &creator)
                        .unwrap()
                        .is_none()
                );
                assert!(
                    gate.store
                        .current_view_for_pin(&key, &reader)
                        .unwrap()
                        .is_none()
                );
                let created = initialize_empty(&gate, TARGET);
                for pin in [creator, reader] {
                    assert_eq!(
                        gate.store
                            .current_view_for_pin(&key, &pin)
                            .unwrap()
                            .unwrap()
                            .view_id,
                        created
                    );
                }
                assert_eq!(
                    disk_current(&gate.database(TARGET)),
                    (created.to_string(), 1)
                );
                assert_eq!(physical_opens(&gate), before + 1);
                let receipts = gate.recorder.take_io();
                assert_eq!(receipts.len(), 1);
                assert_eq!(receipts[0].kind, IoKind::ColdOpen);
                assert!(receipts[0].success && !receipts[0].entered_on_loop);
                controller.shutdown().await.unwrap();
            })
            .await;
    }

    #[tokio::test]
    #[ignore = "uses the exclusive storage gate recorder"]
    async fn checkout_excludes_a_second_writer_and_reopens_the_disk_view() {
        LocalSet::new()
            .run_until(async {
                let root = tempfile::tempdir().unwrap();
                let _loop_marker = Recorder::shared().mark_controller_loop();
                let controller = start_managed_controller(root.path(), 1).await;
                let gate = serving_gate(&controller, root.path()).await;
                let (_, healthy) = seed_writer(&gate, HEALTHY_CHAT).await;
                checkout_trials(&gate, &healthy, check_trial).await;
                controller.shutdown().await.unwrap();
            })
            .await;
    }
}
