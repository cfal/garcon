use garcon_ledger::storage_gate::{IoKind, hold_io_for_test};
use rusqlite::{Connection, OpenFlags};

use super::{
    held::{CellEvidence, CellTrial, observe_sqlite, run_cell, wait_for_sqlite_hold},
    lifecycle_report::LifecycleCapture,
    *,
};

const IMPORT_ROWS: usize = 521;

struct RestoreHistory<'a>(&'a Provider, Vec<AgentImportedTranscriptRow>);

impl Drop for RestoreHistory<'_> {
    fn drop(&mut self) {
        self.0.history.replace(std::mem::take(&mut self.1));
    }
}

pub(super) async fn capture_bulk_staging(
    gate: &Gate<'_>,
    healthy_view: &str,
    provider: &Provider,
    capture: &mut LifecycleCapture,
) {
    let _history = RestoreHistory(
        provider,
        provider.history.replace(
            (0..IMPORT_ROWS)
                .map(|row| imported("assistant-message", AT, &format!("Synthetic answer {row}")))
                .collect(),
        ),
    );
    run_cell(
        gate,
        healthy_view,
        "Bulk staging",
        &[],
        async |trial| {
            let chat = format!(
                "{:016}",
                2_111_111_111_111_100u64 + u64::from(trial.held) * 20 + trial.number as u64
            );
            let mut entry = NewChatRegistryEntry::new(
                ChatId::parse_str(&chat).unwrap(),
                AGENT.into(),
                MODEL.into(),
                gate.root.to_str().unwrap().into(),
                ChatPreambleSelection {
                    revision: 0,
                    ordered_preamble_ids: vec![],
                },
            );
            let established = session();
            entry.entry.agent_session_id = Some(established.agent_session_id.clone());
            entry.entry.native_session = established.native_session.clone();
            entry.entry.agent_settings_by_id.insert(AGENT.into(), settings());
            entry.entry.agent_ownership_epoch = "staging-gate-epoch".into();
            let registry = gate.controller.chats().registry();
            registry.add_chat(entry).unwrap();
            registry.flush().await.unwrap();
            let key = gate.store.register_chat_key(&chat).unwrap();
            let path = gate.database(&chat);
            assert!(!path.exists(), "adoption must start cold");
            let entered = if trial.held {
                wait_for_sqlite_hold(hold_io_for_test(IoKind::BulkStage, path.clone()).unwrap())
            } else {
                observe_sqlite(gate.recorder, path.clone(), IoKind::BulkStage)
            };
            CellTrial {
                entered,
                run: Box::pin(async move {
                    let (status, response) = gate.client.exchange(
                        "GET", &format!("chats/messages?chatId={chat}&limit=1"), Value::Null,
                    ).await;
                    assert_eq!(status, 200, "{response}");
                    let current = gate.store.existing_current_view(&chat).unwrap().unwrap();
                    assert_eq!(response["transcriptViewId"], current.view_id.as_str());
                    let reader = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
                    let count: i64 = reader.query_row(
                        "SELECT count(*) FROM transcript_rows WHERE view_id = ?",
                        [current.view_id.as_str()], |row| row.get(0),
                    ).unwrap();
                    assert_eq!(count, IMPORT_ROWS as i64 + 1);
                    let pin = gate.store.probe_existing_pinned(&key).await.unwrap().unwrap();
                    let session = gate.store.current_session(&chat).unwrap().unwrap();
                    assert_eq!(session.ordinal, 1);
                    assert!(matches!(session.data, LedgerRowData::Session { detail } if detail == established));
                    drop(pin);
                    let cached = gate.controller.chats().registry().get_chat(&chat).unwrap();
                    assert_eq!(cached.agent_session_id.as_deref(), Some(established.agent_session_id.as_str()));
                    assert_eq!(cached.native_session, established.native_session);
                    CellEvidence::Sqlite
                }),
            }
        },
        |trial| capture.save_trial(trial),
    )
    .await;
}
