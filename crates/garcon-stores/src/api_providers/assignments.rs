use std::cell::{OnceCell, RefCell};
use std::collections::{HashMap, HashSet};
use std::io;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use crate::persistence::{DetachedWrites, Persistence};
use garcon_base::{
    json_file_store::{AtomicJsonWriter, JsonFileStore, sync_directory},
    keyed_lock::KeyedLock,
    listener_set::ListenerSet,
    private_file,
    reference_retention::RetainReferences,
    subscription::Subscription,
};
use garcon_contract::js_safe_u64::JsSafeU64;
use garcon_contract::{
    api_providers::{ApiProviderAssignments, is_api_provider_id},
    error_codes::ErrorCode,
    executors::is_executor_id,
};
use garcon_interface::domain_error::DomainError;
use garcon_js::json;
use indexmap::IndexMap;
use serde::Serialize;
use serde_json::Value;
use tokio::io::AsyncWriteExt;

use super::{Listener, Result, publish, revision};

const WRITE_LOCK: &str = "assignments";
pub const ASSIGNMENT_FILE: &str = "api-provider-assignments.json";
pub const FRESH_ASSIGNMENT_SEED: &[u8] = br#"{"version":1,"revision":0,"assignments":{}}"#;
const MAX_ASSIGNMENT_EXECUTORS: usize = 1024;
const MAX_PROVIDERS_PER_EXECUTOR: usize = 1024;

pub type AssertAssignmentCurrent = Box<dyn FnOnce() -> Result<()>>;

type GrantRevisions = HashMap<String, HashMap<String, i64>>;

#[derive(Clone, Serialize)]
pub(super) struct AssignmentFile {
    version: u8,
    #[serde(flatten)]
    state: ApiProviderAssignments,
}

pub(crate) fn validate_provider_executor_ids(value: &Value) -> Result<Vec<String>> {
    value
        .as_array()
        .filter(|ids| ids.len() <= MAX_ASSIGNMENT_EXECUTORS)
        .and_then(|ids| unique_strings(ids, is_executor_id))
        .ok_or_else(|| {
            DomainError::new_validation("executorIds must be a list of unique executor IDs").into()
        })
}

fn unique_strings(values: &[Value], is_valid: impl Fn(&Value) -> bool) -> Option<Vec<String>> {
    let mut seen = HashSet::new();
    values
        .iter()
        .map(|value| {
            let text = value.as_str()?;
            (is_valid(value) && seen.insert(text)).then(|| text.to_owned())
        })
        .collect()
}

fn parse_assignments(raw: &Value) -> Result<AssignmentFile> {
    let invalid = "Invalid provider assignments";
    let rev = revision(&raw["revision"]).ok_or(invalid)?;
    let entries = raw["assignments"]
        .as_object()
        .filter(|entries| {
            json::as_number(&raw["version"]) == Some(1.0)
                && entries.len() <= MAX_ASSIGNMENT_EXECUTORS
        })
        .ok_or(invalid)?;
    let assignments = entries
        .iter()
        .map(|(executor, value)| {
            let values = value
                .as_array()
                .filter(|ids| {
                    ids.len() <= MAX_PROVIDERS_PER_EXECUTOR
                        && is_executor_id(&Value::String(executor.clone()))
                })
                .and_then(|ids| unique_strings(ids, is_api_provider_id))
                .ok_or("Invalid provider assignment")?;
            Ok((executor.clone(), values))
        })
        .collect::<Result<IndexMap<_, _>>>()?;
    Ok(AssignmentFile {
        version: 1,
        state: ApiProviderAssignments {
            revision: rev,
            assignments,
        },
    })
}

struct Publication {
    assert_current: Option<AssertAssignmentCurrent>,
    executors: Vec<String>,
}

pub struct ApiProviderAssignmentStore {
    path: PathBuf,
    state: RefCell<Option<AssignmentFile>>,
    grants: RefCell<GrantRevisions>,
    lock: KeyedLock,
    persistence: Persistence,
    tasks: DetachedWrites,
    listeners: ListenerSet<Listener>,
    writer: Rc<dyn AtomicJsonWriter<AssignmentFile>>,
    retain: OnceCell<RetainReferences>,
}

impl ApiProviderAssignmentStore {
    pub fn persistence(&self) -> Persistence {
        self.persistence.clone()
    }

    pub async fn initialize_fresh_workspace(workspace: &Path) -> io::Result<()> {
        let mut file = private_file::async_file_options()
            .write(true)
            .create_new(true)
            .open(workspace.join(ASSIGNMENT_FILE))
            .await?;
        file.write_all(FRESH_ASSIGNMENT_SEED).await?;
        file.flush().await?;
        file.sync_all().await?;
        drop(file);
        sync_directory(workspace).await
    }

    pub async fn migrate(
        workspace: impl AsRef<Path>,
        executors: &[String],
        providers: &[String],
    ) -> Result<()> {
        let path = workspace.as_ref().join(ASSIGNMENT_FILE);
        let disk = JsonFileStore::default();
        let prior = disk
            .read_json_state_file(&path, || None, |raw| Ok(parse_assignments(&raw).map(Some)?))
            .await?;
        let state = if let Some(prior) = prior {
            prior
        } else {
            let assignments: IndexMap<_, _> = executors
                .iter()
                .map(|executor| (executor, providers))
                .collect();
            parse_assignments(
                &serde_json::json!({ "version": 1, "revision": 0, "assignments": assignments }),
            )?
        };
        disk.write_json(&path, &state)
            .await
            .map_err(|error| error.cause.into())
    }

    pub async fn open(workspace: impl AsRef<Path>) -> Result<Rc<Self>> {
        Self::open_with_writer(workspace, Rc::new(JsonFileStore::default())).await
    }

    pub(super) async fn open_with_writer(
        workspace: impl AsRef<Path>,
        writer: Rc<dyn AtomicJsonWriter<AssignmentFile>>,
    ) -> Result<Rc<Self>> {
        let path = workspace.as_ref().join(ASSIGNMENT_FILE);
        let state = JsonFileStore::default()
            .read_json_state_file(&path, || None, |raw| Ok(parse_assignments(&raw).map(Some)?))
            .await?
            .ok_or("Provider assignments are missing. Restore api-provider-assignments.json.")?;
        let grants = carry_grants(&GrantRevisions::default(), &state.state);
        Ok(Rc::new(Self {
            path,
            state: RefCell::new(Some(state)),
            grants: RefCell::new(grants),
            lock: KeyedLock::new(),
            persistence: Persistence::default(),
            tasks: DetachedWrites::new(),
            listeners: ListenerSet::default(),
            writer,
            retain: OnceCell::new(),
        }))
    }

    pub fn bind_executor_retention(&self, retain: RetainReferences) -> Result<()> {
        self.retain
            .set(retain)
            .map_err(|_| "Provider executor retention is already bound".into())
    }

    pub async fn drain(&self) {
        self.tasks.drain().await;
    }

    pub fn on_changed(&self, listener: Rc<Listener>) -> Subscription {
        self.listeners.subscribe_unique(listener)
    }

    pub fn snapshot(&self) -> Result<ApiProviderAssignments> {
        Ok(self
            .state
            .borrow()
            .as_ref()
            .ok_or_else(storage_unavailable)?
            .state
            .clone())
    }

    pub fn allows(&self, executor: &str, provider: &str) -> Result<bool> {
        Ok(self
            .state
            .borrow()
            .as_ref()
            .ok_or_else(storage_unavailable)?
            .state
            .assignments
            .get(executor)
            .is_some_and(|ids| ids.iter().any(|id| id == provider)))
    }

    pub(super) fn grant_revision(&self, executor: &str, provider: &str) -> Option<i64> {
        self.grants.borrow().get(executor)?.get(provider).copied()
    }

    pub async fn assign(
        self: &Rc<Self>,
        executor: String,
        provider: String,
        assert_current: Option<AssertAssignmentCurrent>,
    ) -> Result<()> {
        self.change(
            Some(publication(&executor, assert_current)?),
            move |state| {
                let providers = state.assignments.entry(executor).or_default();
                if !providers.contains(&provider) {
                    providers.push(provider);
                }
            },
        )
        .await
    }

    pub async fn unassign(
        self: &Rc<Self>,
        executor: String,
        provider: String,
        assert_current: Option<AssertAssignmentCurrent>,
    ) -> Result<()> {
        check_provider_id(&provider)?;
        self.change(
            Some(publication(&executor, assert_current)?),
            move |state| {
                state
                    .assignments
                    .entry(executor)
                    .or_default()
                    .retain(|id| id != &provider);
            },
        )
        .await
    }

    pub async fn remove_provider(self: &Rc<Self>, provider: String) -> Result<()> {
        self.change(None, move |state| {
            for ids in state.assignments.values_mut() {
                ids.retain(|id| id != &provider);
            }
        })
        .await
    }

    pub async fn set_provider_executors(
        self: &Rc<Self>,
        provider: String,
        executors: Vec<String>,
    ) -> Result<()> {
        check_provider_id(&provider)?;
        validate_provider_executor_ids(&Value::Array(
            executors.iter().cloned().map(Value::String).collect(),
        ))?;
        let guard = Publication {
            assert_current: None,
            executors: executors.clone(),
        };
        self.change(Some(guard), move |state| {
            let selected: HashSet<_> = executors.iter().collect();
            for (executor, providers) in &mut state.assignments {
                if !selected.contains(executor) {
                    providers.retain(|id| id != &provider);
                }
            }
            for executor in executors {
                let providers = state.assignments.entry(executor).or_default();
                if !providers.contains(&provider) {
                    providers.push(provider.clone());
                }
            }
        })
        .await
    }

    pub async fn prune(self: &Rc<Self>, configured: Vec<String>) -> Result<()> {
        self.change(None, move |state| {
            let kept: HashSet<_> = configured.into_iter().collect();
            state
                .assignments
                .retain(|id, _| id == "local" || kept.contains(id));
        })
        .await
    }

    async fn change(
        self: &Rc<Self>,
        publication: Option<Publication>,
        mutate: impl FnOnce(&mut ApiProviderAssignments) + 'static,
    ) -> Result<()> {
        let store = self.clone();
        self.tasks
            .run(async move {
                store
                    .persistence
                    .run_exclusive(&store.lock, WRITE_LOCK, || async {
                        let _retained = if let Some(Publication {
                            assert_current,
                            executors,
                        }) = publication
                        {
                            if let Some(assert_current) = assert_current {
                                assert_current()?;
                            }
                            let retain = store.retain.get().ok_or_else(storage_unavailable)?;
                            Some(retain(&executors, &[])?)
                        } else {
                            None
                        };
                        let before = store.snapshot()?;
                        let mut state = before.clone();
                        mutate(&mut state);
                        if state == before {
                            return Ok(());
                        }
                        state.revision += 1;
                        store.save(AssignmentFile { version: 1, state }).await
                    })
                    .await?
            })
            .await
    }

    async fn save(&self, candidate: AssignmentFile) -> Result<()> {
        let assignments = &candidate.state.assignments;
        if JsSafeU64::new(candidate.state.revision.unsigned_abs()).is_none()
            || assignments.len() > MAX_ASSIGNMENT_EXECUTORS
        {
            return Err("Invalid provider assignments".into());
        }
        for (executor, providers) in assignments {
            if providers.len() > MAX_PROVIDERS_PER_EXECUTOR
                || !is_executor_id(&Value::String(executor.clone()))
                || providers
                    .iter()
                    .any(|id| !is_api_provider_id(&Value::String(id.clone())))
            {
                return Err("Invalid provider assignment".into());
            }
        }
        if let Err(error) = self.writer.write_json(&self.path, &candidate).await {
            if error.renamed {
                self.state.replace(None);
                publish(&self.listeners)?;
            }
            return Err(error.cause.into());
        }
        let grants = carry_grants(&self.grants.borrow(), &candidate.state);
        self.grants.replace(grants);
        self.state.replace(Some(candidate));
        publish(&self.listeners)
    }
}

fn carry_grants(held: &GrantRevisions, next: &ApiProviderAssignments) -> GrantRevisions {
    next.assignments
        .iter()
        .map(|(executor, providers)| {
            let held = held.get(executor);
            let providers = providers
                .iter()
                .map(|provider| {
                    let granted = held
                        .and_then(|held| held.get(provider))
                        .copied()
                        .unwrap_or(next.revision);
                    (provider.clone(), granted)
                })
                .collect();
            (executor.clone(), providers)
        })
        .collect()
}

fn publication(
    executor: &str,
    assert_current: Option<AssertAssignmentCurrent>,
) -> Result<Publication> {
    if !is_executor_id(&Value::String(executor.into())) {
        return Err(DomainError::new_validation("Invalid executor").into());
    }
    Ok(Publication {
        assert_current,
        executors: vec![executor.into()],
    })
}

fn check_provider_id(provider: &str) -> Result<()> {
    if !is_api_provider_id(&Value::String(provider.into())) {
        return Err(DomainError::new_validation("Invalid provider ID").into());
    }
    Ok(())
}

fn storage_unavailable() -> DomainError {
    DomainError::new(
        ErrorCode::API_PROVIDER_STORAGE_UNAVAILABLE,
        "Provider assignments are unavailable. Reload the controller after restoring configuration.",
        503,
        false,
    )
}
