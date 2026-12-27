use std::os::unix::fs::PermissionsExt;

use super::*;
use crate::path_boundary::{SecretFileScan, SecretFileSearch};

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

#[tokio::test]
async fn host_paths_protect_every_role_secret_candidate_and_quarantine_through_aliases() {
    let temp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(temp.path()).unwrap();
    let config = base.join("config");
    let workspace = base.join("explicit-workspace");
    fs::create_dir_all(&config).unwrap();
    fs::create_dir_all(&workspace).unwrap();
    std::os::unix::fs::symlink(&config, base.join("config-alias")).unwrap();
    let alias = base.join("config-alias");
    let policy = host_protected_paths(alias.to_str().unwrap(), Some(workspace.to_str().unwrap()))
        .canonical()
        .await
        .unwrap();
    let config = config.to_str().unwrap();
    let workspace = workspace.to_str().unwrap();
    for protected in [
        format!("{config}/credentials"),
        format!("{config}/credentials/v1/telegram/{}.json", "ab".repeat(32)),
        format!("{config}/executor/executor-secret.json"),
        format!("{config}/executor/.executor-secret.json.41.0f3d.tmp"),
        format!("{config}/executor/executor-secret.json.corrupt-2026-01-01-0f3d"),
        format!("{config}/workspace-default/executors.json"),
        format!("{config}/workspace-other/executors.json"),
        format!("{config}/workspace-other/.executors.json.41.0f3d.tmp"),
        format!("{config}/workspace-other/executors.json.corrupt-2026-01-01-0f3d"),
        format!("{workspace}/executors.json"),
        format!("{workspace}/.executors.json.41.0f3d.tmp"),
        format!("{config}/api-providers.json"),
        format!("{config}/api-providers.json.corrupt-2026-01-01-0f3d"),
        format!("{config}/.api-providers.json.41.0f3d.tmp"),
        format!("{config}/notifications.json"),
        format!("{config}/notifications.json.corrupt-2026-01-01-0f3d"),
        format!("{config}/.notifications.json.41.0f3d.tmp"),
        format!("{workspace}/api-providers.json"),
        format!("{workspace}/notifications.json"),
    ] {
        assert!(policy.contains(&protected), "{protected}");
        assert!(policy.admit(protected.clone()).is_err(), "{protected}");
    }
    for ordinary in [
        format!("{config}/api-providers.json.bak"),
        format!("{config}/notifications.json5"),
        format!("{}/project/api-providers.json", base.to_str().unwrap()),
        format!("{config}/settings.json"),
        format!("{config}/credentials-notes.txt"),
        format!("{config}/executors.json.bak"),
        format!("{config}/.executors.json.tmp.txt"),
        format!("{}/executors.json", base.to_str().unwrap()),
        format!("{}/project/executors.json", base.to_str().unwrap()),
    ] {
        assert!(!policy.contains(&ordinary), "{ordinary}");
    }
    let ordinary = format!("{config}/workspace-default");
    let outside = format!("{}/project", base.to_str().unwrap());
    assert!(policy.holds_protected_subtree(base.to_str().unwrap()));
    assert!(policy.may_hold_secret_files(base.to_str().unwrap()));
    assert!(!policy.holds_protected_subtree(&ordinary));
    assert!(policy.may_hold_secret_files(&ordinary));
    assert!(!policy.holds_protected_subtree(&outside));
    assert!(!policy.may_hold_secret_files(&outside));
}

#[tokio::test]
async fn a_secret_file_search_advances_in_bounded_steps_and_finds_only_protected_files() {
    let temp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(temp.path()).unwrap();
    let project = base.join("workspace-default/project");
    fs::create_dir_all(project.join("nested")).unwrap();
    for index in 0..10 {
        fs::write(project.join(format!("nested/{index}.txt")), "synthetic").unwrap();
    }
    fs::write(project.join("nested/executors.json.bak"), "synthetic").unwrap();
    let policy = host_protected_paths(base.to_str().unwrap(), None)
        .canonical()
        .await
        .unwrap();
    let search = |directory: &Path| {
        let mut scan = SecretFileScan::new(policy.clone(), directory.to_str().unwrap());
        let mut steps = 1;
        loop {
            match scan.advance(4).unwrap() {
                SecretFileSearch::Found => return (true, steps),
                SecretFileSearch::Absent => return (false, steps),
                SecretFileSearch::Pending => steps += 1,
            }
        }
    };
    let (found, steps) = search(&project);
    assert!(!found);
    assert!(steps > 2, "{steps}");
    assert!(!search(&project.join("missing")).0);

    let workspace = base.join("workspace-default");
    assert!(!search(&workspace).0);
    fs::write(workspace.join("executors.json"), "synthetic").unwrap();
    assert!(search(&workspace).0);
    assert!(!search(&project).0);
}

fn make_fifo(path: &Path) {
    let status = std::process::Command::new("mkfifo")
        .arg(path)
        .status()
        .unwrap();
    assert!(status.success());
}

#[tokio::test]
async fn regular_file_reads_refuse_fifos_and_links_without_waiting_for_a_writer() {
    let root = tempfile::tempdir().unwrap();
    let regular = root.path().join("settings.json");
    fs::write(&regular, "{\"synthetic\":true}").unwrap();
    assert_eq!(
        read_regular_file(&regular).await.unwrap(),
        b"{\"synthetic\":true}"
    );
    let fifo = root.path().join("fifo.json");
    make_fifo(&fifo);
    let link = root.path().join("link.json");
    std::os::unix::fs::symlink(&regular, &link).unwrap();
    for (path, expected) in [(&fifo, "is not a regular file"), (&link, "is a link")] {
        let error =
            tokio::time::timeout(std::time::Duration::from_secs(10), read_regular_file(path))
                .await
                .expect("the read waited for a writer")
                .unwrap_err();
        assert!(error.to_string().contains(expected), "{error}");
        let state = tokio::time::timeout(
            std::time::Duration::from_secs(10),
            crate::json_file_store::JsonFileStore::default().read_regular_json_state_file(
                path,
                || None,
                |value, _| Ok(Some(value)),
            ),
        )
        .await
        .expect("the state read waited for a writer");
        assert!(state.is_err());
    }
    assert!(std::os::unix::fs::FileTypeExt::is_fifo(
        &fs::symlink_metadata(&fifo).unwrap().file_type()
    ));
}
