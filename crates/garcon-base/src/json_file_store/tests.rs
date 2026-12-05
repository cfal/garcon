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
            .write_file_atomic(path.to_str().unwrap(), b"{\"value\":2}\n", None)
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
