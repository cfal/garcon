use std::path::Path;

use garcon_contract::chat_search::{TranscriptSearchAllowedChat, compile_chat_search_query};
use garcon_js::clock::ManualClock;
use garcon_search::{
    query::{SearchError, SearchIndexResult, search_transcript_index_v1},
    schema::*,
};
use rusqlite::{Connection, params};
use serde_json::json;

use super::schema::{CLOCK_MS, chunk_body, directory, row, rows, search_options};

fn index_chat(db: &Connection, clock: &ManualClock, chat_id: &str, view: &str, bodies: &[&str]) {
    let target_through = bodies.len() as u64;
    let plan = plan_chat_sync(
        db,
        PlanChatSync {
            mode: SearchSyncMode::Replace,
            chat_id,
            transcript_view_id: view,
            target_through,
            expected_after_ordinal: 0,
        },
        clock,
    )
    .unwrap();
    if let SearchSyncPlan::Build {
        stale_rows: true, ..
    } = plan
    {
        let stale = DeleteStaleRows {
            chat_id,
            keep_view_id: view,
            keep_through: 0,
            limit: None,
        };
        while delete_stale_rows_batch(db, stale).unwrap() != 0 {}
    }
    let rows: Vec<_> = (1..=target_through)
        .zip(bodies)
        .map(|(ordinal, body)| row(ordinal, body))
        .collect();
    for batch in rows.chunks(200) {
        insert_rows_batch(
            db,
            InsertRowsBatch {
                chat_id,
                transcript_view_id: view,
                rows: batch,
                advance_to: batch.last().map_or(target_through, |row| row.ordinal),
            },
            clock,
        )
        .unwrap();
    }
    finish_chat_sync(db, chat_id, view, clock).unwrap();
}

fn allowed(chat_id: &str, view: &str, through_ordinal: u64) -> TranscriptSearchAllowedChat {
    TranscriptSearchAllowedChat {
        chat_id: chat_id.into(),
        transcript_view_id: view.into(),
        through_ordinal,
    }
}

fn search(
    db: &mut Connection,
    text: &str,
    allowed: &[TranscriptSearchAllowedChat],
) -> Result<SearchIndexResult, SearchError> {
    let query = compile_chat_search_query(text, None);
    search_transcript_index_v1(db, search_options(&query, allowed))
}

fn snippets(result: &SearchIndexResult) -> Vec<(u64, &str)> {
    result
        .results
        .iter()
        .flat_map(|hit| &hit.snippets)
        .map(|snippet| (snippet.ordinal, snippet.text.as_str()))
        .collect()
}

fn count(db: &Connection, sql: &str) -> i64 {
    db.query_row(sql, [], |row| row.get(0)).unwrap()
}

fn matching_rowids(db: &Connection, table: &str, term: &str) -> Vec<i64> {
    let mut statement = db
        .prepare(&format!("SELECT rowid FROM {table} WHERE {table} MATCH ?"))
        .unwrap();
    statement
        .query_map([term], |row| row.get(0))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap()
}

fn index_postings(db: &Connection, term: &str) -> usize {
    matching_rowids(db, "search_chunks_fts", term).len()
}

fn assert_postings_match_rows(db: &Connection) {
    db.execute(
        "INSERT INTO search_chunks_fts(search_chunks_fts) VALUES ('integrity-check')",
        [],
    )
    .unwrap();
    db.execute_batch(
        "DROP TABLE IF EXISTS temp.index_instances;
         DROP TABLE IF EXISTS temp.reference_instances;
         DROP TABLE IF EXISTS temp.reference;
         CREATE VIRTUAL TABLE temp.reference
           USING fts5(body, tokenize='unicode61 remove_diacritics 2');
         CREATE VIRTUAL TABLE temp.reference_instances
           USING fts5vocab(temp, reference, instance);
         CREATE VIRTUAL TABLE temp.index_instances
           USING fts5vocab(main, search_chunks_fts, instance);",
    )
    .unwrap();
    let chunks: Vec<(i64, String)> = db
        .prepare("SELECT id, body_zstd FROM search_chunks ORDER BY id")
        .unwrap()
        .query_map([], |row| {
            Ok((row.get(0)?, chunk_body(&row.get::<_, Vec<u8>>(1)?)))
        })
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    for (id, body) in &chunks {
        db.execute(
            "INSERT INTO temp.reference(rowid, body) VALUES (?, ?)",
            params![id, body],
        )
        .unwrap();
    }
    let instances = |table: &str| {
        rows(
            db,
            &format!("SELECT term, doc, col, offset FROM temp.{table} ORDER BY term, doc, offset"),
        )
    };
    assert_eq!(
        instances("index_instances"),
        instances("reference_instances")
    );
    assert_eq!(
        rows(db, "SELECT id FROM search_chunks_fts_docsize ORDER BY id"),
        rows(db, "SELECT id FROM search_chunks ORDER BY id"),
    );
    assert_eq!(
        count(db, "SELECT COUNT(*) FROM search_chunks_fts"),
        chunks.len() as i64
    );
}

fn file_contains(path: &Path, marker: &str) -> bool {
    match std::fs::read(path) {
        Ok(bytes) => bytes
            .windows(marker.len())
            .any(|window| window == marker.as_bytes()),
        Err(error)
            if error.kind() == std::io::ErrorKind::NotFound
                && path.ends_with("index.sqlite-wal") =>
        {
            false
        }
        Err(error) => panic!("Cannot read {path:?}: {error}"),
    }
}

#[test]
fn recreates_a_version_11_index_as_an_empty_version_12_index_on_open() {
    let directory = directory();
    let path = directory.path().join("index.sqlite");
    let legacy = Connection::open(&path).unwrap();
    legacy
        .execute_batch(include_str!("../fixtures/schema-v11.sql"))
        .unwrap();
    legacy.close().unwrap();
    assert!(matches!(
        open_search_read_database(&path),
        Err(SearchSchemaError::InvalidSchema)
    ));
    assert!(matches!(
        open_or_create_search_database(&path),
        Err(SearchSchemaError::InvalidSchema)
    ));
    assert!(file_contains(&path, "Quartz retained but failed"));
    let opened = open_search_database(&path).unwrap();
    assert!(opened.recreated);
    assert_eq!(rows(&opened.db, "PRAGMA user_version"), [[json!(12)]]);
    assert!(list_chat_states(&opened.db).unwrap().is_empty());
    assert_eq!(count(&opened.db, "SELECT COUNT(*) FROM search_chunks"), 0);
    assert_eq!(
        rows(
            &opened.db,
            "SELECT name FROM pragma_table_xinfo('search_chunks') WHERE name LIKE 'body%'"
        ),
        [[json!("body_zstd")]]
    );
    close_search_database(opened.db).unwrap();
    assert!(!file_contains(&path, "Quartz retained but failed"));
    let reopened = open_search_database(&path).unwrap();
    assert!(!reopened.recreated);
    close_search_database(reopened.db).unwrap();
    open_search_read_database(&path).unwrap();
}

#[test]
fn validates_exactly_four_fts_shadow_tables() {
    assert_eq!(
        SEARCH_FTS_SHADOW_TABLES,
        [
            "search_chunks_fts_data",
            "search_chunks_fts_idx",
            "search_chunks_fts_docsize",
            "search_chunks_fts_config",
        ]
    );
    let directory = directory();
    let db = open_search_database(&directory.path().join("index.sqlite"))
        .unwrap()
        .db;
    let shadows = rows(
        &db,
        "SELECT name FROM pragma_table_list WHERE schema = 'main' AND type = 'shadow'",
    )
    .into_iter()
    .map(|row| row[0].as_str().unwrap().to_owned())
    .collect();
    require_exact_shadow_set(&shadows).unwrap();
    let v11 = [
        "search_chunks_fts_data",
        "search_chunks_fts_idx",
        "search_chunks_fts_config",
    ]
    .map(str::to_owned)
    .into_iter()
    .collect();
    assert!(matches!(
        require_exact_shadow_set(&v11),
        Err(SearchSchemaError::InvalidSchema)
    ));
}

#[test]
fn bundled_fts5_rejects_contentless_delete_with_columnsize_0_and_only_tombstones_its_deletes() {
    let memory = Connection::open_in_memory().unwrap();
    let rejected = memory
        .execute_batch(
            "CREATE VIRTUAL TABLE rejected
               USING fts5(body, content='', contentless_delete=1, columnsize=0)",
        )
        .unwrap_err();
    assert!(
        rejected
            .to_string()
            .contains("contentless_delete=1 is incompatible with columnsize=0"),
        "{rejected}"
    );

    let directory = directory();
    let path = directory.path().join("tombstones.sqlite");
    let db = Connection::open(&path).unwrap();
    db.execute_batch(
        "PRAGMA journal_mode = WAL;
         PRAGMA secure_delete = ON;
         CREATE VIRTUAL TABLE tombstoned USING fts5(body, content='', contentless_delete=1);
         INSERT INTO tombstoned(tombstoned, rank) VALUES ('secure-delete', 1);
         INSERT INTO tombstoned(rowid, body) VALUES (1, 'syntheticTombstoneMarker');
         DELETE FROM tombstoned WHERE rowid = 1;",
    )
    .unwrap();
    assert!(matching_rowids(&db, "tombstoned", "synthetictombstonemarker").is_empty());
    assert_eq!(observe_wal_truncate(&db).unwrap().busy, 0);
    db.close().unwrap();
    assert!(file_contains(&path, "synthetictombstonemarker"));
}

#[test]
fn compressed_bodies_round_trip_through_every_query_kind_and_snippet() {
    let directory = directory();
    let mut db = open_search_database(&directory.path().join("index.sqlite"))
        .unwrap()
        .db;
    let clock = ManualClock::new(CLOCK_MS);
    let long = format!(
        "{}syntheticneedle tail context",
        "synthetic filler context ".repeat(400)
    );
    let bodies = [
        "Synthetic deployment checklist mentions quartz crystal",
        "The phrase alpha bravo charlie appears here",
        "Prefix probe: transcription of synthetic transcripts",
        "Run abc-123 then open C:\\work\\repo\\main.rs for #731.",
        "Caf\u{e9} cr\u{e8}me br\u{fb}l\u{e9}e \u{1f469}\u{200d}\u{1f4bb}",
        long.as_str(),
        "Decoy abc 123 without its hyphen",
    ];
    index_chat(&db, &clock, "chat", "view", &bodies);
    let allowed = [allowed("chat", "view", bodies.len() as u64)];
    for (query, expected) in [
        ("quartz", vec![(1, bodies[0])]),
        ("\"alpha bravo charlie\"", vec![(2, bodies[1])]),
        ("transcri", vec![(3, bodies[2])]),
        ("abc-123", vec![(4, bodies[3])]),
        (
            "#731",
            vec![(4, "... then open C:\\work\\repo\\main.rs for #731.")],
        ),
        ("C:\\work\\repo\\main.rs", vec![(4, bodies[3])]),
        ("creme", vec![(5, bodies[4])]),
    ] {
        let result = search(&mut db, query, &allowed).unwrap();
        assert_eq!(snippets(&result), expected, "{query}");
    }
    let needle = search(&mut db, "syntheticneedle", &allowed).unwrap();
    let [(6, text)] = snippets(&needle)[..] else {
        panic!("expected one long-body snippet: {needle:?}")
    };
    assert!(text.starts_with("... ") && text.contains("syntheticneedle tail context"));
    let lexical = search(&mut db, "abc 123", &allowed).unwrap();
    let mut lexical = snippets(&lexical);
    lexical.sort();
    assert_eq!(lexical, [(4, bodies[3]), (7, bodies[6])]);
    assert_postings_match_rows(&db);
}

#[test]
fn every_delete_path_removes_postings_logically_and_physically() {
    let directory = directory();
    let path = directory.path().join("index.sqlite");
    let db = open_search_database(&path).unwrap().db;
    db.pragma_update(None, "trusted_schema", false).unwrap();
    let clock = ManualClock::new(CLOCK_MS);
    index_chat(&db, &clock, "kept", "view", &["retainedcontrolmarker kept"]);
    index_chat(
        &db,
        &clock,
        "stale",
        "old",
        &["stalepathmarker one", "stalepathmarker two"],
    );
    index_chat(
        &db,
        &clock,
        "deleted",
        "view",
        &["chatdeletemarker one", "chatdeletemarker two"],
    );
    index_chat(
        &db,
        &clock,
        "cascade",
        "view",
        &["cascadepathmarker one", "cascadepathmarker two"],
    );
    assert_postings_match_rows(&db);
    for marker in ["stalepathmarker", "chatdeletemarker", "cascadepathmarker"] {
        assert_eq!(index_postings(&db, marker), 2);
    }

    index_chat(&db, &clock, "stale", "new", &["replacement row"]);
    assert_postings_match_rows(&db);
    let deletion = delete_chat_batch(&db, "deleted", Some(1)).unwrap();
    assert_eq!((deletion.done, deletion.deleted_rows), (false, 1));
    assert_postings_match_rows(&db);
    while !delete_chat_batch(&db, "deleted", None).unwrap().done {}
    assert_postings_match_rows(&db);
    assert_eq!(
        db.execute(
            "DELETE FROM search_chat_state WHERE chat_id = 'cascade'",
            []
        )
        .unwrap(),
        1
    );
    assert_eq!(
        count(
            &db,
            "SELECT COUNT(*) FROM search_chunks WHERE chat_id = 'cascade'"
        ),
        0
    );
    assert_postings_match_rows(&db);
    for marker in ["stalepathmarker", "chatdeletemarker", "cascadepathmarker"] {
        assert_eq!(index_postings(&db, marker), 0, "{marker}");
    }
    assert_eq!(index_postings(&db, "retainedcontrolmarker"), 1);

    assert_eq!(observe_wal_truncate(&db).unwrap().busy, 0);
    close_search_database(db).unwrap();
    for marker in ["stalepathmarker", "chatdeletemarker", "cascadepathmarker"] {
        for file in [path.clone(), directory.path().join("index.sqlite-wal")] {
            assert!(!file_contains(&file, marker), "{marker} in {file:?}");
        }
    }
    assert!(file_contains(&path, "retainedcontrolmarker"));
}

#[test]
fn a_connection_without_the_body_function_cannot_delete_and_rolls_back() {
    let directory = directory();
    let path = directory.path().join("index.sqlite");
    let db = open_search_database(&path).unwrap().db;
    let clock = ManualClock::new(CLOCK_MS);
    index_chat(
        &db,
        &clock,
        "chat",
        "view",
        &["functionlessmarker one", "functionlessmarker two"],
    );
    close_search_database(db).unwrap();

    let foreign = Connection::open(&path).unwrap();
    for statement in [
        "DELETE FROM search_chunks WHERE chat_id = 'chat'",
        "DELETE FROM search_chat_state WHERE chat_id = 'chat'",
    ] {
        foreign.execute_batch("BEGIN IMMEDIATE").unwrap();
        let error = foreign.execute(statement, []).unwrap_err();
        assert!(
            error
                .to_string()
                .contains(&format!("no such function: {SEARCH_CHUNK_BODY_FUNCTION}")),
            "{error}"
        );
        foreign.execute_batch("ROLLBACK").unwrap();
        assert!(foreign.is_autocommit());
    }
    foreign.close().unwrap();

    let reopened = open_search_database(&path).unwrap();
    assert!(!reopened.recreated);
    let db = reopened.db;
    assert_eq!(count(&db, "SELECT COUNT(*) FROM search_chunks"), 2);
    assert_eq!(list_state_chat_ids(&db).unwrap(), ["chat"]);
    assert_eq!(index_postings(&db, "functionlessmarker"), 2);
    assert_postings_match_rows(&db);
    while !delete_chat_batch(&db, "chat", None).unwrap().done {}
    assert_eq!(index_postings(&db, "functionlessmarker"), 0);
    assert_postings_match_rows(&db);
}

#[test]
fn a_corrupt_or_oversized_body_is_a_typed_error_and_its_delete_rolls_back() {
    let directory = directory();
    let mut db = open_search_database(&directory.path().join("index.sqlite"))
        .unwrap()
        .db;
    let clock = ManualClock::new(CLOCK_MS);
    let corrupt_bodies = [
        "corruptmarker earlierrowmarker one",
        "corruptmarker #731 two",
        "corruptmarker laterrowmarker three",
    ];
    index_chat(&db, &clock, "corrupt", "view", &corrupt_bodies);
    index_chat(&db, &clock, "oversized", "view", &["oversizedmarker #731"]);
    let oversized = zstd::bulk::compress(&vec![b'x'; SEARCH_INGEST_ROW_MAX_BYTES + 1], 3).unwrap();
    for (chat, ordinal, blob) in [
        ("corrupt", 2, b"not a zstd frame".to_vec()),
        ("oversized", 1, oversized),
    ] {
        db.execute(
            "UPDATE search_chunks SET body_zstd = ? WHERE chat_id = ? AND ordinal = ?",
            params![blob, chat, ordinal],
        )
        .unwrap();
    }
    for chat in ["corrupt", "oversized"] {
        let allowed = [allowed(chat, "view", 3)];
        for query in [format!("{chat}marker"), "#731".to_owned()] {
            assert!(
                matches!(
                    search(&mut db, &query, &allowed),
                    Err(SearchError::ChunkBody(_))
                ),
                "{chat} {query}"
            );
        }
    }

    let chunks = count(&db, "SELECT COUNT(*) FROM search_chunks");
    assert!(matches!(
        delete_chat_batch(&db, "corrupt", None),
        Err(SearchSchemaError::IndexCorrupt)
    ));
    assert!(matches!(
        delete_stale_rows_batch(
            &db,
            DeleteStaleRows {
                chat_id: "oversized",
                keep_view_id: "replacement",
                keep_through: 0,
                limit: None,
            },
        ),
        Err(SearchSchemaError::IndexCorrupt)
    ));
    assert!(matches!(
        db.execute("DELETE FROM search_chat_state WHERE chat_id = 'corrupt'", []),
        Err(error) if error.to_string() == "SEARCH_CHUNK_BODY_INVALID"
    ));
    assert!(db.is_autocommit());
    assert_eq!(count(&db, "SELECT COUNT(*) FROM search_chunks"), chunks);
    assert_eq!(list_state_chat_ids(&db).unwrap(), ["corrupt", "oversized"]);
    for (marker, postings) in [
        ("corruptmarker", 3),
        ("earlierrowmarker", 1),
        ("laterrowmarker", 1),
        ("oversizedmarker", 1),
    ] {
        assert_eq!(index_postings(&db, marker), postings, "{marker}");
    }
    db.execute(
        "INSERT INTO search_chunks_fts(search_chunks_fts) VALUES ('integrity-check')",
        [],
    )
    .unwrap();
    let restore = |chat: &str, ordinal: i64, body: &str| {
        db.execute(
            "UPDATE search_chunks SET body_zstd = ? WHERE chat_id = ? AND ordinal = ?",
            params![
                zstd::bulk::compress(body.as_bytes(), 3).unwrap(),
                chat,
                ordinal
            ],
        )
        .unwrap();
    };
    restore("corrupt", 2, corrupt_bodies[1]);
    restore("oversized", 1, "oversizedmarker #731");
    assert_postings_match_rows(&db);
    while !delete_chat_batch(&db, "corrupt", None).unwrap().done {}
    assert_eq!(index_postings(&db, "corruptmarker"), 0);
    assert_postings_match_rows(&db);
}

#[test]
fn matching_and_hydration_share_a_snapshot_when_a_deleted_id_is_reused() {
    use rusqlite::hooks::{AuthAction, AuthContext, Authorization};

    let directory = directory();
    let path = directory.path().join("index.sqlite");
    let writer = open_search_database(&path).unwrap().db;
    let clock = ManualClock::new(CLOCK_MS);
    index_chat(
        &writer,
        &clock,
        "original",
        "view",
        &["shared originalbody"],
    );
    let id = count(&writer, "SELECT id FROM search_chunks");
    let mut reader = open_search_read_database(&path).unwrap();
    let mut replaced = false;
    reader
        .authorizer(Some(move |context: AuthContext<'_>| {
            if !replaced
                && matches!(
                    context.action,
                    AuthAction::Read {
                        table_name: "search_chunks",
                        column_name: "body_zstd"
                    }
                )
            {
                replaced = true;
                while !delete_chat_batch(&writer, "original", None).unwrap().done {}
                index_chat(&writer, &clock, "other", "view", &["shared privatebody"]);
            }
            Authorization::Allow
        }))
        .unwrap();
    let only_original = [allowed("original", "view", 1)];
    let result = search(&mut reader, "shared", &only_original).unwrap();
    assert_eq!(snippets(&result), [(1, "shared originalbody")]);
    assert_eq!(
        count(
            &reader,
            "SELECT id FROM search_chunks WHERE chat_id = 'other'"
        ),
        id
    );
    assert!(
        search(&mut reader, "shared", &only_original)
            .unwrap()
            .results
            .is_empty()
    );
}

#[test]
fn reusing_the_highest_chunk_id_after_its_delete_indexes_only_the_new_row() {
    let directory = directory();
    let mut db = open_search_database(&directory.path().join("index.sqlite"))
        .unwrap()
        .db;
    let clock = ManualClock::new(CLOCK_MS);
    index_chat(
        &db,
        &clock,
        "kept",
        "view",
        &["keptrowmarker one", "keptrowmarker two"],
    );
    index_chat(&db, &clock, "highest", "view", &["highestidmarker"]);
    let highest = count(&db, "SELECT MAX(id) FROM search_chunks");
    assert_eq!(
        count(
            &db,
            "SELECT id FROM search_chunks WHERE chat_id = 'highest'"
        ),
        highest
    );
    while !delete_chat_batch(&db, "highest", None).unwrap().done {}
    index_chat(&db, &clock, "reused", "view", &["reusedidmarker"]);
    assert_eq!(
        count(&db, "SELECT id FROM search_chunks WHERE chat_id = 'reused'"),
        highest
    );
    assert_eq!(index_postings(&db, "highestidmarker"), 0);
    assert_eq!(
        matching_rowids(&db, "search_chunks_fts", "reusedidmarker"),
        [highest]
    );
    assert_eq!(index_postings(&db, "keptrowmarker"), 2);
    assert_postings_match_rows(&db);
    let allowed = [allowed("reused", "view", 1)];
    assert!(
        search(&mut db, "highestidmarker", &allowed)
            .unwrap()
            .results
            .is_empty()
    );
    assert_eq!(
        snippets(&search(&mut db, "reusedidmarker", &allowed).unwrap()),
        [(1, "reusedidmarker")]
    );
}

fn synthetic_tool_output(index: usize) -> String {
    (0..40)
        .map(|line| {
            format!(
                "{index:04}:{line:03} synthetic/module_{}.rs built in {} ms\n",
                line % 7,
                line * 13 % 97
            )
        })
        .collect()
}

#[test]
fn compressed_bodies_shrink_search_chunks_against_plaintext_rows() {
    let directory = directory();
    let db = open_search_database(&directory.path().join("index.sqlite"))
        .unwrap()
        .db;
    let clock = ManualClock::new(CLOCK_MS);
    let bodies: Vec<String> = (0..512).map(synthetic_tool_output).collect();
    let borrowed: Vec<&str> = bodies.iter().map(String::as_str).collect();
    index_chat(&db, &clock, "corpus", "view", &borrowed);
    db.execute_batch(
        "CREATE TABLE plaintext_chunks (
           id                 INTEGER PRIMARY KEY,
           chat_id            TEXT NOT NULL,
           transcript_view_id TEXT NOT NULL,
           ordinal            INTEGER NOT NULL,
           role               INTEGER NOT NULL,
           timestamp          TEXT,
           body               TEXT NOT NULL
         ) STRICT",
    )
    .unwrap();
    let stored: Vec<(i64, i64, Vec<u8>)> = db
        .prepare("SELECT id, ordinal, body_zstd FROM search_chunks ORDER BY id")
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    assert_eq!(stored.len(), bodies.len());
    for (id, ordinal, blob) in &stored {
        let body = chunk_body(blob);
        assert_eq!(body, bodies[*ordinal as usize - 1]);
        db.execute(
            "INSERT INTO plaintext_chunks VALUES (?, 'corpus', 'view', ?, 1, NULL, ?)",
            params![id, ordinal, body],
        )
        .unwrap();
    }
    let pages = |table: &str| -> i64 {
        db.query_row(
            "SELECT SUM(pgsize) FROM dbstat WHERE name = ?",
            [table],
            |row| row.get(0),
        )
        .unwrap()
    };
    let compressed = pages("search_chunks");
    let plaintext = pages("plaintext_chunks");
    assert!(
        compressed * 2 < plaintext,
        "search_chunks {compressed} bytes against {plaintext} plaintext bytes"
    );
}
