use std::os::unix::fs::{MetadataExt, symlink};

use crate::Endpoint;

use super::*;

#[cfg(any(target_os = "linux", target_os = "macos"))]
mod accounts;

#[tokio::test]
async fn socket_addresses_canonicalize_config_roots_and_separate_roles() {
    let parent = tempfile::tempdir().unwrap();
    let root = parent.path().join("config");
    let alias = parent.path().join("alias");
    let other = parent.path().join("other");
    fs::create_dir_all(root.join("executor")).unwrap();
    fs::create_dir(&other).unwrap();
    symlink(&root, &alias).unwrap();

    for (role, relative) in [
        (RuntimeKind::Controller, ".ipc/cli.sock"),
        (RuntimeKind::Executor, "executor/.ipc/cli.sock"),
    ] {
        let expected = fs::canonicalize(&root).unwrap().join(relative);
        let endpoint = Endpoint::resolve(&root, role).await.unwrap();
        assert_eq!(endpoint.address.path, expected);
        let through_alias = Endpoint::resolve(&alias, role).await.unwrap();
        assert_eq!(through_alias.address.path, expected);
        let unrelated = Endpoint::resolve(&other, role).await.unwrap();
        assert_ne!(unrelated.address.path, expected);
        let listener = endpoint.listen().await.unwrap();
        assert!(through_alias.is_present().await.unwrap());
        assert!(!unrelated.is_present().await.unwrap());
        listener.close().await.unwrap();
    }
}

#[tokio::test]
async fn both_roles_count_encoded_bytes_including_the_leaf() {
    let base = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(base.path()).unwrap();
    for (role, suffix) in [
        (RuntimeKind::Controller, "/.ipc/cli.sock"),
        (RuntimeKind::Executor, "/executor/.ipc/cli.sock"),
    ] {
        let occupied = base.as_os_str().as_bytes().len() + 1 + suffix.len();
        let root = base.join(format!("{}\u{e9}", "x".repeat(PATH_LIMIT - occupied - 2)));
        fs::create_dir_all(root.join("executor")).unwrap();
        let endpoint = Endpoint::resolve(&root, role).await.unwrap();
        assert_eq!(
            endpoint.address.path.as_os_str().as_bytes().len(),
            PATH_LIMIT
        );
        endpoint.listen().await.unwrap().close().await.unwrap();
        assert!(matches!(
            Endpoint::resolve(
                &root.with_file_name(format!("{}x", root.file_name().unwrap().to_str().unwrap())),
                role
            )
            .await,
            Err(Error::PathTooLong {
                actual: 104,
                limit: 103
            })
        ));
    }
}

#[tokio::test]
async fn refused_owned_stale_socket_is_present_until_reclaimed() {
    let root = tempfile::tempdir().unwrap();
    let endpoint = Endpoint::resolve(root.path(), RuntimeKind::Controller)
        .await
        .unwrap();
    let address = &endpoint.address;
    DirBuilder::new()
        .mode(0o700)
        .create(&address.directory)
        .unwrap();
    drop(UnixListener::bind(&address.path).unwrap());
    fs::set_permissions(&address.path, Permissions::from_mode(0o600)).unwrap();
    assert!(endpoint.is_present().await.unwrap());
    assert!(matches!(endpoint.connect(None).await, Err(Error::Stale(_))));
    assert!(address.path.exists());
    let listener = endpoint.listen().await.unwrap();
    assert_eq!(
        fs::symlink_metadata(&address.path).unwrap().mode() & 0o777,
        0o600
    );
    listener.close().await.unwrap();
    assert!(!address.path.exists());
}

#[tokio::test]
async fn a_live_unlocked_socket_and_an_unrelated_leaf_are_not_removed() {
    let root = tempfile::tempdir().unwrap();
    let endpoint = Endpoint::resolve(root.path(), RuntimeKind::Controller)
        .await
        .unwrap();
    let address = &endpoint.address;
    DirBuilder::new()
        .mode(0o700)
        .create(&address.directory)
        .unwrap();
    let raw = UnixListener::bind(&address.path).unwrap();
    let inode = fs::symlink_metadata(&address.path).unwrap().ino();
    assert!(matches!(endpoint.listen().await, Err(Error::Busy(_))));
    assert_eq!(fs::symlink_metadata(&address.path).unwrap().ino(), inode);
    drop(timeout(OPEN_LIMIT, raw.accept()).await.unwrap().unwrap());
    drop(raw);
    fs::remove_file(&address.path).unwrap();
    let target = root.path().join("target");
    fs::write(&target, "unrelated").unwrap();
    symlink(&target, &address.path).unwrap();
    assert!(matches!(endpoint.listen().await, Err(Error::Invalid(_))));
    assert!(matches!(
        endpoint.is_present().await,
        Err(Error::Invalid(_))
    ));
    assert_eq!(fs::read_link(&address.path).unwrap(), target);
    assert_eq!(fs::read_to_string(target).unwrap(), "unrelated");
}

#[tokio::test]
async fn a_redirected_or_unsafe_directory_is_not_repaired_or_counted_absent() {
    let root = tempfile::tempdir().unwrap();
    let endpoint = Endpoint::resolve(root.path(), RuntimeKind::Controller)
        .await
        .unwrap();
    let target = root.path().join("target");
    DirBuilder::new().mode(0o700).create(&target).unwrap();
    symlink(&target, &endpoint.address.directory).unwrap();
    assert!(matches!(
        endpoint.is_present().await,
        Err(Error::Invalid(_))
    ));
    assert!(matches!(endpoint.listen().await, Err(Error::Invalid(_))));
    assert!(fs::read_dir(&target).unwrap().next().is_none());
    fs::remove_file(&endpoint.address.directory).unwrap();
    fs::create_dir(&endpoint.address.directory).unwrap();
    fs::set_permissions(&endpoint.address.directory, Permissions::from_mode(0o770)).unwrap();
    assert!(matches!(
        endpoint.connect(None).await,
        Err(Error::PermissionDenied(_))
    ));
    assert!(matches!(
        endpoint.is_present().await,
        Err(Error::PermissionDenied(_))
    ));
    assert!(matches!(
        endpoint.listen().await,
        Err(Error::PermissionDenied(_))
    ));
    assert_eq!(
        fs::symlink_metadata(&endpoint.address.directory)
            .unwrap()
            .mode()
            & 0o777,
        0o770
    );
}

#[tokio::test]
async fn cleanup_checks_the_owned_inode_and_uses_a_stable_lock() {
    let root = tempfile::tempdir().unwrap();
    let endpoint = Endpoint::resolve(root.path(), RuntimeKind::Controller)
        .await
        .unwrap();
    let listener = endpoint.listen().await.unwrap();
    let address = &endpoint.address;
    let directory_inode = fs::symlink_metadata(&address.directory).unwrap().ino();
    fs::rename(&address.path, address.directory.join("displaced")).unwrap();
    let raw = UnixListener::bind(&address.path).unwrap();
    assert!(matches!(listener.close().await, Err(Error::Busy(_))));
    assert!(address.path.exists());
    assert_eq!(
        fs::symlink_metadata(&address.directory).unwrap().ino(),
        directory_inode
    );
    drop(raw);
}

#[tokio::test]
async fn account_mismatch_is_distinct_from_filesystem_denial() {
    let (a, b) = ClientStream::pair().unwrap();
    let owner = geteuid().as_raw();
    verify_peer(&a, owner).unwrap();
    assert!(matches!(
        verify_peer(&b, owner ^ 1),
        Err(Error::PeerMismatch)
    ));
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[tokio::test]
async fn peer_close_before_credential_check() {
    use tokio::io::AsyncReadExt;

    let root = tempfile::tempdir().unwrap();
    let path = root.path().join(SOCKET);
    let listener = UnixListener::bind(&path).unwrap();
    for retain_server in [true, false] {
        let client = ClientStream::connect(&path).await.unwrap();
        let (server, _) = listener.accept().await.unwrap();
        let mut connected = if retain_server {
            drop(client);
            server
        } else {
            drop(server);
            client
        };
        // EOF puts the opposite close before the credential check on both stream directions.
        assert_eq!(connected.read(&mut [0]).await.unwrap(), 0);
        let result = verify_peer(&connected, geteuid().as_raw());
        #[cfg(target_os = "linux")]
        result.unwrap();
        #[cfg(target_os = "macos")]
        {
            let Err(Error::PermissionDenied(error)) = result else {
                panic!("a disconnected peer credential lookup must be denied: {result:?}");
            };
            assert_eq!(error.raw_os_error(), Some(Errno::NOTCONN.raw_os_error()));
        }
    }
}
