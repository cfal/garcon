use super::*;
use crate::path_boundary::windows_tests::junction;

fn read_only_file(path: &Path) {
    fs::write(path, "synthetic").unwrap();
    let mut permissions = fs::metadata(path).unwrap().permissions();
    permissions.set_readonly(true);
    fs::set_permissions(path, permissions).unwrap();
    assert!(fs::metadata(path).unwrap().permissions().readonly());
}

#[tokio::test]
async fn restricting_a_file_clears_its_read_only_attribute() {
    let root = tempfile::tempdir().unwrap();
    let (file, async_file) = (
        root.path().join("ledger.sqlite"),
        root.path().join("chats.json"),
    );
    read_only_file(&file);
    read_only_file(&async_file);

    OwnerOnly::File.restrict(&file).unwrap();
    OwnerOnly::File.restrict_async(&async_file).await.unwrap();

    assert!(!fs::metadata(&file).unwrap().permissions().readonly());
    assert!(!fs::metadata(&async_file).unwrap().permissions().readonly());
    fs::write(&file, "rewritten").unwrap();
}

#[tokio::test]
async fn restricting_a_missing_file_reports_not_found() {
    let root = tempfile::tempdir().unwrap();
    let missing = root.path().join("missing");
    assert_eq!(
        OwnerOnly::File.restrict(&missing).unwrap_err().kind(),
        io::ErrorKind::NotFound
    );
    assert_eq!(
        OwnerOnly::File
            .restrict_async(&missing)
            .await
            .unwrap_err()
            .kind(),
        io::ErrorKind::NotFound
    );
}

fn set_read_only(path: &Path, read_only: bool) {
    let mut permissions = fs::metadata(path).unwrap().permissions();
    permissions.set_readonly(read_only);
    fs::set_permissions(path, permissions).unwrap();
}

#[tokio::test]
async fn restricting_a_junction_refuses_it_and_leaves_its_target_read_only() {
    let root = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let target = outside.path().join("external");
    fs::create_dir(&target).unwrap();
    set_read_only(&target, true);
    let link = root.path().join("chats.json");
    junction(&link, &target);

    assert!(OwnerOnly::File.restrict(&link).is_err());
    assert!(OwnerOnly::File.restrict_async(&link).await.is_err());
    assert!(fs::metadata(&target).unwrap().permissions().readonly());
    set_read_only(&target, false);
}

#[tokio::test]
async fn repairing_before_open_clears_a_read_only_file_and_ignores_a_missing_one() {
    let root = tempfile::tempdir().unwrap();
    let file = root.path().join("ledger.sqlite");
    read_only_file(&file);

    repair_read_only(&file).unwrap();
    repair_read_only(root.path().join("ledger.sqlite-wal")).unwrap();

    assert!(!fs::metadata(&file).unwrap().permissions().readonly());
    fs::write(&file, "rewritten").unwrap();
}

#[tokio::test]
async fn repairing_before_open_leaves_a_junction_and_its_target_untouched() {
    let root = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let target = outside.path().join("external");
    fs::create_dir(&target).unwrap();
    set_read_only(&target, true);
    let link = root.path().join("ledger.sqlite");
    junction(&link, &target);

    repair_read_only(&link).unwrap();

    assert!(fs::metadata(&target).unwrap().permissions().readonly());
    set_read_only(&target, false);
}
