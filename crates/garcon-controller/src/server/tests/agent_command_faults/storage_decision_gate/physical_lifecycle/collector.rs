use std::path::PathBuf;

use garcon_ledger::storage_gate::{InlineIoKind, hold_io_for_test};

use super::*;
use crate::server::tests::agent_command_faults::storage_decision_gate::held::{
    CellEvidence, CellTrial, TrialSpec, TrialVariant, observe_sqlite, run_cell,
    wait_for_sqlite_hold,
};

const DELETE_VARIANTS: &[TrialVariant] = &[
    TrialVariant {
        name: "live-reader",
        inline_control: false,
    },
    TrialVariant {
        name: "pending-open",
        inline_control: false,
    },
    TrialVariant {
        name: "trash-rename",
        inline_control: true,
    },
];

pub(in super::super) fn trial<'a>(
    gate: &'a Gate<'_>,
    spec: TrialSpec,
    kind: IoKind,
    work: impl AsyncFnOnce(oneshot::Receiver<Instant>) + 'a,
) -> CellTrial<'a> {
    let database = gate.database(CHAT);
    let path: PathBuf = if kind == IoKind::TrashRename {
        database.parent().unwrap().into()
    } else {
        database
    };
    let entered = if spec.held {
        let hold = match (kind, spec.force_inline) {
            (IoKind::PhysicalClose, true) => gate
                .store
                .hold_next_io_on_loop_for_test(CHAT, InlineIoKind::PhysicalClose),
            (IoKind::FullCheckpoint, true) => gate
                .store
                .hold_next_io_on_loop_for_test(CHAT, InlineIoKind::FullCheckpoint),
            (IoKind::TrashRename, true) => gate
                .store
                .hold_next_io_on_loop_for_test(CHAT, InlineIoKind::TrashRename),
            (_, true) => panic!("no operation-specific inline selector for {kind:?}"),
            (IoKind::ActivityBetweenPages, false) => {
                gate.store.hold_next_activity_between_pages_for_test(CHAT)
            }
            (IoKind::ColdOpen, false) => gate.store.hold_next_cold_open_for_test(CHAT),
            (IoKind::TrashRename, false) => gate.store.hold_next_trash_rename_for_test(CHAT),
            _ => hold_io_for_test(kind, path),
        };
        wait_for_sqlite_hold(hold.unwrap())
    } else {
        observe_sqlite(gate.recorder, path, kind)
    };
    let (arrived, arrival) = oneshot::channel();
    let before = gate.recorder.loop_io();
    CellTrial {
        entered: Box::pin(async move {
            let hold = entered.await;
            let _ = arrived.send(hold.at);
            hold
        }),
        run: Box::pin(async move {
            work(arrival).await;
            if !spec.force_inline {
                assert_no_loop_retirement(before, gate.recorder.loop_io());
            }
            CellEvidence::Sqlite
        }),
    }
}

fn assert_no_loop_retirement(before: LoopIoCounts, after: LoopIoCounts) {
    assert_eq!(
        after.lifecycle_sqlite_on_loop,
        before.lifecycle_sqlite_on_loop
    );
    assert_eq!(after.closes_on_loop, before.closes_on_loop);
    assert_eq!(after.handle_drops_on_loop, before.handle_drops_on_loop);
}

pub(in super::super) async fn idle_eviction(
    gate: &Gate<'_>,
    healthy_view: &str,
    save: impl FnMut(Value),
) {
    let healthy = gate.store.capture_chat_key(HEALTHY_CHAT).unwrap();
    // B is not a victim of the cache pressure applied to A.
    let _healthy = gate.store.pin_installed(&healthy).unwrap();
    let (key, view) = seed_writer(gate, CHAT).await;
    run_cell(
        gate,
        healthy_view,
        "Idle eviction",
        &[],
        async |spec| {
            let (key, view) = (key.clone(), view.clone());
            trial(gate, spec, IoKind::PhysicalClose, async move |entered| {
                let pressure = format!("1111111111113{}{:02}", u8::from(spec.held), spec.number);
                seed_writer(gate, &pressure).await;
                entered.await.unwrap();
                let mut reopen = Box::pin(gate.store.probe_existing_pinned(&key));
                if spec.held && !spec.force_inline {
                    assert!(futures::poll!(&mut reopen).is_pending());
                    assert_eq!(
                        gate.store
                            .existing_current_view(CHAT)
                            .unwrap()
                            .unwrap()
                            .view_id,
                        view
                    );
                }
                let pin = reopen.await.unwrap().unwrap();
                assert_eq!(gate.store.high_watermark(CHAT).unwrap().view_id, view);
                assert_eq!(gate.store.high_watermark(CHAT).unwrap().ordinal, 1);
                // Reset the pressure source before the next trial can select its victim.
                delete(gate, &pressure).await;
                drop(pin);
            })
        },
        save,
    )
    .await;
    delete(gate, CHAT).await;
}

pub(in super::super) async fn explicit_last_close(
    gate: &Gate<'_>,
    healthy_view: &str,
    save: impl FnMut(Value),
) {
    let (key, view) = seed_writer(gate, CHAT).await;
    run_cell(gate, healthy_view, "Explicit last close", &[], async |spec| {
        let (key, view) = (key.clone(), view.clone());
        // Keep the exact writer installed until the close owns its checkout.
        let setup = gate.store.probe_existing_pinned(&key).await.unwrap().unwrap();
        trial(gate, spec, IoKind::PhysicalClose, async move |entered| {
            let mut close = Box::pin(gate.ledger.close_managed_chat(CHAT));
            assert!(futures::poll!(&mut close).is_pending());
            drop(setup);
            if spec.held && !spec.force_inline {
                tokio::select! {
                    result = &mut close => panic!("close settled before physical entry: {result:?}"),
                    at = entered => { at.unwrap(); }
                }
                drop(close);
                let mut reopen = Box::pin(gate.store.probe_existing_pinned(&key));
                assert!(futures::poll!(&mut reopen).is_pending());
                assert!(matches!(gate.store.pin_installed(&key), Err(error)
                    if error.downcast_ref() == Some(&LedgerAdmissionError::CheckoutBusy)));
                let pin = reopen.await.unwrap().unwrap();
                assert_eq!(gate.store.current_view_for_pin(&key, &pin).unwrap().unwrap().view_id, view);
            } else {
                close.await.unwrap();
                entered.await.unwrap();
                let pin = gate.store.probe_existing_pinned(&key).await.unwrap().unwrap();
                assert_eq!(gate.store.current_view_for_pin(&key, &pin).unwrap().unwrap().view_id, view);
            }
        })
    }, save).await;
    delete(gate, CHAT).await;
}

pub(in super::super) async fn delete_and_recreate(
    gate: &Gate<'_>,
    healthy_view: &str,
    save: impl FnMut(Value),
) {
    run_cell(
        gate,
        healthy_view,
        "Delete and recreate",
        DELETE_VARIANTS,
        async |spec| {
            let (key, view) = seed_writer(gate, CHAT).await;
            let kind = match spec.variant.unwrap() {
                "live-reader" => {
                    append_activity_pages(gate, &key, &view);
                    IoKind::ActivityBetweenPages
                }
                "pending-open" => {
                    gate.store.evict_if_idle(&key).await.unwrap();
                    assert!(gate.store.pin_installed(&key).is_err());
                    IoKind::ColdOpen
                }
                "trash-rename" => IoKind::TrashRename,
                _ => unreachable!(),
            };
            let read_pin = if kind == IoKind::ActivityBetweenPages {
                Some(gate.store.pin_installed(&key).unwrap())
            } else {
                None
            };
            trial(gate, spec, kind, async move |mut entered| {
                let store = gate.store.clone();
                let mut old = match kind {
                    IoKind::ActivityBetweenPages => {
                        let view = view.clone();
                        Some(tokio::task::spawn_local(async move {
                            store.last_run_outcome(CHAT, &view).await.map(drop)
                        }))
                    }
                    IoKind::ColdOpen => {
                        let key = key.clone();
                        Some(tokio::task::spawn_local(async move {
                            store.probe_existing_pinned(&key).await.map(drop)
                        }))
                    }
                    _ => None,
                };
                let mut removing = Box::pin(delete(gate, CHAT));
                if let Some(read) = &mut old {
                    if spec.held {
                        tokio::select! {
                            at = &mut entered => { at.unwrap(); }
                            result = read => panic!("{kind:?} settled before the held entry: {result:?}"),
                        }
                        drop(read_pin);
                        tokio::select! {
                            () = &mut removing => panic!("DELETE finished during {kind:?}"),
                            () = wait_for_delete_fence(gate) => {}
                        }
                        assert_delete_fence(gate).await;
                        if kind == IoKind::ActivityBetweenPages {
                            assert_eq!(
                                gate.store
                                    .last_run_outcome(CHAT, &view)
                                    .await
                                    .unwrap_err()
                                    .to_string(),
                                "Ledger activity read was retired"
                            );
                        }
                    } else {
                        entered.await.unwrap();
                        old.take().unwrap().await.unwrap().unwrap();
                        drop(read_pin);
                    }
                } else if spec.held && !spec.force_inline {
                    tokio::select! {
                        () = &mut removing => panic!("DELETE finished before the trash rename"),
                        at = entered => { at.unwrap(); }
                    }
                    assert!(gate.database(CHAT).is_file());
                    #[cfg(windows)]
                    assert_sqlite_handle_released(&gate.database(CHAT));
                    assert_delete_fence(gate).await;
                    assert_lease_held(&gate.root.join("workspace")).await;
                }
                removing.await;
                if let Some(old) = old {
                    let result = old.await.unwrap();
                    if spec.held {
                        assert!(result.is_err(), "old operation crossed the delete fence");
                    }
                }
                assert!(!gate.database(CHAT).exists());
                let (successor, next_view) = seed_writer(gate, CHAT).await;
                assert_ne!(successor, key);
                assert_ne!(next_view, view);
                assert!(
                    matches!(gate.store.probe_existing_pinned(&key).await, Err(error)
                if error.downcast_ref() == Some(&LedgerAdmissionError::Retired))
                );
                let pin = gate.store.pin_installed(&successor).unwrap();
                assert_eq!(gate.store.high_watermark(CHAT).unwrap().ordinal, 1);
                drop(pin);
                delete(gate, CHAT).await;
            })
        },
        save,
    )
    .await;
}

async fn wait_for_delete_fence(gate: &Gate<'_>) {
    while gate.store.capture_chat_key(CHAT).is_ok() {
        tokio::task::yield_now().await;
    }
}

async fn assert_delete_fence(gate: &Gate<'_>) {
    assert!(gate.store.register_chat_key(CHAT).is_err());
    assert!(gate.store.reserve_prospective_chat(CHAT).await.is_err());
}

pub(in super::super) fn append_activity_pages(
    gate: &Gate<'_>,
    key: &LedgerKey,
    view: &TranscriptViewId,
) {
    let _pin = gate.store.pin_installed(key).unwrap();
    let notice = LedgerRowDraft {
        at: AT.into(),
        provider_meta: None,
        data: LedgerRowData::Notice {
            message: "Synthetic notice".into(),
            detail: garcon_ledger::contracts::LedgerNoticeDetail::Other(json!({}).into()),
        },
    };
    gate.store.append(CHAT, view, &vec![notice; 257]).unwrap();
}

pub(in super::super) async fn delete(gate: &Gate<'_>, chat: &str) {
    let (status, reply) = gate
        .client
        .exchange("DELETE", "chats", json!({"chatId": chat}))
        .await;
    assert_eq!(status, 200, "{reply}");
    assert_eq!(reply["success"], true, "{reply}");
}
