use super::*;

#[test]
fn a_read_only_index_reopens_in_place_instead_of_being_recreated() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("search").join("index.sqlite");
    drop(open_search_database(&path).unwrap());
    let mut permissions = fs::metadata(&path).unwrap().permissions();
    permissions.set_readonly(true);
    fs::set_permissions(&path, permissions).unwrap();

    let reopened = open_search_database(&path).unwrap();
    assert!(!reopened.recreated);
    reopened
        .db
        .execute_batch(
            "CREATE TABLE windows_probe (n INTEGER); INSERT INTO windows_probe VALUES (1)",
        )
        .unwrap();
    assert!(!fs::metadata(&path).unwrap().permissions().readonly());
}
