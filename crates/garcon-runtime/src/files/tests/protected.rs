use std::os::unix::fs::symlink;

use garcon_base::path_boundary::ProtectedRoots;
use garcon_contract::error_codes::ErrorCode;
use garcon_contract::file_contracts::{FileSaveConflictResolution, SaveTextRequest};
use garcon_interface::{
    domain_error::as_domain_error,
    files::{
        ExecutionDirectoryCreation, ExecutionDirectoryRequest, ExecutionFileListRequest,
        ExecutionFileReadRequest, ExecutionFileSave, ExecutionFileTarget, ExecutionFilesService,
    },
    resources::ExecutorResult,
};
use tempfile::TempDir;

use super::super::service::{FilesService, FilesServiceOptions};
use crate::projects::file_mentions::resolve_file_mentions_in_command;

const CANARY: &str = "synthetic-protected-canary-0f3d";

struct Fixture {
    _temp: TempDir,
    root: String,
    service: FilesService,
    protected: ProtectedRoots,
}

async fn fixture() -> Fixture {
    let temp = TempDir::new().unwrap();
    let root = std::fs::canonicalize(temp.path())
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let credentials = format!("{root}/config/credentials/v1/api-providers");
    std::fs::create_dir_all(&credentials).unwrap();
    std::fs::write(format!("{credentials}/{}.json", "ab".repeat(32)), CANARY).unwrap();
    std::fs::write(format!("{root}/config/api-providers.json"), "{}").unwrap();
    std::fs::write(format!("{root}/notes.txt"), "ordinary").unwrap();
    symlink(
        format!("{root}/config/credentials"),
        format!("{root}/alias"),
    )
    .unwrap();
    symlink(
        format!("{credentials}/{}.json", "ab".repeat(32)),
        format!("{root}/file-alias.json"),
    )
    .unwrap();
    let protected = ProtectedRoots::new([format!("{root}/config/credentials")]);
    let service = FilesService::new(FilesServiceOptions {
        project_base_path: root.clone(),
        protected_roots: protected.clone(),
        descriptor_paths: Some(Some("/proc/self/fd".into())),
        ..Default::default()
    });
    Fixture {
        _temp: temp,
        root,
        service,
        protected,
    }
}

fn denied<T: std::fmt::Debug>(result: ExecutorResult<T>) {
    let error = result.unwrap_err();
    assert!(!error.to_string().contains(CANARY));
    let error = as_domain_error(error.as_ref()).unwrap_or_else(|| panic!("{error}"));
    assert_eq!(error.status, 403, "{error:?}");
    assert_eq!(error.code, ErrorCode::FILE_OUTSIDE_ROOT);
}

fn target(fixture: &Fixture, file_path: &str) -> ExecutionFileTarget {
    ExecutionFileTarget {
        project_path: fixture.root.clone(),
        file_path: file_path.to_owned(),
    }
}

#[tokio::test]
async fn protected_roots_stay_out_of_listings_reads_writes_and_identities() {
    tokio::task::LocalSet::new()
        .run_until(protected_roots_stay_out_of_every_files_operation())
        .await;
}

async fn protected_roots_stay_out_of_every_files_operation() {
    let fixture = fixture().await;
    let service = &fixture.service;
    let generation = format!(
        "config/credentials/v1/api-providers/{}.json",
        "ab".repeat(32)
    );
    for (directory, hidden) in [
        (fixture.root.clone(), "alias"),
        (format!("{}/config", fixture.root), "credentials"),
    ] {
        let tree = service
            .tree(
                ExecutionDirectoryRequest {
                    directory_path: Some(directory.clone()),
                },
                None,
            )
            .await
            .unwrap();
        let names: Vec<_> = tree
            .entries
            .iter()
            .map(|entry| entry.name.as_str())
            .collect();
        assert!(!names.contains(&hidden), "{names:?}");
        assert!(!names.contains(&"file-alias.json"), "{names:?}");
        let browsed = service
            .browse(
                ExecutionDirectoryRequest {
                    directory_path: Some(directory),
                },
                None,
            )
            .await
            .unwrap();
        assert!(browsed.iter().all(|entry| entry.name != hidden));
    }
    assert!(
        service
            .tree(
                ExecutionDirectoryRequest {
                    directory_path: None
                },
                None
            )
            .await
            .unwrap()
            .entries
            .iter()
            .any(|entry| entry.name == "notes.txt")
    );
    for directory in [
        format!("{}/config/credentials", fixture.root),
        format!("{}/config/credentials/v1", fixture.root),
        format!("{}/alias", fixture.root),
    ] {
        denied(
            service
                .tree(
                    ExecutionDirectoryRequest {
                        directory_path: Some(directory.clone()),
                    },
                    None,
                )
                .await,
        );
        denied(
            service
                .browse(
                    ExecutionDirectoryRequest {
                        directory_path: Some(directory),
                    },
                    None,
                )
                .await,
        );
    }
    let listed = service
        .list(
            ExecutionFileListRequest {
                project_path: fixture.root.clone(),
            },
            None,
        )
        .await
        .unwrap();
    assert!(listed.files.iter().any(|file| file.name == "notes.txt"));
    assert!(
        listed
            .files
            .iter()
            .all(|file| !file.path.contains("/credentials/"))
    );
    let alias = format!("alias/v1/api-providers/{}.json", "ab".repeat(32));
    for path in [generation.as_str(), alias.as_str(), "file-alias.json"] {
        denied(
            service
                .read_bounded(
                    ExecutionFileReadRequest {
                        target: target(&fixture, path),
                        max_bytes: None,
                    },
                    None,
                )
                .await,
        );
        denied(service.revision(target(&fixture, path), None).await);
        denied(service.identity(target(&fixture, path), None).await);
        denied(
            service
                .save(
                    ExecutionFileSave {
                        target: target(&fixture, path),
                        request: SaveTextRequest {
                            content: "overwritten".into(),
                            expected_revision: "v1:synthetic".into(),
                            conflict_resolution: FileSaveConflictResolution::Overwrite,
                        },
                    },
                    None,
                )
                .await,
        );
    }
    denied(
        service
            .save(
                ExecutionFileSave {
                    target: target(&fixture, "config/credentials/new.json"),
                    request: SaveTextRequest {
                        content: "created".into(),
                        expected_revision: "v1:synthetic".into(),
                        conflict_resolution: FileSaveConflictResolution::Overwrite,
                    },
                },
                None,
            )
            .await,
    );
    denied(
        service
            .identity(target(&fixture, "config/credentials"), None)
            .await,
    );
    denied(
        service
            .list(
                ExecutionFileListRequest {
                    project_path: format!("{}/config/credentials", fixture.root),
                },
                None,
            )
            .await,
    );
    denied(
        service
            .create_directory(
                ExecutionDirectoryCreation {
                    parent_path: format!("{}/config/credentials", fixture.root),
                    name: "planted".into(),
                },
                None,
            )
            .await,
    );
    assert!(
        !std::path::Path::new(&format!("{}/config/credentials/new.json", fixture.root)).exists()
    );
    assert!(
        !std::path::Path::new(&format!("{}/config/credentials/planted", fixture.root)).exists()
    );
    assert_eq!(
        std::fs::read_to_string(format!("{}/{generation}", fixture.root)).unwrap(),
        CANARY
    );
}

#[tokio::test]
async fn file_mentions_never_inline_protected_files_or_their_aliases() {
    let fixture = fixture().await;
    let generation = format!(
        "config/credentials/v1/api-providers/{}.json",
        "ab".repeat(32)
    );
    let command = format!(
        "Read @{generation} @file-alias.json @alias/v1/api-providers/{}.json @notes.txt",
        "ab".repeat(32)
    );
    let resolved =
        resolve_file_mentions_in_command(&command, &fixture.root, &fixture.protected).await;
    assert!(resolved.contains("ordinary"));
    assert!(!resolved.contains(CANARY));
    let unprotected =
        resolve_file_mentions_in_command(&command, &fixture.root, &ProtectedRoots::default()).await;
    assert!(unprotected.contains(CANARY));
}

#[tokio::test]
async fn both_worker_roles_hide_every_host_secret_candidate_and_quarantine() {
    tokio::task::LocalSet::new()
        .run_until(host_secrets_stay_out_of_files_for_both_roles())
        .await;
}

async fn host_secrets_stay_out_of_files_for_both_roles() {
    let temp = TempDir::new().unwrap();
    let root = std::fs::canonicalize(temp.path())
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let config = format!("{root}/config");
    let secrets = [
        "executor/executor-secret.json",
        "executor/.executor-secret.json.41.0f3d.tmp",
        "workspace-default/executors.json",
        "workspace-other/executors.json",
        "workspace-other/.executors.json.41.0f3d.tmp",
        "workspace-other/executors.json.corrupt-2026-01-01-0f3d",
        "api-providers.json",
        "api-providers.json.corrupt-2026-01-01-0f3d",
        "notifications.json",
        "notifications.json.corrupt-2026-01-01-0f3d",
        ".notifications.json.41.0f3d.tmp",
    ];
    for secret in secrets {
        let path = format!("{config}/{secret}");
        std::fs::create_dir_all(std::path::Path::new(&path).parent().unwrap()).unwrap();
        std::fs::write(&path, CANARY).unwrap();
    }
    std::fs::write(format!("{config}/settings.json"), "{}").unwrap();
    symlink(&config, format!("{root}/config-alias")).unwrap();
    let workspace = format!("{config}/workspace-default");
    for role in [
        garcon_base::private_file::host_protected_paths(&config, Some(&workspace)),
        garcon_base::private_file::host_protected_paths(&config, None),
    ] {
        let service = FilesService::new(FilesServiceOptions {
            project_base_path: root.clone(),
            protected_roots: role,
            descriptor_paths: Some(Some("/proc/self/fd".into())),
            ..Default::default()
        });
        let listed = service
            .list(
                ExecutionFileListRequest {
                    project_path: root.clone(),
                },
                None,
            )
            .await
            .unwrap();
        let paths: Vec<_> = listed.files.iter().map(|file| file.path.as_str()).collect();
        assert!(
            paths
                .iter()
                .any(|path| path.ends_with("config/settings.json")),
            "{paths:?}"
        );
        for secret in secrets {
            assert!(
                !paths
                    .iter()
                    .any(|path| path.ends_with(&format!("/{secret}"))),
                "{secret}"
            );
        }
        for directory in ["config", "config/executor", "config/workspace-other"] {
            let tree = service
                .tree(
                    ExecutionDirectoryRequest {
                        directory_path: Some(format!("{root}/{directory}")),
                    },
                    None,
                )
                .await
                .unwrap();
            for entry in &tree.entries {
                assert!(
                    !secrets.iter().any(|secret| secret.ends_with(&entry.name)),
                    "{directory}/{}",
                    entry.name
                );
            }
        }
        for secret in secrets {
            for prefix in ["config", "config-alias"] {
                let target = ExecutionFileTarget {
                    project_path: root.clone(),
                    file_path: format!("{prefix}/{secret}"),
                };
                denied(
                    service
                        .read_bounded(
                            ExecutionFileReadRequest {
                                target: target.clone(),
                                max_bytes: None,
                            },
                            None,
                        )
                        .await,
                );
                denied(service.identity(target, None).await);
            }
        }
        assert!(
            service
                .read_bounded(
                    ExecutionFileReadRequest {
                        target: ExecutionFileTarget {
                            project_path: root.clone(),
                            file_path: "config/settings.json".into(),
                        },
                        max_bytes: None,
                    },
                    None,
                )
                .await
                .is_ok()
        );
    }
}
