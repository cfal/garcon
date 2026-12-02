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
