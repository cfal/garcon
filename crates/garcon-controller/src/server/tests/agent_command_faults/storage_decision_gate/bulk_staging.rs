use garcon_ledger::storage_gate::{IoKind, hold_io_for_test};
use rusqlite::{Connection, OpenFlags};

use super::{
    held::{CellEvidence, CellTrial, observe_sqlite, run_cell, wait_for_sqlite_hold},
    lifecycle_report::LifecycleCapture,
    physical_lifecycle::{seed_writer, serving_gate},
    *,
};

const IMPORT_ROWS: usize = 521;

#[tokio::test]
#[ignore = "opt-in managed ledger lifecycle gate"]
async fn managed_adoption_stages_while_another_chat_serves() {
    LocalSet::new()
        .run_until(async {
            let workspace = tempfile::tempdir().unwrap();
            let root = workspace.path();
            let recorder = Recorder::shared();
            let _loop_marker = recorder.mark_controller_loop();
            let mut config = config(root);
            config.project_base_path = root.to_str().unwrap().into();
            let provider = Rc::new(Provider::default());
            provider.history.replace(
                (0..IMPORT_ROWS)
                    .map(|row| {
                        imported("assistant-message", AT, &format!("Synthetic answer {row}"))
                    })
                    .collect(),
            );
            let local = Local::new(config.project_base_path.clone(), &provider);
            let mut resources = ControllerResources::default();
            resources.startup_observer.store_constructor = Some(Box::new(move |root, options| {
                Ok(TranscriptLedgerStore::new_managed(root, options)?)
            }));
            let controller = Controller::start_with_resources(
                config,
                async move |_| Ok(Some(Rc::new(local) as Rc<dyn ExecutionRuntimeApi>)),
                resources,
                Rc::new(Logs::default()),
                bind_listener,
            )
            .await
            .unwrap();
            let gate = serving_gate(&controller, root).await;
            let (_, healthy_view) = seed_writer(&gate, HEALTHY_CHAT).await;
            let mut capture = LifecycleCapture::new(&gate, healthy_view.as_str());
            let gate_ref = &gate;
            run_cell(
                &gate,
                healthy_view.as_str(),
                "Bulk staging",
                &[],
                async move |trial| {
                    let gate = gate_ref;
                    let chat = format!(
                        "{:016}",
                        2_111_111_111_111_100u64 + u64::from(trial.held) * 20 + trial.number as u64
                    );
                    let mut entry = NewChatRegistryEntry::new(
                        ChatId::parse_str(&chat).unwrap(),
                        AGENT.into(),
                        MODEL.into(),
                        root.to_str().unwrap().into(),
                        ChatPreambleSelection {
                            revision: 0,
                            ordered_preamble_ids: vec![],
                        },
                    );
                    let established = session();
                    entry.entry.agent_session_id = Some(established.agent_session_id.clone());
                    entry.entry.native_session = established.native_session;
                    entry
                        .entry
                        .agent_settings_by_id
                        .insert(AGENT.into(), settings());
                    entry.entry.agent_ownership_epoch = "staging-gate-epoch".into();
                    let registry = gate.controller.chats().registry();
                    registry.add_chat(entry).unwrap();
                    registry.flush().await.unwrap();
                    gate.store.register_chat_key(&chat).unwrap();
                    let path = gate.database(&chat);
                    assert!(!path.exists(), "adoption must start cold");
                    let entered = if trial.held {
                        wait_for_sqlite_hold(
                            hold_io_for_test(IoKind::BulkStage, path.clone()).unwrap(),
                        )
                    } else {
                        observe_sqlite(recorder, path.clone(), IoKind::BulkStage)
                    };
                    CellTrial {
                        entered,
                        run: Box::pin(async move {
                            let (status, response) = gate
                                .client
                                .exchange(
                                    "GET",
                                    &format!("chats/messages?chatId={chat}&limit=1"),
                                    Value::Null,
                                )
                                .await;
                            assert_eq!(status, 200, "{response}");
                            let current = gate.store.existing_current_view(&chat).unwrap().unwrap();
                            assert_eq!(response["transcriptViewId"], current.view_id.as_str());
                            let reader =
                                Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
                                    .unwrap();
                            let count: u64 = reader
                                .query_row(
                                    "SELECT count(*) FROM transcript_rows WHERE view_id = ?",
                                    [current.view_id.as_str()],
                                    |row| row.get(0),
                                )
                                .unwrap();
                            assert_eq!(count, IMPORT_ROWS as u64 + 1);
                            CellEvidence::Sqlite
                        }),
                    }
                },
                |trial| capture.save_trial(trial),
            )
            .await;
            capture
                .capture_warm_measurements(&gate, healthy_view.as_str())
                .await;
            controller.shutdown().await.unwrap();
            capture.finish();
        })
        .await;
}
