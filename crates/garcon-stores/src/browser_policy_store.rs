use std::cell::RefCell;
use std::error::Error;
use std::path::{Path, PathBuf};

use garcon_base::domain_error::DomainError;
use garcon_base::json_file_store::{FileAccess, JsonFileStore, JsonWriteOptions};
use garcon_base::keyed_lock::KeyedLock;
use garcon_base::persistence::Persistence;
use garcon_contract::browser::BrowserAgentPolicy;
use garcon_js::json::Opaque;
use serde::{Deserialize, Serialize};

type BoxError = Box<dyn Error>;
const FILE_NAME: &str = "browser-policy.json";
const WRITE_LOCK: &str = "browser-policy";
const VERSION: u8 = 1;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredPolicy {
    version: u8,
    policy: BrowserAgentPolicy,
}

pub struct BrowserPolicyStore {
    file_path: PathBuf,
    snapshot: RefCell<BrowserAgentPolicy>,
    write_lock: KeyedLock,
    persistence: Persistence,
    files: JsonFileStore,
}

impl BrowserPolicyStore {
    pub async fn open(config_dir: impl AsRef<Path>) -> Result<Self, BoxError> {
        let config_dir = config_dir.as_ref();
        tokio::fs::create_dir_all(config_dir).await?;
        let file_path = config_dir.join(FILE_NAME);
        let files = JsonFileStore::default();
        let policy = files
            .read_json_state_file(&file_path, BrowserAgentPolicy::default, |value| {
                normalize(&value)
            })
            .await?;
        Ok(Self {
            file_path,
            snapshot: RefCell::new(policy),
            write_lock: KeyedLock::new(),
            persistence: Persistence::default(),
            files,
        })
    }

    pub fn persistence(&self) -> Persistence {
        self.persistence.clone()
    }

    pub fn policy(&self) -> BrowserAgentPolicy {
        self.snapshot.borrow().clone()
    }

    pub async fn replace(
        &self,
        policy: BrowserAgentPolicy,
    ) -> Result<BrowserAgentPolicy, BoxError> {
        policy
            .validate()
            .map_err(|error| DomainError::new_validation(error.message))?;
        self.persistence
            .run_exclusive(&self.write_lock, WRITE_LOCK, || async {
                self.files
                    .write_json_file_atomic(
                        &self.file_path,
                        &StoredPolicy {
                            version: VERSION,
                            policy: policy.clone(),
                        },
                        JsonWriteOptions {
                            access: FileAccess::OwnerOnly,
                            trailing_newline: Some(true),
                        },
                    )
                    .await?;
                self.snapshot.replace(policy.clone());
                Ok::<_, BoxError>(())
            })
            .await??;
        Ok(policy)
    }
}

fn normalize(value: &Opaque) -> Result<BrowserAgentPolicy, BoxError> {
    let stored: StoredPolicy = garcon_js::json::from_slice(&garcon_js::json::to_vec(value)?)?;
    if stored.version != VERSION {
        return Err(format!("Unsupported browser policy version {}", stored.version).into());
    }
    stored.policy.validate()?;
    Ok(stored.policy)
}

#[cfg(test)]
mod tests {
    use garcon_contract::browser::{BrowserPermission, BrowserSiteRule};

    use super::*;

    fn rule(pattern: &str) -> BrowserSiteRule {
        BrowserSiteRule {
            pattern: pattern.into(),
            access: Some(BrowserPermission::Deny),
            downloads: None,
            uploads: None,
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn the_policy_defaults_then_survives_reopening() {
        let directory = tempfile::tempdir().expect("temp dir");
        let config = directory.path().to_string_lossy().into_owned();
        let store = BrowserPolicyStore::open(&config).await.expect("open");
        assert_eq!(store.policy(), BrowserAgentPolicy::default());

        let policy = BrowserAgentPolicy {
            sites: vec![rule("*.example.com")],
            ..BrowserAgentPolicy::default()
        };
        store.replace(policy.clone()).await.expect("replace");
        assert_eq!(store.policy(), policy);

        let reopened = BrowserPolicyStore::open(&config).await.expect("reopen");
        assert_eq!(reopened.policy(), policy);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(directory.path().join(FILE_NAME))
                .expect("file")
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn an_invalid_policy_is_refused_without_writing() {
        let directory = tempfile::tempdir().expect("temp dir");
        let config = directory.path().to_string_lossy().into_owned();
        let store = BrowserPolicyStore::open(&config).await.expect("open");
        let invalid = BrowserAgentPolicy {
            sites: vec![rule("example.com/path")],
            ..BrowserAgentPolicy::default()
        };
        let error = store.replace(invalid).await.expect_err("invalid");
        assert!(error.to_string().contains("Invalid site pattern"));
        assert_eq!(store.policy(), BrowserAgentPolicy::default());
        assert!(!directory.path().join(FILE_NAME).exists());
    }
}
