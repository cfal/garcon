use super::*;

fn names(segments: &[&str]) -> Vec<PrivateFileName> {
    segments
        .iter()
        .map(|segment| PrivateFileName::new(segment).unwrap())
        .collect()
}

#[tokio::test]
async fn an_open_directory_chain_cannot_be_replaced() {
    let root = tempfile::tempdir().unwrap();
    let segments = names(&["credentials", "v1", "telegram"]);
    let directory = SecureDirectory::open(root.path(), &segments).await.unwrap();
    let name = PrivateFileName::new("first.json").unwrap();
    for component in ["credentials", "credentials/v1", "credentials/v1/telegram"] {
        assert!(
            std::fs::rename(root.path().join(component), root.path().join("moved")).is_err(),
            "{component}"
        );
    }
    directory
        .create_new(&name, SensitiveBytes::new(b"synthetic".to_vec()))
        .await
        .unwrap();
    let second = SecureDirectory::open(root.path(), &segments).await.unwrap();
    assert_eq!(second.read(&name, 64).await.unwrap().expose(), b"synthetic");
    let batch = second.scan().await.unwrap().next_batch(8).await.unwrap();
    assert_eq!(batch.names, vec![name.clone()]);
    assert_eq!(directory.remove(vec![name]).await.unwrap(), 1);
    drop((directory, second, batch));
    std::fs::rename(root.path().join("credentials"), root.path().join("moved")).unwrap();
}
