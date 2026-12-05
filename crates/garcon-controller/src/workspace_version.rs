use std::error::Error;
use std::io;
use std::path::Path;

use garcon_base::json_file_store::{JsonFileStore, JsonWriteOptions, sync_directory};
use garcon_base::stored_json::parse_stored_json;
use garcon_js::{is_safe_integer, json::as_number};
use garcon_stores::api_providers::assignments::{
    ASSIGNMENT_FILE, ApiProviderAssignmentStore, FRESH_ASSIGNMENT_SEED,
};
use serde_json::{Value, json};
use tokio::{
    fs,
    io::{AsyncReadExt, AsyncWriteExt},
};
use uuid::Uuid;

const VERSION_FILE: &str = "workspace-version.json";
const CURRENT_WORKSPACE_VERSION: u64 = 10;
const LAST_TYPESCRIPT_RELEASE: &str = "0.4.2";

#[derive(Debug, thiserror::Error)]
pub enum WorkspaceVersionError {
    #[error("Could not read workspace-version.json")]
    Read(#[source] Box<dyn Error>),
    #[error("workspace-version.json must contain a nonnegative integer version")]
    InvalidVersion,
    #[error("workspace-version.json checkpoint must be true when present")]
    InvalidCheckpoint,
    #[error("Workspace version {0} is newer than supported version {CURRENT_WORKSPACE_VERSION}")]
    Newer(u64),
    #[error(
        "Workspace version {0} is older than supported version {CURRENT_WORKSPACE_VERSION}; open it with Garcon {LAST_TYPESCRIPT_RELEASE} to upgrade it first"
    )]
    Older(u64),
}

struct VersionStamp {
    version: u64,
    checkpoint: bool,
}

async fn read_version(workspace_dir: &Path) -> Result<Option<VersionStamp>, WorkspaceVersionError> {
    let bytes = match fs::read(workspace_dir.join(VERSION_FILE)).await {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(WorkspaceVersionError::Read(error.into())),
    };
    let data = parse_stored_json(&String::from_utf8_lossy(&bytes), VERSION_FILE)
        .map_err(|error| WorkspaceVersionError::Read(error.into()))?;
    let version = data
        .get("version")
        .and_then(as_number)
        .filter(|number| is_safe_integer(*number) && *number >= 0.0)
        .ok_or(WorkspaceVersionError::InvalidVersion)? as u64;
    let checkpoint = match data.get("checkpoint") {
        None => false,
        Some(Value::Bool(true)) => true,
        _ => return Err(WorkspaceVersionError::InvalidCheckpoint),
    };
    Ok(Some(VersionStamp {
        version,
        checkpoint,
    }))
}

/// Opens current workspaces and completes data-free initialization without
/// running the old migration ladder.
pub async fn open_workspace(workspace_dir: &Path) -> Result<(), Box<dyn Error>> {
    if let Some(stamp) = read_version(workspace_dir).await? {
        match stamp.version.cmp(&CURRENT_WORKSPACE_VERSION) {
            std::cmp::Ordering::Greater => {
                return Err(WorkspaceVersionError::Newer(stamp.version).into());
            }
            std::cmp::Ordering::Less => {
                return Err(WorkspaceVersionError::Older(stamp.version).into());
            }
            std::cmp::Ordering::Equal if !stamp.checkpoint => return Ok(()),
            std::cmp::Ordering::Equal => {}
        }
    } else {
        initialize_fresh_workspace(workspace_dir).await?;
    }
    let path = workspace_dir.join(VERSION_FILE);
    JsonFileStore::default()
        .write_json_file_atomic(
            &path.to_string_lossy(),
            &json!({ "version": CURRENT_WORKSPACE_VERSION }),
            JsonWriteOptions::default(),
        )
        .await?;
    Ok(())
}

async fn initialize_fresh_workspace(workspace_dir: &Path) -> Result<(), Box<dyn Error>> {
    let mut assignment_prefix = None;
    let mut directories = vec![workspace_dir.to_path_buf()];
    while let Some(directory) = directories.pop() {
        let at_root = directory == workspace_dir;
        let mut entries = fs::read_dir(&directory).await?;
        while let Some(entry) = entries.next_entry().await? {
            let file_type = entry.file_type().await?;
            let name = entry.file_name();
            if at_root && name == ASSIGNMENT_FILE {
                if !file_type.is_file() {
                    return Err(WorkspaceVersionError::Older(0).into());
                }
                let mut prefix = Vec::new();
                fs::File::open(entry.path())
                    .await?
                    .take((FRESH_ASSIGNMENT_SEED.len() + 1) as u64)
                    .read_to_end(&mut prefix)
                    .await?;
                assignment_prefix = Some(
                    FRESH_ASSIGNMENT_SEED
                        .strip_prefix(prefix.as_slice())
                        .ok_or(WorkspaceVersionError::Older(0))?,
                );
            } else if file_type.is_dir() {
                directories.push(entry.path());
            } else if !(at_root
                && file_type.is_file()
                && name.to_str().is_some_and(is_version_temp))
            {
                return Err(WorkspaceVersionError::Older(0).into());
            }
        }
    }
    if let Some(suffix) = assignment_prefix {
        // Appending keeps the file a valid seed prefix even if recovery is interrupted.
        let mut file = fs::OpenOptions::new()
            .append(true)
            .open(workspace_dir.join(ASSIGNMENT_FILE))
            .await?;
        file.write_all(suffix).await?;
        file.flush().await?;
        file.sync_all().await?;
        drop(file);
        sync_directory(workspace_dir).await?;
    } else {
        ApiProviderAssignmentStore::initialize_fresh_workspace(workspace_dir).await?;
    }
    Ok(())
}

fn is_version_temp(name: &str) -> bool {
    name.strip_prefix(".workspace-version.json.")
        .and_then(|rest| rest.strip_suffix(".tmp"))
        .and_then(|rest| rest.split_once('.'))
        .is_some_and(|(pid, uuid)| {
            !pid.is_empty()
                && pid.bytes().all(|byte| byte.is_ascii_digit())
                && uuid.len() == 36
                && Uuid::try_parse(uuid).is_ok_and(|id| id.to_string() == uuid)
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use garcon_base::workspace_lease::WORKSPACE_LOCK_NAME;

    const MARKER_TEMP: &str =
        ".workspace-version.json.123.01234567-89ab-4cde-8fab-0123456789ab.tmp";

    #[tokio::test]
    async fn initializes_an_empty_workspace_and_can_reopen_it() {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir(root.path().join(WORKSPACE_LOCK_NAME))
            .await
            .unwrap();
        open_workspace(root.path()).await.unwrap();
        let stamp = read_version(root.path()).await.unwrap().unwrap();
        assert_eq!(stamp.version, CURRENT_WORKSPACE_VERSION);
        assert!(!stamp.checkpoint);
        let assignments = fs::read(root.path().join("api-provider-assignments.json"))
            .await
            .unwrap();
        assert_eq!(
            assignments,
            br#"{"version":1,"revision":0,"assignments":{}}"#
        );
        open_workspace(root.path()).await.unwrap();
    }

    #[tokio::test]
    async fn restores_every_assignment_seed_prefix() {
        for length in 0..=FRESH_ASSIGNMENT_SEED.len() {
            let root = tempfile::tempdir().unwrap();
            let assignments = root.path().join(ASSIGNMENT_FILE);
            fs::write(&assignments, &FRESH_ASSIGNMENT_SEED[..length])
                .await
                .unwrap();

            open_workspace(root.path()).await.unwrap();

            assert_eq!(fs::read(assignments).await.unwrap(), FRESH_ASSIGNMENT_SEED);
            assert_eq!(
                read_version(root.path()).await.unwrap().unwrap().version,
                CURRENT_WORKSPACE_VERSION
            );
        }
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn failed_recovery_append_does_not_initialize_or_stamp_the_workspace() {
        use garcon_cases::child_test::{file_size_limited_test_dir, run_file_size_limited_test};
        use std::io;

        let prefix = &FRESH_ASSIGNMENT_SEED[..8];
        if let Some(dir) = file_size_limited_test_dir() {
            let result = initialize_fresh_workspace(&dir).await;
            let bytes = fs::read(dir.join(ASSIGNMENT_FILE)).await.unwrap();
            assert!(
                matches!(&result, Err(error) if error.downcast_ref::<io::Error>().is_some_and(|error| error.kind() == io::ErrorKind::FileTooLarge)),
                "expected the seed suffix write error, got {result:?}; seed bytes: {bytes:?}"
            );
            assert_eq!(bytes, prefix);
            assert!(open_workspace(&dir).await.is_err());
            assert!(!dir.join(VERSION_FILE).exists());
            assert_eq!(fs::read(dir.join(ASSIGNMENT_FILE)).await.unwrap(), prefix);
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let assignments = dir.path().join(ASSIGNMENT_FILE);
        fs::write(&assignments, prefix).await.unwrap();
        run_file_size_limited_test(
            "workspace_version::tests::failed_recovery_append_does_not_initialize_or_stamp_the_workspace",
            dir.path(),
        )
        .await;
        open_workspace(dir.path()).await.unwrap();
        assert_eq!(fs::read(assignments).await.unwrap(), FRESH_ASSIGNMENT_SEED);
        assert_eq!(
            read_version(dir.path()).await.unwrap().unwrap().version,
            CURRENT_WORKSPACE_VERSION
        );
    }

    #[tokio::test]
    async fn accepts_marker_temps_and_data_free_directory_trees_alone_or_combined() {
        for (temp, directories, seed) in [
            (true, false, false),
            (false, true, false),
            (true, true, true),
        ] {
            let root = tempfile::tempdir().unwrap();
            if temp {
                fs::write(root.path().join(MARKER_TEMP), b"{")
                    .await
                    .unwrap();
            }
            if directories {
                fs::create_dir_all(root.path().join("carryover-transcripts/segments"))
                    .await
                    .unwrap();
            }
            let assignments = root.path().join(ASSIGNMENT_FILE);
            if seed {
                fs::write(&assignments, b"{").await.unwrap();
            }

            open_workspace(root.path()).await.unwrap();

            assert_eq!(fs::read(assignments).await.unwrap(), FRESH_ASSIGNMENT_SEED);
            assert_eq!(
                read_version(root.path()).await.unwrap().unwrap().version,
                CURRENT_WORKSPACE_VERSION
            );
        }
    }

    #[tokio::test]
    async fn refuses_unversioned_data_without_rewriting_it_or_repairing_the_seed() {
        for (path, data) in [
            ("chats.json", r#"{"version":6,"sessions":{}}"#),
            ("carryover-transcripts/segments/user-data", "data"),
            ("carryover-transcripts/segments/empty-file", ""),
            ("api-provider-assignments.json.corrupt-20261129", ""),
            (".workspace-version.json.not-a-candidate.tmp", "data"),
            (
                ASSIGNMENT_FILE,
                r#"{"version":1,"revision":1,"assignments":{}}"#,
            ),
            (
                ASSIGNMENT_FILE,
                r#"{"version":1,"revision":0,"assignments":{"local":["legacy_profile"]}}"#,
            ),
        ] {
            let root = tempfile::tempdir().unwrap();
            let assignments = root.path().join(ASSIGNMENT_FILE);
            fs::write(&assignments, b"{").await.unwrap();
            let extra = root.path().join(path);
            fs::create_dir_all(extra.parent().unwrap()).await.unwrap();
            fs::write(&extra, data).await.unwrap();

            let error = open_workspace(root.path()).await.unwrap_err();
            assert!(
                matches!(error.downcast_ref(), Some(WorkspaceVersionError::Older(0))),
                "{path}: {error}"
            );
            assert!(!root.path().join(VERSION_FILE).exists(), "{path}");
            assert_eq!(fs::read_to_string(extra).await.unwrap(), data);
            if path != ASSIGNMENT_FILE {
                assert_eq!(fs::read(assignments).await.unwrap(), b"{");
            }
        }
    }

    // Creating a Windows symlink would require runner privileges or Developer Mode.
    #[cfg(unix)]
    #[tokio::test]
    async fn refuses_an_assignment_seed_symlink_without_modifying_its_target() {
        let root = tempfile::tempdir().unwrap();
        let target = tempfile::NamedTempFile::new().unwrap();
        std::os::unix::fs::symlink(target.path(), root.path().join(ASSIGNMENT_FILE)).unwrap();

        let error = open_workspace(root.path()).await.unwrap_err();
        assert!(matches!(
            error.downcast_ref(),
            Some(WorkspaceVersionError::Older(0))
        ));
        assert!(fs::read(target.path()).await.unwrap().is_empty());
        assert!(!root.path().join(VERSION_FILE).exists());
    }

    #[tokio::test]
    async fn refuses_old_new_and_corrupt_workspaces_without_rewriting_them() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join(VERSION_FILE);
        for (text, expected) in [
            ("{\"version\":9}", "Workspace version 9 is older"),
            ("{\"version\":11}", "Workspace version 11 is newer"),
            (
                "{\"version\":1.5}",
                "workspace-version.json must contain a nonnegative integer version",
            ),
            (
                "{\"version\":10,\"checkpoint\":false}",
                "workspace-version.json checkpoint must be true when present",
            ),
            ("{", "Could not read workspace-version.json"),
        ] {
            fs::write(&path, text).await.unwrap();
            let error = open_workspace(root.path()).await.unwrap_err();
            assert!(error.to_string().starts_with(expected));
            assert_eq!(fs::read_to_string(&path).await.unwrap(), text);
        }
        fs::remove_file(&path).await.unwrap();
        fs::write(root.path().join("legacy.json"), "{}")
            .await
            .unwrap();
        let error = open_workspace(root.path()).await.unwrap_err();
        assert!(
            error
                .to_string()
                .starts_with("Workspace version 0 is older")
        );
        assert!(!path.exists());
    }
}
