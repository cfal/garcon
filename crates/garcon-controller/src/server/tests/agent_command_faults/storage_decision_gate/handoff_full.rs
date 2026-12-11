use garcon_execution::command_ledger::command_ledger_key;
use garcon_ledger::storage_gate::{IoKind, hold_io_for_test};
use rusqlite::{Connection, OpenFlags};

use super::{
    held::{TrialVariant, run_cell},
    physical_lifecycle::{
        assert_completed_hold, fail_delete_at_trash_rename, hold_activity_reader, seed_writer,
        serving_gate, start_managed_controller, witness_lifecycle_hold,
    },
    *,
};

const FULL_VARIANTS: &[TrialVariant] = &[
    TrialVariant {
        name: "live-reader",
        inline_control: false,
    },
    TrialVariant {
        name: "full",
        inline_control: true,
    },
];

pub(super) async fn capture_full_cell(
    gate: &Gate<'_>,
    healthy_view: &str,
    save: impl FnMut(Value),
) {
    use physical_lifecycle::collector::{append_activity_pages, delete, trial};

    run_cell(gate, healthy_view, "Handoff FULL", FULL_VARIANTS, async |spec| {
        let (key, view) = seed_writer(gate, CHAT).await;
        append_activity_pages(gate, &key, &view);
        let pin = gate.store.pin_installed(&key).unwrap();
        let head = gate.store.high_watermark(CHAT).unwrap();
        let live_reader = spec.variant == Some("live-reader");
        let read_pin = if live_reader { Some(pin) } else { drop(pin); None };
        let kind = if live_reader { IoKind::ActivityBetweenPages } else { IoKind::FullCheckpoint };
        let journal = gate.root.join("workspace/agent-ownership-journal.json");
        let journal_before = std::fs::read(&journal).ok();
        trial(gate, spec, kind, async move |mut entered| {
            let id = format!("cell-handoff-{}-{}", spec.held, spec.number);
            let mut handoff = Box::pin(gate.client.exchange("POST", "chats/agent-handoff", json!({
                "chatId": CHAT, "clientRequestId": id,
                "handoff": super::super::http_runs::handoff_target(),
            })));
            let reader = if live_reader {
                let store = gate.store.clone();
                let read_view = view.clone();
                let mut reader = tokio::task::spawn_local(async move { store.last_run_outcome(CHAT, &read_view).await });
                if spec.held {
                    tokio::select! {
                        at = &mut entered => { at.unwrap(); }
                        result = &mut reader => panic!("reader settled before its held page boundary: {result:?}"),
                    }
                    drop(read_pin);
                    tokio::select! {
                        result = &mut handoff => panic!("handoff finished with a live reader: {result:?}"),
                        () = wait_for_full_checkout(gate, &key) => {}
                    }
                    assert_eq!(gate.store.last_run_outcome(CHAT, &view).await.unwrap_err().to_string(),
                        "Ledger activity read was retired");
                    Some(reader)
                } else {
                    entered.await.unwrap();
                    reader.await.unwrap().unwrap();
                    drop(read_pin);
                    None
                }
            } else {
                if spec.held && !spec.force_inline {
                    tokio::select! {
                        result = &mut handoff => panic!("handoff finished before FULL: {result:?}"),
                        at = entered => { at.unwrap(); }
                    }
                }
                None
            };
            let pin = if spec.held && !spec.force_inline {
                assert!(!gate.controller.chats().ownership.has_pending(CHAT));
                assert_eq!(std::fs::read(&journal).ok(), journal_before);
                let mut reopen = Box::pin(gate.store.probe_existing_pinned(&key));
                assert!(futures::poll!(&mut reopen).is_pending());
                let (pin, (status, reply)) = tokio::join!(reopen, handoff);
                assert_eq!(status, 200, "{reply}");
                pin.unwrap().unwrap()
            } else {
                let (status, reply) = handoff.await;
                assert_eq!(status, 200, "{reply}");
                gate.store.probe_existing_pinned(&key).await.unwrap().unwrap()
            };
            if let Some(reader) = reader {
                let result = reader.await.unwrap();
                if spec.held {
                    assert_eq!(result.unwrap_err().to_string(), "Ledger activity read was retired");
                }
            }
            assert_eq!(gate.store.high_watermark(CHAT).unwrap().view_id, head.view_id);
            let rows = gate.store.current_rows(CHAT).unwrap();
            assert!(matches!(rows[head.ordinal as usize].data, LedgerRowData::AgentSwitch { .. }));
            drop(pin);
            delete(gate, CHAT).await;
        })
    }, save).await;
}

async fn wait_for_full_checkout(gate: &Gate<'_>, key: &garcon_ledger::store::LedgerKey) {
    loop {
        match gate.store.pin_installed(key) {
            Err(error) => {
                assert_eq!(
                    error.downcast_ref(),
                    Some(&garcon_ledger::store::LedgerAdmissionError::CheckoutBusy)
                );
                return;
            }
            Ok(pin) => {
                drop(pin);
                tokio::task::yield_now().await;
            }
        }
    }
}

#[tokio::test]
#[ignore = "opt-in physical ledger lifecycle gate"]
async fn continuation_refuses_an_unsettled_startup_delete_before_command_acceptance() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let controller = start_managed_controller(root.path(), 10).await;
            let _recorder = Recorder::install(root.path());
            let gate = serving_gate(&controller, root.path()).await;
            seed_writer(&gate, HEALTHY_CHAT).await;
            seed_writer(&gate, CHAT).await;
            let path = gate.database(CHAT).parent().unwrap().to_owned();
            fail_delete_at_trash_rename(&gate, CHAT).await;
            controller.shutdown().await.unwrap();
            tokio::fs::remove_dir_all(&path).await.unwrap();
            tokio::fs::write(&path, b"synthetic unresolved retirement")
                .await
                .unwrap();

            let controller = start_managed_controller(root.path(), 10).await;
            assert!(controller.chats().ownership.has_pending(CHAT));
            let client = Client::login(controller.address).await;
            let request = json!({
                "sourceChatId": HEALTHY_CHAT, "chatId": CHAT,
                "clientRequestId": "continuation-after-retirement",
                "clientMessageId": "continuation-after-retirement-message",
                "command": "Continue the synthetic conversation.",
            });
            let key = command_ledger_key("fork-run", CHAT, "continuation-after-retirement");
            let (status, body) = client
                .exchange("POST", "chats/handoff-run", request.clone())
                .await;
            assert_eq!(status, 409, "{body}");
            assert_eq!(body["errorCode"], "OWNERSHIP_TRANSFER_PENDING");
            assert!(
                controller
                    .chats()
                    .execution
                    .start_commands
                    .ledger
                    .get_record(&key)
                    .await
                    .is_none()
            );
            assert_eq!(
                tokio::fs::read(&path).await.unwrap(),
                b"synthetic unresolved retirement"
            );
            controller.shutdown().await.unwrap();

            tokio::fs::remove_file(&path).await.unwrap();
            let controller = start_managed_controller(root.path(), 10).await;
            controller
                .chats()
                .ownership
                .wait_for_provider_cleanup()
                .await;
            assert!(!controller.chats().ownership.has_pending(CHAT));
            let client = Client::login(controller.address).await;
            let (status, body) = client.exchange("POST", "chats/handoff-run", request).await;
            assert_ne!(
                body["errorCode"], "OWNERSHIP_TRANSFER_PENDING",
                "{status}: {body}"
            );
            assert!(
                controller
                    .chats()
                    .execution
                    .start_commands
                    .ledger
                    .get_record(&key)
                    .await
                    .is_some(),
                "{status}: {body}"
            );
            controller.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
#[ignore = "opt-in physical ledger lifecycle gate"]
async fn handoff_full_keeps_the_captured_writer_until_readers_and_checkpoint_settle() {
    prove_handoff_full(false).await;
}

#[tokio::test]
#[ignore = "opt-in physical ledger lifecycle gate"]
async fn handoff_full_returns_the_writer_when_the_http_requester_disconnects() {
    prove_handoff_full(true).await;
}

async fn prove_handoff_full(disconnect: bool) {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let recorder = Recorder::install(root.path());
            let _loop_marker = recorder.mark_controller_loop();
            let before = recorder.loop_io();
            let controller = start_managed_controller(root.path(), 10).await;
            let gate = serving_gate(&controller, root.path()).await;
            let (_, healthy) = seed_writer(&gate, HEALTHY_CHAT).await;
            let (key, view) = seed_writer(&gate, CHAT).await;
            let pin = gate.store.pin_installed(&key).unwrap();
            let row = LedgerRowDraft {
                at: AT.into(),
                provider_meta: None,
                data: LedgerRowData::Notice {
                    message: "Synthetic pre-handoff output".into(),
                    detail: garcon_ledger::contracts::LedgerNoticeDetail::Other(
                        json!({"type": "text"}).into(),
                    ),
                },
            };
            gate.store.append(CHAT, &view, &vec![row; 257]).unwrap();
            let head = gate.store.high_watermark(CHAT).unwrap();
            let journal = root.path().join("workspace/agent-ownership-journal.json");
            let journal_before = std::fs::read(&journal).ok();
            let (reader, release_reader) =
                hold_activity_reader(gate.store.clone(), CHAT.into(), view.clone()).await;
            drop(pin);

            let hold = hold_io_for_test(IoKind::FullCheckpoint, gate.database(CHAT)).unwrap();
            let (checked, check) = oneshot::channel();
            let (mut entered, witness) = witness_lifecycle_hold(
                &gate,
                &healthy,
                "handoff-full".into(),
                hold,
                async move { check.await.unwrap() },
            )
            .await;
            let mut request = Box::pin(gate.client.exchange("POST", "chats/agent-handoff", json!({
                "chatId": CHAT, "clientRequestId": "held-full-barrier",
                "handoff": super::super::http_runs::handoff_target(),
            })));
            tokio::select! {
                result = &mut request => panic!("handoff returned with the reader alive: {result:?}"),
                result = &mut entered => panic!("FULL entered with the reader alive: {result:?}"),
                result = timeout(WAIT, async {
                    while gate.store.pin_installed(&key).is_ok() {
                        tokio::task::yield_now().await;
                    }
                }) => result.unwrap(),
            }
            assert!(!controller.chats().ownership.has_pending(CHAT));
            assert_eq!(std::fs::read(&journal).ok(), journal_before);
            assert_eq!(
                gate.store.last_run_outcome(CHAT, &view).await.unwrap_err().to_string(),
                "Ledger activity read was retired",
            );
            release_reader.release();
            assert!(timeout(WAIT, reader).await.unwrap().unwrap().is_err());

            tokio::select! {
                result = &mut request => panic!("handoff returned before FULL: {result:?}"),
                result = timeout(WAIT, entered) => { result.unwrap().unwrap(); },
            }
            let mut reader = Box::pin(gate.store.probe_existing_pinned(&key));
            assert!(futures::poll!(&mut reader).is_pending());
            assert!(!controller.chats().ownership.has_pending(CHAT));
            assert_eq!(std::fs::read(&journal).ok(), journal_before);
            let pin = if disconnect {
                drop(request);
                checked.send(()).unwrap();
                let pin = timeout(WAIT, reader).await.unwrap().unwrap().unwrap();
                let support = &controller.chats().execution.start_commands.support;
                timeout(WAIT, support.with_chat_mutation_locks(
                    &[ChatId::parse_str(CHAT).unwrap()],
                    |_| ready(Ok(())),
                )).await.unwrap().unwrap();
                assert_eq!(std::fs::read(&journal).ok(), journal_before);
                assert_eq!(controller.chats().registry().get_chat(CHAT).unwrap().agent_id, AGENT);
                assert_eq!(gate.store.high_watermark(CHAT).unwrap(), head);
                drop(pin);
                let (status, body) = timeout(WAIT, gate.client.exchange("POST", "chats/agent-handoff", json!({
                    "chatId": CHAT, "clientRequestId": "retry-after-disconnected-full",
                    "handoff": super::super::http_runs::handoff_target(),
                }))).await.unwrap();
                assert_eq!(status, 200, "{body}");
                gate.store.pin_installed(&key).unwrap()
            } else {
                checked.send(()).unwrap();
                let (pin, (status, body)) = timeout(WAIT, async { tokio::join!(reader, request) }).await.unwrap();
                assert_eq!(status, 200, "{body}");
                pin.unwrap().unwrap()
            };
            let rows = gate.store.current_rows(CHAT).unwrap();
            assert!(matches!(rows[head.ordinal as usize].data, LedgerRowData::AgentSwitch { .. }));
            assert_eq!(gate.store.high_watermark(CHAT).unwrap().view_id, head.view_id);
            drop(pin);
            assert_completed_hold(&recorder, before, IoKind::FullCheckpoint, witness.await.unwrap());
            controller.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
#[ignore = "opt-in physical ledger lifecycle gate"]
async fn handoff_full_leaves_the_journal_unchanged_when_a_disk_reader_blocks_checkpoint() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let controller = start_managed_controller(root.path(), 10).await;
            let _recorder = Recorder::install(root.path());
            let gate = serving_gate(&controller, root.path()).await;
            let (key, view) = seed_writer(&gate, CHAT).await;
            let pin = gate.store.pin_installed(&key).unwrap();
            let head = gate.store.high_watermark(CHAT).unwrap();
            drop(pin);
            gate.store
                .checkpoint_managed_for_handoff(&key, head)
                .await
                .unwrap();

            let reader = Connection::open_with_flags(gate.database(CHAT), OpenFlags::SQLITE_OPEN_READ_ONLY)
                .unwrap();
            reader.execute_batch("BEGIN").unwrap();
            let rows = || reader
                .query_row("SELECT count(*) FROM transcript_rows", [], |row| row.get::<_, i64>(0))
                .unwrap();
            assert_eq!(rows(), 1);
            assert_eq!(gate.client.append(CHAT, view.as_str(), "post-reader-commit").await, 2);
            assert_eq!(rows(), 1);
            let journal = root.path().join("workspace/agent-ownership-journal.json");
            let journal_before = std::fs::read(&journal).ok();
            let handoff = |id: &str| gate.client.exchange("POST", "chats/agent-handoff", json!({
                "chatId": CHAT, "clientRequestId": id, "handoff": super::super::http_runs::handoff_target(),
            }));

            let (status, result) = timeout(WAIT, handoff("incomplete-full")).await.unwrap();
            assert_eq!(status, 500, "{result}");
            assert_eq!(std::fs::read(&journal).ok(), journal_before);
            assert_eq!(controller.chats().registry().get_chat(CHAT).unwrap().agent_id, AGENT);
            let pin = gate.store.pin_installed(&key).unwrap();
            assert_eq!(gate.store.high_watermark(CHAT).unwrap().ordinal, 2);
            drop(pin);
            reader.execute_batch("ROLLBACK").unwrap();
            reader.close().unwrap();
            let (status, result) = timeout(WAIT, handoff("complete-full")).await.unwrap();
            assert_eq!(status, 200, "{result}");
            controller.shutdown().await.unwrap();
        })
        .await;
}
