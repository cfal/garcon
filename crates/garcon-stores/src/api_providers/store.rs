use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::future::Future;
use std::io;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use crate::credentials::{
    CommittedOwner, CredentialCandidate, CredentialEdit, CredentialNamespace, CredentialReference,
    CredentialSlot, CredentialStore, OwnerFile,
};
use crate::persistence::{DetachedWrites, Persistence};
use garcon_base::{
    errors::NamedError,
    json_file_store::{JsonFileStore, ReplacementRefusal, StoredContents, StoredJsonWriter},
    keyed_lock::KeyedLock,
    listener_set::ListenerSet,
    log::{Logger, create_logger},
    private_file::assert_single_link,
    reference_retention::ReferenceLease,
    sensitive::SensitiveString,
    subscription::Subscription,
};
use garcon_contract::{
    agents::AgentModelOption,
    api_provider_templates::{ManagedHeaders, api_provider_template},
    api_providers::{
        ApiProtocol, ApiProviderCatalogEntry, ApiProviderEndpointCatalogEntry,
        ApiProviderTemplateId, ModelDiscoveryKind, OpenAiEndpointCapabilities, is_api_provider_id,
        is_api_provider_template_id, label_for_protocol,
    },
    error_codes::ErrorCode,
    provider_proxy::ProviderProxyPolicy,
};
use garcon_interface::domain_error::DomainError;
use garcon_js::{Clock, clock::to_iso_string, json, trim, utf16};
use indexmap::IndexMap;
use serde::{Deserialize, Serialize, Serializer, ser::SerializeStruct};
use serde_json::Value;
use url::Url;

use super::reference_writes::ApiProviderReferenceWrites;
use super::{Listener, Result, js_truthy, publish, revision};

mod legacy;

const WRITE_LOCK: &str = "profiles";
const SNAPSHOT_VERSION: u8 = 3;
use crate::error::StoreError;
use crate::revisioned_catalog::MAX_REVISION;

#[derive(Clone)]
pub struct StoredApiProvider {
    pub id: String,
    pub revision: i64,
    pub label: String,
    pub proxy: ProviderProxyPolicy,
    pub template_id: Option<ApiProviderTemplateId>,
    pub endpoints: Vec<StoredApiProviderEndpoint>,
    pub created_at: String,
    pub updated_at: String,
    created_here: bool,
}

impl Serialize for StoredApiProvider {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        let mut fields = serializer.serialize_struct(
            "StoredApiProvider",
            6 + usize::from(self.proxy != ProviderProxyPolicy::Inherit)
                + usize::from(self.template_id.is_some()),
        )?;
        fields.serialize_field("id", &self.id)?;
        fields.serialize_field("revision", &self.revision)?;
        fields.serialize_field("label", &self.label)?;
        if self.proxy != ProviderProxyPolicy::Inherit {
            fields.serialize_field("proxy", &self.proxy)?;
        }
        if let Some(template) = self.template_id {
            fields.serialize_field("templateId", &template)?;
        }
        if !self.created_here {
            fields.serialize_field("endpoints", &self.endpoints)?;
        }
        fields.serialize_field("createdAt", &self.created_at)?;
        fields.serialize_field("updatedAt", &self.updated_at)?;
        if self.created_here {
            fields.serialize_field("endpoints", &self.endpoints)?;
        }
        fields.end()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StoredHeaderValue {
    Empty,
    Credential(CredentialReference),
}

impl Serialize for StoredHeaderValue {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        match self {
            Self::Empty => {
                let mut fields = serializer.serialize_struct("EmptyHeader", 1)?;
                fields.serialize_field("empty", &true)?;
                fields.end()
            }
            Self::Credential(reference) => reference.serialize(serializer),
        }
    }
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredApiProviderEndpoint {
    pub id: String,
    pub protocol: ApiProtocol,
    pub base_url: String,
    #[serde(rename = "apiKeyCredential", skip_serializing_if = "Option::is_none")]
    pub api_key: Option<CredentialReference>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub capabilities: Option<OpenAiEndpointCapabilities>,
    pub default_model: String,
    pub models: Vec<AgentModelOption>,
    pub supports_images: bool,
    pub model_discovery: ModelDiscoveryKind,
    #[serde(
        rename = "headerCredentials",
        skip_serializing_if = "IndexMap::is_empty"
    )]
    pub private_headers: IndexMap<String, StoredHeaderValue>,
}

impl StoredApiProviderEndpoint {
    pub fn credential_references(&self) -> Vec<&CredentialReference> {
        self.api_key
            .iter()
            .chain(
                self.private_headers
                    .values()
                    .filter_map(|value| match value {
                        StoredHeaderValue::Credential(reference) => Some(reference),
                        StoredHeaderValue::Empty => None,
                    }),
            )
            .collect()
    }

    fn catalog_entry(&self) -> ApiProviderEndpointCatalogEntry {
        ApiProviderEndpointCatalogEntry {
            id: self.id.clone(),
            protocol: self.protocol,
            base_url: self.base_url.clone(),
            capabilities: self.capabilities,
            default_model: self.default_model.clone(),
            models: self.models.clone(),
            supports_images: self.supports_images,
            has_api_key: self.api_key.is_some(),
            configured_header_names: self.private_headers.keys().cloned().collect(),
            model_discovery: Some(self.model_discovery),
        }
    }
}

impl StoredApiProvider {
    pub fn redacted(&self) -> ApiProviderCatalogEntry {
        ApiProviderCatalogEntry {
            id: self.id.clone(),
            revision: self.revision,
            label: self.label.clone(),
            template_id: self.template_id,
            created_at: self.created_at.clone(),
            updated_at: self.updated_at.clone(),
            endpoints: self
                .endpoints
                .iter()
                .map(StoredApiProviderEndpoint::catalog_entry)
                .collect(),
        }
    }

    pub fn public_headers(&self, endpoint: &StoredApiProviderEndpoint) -> IndexMap<String, String> {
        let mut headers = template_headers(endpoint.protocol, self.template_id);
        headers.retain(|name, _| {
            !endpoint
                .private_headers
                .keys()
                .any(|private| private.eq_ignore_ascii_case(name))
        });
        headers
    }
}

pub(super) fn template_headers(
    protocol: ApiProtocol,
    template: Option<ApiProviderTemplateId>,
) -> IndexMap<String, String> {
    let managed = template
        .and_then(|template| api_provider_template(protocol, template))
        .and_then(|template| template.managed_headers);
    match managed {
        Some(ManagedHeaders::Openrouter) => IndexMap::from([
            (
                "HTTP-Referer".into(),
                "https://github.com/cfal/garcon".into(),
            ),
            ("X-OpenRouter-Title".into(), "Garcon".into()),
        ]),
        None => IndexMap::new(),
    }
}

pub struct EndpointSecrets {
    pub api_key: Option<SensitiveString>,
    pub headers: IndexMap<String, SensitiveString>,
}

pub struct CreateApiProviderInput {
    pub proxy: ProviderProxyPolicy,
    pub template_id: ApiProviderTemplateId,
    pub label: String,
    pub protocol: ApiProtocol,
    pub base_url: String,
    pub api_key: Option<SensitiveString>,
    pub capabilities: Option<OpenAiEndpointCapabilities>,
    pub default_model: String,
    pub models: Vec<AgentModelOption>,
    pub supports_images: bool,
    pub model_discovery: ModelDiscoveryKind,
}

#[derive(Default)]
pub struct UpdateApiProviderEndpointInput {
    pub id: Option<String>,
    pub base_url: Option<String>,
    pub api_key: Option<CredentialEdit>,
    pub capabilities: Option<OpenAiEndpointCapabilities>,
    pub default_model: Option<String>,
    pub models: Option<Vec<AgentModelOption>>,
    pub supports_images: Option<bool>,
    pub model_discovery: Option<ModelDiscoveryKind>,
    pub private_headers: Option<PrivateHeadersEdit>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PrivateHeadersEdit {
    Clear,
}

impl UpdateApiProviderEndpointInput {
    pub fn edits_credentials(&self) -> bool {
        matches!(
            self.api_key,
            Some(CredentialEdit::Replace(_) | CredentialEdit::Clear)
        ) || self.private_headers.is_some()
    }

    pub fn replaces_api_key(&self) -> bool {
        matches!(self.api_key, Some(CredentialEdit::Replace(_)))
    }
}

#[derive(Default)]
pub struct UpdateApiProviderInput {
    pub proxy: Option<ProviderProxyPolicy>,
    pub revision: Option<i64>,
    pub label: Option<String>,
    pub endpoint: Option<UpdateApiProviderEndpointInput>,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Snapshot {
    version: u8,
    legacy_provider_ids: Vec<String>,
    api_providers: Vec<StoredApiProvider>,
}

impl Default for Snapshot {
    fn default() -> Self {
        Self {
            version: SNAPSHOT_VERSION,
            legacy_provider_ids: Vec::new(),
            api_providers: Vec::new(),
        }
    }
}

impl Snapshot {
    fn reachable_credentials(&self) -> HashSet<crate::credentials::CredentialGeneration> {
        self.api_providers
            .iter()
            .flat_map(|provider| &provider.endpoints)
            .flat_map(StoredApiProviderEndpoint::credential_references)
            .map(CredentialReference::generation)
            .collect()
    }
}

pub(super) enum LoadedSnapshot {
    Current(Snapshot),
    Legacy(legacy::LegacySnapshot),
}

#[derive(Default)]
enum Replaced {
    #[default]
    Committed,
    Loaded(StoredContents),
    Migrated(StoredContents),
}

#[derive(Default)]
struct Publication {
    candidates: Vec<CredentialCandidate>,
    superseded: Vec<CredentialReference>,
    replaced: Replaced,
}

fn credential_not_saved() -> StoreError {
    DomainError::new(
        ErrorCode::API_PROVIDER_CREDENTIAL_NOT_SAVED,
        "The provider credential could not be saved.",
        503,
        false,
    )
    .into()
}

fn credentials_displaced() -> StoreError {
    DomainError::new(
        ErrorCode::API_PROVIDER_CREDENTIAL_NOT_SAVED,
        "The provider credential directory was moved, replaced or opened to other accounts, so nothing was saved. Restart after checking configuration.",
        503,
        false,
    )
    .into()
}

fn settings_replaced() -> StoreError {
    DomainError::new(
        ErrorCode::API_PROVIDER_CREDENTIAL_NOT_SAVED,
        "Provider settings changed outside Garcon, so nothing was saved. Restart to reload them.",
        503,
        false,
    )
    .into()
}

pub struct ApiProviderStore {
    path: PathBuf,
    clock: Rc<dyn Clock>,
    snapshot: RefCell<Snapshot>,
    unavailable: Cell<bool>,
    lock: KeyedLock,
    persistence: Persistence,
    tasks: DetachedWrites,
    references: Rc<ApiProviderReferenceWrites>,
    listeners: ListenerSet<Listener>,
    writer: Rc<dyn StoredJsonWriter<Snapshot>>,
    credentials: Rc<CredentialStore>,
    logger: Rc<dyn Logger>,
}

impl ApiProviderStore {
    pub fn persistence(&self) -> Persistence {
        self.persistence.clone()
    }

    pub async fn open(config_dir: impl AsRef<Path>, clock: Rc<dyn Clock>) -> Result<Rc<Self>> {
        Self::open_with_writer(config_dir, clock, Rc::new(JsonFileStore::default())).await
    }

    pub(super) async fn open_with_writer(
        config_dir: impl AsRef<Path>,
        clock: Rc<dyn Clock>,
        writer: Rc<dyn StoredJsonWriter<Snapshot>>,
    ) -> Result<Rc<Self>> {
        let config_dir = config_dir.as_ref();
        tokio::fs::create_dir_all(config_dir).await?;
        let credentials =
            CredentialStore::open(config_dir, CredentialNamespace::ApiProviders).await?;
        Self::open_with(config_dir, clock, writer, credentials).await
    }

    pub(super) async fn open_with(
        config_dir: impl AsRef<Path>,
        clock: Rc<dyn Clock>,
        writer: Rc<dyn StoredJsonWriter<Snapshot>>,
        credentials: Rc<CredentialStore>,
    ) -> Result<Rc<Self>> {
        let config_dir = config_dir.as_ref();
        let path = config_dir.join(garcon_base::private_file::PROVIDER_SETTINGS_FILE);
        tokio::fs::create_dir_all(config_dir).await?;
        let loaded = credentials
            .load_owner(&path, &Snapshot::default(), async || {
                Ok(JsonFileStore::default()
                    .read_regular_json_state_file(
                        &path,
                        || None,
                        |raw, contents| Ok(Some((normalize_snapshot(&raw, &*clock)?, contents))),
                    )
                    .await?)
            })
            .await?;
        let store = Rc::new(Self {
            path,
            clock,
            snapshot: RefCell::new(Snapshot::default()),
            unavailable: Cell::new(false),
            lock: KeyedLock::new(),
            persistence: Persistence::default(),
            tasks: DetachedWrites::new(),
            references: Rc::new(ApiProviderReferenceWrites::default()),
            listeners: ListenerSet::default(),
            writer,
            credentials,
            logger: Rc::new(create_logger("api-providers")),
        });
        let (loaded, contents) = match loaded {
            OwnerFile::Initialized => return Ok(store),
            OwnerFile::Loaded(loaded, contents) => (loaded, contents),
        };
        let ((snapshot, candidates), replaced) = match loaded {
            LoadedSnapshot::Current(snapshot) => {
                ((snapshot, Vec::new()), Replaced::Loaded(contents))
            }
            LoadedSnapshot::Legacy(legacy) => {
                assert_single_link(&store.path).await?;
                let owner = CommittedOwner::loaded(&store.path, contents);
                (
                    legacy.extract(&store.credentials, &owner).await?,
                    Replaced::Migrated(owner.into_contents()),
                )
            }
        };
        store
            .commit(
                snapshot,
                Publication {
                    candidates,
                    superseded: Vec::new(),
                    replaced,
                },
            )
            .await?;
        let reachable = store.snapshot.borrow().reachable_credentials();
        let owner = store.committed_owner()?;
        if let Err(error) = store.credentials.sweep(&owner, &reachable).await {
            store.logger.warn(&format!(
                "Unreachable provider credentials remain until the next startup: {}",
                error.kind()
            ));
        }
        drop(owner);
        Ok(store)
    }

    pub async fn drain(&self) {
        self.tasks.drain().await;
    }

    pub fn on_changed(&self, listener: Rc<Listener>) -> Subscription {
        self.listeners.subscribe_unique(listener)
    }

    pub fn legacy_provider_ids(&self) -> Result<Vec<String>> {
        self.assert_available()?;
        Ok(self.snapshot.borrow().legacy_provider_ids.clone())
    }

    pub fn list(&self) -> Result<Vec<StoredApiProvider>> {
        self.assert_available()?;
        Ok(self.snapshot.borrow().api_providers.clone())
    }

    pub fn redacted_list(&self) -> Result<Vec<ApiProviderCatalogEntry>> {
        self.assert_available()?;
        Ok(self
            .snapshot
            .borrow()
            .api_providers
            .iter()
            .map(StoredApiProvider::redacted)
            .collect())
    }

    pub fn get_api_provider(&self, id: &str) -> Result<Option<StoredApiProvider>> {
        self.assert_available()?;
        Ok(self
            .snapshot
            .borrow()
            .api_providers
            .iter()
            .find(|provider| provider.id == id)
            .cloned())
    }

    pub fn retain_references(&self, next: &[String], current: &[String]) -> Result<ReferenceLease> {
        self.references
            .retain(next, current, |id| Ok(self.get_api_provider(id)?.is_some()))
    }

    pub async fn read_endpoint_api_key(
        &self,
        provider_id: &str,
        endpoint: &StoredApiProviderEndpoint,
    ) -> Result<Option<SensitiveString>> {
        self.assert_available()?;
        let Some(reference) = &endpoint.api_key else {
            return Ok(None);
        };
        let api_key = self
            .credentials
            .read(&api_key_slot(provider_id, &endpoint.id), reference)
            .await
            .map_err(|_| {
                unreadable_credential(
                    "The saved API key could not be read. Replace it in provider settings.",
                )
            })?;
        self.assert_available()?;
        Ok(Some(api_key))
    }

    pub async fn read_endpoint_secrets(
        &self,
        provider_id: &str,
        endpoint: &StoredApiProviderEndpoint,
    ) -> Result<EndpointSecrets> {
        let api_key = self.read_endpoint_api_key(provider_id, endpoint).await?;
        let mut headers = IndexMap::new();
        for (name, value) in &endpoint.private_headers {
            let value = match value {
                StoredHeaderValue::Empty => SensitiveString::new(String::new()),
                StoredHeaderValue::Credential(reference) => self
                    .credentials
                    .read(&header_slot(provider_id, &endpoint.id, name), reference)
                    .await
                    .map_err(|_| {
                        unreadable_credential(
                            "A saved private header could not be read. Remove the private headers in provider settings.",
                        )
                    })?,
            };
            headers.insert(name.clone(), value);
        }
        self.assert_available()?;
        Ok(EndpointSecrets { api_key, headers })
    }

    pub async fn create_api_provider(
        self: &Rc<Self>,
        input: CreateApiProviderInput,
    ) -> Result<StoredApiProvider> {
        let label = required_string(Some(&input.label), "label")?;
        let base_url = normalize_base_url(Some(&input.base_url), "baseUrl")?;
        let capabilities = check_capabilities(input.protocol, input.capabilities)?;
        let default_model = required_string(Some(&input.default_model), "defaultModel")?;
        let models = ensure_default_model(input.models, &default_model);
        let template = api_provider_template(input.protocol, input.template_id)
            .ok_or_else(|| unsupported_template(input.protocol, input.template_id))?;
        if template.api_key_required && input.api_key.is_none() {
            return Err(api_key_required().into());
        }
        self.with_lock(move |store| async move {
            store.assert_owner_current().await?;
            let mut snapshot = store.snapshot.borrow().clone();
            let now = to_iso_string(store.clock.now_ms())?;
            let id = create_api_provider_id(&label)?;
            let suffix = match input.protocol {
                ApiProtocol::AnthropicMessages => "anthropic",
                ApiProtocol::OpenAiCompatible => "openai",
            };
            let endpoint_id = format!("{id}_{suffix}");
            let mut publication = Publication::default();
            let api_key = match &input.api_key {
                Some(value) => Some(
                    store
                        .stage(&mut publication, api_key_slot(&id, &endpoint_id), value)
                        .await?,
                ),
                None => None,
            };
            let api_provider = StoredApiProvider {
                revision: 1,
                proxy: input.proxy,
                label,
                template_id: Some(input.template_id),
                created_at: now.clone(),
                updated_at: now,
                endpoints: vec![StoredApiProviderEndpoint {
                    id: endpoint_id,
                    protocol: input.protocol,
                    base_url,
                    api_key,
                    capabilities,
                    default_model,
                    models,
                    supports_images: input.supports_images,
                    model_discovery: input.model_discovery,
                    private_headers: IndexMap::new(),
                }],
                id,
                created_here: true,
            };
            snapshot.api_providers.push(api_provider.clone());
            store.commit(snapshot, publication).await?;
            Ok(api_provider)
        })
        .await
    }

    pub async fn update_api_provider(
        self: &Rc<Self>,
        id: String,
        patch: UpdateApiProviderInput,
    ) -> Result<StoredApiProvider> {
        self.update_api_provider_after(id, patch, || async { Ok(()) })
            .await
    }

    pub(super) async fn update_api_provider_after<F, Fut>(
        self: &Rc<Self>,
        id: String,
        patch: UpdateApiProviderInput,
        before_publication: F,
    ) -> Result<StoredApiProvider>
    where
        F: FnOnce() -> Fut + 'static,
        Fut: Future<Output = Result<()>> + 'static,
    {
        self.with_lock(move |store| async move {
            let mut snapshot = store.snapshot.borrow().clone();
            let provider = snapshot
                .api_providers
                .iter_mut()
                .find(|entry| entry.id == id)
                .ok_or_else(|| format!("Unknown API provider: {id}"))?;
            if patch.proxy.is_some() && patch.revision.is_none() {
                return Err(DomainError::new_validation(
                    "Provider revision required for proxy edits",
                )
                .into());
            }
            if patch
                .endpoint
                .as_ref()
                .is_some_and(UpdateApiProviderEndpointInput::edits_credentials)
                && patch.revision.is_none()
            {
                return Err(DomainError::new_validation(
                    "Provider revision required for credential edits",
                )
                .into());
            }
            if patch
                .revision
                .is_some_and(|revision| revision != provider.revision)
            {
                return Err(configuration_changed().into());
            }
            if provider.revision >= MAX_REVISION as i64 {
                return Err("API provider revision exhausted".into());
            }
            let expected_revision = patch.revision;
            let missing_before = missing_required_keys(provider);
            provider.revision += 1;
            if let Some(proxy) = patch.proxy {
                provider.proxy = proxy;
            }
            if let Some(label) = patch.label {
                provider.label = required_string(Some(&label), "label")?;
            }
            provider.updated_at = to_iso_string(store.clock.now_ms())?;
            let mut publication = Publication::default();
            if let Some(patch) = patch.endpoint {
                let endpoint_id = patch.id.as_deref().or_else(|| {
                    provider
                        .endpoints
                        .first()
                        .map(|endpoint| endpoint.id.as_str())
                });
                let endpoint_id = endpoint_id.ok_or("Unknown endpoint: undefined")?.to_owned();
                let provider_id = provider.id.clone();
                let endpoint = provider
                    .endpoints
                    .iter_mut()
                    .find(|entry| entry.id == endpoint_id)
                    .ok_or_else(|| format!("Unknown endpoint: {endpoint_id}"))?;
                let mut patch = patch;
                let api_key = patch.api_key.take();
                let private_headers = patch.private_headers.take();
                let previous_url = endpoint.base_url.clone();
                apply_endpoint_patch(endpoint, patch)?;
                if endpoint.base_url != previous_url {
                    if expected_revision.is_none() {
                        return Err(DomainError::new_validation(
                            "Provider revision required for base URL edits",
                        )
                        .into());
                    }
                    if !same_origin(&previous_url, &endpoint.base_url)? {
                        assert_credentials_follow_origin(
                            endpoint,
                            api_key.as_ref(),
                            private_headers,
                        )?;
                    }
                }
                if let Some(PrivateHeadersEdit::Clear) = private_headers {
                    publication.superseded.extend(
                        std::mem::take(&mut endpoint.private_headers)
                            .into_values()
                            .filter_map(|value| match value {
                                StoredHeaderValue::Credential(reference) => Some(reference),
                                StoredHeaderValue::Empty => None,
                            }),
                    );
                }
                match api_key {
                    None => {}
                    Some(CredentialEdit::Keep) => {
                        if endpoint.api_key.is_none() {
                            return Err(DomainError::new_validation(
                                "endpoint.apiKey cannot keep a key that is not saved",
                            )
                            .into());
                        }
                    }
                    Some(CredentialEdit::Clear) => {
                        publication.superseded.extend(endpoint.api_key.take());
                    }
                    Some(CredentialEdit::Replace(value)) => {
                        let reference = store
                            .stage(
                                &mut publication,
                                api_key_slot(&provider_id, &endpoint.id),
                                &value,
                            )
                            .await?;
                        publication
                            .superseded
                            .extend(endpoint.api_key.replace(reference));
                    }
                }
            }
            if let Err(error) = assert_no_new_missing_keys(provider, &missing_before) {
                store.abandon(publication.candidates).await;
                return Err(error);
            }
            if let Err(error) = store.assert_owner_current().await {
                store.abandon(publication.candidates).await;
                return Err(error);
            }
            if let Err(error) = before_publication().await {
                store.abandon(publication.candidates).await;
                return Err(error);
            }
            let stored = provider.clone();
            store.commit(snapshot, publication).await?;
            Ok(stored)
        })
        .await
    }

    pub async fn delete_api_provider(
        self: &Rc<Self>,
        id: String,
        revision: i64,
        is_referenced: impl FnOnce(&str) -> Result<bool> + 'static,
    ) -> Result<()> {
        self.with_lock(move |store| async move {
            let mut snapshot = store.snapshot.borrow().clone();
            let Some(index) = snapshot
                .api_providers
                .iter()
                .position(|entry| entry.id == id)
            else {
                return Ok(());
            };
            if snapshot.api_providers[index].revision != revision {
                return Err(configuration_changed().into());
            }
            let _deleting = store.references.deleting(&id, || is_referenced(&id))?;
            let removed = snapshot.api_providers.remove(index);
            let superseded = removed
                .endpoints
                .iter()
                .flat_map(StoredApiProviderEndpoint::credential_references)
                .cloned()
                .collect();
            store
                .commit(
                    snapshot,
                    Publication {
                        superseded,
                        ..Default::default()
                    },
                )
                .await
        })
        .await
    }

    pub async fn with_lock<T: 'static, F, Fut>(self: &Rc<Self>, operation: F) -> Result<T>
    where
        F: FnOnce(Rc<Self>) -> Fut + 'static,
        Fut: Future<Output = Result<T>> + 'static,
    {
        let store = self.clone();
        self.run_detached(async move {
            store
                .persistence
                .run_exclusive(&store.lock, WRITE_LOCK, || async {
                    store.assert_available()?;
                    operation(store.clone()).await
                })
                .await?
        })
        .await
    }

    pub(super) async fn run_detached<T: 'static>(
        &self,
        operation: impl Future<Output = Result<T>> + 'static,
    ) -> Result<T> {
        self.tasks.run(operation).await
    }

    async fn stage(
        &self,
        publication: &mut Publication,
        slot: CredentialSlot,
        value: &SensitiveString,
    ) -> Result<CredentialReference> {
        let candidate = match self.credentials.create(&slot, value).await {
            Ok(candidate) => candidate,
            Err(_) => {
                self.abandon(std::mem::take(&mut publication.candidates))
                    .await;
                return Err(credential_not_saved());
            }
        };
        let reference = candidate.reference().clone();
        publication.candidates.push(candidate);
        Ok(reference)
    }

    async fn commit(&self, snapshot: Snapshot, publication: Publication) -> Result<()> {
        let Publication {
            candidates,
            superseded,
            replaced,
        } = publication;
        let replaces_committed = matches!(replaced, Replaced::Committed);
        let removes_plaintext = matches!(replaced, Replaced::Migrated(_));
        let owner = match replaced {
            Replaced::Committed => self.committed_owner()?,
            Replaced::Loaded(contents) | Replaced::Migrated(contents) => {
                CommittedOwner::loaded(&self.path, contents)
            }
        };
        let mut check = self.credentials.check_replacement(&owner, &candidates);
        if removes_plaintext {
            check = check.removing_plaintext();
        }
        if let Err(error) = self
            .writer
            .replace_json(&self.path, &snapshot, &check)
            .await
        {
            let refused = match error.refusal() {
                Some(ReplacementRefusal::CredentialsDisplaced) => Some(credentials_displaced()),
                Some(ReplacementRefusal::CredentialsAltered) => Some(credential_not_saved()),
                Some(ReplacementRefusal::Superseded(_)) if replaces_committed => {
                    Some(settings_replaced())
                }
                _ => None,
            };
            if error.renamed {
                self.unavailable.set(true);
            } else {
                self.discard_staged(&owner, candidates).await;
            }
            if let Some(refused) = refused {
                return Err(refused);
            }
            publish(&self.listeners)?;
            return Err(error.cause.into());
        }
        let reachable = snapshot.reachable_credentials();
        self.snapshot.replace(snapshot);
        drop(candidates);
        let published = publish(&self.listeners);
        let superseded: Vec<_> = superseded
            .into_iter()
            .filter(|reference| !reachable.contains(&reference.generation()))
            .collect();
        if !superseded.is_empty() {
            let owner = self.committed_owner()?;
            self.warn_unremoved(
                self.credentials
                    .discard_if_current(&owner, superseded)
                    .await,
            );
        }
        published
    }

    fn committed_owner(&self) -> Result<CommittedOwner<'_>> {
        Ok(CommittedOwner::new(&self.path, &*self.snapshot.borrow())?)
    }

    async fn assert_owner_current(&self) -> Result<()> {
        self.committed_owner()?
            .assert_current()
            .await
            .map_err(|_| settings_replaced())
    }

    async fn abandon(&self, candidates: Vec<CredentialCandidate>) {
        if let Ok(owner) = self.committed_owner() {
            self.discard_staged(&owner, candidates).await;
        }
    }

    async fn discard_staged(
        &self,
        owner: &CommittedOwner<'_>,
        candidates: Vec<CredentialCandidate>,
    ) {
        let staged = release(candidates);
        self.warn_unremoved(self.credentials.discard_if_current(owner, staged).await);
    }

    fn warn_unremoved(&self, removal: io::Result<usize>) {
        if let Err(error) = removal {
            self.logger.warn(&format!(
                "Superseded provider credentials remain until the next startup: {}",
                error.kind()
            ));
        }
    }

    fn assert_available(&self) -> Result<()> {
        if self.unavailable.get() {
            return Err(DomainError::new(
                ErrorCode::API_PROVIDER_STORAGE_UNAVAILABLE,
                "Provider write durability is unknown. Restart after checking configuration.",
                503,
                false,
            )
            .into());
        }
        Ok(())
    }
}

fn release(candidates: Vec<CredentialCandidate>) -> Vec<CredentialReference> {
    candidates
        .iter()
        .map(|candidate| candidate.reference().clone())
        .collect()
}

fn unreadable_credential(message: &'static str) -> StoreError {
    DomainError::new(
        ErrorCode::API_PROVIDER_STORAGE_UNAVAILABLE,
        message,
        503,
        false,
    )
    .into()
}

fn api_key_slot(provider_id: &str, endpoint_id: &str) -> CredentialSlot {
    CredentialSlot::ProviderApiKey {
        provider_id: provider_id.into(),
        endpoint_id: endpoint_id.into(),
    }
}

fn header_slot(provider_id: &str, endpoint_id: &str, name: &str) -> CredentialSlot {
    CredentialSlot::ProviderHeader {
        provider_id: provider_id.into(),
        endpoint_id: endpoint_id.into(),
        name: name.into(),
    }
}

fn apply_endpoint_patch(
    endpoint: &mut StoredApiProviderEndpoint,
    patch: UpdateApiProviderEndpointInput,
) -> Result<()> {
    if let Some(url) = patch.base_url {
        endpoint.base_url = normalize_base_url(Some(&url), "baseUrl")?;
    }
    if let Some(capabilities) = patch.capabilities {
        endpoint.capabilities = check_capabilities(endpoint.protocol, Some(capabilities))?;
    }
    if let Some(default) = patch.default_model {
        endpoint.default_model = required_string(Some(&default), "defaultModel")?;
    }
    if let Some(models) = patch.models {
        endpoint.models = ensure_default_model(models, &endpoint.default_model);
    }
    if let Some(supports_images) = patch.supports_images {
        endpoint.supports_images = supports_images;
    }
    if let Some(discovery) = patch.model_discovery {
        endpoint.model_discovery = discovery;
    }
    Ok(())
}

pub(super) fn same_origin(left: &str, right: &str) -> Result<bool> {
    Ok(Url::parse(left)?.origin() == Url::parse(right)?.origin())
}

fn assert_credentials_follow_origin(
    endpoint: &StoredApiProviderEndpoint,
    api_key: Option<&CredentialEdit>,
    private_headers: Option<PrivateHeadersEdit>,
) -> Result<()> {
    let keeps_key = endpoint.api_key.is_some()
        && !matches!(
            api_key,
            Some(CredentialEdit::Replace(_) | CredentialEdit::Clear)
        );
    if keeps_key {
        return Err(DomainError::new_validation(
            "Changing the base URL to another origin requires replacing or removing the saved API key",
        )
        .into());
    }
    if !endpoint.private_headers.is_empty() && private_headers.is_none() {
        return Err(DomainError::new_validation(
            "Changing the base URL to another origin requires clearing the saved private headers",
        )
        .into());
    }
    Ok(())
}

fn normalize_snapshot(raw: &Value, clock: &dyn Clock) -> Result<LoadedSnapshot> {
    if !raw.is_object() && !raw.is_array() {
        return Err(type_error("API provider state must be a JSON object"));
    }
    let version = json::as_number(&raw["version"]);
    let Some(providers) = raw["apiProviders"]
        .as_array()
        .filter(|_| matches!(version, Some(1.0 | 2.0 | 3.0)))
    else {
        return Err(type_error("Invalid API provider state"));
    };
    if version != Some(f64::from(SNAPSHOT_VERSION)) {
        return legacy::normalize(raw, providers, version == Some(1.0), clock)
            .map(LoadedSnapshot::Legacy);
    }
    let normalized = providers
        .iter()
        .map(|raw| {
            normalize_stored_provider(raw, clock, normalize_stored_endpoint)
                .map(StoredApiProvider::from)
        })
        .collect::<Result<Vec<_>>>()?;
    assert_unique_ids(normalized.iter().map(|provider| {
        (
            provider.id.as_str(),
            provider
                .endpoints
                .iter()
                .map(|endpoint| endpoint.id.as_str())
                .collect(),
        )
    }))?;
    assert_unaliased_credentials(&normalized)?;
    let legacy_provider_ids = legacy_seed(raw, providers)?;
    Ok(LoadedSnapshot::Current(Snapshot {
        version: SNAPSHOT_VERSION,
        legacy_provider_ids,
        api_providers: normalized,
    }))
}

fn assert_unaliased_credentials(providers: &[StoredApiProvider]) -> Result<()> {
    let mut generations = HashSet::new();
    for reference in providers
        .iter()
        .flat_map(|provider| &provider.endpoints)
        .flat_map(StoredApiProviderEndpoint::credential_references)
    {
        if !generations.insert(reference.generation()) {
            return Err(type_error(
                "Credential reference is shared by several slots",
            ));
        }
    }
    Ok(())
}

fn assert_unique_ids<'a>(
    providers: impl IntoIterator<Item = (&'a str, Vec<&'a str>)>,
) -> Result<()> {
    let mut ids = HashSet::new();
    let mut endpoint_ids = HashSet::new();
    if providers.into_iter().any(|(id, endpoints)| {
        !ids.insert(id)
            || endpoints
                .into_iter()
                .any(|endpoint| !endpoint_ids.insert(endpoint))
    }) {
        return Err(type_error("Duplicate API provider or endpoint IDs"));
    }
    Ok(())
}

fn legacy_seed(raw: &Value, providers: &[Value]) -> Result<Vec<String>> {
    let legacy = raw["legacyProviderIds"]
        .as_array()
        .filter(|entries| entries.iter().all(is_api_provider_id))
        .filter(|_| {
            providers
                .iter()
                .all(|entry| revision(&entry["revision"]).is_some_and(|revision| revision > 0))
        })
        .ok_or_else(|| type_error("Invalid API provider revision or migration seed"))?;
    Ok(legacy
        .iter()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect())
}

fn normalize_stored_provider<E>(
    raw: &Value,
    clock: &dyn Clock,
    endpoint: impl Fn(&Value) -> Result<E>,
) -> Result<StoredProviderParts<E>> {
    let invalid = || type_error("Invalid API provider profile");
    let id = raw["id"]
        .as_str()
        .filter(|_| is_api_provider_id(&raw["id"]))
        .ok_or_else(invalid)?;
    let label = raw["label"].as_str().ok_or_else(invalid)?;
    let endpoints = raw["endpoints"]
        .as_array()
        .filter(|entries| !entries.is_empty())
        .ok_or_else(invalid)?;
    let endpoints = endpoints
        .iter()
        .map(endpoint)
        .collect::<Result<Vec<_>>>()
        .map_err(|_| invalid())?;
    let now = to_iso_string(clock.now_ms())?;
    Ok(StoredProviderParts {
        id: id.into(),
        revision: revision(&raw["revision"])
            .filter(|value| *value > 0)
            .unwrap_or(1),
        label: label.into(),
        proxy: raw
            .get("proxy")
            .map(ProviderProxyPolicy::deserialize)
            .transpose()
            .map_err(|_| invalid())?
            .unwrap_or_default(),
        template_id: is_api_provider_template_id(&raw["templateId"]),
        endpoints,
        created_at: raw["createdAt"].as_str().unwrap_or(&now).into(),
        updated_at: raw["updatedAt"].as_str().unwrap_or(&now).into(),
    })
}

pub(super) struct StoredProviderParts<E> {
    id: String,
    revision: i64,
    label: String,
    proxy: ProviderProxyPolicy,
    template_id: Option<ApiProviderTemplateId>,
    endpoints: Vec<E>,
    created_at: String,
    updated_at: String,
}

impl<E> StoredProviderParts<E> {
    fn into_provider(
        self,
        endpoint: impl FnMut(E) -> StoredApiProviderEndpoint,
    ) -> StoredApiProvider {
        StoredApiProvider {
            id: self.id,
            revision: self.revision,
            label: self.label,
            proxy: self.proxy,
            template_id: self.template_id,
            endpoints: self.endpoints.into_iter().map(endpoint).collect(),
            created_at: self.created_at,
            updated_at: self.updated_at,
            created_here: false,
        }
    }
}

impl From<StoredProviderParts<StoredApiProviderEndpoint>> for StoredApiProvider {
    fn from(parts: StoredProviderParts<StoredApiProviderEndpoint>) -> Self {
        parts.into_provider(|endpoint| endpoint)
    }
}

struct EndpointParts {
    id: String,
    protocol: ApiProtocol,
    base_url: String,
    capabilities: Option<OpenAiEndpointCapabilities>,
    default_model: String,
    models: Vec<AgentModelOption>,
    supports_images: bool,
    model_discovery: ModelDiscoveryKind,
}

impl EndpointParts {
    fn into_endpoint(
        self,
        api_key: Option<CredentialReference>,
        private_headers: IndexMap<String, StoredHeaderValue>,
    ) -> StoredApiProviderEndpoint {
        StoredApiProviderEndpoint {
            id: self.id,
            protocol: self.protocol,
            base_url: self.base_url,
            api_key,
            capabilities: self.capabilities,
            default_model: self.default_model,
            models: self.models,
            supports_images: self.supports_images,
            model_discovery: self.model_discovery,
            private_headers,
        }
    }
}

fn normalize_endpoint_parts(raw: &Value) -> Result<EndpointParts> {
    let id = raw["id"]
        .as_str()
        .filter(|_| is_api_provider_id(&raw["id"]))
        .ok_or("Invalid endpoint ID")?;
    let protocol = protocol(&raw["protocol"]).ok_or("Invalid endpoint protocol")?;
    let base_url = normalize_base_url(raw["baseUrl"].as_str(), "baseUrl")?;
    let default_model = required_string(raw["defaultModel"].as_str(), "defaultModel")?;
    let capabilities = &raw["capabilities"];
    let capabilities = check_capabilities(
        protocol,
        Some(OpenAiEndpointCapabilities {
            chat_completions: capabilities["chatCompletions"].as_bool() != Some(false),
            responses: capabilities["responses"].as_bool() == Some(true),
        }),
    )?;
    Ok(EndpointParts {
        id: id.into(),
        protocol,
        base_url,
        capabilities,
        models: ensure_default_model(models(&raw["models"], true), &default_model),
        default_model,
        supports_images: js_truthy(&raw["supportsImages"]),
        model_discovery: model_discovery(protocol, &raw["modelDiscovery"]),
    })
}

fn normalize_stored_endpoint(raw: &Value) -> Result<StoredApiProviderEndpoint> {
    if ["apiKey", "apiKeyLabel", "headers"]
        .iter()
        .any(|field| raw.get(field).is_some())
    {
        return Err("Credential values must not appear in provider configuration".into());
    }
    let api_key = match raw.get("apiKeyCredential") {
        None => None,
        Some(value) => {
            Some(CredentialReference::parse(value).ok_or("Invalid credential reference")?)
        }
    };
    let mut private_headers = IndexMap::new();
    if let Some(headers) = raw.get("headerCredentials") {
        let headers = headers.as_object().ok_or("Invalid header credentials")?;
        for (name, value) in headers {
            let name = normalize_header_name(name)?;
            let value = if value == &serde_json::json!({"empty": true}) {
                StoredHeaderValue::Empty
            } else {
                StoredHeaderValue::Credential(
                    CredentialReference::parse(value).ok_or("Invalid credential reference")?,
                )
            };
            if private_headers.insert(name, value).is_some() {
                return Err("Duplicate header credential".into());
            }
        }
    }
    Ok(normalize_endpoint_parts(raw)?.into_endpoint(api_key, private_headers))
}

pub(super) fn normalize_header_name(name: &str) -> Result<String> {
    let valid = !name.is_empty()
        && name.len() <= crate::credentials::MAX_SLOT_IDENTIFIER_BYTES
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&byte));
    if !valid {
        return Err("Invalid header name".into());
    }
    Ok(name.to_ascii_lowercase())
}

pub(super) fn is_valid_header_value(value: &str) -> bool {
    value
        .bytes()
        .all(|byte| byte == b'\t' || (0x20..=0x7e).contains(&byte) || byte >= 0x80)
}

pub(super) fn models(value: &Value, with_metadata: bool) -> Vec<AgentModelOption> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|raw| {
            let value = nonempty(raw["value"].as_str())?;
            let label = nonempty(raw["label"].as_str())?;
            let text = |key| {
                with_metadata
                    .then(|| raw[key].as_str().map(str::to_owned))
                    .flatten()
            };
            Some(AgentModelOption {
                value: value.into(),
                label: label.into(),
                supports_images: raw["supportsImages"].as_bool(),
                thinking_modes: None,
                is_local: raw["isLocal"].as_bool(),
                api_provider_id: text("apiProviderId"),
                endpoint_id: text("endpointId"),
                raw_model: text("rawModel"),
                protocol: with_metadata.then(|| protocol(&raw["protocol"])).flatten(),
            })
        })
        .collect()
}

pub(super) fn bare_model(default: &str) -> AgentModelOption {
    AgentModelOption {
        value: default.into(),
        label: default.into(),
        supports_images: None,
        thinking_modes: None,
        is_local: None,
        api_provider_id: None,
        endpoint_id: None,
        raw_model: None,
        protocol: None,
    }
}

fn ensure_default_model(mut models: Vec<AgentModelOption>, default: &str) -> Vec<AgentModelOption> {
    models.retain_mut(|model| {
        model.value = trim(&model.value).to_owned();
        model.label = trim(&model.label).to_owned();
        !model.value.is_empty() && !model.label.is_empty()
    });
    if !models.iter().any(|model| model.value == default) {
        models.insert(0, bare_model(default));
    }
    models
}

pub(super) fn protocol(value: &Value) -> Option<ApiProtocol> {
    match value.as_str()? {
        "anthropic-messages" => Some(ApiProtocol::AnthropicMessages),
        "openai-compatible" => Some(ApiProtocol::OpenAiCompatible),
        _ => None,
    }
}

pub(super) fn model_discovery(protocol: ApiProtocol, value: &Value) -> ModelDiscoveryKind {
    match value.as_str() {
        Some("none") => ModelDiscoveryKind::None,
        Some("anthropic-models") => ModelDiscoveryKind::AnthropicModels,
        Some("openai-models") => ModelDiscoveryKind::OpenAiModels,
        Some("ollama-tags") => ModelDiscoveryKind::OllamaTags,
        Some("openrouter-models") => ModelDiscoveryKind::OpenRouterModels,
        _ if protocol == ApiProtocol::OpenAiCompatible => ModelDiscoveryKind::OpenAiModels,
        _ => ModelDiscoveryKind::None,
    }
}

pub(super) fn check_capabilities(
    protocol: ApiProtocol,
    value: Option<OpenAiEndpointCapabilities>,
) -> Result<Option<OpenAiEndpointCapabilities>> {
    if protocol != ApiProtocol::OpenAiCompatible {
        return Ok(None);
    }
    let caps = value.unwrap_or(OpenAiEndpointCapabilities {
        chat_completions: true,
        responses: false,
    });
    if !caps.chat_completions && !caps.responses {
        return Err(
            "OpenAI-compatible endpoints must support Chat Completions or Responses.".into(),
        );
    }
    Ok(Some(caps))
}

fn nonempty(value: Option<&str>) -> Option<&str> {
    value.map(trim).filter(|text| !text.is_empty())
}

pub(super) fn required_string(value: Option<&str>, field: &str) -> Result<String> {
    nonempty(value)
        .map(str::to_owned)
        .ok_or_else(|| format!("{field} is required").into())
}

pub(super) fn normalize_base_url(value: Option<&str>, field: &str) -> Result<String> {
    let mut text = required_string(value, field)?;
    if !text.starts_with("http://") && !text.starts_with("https://") {
        text.insert_str(0, "https://");
    }
    let url = Url::parse(&text).map_err(|_| type_error("Invalid URL"))?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(format!("{field} must use http or https").into());
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(format!("{field} must not include credentials").into());
    }
    if url.query().is_some_and(|q| !q.is_empty()) || url.fragment().is_some_and(|f| !f.is_empty()) {
        return Err(format!("{field} must not include query or fragment components").into());
    }
    text.truncate(text.trim_end_matches('/').len());
    Ok(text)
}

pub(super) fn unsupported_template(
    protocol: ApiProtocol,
    template: ApiProviderTemplateId,
) -> String {
    format!(
        "Unsupported template for {} providers: {}",
        label_for_protocol(protocol.as_str()),
        template.as_str()
    )
}

fn api_key_required() -> DomainError {
    DomainError::new_validation("endpoint.apiKey is required for this provider")
}

fn missing_required_keys(provider: &StoredApiProvider) -> HashSet<String> {
    let Some(template_id) = provider.template_id else {
        return HashSet::new();
    };
    provider
        .endpoints
        .iter()
        .filter(|endpoint| {
            endpoint.api_key.is_none()
                && api_provider_template(endpoint.protocol, template_id)
                    .is_some_and(|template| template.api_key_required)
        })
        .map(|endpoint| endpoint.id.clone())
        .collect()
}

fn assert_no_new_missing_keys(
    provider: &StoredApiProvider,
    missing_before: &HashSet<String>,
) -> Result<()> {
    if missing_required_keys(provider)
        .iter()
        .any(|endpoint| !missing_before.contains(endpoint))
    {
        return Err(api_key_required().into());
    }
    Ok(())
}

pub(super) fn configuration_changed() -> DomainError {
    DomainError::new(
        ErrorCode::API_PROVIDER_CONFIGURATION_CHANGED,
        "Provider configuration changed. Reload before saving.",
        409,
        false,
    )
}

fn create_api_provider_id(label: &str) -> Result<String> {
    let mut bytes = [0; 3];
    getrandom::fill(&mut bytes).map_err(|error| io::Error::other(error.to_string()))?;
    let [a, b, c] = bytes;
    let suffix = format!("{a:02x}{b:02x}{c:02x}");
    let lower = label.to_lowercase();
    let base = lower
        .split(|ch: char| !ch.is_ascii_alphanumeric())
        .filter(|chunk| !chunk.is_empty())
        .collect::<Vec<_>>()
        .join("_");
    let base = utf16::truncate(&base, 64 - "_anthropic".len() - suffix.len() - 1);
    let id = format!("{base}_{suffix}");
    Ok(if is_api_provider_id(&Value::String(id.clone())) {
        id
    } else {
        format!("custom_{suffix}")
    })
}

fn type_error(message: &str) -> StoreError {
    NamedError {
        name: "TypeError".into(),
        message: message.into(),
        code: None,
    }
    .into()
}
