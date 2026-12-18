use std::ops::ControlFlow;

use garcon_contract::{
    chat_types::{UserMessage, parse_chat_message},
    preambles::PendingPreambleBoundary,
    transcript_anchor_page::TranscriptAnchorDirection,
};
use rusqlite::{Connection, params};
use serde_json::{Value, json};

use super::test_support::{AT, ended, insert_legacy_rows, notice, session, ticket};
use super::*;
use crate::{
    anchor_page::{AnchorBatchStop, AnchorScanInput, AnchorScanProgress, read_anchor_batch},
    blocks::{BlockDecoder, BlockEncoder, BlockRowRef},
    codec::{StoredLedgerRow, decode_stored_ledger_row},
    connection_entry::LedgerDatabase,
    connection_setup::create_legacy_schema,
    contracts::{
        LedgerRowData, LedgerRowDraft, NativeActivityProviderWatermark, RunOrigin, RunOutcome,
        TranscriptView, TranscriptViewId, TranscriptViewStatus, transcript_view_id,
    },
    directories::LedgerFormat,
    input_composition::ResendCache,
    input_submission::{input_detail, read_submission},
    native_activity_query::read_provider_activity_watermark,
    preamble_application::has_preamble_boundary_proof,
    projection::read_preview_edges,
    raw_page::read_raw_page,
    session_query::find_current_session,
    sqlite_operations::{StorageError, next_ordinal, run_transaction},
    staging_views::{BoundedPage, encode_drafts, insert_encoded_rows, read_bounded_stored_page},
    ticket_outcome_query::find_ticket_outcome_ordinal,
};

const VIEW: &str = "parity-view";

fn view_id() -> TranscriptViewId {
    transcript_view_id(VIEW).unwrap()
}

fn provider(message: Value) -> LedgerRowDraft {
    LedgerRowDraft {
        at: AT.into(),
        provider_meta: Some(json!({"synthetic": 1e21}).into()),
        data: LedgerRowData::ProviderRow {
            message: parse_chat_message(&message).unwrap().unwrap(),
        },
    }
}

fn assistant(content: &str) -> LedgerRowDraft {
    provider(json!({"type": "assistant-message", "timestamp": AT, "content": content}))
}

fn input(
    client_message_id: Option<&str>,
    boundary: Option<PendingPreambleBoundary>,
) -> LedgerRowDraft {
    let mut detail = input_detail(
        UserMessage {
            timestamp: AT.into(),
            content: "synthetic \u{1f642} input".into(),
            images: None,
            metadata: None,
            presentation: None,
        },
        Vec::new(),
        client_message_id.map(str::to_owned),
        false,
    );
    detail.preamble_boundary = boundary;
    LedgerRowDraft {
        at: AT.into(),
        provider_meta: None,
        data: LedgerRowData::UserInput { detail },
    }
}

fn epoch(kind: &str, ownership_epoch: &str) -> PendingPreambleBoundary {
    let ownership_epoch = ownership_epoch.to_owned();
    match kind {
        "new-chat" => PendingPreambleBoundary::NewChat { ownership_epoch },
        "fork" => PendingPreambleBoundary::Fork { ownership_epoch },
        "continuation" => PendingPreambleBoundary::Continuation { ownership_epoch },
        _ => PendingPreambleBoundary::AgentSwitch { ownership_epoch },
    }
}

fn selection(ownership_epoch: &str, selection_revision: u64) -> PendingPreambleBoundary {
    PendingPreambleBoundary::SelectionChange {
        ownership_epoch: ownership_epoch.into(),
        selection_revision,
    }
}

fn transcript() -> Vec<LedgerRowDraft> {
    let mut rows = vec![
        notice(json!({"type": "chat-id-request"})),
        session("first"),
        input(Some("c1"), Some(epoch("new-chat", "e1"))),
        assistant("reply"),
        ended(RunOutcome::Finished, RunOrigin::Provider),
        ticket(VIEW, json!(3)),
        ticket("other-view", json!(3)),
        ticket(VIEW, json!(3)),
        input(Some("c2"), Some(selection("e1", 4))),
        provider(json!({"type": "user-message", "timestamp": AT, "content": "native"})),
        ended(RunOutcome::Interrupted, RunOrigin::Core),
        session("second"),
        notice(json!({"type": "agent-start-outcome", "nativeResultInput": true})),
        input(None, None),
        ended(RunOutcome::Failed, RunOrigin::Provider),
        notice(json!({"type": "chat-id-discovery-failure", "reason": "disabled"})),
        notice(json!({})),
        ticket(VIEW, json!(9.5)),
        input(Some("c3"), Some(epoch("fork", "e2"))),
        input(Some("c4"), Some(selection("e2", 7))),
    ];
    for index in 0..150 {
        rows.push(assistant(&"\u{754c}x".repeat(index * 97 % 1500)));
    }
    rows.push(assistant(&"y".repeat(700 * 1024)));
    rows.push(input(Some("c5"), Some(epoch("agent-switch", "e3"))));
    for index in 0..70 {
        rows.push(assistant(&format!("tail {index}")));
    }
    rows.push(ended(RunOutcome::Finished, RunOrigin::Core));
    rows.push(notice(json!({"type": "garcon-command-rejection-input"})));
    rows
}

fn legacy_ledger(rows: &[LedgerRowDraft]) -> Connection {
    let db = Connection::open_in_memory().unwrap();
    create_legacy_schema(&db).unwrap();
    db.execute(
        "INSERT INTO transcript_views(view_id, status, created_at, content_start_ordinal)
         VALUES (?, 'current', ?, 1)",
        params![VIEW, AT],
    )
    .unwrap();
    insert_legacy_rows(&db, VIEW, 1, rows);
    db
}

fn v4_ledger() -> Connection {
    let db = Connection::open_in_memory().unwrap();
    schema::prepare_new_file(&db).unwrap();
    db.execute_batch("PRAGMA foreign_keys = ON").unwrap();
    schema::create_schema(&db).unwrap();
    db.execute(
        "INSERT INTO transcript_views(view_id, status, created_at, content_start_ordinal)
         VALUES (?, 'current', ?, 1)",
        params![VIEW, AT],
    )
    .unwrap();
    db
}

fn append(db: &Connection, rows: &[LedgerRowDraft], first_ordinal: u64) {
    let decoder = BlockDecoder::default();
    let encoded = encode_drafts(rows).unwrap();
    run_transaction(db, || {
        insert_encoded_rows(v4(db, &decoder), &view_id(), &encoded, first_ordinal)
    })
    .unwrap();
}

fn seal(db: &Connection) -> usize {
    run_transaction(db, || {
        seal_complete_blocks(
            db,
            require_view_seq(db, VIEW)?,
            &mut BlockEncoder::new()?,
            usize::MAX,
        )
    })
    .unwrap()
    .rows
}

fn v4<'a>(db: &'a Connection, decoder: &'a BlockDecoder) -> LedgerDatabase<'a> {
    LedgerDatabase::new(db, LedgerFormat::V4, decoder)
}

fn legacy<'a>(db: &'a Connection, decoder: &'a BlockDecoder) -> LedgerDatabase<'a> {
    LedgerDatabase::new(db, LedgerFormat::Legacy, decoder)
}

fn block_count(db: &Connection) -> i64 {
    db.query_row("SELECT count(*) FROM transcript_blocks", [], |row| {
        row.get(0)
    })
    .unwrap()
}

fn tail_count(db: &Connection) -> i64 {
    db.query_row("SELECT count(*) FROM transcript_rows", [], |row| row.get(0))
        .unwrap()
}

fn current(content_start_ordinal: u64) -> TranscriptView {
    TranscriptView {
        view_id: view_id(),
        status: TranscriptViewStatus::Current,
        created_at: AT.into(),
        content_start_ordinal,
    }
}

fn page(database: LedgerDatabase<'_>, after: u64, through: u64) -> BoundedPage<StoredLedgerRow> {
    read_bounded_stored_page(database, &view_id(), after, through).unwrap()
}

fn anchor(database: LedgerDatabase<'_>, input: AnchorScanInput) -> Option<Value> {
    let result = read_anchor_batch(
        database,
        &view_id(),
        &input,
        AnchorScanProgress {
            cursor_ordinal: input.cursor_ordinal,
            anchors_remaining: input.anchors_remaining,
        },
        || false,
    );
    let backward = input.direction == TranscriptAnchorDirection::Backward;
    if (backward && input.cursor_ordinal == 0)
        || (!backward && input.cursor_ordinal > input.watermark_ordinal)
    {
        assert!(result.is_err(), "{input:?}");
        return None;
    }
    let batch = result.unwrap();
    let mut cursor = input.cursor_ordinal;
    for row in &batch.rows {
        cursor = if backward { cursor - 1 } else { cursor + 1 };
        assert_eq!(row.ordinal, cursor);
    }
    assert_eq!(batch.progress.cursor_ordinal, cursor);
    match batch.stop {
        AnchorBatchStop::Exhausted => {
            assert_eq!(cursor, if backward { 1 } else { input.watermark_ordinal })
        }
        AnchorBatchStop::Yield => assert_eq!(batch.rows.len(), 200),
        AnchorBatchStop::Complete => assert_eq!(batch.progress.anchors_remaining, 0),
    }
    Some(serde_json::to_value(batch).unwrap())
}

fn parity_ledgers() -> (Connection, Connection, u64) {
    let rows = transcript();
    let legacy = legacy_ledger(&rows);
    let modern = v4_ledger();
    let split = 172;
    append(&modern, &rows[..split], 1);
    assert_eq!(seal(&modern), 171);
    append(&modern, &rows[split..], split as u64 + 1);
    assert_eq!(block_count(&modern), 4);
    assert_eq!(tail_count(&modern), rows.len() as i64 - 171);
    (legacy, modern, rows.len() as u64)
}

#[test]
fn sealed_and_tail_rows_read_exactly_like_the_legacy_layout() {
    let (legacy_db, v4_db, last) = parity_ledgers();
    let legacy_decoder = BlockDecoder::default();
    let decoder = BlockDecoder::default();
    let old = legacy(&legacy_db, &legacy_decoder);
    let modern = v4(&v4_db, &decoder);
    assert_eq!(next_ordinal(old, VIEW).unwrap(), last + 1);
    assert_eq!(next_ordinal(modern, VIEW).unwrap(), last + 1);
    let mut after = 0;
    let mut legacy_rows = Vec::new();
    loop {
        let expected = page(old, after, last);
        let actual = page(modern, after, last);
        assert_eq!(actual.rows, expected.rows, "after {after}");
        assert_eq!(actual.exhausted, expected.exhausted, "after {after}");
        after = expected
            .rows
            .last()
            .map_or(after, |row| row.ordinal.0 as u64);
        legacy_rows.extend(expected.rows);
        if expected.exhausted {
            break;
        }
    }
    assert_eq!(legacy_rows.len() as u64, last);
    let rows = ViewRows::open(&v4_db, VIEW, &decoder).unwrap().unwrap();
    for ordinal in 0..=last + 1 {
        assert_eq!(
            rows.row(ordinal).unwrap(),
            ordinal
                .checked_sub(1)
                .and_then(|index| legacy_rows.get(index as usize).cloned()),
            "ordinal {ordinal}"
        );
    }
    for after in [
        0,
        1,
        19,
        20,
        63,
        64,
        65,
        127,
        128,
        129,
        169,
        170,
        171,
        last - 1,
        last,
    ] {
        for through in [
            after,
            after + 1,
            after + 63,
            after + 64,
            after + 65,
            last,
            last + 5,
        ] {
            assert_eq!(
                page(modern, after, through).rows,
                page(old, after, through).rows,
                "{after}..={through}"
            );
        }
    }
    for limit in [1, 7, 64, 65, 200, 1000] {
        for before in [
            None,
            Some(1),
            Some(2),
            Some(65),
            Some(130),
            Some(171),
            Some(last),
            Some(last + 1),
        ] {
            let expected = read_raw_page(old, &view_id(), limit, before).unwrap();
            let actual = read_raw_page(modern, &view_id(), limit, before).unwrap();
            assert_eq!(actual, expected, "limit {limit} before {before:?}");
        }
    }
    for direction in [
        TranscriptAnchorDirection::Forward,
        TranscriptAnchorDirection::Backward,
    ] {
        for cursor in [0, 1, 20, 64, 150, 171, last, last + 1] {
            for anchors_remaining in [0, 1, 5, 300] {
                let input = AnchorScanInput {
                    direction,
                    cursor_ordinal: cursor,
                    watermark_ordinal: last,
                    anchors_remaining,
                };
                assert_eq!(anchor(modern, input), anchor(old, input), "{input:?}");
            }
        }
    }
    for edge in [last, 40, 3] {
        assert_eq!(
            serde_json::to_value(read_preview_edges(modern, &view_id(), edge).unwrap()).unwrap(),
            serde_json::to_value(read_preview_edges(old, &view_id(), edge).unwrap()).unwrap(),
            "preview through {edge}"
        );
    }
    for tip in [last, last - 1, 172, 171, 25, 10, 3] {
        assert_eq!(
            format!("{:?}", ResendCache::load(modern, &view_id(), tip).unwrap()),
            format!("{:?}", ResendCache::load(old, &view_id(), tip).unwrap()),
            "resend tip {tip}"
        );
    }
}

#[test]
fn lookup_tables_answer_the_legacy_json_queries() {
    let (legacy_db, v4_db, last) = parity_ledgers();
    let legacy_decoder = BlockDecoder::default();
    let decoder = BlockDecoder::default();
    let old = legacy(&legacy_db, &legacy_decoder);
    let modern = v4(&v4_db, &decoder);
    for content_start in [1, 2, 3, 12, 13, 14, 17, 18, 171, last, last + 1] {
        let view = current(content_start);
        assert_eq!(
            find_current_session(modern, &view).unwrap(),
            find_current_session(old, &view).unwrap(),
            "session from {content_start}"
        );
        assert_eq!(
            read_provider_activity_watermark(modern, &view_id(), content_start).unwrap(),
            read_provider_activity_watermark(old, &view_id(), content_start).unwrap(),
            "provider activity from {content_start}"
        );
    }
    for client_message_id in ["c1", "c2", "c3", "c4", "c5", "missing", ""] {
        assert_eq!(
            read_submission(modern, &view_id(), client_message_id).unwrap(),
            read_submission(old, &view_id(), client_message_id).unwrap(),
            "{client_message_id}"
        );
    }
    for request_ordinal in [1, 3, 9, 10] {
        assert_eq!(
            find_ticket_outcome_ordinal(modern, VIEW, request_ordinal).unwrap(),
            find_ticket_outcome_ordinal(old, VIEW, request_ordinal).unwrap(),
            "ticket {request_ordinal}"
        );
    }
    assert_eq!(
        find_ticket_outcome_ordinal(modern, VIEW, 3).unwrap(),
        Some(6)
    );
    let boundaries = [
        epoch("new-chat", "e1"),
        epoch("new-chat", "e2"),
        epoch("fork", "e2"),
        epoch("fork", "e1"),
        epoch("continuation", "e1"),
        epoch("agent-switch", "e3"),
        selection("e1", 4),
        selection("e1", 5),
        selection("e2", 7),
        selection("e3", 7),
    ];
    for boundary in boundaries {
        assert_eq!(
            has_preamble_boundary_proof(modern, &view_id(), &boundary).unwrap(),
            has_preamble_boundary_proof(old, &view_id(), &boundary).unwrap(),
            "{boundary:?}"
        );
    }
}

#[test]
fn provider_activity_watermarks_match_legacy_at_each_append_prefix() {
    let decoder = BlockDecoder::default();
    let legacy_decoder = BlockDecoder::default();
    let legacy_db = legacy_ledger(&[]);
    let v4_db = v4_ledger();
    let view = view_id();
    let assert_prefix = |head, watermark: Option<&NativeActivityProviderWatermark>| {
        for content_start in 1..=head + 1 {
            let expected = watermark.filter(|mark| mark.ordinal >= content_start);
            for database in [legacy(&legacy_db, &legacy_decoder), v4(&v4_db, &decoder)] {
                let actual =
                    read_provider_activity_watermark(database, &view, content_start).unwrap();
                assert_eq!(
                    actual.as_ref(),
                    expected,
                    "{:?} prefix {head}, content start {content_start}",
                    database.format
                );
            }
        }
    };
    let cases = [
        (notice(json!({})), false),
        (input(Some("submitted"), None), false),
        (session("native"), true),
        (assistant("reply"), true),
        (ended(RunOutcome::Finished, RunOrigin::Core), false),
        (ended(RunOutcome::Finished, RunOrigin::Provider), true),
        (input(None, None), true),
        (notice(json!({"type": "script-request"})), true),
        (notice(json!({"type": "script-outcome"})), false),
        (
            notice(json!({"type": "script-outcome", "nativeResultInput": true})),
            true,
        ),
        (
            notice(json!({"type": "script-outcome", "nativeResultInput": false})),
            false,
        ),
        (
            notice(json!({"type": "script-update", "nativeResultInput": true})),
            true,
        ),
        (
            notice(json!({"type": "script-update", "nativeResultInput": false})),
            false,
        ),
        (notice(json!({"type": "chat-id-request"})), true),
        (
            notice(json!({"type": "agent-start-outcome", "nativeResultInput": true})),
            true,
        ),
        (
            notice(json!({"type": "agent-start-outcome", "nativeResultInput": false})),
            false,
        ),
        (
            notice(json!({"type": "agent-start-outcome", "nativeResultInput": 1})),
            false,
        ),
        (
            notice(json!({"type": "chat-id-discovery-failure", "reason": "disabled"})),
            true,
        ),
        (
            notice(json!({"type": "chat-id-discovery-failure", "reason": "other"})),
            false,
        ),
        (
            notice(json!({"type": "garcon-command-rejection-input"})),
            true,
        ),
    ];
    assert_prefix(0, None);
    let mut watermark = None;
    let count = cases.len();
    for (index, (mut draft, advances)) in cases.into_iter().enumerate() {
        let ordinal = index as u64 + 1;
        draft.at = format!("2026-12-01T00:00:{:02}.000Z", count - index);
        let rows = std::slice::from_ref(&draft);
        insert_legacy_rows(&legacy_db, VIEW, ordinal, rows);
        append(&v4_db, rows, ordinal);
        if advances {
            watermark = Some(NativeActivityProviderWatermark {
                ordinal,
                at: draft.at,
            });
        }
        assert_prefix(ordinal, watermark.as_ref());
    }
}

#[test]
fn sealed_script_update_provider_activity_matches_hot_and_legacy() {
    let decoder = BlockDecoder::default();
    let legacy_decoder = BlockDecoder::default();
    let legacy_db = legacy_ledger(&[]);
    let hot_db = v4_ledger();
    let sealed_db = v4_ledger();
    let view = view_id();
    let request_view = "41a9eae5-d032-4acd-97d9-411408afc8ae";
    let invocation = "11111111-1111-4111-8111-111111111111";
    let update = |ordinal: u64, native_result_input: Option<bool>| {
        let mut detail = json!({
            "type": "script-update",
            "invocationId": invocation,
            "requestViewId": request_view,
            "requestOrdinal": 1,
            "updateId": format!("child:{ordinal}"),
            "kind": "child",
            "status": "ok",
            "count": 1,
        });
        if let Some(native) = native_result_input {
            detail["nativeResultInput"] = json!(native);
        }
        notice(detail)
    };
    let timestamp =
        |ordinal: u64| format!("2026-12-01T00:{:02}:{:02}.000Z", ordinal / 60, ordinal % 60);
    let mut rows = vec![
        update(1, Some(true)),
        update(2, Some(false)),
        update(3, None),
    ];
    for _ in 0..60 {
        rows.push(notice(json!({})));
    }
    rows.push(update(64, Some(true)));
    assert_eq!(rows.len(), 64);
    let mut watermark = None;
    for (index, mut draft) in rows.into_iter().enumerate() {
        let ordinal = index as u64 + 1;
        draft.at = timestamp(ordinal);
        let rows = std::slice::from_ref(&draft);
        insert_legacy_rows(&legacy_db, VIEW, ordinal, rows);
        append(&hot_db, rows, ordinal);
        append(&sealed_db, rows, ordinal);
        if matches!(ordinal, 1 | 64) {
            watermark = Some(NativeActivityProviderWatermark {
                ordinal,
                at: draft.at.clone(),
            });
        }
        for database in [
            legacy(&legacy_db, &legacy_decoder),
            v4(&hot_db, &decoder),
            v4(&sealed_db, &decoder),
        ] {
            assert_eq!(
                read_provider_activity_watermark(database, &view, 1).unwrap(),
                watermark,
                "prefix {ordinal} {:?}",
                database.format
            );
        }
    }
    assert_eq!(seal(&sealed_db), 64);
    assert_eq!(block_count(&sealed_db), 1);
    assert_eq!(tail_count(&sealed_db), 0);
    let sealed_watermark =
        read_provider_activity_watermark(v4(&sealed_db, &decoder), &view, 1).unwrap();
    assert_eq!(
        sealed_watermark,
        read_provider_activity_watermark(v4(&hot_db, &decoder), &view, 1).unwrap()
    );
    assert_eq!(
        sealed_watermark,
        read_provider_activity_watermark(legacy(&legacy_db, &legacy_decoder), &view, 1).unwrap()
    );
    for content_start in 1..=65 {
        let expected = sealed_watermark
            .as_ref()
            .filter(|mark| mark.ordinal >= content_start)
            .cloned();
        for database in [
            legacy(&legacy_db, &legacy_decoder),
            v4(&hot_db, &decoder),
            v4(&sealed_db, &decoder),
        ] {
            assert_eq!(
                read_provider_activity_watermark(database, &view, content_start).unwrap(),
                expected,
                "sealed content start {content_start} {:?}",
                database.format
            );
        }
    }
    let hot_rows = page(v4(&hot_db, &decoder), 0, 64).rows;
    let sealed_rows = page(v4(&sealed_db, &decoder), 0, 64).rows;
    let legacy_rows = page(legacy(&legacy_db, &legacy_decoder), 0, 64).rows;
    assert_eq!(sealed_rows.len(), 64);
    for ((hot, sealed), legacy) in hot_rows.iter().zip(&sealed_rows).zip(&legacy_rows) {
        let hot_row = decode_stored_ledger_row(hot).unwrap();
        let sealed_row = decode_stored_ledger_row(sealed).unwrap();
        let legacy_row = decode_stored_ledger_row(legacy).unwrap();
        assert_eq!(sealed_row, hot_row, "ordinal {}", sealed.ordinal);
        assert_eq!(sealed_row, legacy_row, "ordinal {}", sealed.ordinal);
        let hot_activity = is_provider_activity(&hot_row.data, hot.client_message_id.as_deref());
        let sealed_activity =
            is_provider_activity(&sealed_row.data, sealed.client_message_id.as_deref());
        let legacy_activity =
            is_provider_activity(&legacy_row.data, legacy.client_message_id.as_deref());
        assert_eq!(sealed_activity, hot_activity, "ordinal {}", sealed.ordinal);
        assert_eq!(
            sealed_activity, legacy_activity,
            "ordinal {}",
            sealed.ordinal
        );
        match sealed.ordinal.0 as u64 {
            1 | 64 => assert!(sealed_activity),
            2 | 3 => assert!(!sealed_activity),
            _ => {}
        }
    }
    let mut tail_watermark = sealed_watermark;
    for (index, mut draft) in [
        update(65, Some(false)),
        update(66, Some(true)),
        update(67, Some(false)),
    ]
    .into_iter()
    .enumerate()
    {
        let ordinal = 65 + index as u64;
        draft.at = timestamp(ordinal);
        let rows = std::slice::from_ref(&draft);
        insert_legacy_rows(&legacy_db, VIEW, ordinal, rows);
        append(&hot_db, rows, ordinal);
        append(&sealed_db, rows, ordinal);
        if ordinal == 66 {
            tail_watermark = Some(NativeActivityProviderWatermark {
                ordinal,
                at: draft.at.clone(),
            });
        }
        for database in [
            legacy(&legacy_db, &legacy_decoder),
            v4(&hot_db, &decoder),
            v4(&sealed_db, &decoder),
        ] {
            assert_eq!(
                read_provider_activity_watermark(database, &view, 1).unwrap(),
                tail_watermark,
                "tail {ordinal} {:?}",
                database.format
            );
        }
    }
}

#[test]
fn warm_pages_reuse_one_decoder_per_chat_connection() {
    use crate::connection_entry::{ConnectionEntry, ConnectionMemory};
    use garcon_base::panic_containment::test_fault;

    let [first, second] = ["first", "second"].map(|chat| {
        let db = v4_ledger();
        append(&db, &notices(130), 1);
        assert_eq!(seal(&db), 128);
        ConnectionEntry {
            chat_id: chat.into(),
            directory: String::new(),
            db,
            format: LedgerFormat::V4,
            current: Some(current(1)),
            next_ordinal: 131,
            memory: Box::<ConnectionMemory>::default(),
        }
    });
    let contexts = test_fault::count(
        crate::blocks::CREATE_DECODER,
        &format!("{:?}", std::thread::current().id()),
    );
    let page = |entry: &ConnectionEntry, before| {
        read_raw_page(entry.database(), &view_id(), 1, before)
            .unwrap()
            .rows[0]
            .ordinal
    };
    assert_eq!(page(&first, None), 130);
    assert_eq!(contexts.count(), 0);
    assert_eq!(page(&first, Some(129)), 128);
    assert_eq!(contexts.count(), 1);
    assert_eq!(page(&first, Some(65)), 64);
    assert_eq!(contexts.count(), 1, "second page created another decoder");
    assert_eq!(page(&second, Some(129)), 128);
    assert_eq!(contexts.count(), 2, "two chats shared a decoder");
    assert_eq!(page(&first, Some(2)), 1);
    assert_eq!(contexts.count(), 2);
}

#[test]
fn interleaved_view_reads_match_the_uncompressed_rows_across_block_boundaries() {
    let decoder = BlockDecoder::default();
    use crate::blocks::BLOCK_MAX_ROWS;

    let db = v4_ledger();
    db.execute(
        "INSERT INTO transcript_views(view_id, status, created_at, content_start_ordinal)
         VALUES ('neighbour', 'staging', ?, 1)",
        [AT],
    )
    .unwrap();
    let boundary = BLOCK_MAX_ROWS as u64;
    let ordinals = [1, boundary + 1, boundary, 2 * boundary, 1];
    let readers = [VIEW, "neighbour"].map(|name| {
        let id = transcript_view_id(name).unwrap();
        let rows: Vec<_> = (1..=2 * boundary + 1)
            .map(|ordinal| notice(json!({"view": name, "ordinal": ordinal})))
            .collect();
        let encoded = encode_drafts(&rows).unwrap();
        run_transaction(&db, || {
            insert_encoded_rows(v4(&db, &decoder), &id, &encoded, 1)
        })
        .unwrap();
        let reader = ViewRows::open(&db, name, &decoder).unwrap().unwrap();
        let expected = ordinals.map(|ordinal| reader.row(ordinal).unwrap().unwrap());
        let sealed = run_transaction(&db, || {
            seal_complete_blocks(&db, reader.seq(), &mut BlockEncoder::new()?, 2)
        })
        .unwrap();
        assert_eq!(sealed.blocks, 2);
        (reader, expected)
    });
    for (index, ordinal) in ordinals.into_iter().enumerate() {
        for (reader, expected) in &readers {
            assert_eq!(
                reader.row(ordinal).unwrap().unwrap(),
                expected[index],
                "interleaved block read changed the stored row"
            );
        }
    }
}

#[test]
fn a_lookup_finds_the_same_row_before_and_after_a_seal_between_two_reads() {
    let decoder = BlockDecoder::default();
    let rows = transcript();
    let db = v4_ledger();
    append(&db, &rows[..100], 1);
    let view = ViewRows::open(&db, VIEW, &decoder).unwrap().unwrap();
    let before: Vec<_> = (1..=100)
        .map(|ordinal| view.row(ordinal).unwrap())
        .collect();
    let session = find_current_session(v4(&db, &decoder), &current(1)).unwrap();
    let submission = read_submission(v4(&db, &decoder), &view_id(), "c2").unwrap();
    assert_eq!(block_count(&db), 0);
    assert_eq!(seal(&db), 64);
    assert_eq!(block_count(&db), 1);
    assert_eq!(tail_count(&db), 36);
    let after: Vec<_> = (1..=100)
        .map(|ordinal| view.row(ordinal).unwrap())
        .collect();
    assert_eq!(after, before);
    assert_eq!(
        find_current_session(v4(&db, &decoder), &current(1)).unwrap(),
        session
    );
    assert_eq!(
        read_submission(v4(&db, &decoder), &view_id(), "c2").unwrap(),
        submission
    );
    append(&db, &rows[100..130], 101);
    assert_eq!(seal(&db), 64);
    assert_eq!(view.sealed_through().unwrap(), 128);
    assert_eq!(view.last_ordinal().unwrap(), 130);
    let mut visited = Vec::new();
    view.ascending::<StorageError>(60, 70, &mut |row| {
        visited.push(row.ordinal.0 as u64);
        Ok(ControlFlow::Continue(()))
    })
    .unwrap();
    assert_eq!(visited, (61..=70).collect::<Vec<_>>());
    let mut visited = Vec::new();
    view.descending::<StorageError>(131, &mut |row| {
        visited.push(row.ordinal.0 as u64);
        Ok(if visited.len() == 5 {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        })
    })
    .unwrap();
    assert_eq!(visited, [130, 129, 128, 127, 126]);
}

#[test]
fn a_failed_append_leaves_no_row_block_or_lookup_behind() {
    let decoder = BlockDecoder::default();
    let db = v4_ledger();
    append(&db, &[input(Some("taken"), None), session("one")], 1);
    let counts = |db: &Connection| -> Vec<i64> {
        [
            "transcript_rows",
            "transcript_blocks",
            "transcript_submissions",
            "transcript_sessions",
            "transcript_ticket_outcomes",
            "transcript_preamble_boundaries",
            "transcript_activity_markers",
        ]
        .iter()
        .map(|table| {
            db.query_row(&format!("SELECT count(*) FROM {table}"), [], |row| {
                row.get(0)
            })
            .unwrap()
        })
        .collect()
    };
    let watermark = |db: &Connection| -> (Option<i64>, Option<String>) {
        db.query_row(
            "SELECT last_provider_activity_ordinal, last_provider_activity_at FROM transcript_views",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap()
    };
    let before = (counts(&db), watermark(&db));
    let rows = [
        session("two"),
        ticket(VIEW, json!(1)),
        input(Some("fresh"), Some(epoch("fork", "e9"))),
        ended(RunOutcome::Failed, RunOrigin::Provider),
        input(Some("taken"), None),
    ];
    let encoded = encode_drafts(&rows).unwrap();
    let error = Box::<dyn std::error::Error>::from(
        run_transaction(&db, || {
            insert_encoded_rows(v4(&db, &decoder), &view_id(), &encoded, 3)
        })
        .unwrap_err(),
    );
    assert!(error.to_string().contains("UNIQUE"), "{error}");
    assert_eq!((counts(&db), watermark(&db)), before);
}

#[test]
fn deleting_a_view_removes_its_rows_and_blocks_in_bounded_batches() {
    let decoder = BlockDecoder::default();
    let db = v4_ledger();
    let rows = transcript();
    append(&db, &rows, 1);
    seal(&db);
    db.execute(
        "INSERT INTO transcript_views(view_id, status, created_at, content_start_ordinal)
         VALUES ('neighbour', 'staging', ?, 1)",
        [AT],
    )
    .unwrap();
    let neighbour = transcript_view_id("neighbour").unwrap();
    let encoded = encode_drafts(&rows[..3]).unwrap();
    run_transaction(&db, || {
        insert_encoded_rows(v4(&db, &decoder), &neighbour, &encoded, 1)
    })
    .unwrap();
    let seq = require_view_seq(&db, VIEW).unwrap();
    while !run_transaction(&db, || delete_view_storage_batch(&db, seq)).unwrap() {}
    db.execute("DELETE FROM transcript_views WHERE view_id = ?", [VIEW])
        .unwrap();
    assert_eq!(block_count(&db), 0);
    assert_eq!(tail_count(&db), 3);
    for table in ["transcript_submissions", "transcript_activity_markers"] {
        let remaining: i64 = db
            .query_row(
                &format!("SELECT count(*) FROM {table} WHERE view_seq = ?"),
                [seq.value()],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(remaining, 0, "{table}");
    }
    assert_eq!(
        ViewRows::open(&db, "neighbour", &decoder)
            .unwrap()
            .unwrap()
            .last_ordinal()
            .unwrap(),
        3
    );
    db.execute(
        "DELETE FROM transcript_views WHERE view_id = 'neighbour'",
        [],
    )
    .unwrap();
    assert_eq!(tail_count(&db), 0);
}

#[test]
fn an_ordinal_outside_the_packed_range_is_refused() {
    let decoder = BlockDecoder::default();
    let db = v4_ledger();
    let seq = require_view_seq(&db, VIEW).unwrap();
    assert!(seq.row_id(0).is_err());
    assert!(seq.row_id(MAX_V4_ORDINAL + 1).is_err());
    assert_eq!(
        ordinal_of_id(seq.row_id(MAX_V4_ORDINAL).unwrap()),
        MAX_V4_ORDINAL
    );
    let view = ViewRows::open(&db, VIEW, &decoder).unwrap().unwrap();
    assert_eq!(view.row(MAX_V4_ORDINAL + 1).unwrap(), None);
    assert!(ViewRows::open(&db, "missing", &decoder).unwrap().is_none());
}

#[test]
fn a_corrupt_block_fences_reads_with_an_undecodable_row() {
    let decoder = BlockDecoder::default();
    let db = v4_ledger();
    append(&db, &transcript()[..70], 1);
    seal(&db);
    db.execute("UPDATE transcript_blocks SET payload_zstd = x'00'", [])
        .unwrap();
    let error = read_bounded_stored_page(v4(&db, &decoder), &view_id(), 0, 70).unwrap_err();
    assert!(
        error.is::<crate::errors::UndecodableLedgerRowError>(),
        "{error}"
    );
    let error: Box<dyn std::error::Error> = ViewRows::open(&db, VIEW, &decoder)
        .unwrap()
        .unwrap()
        .row(5)
        .unwrap_err()
        .into();
    assert!(
        error.is::<crate::errors::UndecodableLedgerRowError>(),
        "{error}"
    );
    assert!(
        ViewRows::open(&db, VIEW, &decoder)
            .unwrap()
            .unwrap()
            .row(66)
            .unwrap()
            .is_some()
    );
}

fn synthetic_tool_output(seed: usize, lines: usize) -> String {
    const WORDS: [&str; 12] = [
        "handler", "request", "response", "ledger", "result", "module", "config", "session",
        "error", "buffer", "stream", "value",
    ];
    (0..lines)
        .map(|line| {
            let word = WORDS[(seed * 31 + line * 7) % WORDS.len()];
            let other = WORDS[(seed * 17 + line * 11) % WORDS.len()];
            format!(
                "src/{word}/{other}_{}.rs:{}: fn {word}_{other}_{}(input: &{other}) -> Result<{word}, Error> {{ // {}",
                (seed + line) % 97,
                line * 13 % 4000,
                (seed * line) % 1013,
                seed.wrapping_mul(2_654_435_761).wrapping_add(line) % 1_000_003
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn synthetic_corpus_row(index: usize) -> LedgerRowDraft {
    let lines = if index.is_multiple_of(7) {
        40 + index % 360
    } else {
        1 + index % 6
    };
    provider(json!({
        "type": "tool-result", "timestamp": AT, "toolId": format!("tool-{index}"),
        "content": {"output": synthetic_tool_output(index, lines)}, "isError": false,
    }))
}

#[test]
#[ignore = "measures corpus size and full-page decode cost on an otherwise idle host"]
fn measure_corpus_size_and_full_page_decode() {
    use std::time::Instant;
    let root = tempfile::tempdir().unwrap();
    let chats = 12;
    let rows_per_chat = 3_000;
    let (mut legacy_bytes, mut v4_bytes, mut payload_bytes) = (0_u64, 0_u64, 0_u64);
    let mut page_samples: Vec<(f64, f64)> = Vec::new();
    for chat in 0..chats {
        let drafts: Vec<_> = (0..rows_per_chat)
            .map(|index| synthetic_corpus_row(chat * rows_per_chat + index))
            .collect();
        payload_bytes += encode_drafts(&drafts)
            .unwrap()
            .iter()
            .map(|row| row.encoded.payload_json.len() as u64)
            .sum::<u64>();
        let legacy_path = root.path().join(format!("legacy-{chat}.sqlite"));
        let legacy_db = Connection::open(&legacy_path).unwrap();
        legacy_db
            .execute_batch("PRAGMA journal_mode = WAL")
            .unwrap();
        create_legacy_schema(&legacy_db).unwrap();
        legacy_db
            .execute(
                "INSERT INTO transcript_views(view_id, status, created_at, content_start_ordinal)
                 VALUES (?, 'current', ?, 1)",
                params![VIEW, AT],
            )
            .unwrap();
        for batch in encode_drafts(&drafts).unwrap().chunks(500).enumerate() {
            let (offset, rows) = batch;
            run_transaction(&legacy_db, || {
                for (index, row) in rows.iter().enumerate() {
                    legacy_db.execute(
                        "INSERT INTO transcript_rows(view_id, ordinal, kind, at, client_message_id, payload_json)
                         VALUES (?, ?, ?, ?, ?, ?)",
                        params![
                            VIEW,
                            (offset * 500 + index + 1) as i64,
                            row.draft.data.kind(),
                            row.draft.at,
                            row.encoded.client_message_id,
                            row.encoded.payload_json,
                        ],
                    )?;
                }
                Ok::<_, rusqlite::Error>(())
            })
            .unwrap();
        }
        let v4_path = root.path().join(format!("v4-{chat}.sqlite"));
        let v4_db = Connection::open(&v4_path).unwrap();
        schema::prepare_new_file(&v4_db).unwrap();
        v4_db
            .execute_batch("PRAGMA journal_mode = WAL; PRAGMA foreign_keys = ON")
            .unwrap();
        schema::create_schema(&v4_db).unwrap();
        v4_db
            .execute(
                "INSERT INTO transcript_views(view_id, status, created_at, content_start_ordinal)
                 VALUES (?, 'current', ?, 1)",
                params![VIEW, AT],
            )
            .unwrap();
        for (offset, rows) in drafts.chunks(500).enumerate() {
            append(&v4_db, rows, (offset * 500 + 1) as u64);
            seal(&v4_db);
        }
        let freed = freelist_pages(&v4_db).unwrap();
        incremental_vacuum(&v4_db, freed).unwrap();
        let legacy_decoder = BlockDecoder::default();
        let decoder = BlockDecoder::default();
        let old = legacy(&legacy_db, &legacy_decoder);
        let modern = v4(&v4_db, &decoder);
        for before in [None, Some(1_500)] {
            let measure = |database: LedgerDatabase<'_>| {
                let mut samples: Vec<f64> = (0..15)
                    .map(|_| {
                        let started = Instant::now();
                        std::hint::black_box(
                            read_raw_page(database, &view_id(), 1000, before).unwrap(),
                        );
                        started.elapsed().as_secs_f64() * 1000.0
                    })
                    .collect();
                samples.sort_by(f64::total_cmp);
                samples[samples.len() / 2]
            };
            page_samples.push((measure(old), measure(modern)));
        }
        legacy_db.close().unwrap();
        v4_db.close().unwrap();
        legacy_bytes += std::fs::metadata(&legacy_path).unwrap().len();
        v4_bytes += std::fs::metadata(&v4_path).unwrap().len();
    }
    let mib = |bytes: u64| bytes as f64 / 1024.0 / 1024.0;
    eprintln!(
        "corpus: {chats} chats x {rows_per_chat} rows, payload {:.2} MiB; legacy ledger.sqlite {:.2} MiB; ledger-v4.sqlite {:.2} MiB; ratio {:.2}x",
        mib(payload_bytes),
        mib(legacy_bytes),
        mib(v4_bytes),
        legacy_bytes as f64 / v4_bytes as f64
    );
    let median = |mut values: Vec<f64>| {
        values.sort_by(f64::total_cmp);
        values[values.len() / 2]
    };
    eprintln!(
        "1000-row page read and decode, median ms: legacy {:.3}, v4 sealed {:.3}; worst v4 {:.3}",
        median(page_samples.iter().map(|sample| sample.0).collect()),
        median(page_samples.iter().map(|sample| sample.1).collect()),
        page_samples
            .iter()
            .map(|sample| sample.1)
            .fold(0.0, f64::max),
    );
    assert!(v4_bytes < legacy_bytes);
}

#[test]
fn incremental_vacuum_returns_every_requested_free_page() {
    let db = v4_ledger();
    append(&db, &rows_for_vacuum(), 1);
    seal(&db);
    let seq = require_view_seq(&db, VIEW).unwrap();
    while !run_transaction(&db, || delete_view_storage_batch(&db, seq)).unwrap() {}
    let free = freelist_pages(&db).unwrap();
    assert!(free > 10, "{free}");
    incremental_vacuum(&db, free - 5).unwrap();
    assert_eq!(freelist_pages(&db).unwrap(), 5);
    incremental_vacuum(&db, VACUUM_PAGES_PER_STEP).unwrap();
    assert_eq!(freelist_pages(&db).unwrap(), 0);
}

fn rows_for_vacuum() -> Vec<LedgerRowDraft> {
    (0..300).map(synthetic_corpus_row).collect()
}

fn notices(count: usize) -> Vec<LedgerRowDraft> {
    (0..count)
        .map(|index| notice(json!({"index": index})))
        .collect()
}

fn undecodable(error: &(dyn std::error::Error + 'static)) -> bool {
    error.is::<crate::errors::UndecodableLedgerRowError>()
}

fn ascending_error(db: &Connection, after: u64, through: u64) -> Option<String> {
    let decoder = BlockDecoder::default();
    match read_bounded_stored_page(v4(db, &decoder), &view_id(), after, through) {
        Ok(_) => None,
        Err(error) => {
            assert!(undecodable(error.as_ref()), "{error}");
            Some(error.to_string())
        }
    }
}

fn descending_error(db: &Connection) -> Option<String> {
    let decoder = BlockDecoder::default();
    match read_raw_page(v4(db, &decoder), &view_id(), 1000, None) {
        Ok(_) => None,
        Err(error) => {
            let error: Box<dyn std::error::Error> = error.into();
            assert!(undecodable(error.as_ref()), "{error}");
            Some(error.to_string())
        }
    }
}

#[test]
fn every_gap_or_overlap_fails_both_page_readers() {
    const ORDINAL: &str = "id & 4294967295";
    let corruptions: [(&str, String); 6] = [
        (
            "missing middle block",
            format!("DELETE FROM transcript_blocks WHERE {ORDINAL} = 65"),
        ),
        (
            "missing first block",
            format!("DELETE FROM transcript_blocks WHERE {ORDINAL} = 1"),
        ),
        (
            "overlapping block",
            format!(
                "INSERT INTO transcript_blocks(id, end_ordinal, raw_bytes, max_row_bytes, payload_zstd)
                 SELECT id - 5, end_ordinal - 5, raw_bytes, max_row_bytes, payload_zstd
                 FROM transcript_blocks WHERE {ORDINAL} = 65"
            ),
        ),
        (
            "tail row inside a block",
            format!(
                "INSERT INTO transcript_rows(id, kind, at, client_message_id, payload_bytes, payload_json)
                 SELECT id - 29, kind, at, client_message_id, payload_bytes, payload_json
                 FROM transcript_rows WHERE {ORDINAL} = 129"
            ),
        ),
        (
            "gap at the block-to-tail handoff",
            format!("DELETE FROM transcript_rows WHERE {ORDINAL} = 129"),
        ),
        (
            "gap inside the tail",
            format!("DELETE FROM transcript_rows WHERE {ORDINAL} = 131"),
        ),
    ];
    for (label, sql) in corruptions {
        let db = v4_ledger();
        append(&db, &notices(132), 1);
        assert_eq!(seal(&db), 128);
        assert!(ascending_error(&db, 0, 132).is_none(), "{label}");
        assert!(descending_error(&db).is_none(), "{label}");
        assert_eq!(db.execute(&sql, []).unwrap(), 1, "{label}");
        assert!(ascending_error(&db, 0, 132).is_some(), "{label}: ascending");
        assert!(descending_error(&db).is_some(), "{label}: descending");
    }
    let db = v4_ledger();
    append(&db, &notices(130), 1);
    seal(&db);
    db.execute(
        "DELETE FROM transcript_blocks WHERE id & 4294967295 = 65",
        [],
    )
    .unwrap();
    assert!(ascending_error(&db, 64, 130).is_some());
}

#[test]
fn next_ordinal_failures_classify_as_query_failures_in_both_formats() {
    let decoder = BlockDecoder::default();
    let legacy_decoder = BlockDecoder::default();
    use rusqlite::hooks::{AuthAction, AuthContext, Authorization};
    let (mut legacy_db, mut v4_db, _) = parity_ledgers();
    for db in [&mut legacy_db, &mut v4_db] {
        db.authorizer(Some(|context: AuthContext<'_>| match context.action {
            AuthAction::Read {
                table_name: "transcript_rows" | "transcript_blocks",
                ..
            } => Authorization::Deny,
            _ => Authorization::Allow,
        }))
        .unwrap();
    }
    for database in [legacy(&legacy_db, &legacy_decoder), v4(&v4_db, &decoder)] {
        let error: Box<dyn std::error::Error> = next_ordinal(database, VIEW).unwrap_err().into();
        assert!(
            crate::sqlite_operations::is_query_failure(error.as_ref()),
            "{error}"
        );
    }
}

#[test]
fn sealing_plans_from_a_bounded_prefix_of_the_tail() {
    let db = v4_ledger();
    append(&db, &notices(1000), 1);
    db.execute(
        "DELETE FROM transcript_rows WHERE id & 4294967295 = 900",
        [],
    )
    .unwrap();
    let summary = run_transaction(&db, || {
        seal_complete_blocks(
            &db,
            require_view_seq(&db, VIEW)?,
            &mut BlockEncoder::new()?,
            SEAL_BLOCKS_PER_STEP,
        )
    })
    .unwrap();
    assert_eq!((summary.blocks, summary.rows), (8, 8 * 64));
}

#[test]
fn a_maintenance_step_updates_tail_totals_by_what_it_sealed() {
    let db = v4_ledger();
    append(&db, &notices(600), 1);
    let exact = maintenance_snapshot(&db, Some(&view_id())).unwrap();
    let previous = crate::connection_entry::LedgerMaintenance {
        tail_rows: exact.tail_rows + 1000,
        tail_bytes: exact.tail_bytes + 7,
        ..exact
    };
    let step = maintenance_step(&db, Some(&view_id()), previous).unwrap();
    assert!(step.progressed);
    let after = maintenance_snapshot(&db, Some(&view_id())).unwrap();
    assert!(after.tail_rows < exact.tail_rows);
    assert_eq!(step.snapshot.tail_rows, after.tail_rows + 1000);
    assert_eq!(step.snapshot.tail_bytes, after.tail_bytes + 7);
}

#[test]
fn discarding_a_staged_view_deletes_its_lookup_facts_in_bounded_batches() {
    let decoder = BlockDecoder::default();
    let db = v4_ledger();
    db.execute(
        "INSERT INTO transcript_views(view_id, status, created_at, content_start_ordinal)
         VALUES ('staged', 'staging', ?, 1)",
        [AT],
    )
    .unwrap();
    let staged = transcript_view_id("staged").unwrap();
    let ids: Vec<String> = (0..4096)
        .map(|index| format!("synthetic-input-{index}"))
        .collect();
    let rows: Vec<_> = ids.iter().map(|id| input(Some(id), None)).collect();
    let encoded = encode_drafts(&rows).unwrap();
    run_transaction(&db, || {
        insert_encoded_rows(v4(&db, &decoder), &staged, &encoded, 1)
    })
    .unwrap();
    let seq = require_view_seq(&db, "staged").unwrap().value();
    let facts = |db: &Connection| -> i64 {
        [
            "transcript_submissions",
            "transcript_sessions",
            "transcript_activity_markers",
            "transcript_ticket_outcomes",
            "transcript_preamble_boundaries",
        ]
        .iter()
        .map(|table| {
            db.query_row(
                &format!("SELECT count(*) FROM {table} WHERE view_seq = ?"),
                [seq],
                |row| row.get::<_, i64>(0),
            )
            .unwrap()
        })
        .sum()
    };
    assert_eq!(facts(&db), 8192);
    loop {
        let before = facts(&db);
        let (done, _) =
            crate::staging_views::delete_staging_batch(v4(&db, &decoder), &staged).unwrap();
        let removed = before - facts(&db);
        assert!(removed <= 2000, "{removed}");
        if done {
            break;
        }
    }
    assert_eq!(facts(&db), 0);
    assert!(ViewRows::open(&db, "staged", &decoder).unwrap().is_none());
}

#[test]
fn a_forward_anchor_batch_yields_before_opening_the_next_block() {
    let decoder = BlockDecoder::default();
    use crate::anchor_page::AnchorBatchStop;
    let db = v4_ledger();
    append(&db, &notices(320), 1);
    assert_eq!(seal(&db), 320);
    db.execute(
        "UPDATE transcript_blocks SET payload_zstd = x'00' WHERE id & 4294967295 = 257",
        [],
    )
    .unwrap();
    let input = AnchorScanInput {
        direction: TranscriptAnchorDirection::Forward,
        cursor_ordinal: 56,
        watermark_ordinal: 320,
        anchors_remaining: 1,
    };
    let batch = read_anchor_batch(
        v4(&db, &decoder),
        &view_id(),
        &input,
        AnchorScanProgress {
            cursor_ordinal: 56,
            anchors_remaining: 1,
        },
        || false,
    )
    .unwrap();
    assert_eq!(batch.stop, AnchorBatchStop::Yield);
    assert_eq!(batch.rows.len(), 200);
    assert_eq!(batch.progress.cursor_ordinal, 256);
}

#[test]
fn preview_edges_omit_an_oversized_sealed_row_without_decompressing_it() {
    let decoder = BlockDecoder::default();
    let legacy_decoder = BlockDecoder::default();
    let large = "x".repeat(600 * 1024);
    let rows = vec![assistant("first"), assistant(&large), assistant("last")];
    let legacy_db = legacy_ledger(&rows);
    let db = v4_ledger();
    append(&db, &rows, 1);
    assert_eq!(seal(&db), 2);
    let mut payload: Vec<u8> = db
        .query_row(
            "SELECT payload_zstd FROM transcript_blocks WHERE id & 4294967295 = 2",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let end = payload.len();
    for byte in &mut payload[end - 4..] {
        *byte ^= 0xff;
    }
    db.execute(
        "UPDATE transcript_blocks SET payload_zstd = ? WHERE id & 4294967295 = 2",
        [payload],
    )
    .unwrap();
    assert!(
        ViewRows::open(&db, VIEW, &decoder)
            .unwrap()
            .unwrap()
            .row(2)
            .is_err()
    );
    let edges = read_preview_edges(v4(&db, &decoder), &view_id(), 3).unwrap();
    assert_eq!(edges.first_omitted_head_ordinal, Some(2));
    assert_eq!(
        serde_json::to_value(&edges).unwrap(),
        serde_json::to_value(
            read_preview_edges(legacy(&legacy_db, &legacy_decoder), &view_id(), 3).unwrap()
        )
        .unwrap()
    );
}

fn insert_block(db: &Connection, start: u64, rows: &[LedgerRowDraft]) {
    let encoded = encode_drafts(rows).unwrap();
    let kinds: Vec<&str> = encoded.iter().map(|row| row.draft.data.kind()).collect();
    let refs: Vec<BlockRowRef<'_>> = encoded
        .iter()
        .zip(&kinds)
        .map(|(row, kind)| BlockRowRef {
            kind,
            at: &row.draft.at,
            client_message_id: row.encoded.client_message_id.as_deref(),
            payload_json: &row.encoded.payload_json,
        })
        .collect();
    let sealed = BlockEncoder::new().unwrap().seal(start, &refs).unwrap();
    let seq = require_view_seq(db, VIEW).unwrap();
    db.execute(
        "INSERT INTO transcript_blocks(id, end_ordinal, raw_bytes, max_row_bytes, payload_zstd)
         VALUES (?, ?, ?, ?, ?)",
        params![
            seq.row_id(start).unwrap(),
            sealed.extent.end_ordinal as i64,
            sealed.extent.raw_bytes as i64,
            sealed.max_row_bytes as i64,
            sealed.payload_zstd
        ],
    )
    .unwrap();
}

#[test]
fn bounded_pages_defer_singletons_before_reading_their_payloads() {
    let decoder = BlockDecoder::default();
    for (size, resumed_ordinals, exhausted) in [
        (4 * 1024 * 1024 - 16 * 1024, &[2, 3][..], true),
        (4 * 1024 * 1024, &[2][..], false),
    ] {
        let db = v4_ledger();
        insert_block(&db, 1, &[assistant(&"s".repeat(32 * 1024))]);
        insert_block(&db, 2, &[assistant(&"x".repeat(size))]);
        append(&db, &[assistant("tail")], 3);
        let frame: Vec<u8> = db
            .query_row(
                "SELECT payload_zstd FROM transcript_blocks WHERE id & 4294967295 = 2",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let mut corrupt = frame.clone();
        *corrupt.last_mut().unwrap() ^= 1;
        let update = "UPDATE transcript_blocks SET payload_zstd = ? WHERE id & 4294967295 = 2";
        assert_eq!(db.execute(update, [corrupt]).unwrap(), 1);

        let ordinals = |page: &BoundedPage<StoredLedgerRow>| {
            page.rows
                .iter()
                .map(|row| row.ordinal.0 as u64)
                .collect::<Vec<_>>()
        };
        let first = page(v4(&db, &decoder), 0, 3);
        assert_eq!(ordinals(&first), [1]);
        assert!(!first.exhausted);
        let error = read_bounded_stored_page(v4(&db, &decoder), &view_id(), 1, 3).unwrap_err();
        assert!(undecodable(error.as_ref()), "{error}");

        assert_eq!(db.execute(update, [frame]).unwrap(), 1);
        let resumed = page(v4(&db, &decoder), 1, 3);
        assert_eq!(ordinals(&resumed).as_slice(), resumed_ordinals);
        assert_eq!(resumed.exhausted, exhausted);
        if !exhausted {
            let tail = page(v4(&db, &decoder), 2, 3);
            assert_eq!(ordinals(&tail), [3]);
            assert!(tail.exhausted);
        }
    }
}

#[test]
fn a_bounded_ascending_read_fails_when_its_range_stops_short_of_later_rows() {
    let decoder = BlockDecoder::default();
    let db = v4_ledger();
    append(&db, &notices(132), 1);
    seal(&db);
    db.execute(
        "DELETE FROM transcript_blocks WHERE id & 4294967295 = 1",
        [],
    )
    .unwrap();
    assert!(ascending_error(&db, 0, 32).is_some());
    assert!(ascending_error(&db, 0, 64).is_some());
    let error = read_preview_edges(v4(&db, &decoder), &view_id(), 132).unwrap_err();
    assert!(undecodable(error.as_ref()), "{error}");

    let db = v4_ledger();
    append(&db, &notices(100), 1);
    db.execute(
        "DELETE FROM transcript_rows WHERE id & 4294967295 IN (31, 32)",
        [],
    )
    .unwrap();
    assert!(ascending_error(&db, 0, 32).is_some());

    let db = v4_ledger();
    let rows = notices(96);
    insert_block(&db, 1, &rows[..30]);
    insert_block(&db, 33, &rows[32..]);
    assert!(ascending_error(&db, 0, 32).is_some());
    let error = read_preview_edges(v4(&db, &decoder), &view_id(), 96).unwrap_err();
    assert!(undecodable(error.as_ref()), "{error}");
    assert!(ascending_error(&db, 0, 30).is_none());
    assert!(ascending_error(&db, 96, 200).is_none());

    let db = v4_ledger();
    append(&db, &notices(132), 1);
    seal(&db);
    db.execute(
        "DELETE FROM transcript_rows WHERE id & 4294967295 = 131",
        [],
    )
    .unwrap();
    assert!(ascending_error(&db, 130, 131).is_some());
    assert!(ascending_error(&db, 132, 140).is_none());
}

#[test]
fn a_corruption_reported_through_a_query_failure_compromises_storage() {
    let corrupt = crate::sqlite_operations::QueryFailure(Box::new(
        crate::sqlite_operations::SqliteError::new(rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_CORRUPT),
            None,
        )),
    ));
    assert!(crate::failure_fences::compromises_storage(&corrupt));
    let busy = crate::sqlite_operations::QueryFailure(Box::new(
        crate::sqlite_operations::SqliteError::new(rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_BUSY),
            None,
        )),
    ));
    assert!(!crate::failure_fences::compromises_storage(&busy));
    let undecodable_row =
        crate::sqlite_operations::QueryFailure(corrupt_storage("Synthetic corrupt layout").into());
    assert!(crate::failure_fences::compromises_storage(&undecodable_row));
}

#[test]
fn a_tail_row_inside_the_sealed_range_never_becomes_the_head() {
    let decoder = BlockDecoder::default();
    let shadow = |db: &Connection, ordinal: u64| {
        let seq = require_view_seq(db, VIEW).unwrap();
        db.execute(
            "INSERT INTO transcript_rows(id, kind, at, client_message_id, payload_bytes, payload_json)
             VALUES (?, 'notice', ?, NULL, 2, '{}')",
            params![seq.row_id(ordinal).unwrap(), AT],
        )
        .unwrap();
    };
    let db = v4_ledger();
    append(&db, &notices(132), 1);
    seal(&db);
    shadow(&db, 32);
    assert!(next_ordinal(v4(&db, &decoder), VIEW).is_err());
    assert!(maintenance_snapshot(&db, Some(&view_id())).is_err());
    assert!(descending_error(&db).is_some());
    assert!(ascending_error(&db, 0, 132).is_some());

    let db = v4_ledger();
    append(&db, &notices(128), 1);
    assert_eq!(seal(&db), 128);
    assert_eq!(next_ordinal(v4(&db, &decoder), VIEW).unwrap(), 129);
    shadow(&db, 32);
    assert!(next_ordinal(v4(&db, &decoder), VIEW).is_err());
}

#[test]
fn a_kind_scan_loads_notices_and_checks_gaps_without_reading_unrelated_large_payloads() {
    let decoder = BlockDecoder::default();
    let db = v4_ledger();
    let large = crate::blocks::BLOCK_MAX_PAYLOAD_BYTES + 1;
    append(
        &db,
        &[
            assistant(&incompressible(large)),
            notice(json!({"body": "n".repeat(large)})),
        ],
        1,
    );
    assert_eq!(seal(&db), 2);
    assert_eq!(block_count(&db), 2);
    append(
        &db,
        &[
            assistant(&"x".repeat(large)),
            notice(json!({"type": "tail"})),
        ],
        3,
    );

    let view = ViewRows::open(&db, VIEW, &decoder).unwrap().unwrap();
    let expected = [view.row(2).unwrap().unwrap(), view.row(4).unwrap().unwrap()];
    let mut frame = db
        .query_row(
            "SELECT payload_zstd FROM transcript_blocks WHERE id & 4294967295 = 1",
            [],
            |row| row.get::<_, Vec<u8>>(0),
        )
        .unwrap();
    *frame.last_mut().unwrap() ^= 1;
    db.execute(
        "UPDATE transcript_blocks SET payload_zstd = ? WHERE id & 4294967295 = 1",
        [frame],
    )
    .unwrap();
    db.execute(
        "UPDATE transcript_rows SET payload_json = CAST(x'ff' AS TEXT) WHERE id & 4294967295 = 3",
        [],
    )
    .unwrap();
    assert!(view.row(1).is_err());
    assert!(view.row(3).is_err());

    let collect_notices = || {
        let mut found = Vec::new();
        view.ascending_kind::<Box<dyn std::error::Error>>(0, 4, "notice", &mut |row| {
            found.push(row);
            Ok(())
        })
        .map(|()| found)
    };
    assert_eq!(collect_notices().unwrap(), expected);
    assert_eq!(
        db.execute("DELETE FROM transcript_rows WHERE id & 4294967295 = 3", [])
            .unwrap(),
        1
    );
    let error = collect_notices().unwrap_err();
    assert!(undecodable(error.as_ref()), "{error}");
}

fn incompressible(length: usize) -> String {
    incompressible_from(0x2545_f491_4f6c_dd1d, length)
}

fn incompressible_from(seed: u64, length: usize) -> String {
    let mut state = seed | 1;
    (0..length)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            char::from(
                b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789-_"
                    [(state >> 58) as usize],
            )
        })
        .collect()
}

#[cfg(target_os = "linux")]
fn thread_read_bytes() -> u64 {
    std::fs::read_to_string("/proc/thread-self/io")
        .unwrap()
        .lines()
        .find_map(|line| line.strip_prefix("rchar: "))
        .unwrap()
        .trim()
        .parse()
        .unwrap()
}

#[cfg(target_os = "linux")]
#[test]
fn reads_that_skip_a_large_sealed_row_never_load_its_block() {
    let decoder = BlockDecoder::default();
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("ledger-v4.sqlite");
    let rows = vec![assistant(&incompressible(5_000_000)), assistant("small")];
    {
        let db = Connection::open(&path).unwrap();
        schema::prepare_new_file(&db).unwrap();
        schema::create_schema(&db).unwrap();
        db.execute(
            "INSERT INTO transcript_views(view_id, status, created_at, content_start_ordinal)
             VALUES (?, 'current', ?, 1)",
            params![VIEW, AT],
        )
        .unwrap();
        append(&db, &rows, 1);
        assert_eq!(seal(&db), 1);
        let compressed: i64 = db
            .query_row(
                "SELECT length(payload_zstd) FROM transcript_blocks",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!(compressed > 3_000_000, "{compressed}");
    }
    let measure = |read: &dyn Fn(&Connection)| {
        let db = Connection::open(&path).unwrap();
        db.query_row("SELECT count(*) FROM transcript_views", [], |row| {
            row.get::<_, i64>(0)
        })
        .unwrap();
        let before = thread_read_bytes();
        read(&db);
        thread_read_bytes() - before
    };
    let preview = measure(&|db| {
        let edges = read_preview_edges(v4(db, &decoder), &view_id(), 2).unwrap();
        assert_eq!(edges.first_omitted_head_ordinal, Some(1));
        assert_eq!(edges.tail.len(), 1);
    });
    assert!(preview < 512 * 1024, "{preview} bytes read for a preview");
    let page = measure(&|db| {
        assert_eq!(
            read_bounded_stored_page(v4(db, &decoder), &view_id(), 1, 2)
                .unwrap()
                .rows
                .len(),
            1
        );
    });
    assert!(page < 512 * 1024, "{page} bytes read for the tail row");
    let lookup = measure(&|db| {
        assert!(
            ViewRows::open(db, VIEW, &decoder)
                .unwrap()
                .unwrap()
                .row(2)
                .unwrap()
                .is_some()
        );
    });
    assert!(lookup < 512 * 1024, "{lookup} bytes read for a tail lookup");
}

#[test]
fn the_validated_head_checks_block_coverage_and_the_final_frame() {
    let decoder = BlockDecoder::default();
    let db = v4_ledger();
    append(&db, &notices(64), 1);
    assert_eq!(seal(&db), 64);
    let rows = ViewRows::open(&db, VIEW, &decoder).unwrap().unwrap();
    assert_eq!(rows.validated_last_ordinal().unwrap(), 64);
    db.execute("UPDATE transcript_blocks SET end_ordinal = 63", [])
        .unwrap();
    assert_eq!(rows.last_ordinal().unwrap(), 63);
    let error: Box<dyn std::error::Error> = rows.validated_last_ordinal().unwrap_err().into();
    assert!(undecodable(error.as_ref()), "{error}");
    assert!(validated_next_ordinal(&db, VIEW).is_err());

    let db = v4_ledger();
    append(&db, &notices(132), 1);
    seal(&db);
    db.execute(
        "INSERT INTO transcript_blocks(id, end_ordinal, raw_bytes, max_row_bytes, payload_zstd)
         SELECT id - 5, end_ordinal - 5, raw_bytes, max_row_bytes, payload_zstd
         FROM transcript_blocks WHERE id & 4294967295 = 65",
        [],
    )
    .unwrap();
    let rows = ViewRows::open(&db, VIEW, &decoder).unwrap().unwrap();
    assert_eq!(rows.last_ordinal().unwrap(), 132);
    let error: Box<dyn std::error::Error> = rows.validated_last_ordinal().unwrap_err().into();
    assert!(undecodable(error.as_ref()), "{error}");
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "measures the cold-open layout validation of a long chat on an otherwise idle host"]
fn measure_layout_validation_for_a_long_chat() {
    let decoder = BlockDecoder::default();
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("ledger-v4.sqlite");
    let rows = 200_000;
    {
        let db = Connection::open(&path).unwrap();
        schema::prepare_new_file(&db).unwrap();
        schema::create_schema(&db).unwrap();
        db.execute(
            "INSERT INTO transcript_views(view_id, status, created_at, content_start_ordinal)
             VALUES (?, 'current', ?, 1)",
            params![VIEW, AT],
        )
        .unwrap();
        for start in (0..rows).step_by(10_000) {
            let drafts: Vec<_> = (start..start + 10_000)
                .map(|index| notice(json!({"text": incompressible_from(index as u64 + 1, 1_200)})))
                .collect();
            append(&db, &drafts, start as u64 + 1);
            seal(&db);
        }
    }
    let db = Connection::open(&path).unwrap();
    let blocks = block_count(&db);
    let file_bytes = std::fs::metadata(&path).unwrap().len();
    let before = thread_read_bytes();
    let started = std::time::Instant::now();
    let last = ViewRows::open(&db, VIEW, &decoder)
        .unwrap()
        .unwrap()
        .validated_last_ordinal()
        .unwrap();
    let elapsed = started.elapsed();
    let read = thread_read_bytes() - before;
    assert_eq!(last, rows as u64);
    println!(
        "layout validation: {rows} rows in {blocks} blocks, file {:.2} MiB; cold pass {:.2} ms, {:.2} MiB read",
        file_bytes as f64 / 1_048_576.0,
        elapsed.as_secs_f64() * 1000.0,
        read as f64 / 1_048_576.0
    );
}
