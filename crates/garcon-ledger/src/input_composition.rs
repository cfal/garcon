use garcon_contract::chat_message_coercion::ChatContentMode;
use rusqlite::{Row, params};
use std::collections::HashSet;

use crate::{
    codec::decode_stored_ledger_row,
    connection_entry::ConnectionEntry,
    contracts::{
        LedgerRow, LedgerRowData, RunOutcome, TranscriptViewId, is_presentation_only_provider_row,
    },
    sqlite_operations::{LedgerResult, as_error, bind_ordinal, read_stored_row, run_query},
};

pub fn read_resend_candidates(
    entry: &ConnectionEntry,
    view_id: &TranscriptViewId,
    through_ordinal: Option<u64>,
) -> LedgerResult<Vec<LedgerRow>> {
    let sql = if through_ordinal.is_some() {
        "SELECT view_id, ordinal, kind, at, client_message_id, payload_json
         FROM transcript_rows WHERE view_id = ? AND ordinal <= ? ORDER BY ordinal DESC"
    } else {
        "SELECT view_id, ordinal, kind, at, client_message_id, payload_json
         FROM transcript_rows WHERE view_id = ? ORDER BY ordinal DESC"
    };
    let mut statement = entry.db.prepare(sql).map_err(as_error)?;
    let rows = match through_ordinal {
        Some(ordinal) => statement.query(params![view_id.as_str(), bind_ordinal(ordinal)]),
        None => statement.query([view_id.as_str()]),
    }
    .map_err(as_error)?;
    collect_resend_candidates(rows, None)
}

pub fn compose_input_prompt(
    entry: &ConnectionEntry,
    view_id: &TranscriptViewId,
    current: &LedgerRow,
    excluded_ordinals: Option<&HashSet<u64>>,
) -> LedgerResult<Vec<LedgerRow>> {
    run_query(|| -> LedgerResult<_> {
        let mut statement = entry.db.prepare(
            "
      SELECT view_id, ordinal, kind, at, client_message_id, payload_json
      FROM transcript_rows
      WHERE view_id = ? AND ordinal < ?
      ORDER BY ordinal DESC
    ",
        )?;
        let rows = statement.query(params![view_id.as_str(), bind_ordinal(current.ordinal)])?;
        let mut prompt = collect_resend_candidates(rows, excluded_ordinals)?;
        prompt.push(current.clone());
        Ok(prompt)
    })
}

fn collect_resend_candidates(
    mut rows: rusqlite::Rows<'_>,
    excluded_ordinals: Option<&HashSet<u64>>,
) -> LedgerResult<Vec<LedgerRow>> {
    let mut result = Vec::new();
    while let Some(row) = rows.next().map_err(as_error)? {
        let row = decode_candidate(row)?;
        match &row.data {
            LedgerRowData::UserInput { detail } => {
                if detail
                    .message
                    .metadata
                    .as_ref()
                    .and_then(|metadata| metadata.content_mode)
                    != Some(ChatContentMode::Literal)
                    && !excluded_ordinals.is_some_and(|ordinals| ordinals.contains(&row.ordinal))
                {
                    result.push(row);
                }
            }
            LedgerRowData::RunEnded {
                outcome: RunOutcome::Interrupted,
                ..
            } => {}
            LedgerRowData::ProviderRow { .. } if is_presentation_only_provider_row(&row) => {}
            LedgerRowData::ProviderRow { .. }
            | LedgerRowData::PermissionRequested { .. }
            | LedgerRowData::RunEnded { .. } => break,
            _ => {}
        }
    }
    result.reverse();
    Ok(result)
}

fn decode_candidate(row: &Row<'_>) -> LedgerResult<LedgerRow> {
    Ok(decode_stored_ledger_row(
        &read_stored_row(row).map_err(as_error)?,
    )?)
}

#[cfg(test)]
mod measurement {
    use super::*;
    use std::{rc::Rc, time::Instant};

    use garcon_contract::chat_types::{ChatMessage, parse_chat_message};
    use serde_json::json;
    use tokio::task::LocalSet;

    use crate::{
        contracts::LedgerRowDraft,
        input_submission::input_detail,
        sqlite_operations::run_transaction,
        store::{InitializeViewInput, TranscriptLedgerStore, TranscriptLedgerStoreOptions},
    };

    #[tokio::test]
    #[ignore = "measures loop time on a warm literal-only ledger"]
    async fn measure_literal_history_scans() {
        LocalSet::new().run_until(measure_on_managed_writer()).await;
    }

    async fn measure_on_managed_writer() {
        const AT: &str = "2026-01-01T00:00:00.000Z";
        let draft = |literal| {
            let mut message = json!({
                "type": "user-message",
                "timestamp": AT,
                "content": "Synthetic input",
            });
            if literal {
                message["metadata"] = json!({"contentMode": "literal"});
            }
            let Some(ChatMessage::User(user)) = parse_chat_message(&message).unwrap() else {
                panic!("expected user-message");
            };
            LedgerRowDraft {
                at: AT.into(),
                provider_meta: None,
                data: LedgerRowData::UserInput {
                    detail: input_detail(user, vec![], None, false),
                },
            }
        };

        for count in [1_000, 10_000, 100_000] {
            let root = tempfile::tempdir().unwrap();
            let store = Rc::new(
                TranscriptLedgerStore::new_managed(
                    root.path().to_str().unwrap(),
                    TranscriptLedgerStoreOptions::default(),
                )
                .unwrap(),
            );
            let key = store.register_chat_key("chat").unwrap();
            let pin = store.ensure_open_pinned(&key).await.unwrap();
            let view = store
                .initialize_current_view(
                    "chat",
                    InitializeViewInput {
                        view_id: None,
                        content_start_ordinal: 1,
                        rows: &[],
                    },
                )
                .unwrap()
                .view_id;
            let rows = vec![draft(true); 1_000];
            for _ in 0..count / rows.len() {
                store.append("chat", &view, &rows).unwrap();
            }

            let current = crate::staging_views::materialize_rows(
                &view,
                &crate::staging_views::encode_drafts(&[draft(false)]).unwrap(),
                count as u64 + 1,
            )
            .unwrap()
            .pop()
            .unwrap();
            let (mut compose, mut resend) = (Vec::new(), Vec::new());
            store
                .read("chat", |entry| {
                    for sample in 0..=10 {
                        let (compose_time, prompt) = run_transaction(&entry.db, || {
                            let started = Instant::now();
                            let prompt = compose_input_prompt(entry, &view, &current, None)?;
                            Ok((started.elapsed(), prompt))
                        })?;
                        assert_eq!(prompt, std::slice::from_ref(&current));
                        let started = Instant::now();
                        let candidates = read_resend_candidates(entry, &view, None)?;
                        let resend_time = started.elapsed();
                        assert!(candidates.is_empty());
                        if sample > 0 {
                            compose.push(compose_time);
                            resend.push(resend_time);
                        }
                    }
                    Ok(())
                })
                .unwrap();
            drop(pin);
            store.close_managed_for_shutdown().await.unwrap();
            let summary = |mut samples: Vec<std::time::Duration>| {
                samples.sort_unstable();
                let ms = |i: usize| samples[i].as_secs_f64() * 1000.0;
                (ms(0), (ms(4) + ms(5)) / 2.0, ms(9))
            };
            println!(
                "{count} rows, min/median/max ms: compose={:.3?} resend={:.3?}",
                summary(compose),
                summary(resend)
            );
        }
    }
}
