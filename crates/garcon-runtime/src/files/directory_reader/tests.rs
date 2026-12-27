use std::{cell::Cell, io, time::Duration};

use tokio::{sync::Notify, time::timeout};

use super::*;

async fn fixture() -> (tempfile::TempDir, String) {
    let root = tempfile::tempdir().unwrap();
    fs::create_dir(root.path().join("folder")).await.unwrap();
    let directory = fs::canonicalize(root.path())
        .await
        .unwrap()
        .to_str()
        .unwrap()
        .to_owned();
    (root, directory)
}

#[tokio::test]
async fn skips_unreadable_descendants_without_concealing_root_failures_or_cancellation() {
    let (root, directory) = fixture().await;
    let folder = std::path::Path::new(&directory).join("folder");
    fs::write(root.path().join("visible.txt"), "synthetic")
        .await
        .unwrap();
    let denied = async |path: &str| {
        if std::path::Path::new(path) == folder.as_path() {
            Err(io::Error::from(io::ErrorKind::PermissionDenied))
        } else {
            fs::read_dir(path).await
        }
    };
    let list = list_project_files_with(&directory, &Default::default(), None, denied)
        .await
        .unwrap();
    assert_eq!(
        list.files
            .iter()
            .map(|entry| entry.name.as_str())
            .collect::<Vec<_>>(),
        ["visible.txt"]
    );
    let error =
        list_project_files_with(folder.to_str().unwrap(), &Default::default(), None, denied)
            .await
            .unwrap_err();
    let error = super::super::errors::file_operation_error(error);
    assert_eq!(
        garcon_interface::domain_error::as_domain_error(error.as_ref())
            .unwrap()
            .code,
        ErrorCode::FILE_PERMISSION_DENIED
    );

    let signal = CancellationToken::new();
    let cancelled = async |path: &str| {
        if std::path::Path::new(path) == folder.as_path() {
            signal.cancel();
            Err(io::Error::from(io::ErrorKind::PermissionDenied))
        } else {
            fs::read_dir(path).await
        }
    };
    let error = list_project_files_with(&directory, &Default::default(), Some(&signal), cancelled)
        .await
        .unwrap_err();
    assert_eq!(
        error
            .downcast_ref::<garcon_base::errors::NamedError>()
            .unwrap()
            .name,
        "AbortError"
    );
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn skips_expected_per_entry_failures() {
    let (_root, directory) = fixture().await;
    for selection in [Selection::All, Selection::Directories] {
        for errno in [
            libc::ENOENT,
            libc::ENOTDIR,
            libc::ELOOP,
            libc::EACCES,
            libc::EPERM,
            libc::ENOTCONN,
            libc::ESTALE,
            libc::EBUSY,
        ] {
            let entries = read_directory(&directory, &directory, selection, None, async |_, _| {
                Err(io::Error::from_raw_os_error(errno).into())
            })
            .await
            .unwrap();
            assert!(entries.is_empty(), "errno {errno}");
        }
    }
}

#[cfg(unix)]
#[tokio::test]
async fn propagates_unexpected_per_entry_failures() {
    let (root, directory) = fixture().await;
    fs::write(root.path().join("healthy.txt"), "synthetic")
        .await
        .unwrap();
    for selection in [Selection::All, Selection::Directories] {
        for errno in [libc::EIO, libc::EMFILE] {
            let error = read_directory(
                &directory,
                &directory,
                selection,
                None,
                async |root, candidate| {
                    if std::path::Path::new(candidate).ends_with("folder") {
                        Err(io::Error::from_raw_os_error(errno).into())
                    } else {
                        stat_entry(root, candidate, &Default::default()).await
                    }
                },
            )
            .await
            .unwrap_err();
            assert_eq!(
                error.downcast_ref::<io::Error>().unwrap().raw_os_error(),
                Some(errno)
            );
        }
    }
}

#[tokio::test]
async fn preserves_cancellation_even_when_the_entry_becomes_inaccessible() {
    let (_root, directory) = fixture().await;
    for selection in [Selection::All, Selection::Directories] {
        let signal = CancellationToken::new();
        let error = read_directory(
            &directory,
            &directory,
            selection,
            Some(&signal),
            async |_, _| {
                signal.cancel();
                Err(io::Error::from(io::ErrorKind::NotFound).into())
            },
        )
        .await
        .unwrap_err();
        assert_eq!(
            error
                .downcast_ref::<garcon_base::errors::NamedError>()
                .unwrap()
                .name,
            "AbortError"
        );
    }
}

#[tokio::test]
async fn tree_metadata_uses_at_most_sixteen_concurrent_reads_and_retains_every_ordered_result() {
    let (root, directory) = fixture().await;
    for number in (0..31).rev() {
        fs::write(
            root.path().join(format!("file-{number:02}.txt")),
            "synthetic",
        )
        .await
        .unwrap();
    }
    let (calls, active, peak) = (Cell::new(0), Cell::new(0), Cell::new(0));
    let entered = Notify::new();
    let release = CancellationToken::new();
    let read = read_directory(
        &directory,
        &directory,
        Selection::All,
        None,
        async |root, candidate| {
            calls.set(calls.get() + 1);
            active.set(active.get() + 1);
            peak.set(peak.get().max(active.get()));
            if active.get() == 16 {
                entered.notify_one();
            }
            release.cancelled().await;
            let result = stat_entry(root, candidate, &Default::default()).await;
            active.set(active.get() - 1);
            result
        },
    );
    let (entries, ()) = timeout(Duration::from_secs(5), async {
        tokio::join!(read, async {
            entered.notified().await;
            assert_eq!(calls.get(), 16);
            release.cancel();
        })
    })
    .await
    .unwrap();
    let names: Vec<_> = entries
        .unwrap()
        .into_iter()
        .map(|entry| entry.name)
        .collect();
    let expected: Vec<_> = std::iter::once("folder".into())
        .chain((0..31).map(|number| format!("file-{number:02}.txt")))
        .collect();
    assert_eq!(names, expected);
    assert_eq!(calls.get(), 32);
    assert_eq!(peak.get(), 16);
    assert_eq!(active.get(), 0);
}
