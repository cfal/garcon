use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

use garcon_js::json::from_str;
use garcon_ledger::{
    connection_entry::ConnectionEntry,
    connection_setup::{
        LedgerSynchronous, close_connection, create_legacy_schema, open_connection,
    },
    directories::{
        LEGACY_LEDGER_FILENAME, LedgerFormat, V4_LEDGER_FILENAME, ensure_ledger_root_directory,
    },
};
use rusqlite::Connection;
use serde_json::{Value, json};

fn snapshot(entry: &ConnectionEntry) -> Value {
    let db = &entry.db;
    let schema = db
        .prepare("SELECT name, sql FROM sqlite_master WHERE name NOT LIKE 'sqlite_%' ORDER BY name")
        .unwrap()
        .query_map([], |row| {
            Ok(json!({"name": row.get::<_, String>(0)?, "sql": row.get::<_, String>(1)?}))
        })
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap();
    let number = |sql| db.query_row(sql, [], |row| row.get::<_, i64>(0)).unwrap();
    let journal: String = db
        .query_row("PRAGMA journal_mode", [], |row| row.get(0))
        .unwrap();
    json!({
        "schema": schema,
        "version": number("PRAGMA user_version"),
        "journal": journal,
        "synchronous": number("PRAGMA synchronous"),
        "foreignKeys": number("PRAGMA foreign_keys"),
        "busyTimeout": number("PRAGMA busy_timeout"),
        "current": entry.current,
        "nextOrdinal": entry.next_ordinal,
    })
}

fn native(root: &str, chat: &str) -> ConnectionEntry {
    open_connection(root, chat, LedgerSynchronous::Full, &HashSet::new()).unwrap()
}

fn fixture_directory(root: &str, chat: &str) -> PathBuf {
    let path = Path::new(root).join(chat);
    garcon_base::private_file::directory_builder()
        .create(&path)
        .unwrap();
    path
}

#[cfg(unix)]
#[test]
fn a_ledger_root_name_may_contain_a_backslash() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().canonicalize().unwrap().join(r"with\backslash");
    let path = path.to_str().unwrap();
    assert_eq!(ensure_ledger_root_directory(path).unwrap(), path);
    assert!(Path::new(path).is_dir());
}

#[cfg(unix)]
#[test]
fn a_directory_at_the_v4_path_is_rejected_without_changing_its_mode() {
    use std::{fs, os::unix::fs::PermissionsExt};

    let root = tempfile::tempdir().unwrap();
    let root_path = ensure_ledger_root_directory(root.path().to_str().unwrap()).unwrap();
    let chat = fixture_directory(&root_path, "directory");
    let path = chat.join(V4_LEDGER_FILENAME);
    fs::create_dir(&path).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();

    assert!(
        open_connection(
            &root_path,
            "directory",
            LedgerSynchronous::Full,
            &HashSet::new()
        )
        .is_err()
    );
    assert!(path.is_dir());
    assert_eq!(modes(&chat, V4_LEDGER_FILENAME), (0o700, 0o700));
}

#[cfg(unix)]
#[test]
fn a_symlink_at_the_v4_path_is_rejected_without_changing_its_target() {
    use std::{
        fs,
        os::unix::fs::{PermissionsExt, symlink},
    };

    let root = tempfile::tempdir().unwrap();
    let root_path = ensure_ledger_root_directory(root.path().to_str().unwrap()).unwrap();
    let chat = fixture_directory(&root_path, "symlink");
    let path = chat.join(V4_LEDGER_FILENAME);
    let target = root.path().join("outside-chat");
    fs::write(&target, b"synthetic outside file").unwrap();
    fs::set_permissions(&target, fs::Permissions::from_mode(0o640)).unwrap();
    symlink(&target, &path).unwrap();
    let link_mode = |path| fs::symlink_metadata(path).unwrap().permissions().mode();
    let before = link_mode(&path);

    assert!(
        open_connection(
            &root_path,
            "symlink",
            LedgerSynchronous::Full,
            &HashSet::new()
        )
        .is_err()
    );
    assert_eq!(fs::read_link(&path).unwrap(), target);
    assert_eq!(link_mode(&path), before);
    assert_eq!(modes(&chat, V4_LEDGER_FILENAME), (0o700, 0o640));
    assert_eq!(fs::read(target).unwrap(), b"synthetic outside file");
}

#[cfg(unix)]
#[test]
fn reopening_a_regular_v4_file_restores_owner_only_permissions() {
    use std::{fs, os::unix::fs::PermissionsExt};

    let root = tempfile::tempdir().unwrap();
    let root_path = ensure_ledger_root_directory(root.path().to_str().unwrap()).unwrap();
    native(&root_path, "restored").db.close().unwrap();
    let chat = Path::new(&root_path).join("restored");
    fs::set_permissions(
        chat.join(V4_LEDGER_FILENAME),
        fs::Permissions::from_mode(0o644),
    )
    .unwrap();

    native(&root_path, "restored").db.close().unwrap();
    assert_eq!(modes(&chat, V4_LEDGER_FILENAME), (0o700, 0o600));
}

#[cfg(unix)]
#[test]
fn a_write_only_v4_file_is_restricted_without_truncating_it() {
    use std::{fs, os::unix::fs::PermissionsExt};

    let root = tempfile::tempdir().unwrap();
    let root_path = ensure_ledger_root_directory(root.path().to_str().unwrap()).unwrap();
    native(&root_path, "restored").db.close().unwrap();
    let chat = Path::new(&root_path).join("restored");
    let path = chat.join(V4_LEDGER_FILENAME);
    let bytes = fs::read(&path).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o200)).unwrap();

    native(&root_path, "restored").db.close().unwrap();
    assert_eq!(modes(&chat, V4_LEDGER_FILENAME), (0o700, 0o600));
    assert_eq!(fs::read(path).unwrap(), bytes);
}

#[cfg(windows)]
#[test]
fn a_readonly_v4_file_is_restricted_before_opening_a_writer() {
    let root = tempfile::tempdir().unwrap();
    let root_path = ensure_ledger_root_directory(root.path().to_str().unwrap()).unwrap();
    native(&root_path, "restored").db.close().unwrap();
    let path = Path::new(&root_path)
        .join("restored")
        .join(V4_LEDGER_FILENAME);
    let mut permissions = std::fs::metadata(&path).unwrap().permissions();
    permissions.set_readonly(true);
    std::fs::set_permissions(&path, permissions).unwrap();

    let entry = native(&root_path, "restored");
    assert!(!std::fs::metadata(path).unwrap().permissions().readonly());
    entry
        .db
        .execute(
            "INSERT INTO transcript_views(view_id, status, created_at, content_start_ordinal)
             VALUES ('restored', 'current', 'synthetic-ts', 1)",
            [],
        )
        .unwrap();
    entry.db.close().unwrap();
}

#[test]
fn schemas_pragmas_and_lazy_migrations_match_bun_in_both_directions() {
    let root = tempfile::tempdir().unwrap();
    let root_path = ensure_ledger_root_directory(root.path().to_str().unwrap()).unwrap();
    let ts: Value = from_str(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/storage_connection_oracle-bun-created.json"
    )))
    .unwrap();
    let fixture_dir = Path::new(&root_path).join("bun-created");
    std::fs::create_dir(&fixture_dir).unwrap();
    let fixture = Connection::open(fixture_dir.join(LEGACY_LEDGER_FILENAME)).unwrap();
    fixture
        .execute_batch(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/ledger-schema-v3.sql"
        )))
        .unwrap();
    fixture.close().unwrap();
    let untouched = std::fs::read(fixture_dir.join(LEGACY_LEDGER_FILENAME)).unwrap();
    let mut legacy_modes = vec![("bun-created", modes(&fixture_dir, LEGACY_LEDGER_FILENAME))];
    let from_bun = native(&root_path, "bun-created");
    assert_eq!(from_bun.format, LedgerFormat::Legacy);
    let mut read_in_place = ts.clone();
    read_in_place["journal"] = json!("delete");
    assert_eq!(snapshot(&from_bun), read_in_place);
    assert!(matches!(
        close_connection(from_bun),
        garcon_ledger::connection_entry::ConnectionCloseAttempt::Closed { .. }
    ));
    assert_eq!(
        std::fs::read(fixture_dir.join(LEGACY_LEDGER_FILENAME)).unwrap(),
        untouched
    );

    let legacy_dir = fixture_directory(&root_path, "legacy-created");
    let legacy = Connection::open(legacy_dir.join(LEGACY_LEDGER_FILENAME)).unwrap();
    legacy.execute_batch("PRAGMA journal_mode = WAL").unwrap();
    create_legacy_schema(&legacy).unwrap();
    legacy
        .execute_batch(
            "
        DROP INDEX transcript_ticket_outcome_correlation;
        DROP INDEX transcript_session_rows;
        PRAGMA user_version = 1;
    ",
        )
        .unwrap();
    legacy.close().unwrap();
    let original_modes = modes(&legacy_dir, LEGACY_LEDGER_FILENAME);
    legacy_modes.push(("legacy-created", original_modes));
    assert_eq!(snapshot(&native(&root_path, "legacy-created")), ts);

    let downgrade = Connection::open(legacy_dir.join(LEGACY_LEDGER_FILENAME)).unwrap();
    downgrade
        .execute_batch(
            "
        DROP INDEX transcript_session_rows;
        PRAGMA user_version = 2;
    ",
        )
        .unwrap();
    downgrade.close().unwrap();
    assert_eq!(snapshot(&native(&root_path, "legacy-created")), ts);

    let from_rust = native(&root_path, "rust-created");
    assert_eq!(from_rust.format, LedgerFormat::V4);
    let rs = snapshot(&from_rust);
    assert_eq!(rs["version"], 4);
    assert_eq!(rs["journal"], "wal");
    assert_eq!(rs["synchronous"], 2);
    assert_eq!(rs["foreignKeys"], 1);
    assert_eq!(rs["busyTimeout"], 5000);
    assert_eq!(rs["current"], Value::Null);
    assert_eq!(rs["nextOrdinal"], 1);
    let names: Vec<&str> = rs["schema"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        [
            "ledger_migration_receipt",
            "transcript_activity_markers",
            "transcript_blocks",
            "transcript_one_current",
            "transcript_preamble_boundaries",
            "transcript_rows",
            "transcript_sessions",
            "transcript_submission",
            "transcript_submissions",
            "transcript_ticket_outcomes",
            "transcript_view_storage_cleanup",
            "transcript_views",
        ]
    );
    let auto_vacuum: i64 = from_rust
        .db
        .query_row("PRAGMA auto_vacuum", [], |row| row.get(0))
        .unwrap();
    assert_eq!(auto_vacuum, 2);
    let page_size: i64 = from_rust
        .db
        .query_row("PRAGMA page_size", [], |row| row.get(0))
        .unwrap();
    assert_eq!(page_size, 4096);
    from_rust.db.close().unwrap();
    assert_eq!(snapshot(&native(&root_path, "rust-created")), rs);

    #[cfg(unix)]
    {
        use std::{fs, os::unix::fs::PermissionsExt};

        let directory = root.path().join("rust-created");
        assert_eq!(
            fs::metadata(&directory).unwrap().permissions().mode() & 0o777,
            0o700
        );
        assert_eq!(
            fs::metadata(directory.join(V4_LEDGER_FILENAME))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
    }
    for (chat, before) in legacy_modes {
        assert_eq!(
            modes(&root.path().join(chat), LEGACY_LEDGER_FILENAME),
            before,
            "{chat}"
        );
    }
}

fn modes(directory: &Path, file: &str) -> (u32, u32) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        (mode(directory), mode(&directory.join(file)))
    }
    #[cfg(not(unix))]
    {
        let _ = (directory, file);
        (0, 0)
    }
}

fn abandoned_stage(entry: &ConnectionEntry) {
    entry.db.execute_batch(r#"
      BEGIN IMMEDIATE;
      INSERT INTO transcript_views(view_seq, view_id, status, created_at, content_start_ordinal)
        VALUES (1, 'current', 'current', 'synthetic-ts', 1);
      INSERT INTO transcript_views(view_seq, view_id, status, created_at, content_start_ordinal)
        VALUES (2, 'abandoned', 'staging', 'synthetic-ts', 1);
      INSERT INTO transcript_views(view_seq, view_id, status, created_at, content_start_ordinal)
        VALUES (3, 'retained', 'staging', 'synthetic-ts', 1);
      INSERT INTO transcript_rows VALUES ((1 << 32) | 1, 'notice', 'synthetic-ts', NULL, 2, '{}');
      INSERT INTO transcript_rows VALUES ((3 << 32) | 1, 'notice', 'synthetic-ts', NULL, 2, '{}');
      WITH RECURSIVE n(i) AS (
        VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i < 60000
      )
      INSERT INTO transcript_rows
      SELECT (2 << 32) | i, 'provider-row', 'synthetic-ts', NULL, 0,
        '{"providerMeta":null,"value":{"type":"assistant-message","content":"' || printf('%0200d', i) || '"}}'
      FROM n;
      INSERT INTO transcript_blocks VALUES ((2 << 32) | 60001, 60064, 1, 1, x'00');
      COMMIT;
    "#).unwrap();
}

#[test]
fn reopen_cascades_abandoned_staging_and_keeps_owned_staging() {
    let root = tempfile::tempdir().unwrap();
    let root_path = ensure_ledger_root_directory(root.path().to_str().unwrap()).unwrap();
    let entry = native(&root_path, "rust-reopen");
    abandoned_stage(&entry);
    entry.db.close().unwrap();

    let started = Instant::now();
    let opened = open_connection(
        &root_path,
        "rust-reopen",
        LedgerSynchronous::Full,
        &HashSet::from(["retained".into()]),
    )
    .unwrap();
    eprintln!(
        "Rust open with abandoned staging: {:.2} ms",
        started.elapsed().as_secs_f64() * 1000.0
    );
    let remaining = opened
        .db
        .prepare(
            "SELECT views.view_id, count(*) FROM transcript_rows
             JOIN transcript_views AS views ON views.view_seq = (transcript_rows.id >> 32)
             GROUP BY views.view_id ORDER BY views.view_id",
        )
        .unwrap()
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
        })
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap();
    assert_eq!(remaining, [("current".into(), 1), ("retained".into(), 1)]);
    let orphaned: i64 = opened
        .db
        .query_row(
            "SELECT (SELECT count(*) FROM transcript_rows WHERE (id >> 32) = 2)
               + (SELECT count(*) FROM transcript_blocks)",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(orphaned, 0);
    let current = snapshot(&opened);
    assert_eq!(current["current"]["viewId"], "current");
    assert_eq!(current["nextOrdinal"], 2);
}

#[test]
fn an_open_waits_for_a_connection_that_holds_the_database_exclusively() {
    const HELD: Duration = Duration::from_millis(500);
    let root = tempfile::tempdir().unwrap();
    let root_path = ensure_ledger_root_directory(root.path().to_str().unwrap()).unwrap();
    native(&root_path, "chat").db.close().unwrap();
    let holder =
        Connection::open(Path::new(&root_path).join("chat").join(V4_LEDGER_FILENAME)).unwrap();
    holder
        .execute_batch("PRAGMA locking_mode = EXCLUSIVE")
        .unwrap();
    holder
        .query_row("SELECT count(*) FROM transcript_views", [], |row| {
            row.get::<_, i64>(0)
        })
        .unwrap();

    let (started, starting) = mpsc::channel();
    let (opened, opening) = mpsc::channel();
    let opener = thread::spawn(move || {
        started.send(()).unwrap();
        let result = open_connection(&root_path, "chat", LedgerSynchronous::Full, &HashSet::new());
        opened
            .send(result.map_err(|error| error.to_string()))
            .unwrap();
    });
    starting.recv().unwrap();
    if let Ok(early) = opening.recv_timeout(HELD) {
        panic!(
            "the open settled while the database was held: {:?}",
            early.err()
        );
    }
    holder.close().unwrap();
    opening.recv().unwrap().unwrap();
    opener.join().unwrap();
}
