use std::rc::Rc;

use garcon_base::json_file_store::WriteFileError;
use garcon_contract::{
    agents::AgentModelOption,
    api_provider_templates::api_provider_template,
    api_providers::{
        API_PROVIDER_TEMPLATE_IDS, ApiProtocol, ApiProviderAssignmentOutcome,
        ApiProviderAssignmentStatus, ApiProviderAssignments, ApiProviderCatalogEntry,
        ApiProviderCreateResult, ApiProviderManagement, ApiProviderModelDiscoveryResponse,
        ApiProviderUpdateResult, ModelDiscoveryKind, OpenAiEndpointCapabilities,
        is_api_provider_template_id,
    },
    error_codes::ErrorCode,
    provider_proxy::ProviderProxyPolicy,
};
use garcon_interface::{domain_error::DomainError, execution_runtime::ApiProviderDiscoveryRequest};
use garcon_js::trim;
use serde::Deserialize;
use serde_json::{Map, Value};
use url::Url;

use super::access::{ApiProviderAccess, provider_not_found};
use super::assignments::{AssertAssignmentCurrent, validate_provider_executor_ids};
use super::store::{
    CreateApiProviderInput, StoredApiProvider, UpdateApiProviderEndpointInput,
    UpdateApiProviderInput, bare_model, check_capabilities, configuration_changed, model_discovery,
    models, normalize_base_url, protocol, required_string, unsupported_template,
};
use super::{Result, renamed_write, revision};
use crate::error::StoreError;

#[derive(serde::Serialize)]
pub struct ProviderEditorSnapshot {
    providers: Vec<ProviderEditorEntry>,
    assignments: ApiProviderAssignments,
}

#[derive(serde::Serialize)]
struct ProviderEditorEntry {
    #[serde(flatten)]
    entry: ApiProviderCatalogEntry,
    proxy: ProviderProxyPolicy,
}

pub enum PreparedDiscovery {
    Request(ApiProviderDiscoveryRequest),
    Answer(ApiProviderModelDiscoveryResponse),
}

pub struct ApiProviderService {
    access: Rc<ApiProviderAccess>,
}

impl ApiProviderService {
    pub fn new(access: Rc<ApiProviderAccess>) -> Rc<Self> {
        Rc::new(Self { access })
    }

    pub fn editor_snapshot(&self) -> Result<ProviderEditorSnapshot> {
        let providers = self
            .access
            .store
            .list()?
            .into_iter()
            .map(|profile| ProviderEditorEntry {
                entry: profile.redacted(),
                proxy: profile.proxy,
            })
            .collect();
        Ok(ProviderEditorSnapshot {
            providers,
            assignments: self.access.assignments.snapshot()?,
        })
    }

    pub fn management(&self) -> Result<ApiProviderManagement> {
        Ok(ApiProviderManagement {
            providers: self.access.store.redacted_list()?,
            assignments: self.access.assignments.snapshot()?,
        })
    }

    pub fn get_catalog(&self, executor: &str) -> Result<Vec<ApiProviderCatalogEntry>> {
        match self.access.list(executor) {
            Ok(profiles) => Ok(profiles.iter().map(StoredApiProvider::redacted).collect()),
            Err(error) if is_storage_unavailable(&error) => Ok(Vec::new()),
            Err(error) => Err(error),
        }
    }

    pub fn endpoint_revision_is_current(
        &self,
        executor: &str,
        provider: &str,
        endpoint: &str,
        expected_revision: i64,
    ) -> bool {
        !endpoint.is_empty()
            && self
                .access
                .require(executor, provider, Some(endpoint), Some(expected_revision))
                .is_ok()
    }

    pub async fn assign(
        self: &Rc<Self>,
        executor: String,
        provider: String,
        assert_current: Option<AssertAssignmentCurrent>,
    ) -> Result<ApiProviderManagement> {
        self.access
            .assign(executor, provider, assert_current)
            .await?;
        self.management()
    }

    pub async fn unassign(
        self: &Rc<Self>,
        executor: String,
        provider: String,
        assert_current: Option<AssertAssignmentCurrent>,
    ) -> Result<ApiProviderManagement> {
        self.access
            .unassign(executor, provider, assert_current)
            .await?;
        self.management()
    }

    pub async fn create(
        self: &Rc<Self>,
        input: Value,
        executor: &str,
    ) -> Result<ApiProviderCreateResult> {
        let root = object(&input, "API provider")?;
        let executors = if let Some(ids) = root.get("executorIds") {
            self.validate_executors(ids)?
        } else {
            self.validate_executors(&Value::Array(vec![Value::String(executor.into())]))?
        };
        let input = flatten_input(&input)?;
        let service = self.clone();
        self.access
            .store
            .run_detached(async move {
                let profile = service.access.store.create_api_provider(input).await?;
                let entry = profile.redacted();
                let assignment = service.save_assignments(profile, executors).await;
                Ok(ApiProviderCreateResult { entry, assignment })
            })
            .await
    }

    pub async fn update(
        self: &Rc<Self>,
        id: String,
        input: Value,
    ) -> Result<ApiProviderUpdateResult> {
        let root = object(&input, "API provider")?;
        let executors = root
            .get("executorIds")
            .map(|ids| self.validate_executors(ids))
            .transpose()?;
        let patch = flatten_patch(&input)?;
        let service = self.clone();
        self.access
            .store
            .run_detached(async move {
                let profile =
                    if patch.proxy.is_some() || patch.label.is_some() || patch.endpoint.is_some() {
                        service.access.store.update_api_provider(id, patch).await?
                    } else {
                        let profile = service
                            .access
                            .store
                            .get_api_provider(&id)?
                            .ok_or_else(provider_not_found)?;
                        if patch
                            .revision
                            .is_some_and(|revision| revision != profile.revision)
                        {
                            return Err(configuration_changed().into());
                        }
                        profile
                    };
                let entry = profile.redacted();
                let assignment = if let Some(executors) = executors {
                    Some(service.save_assignments(profile, executors).await)
                } else {
                    None
                };
                Ok(ApiProviderUpdateResult { entry, assignment })
            })
            .await
    }

    pub async fn delete(
        self: &Rc<Self>,
        id: String,
        is_referenced: impl FnOnce(&str) -> Result<bool> + 'static,
    ) -> Result<()> {
        let service = self.clone();
        self.access
            .store
            .run_detached(async move {
                service
                    .access
                    .store
                    .delete_api_provider(id.clone(), is_referenced)
                    .await?;
                service.access.assignments.remove_provider(id).await
            })
            .await
    }

    fn validate_executors(&self, ids: &Value) -> Result<Vec<String>> {
        let ids = validate_provider_executor_ids(ids)?;
        for id in &ids {
            self.access.assert_executor(id)?;
        }
        Ok(ids)
    }

    async fn save_assignments(
        &self,
        profile: StoredApiProvider,
        executor_ids: Vec<String>,
    ) -> ApiProviderAssignmentOutcome {
        let result = self
            .access
            .set_assignments(profile.id, executor_ids.clone(), profile.revision)
            .await;
        let (status, error) = match result {
            Ok(()) => (ApiProviderAssignmentStatus::Assigned, None),
            Err(error) if is_uncertain(&error) => (
                ApiProviderAssignmentStatus::Unknown, Some("Profile saved, but executor access could not be confirmed. Reload after checking controller configuration.".into()),
            ),
            Err(_) => (ApiProviderAssignmentStatus::NotAssigned, Some("Profile saved, but executor access was not saved. Reload the profile or retry Save.".into())),
        };
        ApiProviderAssignmentOutcome {
            executor_ids,
            status,
            error,
        }
    }

    pub fn prepare_test(&self, input: &Value, executor: &str) -> Result<PreparedDiscovery> {
        let flat = flatten_input(input)?;
        self.prepare_request(
            executor,
            input,
            ApiProviderDiscoveryRequest {
                proxy: flat.proxy,
                protocol: flat.protocol,
                base_url: flat.base_url,
                api_key: flat.api_key.filter(|key| !key.is_empty()),
                model_discovery: flat.model_discovery,
            },
            "testing",
        )
    }

    pub fn prepare_discovery(&self, input: &Value, executor: &str) -> Result<PreparedDiscovery> {
        object(input, "API provider model discovery")?;
        let proxy = parse_proxy(input)?.unwrap_or_default();
        let protocol = require_protocol(&input["protocol"])?;
        let base_url = normalize_base_url(input["baseUrl"].as_str(), "endpoint.baseUrl")?;
        let discovery = match model_discovery(protocol, &input["modelDiscovery"]) {
            ModelDiscoveryKind::None if protocol == ApiProtocol::AnthropicMessages => {
                ModelDiscoveryKind::AnthropicModels
            }
            ModelDiscoveryKind::None => ModelDiscoveryKind::OpenAiModels,
            mode => mode,
        };
        self.prepare_request(
            executor,
            input,
            ApiProviderDiscoveryRequest {
                proxy,
                protocol,
                base_url,
                api_key: input["apiKey"]
                    .as_str()
                    .filter(|key| !key.is_empty())
                    .map(str::to_owned),
                model_discovery: discovery,
            },
            "fetching models",
        )
    }

    fn prepare_request(
        &self,
        executor: &str,
        input: &Value,
        mut request: ApiProviderDiscoveryRequest,
        action: &str,
    ) -> Result<PreparedDiscovery> {
        self.access.assert_executor(executor)?;
        let provider = optional_lookup(input.get("apiProviderId"), "apiProviderId")?;
        let endpoint = optional_lookup(input.get("endpointId"), "endpointId")?;
        let revision = revision(&input["revision"]);
        let keyless = request.model_discovery == ModelDiscoveryKind::OllamaTags;
        if keyless {
            request.api_key = None;
        }
        if endpoint.is_none() && (provider.is_none() || request.api_key.is_some()) {
            return Ok(PreparedDiscovery::Request(request));
        }
        let (Some(provider), Some(endpoint), Some(revision)) = (
            provider,
            endpoint,
            revision.filter(|revision| *revision > 0),
        ) else {
            return Err(DomainError::new_validation(
                "Saved discovery requires provider, endpoint, and revision",
            )
            .into());
        };
        let (profile, stored) =
            self.access
                .require(executor, &provider, Some(&endpoint), Some(revision))?;
        if stored.protocol != request.protocol {
            return Err(DomainError::new(
                ErrorCode::API_PROVIDER_UNAVAILABLE,
                "Endpoint protocol does not match",
                409,
                false,
            )
            .into());
        }
        if keyless || request.api_key.is_some() || stored.api_key.is_empty() {
            return Ok(PreparedDiscovery::Request(request));
        }
        if profile.proxy != request.proxy {
            return Ok(needs_key(
                "Save the proxy change first or enter a key to test it.".into(),
            ));
        }
        if Url::parse(&stored.base_url)?.origin() != Url::parse(&request.base_url)?.origin() {
            return Ok(needs_key(format!(
                "Enter the API key for this base URL before {action}."
            )));
        }
        request.api_key = Some(stored.api_key);
        Ok(PreparedDiscovery::Request(request))
    }
}

fn needs_key(message: String) -> PreparedDiscovery {
    PreparedDiscovery::Answer(ApiProviderModelDiscoveryResponse {
        success: false,
        models: None,
        error: Some(message),
    })
}

fn is_uncertain(error: &StoreError) -> bool {
    match error {
        StoreError::Write(write) => {
            matches!(write.as_ref(), WriteFileError::Atomic(atomic) if atomic.renamed)
        }
        StoreError::AtomicWrite(failure) => failure.renamed,
        StoreError::Erased(cause) => renamed_write(cause.as_ref()) || is_storage_unavailable(error),
        StoreError::Domain(_)
        | StoreError::Ticket(_)
        | StoreError::TicketValidation(_)
        | StoreError::ChatBoard(_)
        | StoreError::Snippet(_)
        | StoreError::Preamble(_)
        | StoreError::ScheduledPrompt(_)
        | StoreError::Canvas(_)
        | StoreError::ModelSelection(_)
        | StoreError::AgentCall(_)
        | StoreError::AuthValidation(_)
        | StoreError::AuthSnapshotChanged(_)
        | StoreError::ExecutorConfigUpgrade(_)
        | StoreError::InvalidUrl(_)
        | StoreError::UrlParse(_)
        | StoreError::Token(_)
        | StoreError::TemplateExpansion(_)
        | StoreError::LoadChatBoards(_)
        | StoreError::ChatBoardCommittedUnknown(_)
        | StoreError::SnippetCommittedUnknown(_)
        | StoreError::PreambleCommittedUnknown(_)
        | StoreError::InvalidTime(_)
        | StoreError::Named(_)
        | StoreError::MalformedStoredJson(_)
        | StoreError::ReadState(_)
        | StoreError::Io(_)
        | StoreError::Json(_)
        | StoreError::Sqlite(_)
        | StoreError::Join(_)
        | StoreError::Message(_) => is_storage_unavailable(error),
    }
}

fn is_storage_unavailable(error: &StoreError) -> bool {
    error
        .domain_error()
        .is_some_and(|error| error.code == ErrorCode::API_PROVIDER_STORAGE_UNAVAILABLE)
}

fn object<'a>(value: &'a Value, field: &str) -> Result<&'a Map<String, Value>> {
    value
        .as_object()
        .ok_or_else(|| format!("{field} must be an object").into())
}

fn optional_boolean(value: Option<&Value>, field: &str) -> Result<Option<bool>> {
    value
        .map(|value| {
            value
                .as_bool()
                .ok_or_else(|| format!("{field} must be a boolean").into())
        })
        .transpose()
}

fn optional_lookup(value: Option<&Value>, field: &str) -> Result<Option<String>> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(value) if value == "" => Ok(None),
        Some(value) => value
            .as_str()
            .map(trim)
            .filter(|value| !value.is_empty())
            .map(|value| Some(value.into()))
            .ok_or_else(|| format!("{field} must be a string").into()),
    }
}

fn require_protocol(value: &Value) -> Result<ApiProtocol> {
    protocol(value)
        .ok_or_else(|| "endpoint.protocol must be anthropic-messages or openai-compatible".into())
}

fn capabilities(
    protocol: ApiProtocol,
    value: Option<&Value>,
) -> Result<Option<OpenAiEndpointCapabilities>> {
    if protocol != ApiProtocol::OpenAiCompatible {
        return Ok(None);
    }
    let checked = if let Some(value) = value {
        let fields = object(value, "endpoint.capabilities")?;
        Some(OpenAiEndpointCapabilities {
            chat_completions: optional_boolean(
                fields.get("chatCompletions"),
                "endpoint.capabilities.chatCompletions",
            )?
            .unwrap_or(true),
            responses: optional_boolean(
                fields.get("responses"),
                "endpoint.capabilities.responses",
            )?
            .unwrap_or(false),
        })
    } else {
        None
    };
    check_capabilities(protocol, checked)
}

fn manual_models(value: &Value, default: &str) -> Vec<AgentModelOption> {
    let result = models(value, false);
    if result.is_empty() && (!value.is_array() || !default.is_empty()) {
        vec![bare_model(default)]
    } else {
        result
    }
}

fn parse_proxy(input: &Value) -> Result<Option<ProviderProxyPolicy>> {
    input
        .get("proxy")
        .map(ProviderProxyPolicy::deserialize)
        .transpose()
        .map_err(|_| DomainError::new_validation("Invalid proxy").into())
}

fn flatten_input(input: &Value) -> Result<CreateApiProviderInput> {
    object(input, "API provider")?;
    let endpoint = object(&input["endpoint"], "endpoint")?;
    let endpoint_value = &input["endpoint"];
    let protocol = require_protocol(&endpoint_value["protocol"])?;
    let template_id = is_api_provider_template_id(&input["templateId"]).ok_or_else(|| {
        format!(
            "templateId must be {}",
            API_PROVIDER_TEMPLATE_IDS
                .iter()
                .map(|id| id.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        )
    })?;
    if api_provider_template(protocol, template_id).is_none() {
        return Err(unsupported_template(protocol, template_id).into());
    }
    let default_model = required_string(
        endpoint_value["defaultModel"].as_str(),
        "endpoint.defaultModel",
    )?;
    let label = required_string(input["label"].as_str(), "label")?;
    let base_url = normalize_base_url(endpoint_value["baseUrl"].as_str(), "endpoint.baseUrl")?;
    let api_key = endpoint_value["apiKey"].as_str().map(str::to_owned);
    let capabilities = capabilities(protocol, endpoint.get("capabilities"))?;
    let models = manual_models(&endpoint_value["models"], &default_model);
    let supports_images =
        optional_boolean(endpoint.get("supportsImages"), "endpoint.supportsImages")?
            .unwrap_or(false);
    Ok(CreateApiProviderInput {
        proxy: parse_proxy(input)?.unwrap_or_default(),
        template_id,
        label,
        protocol,
        base_url,
        api_key,
        capabilities,
        default_model,
        models,
        supports_images,
        model_discovery: model_discovery(protocol, &endpoint_value["modelDiscovery"]),
    })
}

fn flatten_patch(input: &Value) -> Result<UpdateApiProviderInput> {
    let root = object(input, "API provider")?;
    let revision = root
        .get("revision")
        .map(|value| {
            revision(value)
                .filter(|revision| *revision > 0)
                .ok_or_else(|| DomainError::new_validation("Invalid provider revision"))
        })
        .transpose()?;
    let label = root
        .get("label")
        .map(|label| required_string(label.as_str(), "label"))
        .transpose()?;
    let endpoint = if let Some(value) = root.get("endpoint") {
        let fields = object(value, "endpoint")?;
        let protocol = fields.get("protocol").map(require_protocol).transpose()?;
        let id = fields
            .get("id")
            .map(|id| required_string(id.as_str(), "endpoint.id"))
            .transpose()?;
        let url = fields
            .get("baseUrl")
            .map(|url| normalize_base_url(url.as_str(), "endpoint.baseUrl"))
            .transpose()?;
        let key = fields
            .get("apiKey")
            .map(|key| {
                key.as_str()
                    .map(str::to_owned)
                    .ok_or("endpoint.apiKey must be a string")
            })
            .transpose()?;
        let clear_api_key = optional_boolean(fields.get("clearApiKey"), "endpoint.clearApiKey")?;
        let caps = if let Some(value) = fields.get("capabilities") {
            let protocol = protocol
                .ok_or("endpoint.protocol is required when endpoint.capabilities is patched")?;
            capabilities(protocol, Some(value))?
        } else {
            None
        };
        let default = fields
            .get("defaultModel")
            .map(|value| required_string(value.as_str(), "endpoint.defaultModel"))
            .transpose()?;
        let models = fields
            .get("models")
            .map(|value| manual_models(value, default.as_deref().unwrap_or_default()));
        let supports_images =
            optional_boolean(fields.get("supportsImages"), "endpoint.supportsImages")?;
        let discovery = if let Some(value) = fields.get("modelDiscovery") {
            let protocol = protocol
                .ok_or("endpoint.protocol is required when endpoint.modelDiscovery is patched")?;
            Some(model_discovery(protocol, value))
        } else {
            None
        };
        let changed = id.is_some()
            || url.is_some()
            || key.is_some()
            || clear_api_key.is_some()
            || fields.contains_key("capabilities")
            || default.is_some()
            || models.is_some()
            || supports_images.is_some()
            || discovery.is_some();
        changed.then_some(UpdateApiProviderEndpointInput {
            id,
            base_url: url,
            api_key: key,
            clear_api_key,
            capabilities: caps,
            default_model: default,
            models,
            supports_images,
            model_discovery: discovery,
        })
    } else {
        None
    };
    Ok(UpdateApiProviderInput {
        proxy: parse_proxy(input)?,
        revision,
        label,
        endpoint,
    })
}

#[cfg(test)]
mod uncertainty_tests {
    use garcon_base::json_file_store::AtomicWriteFailure;

    use super::*;

    fn storage_unavailable() -> DomainError {
        DomainError::new(
            ErrorCode::API_PROVIDER_STORAGE_UNAVAILABLE,
            "Unavailable",
            503,
            false,
        )
    }

    #[test]
    fn a_renamed_write_or_unavailable_storage_leaves_the_assignment_unknown() {
        let renamed = AtomicWriteFailure::new(true, Box::new(std::fmt::Error));
        let unrenamed = AtomicWriteFailure::new(false, Box::new(std::fmt::Error));
        let erased: Box<dyn std::error::Error> = Box::new(storage_unavailable());
        let cases: [(StoreError, bool); 6] = [
            (renamed.into(), true),
            (unrenamed.into(), false),
            (storage_unavailable().into(), true),
            (erased.into(), true),
            (DomainError::new_validation("Invalid").into(), false),
            ("Invalid provider assignment".into(), false),
        ];
        for (error, uncertain) in cases {
            assert_eq!(is_uncertain(&error), uncertain, "{error}");
        }
    }
}
