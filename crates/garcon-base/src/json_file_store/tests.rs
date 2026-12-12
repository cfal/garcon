const SOURCE: &str = include_str!("../json_file_store.rs");

fn candidate_writer() -> &'static str {
    SOURCE
        .split_once("async fn write_candidate(")
        .unwrap()
        .1
        .split_once("pub async fn sync_directory(")
        .unwrap()
        .0
}

#[test]
fn syncs_the_temp_file_before_the_atomic_rename() {
    let writer = candidate_writer();
    assert!(writer.find("file.sync_all().await").unwrap() < writer.find("fs::rename(").unwrap());
}

#[test]
fn syncs_the_parent_directory_after_the_atomic_rename() {
    let writer = candidate_writer();
    assert!(
        writer.find("fs::rename(").unwrap() < writer.find("sync_directory(dir).await").unwrap()
    );
    let sync = SOURCE.split_once("pub async fn sync_directory(").unwrap().1;
    let sync = sync.split_once("#[cfg(test)]").unwrap().0;
    assert!(sync.contains("directory.sync_all().await"));
}

#[tokio::test]
async fn atomic_write_to_existing_directory_does_not_recreate_a_retired_parent() {
    use super::*;

    let root = tempfile::tempdir().unwrap();
    let directory = root.path().join("chat");
    fs::create_dir(&directory).await.unwrap();
    let path = directory.join("state.json");
    let store = JsonFileStore::default();
    store
        .write_file_atomic_in_existing_directory(
            path.to_str().unwrap(),
            b"old",
            FileAccess::OwnerOnly,
        )
        .await
        .unwrap();
    let retired = root.path().join("retired");
    fs::rename(&directory, &retired).await.unwrap();

    assert!(matches!(
        store.write_file_atomic_in_existing_directory(path.to_str().unwrap(), b"new", FileAccess::OwnerOnly).await,
        Err(WriteFileError::Io(error)) if error.kind() == io::ErrorKind::NotFound
    ));
    assert!(!fs::try_exists(&directory).await.unwrap());
    assert_eq!(fs::read(retired.join("state.json")).await.unwrap(), b"old");
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn failed_candidate_write_preserves_the_target_and_discards_the_candidate() {
    use super::*;
    use garcon_cases::child_test::{file_size_limited_test_dir, run_file_size_limited_test};

    const TARGET: &str = "state.json";
    const PREVIOUS: &[u8] = b"{\"value\":1}\n";
    if let Some(dir) = file_size_limited_test_dir() {
        let path = dir.join(TARGET);
        let result = JsonFileStore::default()
            .write_file_atomic(
                path.to_str().unwrap(),
                b"{\"value\":2}\n",
                FileAccess::ProcessDefault,
            )
            .await;
        let bytes = fs::read(path).await.unwrap();
        assert!(
            matches!(&result, Err(WriteFileError::Io(error)) if error.kind() == io::ErrorKind::FileTooLarge),
            "expected the candidate write error, got {result:?}; installed bytes: {bytes:?}"
        );
        assert_eq!(bytes, PREVIOUS);
        assert_eq!(std::fs::read_dir(dir).unwrap().count(), 1);
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join(TARGET), PREVIOUS).await.unwrap();
    run_file_size_limited_test(
        "json_file_store::tests::failed_candidate_write_preserves_the_target_and_discards_the_candidate",
        dir.path(),
    )
    .await;
}

#[tokio::test]
async fn atomic_writer_traits_persist_private_files_and_report_rename_phase() {
    use super::*;

    let dir = tempfile::tempdir().unwrap();
    let json_path = dir.path().join("state.json");
    let store = JsonFileStore::default();
    store
        .write_json(
            json_path.to_str().unwrap(),
            &serde_json::json!({"ok": true}),
        )
        .await
        .unwrap();
    assert_eq!(
        fs::read_to_string(&json_path).await.unwrap(),
        "{\n  \"ok\": true\n}\n"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(&json_path).await.unwrap().permissions().mode() & 0o777,
            0o600
        );
        fs::set_permissions(&json_path, std::fs::Permissions::from_mode(0o644))
            .await
            .unwrap();
        repair_private_permissions(
            &json_path,
            &crate::log::create_logger("test"),
            "test",
            "state.json",
        )
        .await;
        assert_eq!(
            fs::metadata(&json_path).await.unwrap().permissions().mode() & 0o777,
            0o600
        );
    }

    let blocked = dir.path().join("blocked");
    fs::create_dir(&blocked).await.unwrap();
    let pre_rename = store
        .write_bytes(blocked.to_str().unwrap(), b"{}\n")
        .await
        .unwrap_err();
    assert!(!pre_rename.renamed);
    assert!(matches!(
        pre_rename.cause.downcast_ref::<WriteFileError>(),
        Some(WriteFileError::Atomic(error)) if !error.renamed
    ));
}
