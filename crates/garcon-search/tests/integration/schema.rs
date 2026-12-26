use std::{collections::HashSet, path::Path, time::Duration};

use garcon_contract::chat_search::{
    ChatSearchClauseV1, ChatSearchPage, ChatSearchQueryV1, ChatSearchResultMode,
    ChatSearchSnippetRole as Role, ChatSearchTokenMatch, ChatSearchTokenV1,
    TranscriptSearchAllowedChat, compile_chat_search_query,
};
use garcon_js::{
    Number,
    clock::ManualClock,
    json::{Opaque, from_str},
};
use garcon_search::{
    indexer::spawn_indexer,
    query::{
        SEARCH_QUERY_MATCH_ROW_LIMIT, SearchIndexOptions, SearchIndexResult, TranscriptSearchOrder,
        search_transcript_index_v1,
    },
    rows::{HistoricalSearchMessageRow, SearchMessageRowInput},
    schema::*,
    worker_protocol::{IndexerEvent, IndexerRequest},
    worker_supervisor::Response,
};
use rusqlite::{Connection, types::ValueRef};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tempfile::TempDir;
use zstd::bulk::decompress;

pub(super) const CLOCK_MS: i64 = 1_767_225_600_000;

pub(super) fn directory() -> TempDir {
    let parent = std::path::PathBuf::from(std::env::var_os("HOME").unwrap())
        .join("tmp")
        .join("interface");
    std::fs::create_dir_all(&parent).unwrap();
    tempfile::Builder::new()
        .prefix("search-schema-")
        .tempdir_in(parent)
        .unwrap()
}

#[derive(Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "lowercase",
    rename_all_fields = "camelCase"
)]
enum Action {
    Build {
        chat_id: String,
        transcript_view_id: String,
        target_through: u64,
        expected_after_ordinal: u64,
        mode: SearchSyncMode,
        advance_to: u64,
        rows: Vec<HistoricalSearchMessageRow>,
        finish: bool,
    },
    Fail {
        chat_id: String,
        transcript_view_id: String,
        error_code: String,
    },
    Delete {
        chat_id: String,
    },
}

fn schema_actions() -> Vec<Action> {
    from_str(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/schema-actions.json"
    )))
    .unwrap()
}

fn write_with_rust(path: &Path) {
    let actions = schema_actions();
    let clock = ManualClock::new(CLOCK_MS);
    let opened = open_search_database(path).unwrap();
    assert!(opened.recreated);
    let db = opened.db;
    assert_eq!(
        db.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='search_chunks_role')",
            [],
            |row| row.get::<_, i64>(0),
        )
        .unwrap(),
        1
    );
    for action in actions {
        match action {
            Action::Build {
                chat_id,
                transcript_view_id,
                target_through,
                expected_after_ordinal,
                mode,
                advance_to,
                rows,
                finish,
            } => {
                let plan = plan_chat_sync(
                    &db,
                    PlanChatSync {
                        mode,
                        chat_id: &chat_id,
                        transcript_view_id: &transcript_view_id,
                        target_through,
                        expected_after_ordinal,
                    },
                    &clock,
                )
                .unwrap();
                let SearchSyncPlan::Build { state, stale_rows } = plan else {
                    panic!("expected to build")
                };
                if stale_rows {
                    while delete_stale_rows_batch(
                        &db,
                        DeleteStaleRows {
                            chat_id: &chat_id,
                            keep_view_id: &transcript_view_id,
                            keep_through: state.indexed_through,
                            limit: None,
                        },
                    )
                    .unwrap()
                        != 0
                    {}
                }
                insert_rows_batch(
                    &db,
                    InsertRowsBatch {
                        chat_id: &chat_id,
                        transcript_view_id: &transcript_view_id,
                        rows: &rows,
                        advance_to,
                    },
                    &clock,
                )
                .unwrap();
                if finish {
                    finish_chat_sync(&db, &chat_id, &transcript_view_id, &clock).unwrap();
                }
            }
            Action::Fail {
                chat_id,
                transcript_view_id,
                error_code,
            } => {
                mark_chat_failed(&db, &chat_id, &transcript_view_id, &error_code, &clock).unwrap();
            }
            Action::Delete { chat_id } => {
                while !delete_chat_batch(&db, &chat_id, None).unwrap().done {}
            }
        }
    }
    assert_eq!(observe_wal_truncate(&db).unwrap().busy, 0);
    close_search_database(db).unwrap();
}

fn query_actions() -> Vec<Action> {
    let mut actions = schema_actions();
    let extra: Vec<Action> =
        from_str(include_str!("../fixtures/schema-query-actions.json")).unwrap();
    actions.extend(extra);
    for offset in (0..10_002).step_by(250) {
        let end = (offset + 250).min(10_002);
        actions.push(Action::Build {
            chat_id: "broad".into(),
            transcript_view_id: "broad-view".into(),
            target_through: end,
            expected_after_ordinal: offset,
            mode: if offset == 0 {
                SearchSyncMode::Replace
            } else {
                SearchSyncMode::Append
            },
            advance_to: end,
            rows: (offset + 1..=end)
                .map(|ordinal| HistoricalSearchMessageRow {
                    ordinal,
                    row: SearchMessageRowInput {
                        role: Role::Tool,
                        body: if ordinal == 1 {
                            "#731 needle anchor-only"
                        } else {
                            "731 needle synthetic sample"
                        }
                        .into(),
                        timestamp: (ordinal != 1).then(|| "2026-01-01T00:00:00.000Z".into()),
                    },
                })
                .collect(),
            finish: true,
        });
    }
    actions
}

async fn write_with_indexer(path: &Path) {
    let actions = query_actions();
    let worker = spawn_indexer(1).unwrap();
    let deadline = Duration::from_secs(30);
    let classify = |event: &IndexerEvent| match event {
        IndexerEvent::DeleteProgress { .. } => Response::Progress,
        _ => Response::Complete,
    };
    assert_eq!(
        worker
            .request(
                [IndexerRequest::Open(path.to_owned())],
                None,
                deadline,
                classify
            )
            .await
            .unwrap(),
        IndexerEvent::Opened { recreated: true },
    );
    for action in actions {
        let session = worker.begin_session().unwrap();
        match action {
            Action::Build {
                chat_id,
                transcript_view_id,
                target_through,
                expected_after_ordinal,
                mode,
                advance_to,
                rows,
                finish,
            } => {
                let accepted = session
                    .request(
                        [IndexerRequest::SyncBegin {
                            mode,
                            chat_id,
                            transcript_view_id,
                            expected_after_ordinal,
                            target_through,
                        }],
                        None,
                        deadline,
                        classify,
                    )
                    .await
                    .unwrap();
                let IndexerEvent::SyncAccepted {
                    current: false,
                    stale_rows,
                    ..
                } = accepted
                else {
                    panic!("expected a build: {accepted:?}")
                };
                let mut remaining = stale_rows;
                while remaining {
                    let event = session
                        .request([IndexerRequest::SyncCleanup], None, deadline, classify)
                        .await
                        .unwrap();
                    let IndexerEvent::CleanupProgress {
                        remaining: more, ..
                    } = event
                    else {
                        panic!("expected cleanup: {event:?}")
                    };
                    remaining = more;
                }
                assert_eq!(
                    session
                        .request(
                            [IndexerRequest::SyncRows {
                                frame_index: 0,
                                rows,
                                advance_to
                            }],
                            None,
                            deadline,
                            classify
                        )
                        .await
                        .unwrap(),
                    IndexerEvent::SyncProgress {
                        frame_index: 0,
                        indexed_through: advance_to
                    },
                );
                if finish {
                    assert!(matches!(
                        session
                            .request([IndexerRequest::SyncFinish], None, deadline, classify)
                            .await
                            .unwrap(),
                        IndexerEvent::SyncComplete { .. }
                    ));
                }
            }
            Action::Fail {
                chat_id,
                transcript_view_id,
                error_code,
            } => {
                assert_eq!(
                    session
                        .request(
                            [IndexerRequest::MarkFailed {
                                chat_id,
                                transcript_view_id,
                                error_code
                            }],
                            None,
                            deadline,
                            classify
                        )
                        .await
                        .unwrap(),
                    IndexerEvent::Ack
                );
            }
            Action::Delete { chat_id } => {
                assert_eq!(
                    session
                        .request(
                            [IndexerRequest::DeleteChat { chat_id }],
                            None,
                            deadline,
                            classify
                        )
                        .await
                        .unwrap(),
                    IndexerEvent::Ack
                );
            }
        }
    }
    assert_eq!(
        worker
            .request([IndexerRequest::Checkpoint], None, deadline, classify)
            .await
            .unwrap(),
        IndexerEvent::CheckpointComplete { busy: 0 }
    );
    assert_eq!(
        worker
            .request([IndexerRequest::Close], None, deadline, classify)
            .await
            .unwrap(),
        IndexerEvent::Closed
    );
    worker.wait_closed().await.unwrap();
}

pub(super) fn rows(db: &Connection, sql: &str) -> Vec<Vec<Value>> {
    let mut statement = db.prepare(sql).unwrap();
    let columns = statement.column_count();
    statement
        .query_map([], |row| {
            (0..columns)
                .map(|index| {
                    let value = match row.get_ref(index)? {
                        ValueRef::Null => Value::Null,
                        ValueRef::Integer(value) => json!(value),
                        ValueRef::Real(value) => json!(value),
                        ValueRef::Text(value) => json!(std::str::from_utf8(value).unwrap()),
                        ValueRef::Blob(value) => json!(chunk_body(value)),
                    };
                    Ok(value)
                })
                .collect::<rusqlite::Result<Vec<_>>>()
        })
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap()
}

pub(super) fn chunk_body(blob: &[u8]) -> String {
    let body = decompress(blob, SEARCH_INGEST_ROW_MAX_BYTES).unwrap();
    String::from_utf8(body).unwrap()
}

fn inspect_with_rust(path: &Path) -> Value {
    let db = open_search_read_database(path).unwrap();
    db.execute_batch(
        "CREATE VIRTUAL TABLE temp.fixture_vocab USING fts5vocab(main, search_chunks_fts, row)",
    )
    .unwrap();
    json!({
        "version": rows(&db, "PRAGMA user_version")[0][0],
        "vacuum": rows(&db, "PRAGMA auto_vacuum")[0][0],
        "objects": rows(&db, "SELECT type, name, sql FROM sqlite_schema WHERE name NOT GLOB 'sqlite_*' ORDER BY name"),
        "shadows": rows(&db, "SELECT name FROM pragma_table_list WHERE schema='main' AND type='shadow' ORDER BY name"),
        "config": rows(&db, "SELECT k, v FROM search_chunks_fts_config ORDER BY k"),
        "states": rows(&db, "SELECT chat_id, transcript_view_id, status, indexed_through, target_through, last_error_code FROM search_chat_state ORDER BY chat_id"),
        "rows": rows(&db, "SELECT id, chat_id, transcript_view_id, ordinal, role, timestamp, body_zstd FROM search_chunks ORDER BY id"),
        "vocab": rows(&db, "SELECT term, doc, cnt FROM temp.fixture_vocab ORDER BY term"),
        "rank": rows(&db, "SELECT rowid, rank FROM search_chunks_fts WHERE search_chunks_fts MATCH 'quartz' ORDER BY rank, rowid"),
    })
}

fn wire(value: Value) -> String {
    serde_json::to_string(&Opaque::from_value(value)).unwrap()
}

#[test]
fn the_native_writer_produces_the_pinned_derived_index_layout() {
    let directory = directory();
    let native = directory.path().join("native.sqlite");
    write_with_rust(&native);
    let expected = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/schema-layout.json"
    ))
    .trim_end();
    assert_eq!(wire(inspect_with_rust(&native)), expected);
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct QueryFixture {
    name: String,
    text: String,
    allowed_chats: Vec<TranscriptSearchAllowedChat>,
    #[serde(default)]
    order: TranscriptSearchOrder,
    mode: Option<ChatSearchResultMode>,
    offset: Option<Number>,
    limit: Option<Number>,
    snippet_limit: Option<Number>,
}

#[derive(Serialize)]
#[serde(untagged)]
enum QueryObservation<'a> {
    Success {
        name: &'a str,
        result: SearchIndexResult,
    },
    Failure {
        name: &'a str,
        error: String,
    },
}

fn run_queries(path: &Path, fixtures: &[QueryFixture]) -> String {
    let mut db = open_search_read_database(path).unwrap();
    let responses: Vec<_> = fixtures
        .iter()
        .map(|fixture| {
            let name = fixture.name.as_str();
            match search_transcript_index_v1(
                &mut db,
                SearchIndexOptions {
                    role: None,
                    query: &compile_chat_search_query(&fixture.text, None),
                    allowed_chats: &fixture.allowed_chats,
                    order: fixture.order,
                    mode: fixture.mode.unwrap_or(ChatSearchResultMode::Page),
                    offset: fixture.offset,
                    limit: fixture.limit,
                    snippet_limit: fixture.snippet_limit,
                },
            ) {
                Ok(result) => QueryObservation::Success { name, result },
                Err(error) => QueryObservation::Failure {
                    name,
                    error: error.to_string(),
                },
            }
        })
        .collect();
    serde_json::to_string(&responses).unwrap()
}

#[tokio::test]
async fn real_queries_match_bun_on_both_derived_indexes() {
    let directory = directory();
    let rust_path = directory.path().join("index.sqlite");
    let fixtures: Vec<QueryFixture> = from_str(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/schema-query-options.json"
    )))
    .unwrap();
    assert_eq!(fixtures.len(), 22);
    write_with_indexer(&rust_path).await;
    let expected = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/schema-query-results.json"
    ))
    .trim_end();
    let observations: Vec<Opaque> = from_str(expected).unwrap();
    let result = |name| {
        &observations
            .iter()
            .find(|item| item["name"] == name)
            .unwrap()["result"]
    };
    assert_eq!(
        result("sample-before-literal")["page"]["total"].as_f64(),
        Some(0.0)
    );
    assert_eq!(
        result("sample-before-literal")["index"]["resultsTruncated"],
        true
    );
    assert_eq!(
        result("sample-latest")["results"][0]["matchedMessageCount"].as_f64(),
        Some(10_000.0)
    );
    assert_eq!(
        result("exact-after-sampling")["results"][0]["snippets"][0]["ordinal"].as_f64(),
        Some(1.0)
    );
    assert_eq!(result("frontier")["page"]["total"].as_f64(), Some(1.0));
    assert_eq!(result("bounded-prefix")["page"]["hasMore"], true);
    assert!(
        result("literal-boundaries")["results"]
            .as_array()
            .unwrap()
            .iter()
            .any(|hit| {
                hit["snippets"][0]["text"].as_str().is_some_and(|text| {
                    text.starts_with("... ") && text.contains("#731. then more")
                })
            })
    );
    let actual = run_queries(&rust_path, &fixtures);
    let received: Vec<Opaque> = from_str(&actual).unwrap();
    assert_eq!(received.len(), observations.len());
    for (actual, want) in received.iter().zip(&observations) {
        assert_eq!(
            serde_json::to_string(actual).unwrap(),
            serde_json::to_string(want).unwrap(),
            "{}",
            want["name"]
        );
    }
    assert_eq!(actual, expected, "serialized query response");
}

#[test]
fn recreates_a_stale_or_malformed_derived_file() {
    let directory = directory();
    let path = directory.path().join("index.sqlite");
    let stale = Connection::open(&path).unwrap();
    stale
        .execute_batch("CREATE TABLE stale_marker(value TEXT); PRAGMA user_version = 10")
        .unwrap();
    stale.close().unwrap();
    let opened = open_search_database(&path).unwrap();
    assert!(opened.recreated);
    assert_eq!(
        opened
            .db
            .pragma_query_value(None, "user_version", |row| row.get::<_, u32>(0))
            .unwrap(),
        12
    );
    assert!(
        rows(
            &opened.db,
            "SELECT name FROM sqlite_schema WHERE name='stale_marker'"
        )
        .is_empty()
    );
    opened
        .db
        .execute_batch("DROP TRIGGER search_chunks_ad")
        .unwrap();
    close_search_database(opened.db).unwrap();
    assert!(matches!(
        open_search_read_database(&path),
        Err(SearchSchemaError::InvalidSchema)
    ));
    let repaired = open_search_database(&path).unwrap();
    assert!(repaired.recreated);
    close_search_database(repaired.db).unwrap();
    let valid = open_search_database(&path).unwrap();
    assert!(!valid.recreated);
}

#[test]
fn reader_temp_state_does_not_weaken_read_only_main() {
    let directory = directory();
    let path = directory.path().join("index.sqlite");
    let opened = open_search_database(&path).unwrap();
    close_search_database(opened.db).unwrap();
    let reader = open_search_read_database(&path).unwrap();
    reader
        .execute_batch(
            "CREATE TEMP TABLE staged_ids(id TEXT PRIMARY KEY);
        INSERT INTO staged_ids VALUES ('chat');",
        )
        .unwrap();
    assert_eq!(
        rows(&reader, "SELECT id FROM staged_ids"),
        [vec![json!("chat")]]
    );
    assert!(
        reader
            .execute_batch("CREATE TABLE main.forbidden(value TEXT)")
            .is_err()
    );
}

#[test]
fn validates_the_complete_shadow_set_and_enables_bundled_fts5() {
    let db = Connection::open_in_memory().unwrap();
    let enabled: i64 = db
        .query_row(
            "SELECT sqlite_compileoption_used('ENABLE_FTS5')",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(enabled, 1);
    let mut exact = SEARCH_FTS_SHADOW_TABLES
        .iter()
        .map(|name| (*name).to_owned())
        .collect();
    assert!(require_exact_shadow_set(&exact).is_ok());
    exact.insert("search_extra_fts_data".to_owned());
    assert!(matches!(
        require_exact_shadow_set(&exact),
        Err(SearchSchemaError::InvalidSchema)
    ));
}

pub(super) fn row(ordinal: u64, body: &str) -> HistoricalSearchMessageRow {
    HistoricalSearchMessageRow {
        ordinal,
        row: SearchMessageRowInput {
            role: Role::Assistant,
            timestamp: None,
            body: body.to_owned(),
        },
    }
}

pub(super) fn build(
    db: &Connection,
    target_through: u64,
    clock: &dyn garcon_js::Clock,
) -> PlanChatSync<'static> {
    let plan = PlanChatSync {
        mode: SearchSyncMode::Replace,
        chat_id: "chat",
        transcript_view_id: "view",
        target_through,
        expected_after_ordinal: 0,
    };
    plan_chat_sync(db, plan, clock).unwrap();
    plan
}

pub(super) fn search_options<'a>(
    query: &'a ChatSearchQueryV1,
    allowed_chats: &'a [TranscriptSearchAllowedChat],
) -> SearchIndexOptions<'a> {
    SearchIndexOptions {
        role: None,
        query,
        allowed_chats,
        order: TranscriptSearchOrder::Relevance,
        mode: ChatSearchResultMode::Page,
        offset: None,
        limit: None,
        snippet_limit: None,
    }
}

fn marker_query(markers: &[&str]) -> ChatSearchQueryV1 {
    ChatSearchQueryV1 {
        version: 1,
        clauses: markers
            .iter()
            .map(|&marker| ChatSearchClauseV1::AllWords {
                tokens: vec![ChatSearchTokenV1 {
                    text: marker.into(),
                    normalized: marker.into(),
                    match_kind: ChatSearchTokenMatch::Exact,
                }],
            })
            .collect(),
    }
}

#[test]
fn discards_prior_completion_search_hits_when_reopening_a_version_9_index() {
    let directory = directory();
    let path = directory.path().join("index.sqlite");
    let mut prior = open_search_database(&path).unwrap().db;
    let clock = ManualClock::new(CLOCK_MS);
    let plan = build(&prior, 1, &clock);
    insert_rows_batch(
        &prior,
        InsertRowsBatch {
            chat_id: plan.chat_id,
            transcript_view_id: plan.transcript_view_id,
            rows: &[row(1, "Completed")],
            advance_to: 1,
        },
        &clock,
    )
    .unwrap();
    finish_chat_sync(&prior, plan.chat_id, plan.transcript_view_id, &clock).unwrap();
    let query = compile_chat_search_query("completed", None);
    let allowed = [TranscriptSearchAllowedChat {
        chat_id: plan.chat_id.into(),
        transcript_view_id: plan.transcript_view_id.into(),
        through_ordinal: 1,
    }];
    let options = search_options(&query, &allowed);
    assert_eq!(
        search_transcript_index_v1(&mut prior, options)
            .unwrap()
            .results
            .len(),
        1
    );
    prior.pragma_update(None, "user_version", 9).unwrap();
    close_search_database(prior).unwrap();

    let mut reopened = open_search_database(&path).unwrap();
    assert!(reopened.recreated);
    assert!(list_chat_states(&reopened.db).unwrap().is_empty());
    assert!(
        search_transcript_index_v1(&mut reopened.db, options)
            .unwrap()
            .results
            .is_empty()
    );
    close_search_database(reopened.db).unwrap();
}

#[test]
fn returns_deterministic_bounded_failure_details_for_the_requested_allowlist() {
    let directory = directory();
    let mut db = open_search_database(&directory.path().join("index.sqlite"))
        .unwrap()
        .db;
    let clock = ManualClock::new(CLOCK_MS);
    let allowed: Vec<_> = (0..25)
        .map(|index| TranscriptSearchAllowedChat {
            chat_id: (1_785_337_200_000_000_u64 + index).to_string(),
            transcript_view_id: format!("view-{index:02}"),
            through_ordinal: 0,
        })
        .collect();
    for chat in allowed.iter().rev() {
        mark_chat_failed(
            &db,
            &chat.chat_id,
            &chat.transcript_view_id,
            "TRANSCRIPT_UNAVAILABLE",
            &clock,
        )
        .unwrap();
    }
    let query = compile_chat_search_query("", None);
    let result = search_transcript_index_v1(&mut db, search_options(&query, &allowed)).unwrap();
    assert_eq!(result.index.failed_chat_count, 25);
    assert_eq!(result.index.failed_chats_omitted_count, 5);
    assert_eq!(
        result
            .index
            .failed_chats
            .iter()
            .map(|chat| &chat.chat_id)
            .collect::<Vec<_>>(),
        allowed[..20]
            .iter()
            .map(|chat| &chat.chat_id)
            .collect::<Vec<_>>(),
    );
    assert_eq!(
        serde_json::to_value(&result.index.failed_chats[0]).unwrap(),
        json!({
            "chatId": allowed[0].chat_id,
            "transcriptViewId": allowed[0].transcript_view_id,
            "stage": "indexing",
            "errorCode": "TRANSCRIPT_UNAVAILABLE",
            "indexedThroughOrdinal": 0,
            "targetThroughOrdinal": 0,
            "recovery": "source-required"
        })
    );
}

#[test]
fn returns_normalized_terminal_pages_for_empty_searches() {
    let directory = directory();
    let mut db = open_search_database(&directory.path().join("index.sqlite"))
        .unwrap()
        .db;
    for (term, offset, requested, expected) in [("empty", 25, 500, 100), ("", 12, 25, 25)] {
        let query = compile_chat_search_query(term, None);
        let page = search_transcript_index_v1(
            &mut db,
            SearchIndexOptions {
                role: None,
                offset: Some(Number::from(f64::from(offset))),
                limit: Some(Number::from(f64::from(requested))),
                ..search_options(&query, &[])
            },
        )
        .unwrap()
        .page;
        assert_eq!(
            page,
            ChatSearchPage {
                offset: u64::try_from(offset).unwrap(),
                limit: expected,
                total: 0,
                has_more: false,
                next_offset: None,
            }
        );
    }
}

#[test]
fn timestamp_bytes_are_bounded_in_code_and_storage() {
    let directory = directory();
    let db = open_search_database(&directory.path().join("index.sqlite"))
        .unwrap()
        .db;
    let clock = ManualClock::new(CLOCK_MS);
    let plan = build(&db, 1, &clock);
    let mut first = row(1, "body");
    let oversized = "\u{e9}".repeat(SEARCH_TIMESTAMP_MAX_BYTES / 2 + 1);
    first.row.timestamp = Some(oversized.clone());
    let insert = |first: &HistoricalSearchMessageRow| {
        insert_rows_batch(
            &db,
            InsertRowsBatch {
                chat_id: plan.chat_id,
                transcript_view_id: plan.transcript_view_id,
                rows: std::slice::from_ref(first),
                advance_to: 1,
            },
            &clock,
        )
    };
    let changes = db.total_changes();
    assert!(matches!(insert(&first), Err(SearchSchemaError::InvalidRow)));
    assert_eq!(db.total_changes(), changes);
    assert!(db.execute(
        "INSERT INTO search_chunks (chat_id, transcript_view_id, ordinal, role, timestamp, body_zstd)
         VALUES (?, ?, 1, 0, ?, X'00')",
        rusqlite::params![plan.chat_id, plan.transcript_view_id, oversized],
    ).is_err());
    first.row.timestamp = Some("\u{e9}".repeat(SEARCH_TIMESTAMP_MAX_BYTES / 2));
    insert(&first).unwrap();
    finish_chat_sync(&db, plan.chat_id, plan.transcript_view_id, &clock).unwrap();
    for table in ["search_chunks", "search_chunks_fts"] {
        assert!(
            rows(
                &db,
                &format!(
                    "SELECT name FROM pragma_table_xinfo('{table}') WHERE name = 'chat_scope'"
                )
            )
            .is_empty()
        );
    }
}

#[test]
fn every_query_path_stops_at_the_request_frontier() {
    let directory = directory();
    let mut db = open_search_database(&directory.path().join("index.sqlite"))
        .unwrap()
        .db;
    let clock = ManualClock::new(CLOCK_MS);
    let plan = build(&db, 2, &clock);
    insert_rows_batch(
        &db,
        InsertRowsBatch {
            chat_id: plan.chat_id,
            transcript_view_id: plan.transcript_view_id,
            rows: &[
                row(1, "alphafrontier betafrontier"),
                row(2, "alphafrontier betafrontier laterfrontier"),
            ],
            advance_to: 2,
        },
        &clock,
    )
    .unwrap();
    finish_chat_sync(&db, plan.chat_id, plan.transcript_view_id, &clock).unwrap();
    let allowed = [TranscriptSearchAllowedChat {
        chat_id: plan.chat_id.into(),
        transcript_view_id: plan.transcript_view_id.into(),
        through_ordinal: 1,
    }];
    let marker = compile_chat_search_query("laterfrontier", None);
    assert!(
        search_transcript_index_v1(&mut db, search_options(&marker, &allowed))
            .unwrap()
            .results
            .is_empty()
    );

    let query = marker_query(&["alphafrontier", "betafrontier"]);
    let result = search_transcript_index_v1(&mut db, search_options(&query, &allowed)).unwrap();
    assert_eq!(result.results.len(), 1);
    assert_eq!(result.results[0].chat_id, plan.chat_id);
    assert_eq!(result.results[0].matched_message_count, 1);
    assert_eq!(
        result.results[0]
            .snippets
            .iter()
            .map(|snippet| snippet.ordinal)
            .collect::<Vec<_>>(),
        [1],
    );
    assert_eq!(result.index.indexed_chat_count, 1);
    assert_eq!(result.index.pending_chat_count, 0);
    assert_eq!(result.index.failed_chat_count, 0);
    assert_eq!(result.index.unindexed_chat_count, 0);
    assert_eq!(result.index.unsupported_chat_count, 0);
    assert!(!result.index.results_truncated);
}

#[test]
fn indexed_role_search_finds_the_oldest_match_across_short_ranges() {
    let directory = directory();
    let mut db = open_search_database(&directory.path().join("index.sqlite"))
        .unwrap()
        .db;
    let clock = ManualClock::new(CLOCK_MS);
    let mut allowed = Vec::new();
    for (chat_id, count) in [("first", 7000), ("other", 11000), ("last", 7000)] {
        plan_chat_sync(
            &db,
            PlanChatSync {
                mode: SearchSyncMode::Replace,
                chat_id,
                transcript_view_id: "view",
                target_through: count as u64,
                expected_after_ordinal: 0,
            },
            &clock,
        )
        .unwrap();
        for offset in (0..count).step_by(SEARCH_INGEST_TXN_MAX_ROWS) {
            let end = (offset + SEARCH_INGEST_TXN_MAX_ROWS).min(count);
            let mut batch: Vec<_> = (offset + 1..=end)
                .map(|i| row(i as u64, "rangemarker"))
                .collect();
            if offset == 0 {
                batch[0].row.body.push_str(" raremarker");
            }
            if chat_id == "first" && offset == 0 {
                batch[0].row.role = Role::User;
            }
            insert_rows_batch(
                &db,
                InsertRowsBatch {
                    chat_id,
                    transcript_view_id: "view",
                    rows: &batch,
                    advance_to: end as u64,
                },
                &clock,
            )
            .unwrap();
        }
        finish_chat_sync(&db, chat_id, "view", &clock).unwrap();
        if chat_id != "other" {
            allowed.push(TranscriptSearchAllowedChat {
                chat_id: chat_id.into(),
                transcript_view_id: "view".into(),
                through_ordinal: count as u64,
            });
        }
    }
    for marker in ["absentmarker", "raremarker", "rangemarker"] {
        let result = search_transcript_index_v1(
            &mut db,
            SearchIndexOptions {
                role: Some(garcon_contract::chat_search::ChatSearchRole::User),
                ..search_options(&marker_query(&[marker]), &allowed)
            },
        )
        .unwrap();
        let staged = db
            .prepare("SELECT 1 FROM sqlite_temp_master WHERE name='search_scoped_chunks'")
            .unwrap()
            .exists([])
            .unwrap();
        assert_eq!(staged, marker == "rangemarker", "{marker}");
        assert!(!result.index.results_truncated);
        if marker == "absentmarker" {
            assert!(result.results.is_empty());
        } else {
            assert_eq!(result.results.len(), 1);
            assert_eq!(result.results[0].chat_id, "first");
            assert_eq!(result.results[0].snippets[0].ordinal, 1);
        }
    }
}

#[test]
fn bounds_broad_match_materialization_and_preserves_later_exact_queries() {
    let directory = directory();
    let mut db = open_search_database(&directory.path().join("index.sqlite"))
        .unwrap()
        .db;
    let clock = ManualClock::new(CLOCK_MS);
    let count = SEARCH_QUERY_MATCH_ROW_LIMIT + 2025;
    let plan = build(&db, count as u64, &clock);
    for offset in (0..count).step_by(SEARCH_INGEST_TXN_MAX_ROWS) {
        let end = (offset + SEARCH_INGEST_TXN_MAX_ROWS).min(count);
        let batch: Vec<_> = (offset + 1..=end)
            .map(|ordinal| {
                let body = match ordinal {
                    1 => "broadmarker oldestexactmarker",
                    even if even % 2 == 0 => "broadmarker intersectionmarker",
                    _ => "broadmarker",
                };
                let mut item = row(ordinal as u64, body);
                if ordinal <= 20 {
                    item.row.role = Role::User;
                }
                item
            })
            .collect();
        insert_rows_batch(
            &db,
            InsertRowsBatch {
                chat_id: plan.chat_id,
                transcript_view_id: plan.transcript_view_id,
                rows: &batch,
                advance_to: end as u64,
            },
            &clock,
        )
        .unwrap();
    }
    finish_chat_sync(&db, plan.chat_id, plan.transcript_view_id, &clock).unwrap();
    let allowed = [TranscriptSearchAllowedChat {
        chat_id: plan.chat_id.into(),
        transcript_view_id: plan.transcript_view_id.into(),
        through_ordinal: count as u64,
    }];
    let search = |db: &mut Connection, markers: &[&str]| {
        search_transcript_index_v1(db, search_options(&marker_query(markers), &allowed)).unwrap()
    };
    db.execute_batch("DROP INDEX search_chunks_role").unwrap();
    for indexed in [false, true] {
        if indexed {
            db.execute_batch("CREATE INDEX search_chunks_role ON search_chunks(chat_id, transcript_view_id, ordinal, role)").unwrap();
        }
        let mut workspace = allowed.to_vec();
        workspace.extend((1..=10).map(|i| TranscriptSearchAllowedChat {
            chat_id: format!("empty{i}"),
            ..allowed[0].clone()
        }));
        let all = search_transcript_index_v1(
            &mut db,
            SearchIndexOptions {
                role: Some(garcon_contract::chat_search::ChatSearchRole::User),
                ..search_options(&marker_query(&["broadmarker"]), &workspace)
            },
        )
        .unwrap();
        assert_eq!(all.index.results_truncated, !indexed);
        if indexed {
            assert_eq!(all.results[0].matched_message_count, 20);
        }
        let filtered = search_transcript_index_v1(
            &mut db,
            SearchIndexOptions {
                role: Some(garcon_contract::chat_search::ChatSearchRole::User),
                snippet_limit: Some(Number(20.0)),
                ..search_options(&marker_query(&["broadmarker"]), &allowed)
            },
        )
        .unwrap();
        assert_eq!(filtered.index.results_truncated, !indexed);
        if !indexed {
            assert!(filtered.results.is_empty());
            continue;
        }
        assert_eq!(filtered.results[0].snippets.len(), 20);
        assert!(
            filtered.results[0]
                .snippets
                .iter()
                .all(|s| s.role == Role::User)
        );
    }
    let broad = search(&mut db, &["broadmarker"]);
    assert!(broad.index.results_truncated);
    assert_eq!(broad.results.len(), 1);
    assert_eq!(broad.results[0].chat_id, plan.chat_id);
    assert_eq!(
        broad.results[0].matched_message_count,
        SEARCH_QUERY_MATCH_ROW_LIMIT as u64
    );
    assert!(
        broad.results[0]
            .snippets
            .iter()
            .all(|snippet| snippet.ordinal > 2025)
    );

    let intersection = search(&mut db, &["broadmarker", "intersectionmarker"]);
    assert!(intersection.index.results_truncated);
    assert_eq!(intersection.results.len(), 1);
    assert_eq!(intersection.results[0].chat_id, plan.chat_id);

    let exact = search(&mut db, &["oldestexactmarker"]);
    assert!(!exact.index.results_truncated);
    assert_eq!(exact.results.len(), 1);
    assert_eq!(exact.results[0].chat_id, plan.chat_id);
    assert_eq!(exact.results[0].matched_message_count, 1);
    assert_eq!(exact.results[0].snippets.len(), 1);
    assert_eq!(exact.results[0].snippets[0].ordinal, 1);

    let frontier = count as i64 + 250_000 - 20;
    db.execute(
        "WITH RECURSIVE extra(n) AS (VALUES(?1+1) UNION ALL SELECT n+1 FROM extra WHERE n<=?2)
         INSERT INTO search_chunks SELECT NULL,'chat','view',n,0,NULL,?3 FROM extra",
        rusqlite::params![
            count as i64,
            frontier,
            zstd::bulk::compress(b"unrelated", 3).unwrap()
        ],
    )
    .unwrap();
    db.execute("INSERT INTO search_chunks_fts(rowid, body) SELECT id, 'unrelated' FROM search_chunks WHERE ordinal > ?", [count as i64]).unwrap();
    db.execute(
        "UPDATE search_chat_state SET indexed_through=?1, target_through=?1",
        [frontier + 1],
    )
    .unwrap();
    for through_ordinal in [frontier, frontier + 1] {
        let scope = [TranscriptSearchAllowedChat {
            through_ordinal: through_ordinal as u64,
            ..allowed[0].clone()
        }];
        let result = search_transcript_index_v1(
            &mut db,
            SearchIndexOptions {
                role: Some(garcon_contract::chat_search::ChatSearchRole::User),
                ..search_options(&marker_query(&["broadmarker"]), &scope)
            },
        )
        .unwrap();
        assert_eq!(result.index.results_truncated, through_ordinal > frontier);
        assert_eq!(result.results.is_empty(), through_ordinal > frontier);
    }
}

#[test]
fn pages_500_distinct_chats_and_honors_ordered_allowlist_priority() {
    let directory = directory();
    let mut db = open_search_database(&directory.path().join("index.sqlite"))
        .unwrap()
        .db;
    let clock = ManualClock::new(CLOCK_MS);
    let marker = "paginationmarker";
    let allowed: Vec<_> = (0..525)
        .map(|index| {
            let chat_id = format!("chat-page-{index:04}");
            let transcript_view_id = format!("view-page-{index:04}");
            plan_chat_sync(
                &db,
                PlanChatSync {
                    mode: SearchSyncMode::Replace,
                    chat_id: &chat_id,
                    transcript_view_id: &transcript_view_id,
                    target_through: 1,
                    expected_after_ordinal: 0,
                },
                &clock,
            )
            .unwrap();
            insert_rows_batch(
                &db,
                InsertRowsBatch {
                    chat_id: &chat_id,
                    transcript_view_id: &transcript_view_id,
                    rows: &[row(1, marker)],
                    advance_to: 1,
                },
                &clock,
            )
            .unwrap();
            finish_chat_sync(&db, &chat_id, &transcript_view_id, &clock).unwrap();
            TranscriptSearchAllowedChat {
                chat_id,
                transcript_view_id,
                through_ordinal: 1,
            }
        })
        .collect();
    let query = marker_query(&[marker]);
    let paged =
        |db: &mut Connection, allowed: &[TranscriptSearchAllowedChat], order, offset: u32| {
            search_transcript_index_v1(
                db,
                SearchIndexOptions {
                    role: None,
                    order,
                    offset: Some(Number::from(f64::from(offset))),
                    limit: Some(Number::from(50.0)),
                    ..search_options(&query, allowed)
                },
            )
            .unwrap()
        };
    let pages: Vec<_> = (0..500)
        .step_by(50)
        .map(|offset| paged(&mut db, &allowed, TranscriptSearchOrder::Relevance, offset))
        .collect();
    let ids: Vec<_> = pages
        .iter()
        .flat_map(|page| page.results.iter().map(|entry| &entry.chat_id))
        .collect();
    assert_eq!(ids.len(), 500);
    assert_eq!(ids.iter().collect::<HashSet<_>>().len(), 500);
    assert_eq!(pages[0].mode, ChatSearchResultMode::Page);
    assert_eq!(pages[0].snippet_limit, 3);
    for index in [0, 9] {
        let offset = index as u64 * 50;
        assert_eq!(
            pages[index].page,
            ChatSearchPage {
                offset,
                limit: 50,
                total: 525,
                has_more: true,
                next_offset: Some(offset + 50),
            }
        );
    }
    assert_eq!(pages[9].results[0].matched_message_count, 1);
    assert_eq!(pages[9].results[0].snippets.len(), 1);
    assert_eq!(pages[9].results[0].snippets[0].ordinal, 1);

    let reversed: Vec<_> = allowed.iter().rev().cloned().collect();
    let allowlist = paged(&mut db, &reversed, TranscriptSearchOrder::Allowlist, 50);
    assert_eq!(
        allowlist
            .results
            .iter()
            .map(|entry| &entry.chat_id)
            .collect::<Vec<_>>(),
        reversed[50..100]
            .iter()
            .map(|entry| &entry.chat_id)
            .collect::<Vec<_>>(),
    );
    let prefix = search_transcript_index_v1(
        &mut db,
        SearchIndexOptions {
            role: None,
            mode: ChatSearchResultMode::Prefix,
            limit: Some(Number::from(500.0)),
            snippet_limit: Some(Number::from(1.0)),
            ..search_options(&query, &allowed)
        },
    )
    .unwrap();
    assert_eq!(prefix.mode, ChatSearchResultMode::Prefix);
    assert_eq!(prefix.snippet_limit, 1);
    assert_eq!(
        prefix.page,
        ChatSearchPage {
            offset: 0,
            limit: 500,
            total: 525,
            has_more: true,
            next_offset: Some(500),
        }
    );
    assert_eq!(
        prefix
            .results
            .iter()
            .map(|entry| &entry.chat_id)
            .collect::<Vec<_>>(),
        ids
    );
    assert!(prefix.results.iter().all(|entry| entry.snippets.len() == 1));
    assert_eq!(prefix.results[0].score, pages[0].results[0].score);
    assert_eq!(prefix.results[0].matched_message_count, 1);
    assert_eq!(
        prefix.results[0].snippets[0],
        pages[0].results[0].snippets[0]
    );

    for (offset, len) in [(500, 25), (600, 0)] {
        let page = paged(&mut db, &allowed, TranscriptSearchOrder::Relevance, offset);
        assert_eq!(page.results.len(), len);
        assert_eq!(
            page.page,
            ChatSearchPage {
                offset: u64::from(offset),
                limit: 50,
                total: 525,
                has_more: false,
                next_offset: None,
            }
        );
    }
}

#[test]
fn physical_deletion_settles_after_a_verified_checkpoint() {
    let directory = directory();
    let path = directory.path().join("index.sqlite");
    let db = open_search_database(&path).unwrap().db;
    let clock = ManualClock::new(CLOCK_MS);
    let marker = "privacysettlementmarker";
    let plan = build(&db, 32, &clock);
    let indexed: Vec<_> = (1..=32).map(|ordinal| row(ordinal, marker)).collect();
    insert_rows_batch(
        &db,
        InsertRowsBatch {
            chat_id: plan.chat_id,
            transcript_view_id: plan.transcript_view_id,
            rows: &indexed,
            advance_to: 32,
        },
        &clock,
    )
    .unwrap();
    finish_chat_sync(&db, plan.chat_id, plan.transcript_view_id, &clock).unwrap();
    let pinned = open_search_read_database(&path).unwrap();
    pinned.execute_batch("BEGIN").unwrap();
    assert_eq!(
        rows(&pinned, "SELECT COUNT(*) FROM search_chunks"),
        [[json!(32)]]
    );
    while !delete_chat_batch(&db, plan.chat_id, Some(8)).unwrap().done {}

    let mut fresh = open_search_read_database(&path).unwrap();
    let query = compile_chat_search_query(marker, None);
    let allowed = [TranscriptSearchAllowedChat {
        chat_id: plan.chat_id.into(),
        transcript_view_id: plan.transcript_view_id.into(),
        through_ordinal: 32,
    }];
    assert!(
        search_transcript_index_v1(&mut fresh, search_options(&query, &allowed))
            .unwrap()
            .results
            .is_empty()
    );
    fresh.close().unwrap();
    assert_ne!(observe_wal_truncate(&db).unwrap().busy, 0);

    pinned.execute_batch("COMMIT").unwrap();
    pinned.close().unwrap();
    assert_eq!(observe_wal_truncate(&db).unwrap().busy, 0);
    close_search_database(db).unwrap();
    for file in [path, directory.path().join("index.sqlite-wal")] {
        match std::fs::read(file) {
            Ok(bytes) => assert!(
                !bytes
                    .windows(marker.len())
                    .any(|window| window == marker.as_bytes())
            ),
            Err(error) => assert_eq!(error.kind(), std::io::ErrorKind::NotFound),
        }
    }
}

#[test]
fn sparse_source_pages_advance_without_chunks() {
    let directory = directory();
    let db = open_search_database(&directory.path().join("index.sqlite"))
        .unwrap()
        .db;
    let clock = ManualClock::new(CLOCK_MS);
    let plan = build(&db, 9, &clock);
    insert_rows_batch(
        &db,
        InsertRowsBatch {
            chat_id: plan.chat_id,
            transcript_view_id: plan.transcript_view_id,
            rows: &[],
            advance_to: 9,
        },
        &clock,
    )
    .unwrap();
    let state = finish_chat_sync(&db, plan.chat_id, plan.transcript_view_id, &clock).unwrap();
    assert_eq!(state.status, SearchChatStatus::Indexed);
    assert_eq!(state.indexed_through, 9);
    assert_eq!(state.target_through, 9);
    assert!(rows(&db, "SELECT id FROM search_chunks").is_empty());
    run_idle_maintenance(&db).unwrap();
}

#[test]
fn a_covered_plan_performs_zero_writes_and_append_fences_the_frontier() {
    let directory = directory();
    let opened = open_search_database(&directory.path().join("index.sqlite")).unwrap();
    let db = opened.db;
    let clock = ManualClock::new(CLOCK_MS);
    let plan = build(&db, 4, &clock);
    insert_rows_batch(
        &db,
        InsertRowsBatch {
            chat_id: "chat",
            transcript_view_id: "view",
            rows: &[row(4, "quartz")],
            advance_to: 4,
        },
        &clock,
    )
    .unwrap();
    finish_chat_sync(&db, "chat", "view", &clock).unwrap();
    let changes = db.total_changes();
    assert!(matches!(
        plan_chat_sync(&db, plan, &clock).unwrap(),
        SearchSyncPlan::Current { .. }
    ));
    assert_eq!(db.total_changes(), changes);
    let gap = PlanChatSync {
        mode: SearchSyncMode::Append,
        target_through: 6,
        expected_after_ordinal: 3,
        ..plan
    };
    assert!(matches!(
        plan_chat_sync(&db, gap, &clock),
        Err(SearchSchemaError::IndexGap)
    ));
    assert_eq!(db.total_changes(), changes);
}

#[test]
fn only_the_committed_prefix_of_the_current_searchable_view_is_visible() {
    let directory = directory();
    let mut db = open_search_database(&directory.path().join("index.sqlite"))
        .unwrap()
        .db;
    let clock = ManualClock::new(CLOCK_MS);
    let plan = build(&db, 2, &clock);
    insert_rows_batch(
        &db,
        InsertRowsBatch {
            chat_id: "chat",
            transcript_view_id: "view",
            rows: &[row(1, "prefixmarker")],
            advance_to: 1,
        },
        &clock,
    )
    .unwrap();

    let search = |db: &mut Connection| {
        search_transcript_index_v1(
            db,
            SearchIndexOptions {
                role: None,
                query: &compile_chat_search_query("prefixmarker", None),
                allowed_chats: &[TranscriptSearchAllowedChat {
                    chat_id: "chat".into(),
                    transcript_view_id: "view".into(),
                    through_ordinal: 2,
                }],
                order: TranscriptSearchOrder::Relevance,
                mode: ChatSearchResultMode::Page,
                offset: None,
                limit: None,
                snippet_limit: None,
            },
        )
        .unwrap()
    };
    let pending = search(&mut db);
    assert_eq!(pending.results.len(), 1);
    assert_eq!(pending.results[0].matched_message_count, 1);
    assert_eq!(pending.index.pending_chat_count, 1);

    mark_chat_failed(&db, "chat", "view", "SEARCH_ROW_INVALID", &clock).unwrap();
    assert!(search(&mut db).results.is_empty());
    plan_chat_sync(
        &db,
        PlanChatSync {
            transcript_view_id: "replacement",
            target_through: 1,
            ..plan
        },
        &clock,
    )
    .unwrap();
    assert!(search(&mut db).results.is_empty());
}

#[test]
fn an_invalid_row_rolls_back_the_batch_and_fts_trigger() {
    let directory = directory();
    let opened = open_search_database(&directory.path().join("index.sqlite")).unwrap();
    let db = opened.db;
    let clock = ManualClock::new(CLOCK_MS);
    build(&db, 5, &clock);
    let result = insert_rows_batch(
        &db,
        InsertRowsBatch {
            chat_id: "chat",
            transcript_view_id: "view",
            rows: &[row(1, "quartz"), row(3, "")],
            advance_to: 3,
        },
        &clock,
    );
    assert!(matches!(result, Err(SearchSchemaError::InvalidRow)));
    assert!(rows(&db, "SELECT id FROM search_chunks").is_empty());
    assert!(
        rows(
            &db,
            "SELECT rowid FROM search_chunks_fts WHERE search_chunks_fts MATCH 'quartz'"
        )
        .is_empty()
    );
    assert_eq!(
        get_chat_state(&db, "chat")
            .unwrap()
            .unwrap()
            .indexed_through,
        0
    );
    assert!(matches!(
        finish_chat_sync(&db, "chat", "view", &clock),
        Err(SearchSchemaError::InvalidFrontier)
    ));
}

#[test]
fn enforces_ingest_budgets_without_losing_a_large_safe_frontier() {
    let directory = directory();
    let opened = open_search_database(&directory.path().join("index.sqlite")).unwrap();
    let db = opened.db;
    let clock = ManualClock::new(CLOCK_MS);
    let frontier = 9_007_199_254_740_991;
    let plan = build(&db, frontier, &clock);
    assert!(matches!(
        plan_chat_sync(
            &db,
            PlanChatSync {
                target_through: frontier + 1,
                ..plan
            },
            &clock
        ),
        Err(SearchSchemaError::InvalidFrontier)
    ));
    let insert = |rows: &[HistoricalSearchMessageRow]| {
        insert_rows_batch(
            &db,
            InsertRowsBatch {
                chat_id: "chat",
                transcript_view_id: "view",
                rows,
                advance_to: frontier,
            },
            &clock,
        )
    };
    assert!(matches!(
        insert(&vec![row(1, "word"); SEARCH_INGEST_TXN_MAX_ROWS + 1]),
        Err(SearchSchemaError::BatchTooLarge)
    ));
    let oversized = "x".repeat(SEARCH_INGEST_ROW_MAX_BYTES + 1);
    assert!(matches!(
        insert(&[row(1, &oversized)]),
        Err(SearchSchemaError::RowTooLarge)
    ));
    let large = row(1, &oversized[..SEARCH_INGEST_ROW_MAX_BYTES]);
    assert!(matches!(
        insert(&[large, row(2, "word")]),
        Err(SearchSchemaError::BatchTooLarge)
    ));
    assert_eq!(status_counts(&db).unwrap().backlog_rows, frontier);
    assert_eq!(
        insert(&[row(frontier, "quartz")]).unwrap().indexed_through,
        frontier
    );
    assert_eq!(
        finish_chat_sync(&db, "chat", "view", &clock)
            .unwrap()
            .target_through,
        frontier
    );
}

#[test]
fn bounds_stale_cleanup_and_keeps_failure_frontiers_view_local() {
    let directory = directory();
    let opened = open_search_database(&directory.path().join("index.sqlite")).unwrap();
    let db = opened.db;
    let clock = ManualClock::new(CLOCK_MS);
    let plan = build(&db, 4, &clock);
    insert_rows_batch(
        &db,
        InsertRowsBatch {
            chat_id: "chat",
            transcript_view_id: "view",
            rows: &[row(1, "old first"), row(2, "old second")],
            advance_to: 3,
        },
        &clock,
    )
    .unwrap();
    mark_chat_failed(&db, "chat", "view", "READ_FAILED", &clock).unwrap();
    let failed = get_chat_state(&db, "chat").unwrap().unwrap();
    assert_eq!(
        (failed.status, failed.indexed_through, failed.target_through),
        (SearchChatStatus::Failed, 3, 4)
    );
    let retry = plan_chat_sync(&db, plan, &clock).unwrap();
    assert!(
        matches!(retry, SearchSyncPlan::Build { state, stale_rows: false } if state.indexed_through == 3)
    );
    mark_chat_failed(&db, "chat", "next", "READ_FAILED", &clock).unwrap();
    let failed = get_chat_state(&db, "chat").unwrap().unwrap();
    assert_eq!(
        (failed.status, failed.indexed_through, failed.target_through),
        (SearchChatStatus::Failed, 0, 0)
    );
    let cleanup = DeleteStaleRows {
        chat_id: "chat",
        keep_view_id: "next",
        keep_through: 0,
        limit: Some(1),
    };
    assert_eq!(delete_stale_rows_batch(&db, cleanup).unwrap(), 1);
    assert_eq!(delete_stale_rows_batch(&db, cleanup).unwrap(), 1);
    assert_eq!(delete_stale_rows_batch(&db, cleanup).unwrap(), 0);
    assert_eq!(
        delete_chat_batch(&db, "chat", Some(1)).unwrap(),
        DeleteChatProgress {
            done: true,
            deleted_rows: 0
        }
    );
    assert!(list_state_chat_ids(&db).unwrap().is_empty());
}
