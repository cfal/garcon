use std::cell::RefCell;
use std::collections::{BTreeMap, HashSet};
use std::error::Error;
use std::future::Future;
use std::io;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use crate::persistence::{DetachedWrites, Persistence};
use garcon_base::{
    executor_secret::create_executor_secret,
    json_file_store::{AtomicJsonWriter, JsonFileStore, ReadJsonStateError},
    keyed_lock::KeyedLock,
    private_file::assert_private_file,
};
use garcon_contract::{
    error_codes::ErrorCode,
    executor_connection_url::{
        ConnectionUrl, ExecutorSocketUrlOptions, executor_connection_url, parse_connection_url,
        validate_executor_socket_url,
    },
    executors::{
        BrowserExecutorConnection, ExecutorConnection, ExecutorConnectionTarget, ExecutorDirection,
        LOCAL_EXECUTOR_ID, LOCAL_EXECUTOR_LABEL, is_executor_secret, is_remote_executor_id,
        parse_create_executor_request, parse_update_executor_request,
    },
    provider_proxy::ProviderProxyPolicy,
    script_permissions::{
        CliDefaults, CliPermissions, ExecutorScriptPolicySnapshot, ExecutorScriptRules,
        SetExecutorScriptPermissionsRequest,
    },
};
use garcon_interface::domain_error::DomainError;
use garcon_js::{trim, utf16};
use serde::{Deserialize, Serialize, Serializer, ser::SerializeStruct};
use serde_json::Value;

use super::public_url::{executor_public_url, parse_public_url};
use crate::error::{StoreError, StoreResult};

type BoxError = Box<dyn Error>;
type Result<T> = StoreResult<T>;
pub(crate) type AssertExecutorUpdate =
    Box<dyn FnOnce(&RemoteExecutorConfig, &RemoteExecutorConfig) -> Result<()>>;
const WRITE_LOCK: &str = "executor-config";

#[derive(Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum RemoteExecutorConnection {
    ExecutorConnects {
        #[serde(rename = "advertisedUrl")]
        advertised_url: Option<String>,
        #[serde(rename = "publicBase", skip_serializing_if = "Option::is_none")]
        public_base: Option<String>,
    },
    ControllerConnects {
        #[serde(rename = "targetUrl")]
        target_url: String,
    },
}

impl RemoteExecutorConnection {
    fn direction(&self) -> ExecutorDirection {
        match self {
            Self::ExecutorConnects { .. } => ExecutorDirection::ExecutorConnects,
            Self::ControllerConnects { .. } => ExecutorDirection::ControllerConnects,
        }
    }

    fn address(&self) -> Option<&str> {
        match self {
            Self::ExecutorConnects { advertised_url, .. } => advertised_url.as_deref(),
            Self::ControllerConnects { target_url } => Some(target_url),
        }
    }

    pub fn onboarding_public_base(&self) -> Option<&str> {
        match self {
            Self::ExecutorConnects {
                advertised_url: None,
                public_base,
            } => public_base.as_deref(),
            _ => None,
        }
    }
}

pub type DerivedPublicBase = std::result::Result<ExecutorPublicBase, Box<dyn Error>>;

pub enum ExecutorPublicBase {
    Onboarding(String),
    Current(String),
}

impl ExecutorPublicBase {
    fn as_str(&self) -> &str {
        match self {
            Self::Onboarding(base) | Self::Current(base) => base,
        }
    }

    fn onboarding(&self) -> Option<&str> {
        match self {
            Self::Onboarding(base) => Some(base),
            Self::Current(_) => None,
        }
    }
}

#[derive(Clone)]
pub struct RemoteExecutorConfig {
    pub id: String,
    pub label: String,
    pub enabled: bool,
    pub allow_controller_cli: bool,
    pub cli_permissions: CliPermissions,
    pub script: ExecutorScriptRules,
    pub script_policy_revision: String,
    connection_revision: String,
    pub allow_executor_management: bool,
    pub secret: String,
    pub connection: RemoteExecutorConnection,
    pub no_tls: bool,
    pub allow_unverified_tls: bool,
    created_here: bool,
    explicit_script_policy: bool,
}

impl RemoteExecutorConfig {
    pub fn into_script_policy(self) -> ExecutorScriptPolicySnapshot {
        ExecutorScriptPolicySnapshot {
            executor_id: self.id,
            script: self.script,
            effective_cli_permissions: self
                .cli_permissions
                .resolve(&CliDefaults::default(), self.allow_executor_management),
            cli_permissions: self.cli_permissions,
            allow_executor_management: self.allow_executor_management,
            policy_revision: self.script_policy_revision,
        }
    }
}

impl Serialize for RemoteExecutorConfig {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        let mut fields = serializer.serialize_struct(
            "RemoteExecutorConfig",
            if self.explicit_script_policy { 10 } else { 9 },
        )?;
        fields.serialize_field("id", &self.id)?;
        fields.serialize_field("label", &self.label)?;
        fields.serialize_field("enabled", &self.enabled)?;
        if self.created_here {
            fields.serialize_field("noTls", &self.no_tls)?;
        } else {
            fields.serialize_field("secret", &self.secret)?;
            fields.serialize_field("connection", &self.connection)?;
        }
        if self.explicit_script_policy {
            fields.serialize_field("cliPermissions", &self.cli_permissions)?;
            fields.serialize_field("script", &self.script)?;
        } else {
            fields.serialize_field("allowControllerCli", &self.allow_controller_cli)?;
        }
        fields.serialize_field("allowExecutorManagement", &self.allow_executor_management)?;
        if !self.created_here {
            fields.serialize_field("noTls", &self.no_tls)?;
        }
        fields.serialize_field("allowUnverifiedTls", &self.allow_unverified_tls)?;
        if self.created_here {
            fields.serialize_field("secret", &self.secret)?;
            fields.serialize_field("connection", &self.connection)?;
        }
        fields.end()
    }
}

#[derive(Serialize)]
struct StoredConfig<'a> {
    version: u8,
    executors: &'a [RemoteExecutorConfig],
    #[serde(rename = "agentProxies", skip_serializing_if = "BTreeMap::is_empty")]
    agent_proxies: &'a AgentProxies,
}

#[derive(Debug, thiserror::Error)]
#[error("{message}")]
pub struct ExecutorConfigUpgradeError {
    pub(crate) message: String,
    #[source]
    pub(crate) cause: Option<BoxError>,
}

type AgentProxies = BTreeMap<String, BTreeMap<String, ProviderProxyPolicy>>;
const PROXY_AGENT_IDS: &[&str] = &[
    "claude",
    "codex",
    "antigravity",
    "amp",
    "cursor",
    "factory",
    "fx",
    "opencode",
    "pi",
];

#[derive(Clone)]
enum Change {
    ExecutorRecord(String),
    AgentProxies(String),
}

#[derive(Clone, Default)]
struct State {
    executors: Vec<RemoteExecutorConfig>,
    agent_proxies: AgentProxies,
    uncertain: Option<Change>,
}

pub struct ExecutorConfigStore {
    path: PathBuf,
    state: RefCell<State>,
    lock: KeyedLock,
    persistence: Persistence,
    writes: DetachedWrites,
    writer: Rc<dyn for<'a> AtomicJsonWriter<StoredConfig<'a>>>,
    executor_id: fn() -> String,
    executor_secret: fn() -> io::Result<String>,
}

impl ExecutorConfigStore {
    pub fn persistence(&self) -> Persistence {
        self.persistence.clone()
    }

    pub async fn open(workspace: impl AsRef<Path>) -> Result<Rc<Self>> {
        Self::open_with(
            workspace,
            Rc::new(JsonFileStore::default()),
            || uuid::Uuid::new_v4().to_string(),
            create_executor_secret,
        )
        .await
    }

    async fn open_with(
        workspace: impl AsRef<Path>,
        writer: Rc<dyn for<'a> AtomicJsonWriter<StoredConfig<'a>>>,
        executor_id: fn() -> String,
        executor_secret: fn() -> io::Result<String>,
    ) -> Result<Rc<Self>> {
        let path = workspace
            .as_ref()
            .join(garcon_base::private_file::EXECUTOR_CONFIGURATION_FILE);
        assert_private_file(&path).await?;
        let (state, reset) = JsonFileStore::default()
            .read_json_state_file(
                &path,
                || (State::default(), false),
                |value| {
                    let state = normalize_snapshot(&value)?;
                    let reset = value["executors"].as_array().is_some_and(|entries| {
                        entries.iter().any(|entry| {
                            entry.get("scriptLimits").is_some()
                                || entry["script"].get("rules").is_some()
                        })
                    });
                    Ok((state, reset))
                },
            )
            .await
            .map_err(|error| describe_open_error(&path, error))?;
        if reset {
            writer
                .write_json(
                    &path,
                    &StoredConfig {
                        version: 1,
                        executors: &state.executors,
                        agent_proxies: &state.agent_proxies,
                    },
                )
                .await
                .map_err(|failure| failure.cause)?;
        }
        Ok(Rc::new(Self {
            path,
            state: RefCell::new(state),
            lock: KeyedLock::new(),
            persistence: Persistence::default(),
            writes: DetachedWrites::new(),
            writer,
            executor_id,
            executor_secret,
        }))
    }

    pub async fn drain(&self) {
        self.writes.drain().await;
    }

    pub fn list(&self) -> Vec<RemoteExecutorConfig> {
        self.state.borrow().executors.clone()
    }

    pub fn is_durable(&self, id: &str) -> bool {
        !matches!(&self.state.borrow().uncertain, Some(Change::ExecutorRecord(key)) if key == id)
    }

    fn require_proxy_target(&self, id: &str) -> Result<()> {
        if matches!(&self.state.borrow().uncertain, Some(Change::AgentProxies(key)) if key == id) {
            return Err(unavailable().into());
        }
        if id != LOCAL_EXECUTOR_ID {
            self.require_index(id)?;
        }
        Ok(())
    }

    pub fn agent_proxies(&self, id: &str) -> Result<BTreeMap<String, ProviderProxyPolicy>> {
        self.require_proxy_target(id)?;
        Ok(self
            .state
            .borrow()
            .agent_proxies
            .get(id)
            .cloned()
            .unwrap_or_default())
    }

    pub fn agent_proxy(&self, executor_id: &str, agent_id: &str) -> Result<ProviderProxyPolicy> {
        self.require_proxy_target(executor_id)?;
        Ok(self
            .state
            .borrow()
            .agent_proxies
            .get(executor_id)
            .and_then(|agents| agents.get(agent_id))
            .cloned()
            .unwrap_or_default())
    }

    pub async fn set_agent_proxy(
        self: &Rc<Self>,
        id: String,
        agent: String,
        expected: ProviderProxyPolicy,
        proxy: ProviderProxyPolicy,
        notify: Rc<dyn Fn() -> std::result::Result<(), BoxError>>,
    ) -> Result<BTreeMap<String, ProviderProxyPolicy>> {
        self.serialized(move |store| async move {
            if !PROXY_AGENT_IDS.contains(&agent.as_str()) {
                return Err(DomainError::new_validation("Invalid agentId").into());
            }
            if store.agent_proxy(&id, &agent)? != expected {
                return Err(DomainError::new(
                    ErrorCode::API_PROVIDER_CONFIGURATION_CHANGED,
                    "Agent proxy changed. Reload before saving.",
                    409,
                    false,
                )
                .into());
            }
            if expected == proxy {
                return store.agent_proxies(&id);
            }
            let mut candidate = store.state.borrow().clone();
            let by_agent = candidate.agent_proxies.entry(id.clone()).or_default();
            if proxy == ProviderProxyPolicy::Inherit {
                by_agent.remove(&agent);
            } else {
                by_agent.insert(agent, proxy);
            }
            let snapshot = by_agent.clone();
            if snapshot.is_empty() {
                candidate.agent_proxies.remove(&id);
            }
            store.save(candidate, Change::AgentProxies(id)).await?;
            notify()?;
            Ok(snapshot)
        })
        .await
    }

    pub fn get(&self, id: &str) -> Option<RemoteExecutorConfig> {
        self.state
            .borrow()
            .executors
            .iter()
            .find(|executor| executor.id == id)
            .cloned()
    }

    pub fn require(&self, id: &str) -> Result<RemoteExecutorConfig> {
        let index = self.require_index(id)?;
        Ok(self.state.borrow().executors[index].clone())
    }

    fn require_index(&self, id: &str) -> Result<usize> {
        if !self.is_durable(id) {
            return Err(unavailable().into());
        }
        self.state
            .borrow()
            .executors
            .iter()
            .position(|executor| executor.id == id)
            .ok_or_else(|| {
                DomainError::new(
                    ErrorCode::EXECUTOR_NOT_FOUND,
                    "Executor not found",
                    404,
                    false,
                )
                .into()
            })
    }

    pub fn browser_connection(&self, id: &str) -> Result<BrowserExecutorConnection> {
        Ok(without_secret(&self.require(id)?))
    }

    pub fn connection(&self, id: &str, public_base: Option<&str>) -> Result<ExecutorConnection> {
        let executor = self.require(id)?;
        Ok(ExecutorConnection {
            connection_url: resolve_connection_url(&executor, public_base)?,
            no_tls: executor.no_tls,
            allow_unverified_tls: executor.allow_unverified_tls,
        })
    }

    pub async fn create(
        self: &Rc<Self>,
        raw: Value,
        public_base: Option<ExecutorPublicBase>,
    ) -> Result<RemoteExecutorConfig> {
        self.create_with_defaults(raw, public_base, None).await
    }

    pub async fn create_with_defaults(
        self: &Rc<Self>,
        raw: Value,
        public_base: Option<ExecutorPublicBase>,
        initial: Option<garcon_contract::script_permissions::WorkspaceScriptPolicySnapshot>,
    ) -> Result<RemoteExecutorConfig> {
        self.serialized(move |store| async move {
            let request = parse_create_executor_request(&raw)
                .ok_or_else(|| DomainError::new_validation("Invalid executor configuration"))?;
            store.assert_label_available(&request.label, None)?;
            let id = (store.executor_id)();
            let no_tls = request.no_tls.unwrap_or_default();
            let (connection, secret, allow_unverified_tls) = match request.target {
                ExecutorConnectionTarget::ExecutorConnects { advertised_url } => {
                    let address = advertised_url
                        .map(|url| validate_socket(&url.replace("{executorId}", &id), no_tls))
                        .transpose()?;
                    let onboarding = public_base
                        .as_ref()
                        .and_then(ExecutorPublicBase::onboarding)
                        .filter(|_| address.is_none())
                        .map(str::to_owned);
                    (
                        RemoteExecutorConnection::ExecutorConnects {
                            advertised_url: address,
                            public_base: onboarding,
                        },
                        (store.executor_secret)()?,
                        false,
                    )
                }
                ExecutorConnectionTarget::ControllerConnects { connection_url } => {
                    let parsed = parse_connection_url_or_400(&connection_url)?;
                    let allow = parsed.socket_url.starts_with("wss:")
                        && request.allow_unverified_tls == Some(true);
                    let target_url = validate_socket(&parsed.socket_url, no_tls)?;
                    (
                        RemoteExecutorConnection::ControllerConnects { target_url },
                        parsed.secret,
                        allow,
                    )
                }
            };
            let executor = RemoteExecutorConfig {
                id,
                label: request.label,
                enabled: true,
                no_tls,
                allow_controller_cli: request.allow_controller_cli.unwrap_or_default(),
                cli_permissions: match (&initial, request.allow_controller_cli) {
                    (Some(policy), None) => CliPermissions::from_defaults(&policy.initial_cli),
                    (_, allowed) => CliPermissions::from_legacy(allowed.unwrap_or_default()),
                },
                script: initial
                    .as_ref()
                    .map(|policy| policy.initial_script.clone())
                    .unwrap_or_default(),
                script_policy_revision: uuid::Uuid::new_v4().to_string(),
                connection_revision: uuid::Uuid::new_v4().to_string(),
                explicit_script_policy: initial.is_some(),
                allow_executor_management: request.allow_executor_management.unwrap_or_default(),
                connection,
                secret,
                allow_unverified_tls,
                created_here: true,
            };
            resolve_connection_url(
                &executor,
                public_base.as_ref().map(ExecutorPublicBase::as_str),
            )?;
            let mut candidate = store.state.borrow().clone();
            candidate.executors.push(executor.clone());
            store
                .save(candidate, Change::ExecutorRecord(executor.id.clone()))
                .await?;
            Ok(executor)
        })
        .await
    }

    pub async fn update(
        self: &Rc<Self>,
        id: String,
        raw: Value,
        assert_allowed: Option<AssertExecutorUpdate>,
    ) -> Result<RemoteExecutorConfig> {
        self.update_with_public_base(id, raw, None, assert_allowed)
            .await
    }

    pub async fn update_with_public_base(
        self: &Rc<Self>,
        id: String,
        raw: Value,
        mut public_base: Option<DerivedPublicBase>,
        assert_allowed: Option<AssertExecutorUpdate>,
    ) -> Result<RemoteExecutorConfig> {
        self.serialized(move |store| async move {
            let request = parse_update_executor_request(&raw).ok_or_else(|| DomainError::new_validation("Invalid executor update"))?;
            let index = store.require_index(&id)?;
            let mut candidate = store.state.borrow().clone();
            let previous = &candidate.executors[index];
            let mut executor = previous.clone();
            if let Some(label) = request.label {
                if label != trim(&previous.label) { store.assert_label_available(&label, Some(&id))?; }
                executor.label = label;
            }
            if let Some(enabled) = request.enabled { executor.enabled = enabled; }
            if previous.explicit_script_policy && (request.allow_controller_cli.is_some() || request.allow_executor_management.is_some()) {
                return Err(DomainError::new(
                    ErrorCode::SCRIPT_POLICY_CHANGED, "Use the browser CLI policy editor to change executor permissions", 409, false,
                ).into());
            }
            if let Some(allowed) = request.allow_controller_cli {
                executor.allow_controller_cli = allowed;
                executor.cli_permissions = CliPermissions::from_legacy(allowed);
            }
            if let Some(allowed) = request.allow_executor_management { executor.allow_executor_management = allowed; }
            if let Some(change) = request.connection {
                if change.expected_revision.as_ref().is_some_and(|expected| *expected != previous.connection_revision) {
                    return Err(DomainError::new(
                        ErrorCode::EXECUTOR_CONNECTION_CHANGED,
                        "The executor connection changed since it was loaded, so nothing was saved. Reload it and try again.", 409, false,
                    ).into());
                }
                let converting = change.direction != previous.connection.direction();
                let parsed = change.connection_url.as_deref().map(parse_connection_url_or_400).transpose()?;
                let kept = if converting { None } else { previous.connection.address() };
                let address = parsed.as_ref().map(|value| value.socket_url.as_str()).or(kept)
                    .map(|value| validate_socket(value, change.no_tls)).transpose()?;
                let derived = match (converting, change.direction, &address) {
                    (true, ExecutorDirection::ExecutorConnects, None) => Some(
                        change.expected_revision
                            .and_then(|_| public_base.take())
                            .ok_or_else(|| DomainError::new_validation("Changing connection direction requires a connection URL"))?
                            .map_err(StoreError::from)?,
                    ),
                    _ => None,
                };
                executor.connection = match change.direction {
                    ExecutorDirection::ExecutorConnects => RemoteExecutorConnection::ExecutorConnects {
                        public_base: match &previous.connection {
                            RemoteExecutorConnection::ExecutorConnects { public_base, .. } => public_base.clone(),
                            RemoteExecutorConnection::ControllerConnects { .. } => {
                                derived.as_ref().and_then(ExecutorPublicBase::onboarding).map(str::to_owned)
                            }
                        },
                        advertised_url: address,
                    },
                    ExecutorDirection::ControllerConnects => RemoteExecutorConnection::ControllerConnects {
                        target_url: address.ok_or_else(|| DomainError::new_validation("Changing connection direction requires a connection URL"))?,
                    },
                };
                if let Some(parsed) = parsed { executor.secret = parsed.secret; }
                executor.no_tls = change.no_tls;
                executor.allow_unverified_tls = change.allow_unverified_tls == Some(true)
                    && matches!(&executor.connection, RemoteExecutorConnection::ControllerConnects { target_url } if target_url.starts_with("wss:"));
                resolve_connection_url(&executor, derived.as_ref().map(ExecutorPublicBase::as_str))?;
                if changes_connection(previous, &executor) {
                    executor.connection_revision = uuid::Uuid::new_v4().to_string();
                }
            }
            let onboarding = public_base.and_then(std::result::Result::ok)
                .and_then(|base| base.onboarding().map(str::to_owned))
                .filter(|base| resolve_connection_url(&executor, Some(base)).is_ok());
            if let RemoteExecutorConnection::ExecutorConnects { advertised_url: None, public_base: recorded @ None } = &mut executor.connection {
                *recorded = onboarding;
            }
            if let Some(guard) = assert_allowed { guard(previous, &executor)?; }
            if executor.cli_permissions != previous.cli_permissions
                || executor.allow_controller_cli != previous.allow_controller_cli
                || executor.allow_executor_management != previous.allow_executor_management
            {
                executor.script_policy_revision = uuid::Uuid::new_v4().to_string();
            }
            candidate.executors[index] = executor.clone();
            store.save(candidate, Change::ExecutorRecord(id)).await?;
            Ok(executor)
        }).await
    }

    pub async fn set_script_policy(
        self: &Rc<Self>,
        id: String,
        request: SetExecutorScriptPermissionsRequest,
    ) -> Result<ExecutorScriptPolicySnapshot> {
        self.serialized(move |store| async move {
            let index = store.require_index(&id)?;
            let mut candidate = store.state.borrow().clone();
            let executor = &mut candidate.executors[index];
            if executor.script_policy_revision != request.policy_revision {
                return Err(DomainError::new(
                    ErrorCode::SCRIPT_POLICY_CHANGED,
                    "Executor script policy changed",
                    409,
                    false,
                )
                .into());
            }
            if !request.cli_permissions.is_complete() {
                return Err(DomainError::new_validation("Specify each CLI permission").into());
            }
            executor.script = request.script;
            executor.cli_permissions = request.cli_permissions;
            executor.allow_executor_management = request.allow_executor_management;
            executor.allow_controller_cli = false;
            executor.explicit_script_policy = true;
            executor.script_policy_revision = uuid::Uuid::new_v4().to_string();
            let executor = executor.clone();
            store.save(candidate, Change::ExecutorRecord(id)).await?;
            Ok(executor.into_script_policy())
        })
        .await
    }

    pub async fn remove(self: &Rc<Self>, id: String) -> Result<()> {
        self.serialized(move |store| async move {
            let index = store.require_index(&id)?;
            let mut candidate = store.state.borrow().clone();
            candidate.executors.remove(index);
            candidate.agent_proxies.remove(&id);
            store.save(candidate, Change::ExecutorRecord(id)).await
        })
        .await
    }

    async fn serialized<T, F, Fut>(self: &Rc<Self>, operation: F) -> Result<T>
    where
        T: 'static,
        F: FnOnce(Rc<Self>) -> Fut + 'static,
        Fut: Future<Output = Result<T>> + 'static,
    {
        let store = self.clone();
        self.writes
            .run(async move {
                store
                    .persistence
                    .run_exclusive(&store.lock, WRITE_LOCK, || async {
                        if store.state.borrow().uncertain.is_some() {
                            return Err(unavailable().into());
                        }
                        operation(store.clone()).await
                    })
                    .await?
            })
            .await
    }

    fn assert_label_available(&self, label: &str, id: Option<&str>) -> Result<()> {
        let normalized = trim(label).to_lowercase();
        if normalized == LOCAL_EXECUTOR_LABEL.to_lowercase() {
            return Err(DomainError::new_validation(
                "The label \"Local\" is reserved for the local executor",
            )
            .into());
        }
        if self.state.borrow().executors.iter().any(|executor| {
            id != Some(executor.id.as_str()) && trim(&executor.label).to_lowercase() == normalized
        }) {
            return Err(DomainError::new_validation(
                "An executor with this label already exists (case-insensitive)",
            )
            .into());
        }
        Ok(())
    }

    async fn save(&self, mut candidate: State, change: Change) -> Result<()> {
        assert_unique_executors(&candidate.executors)?;
        let snapshot = StoredConfig {
            version: 1,
            executors: &candidate.executors,
            agent_proxies: &candidate.agent_proxies,
        };
        if let Err(failure) = self.writer.write_json(&self.path, &snapshot).await {
            if failure.renamed {
                candidate.uncertain = Some(change);
                self.state.replace(candidate);
            }
            return Err(failure.cause.into());
        }
        self.state.replace(candidate);
        Ok(())
    }
}

fn unavailable() -> DomainError {
    DomainError::new(
        ErrorCode::EXECUTOR_UNAVAILABLE,
        "Executor configuration durability is unknown. Restart the controller before changing executors.",
        503,
        false,
    )
}

fn parse_connection_url_or_400(value: &str) -> std::result::Result<ConnectionUrl, DomainError> {
    parse_connection_url(value).map_err(|error| DomainError::new_validation(error.to_string()))
}

fn validate_socket(url: &str, no_tls: bool) -> std::result::Result<String, DomainError> {
    validate_executor_socket_url(
        url,
        ExecutorSocketUrlOptions {
            no_tls,
            allow_placeholder: false,
        },
    )
    .map_err(|error| DomainError::new_validation(error.to_string()))
}

fn changes_connection(previous: &RemoteExecutorConfig, next: &RemoteExecutorConfig) -> bool {
    next.secret != previous.secret
        || next.connection.direction() != previous.connection.direction()
        || next.connection.address() != previous.connection.address()
        || next.no_tls != previous.no_tls
        || next.allow_unverified_tls != previous.allow_unverified_tls
}

fn without_secret(executor: &RemoteExecutorConfig) -> BrowserExecutorConnection {
    let (direction, target_url) = match &executor.connection {
        RemoteExecutorConnection::ExecutorConnects { .. } => {
            (ExecutorDirection::ExecutorConnects, None)
        }
        RemoteExecutorConnection::ControllerConnects { target_url } => (
            ExecutorDirection::ControllerConnects,
            Some(target_url.clone()),
        ),
    };
    BrowserExecutorConnection {
        revision: executor.connection_revision.clone(),
        direction,
        target_url,
        no_tls: executor.no_tls,
        allow_unverified_tls: executor.allow_unverified_tls,
    }
}

fn resolve_connection_url(
    executor: &RemoteExecutorConfig,
    public_base: Option<&str>,
) -> Result<String> {
    let advertised;
    let address = match (
        executor.connection.address(),
        public_base.filter(|base| !base.is_empty()),
    ) {
        (Some(address), _) => address,
        (None, None) => return Ok(String::new()),
        (None, Some(base)) => {
            advertised = executor_public_url(base, &executor.id)?;
            advertised.as_str()
        }
    };
    let url = executor_connection_url(address, &executor.secret)?;
    if utf16::len(&url) > 4096 {
        return Err(DomainError::new_validation(
            "Executor connection URL exceeds 4096 characters after address expansion",
        )
        .into());
    }
    Ok(url)
}

fn normalize_snapshot(value: &Value) -> Result<State> {
    let entries = value["executors"]
        .as_array()
        .filter(|_| value["version"].as_f64() == Some(1.0))
        .ok_or("Invalid executor configuration")?;
    let executors: Vec<_> = entries
        .iter()
        .map(parse_stored_executor)
        .collect::<Result<_>>()?;
    assert_unique_executors(&executors)?;
    let invalid = "Invalid agentProxies";
    let mut agent_proxies: AgentProxies = value
        .get("agentProxies")
        .map(AgentProxies::deserialize)
        .transpose()
        .map_err(|_| invalid)?
        .unwrap_or_default();
    for (id, agents) in &mut agent_proxies {
        if (id != LOCAL_EXECUTOR_ID && !executors.iter().any(|entry| &entry.id == id))
            || agents
                .keys()
                .any(|agent| !PROXY_AGENT_IDS.contains(&agent.as_str()))
        {
            return Err(invalid.into());
        }
        agents.retain(|_, policy| *policy != ProviderProxyPolicy::Inherit);
    }
    agent_proxies.retain(|_, agents| !agents.is_empty());
    Ok(State {
        executors,
        agent_proxies,
        uncertain: None,
    })
}

fn stored_cli_permissions(raw: &Value) -> CliPermissions {
    if raw["mode"] != "custom" {
        return CliPermissions::deserialize(raw).unwrap_or_default();
    }
    let mut custom = raw.clone();
    if let Some(rules) = custom.get_mut("rules").and_then(Value::as_object_mut) {
        rules.retain(|_, choice| choice.as_str() != Some("global"));
    }
    let Ok(policy) = CliPermissions::deserialize(custom) else {
        return CliPermissions::default();
    };
    let resolved = policy.resolve(&CliDefaults::default(), false);
    CliPermissions::from_defaults(&CliDefaults {
        rules: resolved.rules,
        scope: resolved.scope,
    })
}

fn parse_stored_executor(value: &Value) -> Result<RemoteExecutorConfig> {
    if value.get("allowInsecureDevelopment").is_some() {
        return Err(ExecutorConfigUpgradeError { message: "Executor configuration uses retired allowInsecureDevelopment; rename it to noTls, preserving its boolean value.".into(), cause: None }.into());
    }
    let invalid = "Invalid executor configuration";
    let id = value["id"]
        .as_str()
        .filter(|_| is_remote_executor_id(&value["id"]))
        .ok_or(invalid)?;
    let label = value["label"]
        .as_str()
        .filter(|label| !trim(label).is_empty() && utf16::len(label) <= 100)
        .ok_or(invalid)?;
    let enabled = value["enabled"].as_bool().ok_or(invalid)?;
    let secret = value["secret"]
        .as_str()
        .filter(|_| is_executor_secret(&value["secret"]))
        .ok_or(invalid)?;
    let no_tls = value["noTls"].as_bool().ok_or(invalid)?;
    let boolean = |field| -> Result<bool> {
        value.get(field).map_or(Ok(false), |value| {
            value.as_bool().ok_or_else(|| invalid.into())
        })
    };
    let explicit_script_policy = ["cliPermissions", "script", "scriptLimits"]
        .iter()
        .any(|key| value.get(*key).is_some());
    let allow_controller_cli =
        !explicit_script_policy && value["allowControllerCli"].as_bool().unwrap_or(false);
    let cli_permissions = value.get("cliPermissions").map_or_else(
        || CliPermissions::from_legacy(allow_controller_cli),
        stored_cli_permissions,
    );
    let script = match value.get("script") {
        Some(raw) => crate::stored_script_rules(raw),
        None => ExecutorScriptRules::default(),
    };
    let allow_executor_management = value["allowExecutorManagement"].as_bool().unwrap_or(false);
    let allow_unverified_tls = boolean("allowUnverifiedTls")?;
    let stored = value["connection"].as_object().ok_or(invalid)?;
    let invalid_connection =
        || -> StoreError { "Invalid executor connection configuration".into() };
    let connection = match stored.get("kind").and_then(Value::as_str) {
        Some("executor-connects") => {
            let address = match stored.get("advertisedUrl") {
                Some(Value::Null) => None,
                Some(Value::String(address)) => Some(validate_socket(address, no_tls)?),
                _ => return Err(invalid_connection()),
            };
            if allow_unverified_tls {
                return Err(invalid_connection());
            }
            let public_base = match stored.get("publicBase") {
                None | Some(Value::Null) => None,
                Some(Value::String(base)) => Some(
                    parse_public_url(base)
                        .map_err(|_| invalid_connection())?
                        .to_string(),
                ),
                _ => return Err(invalid_connection()),
            };
            RemoteExecutorConnection::ExecutorConnects {
                advertised_url: address,
                public_base,
            }
        }
        Some("controller-connects") => RemoteExecutorConnection::ControllerConnects {
            target_url: validate_socket(
                stored
                    .get("targetUrl")
                    .and_then(Value::as_str)
                    .ok_or_else(invalid_connection)?,
                no_tls,
            )?,
        },
        _ => return Err(invalid_connection()),
    };
    let allow_unverified_tls = allow_unverified_tls
        && matches!(&connection, RemoteExecutorConnection::ControllerConnects { target_url } if target_url.starts_with("wss:"));
    Ok(RemoteExecutorConfig {
        id: id.into(),
        label: label.into(),
        enabled,
        secret: secret.into(),
        connection,
        allow_controller_cli,
        cli_permissions,
        script,
        script_policy_revision: uuid::Uuid::new_v4().to_string(),
        connection_revision: uuid::Uuid::new_v4().to_string(),
        explicit_script_policy,
        allow_executor_management,
        no_tls,
        allow_unverified_tls,
        created_here: false,
    })
}

fn assert_unique_executors(executors: &[RemoteExecutorConfig]) -> Result<()> {
    let mut ids = HashSet::new();
    let mut secrets = HashSet::new();
    if executors
        .iter()
        .any(|executor| !ids.insert(&executor.id) || !secrets.insert(&executor.secret))
    {
        return Err(DomainError::new_validation(
            "Executors must have unique IDs and shared secrets",
        )
        .into());
    }
    Ok(())
}

fn describe_open_error(path: &Path, error: ReadJsonStateError) -> StoreError {
    let path = path.display().to_string();
    if let ReadJsonStateError::Corrupt(corrupt) = &error
        && let Some(upgrade) = corrupt
            .source()
            .and_then(|cause| cause.downcast_ref::<ExecutorConfigUpgradeError>())
    {
        let quarantine = corrupt.quarantine_path.as_deref().unwrap_or(&path);
        let message = format!(
            "{upgrade} Update a copy of {quarantine} and restore it to {path} before restarting; keep the original backup."
        );
        let ReadJsonStateError::Corrupt(corrupt) = error else {
            unreachable!();
        };
        return ExecutorConfigUpgradeError {
            message,
            cause: Some(Box::new(corrupt)),
        }
        .into();
    }
    error.into()
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use garcon_interface::domain_error::as_domain_error;
    use serde_json::json;
    use tokio::{sync::Notify, task::LocalSet};

    use garcon_base::json_file_store::AtomicWriteFailure;

    use super::*;

    #[tokio::test]
    async fn legacy_cli_permissions_migrate_without_overriding_dedicated_policy() {
        use ProviderProxyPolicy::{Direct, Inherit};
        LocalSet::new()
            .run_until(async {
                use garcon_contract::script_permissions::{CliDefaults, CliPermissionKey};
                let temp = tempfile::tempdir().unwrap();
                let path = temp.path().to_str().unwrap();
                let store = ExecutorConfigStore::open(path).await.unwrap();
                let remote = store
                    .create(
                        json!({
                            "label":"Synthetic remote", "direction":"executor-connects",
                            "allowControllerCli":true, "allowExecutorManagement":false
                        }),
                        Some(ExecutorPublicBase::Current("https://synthetic.test".into())),
                    )
                    .await
                    .unwrap();
                let id = remote.id;
                let store = ExecutorConfigStore::open(path).await.unwrap();
                let current = store.require(&id).unwrap();
                let full = current
                    .cli_permissions
                    .resolve(&CliDefaults::default(), current.allow_executor_management);
                assert!(full.allows(CliPermissionKey::Execution));
                assert!(!full.allows_management);
                store
                    .set_agent_proxy(id.clone(), "pi".into(), Inherit, Direct, Rc::new(|| Ok(())))
                    .await
                    .unwrap();
                let request = SetExecutorScriptPermissionsRequest {
                    policy_revision: current.script_policy_revision,
                    script: ExecutorScriptRules::preset(
                        garcon_contract::script_permissions::ScriptPreset::ReadOnly,
                    ),
                    cli_permissions: CliPermissions::from_defaults(
                        &serde_json::from_value(json!({"rules":{"chat_metadata":"allow"}}))
                            .unwrap(),
                    ),
                    allow_executor_management: false,
                };
                let granted = store
                    .set_script_policy(id.clone(), request.clone())
                    .await
                    .unwrap();
                assert_ne!(granted.policy_revision, request.policy_revision);
                assert!(store.set_script_policy(id.clone(), request).await.is_err());
                assert!(
                    store
                        .update(id.clone(), json!({"allowControllerCli":true}), None)
                        .await
                        .is_err()
                );
                store
                    .update(
                        id.clone(),
                        json!({"label":"Renamed synthetic remote"}),
                        None,
                    )
                    .await
                    .unwrap();
                assert_eq!(
                    store.require(&id).unwrap().script_policy_revision,
                    granted.policy_revision
                );
                let reopened = ExecutorConfigStore::open(path).await.unwrap();
                assert_eq!(reopened.agent_proxy(&id, "pi").unwrap(), Direct);
                let current = reopened.require(&id).unwrap();
                let scoped = current
                    .cli_permissions
                    .resolve(&CliDefaults::default(), current.allow_executor_management);
                assert!(scoped.allows(CliPermissionKey::ChatMetadata));
                assert!(!scoped.allows(CliPermissionKey::Execution));
                assert!(!scoped.scope.allows(&id, "local"));
                assert!(!current.allow_controller_cli);
            })
            .await;
    }

    #[tokio::test]
    async fn legacy_executor_grant_changes_rotate_policy_revision_but_labels_do_not() {
        LocalSet::new()
            .run_until(async {
                let root = tempfile::tempdir().unwrap();
                let store = ExecutorConfigStore::open(root.path().to_str().unwrap())
                    .await
                    .unwrap();
                let initial = store
                    .create(
                        create("Synthetic executor"),
                        Some(ExecutorPublicBase::Current("https://synthetic.test".into())),
                    )
                    .await
                    .unwrap();
                let renamed = store
                    .update(
                        initial.id.clone(),
                        json!({"label":"Synthetic renamed"}),
                        None,
                    )
                    .await
                    .unwrap();
                assert_eq!(
                    renamed.script_policy_revision,
                    initial.script_policy_revision
                );
                let granted = store
                    .update(initial.id.clone(), json!({"allowControllerCli":true}), None)
                    .await
                    .unwrap();
                assert_ne!(
                    granted.script_policy_revision,
                    renamed.script_policy_revision
                );
                let managed = store
                    .update(
                        initial.id.clone(),
                        json!({"allowExecutorManagement":true}),
                        None,
                    )
                    .await
                    .unwrap();
                assert_ne!(
                    managed.script_policy_revision,
                    granted.script_policy_revision
                );
                let revoked = store
                    .update(initial.id, json!({"allowControllerCli":false}), None)
                    .await
                    .unwrap();
                assert_ne!(
                    revoked.script_policy_revision,
                    managed.script_policy_revision
                );
            })
            .await;
    }

    #[derive(Default)]
    struct FaultWriter {
        disk: JsonFileStore,
        fail: Cell<Option<bool>>,
    }

    #[async_trait::async_trait(?Send)]
    impl<'config> AtomicJsonWriter<StoredConfig<'config>> for FaultWriter {
        async fn write_json(
            &self,
            path: &Path,
            config: &StoredConfig<'config>,
        ) -> std::result::Result<(), AtomicWriteFailure> {
            if let Some(renamed) = self.fail.take() {
                if renamed {
                    self.disk.write_json(path, config).await?;
                }
                return Err(AtomicWriteFailure {
                    renamed,
                    cause: "synthetic disk failure".into(),
                });
            }
            self.disk.write_json(path, config).await
        }
    }

    fn create(label: &str) -> Value {
        json!({"direction":"executor-connects","label":label})
    }

    #[tokio::test]
    async fn secret_generation_failure_does_not_publish_or_write_an_executor() {
        LocalSet::new()
            .run_until(async {
                let root = tempfile::tempdir().unwrap();
                let store = ExecutorConfigStore::open_with(
                    root.path().to_str().unwrap(),
                    Rc::new(JsonFileStore::default()),
                    || uuid::Uuid::new_v4().to_string(),
                    || Err(io::Error::other("synthetic entropy failure")),
                )
                .await
                .unwrap();
                let error: Box<dyn std::error::Error> = store
                    .create(
                        create("Candidate"),
                        Some(ExecutorPublicBase::Current("https://synthetic.test".into())),
                    )
                    .await
                    .err()
                    .expect("credential generation should fail")
                    .into();
                assert_eq!(
                    error.downcast_ref::<io::Error>().unwrap().to_string(),
                    "synthetic entropy failure"
                );
                assert!(store.list().is_empty());
                assert!(!root.path().join("executors.json").exists());
            })
            .await;
    }

    #[tokio::test]
    async fn uncertain_config_fences_only_the_affected_credential_and_every_later_write() {
        LocalSet::new().run_until(async {
            for operation in ["grant", "revoke", "typed-revoke", "enable", "connector", "remove", "create"] {
                let root = tempfile::tempdir().unwrap();
                let workspace = root.path().to_str().unwrap();
                let writer = Rc::new(FaultWriter::default());
                let store = ExecutorConfigStore::open_with(workspace, writer.clone(), || uuid::Uuid::new_v4().to_string(), create_executor_secret).await.unwrap();
                let affected = store.create(create("Affected"), None).await.unwrap();
                let healthy = store.create(create("Healthy"), None).await.unwrap();
                if operation == "enable" { store.update(affected.id.clone(), json!({"enabled":false}), None).await.unwrap(); }
                if matches!(operation, "revoke" | "typed-revoke") { store.update(affected.id.clone(), json!({"allowControllerCli":true}), None).await.unwrap(); }
                let path = root.path().join("executors.json");
                let before = tokio::fs::read(&path).await.unwrap();
                writer.fail.set(Some(false));
                assert!(store.update(affected.id.clone(), json!({"label":"Definite failure"}), None).await.is_err());
                assert!(store.is_durable(&affected.id));
                assert_eq!(tokio::fs::read(&path).await.unwrap(), before);
                writer.fail.set(Some(true));
                let result = match operation {
                    "create" => store.create(json!({"direction":"executor-connects","label":"Candidate","allowControllerCli":true}), None).await.map(|_| ()),
                    "remove" => store.remove(affected.id.clone()).await,
                    "grant" => store.update(affected.id.clone(), json!({"allowControllerCli":true,"allowExecutorManagement":true}), None).await.map(|_| ()),
                    "revoke" => store.update(affected.id.clone(), json!({"allowControllerCli":false}), None).await.map(|_| ()),
                    "typed-revoke" => store.set_script_policy(affected.id.clone(), SetExecutorScriptPermissionsRequest {
                        policy_revision: store.require(&affected.id).unwrap().script_policy_revision,
                        script: ExecutorScriptRules::preset(garcon_contract::script_permissions::ScriptPreset::ReadOnly),
                        cli_permissions: CliPermissions::default(),
                        allow_executor_management: false,
                    }).await.map(|_| ()),
                    "enable" => store.update(affected.id.clone(), json!({"enabled":true}), None).await.map(|_| ()),
                    _ => store.update(affected.id.clone(), json!({"connection":{"direction":"executor-connects","noTls":true}}), None).await.map(|_| ()),
                };
                assert!(result.is_err());
                let fenced = if operation == "create" { store.list().last().unwrap().id.clone() } else { affected.id };
                assert!(!store.is_durable(&fenced));
                assert!(store.agent_proxy(&fenced, "pi").is_err());
                let error: Box<dyn std::error::Error> = store.connection(&fenced, Some("https://synthetic.test")).unwrap_err().into();
                assert_eq!(as_domain_error(error.as_ref()).unwrap().code, ErrorCode::EXECUTOR_UNAVAILABLE);
                assert_eq!(store.require(&healthy.id).unwrap().label, "Healthy");
                let persisted = tokio::fs::read(&path).await.unwrap();
                for error in [
                    store.update(healthy.id.clone(), json!({"label":"Changed"}), None).await.err().unwrap(),
                    store.create(create("New"), None).await.err().unwrap(),
                    store.remove(healthy.id.clone()).await.err().unwrap(),
                ].map(Box::<dyn std::error::Error>::from) { assert_eq!(as_domain_error(error.as_ref()).unwrap().code, ErrorCode::EXECUTOR_UNAVAILABLE); }
                assert_eq!(tokio::fs::read(&path).await.unwrap(), persisted);
                let reopened = ExecutorConfigStore::open(workspace).await.unwrap();
                assert!(reopened.is_durable(&fenced));
                if operation == "typed-revoke" {
                    assert_eq!(reopened.require(&fenced).unwrap().cli_permissions, CliPermissions::default());
                }
                assert_eq!(serde_json::to_value(reopened.list()).unwrap(), serde_json::to_value(store.list()).unwrap());
            }
        }).await;
    }

    #[derive(Default)]
    struct StagedWriter {
        disk: JsonFileStore,
        started: Notify,
        release: Notify,
        held: Cell<bool>,
    }

    #[async_trait::async_trait(?Send)]
    impl<'config> AtomicJsonWriter<StoredConfig<'config>> for StagedWriter {
        async fn write_json(
            &self,
            path: &Path,
            config: &StoredConfig<'config>,
        ) -> std::result::Result<(), AtomicWriteFailure> {
            if !self.held.replace(true) {
                self.started.notify_one();
                self.release.notified().await;
            }
            self.disk.write_json(path, config).await
        }
    }

    #[tokio::test]
    async fn new_executors_copy_initial_permissions_once() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let root = tempfile::tempdir().unwrap();
                let path = root.path().to_str().unwrap();
                let settings = crate::settings::SettingsStore::open(path, Default::default())
                    .await
                    .unwrap();
                let mut policy = settings.script_policy().unwrap();
                policy.initial_script = ExecutorScriptRules::preset(
                    garcon_contract::script_permissions::ScriptPreset::Standard,
                );
                policy.initial_cli.scope =
                    garcon_contract::script_permissions::CliTargetScope::AllExecutors;
                let mut saved = settings.set_script_policy(policy).await.unwrap();
                let store = ExecutorConfigStore::open(path).await.unwrap();
                let first = store
                    .create_with_defaults(create("first"), None, Some(saved.clone()))
                    .await
                    .unwrap();
                saved.initial_script = ExecutorScriptRules::preset(
                    garcon_contract::script_permissions::ScriptPreset::ReadOnly,
                );
                saved.initial_cli = CliDefaults::default();
                let next = settings.set_script_policy(saved).await.unwrap();
                let second = store
                    .create_with_defaults(create("second"), None, Some(next))
                    .await
                    .unwrap();
                let store = ExecutorConfigStore::open(path).await.unwrap();
                assert_eq!(
                    store.require(&first.id).unwrap().script,
                    ExecutorScriptRules::preset(
                        garcon_contract::script_permissions::ScriptPreset::Standard
                    )
                );
                let mut request = SetExecutorScriptPermissionsRequest {
                    policy_revision: store.require(&first.id).unwrap().script_policy_revision,
                    script: ExecutorScriptRules::preset(
                        garcon_contract::script_permissions::ScriptPreset::Standard,
                    ),
                    cli_permissions: CliPermissions::from_legacy(true),
                    allow_executor_management: true,
                };
                assert!(
                    store
                        .set_script_policy(second.id.clone(), request.clone())
                        .await
                        .is_err()
                );
                request.policy_revision = store.require(&second.id).unwrap().script_policy_revision;
                request.cli_permissions =
                    serde_json::from_value(json!({"mode":"custom","rules":{"execution":"allow"}}))
                        .unwrap();
                assert!(
                    store
                        .set_script_policy(second.id.clone(), request)
                        .await
                        .is_err()
                );
                let unchanged = store.require(&second.id).unwrap();
                assert_eq!(unchanged.script, second.script);
                assert_eq!(unchanged.cli_permissions, second.cli_permissions);
                assert!(!unchanged.allow_executor_management);
                assert_ne!(first.cli_permissions, second.cli_permissions);
                assert_eq!(
                    second.script,
                    ExecutorScriptRules::preset(
                        garcon_contract::script_permissions::ScriptPreset::ReadOnly
                    )
                );
            })
            .await;
    }

    #[tokio::test(flavor = "current_thread")]
    async fn cancelling_a_caller_does_not_release_the_config_write_lock() {
        LocalSet::new()
            .run_until(async {
                let root = tempfile::tempdir().unwrap();
                let writer = Rc::new(StagedWriter::default());
                let store = ExecutorConfigStore::open_with(
                    root.path().to_str().unwrap(),
                    writer.clone(),
                    || uuid::Uuid::new_v4().to_string(),
                    create_executor_secret,
                )
                .await
                .unwrap();
                let caller = tokio::task::spawn_local({
                    let store = store.clone();
                    async move { store.create(create("Cancelled caller"), None).await }
                });
                writer.started.notified().await;
                caller.abort();
                assert!(caller.await.is_err());
                let next = tokio::task::spawn_local({
                    let store = store.clone();
                    async move { store.create(create("Second caller"), None).await }
                });
                tokio::task::yield_now().await;
                assert!(store.list().is_empty());
                writer.release.notify_one();
                next.await.unwrap().unwrap();
                store.drain().await;
                assert_eq!(
                    store
                        .list()
                        .into_iter()
                        .map(|entry| entry.label)
                        .collect::<Vec<_>>(),
                    ["Cancelled caller", "Second caller"]
                );
            })
            .await;
    }

    #[tokio::test]
    async fn proxy_failures_fence_only_uncertain_settings() {
        use ProviderProxyPolicy::{Direct, Inherit};
        LocalSet::new()
            .run_until(async {
                for local in [true, false] {
                    let root = tempfile::tempdir().unwrap();
                    let writer = Rc::new(FaultWriter::default());
                    let store = ExecutorConfigStore::open_with(
                        root.path(),
                        writer.clone(),
                        || uuid::Uuid::new_v4().to_string(),
                        create_executor_secret,
                    )
                    .await
                    .unwrap();
                    let remote = store.create(create("Remote"), None).await.unwrap();
                    let id = if local { "local" } else { remote.id.as_str() };
                    for renamed in [false, true] {
                        writer.fail.set(Some(renamed));
                        assert!(
                            store
                                .set_agent_proxy(
                                    id.into(),
                                    "pi".into(),
                                    Inherit,
                                    Direct,
                                    Rc::new(|| panic!("failed write notified"))
                                )
                                .await
                                .is_err()
                        );
                        if !renamed {
                            assert_eq!(store.agent_proxy(id, "pi").unwrap(), Inherit);
                        }
                    }
                    assert!(store.agent_proxy(id, "pi").is_err());
                    assert!(store.is_durable(id));
                    assert_eq!(store.require(&remote.id).unwrap().secret, remote.secret);
                    assert!(
                        store
                            .connection(&remote.id, Some("https://synthetic.test"))
                            .is_ok()
                    );
                    assert!(
                        store
                            .agent_proxies(if local { &remote.id } else { "local" })
                            .is_ok()
                    );
                    assert!(store.remove(remote.id.clone()).await.is_err());
                    let reopened = ExecutorConfigStore::open(root.path()).await.unwrap();
                    assert_eq!(reopened.agent_proxy(id, "pi").unwrap(), Direct);
                }
            })
            .await;
    }

    #[tokio::test]
    async fn sparse_proxy_edits_survive_record_changes_and_prune_on_removal() {
        use ProviderProxyPolicy::{Direct, Inherit};
        LocalSet::new()
            .run_until(async {
                let root = tempfile::tempdir().unwrap();
                let store = ExecutorConfigStore::open(root.path()).await.unwrap();
                let set = |id: String, agent: &str| {
                    store.set_agent_proxy(id, agent.into(), Inherit, Direct, Rc::new(|| Ok(())))
                };
                set("local".into(), "pi").await.unwrap();
                let id = store.create(create("Remote"), None).await.unwrap().id;
                let (one, two) = tokio::join!(set(id.clone(), "codex"), set(id.clone(), "claude"));
                one.unwrap();
                two.unwrap();
                store
                    .update(id.clone(), json!({"enabled":false}), None)
                    .await
                    .unwrap();
                let reopened = ExecutorConfigStore::open(root.path()).await.unwrap();
                assert_eq!(reopened.agent_proxies(&id).unwrap().len(), 2);
                assert_eq!(reopened.agent_proxy(&id, "shell").unwrap(), Inherit);
                reopened.remove(id.clone()).await.unwrap();
                assert!(
                    reopened
                        .set_agent_proxy(id, "pi".into(), Inherit, Direct, Rc::new(|| Ok(())))
                        .await
                        .is_err()
                );
                reopened
                    .set_agent_proxy(
                        "local".into(),
                        "pi".into(),
                        Direct,
                        Inherit,
                        Rc::new(|| Ok(())),
                    )
                    .await
                    .unwrap();
                let raw: Value =
                    garcon_js::json::from_slice(&tokio::fs::read(&reopened.path).await.unwrap())
                        .unwrap();
                assert_eq!(raw, json!({"version":1,"executors":[]}));
            })
            .await;
    }

    #[test]
    fn rejects_invalid_stored_proxy_maps() {
        for proxies in [
            Value::Null,
            json!({"local":{"shell":{"mode":"inherit"}}}),
            json!({"missing":{}}),
            json!({"local":{"pi":null}}),
            json!({"local":{"pi":["direct"]}}),
        ] {
            assert!(
                normalize_snapshot(&json!({"version":1,"executors":[],"agentProxies":proxies}))
                    .is_err()
            );
        }
    }

    #[tokio::test]
    async fn disconnected_proxy_editor_still_invalidates_after_commit() {
        LocalSet::new()
            .run_until(async {
                let root = tempfile::tempdir().unwrap();
                let writer = Rc::new(StagedWriter::default());
                let store = ExecutorConfigStore::open_with(
                    root.path(),
                    writer.clone(),
                    || uuid::Uuid::new_v4().to_string(),
                    create_executor_secret,
                )
                .await
                .unwrap();
                let notified = Rc::new(Cell::new(false));
                let caller = tokio::task::spawn_local({
                    let store = store.clone();
                    let notified = notified.clone();
                    async move {
                        store
                            .set_agent_proxy(
                                "local".into(),
                                "codex".into(),
                                ProviderProxyPolicy::Inherit,
                                ProviderProxyPolicy::Direct,
                                Rc::new(move || {
                                    notified.set(true);
                                    Ok(())
                                }),
                            )
                            .await
                    }
                });
                writer.started.notified().await;
                caller.abort();
                assert!(caller.await.is_err());
                assert!(!notified.get());
                writer.release.notify_one();
                store.drain().await;
                assert!(notified.get());
                assert_eq!(
                    store.agent_proxy("local", "codex").unwrap(),
                    ProviderProxyPolicy::Direct
                );
            })
            .await;
    }
}
