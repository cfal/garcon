use std::path::PathBuf;

use super::*;

fn set_read_only(path: &Path) {
    let mut permissions = std::fs::metadata(path).unwrap().permissions();
    permissions.set_readonly(true);
    std::fs::set_permissions(path, permissions).unwrap();
}

#[test]
fn a_read_only_private_database_and_sidecar_reopen_writable() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("private.sqlite");
    let db = open_private_sqlite_database(&path, || Ok(())).unwrap();
    db.execute_batch("CREATE TABLE probe (n INTEGER); INSERT INTO probe VALUES (1)")
        .unwrap();
    drop(db);
    let mut wal = path.as_os_str().to_owned();
    wal.push("-wal");
    let wal = PathBuf::from(wal);
    std::fs::write(&wal, b"").unwrap();
    set_read_only(&path);
    set_read_only(&wal);

    let db = open_private_sqlite_database(&path, || Ok(())).unwrap();
    db.execute("INSERT INTO probe VALUES (2)", []).unwrap();
    let count: i64 = db
        .query_row("SELECT count(*) FROM probe", [], |row| row.get(0))
        .unwrap();
    assert_eq!(count, 2);
    assert!(!std::fs::metadata(&path).unwrap().permissions().readonly());
    assert!(!std::fs::metadata(&wal).unwrap().permissions().readonly());
}
