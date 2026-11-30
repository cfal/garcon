use std::collections::HashMap;

use garcon_contract::chat_search::{
    CHAT_SEARCH_MAX_FAILED_CHAT_DETAILS, ChatSearchFailedChat, ChatSearchFailureStage,
    ChatSearchIndexStatus, TranscriptSearchAllowedChat, classify_chat_search_failure_recovery,
};
use garcon_js::trim;
use rusqlite::Connection;

use super::execution::SearchError;
use crate::schema::{MAX_SAFE_ORDINAL, read_counter};

pub(super) fn prepare_allowed(
    input: &[TranscriptSearchAllowedChat],
) -> Result<Vec<TranscriptSearchAllowedChat>, SearchError> {
    let mut prepared = Vec::with_capacity(input.len());
    let mut positions = HashMap::<&str, usize>::new();
    for entry in input {
        let chat = trim(&entry.chat_id);
        let view = trim(&entry.transcript_view_id);
        if chat.is_empty() || view.is_empty() {
            continue;
        }
        if entry.through_ordinal > MAX_SAFE_ORDINAL {
            return Err(SearchError::AllowlistFrontier);
        }
        if let Some(&index) = positions.get(chat) {
            let previous: &TranscriptSearchAllowedChat = &prepared[index];
            if previous.transcript_view_id != view
                || previous.through_ordinal != entry.through_ordinal
            {
                return Err(SearchError::ContradictoryAllowlist);
            }
            continue;
        }
        positions.insert(chat, prepared.len());
        prepared.push(TranscriptSearchAllowedChat {
            chat_id: chat.to_owned(),
            transcript_view_id: view.to_owned(),
            through_ordinal: entry.through_ordinal,
        });
    }
    Ok(prepared)
}

pub(super) fn stage_allowed(
    db: &Connection,
    allowed: &[TranscriptSearchAllowedChat],
) -> Result<(), SearchError> {
    db.execute_batch(
        "CREATE TEMP TABLE IF NOT EXISTS search_allowed_chats (
            chat_id TEXT PRIMARY KEY,
            transcript_view_id TEXT NOT NULL,
            through_ordinal INTEGER NOT NULL
        ) WITHOUT ROWID, STRICT;
        DELETE FROM temp.search_allowed_chats;",
    )?;
    db.prepare_cached(
        "INSERT INTO temp.search_allowed_chats(chat_id, transcript_view_id, through_ordinal)
         SELECT json_extract(value, '$.chatId'), json_extract(value, '$.transcriptViewId'),
           json_extract(value, '$.throughOrdinal') FROM json_each(?)",
    )?
    .execute([serde_json::to_string(allowed)?])?;
    Ok(())
}

pub(super) fn index_status(
    db: &Connection,
    allowed_count: u64,
) -> Result<ChatSearchIndexStatus, SearchError> {
    let mut status = ChatSearchIndexStatus {
        indexed_chat_count: 0,
        pending_chat_count: 0,
        failed_chat_count: 0,
        unindexed_chat_count: 0,
        unsupported_chat_count: 0,
        results_truncated: false,
        failed_chats: Vec::new(),
        failed_chats_omitted_count: 0,
    };
    if allowed_count == 0 {
        return Ok(status);
    }

    let snapshot = db.unchecked_transaction()?;
    (status.indexed_chat_count, status.failed_chat_count) = snapshot
        .prepare_cached(
            "SELECT
            COALESCE(SUM(CASE WHEN state.status = 'indexed'
              AND state.indexed_through >= allowed.through_ordinal THEN 1 ELSE 0 END), 0),
            COALESCE(SUM(CASE WHEN state.status = 'failed' THEN 1 ELSE 0 END), 0)
         FROM temp.search_allowed_chats allowed
         LEFT JOIN search_chat_state state ON state.chat_id = allowed.chat_id
            AND state.transcript_view_id = allowed.transcript_view_id",
        )?
        .query_row([], |row| Ok((read_counter(row, 0)?, read_counter(row, 1)?)))?;
    status.failed_chats = snapshot
        .prepare_cached(
            "SELECT state.chat_id, state.transcript_view_id, state.indexed_through,
            state.target_through, state.last_error_code
         FROM temp.search_allowed_chats allowed
         JOIN search_chat_state state ON state.chat_id = allowed.chat_id
            AND state.transcript_view_id = allowed.transcript_view_id
         WHERE state.status = 'failed'
         ORDER BY state.chat_id ASC LIMIT ?",
        )?
        .query_map([CHAT_SEARCH_MAX_FAILED_CHAT_DETAILS as i64], |row| {
            let stage = ChatSearchFailureStage::Indexing;
            let error_code = row
                .get::<_, Option<String>>(4)?
                .unwrap_or_else(|| "SEARCH_INDEX_FAILED".to_owned());
            let recovery = classify_chat_search_failure_recovery(&stage, &error_code);
            Ok(ChatSearchFailedChat {
                chat_id: row.get(0)?,
                transcript_view_id: row.get(1)?,
                stage,
                error_code,
                indexed_through_ordinal: Some(read_counter(row, 2)?),
                target_through_ordinal: Some(read_counter(row, 3)?),
                recovery,
            })
        })?
        .collect::<Result<_, _>>()?;
    snapshot.commit()?;
    status.failed_chats_omitted_count = status
        .failed_chat_count
        .saturating_sub(status.failed_chats.len() as u64);
    status.pending_chat_count =
        allowed_count.saturating_sub(status.indexed_chat_count + status.failed_chat_count);
    Ok(status)
}

#[cfg(test)]
mod tests {
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };

    use garcon_contract::chat_search::{ChatSearchResultMode, compile_chat_search_query};
    use garcon_js::clock::ManualClock;
    use rusqlite::hooks::{AuthAction, AuthContext, Authorization};

    use crate::{
        query::{SearchIndexOptions, TranscriptSearchOrder, search_transcript_index_v1},
        schema::{mark_chat_failed, open_search_database, open_search_read_database},
        worker_protocol::{ReaderEvent, WorkerIdentity, valid_reader_event},
    };

    use super::*;

    #[test]
    fn reads_failure_counts_and_details_from_one_database_snapshot() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("index.sqlite");
        let writer = open_search_database(&path).unwrap().db;
        let mut reader = open_search_read_database(&path).unwrap();
        let chat_id = "1785337200123456";
        let view = "view-1";
        let allowed = [TranscriptSearchAllowedChat {
            chat_id: chat_id.into(),
            transcript_view_id: view.into(),
            through_ordinal: 0,
        }];
        let injected = Arc::new(AtomicBool::new(false));
        let did_inject = injected.clone();
        // The detail query first reads last_error_code after the count query has run.
        reader
            .authorizer(Some(move |context: AuthContext<'_>| {
                if matches!(
                    context.action,
                    AuthAction::Read {
                        table_name: "search_chat_state",
                        column_name: "last_error_code"
                    }
                ) && !did_inject.swap(true, Ordering::Relaxed)
                {
                    mark_chat_failed(
                        &writer,
                        chat_id,
                        view,
                        "SEARCH_ROW_INVALID",
                        &ManualClock::new(0),
                    )
                    .unwrap();
                }
                Authorization::Allow
            }))
            .unwrap();

        let query = compile_chat_search_query("", None);
        let search = || {
            search_transcript_index_v1(
                &reader,
                SearchIndexOptions {
                    query: &query,
                    allowed_chats: &allowed,
                    order: TranscriptSearchOrder::Relevance,
                    mode: ChatSearchResultMode::Page,
                    offset: None,
                    limit: None,
                    snippet_limit: None,
                },
            )
            .unwrap()
        };
        let before = search();
        assert!(injected.load(Ordering::Relaxed));
        assert_eq!(before.index.failed_chat_count, 0);
        assert!(before.index.failed_chats.is_empty());
        assert_eq!(before.index.failed_chats_omitted_count, 0);
        assert_eq!(before.index.pending_chat_count, 1);
        assert!(valid_reader_event(
            &ReaderEvent::SearchResult(before),
            WorkerIdentity {
                epoch: 1,
                request_id: 1,
            }
        ));

        let after = search();
        assert_eq!(after.index.failed_chat_count, 1);
        assert_eq!(after.index.failed_chats.len(), 1);
        assert_eq!(after.index.failed_chats[0].chat_id, chat_id);
    }
}
