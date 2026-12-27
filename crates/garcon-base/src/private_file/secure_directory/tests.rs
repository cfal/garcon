use std::os::unix::fs::{MetadataExt, PermissionsExt};

use super::*;

fn names(segments: &[&str]) -> Vec<PrivateFileName> {
    segments
        .iter()
        .map(|segment| PrivateFileName::new(segment).unwrap())
        .collect()
}

fn mode(path: &Path) -> u32 {
    std::fs::symlink_metadata(path)
        .unwrap()
        .permissions()
        .mode()
        & 0o777
}

fn file(name: &str) -> PrivateFileName {
    PrivateFileName::new(name).unwrap()
}

#[test]
fn names_are_restricted_to_a_single_generated_component() {
    for invalid in ["", ".", "..", ".hidden", "a/b", "A", "a b", "a\\b", "ü"] {
        assert!(PrivateFileName::new(invalid).is_none(), "{invalid}");
    }
    assert!(PrivateFileName::new(&"a".repeat(MAX_PRIVATE_NAME_LENGTH + 1)).is_none());
    assert_eq!(file("v1.json").as_str(), "v1.json");
}

#[tokio::test]
async fn creates_owner_only_directories_and_files_exclusively() {
    let root = tempfile::tempdir().unwrap();
    let directory = SecureDirectory::open(root.path(), &names(&["credentials", "v1"]))
        .await
        .unwrap();
    assert_eq!(directory.path(), root.path().join("credentials/v1"));
    assert_eq!(mode(&root.path().join("credentials")), 0o700);
    assert_eq!(mode(directory.path()), 0o700);
    directory
        .create_new(
            &file("first.json"),
            SensitiveBytes::new(b"synthetic".to_vec()),
        )
        .await
        .unwrap();
    assert_eq!(mode(&directory.path().join("first.json")), 0o600);
    let collision = directory
        .create_new(&file("first.json"), SensitiveBytes::new(b"other".to_vec()))
        .await
        .unwrap_err();
    assert_eq!(collision.kind(), io::ErrorKind::AlreadyExists);
    let read = directory.read(&file("first.json"), 64).await.unwrap();
    assert_eq!(read.expose(), b"synthetic");
    let reopened = SecureDirectory::open(root.path(), &names(&["credentials", "v1"]))
        .await
        .unwrap();
    assert_eq!(all_names(&reopened).await, vec![file("first.json")]);
}

#[tokio::test]
async fn refuses_to_create_files_after_its_directory_was_replaced_or_removed() {
    let root = tempfile::tempdir().unwrap();
    let directory = SecureDirectory::open(root.path(), &names(&["private"]))
        .await
        .unwrap();
    directory
        .create_new(&file("first"), SensitiveBytes::new(b"synthetic".to_vec()))
        .await
        .unwrap();
    std::fs::rename(directory.path(), root.path().join("moved")).unwrap();
    for replaced in [false, true] {
        if replaced {
            std::fs::create_dir(directory.path()).unwrap();
        }
        directory
            .create_new(&file("second"), SensitiveBytes::new(b"synthetic".to_vec()))
            .await
            .unwrap_err();
        assert!(!root.path().join("moved/second").exists());
        assert!(!directory.path().join("second").exists());
    }
    std::fs::remove_dir(directory.path()).unwrap();
    std::fs::rename(root.path().join("moved"), directory.path()).unwrap();
    directory
        .create_new(&file("second"), SensitiveBytes::new(b"synthetic".to_vec()))
        .await
        .unwrap();
}

#[tokio::test]
async fn never_reads_lists_or_removes_files_of_a_displaced_directory() {
    let root = tempfile::tempdir().unwrap();
    let directory = SecureDirectory::open(root.path(), &names(&["private"]))
        .await
        .unwrap();
    directory
        .create_new(&file("first"), SensitiveBytes::new(b"synthetic".to_vec()))
        .await
        .unwrap();
    directory.assert_in_place().await.unwrap();
    let moved = root.path().join("moved");
    std::fs::rename(directory.path(), &moved).unwrap();
    for replaced in [false, true] {
        if replaced {
            std::fs::create_dir(directory.path()).unwrap();
            std::fs::copy(moved.join("first"), directory.path().join("first")).unwrap();
        }
        directory.assert_in_place().await.unwrap_err();
        directory.read(&file("first"), 64).await.err().unwrap();
        assert!(directory.scan().await.is_err());
        directory.remove(vec![file("first")]).await.unwrap_err();
        assert!(moved.join("first").exists());
        assert_eq!(directory.path().join("first").exists(), replaced);
    }
}

#[tokio::test]
async fn refuses_every_operation_once_any_private_component_is_opened_up_or_linked() {
    let root = tempfile::tempdir().unwrap();
    let directory = SecureDirectory::open(root.path(), &names(&["outer", "inner"]))
        .await
        .unwrap();
    directory
        .create_new(&file("first"), SensitiveBytes::new(b"synthetic".to_vec()))
        .await
        .unwrap();
    let refused = async || {
        directory.assert_in_place().await.unwrap_err();
        directory.read(&file("first"), 64).await.err().unwrap();
        assert!(directory.scan().await.is_err());
        directory.remove(vec![file("first")]).await.unwrap_err();
        directory
            .create_new(&file("second"), SensitiveBytes::new(b"synthetic".to_vec()))
            .await
            .unwrap_err();
        assert!(directory.path().join("first").exists());
        assert!(!directory.path().join("second").exists());
    };
    for component in ["outer", "outer/inner"] {
        let component = root.path().join(component);
        std::fs::set_permissions(&component, std::fs::Permissions::from_mode(0o755)).unwrap();
        refused().await;
        std::fs::set_permissions(&component, std::fs::Permissions::from_mode(0o700)).unwrap();
        directory.assert_in_place().await.unwrap();
    }
    std::fs::rename(root.path().join("outer"), root.path().join("moved")).unwrap();
    std::os::unix::fs::symlink(root.path().join("moved"), root.path().join("outer")).unwrap();
    refused().await;
}

#[tokio::test]
async fn refuses_symlinked_or_shared_directories() {
    let root = tempfile::tempdir().unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    std::os::unix::fs::symlink(elsewhere.path(), root.path().join("linked")).unwrap();
    let error = SecureDirectory::open(root.path(), &names(&["linked"]))
        .await
        .err()
        .unwrap();
    assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);

    std::fs::create_dir(root.path().join("shared")).unwrap();
    std::fs::set_permissions(
        root.path().join("shared"),
        std::fs::Permissions::from_mode(0o750),
    )
    .unwrap();
    let error = SecureDirectory::open(root.path(), &names(&["shared", "inner"]))
        .await
        .err()
        .unwrap();
    assert_eq!(
        error.to_string(),
        "Private directory must be accessible only to its OS account"
    );
    assert!(!root.path().join("shared/inner").exists());
}

#[tokio::test]
async fn refuses_symlinks_hard_links_wide_modes_and_oversized_files() {
    let root = tempfile::tempdir().unwrap();
    let directory = SecureDirectory::open(root.path(), &names(&["private"]))
        .await
        .unwrap();
    let outside = root.path().join("outside");
    std::fs::write(&outside, "synthetic-outside").unwrap();
    std::fs::set_permissions(&outside, std::fs::Permissions::from_mode(0o600)).unwrap();
    std::os::unix::fs::symlink(&outside, directory.path().join("symlink")).unwrap();
    assert_eq!(
        directory
            .read(&file("symlink"), 64)
            .await
            .unwrap_err()
            .kind(),
        io::ErrorKind::PermissionDenied
    );
    let create_through_link = directory
        .create_new(
            &file("symlink"),
            SensitiveBytes::new(b"replacement".to_vec()),
        )
        .await
        .unwrap_err();
    assert_eq!(create_through_link.kind(), io::ErrorKind::AlreadyExists);
    assert_eq!(
        std::fs::read_to_string(&outside).unwrap(),
        "synthetic-outside"
    );

    directory
        .create_new(&file("linked"), SensitiveBytes::new(b"synthetic".to_vec()))
        .await
        .unwrap();
    std::fs::hard_link(directory.path().join("linked"), root.path().join("alias")).unwrap();
    assert_eq!(
        directory
            .read(&file("linked"), 64)
            .await
            .unwrap_err()
            .to_string(),
        "Private file must not have additional links"
    );

    directory
        .create_new(&file("wide"), SensitiveBytes::new(b"synthetic".to_vec()))
        .await
        .unwrap();
    std::fs::set_permissions(
        directory.path().join("wide"),
        std::fs::Permissions::from_mode(0o644),
    )
    .unwrap();
    assert_eq!(
        directory
            .read(&file("wide"), 64)
            .await
            .unwrap_err()
            .to_string(),
        "Private file must be accessible only to its OS account"
    );

    directory
        .create_new(&file("large"), SensitiveBytes::new(vec![b'x'; 65]))
        .await
        .unwrap();
    assert_eq!(
        directory.read(&file("large"), 64).await.unwrap_err().kind(),
        io::ErrorKind::InvalidData
    );
    assert_eq!(
        directory
            .read(&file("missing"), 64)
            .await
            .unwrap_err()
            .kind(),
        io::ErrorKind::NotFound
    );
    std::fs::create_dir(directory.path().join("nested")).unwrap();
    assert!(directory.read(&file("nested"), 64).await.is_err());
}

#[test]
fn restricting_a_created_directory_never_changes_what_replaced_it() {
    use std::os::fd::OwnedFd;

    let root = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let parent = OwnedFd::from(std::fs::File::open(root.path()).unwrap());
    let set_mode = |path: &Path, mode| {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    };
    set_mode(outside.path(), 0o755);
    std::os::unix::fs::symlink(outside.path(), root.path().join("linked")).unwrap();
    std::fs::create_dir(root.path().join("shared")).unwrap();
    set_mode(&root.path().join("shared"), 0o755);
    std::fs::create_dir(root.path().join("unreadable")).unwrap();
    set_mode(&root.path().join("unreadable"), 0o355);
    for (name, target, unchanged) in [
        ("linked", outside.path().to_owned(), 0o755),
        ("shared", root.path().join("shared"), 0o755),
        ("unreadable", root.path().join("unreadable"), 0o355),
    ] {
        let error = platform::restrict_created(&parent, name).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied, "{name}");
        assert_eq!(mode(&target), unchanged, "{name}");
    }
    for created in [0o000, 0o300, 0o500, 0o700] {
        let name = format!("created-{created:o}");
        std::fs::create_dir(root.path().join(&name)).unwrap();
        set_mode(&root.path().join(&name), created);
        platform::restrict_created(&parent, &name).unwrap();
        assert_eq!(mode(&root.path().join(&name)), 0o700, "{name}");
    }
}

#[tokio::test]
async fn removes_only_named_entries_and_tolerates_missing_ones() {
    let root = tempfile::tempdir().unwrap();
    let directory = SecureDirectory::open(root.path(), &names(&["private"]))
        .await
        .unwrap();
    for name in ["keep", "drop"] {
        directory
            .create_new(&file(name), SensitiveBytes::new(b"synthetic".to_vec()))
            .await
            .unwrap();
    }
    assert_eq!(
        directory
            .remove(vec![file("drop"), file("missing")])
            .await
            .unwrap(),
        1
    );
    assert_eq!(all_names(&directory).await, vec![file("keep")]);
    let inode = std::fs::metadata(directory.path().join("keep"))
        .unwrap()
        .ino();
    assert_ne!(inode, 0);
}

async fn all_names(directory: &SecureDirectory) -> Vec<PrivateFileName> {
    let batch = directory
        .scan()
        .await
        .unwrap()
        .next_batch(16)
        .await
        .unwrap();
    assert!(batch.rest.is_none());
    batch.names
}

#[tokio::test]
async fn a_scan_examines_each_entry_once_in_bounded_batches_and_skips_foreign_names() {
    let root = tempfile::tempdir().unwrap();
    let directory = SecureDirectory::open(root.path(), &names(&["private"]))
        .await
        .unwrap();
    let mut expected = Vec::new();
    for index in 0..7 {
        std::fs::write(directory.path().join(format!("Foreign Name {index}")), "x").unwrap();
        expected.push(file(&format!("entry-{index}")));
        std::fs::write(directory.path().join(format!("entry-{index}")), "x").unwrap();
    }
    let entry_limit = 3;
    let mut found = Vec::new();
    let mut batches = 0;
    let mut scan = Some(directory.scan().await.unwrap());
    while let Some(entries) = scan {
        let batch = entries.next_batch(entry_limit).await.unwrap();
        assert!(batch.names.len() <= entry_limit);
        found.extend(batch.names);
        batches += 1;
        scan = batch.rest;
    }
    found.sort();
    assert_eq!(found, expected);
    let listed = std::fs::read_dir(directory.path()).unwrap().count();
    assert!(
        (listed / entry_limit..=(listed + 2) / entry_limit + 1).contains(&batches),
        "{batches}"
    );
}

#[test]
fn every_chain_component_is_made_durable_in_its_parent_before_use() {
    const SOURCE: &str = include_str!("../secure_directory.rs");
    let chain = SOURCE
        .split_once("pub(super) fn open_private_chain(")
        .unwrap()
        .1
        .split_once("fn verify_directory(")
        .unwrap()
        .0;
    let created = chain.find("rustix::fs::mkdirat(").unwrap();
    assert!(chain.find("restrict_created(").unwrap() > created);
    let opened = chain.find("open_private(&current, segment)?").unwrap();
    let synced = chain.find("sync_entries(&current)?;").unwrap();
    let advanced = chain.find("current = next;").unwrap();
    assert!(created < opened && opened < synced && synced < advanced);
    assert!(!chain.contains("if created"));
    let sync = SOURCE.split_once("fn sync_entries(").unwrap().1;
    let sync = sync.split_once("\n    }\n").unwrap().0;
    assert!(sync.contains("is_unsupported_directory_sync_error(&error)"));
    assert!(!sync.contains("Errno::INVAL"));
}

#[tokio::test]
async fn reopening_an_existing_chain_does_not_require_creating_it_again() {
    let root = tempfile::tempdir().unwrap();
    let segments = names(&["credentials", "v1", "telegram"]);
    let first = SecureDirectory::open(root.path(), &segments).await.unwrap();
    first
        .create_new(&file("a.json"), SensitiveBytes::new(b"{}".to_vec()))
        .await
        .unwrap();
    let reopened = SecureDirectory::open(root.path(), &segments).await.unwrap();
    assert_eq!(
        reopened.read(&file("a.json"), 16).await.unwrap().expose(),
        b"{}"
    );
    assert_eq!(mode(&root.path().join("credentials/v1/telegram")), 0o700);
}
