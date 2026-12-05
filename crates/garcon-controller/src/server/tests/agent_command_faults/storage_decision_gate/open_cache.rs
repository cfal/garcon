#![allow(dead_code, reason = "registered by the shared lifecycle capture")]

use std::{cell::Cell, future::Future, pin::Pin};

use garcon_ledger::{
    storage_gate::{InlineIoKind, IoKind},
    store::{LedgerAdmissionError, LedgerKey, LedgerPin, StageViewInput},
};
use rusqlite::{Connection, OpenFlags, OptionalExtension};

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
const OPEN_VARIANTS: &[TrialVariant] = &[
    TrialVariant {
        name: "existing-only",
        inline_control: true,
    },
    TrialVariant {
        name: "create",
        inline_control: true,
    },
];
const TARGET: &str = "1111111111111171";
const PROTECTED: &str = "1111111111111172";
const PRESSURE: &str = "1111111111111173";
const RETIRED: &str = "1111111111111174";
const MISSING: &str = "1111111111111175";
const STAGED: &str = "1111111111111176";

pub(super) async fn capture_cold_open(
    gate: &Gate<'_>,
    healthy: &TranscriptViewId,
    capture: &mut LifecycleCapture,
) {
    cold_open_trials(gate, healthy, |trial| capture.save_trial(trial)).await;
}

pub(super) async fn capture_checkout(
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

fn report_cold_entry(
    entered: Pin<Box<dyn Future<Output = EnteredHold> + Send>>,
) -> (
    Pin<Box<dyn Future<Output = EnteredHold> + Send>>,
    oneshot::Receiver<()>,
) {
    let (seen, at_pragma) = oneshot::channel();
    let entered = Box::pin(async move {
        let hold = entered.await;
        seen.send(()).unwrap();
        hold
    });
    (entered, at_pragma)
}

async fn join_cold_writer(gate: &Gate<'_>, key: &LedgerKey, trial: TrialSpec) -> LedgerPin {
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

async fn cold_open_trials(gate: &Gate<'_>, healthy: &TranscriptViewId, save: impl FnMut(Value)) {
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
        OPEN_VARIANTS,
        async |trial| {
            if trial.variant == Some("create") {
                return public_create_trial(gate, trial);
            }
            gate.store.evict_if_idle(&key).await.unwrap();
            let (entered, at_pragma) = report_cold_entry(cold_hold(gate, TARGET, trial));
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
                        join_cold_writer(gate, key, trial).await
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

fn public_create_trial<'a>(gate: &'a Gate<'_>, trial: TrialSpec) -> CellTrial<'a> {
    let chat = format!(
        "11111111111119{:02}",
        trial.number + if trial.held { 20 } else { 0 }
    );
    let registry = gate.controller.chats().registry();
    let database = gate.database(&chat);
    assert!(!registry.has_chat(&chat));
    assert!(!database.parent().unwrap().try_exists().unwrap());
    let (entered, at_pragma) = report_cold_entry(cold_hold(gate, &chat, trial));
    CellTrial {
        entered,
        run: Box::pin(async move {
            let before = physical_opens(gate);
            let (committed, session_commit) = oneshot::channel();
            let committed = Cell::new(Some(committed));
            let target = chat.clone();
            let _session = gate
                .ledger
                .subscribe_session_committed(Rc::new(move |event| {
                    if event.chat_id == target
                        && let Some(committed) = committed.take()
                    {
                        let _ = committed.send((event.view_id.clone(), event.row.ordinal));
                    }
                    Ok(())
                }));
            let request = format!("cold-create-{chat}");
            let start = gate.client.exchange(
                "POST",
                "chats/start",
                json!({
                    "origin": "interactive", "clientRequestId": request, "clientMessageId": request,
                    "chatId": chat, "agentId": AGENT, "model": MODEL, "projectPath": gate.root,
                    "agentSettings": settings(), "command": "Synthetic cold start",
                }),
            );
            let waiter = async {
                at_pragma.await.unwrap();
                assert!(
                    registry.has_chat(&chat),
                    "create opened before registration"
                );
                let key = gate.store.capture_chat_key(&chat).unwrap();
                let pin = join_cold_writer(gate, &key, trial).await;
                let initial = gate.store.current_view_for_pin(&key, &pin).unwrap();
                // Genesis can require a staging checkout. Do not pin the writer while awaiting publication.
                drop(pin);
                (key, initial)
            };
            let ((status, reply), (key, initial)) = tokio::join!(start, waiter);
            assert_eq!(status, 202, "{reply}");
            assert_eq!(reply["chat"]["id"], chat);
            assert_eq!(reply["clientRequestId"], request);
            let (session_view, session_ordinal) = session_commit.await.unwrap();
            assert_eq!(gate.store.capture_chat_key(&chat).unwrap(), key);
            let current = gate.store.existing_current_view(&chat).unwrap().unwrap();
            assert_eq!(current.view_id, session_view);
            assert!(initial.is_none_or(|view| view.view_id == current.view_id));
            assert_eq!(
                disk_current(&database),
                (session_view.to_string(), current.content_start_ordinal)
            );
            let db =
                Connection::open_with_flags(database, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
            let count: i64 = db.query_row(
                "SELECT count(*) FROM transcript_rows WHERE view_id = ?1 AND
                 ((kind = 'user-input' AND client_message_id = ?2) OR (kind = 'session' AND ordinal = ?3))",
                rusqlite::params![session_view.as_str(), request, session_ordinal], |row| row.get(0),
            ).unwrap();
            assert_eq!(
                count, 2,
                "start input and committed session did not land in the same view"
            );
            drop(db);
            assert_eq!(
                physical_opens(gate),
                before + 1,
                "create and its waiter opened more than one writer"
            );
            let stopped = gate.client.request("POST", "chats/stop", json!({
                "chatId": chat, "clientRequestId": format!("{request}-stop"), "agentId": AGENT,
            })).await;
            assert_eq!(stopped["success"], true);
            CellEvidence::Sqlite
        }),
    }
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

fn disk_stage(database: &Path, view: &TranscriptViewId) -> Option<(String, i64, i64)> {
    let db = Connection::open_with_flags(database, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    db.query_row(
        "SELECT status, content_start_ordinal,
         (SELECT count(*) FROM transcript_rows WHERE view_id = ?1)
         FROM transcript_views WHERE view_id = ?1",
        [view.as_str()],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )
    .optional()
    .unwrap()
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
    let (stage_key, stage_source) = seed_writer(gate, STAGED).await;
    let stage_view = transcript_view_id("synthetic-retained-lru").unwrap();
    let stage_db = gate.database(STAGED);
    let stage_row = LedgerRowDraft {
        at: AT.into(),
        provider_meta: None,
        data: LedgerRowData::Notice {
            message: "Synthetic retained row".into(),
            detail: garcon_ledger::contracts::LedgerNoticeDetail::Other(json!({}).into()),
        },
    };
    let staged = timeout(
        WAIT,
        gate.store.stage_view_for_key(
            &stage_key,
            &stage_source,
            StageViewInput {
                view_id: stage_view.clone(),
                content_start_ordinal: 2,
                rows: &[stage_row],
            },
            None,
        ),
    )
    .await
    .expect("staging checkout did not settle")
    .unwrap();
    let stage_intact = || {
        assert_eq!(gate.store.retained_staging_count_for_test(STAGED), 1);
        // This cannot reopen a writer evicted despite the live staging receipt.
        drop(
            gate.store
                .pin_installed(&stage_key)
                .expect("LRU evicted the retained staging writer"),
        );
        let mirror = gate.store.existing_current_view(STAGED).unwrap().unwrap();
        assert_eq!(mirror.view_id, stage_source);
        assert_eq!(
            disk_current(&stage_db),
            (mirror.view_id.to_string(), mirror.content_start_ordinal)
        );
        assert_eq!(
            disk_stage(&stage_db, &stage_view),
            Some(("staging".into(), 2, 1))
        );
    };
    stage_intact();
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
            stage_intact();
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
    stage_intact();
    timeout(WAIT, gate.store.discard_managed_staging_view(staged))
        .await
        .expect("discard did not settle without a writer pin");
    assert_eq!(gate.store.retained_staging_count_for_test(STAGED), 0);
    assert_eq!(disk_stage(&stage_db, &stage_view), None);
    let current = gate.store.existing_current_view(STAGED).unwrap().unwrap();
    assert_eq!(current.view_id, stage_source);
    assert_eq!(
        disk_current(&stage_db),
        (current.view_id.to_string(), current.content_start_ordinal)
    );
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
    async fn public_existing_and_create_share_cold_writers_with_joined_waiters() {
        LocalSet::new()
            .run_until(async {
                let root = tempfile::tempdir().unwrap();
                let _loop_marker = Recorder::shared().mark_controller_loop();
                let controller = start_managed_controller(root.path(), 1).await;
                let gate = serving_gate(&controller, root.path()).await;
                let (_, healthy) = seed_writer(&gate, HEALTHY_CHAT).await;
                let mut counts = [0; 4];
                cold_open_trials(&gate, &healthy, |trial| {
                    let variant = match trial["variant"].as_str() {
                        Some("existing-only") => 0,
                        Some("create") => 1,
                        _ => panic!("unexpected variant: {trial}"),
                    };
                    counts[2 * usize::from(trial["held"] == true) + variant] += 1;
                    check_trial(trial);
                })
                .await;
                assert_eq!(counts, [2, 1, 5, 5]);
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
    async fn checkout_preserves_producer_and_retained_staging_under_lru_pressure() {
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
