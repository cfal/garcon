use std::os::unix::fs::PermissionsExt;

use super::*;

fn mode(path: &Path) -> u32 {
    fs::metadata(path).unwrap().permissions().mode() & 0o777
}

fn widen(path: &Path, mode: u32) {
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
}

#[tokio::test]
async fn permits_a_missing_file_or_a_file_with_only_owner_permissions() {
    let root = tempfile::tempdir().unwrap();
    let file = root.path().join("credential");
    assert_private_file(&file).await.unwrap();
    tokio::fs::write(&file, "synthetic").await.unwrap();
    tokio::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600))
        .await
        .unwrap();
    assert_private_file(&file).await.unwrap();
}

#[tokio::test]
async fn rejects_permissions_for_other_accounts_and_follows_symlinks() {
    let root = tempfile::tempdir().unwrap();
    let file = root.path().join("credential");
    tokio::fs::write(&file, "synthetic").await.unwrap();
    tokio::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o640))
        .await
        .unwrap();
    let link = root.path().join("link");
    std::os::unix::fs::symlink(file, &link).unwrap();
    assert_eq!(
        assert_private_file(link).await.unwrap_err().to_string(),
        "Credential file must be accessible only to its OS account"
    );
}

#[tokio::test]
async fn builders_and_options_create_owner_only_entries() {
    let root = tempfile::tempdir().unwrap();
    let (directory, async_directory) = (root.path().join("sync"), root.path().join("async"));
    directory_builder().create(&directory).unwrap();
    async_directory_builder()
        .create(&async_directory)
        .await
        .unwrap();
    let (file, async_file) = (root.path().join("sync.db"), root.path().join("async.db"));
    file_options()
        .write(true)
        .create_new(true)
        .open(&file)
        .unwrap();
    async_file_options()
        .write(true)
        .create_new(true)
        .open(&async_file)
        .await
        .unwrap();

    assert_eq!(mode(&directory), 0o700);
    assert_eq!(mode(&async_directory), 0o700);
    assert_eq!(mode(&file), 0o600);
    assert_eq!(mode(&async_file), 0o600);
}

#[tokio::test]
async fn restricting_removes_group_and_other_access() {
    let root = tempfile::tempdir().unwrap();
    let [file, async_file, open_file] = ["file", "async-file", "open-file"].map(|name| {
        let path = root.path().join(name);
        fs::write(&path, "synthetic").unwrap();
        widen(&path, 0o666);
        path
    });
    let [directory, async_directory] = ["directory", "async-directory"].map(|name| {
        let path = root.path().join(name);
        fs::create_dir(&path).unwrap();
        widen(&path, 0o777);
        path
    });

    OwnerOnly::File.restrict(&file).unwrap();
    OwnerOnly::File.restrict_async(&async_file).await.unwrap();
    restrict_open_file(&fs::File::open(&open_file).unwrap()).unwrap();
    OwnerOnly::Directory.restrict(&directory).unwrap();
    OwnerOnly::Directory
        .restrict_async(&async_directory)
        .await
        .unwrap();

    assert_eq!(
        [&file, &async_file, &open_file].map(|path| mode(path)),
        [0o600; 3]
    );
    assert_eq!(
        [&directory, &async_directory].map(|path| mode(path)),
        [0o700; 2]
    );
}

#[tokio::test]
async fn restricting_a_missing_path_reports_not_found() {
    let root = tempfile::tempdir().unwrap();
    let missing = root.path().join("missing");
    assert_eq!(
        OwnerOnly::File.restrict(&missing).unwrap_err().kind(),
        io::ErrorKind::NotFound
    );
    assert_eq!(
        OwnerOnly::Directory
            .restrict_async(&missing)
            .await
            .unwrap_err()
            .kind(),
        io::ErrorKind::NotFound
    );
}
