use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use garcon_base::errors::ErrorInput;
use garcon_contract::error_codes::ErrorCode;
use garcon_contract::file_contracts::{
    FileSaveConflictResolution, FileTreeEntryType, MAX_FILE_REVISION_LENGTH, MAX_FILE_SAVE_BYTES,
    SaveTextRequest,
};
use garcon_interface::{diagnostics::diagnostic_error_code, resources::ExecutorCallOptions};
use garcon_interface::{
    domain_error::as_domain_error,
    files::{
        ExecutionDirectoryCreation, ExecutionDirectoryRequest, ExecutionFileSave,
        ExecutionFileTarget, ExecutionFilesService,
    },
};
use tempfile::TempDir;
use tokio::sync::{Notify, Semaphore};
use tokio::task::LocalSet;
use tokio::time::timeout;
use tokio_util::sync::CancellationToken;

use super::super::directory_creation::descriptor_paths_directory;
use super::super::service::{FilesService, FilesServiceOptions};
use crate::git::operation_context::is_git_cancellation;

struct Fixture {
    coordination: Rc<super::super::service::FileCoordination>,
    _temp: TempDir,
    target: ExecutionFileTarget,
}

#[cfg(target_os = "linux")]
#[test]
fn detects_descriptor_paths_on_linux_with_procfs() {
    let procfs = "/proc/self/fd";
    let expected = std::path::Path::new(procfs).exists().then_some(procfs);
    assert_eq!(descriptor_paths_directory(), expected);
}

#[test]
fn files_service_capability_respects_each_descriptor_path_option() {
    for (descriptor_paths, expected) in [
        (None, descriptor_paths_directory().is_some()),
        (Some(None), false),
        (Some(Some("/garcon-injected-descriptor-paths".into())), true),
    ] {
        let service = FilesService::new(FilesServiceOptions {
            descriptor_paths,
            ..Default::default()
        });
        assert_eq!(service.can_create_directories(), expected);
    }
}

#[tokio::test]
async fn identity_classifies_the_canonical_target_including_the_root() {
    let fixture = Fixture::new().await;
    let service = fixture.service(FilesServiceOptions::default());
    let file = service
        .identity(fixture.target.clone(), None)
        .await
        .unwrap();
    assert_eq!(file.r#type, FileTreeEntryType::File);
    let root = service
        .identity(
            ExecutionFileTarget {
                file_path: ".".to_owned(),
                ..fixture.target
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(root.r#type, FileTreeEntryType::Directory);
    assert_eq!(root.canonical_file_root_path, file.canonical_file_root_path);
    assert!(root.normalized_relative_path.is_empty());
}

#[tokio::test]
async fn identity_rejects_a_regular_file_as_the_project_root() {
    let fixture = Fixture::new().await;
    let service = fixture.service(FilesServiceOptions::default());
    let result = service
        .identity(
            ExecutionFileTarget {
                project_path: format!("{}/file.txt", fixture.target.project_path),
                file_path: ".".to_owned(),
            },
            None,
        )
        .await
        .unwrap_err();
    let error = as_domain_error(result.as_ref()).unwrap();
    assert_eq!(error.status, 400);
    assert_eq!(error.code, ErrorCode::FILE_PATH_MUST_IDENTIFY_FILE);
}

#[tokio::test]
async fn unsupported_directory_creation_wins_before_validating_the_request() {
    let fixture = Fixture::new().await;
    let service = fixture.service(FilesServiceOptions {
        descriptor_paths: Some(None),
        ..Default::default()
    });
    assert!(!service.can_create_directories());
    let result = service
        .create_directory(
            ExecutionDirectoryCreation {
                parent_path: "missing".to_owned(),
                name: "..".to_owned(),
            },
            None,
        )
        .await
        .unwrap_err();
    let error = as_domain_error(result.as_ref()).unwrap();
    assert_eq!(error.code, ErrorCode::OPERATION_UNSUPPORTED);
    assert_eq!(error.status, 501);
}

#[tokio::test]
async fn reports_creation_as_unsupported_where_it_cannot_be_made_safe_without_touching_the_filesystem()
 {
    let fixture = Fixture::new().await;
    let root = &fixture.target.project_path;
    let unusable = format!("{root}/nonexistent-descriptor-paths");
    for descriptor_paths in [None, Some(unusable)] {
        let service = fixture.service(FilesServiceOptions {
            descriptor_paths: Some(descriptor_paths),
            ..Default::default()
        });
        let result = service
            .create_directory(
                ExecutionDirectoryCreation {
                    parent_path: root.clone(),
                    name: "child".into(),
                },
                None,
            )
            .await
            .unwrap_err();
        let error = as_domain_error(result.as_ref()).unwrap();
        assert_eq!(error.status, 501);
        assert_eq!(error.code, ErrorCode::OPERATION_UNSUPPORTED);
        let mut entries = tokio::fs::read_dir(root).await.unwrap();
        assert_eq!(
            entries.next_entry().await.unwrap().unwrap().file_name(),
            "file.txt"
        );
        assert!(entries.next_entry().await.unwrap().is_none());
    }
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn accepts_the_longest_directory_name() {
    let fixture = Fixture::new().await;
    let service = fixture.service(FilesServiceOptions::default());
    let name = "\u{00e9}".repeat(127) + "x";
    let created = service
        .create_directory(
            ExecutionDirectoryCreation {
                parent_path: fixture.target.project_path.clone(),
                name: name.clone(),
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(created.name, name);
    assert!(std::path::Path::new(&created.path).is_dir());
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn directory_creation_never_replaces_escapes_or_nests() {
    let fixture = Fixture::new().await;
    let root = &fixture.target.project_path;
    let service = fixture.service(FilesServiceOptions::default());
    let call = |name: &str| {
        service.create_directory(
            ExecutionDirectoryCreation {
                parent_path: root.clone(),
                name: name.to_owned(),
            },
            None,
        )
    };
    for name in [
        "",
        "..",
        "../escape",
        "nested/child",
        "nested\\child",
        "a\0b",
    ] {
        let failure = call(name).await.unwrap_err();
        assert_eq!(
            as_domain_error(failure.as_ref()).unwrap().code,
            ErrorCode::VALIDATION_FAILED
        );
    }
    assert_eq!(
        tokio::fs::read(format!("{root}/file.txt")).await.unwrap(),
        b"initial"
    );
    assert!(!std::path::Path::new(&format!("{root}/nested")).exists());
    let longest = "x".repeat(255);
    let child = call(&longest).await.unwrap();
    assert_eq!(child.name, longest);
    assert!(std::path::Path::new(&child.path).is_dir());
}

impl Fixture {
    async fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = garcon_base::path_boundary::realpath(temp.path())
            .await
            .unwrap();
        tokio::fs::write(root.join("file.txt"), "initial")
            .await
            .unwrap();
        Self {
            _temp: temp,
            coordination: Rc::default(),
            target: ExecutionFileTarget {
                project_path: root.to_str().unwrap().to_owned(),
                file_path: "file.txt".to_owned(),
            },
        }
    }

    fn service(&self, options: FilesServiceOptions) -> FilesService {
        FilesService::new(FilesServiceOptions {
            executor_id: "synthetic".to_owned(),
            project_base_path: self.target.project_path.clone(),
            coordination: self.coordination.clone(),
            ..options
        })
    }

    fn independent_service(&self) -> FilesService {
        FilesService::new(FilesServiceOptions {
            executor_id: "independent".into(),
            project_base_path: self.target.project_path.clone(),
            ..Default::default()
        })
    }

    fn save(&self, name: &str, content: &str, revision: &str) -> ExecutionFileSave {
        ExecutionFileSave {
            target: ExecutionFileTarget {
                file_path: name.to_owned(),
                ..self.target.clone()
            },
            request: SaveTextRequest {
                content: content.to_owned(),
                expected_revision: revision.to_owned(),
                conflict_resolution: FileSaveConflictResolution::Reject,
            },
        }
    }
}

#[tokio::test]
async fn file_reads_respect_smaller_caller_limits_before_returning_content() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new().await;
            let files = fixture.service(Default::default());
            let read = |limit| {
                files.read_bounded(
                    garcon_interface::files::ExecutionFileReadRequest {
                        target: fixture.target.clone(),
                        max_bytes: Some(limit),
                    },
                    None,
                )
            };
            assert_eq!(
                as_domain_error(read(6).await.unwrap_err().as_ref())
                    .unwrap()
                    .code,
                ErrorCode::FILE_TOO_LARGE
            );
            assert_eq!(read(7).await.unwrap().bytes, b"initial");
        })
        .await;
}

#[tokio::test]
async fn serializes_checked_saves_through_hard_link_aliases() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new().await;
            let root = std::path::Path::new(&fixture.target.project_path);
            tokio::fs::hard_link(root.join("file.txt"), root.join("alias.txt"))
                .await
                .unwrap();
            let service = fixture.service(FilesServiceOptions::default());
            let first = service.read(fixture.target.clone(), None).await.unwrap();
            let (file, alias) = tokio::join!(
                service.save(fixture.save("file.txt", "file", &first.revision), None),
                service.save(fixture.save("alias.txt", "alias", &first.revision), None),
            );
            let error = match (file, alias) {
                (Ok(_), Err(error)) | (Err(error), Ok(_)) => error,
                result => panic!("expected exactly one write: {result:?}"),
            };
            assert_eq!(
                as_domain_error(error.as_ref()).unwrap().code,
                ErrorCode::FILE_REVISION_CONFLICT
            );
        })
        .await;
}

#[tokio::test]
async fn content_admission_survives_lost_replies_and_does_not_gate_metadata() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new().await;
            let ordinary = fixture.service(FilesServiceOptions::default());
            let revision = ordinary
                .read(fixture.target.clone(), None)
                .await
                .unwrap()
                .revision;
            let entered = Rc::new(Semaphore::new(0));
            let release = Rc::new(Notify::new());
            let first = fixture.service(FilesServiceOptions {
                resolve_save_target: Some(Rc::new({
                    let entered = entered.clone();
                    let release = release.clone();
                    let resolves = Cell::new(0);
                    move |root, input| {
                        resolves.set(resolves.get() + 1);
                        let hold = resolves.get() <= 8;
                        let entered = entered.clone();
                        let release = release.clone();
                        Box::pin(async move {
                            if hold {
                                let released = release.notified();
                                entered.add_permits(1);
                                released.await;
                            }
                            garcon_base::path_boundary::resolve_real_within_base(root, input).await
                        })
                    }
                })),
                ..FilesServiceOptions::default()
            });
            let mut replies = (0..8)
                .map(|_| {
                    let service = first.clone();
                    let request = fixture.save("file.txt", "first", &revision);
                    tokio::task::spawn_local(async move { service.save(request, None).await })
                })
                .collect::<Vec<_>>();
            timeout(Duration::from_secs(3), entered.acquire_many(8))
                .await
                .unwrap()
                .unwrap()
                .forget();
            let lost = replies.pop().unwrap();
            lost.abort();
            assert!(lost.await.unwrap_err().is_cancelled());
            let isolated = fixture
                .independent_service()
                .read(fixture.target.clone(), None)
                .await
                .unwrap();
            assert_eq!(isolated.revision, revision);
            let busy = ordinary
                .read(fixture.target.clone(), None)
                .await
                .unwrap_err();
            assert_eq!(
                as_domain_error(busy.as_ref()).unwrap().code,
                ErrorCode::FILE_SERVICE_BUSY
            );
            let busy = ordinary
                .save_raw(
                    fixture.target.clone(),
                    serde_json::json!({"content":"extra"}),
                    None,
                )
                .await
                .unwrap_err();
            assert_eq!(
                as_domain_error(busy.as_ref()).unwrap().code,
                ErrorCode::FILE_SERVICE_BUSY
            );
            let unavailable = fixture.service(FilesServiceOptions {
                assert_available: Some(Rc::new(|_| Err(std::io::Error::other("Disposed").into()))),
                ..Default::default()
            });
            let error = unavailable
                .save_raw(
                    fixture.target.clone(),
                    serde_json::json!({"content":"extra"}),
                    None,
                )
                .await
                .unwrap_err();
            assert_eq!(error.to_string(), "Disposed");
            let identity = ordinary
                .identity(fixture.target.clone(), None)
                .await
                .unwrap();
            assert_eq!(identity.normalized_relative_path, "file.txt");
            let tree = ordinary
                .tree(
                    ExecutionDirectoryRequest {
                        directory_path: None,
                    },
                    None,
                )
                .await
                .unwrap();
            assert_eq!(tree.entries.len(), 1);
            release.notify_waiters();
            let mut failures = 0;
            for reply in replies {
                if let Err(error) = reply.await.unwrap() {
                    assert_eq!(
                        as_domain_error(error.as_ref()).unwrap().code,
                        ErrorCode::FILE_REVISION_CONFLICT
                    );
                    failures += 1;
                }
            }
            assert!(failures >= 6);
            assert_eq!(
                ordinary
                    .read(fixture.target.clone(), None)
                    .await
                    .unwrap()
                    .bytes,
                b"first"
            );
        })
        .await;
}

#[tokio::test]
async fn replacement_service_cannot_pass_a_cancelled_dispatched_save() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new().await;
            let replacement = fixture.service(FilesServiceOptions::default());
            let revision = replacement
                .read(fixture.target.clone(), None)
                .await
                .unwrap()
                .revision;
            let first_request = fixture.save("file.txt", "retired", &revision);
            let second_request = fixture.save("file.txt", "replacement", &revision);
            let entered = Rc::new(Notify::new());
            let release = Rc::new(Notify::new());
            let first = fixture.service(FilesServiceOptions {
                before_write: Some(Rc::new({
                    let entered = entered.clone();
                    let release = release.clone();
                    move || {
                        let entered = entered.clone();
                        let release = release.clone();
                        Box::pin(async move {
                            entered.notify_one();
                            release.notified().await;
                        })
                    }
                })),
                ..FilesServiceOptions::default()
            });
            let cancel = CancellationToken::new();
            let options = ExecutorCallOptions {
                signal: Some(cancel.clone()),
                ..Default::default()
            };
            let first =
                tokio::task::spawn_local(
                    async move { first.save(first_request, Some(options)).await },
                );
            timeout(Duration::from_secs(3), entered.notified())
                .await
                .unwrap();
            cancel.cancel();
            first.abort();
            assert!(first.await.unwrap_err().is_cancelled());

            let independent = fixture.independent_service();
            let stale = fixture.save("file.txt", "independent", &format!("{revision}0"));
            let conflict = timeout(Duration::from_secs(3), independent.save(stale, None))
                .await
                .unwrap()
                .unwrap_err();
            assert_eq!(
                as_domain_error(conflict.as_ref()).unwrap().code,
                ErrorCode::FILE_REVISION_CONFLICT
            );
            let second = tokio::task::spawn_local({
                let replacement = replacement.clone();
                async move { replacement.save(second_request, None).await }
            });
            assert!(
                timeout(Duration::from_millis(40), async {
                    while !second.is_finished() {
                        tokio::task::yield_now().await;
                    }
                })
                .await
                .is_err()
            );
            release.notify_one();
            let error = second.await.unwrap().unwrap_err();
            assert_eq!(
                as_domain_error(error.as_ref()).unwrap().code,
                ErrorCode::FILE_REVISION_CONFLICT
            );
            assert_eq!(
                replacement
                    .read(fixture.target.clone(), None)
                    .await
                    .unwrap()
                    .bytes,
                b"retired"
            );
        })
        .await;
}

#[tokio::test]
async fn invalid_revision_oversized_content_and_preabort_leave_file_unchanged() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new().await;
            let service = fixture.service(FilesServiceOptions::default());
            let snapshot = service.read(fixture.target.clone(), None).await.unwrap();
            let invalid = format!("v1:{}", "a".repeat(MAX_FILE_REVISION_LENGTH));
            let mut request = fixture.save("file.txt", "updated", &invalid);
            request.request.conflict_resolution = FileSaveConflictResolution::Overwrite;
            let error = service.save(request, None).await.unwrap_err();
            assert_eq!(
                as_domain_error(error.as_ref()).unwrap().code,
                ErrorCode::VALIDATION_FAILED
            );

            let mut request = fixture.save("file.txt", "", &snapshot.revision);
            request.request.content = "x".repeat(MAX_FILE_SAVE_BYTES + 1);
            request.request.conflict_resolution = FileSaveConflictResolution::Overwrite;
            let error = service.save(request, None).await.unwrap_err();
            assert_eq!(
                as_domain_error(error.as_ref()).unwrap().code,
                ErrorCode::FILE_TOO_LARGE
            );

            let cancel = CancellationToken::new();
            cancel.cancel();
            let options = ExecutorCallOptions {
                signal: Some(cancel),
                ..Default::default()
            };
            let error = service
                .read(fixture.target.clone(), Some(options))
                .await
                .unwrap_err();
            assert_eq!(
                diagnostic_error_code(ErrorInput::Error(error.as_ref())),
                "AbortError"
            );
            assert!(is_git_cancellation(error.as_ref()));
            assert_eq!(error.to_string(), "The operation was aborted.");
            let actual = service.read(fixture.target, None).await.unwrap();
            assert_eq!(actual.bytes, snapshot.bytes);
            assert_eq!(actual.revision, snapshot.revision);
        })
        .await;
}
