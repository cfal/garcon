use garcon_base::reference_retention::{ReferenceLease, RetainReferences};

use std::cell::Cell;
use std::path::Path;
use std::rc::Rc;

use garcon_base::json_file_store::JsonFileStore;
use garcon_contract::{
    agent_execution::{AgentCredentialReference, AgentCredentialReferenceKind},
    api_providers::{ApiProtocol, ApiProviderAssignmentStatus},
    error_codes::ErrorCode,
};
use garcon_interface::{
    domain_error::as_domain_error,
    errors::{AgentCallError, AgentIntegrationErrorCode},
};
use garcon_js::SystemClock;
use serde::Serialize;
use serde_json::{Value, json};
use tokio::{sync::Notify, task::LocalSet};

use super::access::ApiProviderAccess;
use super::assignments::ApiProviderAssignmentStore;
use super::endpoint_resolver::{
    ApiProviderEndpointResolver, ModelSelectionInput, PreviousModelSelectionInput,
};
use super::service::{ApiProviderService, PreparedDiscovery};
use super::store::{ApiProviderStore, UpdateApiProviderInput};
use super::{Result, UncertainWrite};
use garcon_base::json_file_store::{
    AtomicJsonWriter, AtomicWriteFailure, ReplacementCheck, StoredJsonWriter,
};

mod assignment_store;
mod profile_store;
mod reference_publication;
mod service;

const REMOTE: &str = "11111111-1111-4111-8111-111111111111";

fn create_input() -> Value {
    json!({"label":" Fixture ","templateId":"custom","endpoint":{
        "protocol":"openai-compatible","baseUrl":"provider.example.invalid/v1/",
        "apiKey":{"action":"replace","value":"RustSyntheticKey"},"defaultModel":"base","models":[{"value":"other","label":"Other"}]
    }})
}

#[tokio::test]
async fn provider_storage_failure_omits_model_options_but_denies_selection_and_reference_checks() {
    LocalSet::new()
        .run_until(async {
            for profile_failure in [true, false] {
                let root = tempfile::tempdir().unwrap();
                let dir = root.path().to_str().unwrap();
                seed_assignments(root.path()).await;
                let profile_writer = Rc::new(FaultWriter::default());
                let assignment_writer = Rc::new(FaultWriter::default());
                let profiles = ApiProviderStore::open_with_writer(
                    dir,
                    Rc::new(SystemClock),
                    profile_writer.clone(),
                )
                .await
                .unwrap();
                let assignments =
                    ApiProviderAssignmentStore::open_with_writer(dir, assignment_writer.clone())
                        .await
                        .unwrap();
                assignments.bind_executor_retention(retain_local()).unwrap();
                let access =
                    ApiProviderAccess::new(profiles, assignments, Rc::new(|id| id == "local"));
                let service = ApiProviderService::new(access.clone());
                let provider = service.create(create_input(), "local").await.unwrap().entry;
                let resolver = ApiProviderEndpointResolver::new(
                    access,
                    Rc::new(|_, _| {
                        Ok(vec![
                            garcon_contract::api_providers::ApiProtocol::OpenAiCompatible,
                        ])
                    }),
                );
                let input = ModelSelectionInput {
                    executor_id: None,
                    agent_id: Some("codex"),
                    model: "base",
                    api_provider_id: Some(&provider.id),
                    model_endpoint_id: Some(&provider.endpoints[0].id),
                };
                let captured = resolver.resolve_selection(input).unwrap();
                assert_eq!(resolver.get_model_options("codex", None).unwrap().len(), 2);
                if profile_failure {
                    profile_writer.fail.set(Some(true));
                    assert!(
                        service
                            .update(provider.id.clone(), json!({"label":"After rename"}))
                            .await
                            .is_err()
                    );
                } else {
                    assignment_writer.fail.set(Some(true));
                    assert!(
                        service
                            .unassign("local".into(), provider.id.clone(), None)
                            .await
                            .is_err()
                    );
                }
                assert!(
                    resolver
                        .get_model_options("codex", None)
                        .unwrap()
                        .is_empty()
                );
                for error in [
                    resolver.resolve_selection(input).err().unwrap(),
                    resolver.model_supports_images(input).unwrap_err(),
                    resolver
                        .resolve_endpoint_reference(&captured)
                        .err()
                        .unwrap(),
                ]
                .map(Box::<dyn std::error::Error>::from)
                {
                    assert_eq!(
                        as_domain_error(error.as_ref()).unwrap().code,
                        ErrorCode::API_PROVIDER_STORAGE_UNAVAILABLE
                    );
                }
                let native = resolver
                    .resolve_selection(ModelSelectionInput {
                        api_provider_id: None,
                        model_endpoint_id: None,
                        ..input
                    })
                    .unwrap();
                assert_eq!(native.model, "base");
                assert!(native.endpoint.is_none());
                let historical = resolver.describe_previous(PreviousModelSelectionInput {
                    model: input.model,
                    api_provider_id: input.api_provider_id,
                    model_endpoint_id: input.model_endpoint_id,
                });
                if profile_failure {
                    assert_eq!(
                        as_domain_error(
                            Box::<dyn std::error::Error>::from(historical.err().unwrap()).as_ref()
                        )
                        .unwrap()
                        .code,
                        ErrorCode::API_PROVIDER_STORAGE_UNAVAILABLE
                    );
                } else {
                    assert!(!historical.unwrap().is_local);
                }
            }
        })
        .await;
}

fn retain_local() -> RetainReferences {
    Rc::new(|ids, current| {
        assert!(ids.iter().all(|id| id == "local"));
        assert!(current.is_empty());
        Ok(ReferenceLease::new(|| {}))
    })
}

async fn seed_assignments(root: &Path) {
    ApiProviderAssignmentStore::initialize_fresh_workspace(root)
        .await
        .unwrap();
}

#[tokio::test]
async fn original_and_rust_round_trip_both_provider_files() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let config = root.path().join("config");
            let workspace = root.path().join("workspace");
            tokio::fs::create_dir(&config).await.unwrap();
            tokio::fs::create_dir(&workspace).await.unwrap();
            tokio::fs::write(config.join("api-providers.json"), include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/api-providers-seed.json"))).await.unwrap();
            tokio::fs::write(workspace.join("api-provider-assignments.json"), include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/api-provider-assignments-seed.json"))).await.unwrap();
            let seeded: Value = garcon_js::json::from_str(r#"{"id":"fixture_provider_000001","assignments":{"revision":1,"assignments":{"local":["fixture_provider_000001"]}}}"#).unwrap();
            let id = seeded["id"].as_str().unwrap();
            let clock = Rc::new(garcon_js::ManualClock::new(1_767_225_600_050));
            let profiles = ApiProviderStore::open(config.to_str().unwrap(), clock.clone())
                .await
                .unwrap();
            let assignments = ApiProviderAssignmentStore::open(workspace.to_str().unwrap())
                .await
                .unwrap();
            let profile = profiles.get_api_provider(id).unwrap().unwrap();
            let secrets = profiles
                .read_endpoint_secrets(id, &profile.endpoints[0])
                .await
                .unwrap();
            assert_eq!(secrets.api_key.unwrap().expose(), "BunSyntheticKey");
            assert!(secrets.headers.is_empty());
            assert!(profile.endpoints[0].private_headers.is_empty());
            assert_eq!(profile.endpoints[0].models[0].value, "default");
            assert_eq!(
                profile.public_headers(&profile.endpoints[0])["X-OpenRouter-Title"],
                "Garcon"
            );
            let migrated = tokio::fs::read_to_string(config.join("api-providers.json")).await.unwrap();
            assert!(!migrated.contains("BunSyntheticKey"));
            assert!(!migrated.contains("BunS...cKey"));
            assert!(migrated.contains("\"apiKeyCredential\""));
            assert_eq!(
                serde_json::to_value(assignments.snapshot().unwrap()).unwrap(),
                seeded["assignments"]
            );
            profiles
                .update_api_provider(
                    id.into(),
                    UpdateApiProviderInput {
                        label: Some("Rust renamed".into()),
                        ..Default::default()
                    },
                )
                .await
                .unwrap();
            assignments.bind_executor_retention(retain_local()).unwrap();
            assignments
                .unassign("local".into(), id.into(), None)
                .await
                .unwrap();
            let profiles_file = config.join("api-providers.json");
            let assignments_file = workspace.join("api-provider-assignments.json");
            let prior_profiles = tokio::fs::read(&profiles_file).await.unwrap();
            let prior_assignments = tokio::fs::read(&assignments_file).await.unwrap();
            assignments.set_provider_executors(id.into(), vec![]).await.unwrap();
            assert_eq!(tokio::fs::read(&profiles_file).await.unwrap(), prior_profiles);
            assert_eq!(tokio::fs::read(&assignments_file).await.unwrap(), prior_assignments);
            clock.set(1_767_225_600_100);
            profiles.update_api_provider(id.into(), UpdateApiProviderInput {
                label: Some("Bun renamed".into()),
                revision: Some(2),
                endpoint: Some(super::store::UpdateApiProviderEndpointInput { api_key: Some(crate::credentials::CredentialEdit::Replace(garcon_base::sensitive::SensitiveString::new("synthetic-replacement-key".into()))), ..Default::default() }),
                ..Default::default()
            }).await.unwrap();
            assignments.assign("local".into(), id.into(), None).await.unwrap();
            let updated = tokio::fs::read_to_string(&profiles_file).await.unwrap();
            let generation = profiles.get_api_provider(id).unwrap().unwrap().endpoints[0].api_key.as_ref().unwrap().generation().to_string();
            assert!(!updated.contains("synthetic-replacement-key"));
            assert_eq!(updated.replace(&generation, "GENERATION"), include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/api-providers-updated.json")));
            assert_eq!(tokio::fs::read_to_string(&assignments_file).await.unwrap(), include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/api-provider-assignments-updated.json")));
            let reread: Value = garcon_js::json::from_str(r#"{"bytesMatch":true,"profiles":[{"id":"fixture_provider_000001","revision":3,"label":"Bun renamed","templateId":"openrouter","endpoints":[{"id":"fixture_provider_000001_openai","protocol":"openai-compatible","baseUrl":"https://provider.example.invalid/v1","capabilities":{"chatCompletions":true,"responses":true},"defaultModel":"default","models":[{"value":"default","label":"default"},{"value":"other","label":"Other"}],"supportsImages":true,"hasApiKey":true,"configuredHeaderNames":[],"modelDiscovery":"openrouter-models"}],"createdAt":"2026-01-01T00:00:00.000Z","updatedAt":"2026-01-01T00:00:00.100Z"}],"assignments":{"revision":3,"assignments":{"local":["fixture_provider_000001"]}}}"#).unwrap();
            let profiles = ApiProviderStore::open(config.to_str().unwrap(), Rc::new(SystemClock))
                .await
                .unwrap();
            let assignments = ApiProviderAssignmentStore::open(workspace.to_str().unwrap())
                .await
                .unwrap();
            let profile = profiles.get_api_provider(id).unwrap().unwrap();
            assert_eq!(profile.label, "Bun renamed");
            assert_eq!(profile.revision, 3);
            assert!(profile.endpoints[0].api_key.is_some());
            let credentials = std::fs::read_dir(config.join("credentials/v1/api-providers")).unwrap().count();
            assert_eq!(credentials, 1);
            assert_eq!(
                serde_json::to_value(profiles.redacted_list().unwrap()).unwrap(),
                reread["profiles"]
            );
            assert_eq!(
                serde_json::to_value(assignments.snapshot().unwrap()).unwrap(),
                reread["assignments"]
            );
            #[cfg(unix)]
            for file in [
                config.join("api-providers.json"),
                workspace.join("api-provider-assignments.json"),
            ] {
                use std::os::unix::fs::PermissionsExt;
                assert_eq!(
                    tokio::fs::metadata(file)
                        .await
                        .unwrap()
                        .permissions()
                        .mode()
                        & 0o777,
                    0o600
                );
            }
        })
        .await;
}

#[tokio::test]
async fn migration_grants_only_the_legacy_seed_once_and_missing_current_policy_fails_closed() {
    LocalSet::new().run_until(async {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().to_str().unwrap();
        tokio::fs::write(root.path().join("api-providers.json"), br#"{
          "version": 1,
          "apiProviders": [{"id":"legacy_profile","label":"Legacy","endpoints":[
            {"id":"legacy_openai","protocol":"openai-compatible","baseUrl":"legacy.example.invalid/v1","defaultModel":"base"}
          ]}]
        }"#).await.unwrap();
        let profiles = ApiProviderStore::open(dir, Rc::new(SystemClock)).await.unwrap();
        assert_eq!(profiles.legacy_provider_ids().unwrap(), ["legacy_profile"]);
        assert_eq!(profiles.get_api_provider("legacy_profile").unwrap().unwrap().revision, 1);
        let missing = ApiProviderAssignmentStore::open(dir).await.err().unwrap();
        assert_eq!(missing.to_string(), "Provider assignments are missing. Restore api-provider-assignments.json.");
        ApiProviderAssignmentStore::migrate(dir, &["local".into()], &profiles.legacy_provider_ids().unwrap()).await.unwrap();
        ApiProviderAssignmentStore::migrate(dir, &["local".into(), REMOTE.into()], &["new_profile".into()]).await.unwrap();
        let assignments = ApiProviderAssignmentStore::open(dir).await.unwrap();
        assert!(assignments.allows("local", "legacy_profile").unwrap());
        assert!(!assignments.allows("local", "new_profile").unwrap());
        assert!(!assignments.allows(REMOTE, "legacy_profile").unwrap());

        let path = root.path().join("api-provider-assignments.json");
        tokio::fs::write(&path, br#"{"version":1,"revision":0,"assignments":{"local":["legacy_profile","legacy_profile"]}}"#).await.unwrap();
        let corrupt = ApiProviderAssignmentStore::open(dir).await.err().unwrap();
        assert!(corrupt.to_string().starts_with("State file api-provider-assignments.json is corrupt."));
        assert!(ApiProviderAssignmentStore::migrate(dir, &["local".into()], &["legacy_profile".into()]).await.is_err());
        assert!(!path.exists());
    }).await;
}

#[tokio::test]
async fn model_discovery_needs_only_the_saved_key_while_execution_needs_every_header() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let dir = root.path().to_str().unwrap();
            seed_assignments(root.path()).await;
            let legacy = json!({"version":2,"legacyProviderIds":[],"apiProviders":[{
                "id":"gateway","revision":4,"label":"Gateway","templateId":"custom",
                "createdAt":"2026-01-01T00:00:00.000Z","updatedAt":"2026-01-01T00:00:00.000Z",
                "endpoints":[{"id":"gateway_openai","protocol":"openai-compatible",
                    "baseUrl":"https://gateway.example.invalid/v1","apiKey":"synthetic-saved-key",
                    "defaultModel":"model","models":[],
                    "headers":{"x-gateway-key":"synthetic-saved-header"}}]}]});
            std::fs::write(root.path().join("api-providers.json"), legacy.to_string()).unwrap();
            let profiles = ApiProviderStore::open(dir, Rc::new(SystemClock))
                .await
                .unwrap();
            let assignments = ApiProviderAssignmentStore::open(dir).await.unwrap();
            assignments.bind_executor_retention(retain_local()).unwrap();
            let access = ApiProviderAccess::new(profiles, assignments, Rc::new(|id| id == "local"));
            access
                .assign("local".into(), "gateway".into(), None)
                .await
                .unwrap();
            let endpoint = access
                .store
                .get_api_provider("gateway")
                .unwrap()
                .unwrap()
                .endpoints
                .remove(0);
            let saved = serde_json::to_value(&endpoint).unwrap();
            let header = saved["headerCredentials"]["x-gateway-key"]["generation"]
                .as_str()
                .unwrap();
            std::fs::remove_file(
                root.path()
                    .join("credentials/v1/api-providers")
                    .join(format!("{header}.json")),
            )
            .unwrap();
            let reference = AgentCredentialReference {
                kind: AgentCredentialReferenceKind::ApiProviderEndpoint,
                api_provider_id: "gateway".into(),
                endpoint_id: endpoint.id,
                revision: 4,
            };
            let service = ApiProviderService::new(access.clone());
            let discovery = json!({"protocol":"openai-compatible",
                "baseUrl":"https://gateway.example.invalid/v1",
                "apiProviderId":"gateway","endpointId":reference.endpoint_id,"revision":4});
            let PreparedDiscovery::Request(request) =
                service.prepare_discovery(&discovery, "local").unwrap()
            else {
                panic!("saved key discovery expected")
            };
            let released = access
                .resolve_saved_discovery_credential("local", &reference, &request.target)
                .await
                .unwrap();
            assert_eq!(released.value.expose(), "synthetic-saved-key");
            assert!((released.current)());
            assert!(
                access
                    .resolve_integration_credential(
                        "local",
                        &reference,
                        &[ApiProtocol::OpenAiCompatible],
                    )
                    .await
                    .is_err()
            );
        })
        .await;
}

#[tokio::test]
async fn metadata_revision_assignment_and_provider_identity_are_checked_at_credential_release() {
    LocalSet::new().run_until(async {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().to_str().unwrap();
        seed_assignments(root.path()).await;
        let profiles = ApiProviderStore::open(dir, Rc::new(SystemClock)).await.unwrap();
        let assignments = ApiProviderAssignmentStore::open(dir).await.unwrap();
        assignments.bind_executor_retention(retain_local()).unwrap();
        let access = ApiProviderAccess::new(profiles, assignments, Rc::new(|id| matches!(id, "local" | REMOTE)));
        let service = ApiProviderService::new(access.clone());
        let created = service.create(create_input(), "local").await.unwrap();
        assert_eq!(created.assignment.status, ApiProviderAssignmentStatus::Assigned);
        let id = created.entry.id;
        let reference = AgentCredentialReference {
            kind: AgentCredentialReferenceKind::ApiProviderEndpoint,
            api_provider_id: id.clone(), endpoint_id: created.entry.endpoints[0].id.clone(), revision: 1,
        };
        let resolve = async |executor, reference: &AgentCredentialReference| access.resolve_integration_credential(executor, reference, &[ApiProtocol::OpenAiCompatible]).await;
        let released = resolve("local", &reference).await.unwrap();
        assert_eq!(released.value.api_key, "RustSyntheticKey");
        assert!((released.current)());
        let denied: Box<dyn std::error::Error> = resolve(REMOTE, &reference).await.err().unwrap().into();
        assert_eq!(denied.downcast_ref::<AgentCallError>().unwrap().code, AgentIntegrationErrorCode::API_PROVIDER_UNAVAILABLE);
        let mut wrong_endpoint = reference.clone();
        wrong_endpoint.endpoint_id = "other_openai".into();
        assert!(resolve("local", &wrong_endpoint).await.is_err());

        let discovery = json!({"protocol":"openai-compatible","baseUrl":"https://different.example.invalid/",
            "apiProviderId":id,"endpointId":reference.endpoint_id,"revision":1});
        let PreparedDiscovery::Answer(answer) = service.prepare_discovery(&discovery, "local").unwrap() else { panic!("stored key changed destination") };
        assert_eq!(answer.error.as_deref(), Some("Enter the API key for this base URL before fetching models."));
        let mut discovery = discovery;
        discovery["baseUrl"] = json!("https://provider.example.invalid/alternate");
        let PreparedDiscovery::Request(request) = service.prepare_discovery(&discovery, "local").unwrap() else { panic!("same-origin key denied") };
        let super::service::PreparedDiscoveryCredential::Saved(saved) = request.credential else { panic!("saved key reference expected") };
        assert_eq!(saved, reference);
        let target = request.target;
        let saved_key = access.resolve_saved_discovery_credential("local", &reference, &target).await.unwrap();
        assert_eq!(saved_key.value.expose(), "RustSyntheticKey");
        let mut moved = target.clone();
        moved.base_url = "https://different.example.invalid".into();
        assert!(access.resolve_saved_discovery_credential("local", &reference, &moved).await.is_err());
        for keyless in [
            garcon_contract::api_providers::ModelDiscoveryKind::None,
            garcon_contract::api_providers::ModelDiscoveryKind::OllamaTags,
        ] {
            let mut unauthenticated = target.clone();
            unauthenticated.model_discovery = keyless;
            assert!(access.resolve_saved_discovery_credential("local", &reference, &unauthenticated).await.is_err());
        }
        let mut proxied = target.clone();
        proxied.proxy = garcon_contract::provider_proxy::ProviderProxyPolicy::Direct;
        assert!(access.resolve_saved_discovery_credential("local", &reference, &proxied).await.is_err());
        assert!(access.resolve_saved_discovery_credential(REMOTE, &reference, &target).await.is_err());
        assert!(service.prepare_discovery(&discovery, REMOTE).is_err());

        let updated = service.update(id.clone(), json!({"revision":1,"endpoint":{"apiKey":{"action":"clear"}}})).await.unwrap();
        assert_eq!(updated.entry.revision, 2);
        assert!(!(released.current)());
        assert!(!(saved_key.current)());
        let stale: Box<dyn std::error::Error> = resolve("local", &reference).await.err().unwrap().into();
        assert_eq!(stale.downcast_ref::<AgentCallError>().unwrap().code, AgentIntegrationErrorCode::API_PROVIDER_CONFIGURATION_CHANGED);
        let mut reference = reference;
        reference.revision = 2;
        let keyless = resolve("local", &reference).await.unwrap();
        assert!(keyless.value.api_key.is_empty());
        service.unassign("local".into(), id, None).await.unwrap();
        assert!(!(keyless.current)());
        assert!(resolve("local", &reference).await.is_err());
    }).await;
}

#[derive(Default)]
struct FaultWriter {
    disk: JsonFileStore,
    fail: Cell<Option<bool>>,
    writes: Cell<usize>,
}

impl FaultWriter {
    async fn run(
        &self,
        write: impl Future<Output = std::result::Result<(), AtomicWriteFailure>>,
    ) -> std::result::Result<(), AtomicWriteFailure> {
        self.writes.set(self.writes.get() + 1);
        let fault = self.fail.take();
        let source = "synthetic provider disk failure".into();
        if fault == Some(false) {
            return Err(AtomicWriteFailure::new(false, source));
        }
        write.await?;
        match fault {
            Some(_) => Err(AtomicWriteFailure::new(true, UncertainWrite(source).into())),
            None => Ok(()),
        }
    }
}

#[async_trait::async_trait(?Send)]
impl<T: Serialize> AtomicJsonWriter<T> for FaultWriter {
    async fn write_json(
        &self,
        path: &Path,
        value: &T,
    ) -> std::result::Result<(), AtomicWriteFailure> {
        self.run(self.disk.write_json(path, value)).await
    }
}

#[async_trait::async_trait(?Send)]
impl<T: Serialize> StoredJsonWriter<T> for FaultWriter {
    async fn replace_json(
        &self,
        path: &Path,
        value: &T,
        check: &ReplacementCheck<'_>,
    ) -> std::result::Result<(), AtomicWriteFailure> {
        self.run(self.disk.replace_json(path, value, check)).await
    }
}

#[tokio::test]
async fn assignments_fail_closed_until_executor_reference_retention_is_bound() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            seed_assignments(root.path()).await;
            let assignments = ApiProviderAssignmentStore::open(root.path().to_str().unwrap())
                .await
                .unwrap();
            let path = root.path().join("api-provider-assignments.json");
            let before = tokio::fs::read(&path).await.unwrap();
            let error: Box<dyn std::error::Error> = assignments
                .assign("local".into(), "fixture_provider".into(), None)
                .await
                .unwrap_err()
                .into();
            assert_eq!(
                as_domain_error(error.as_ref()).unwrap().code,
                ErrorCode::API_PROVIDER_STORAGE_UNAVAILABLE,
            );
            assert_eq!(tokio::fs::read(path).await.unwrap(), before);
            assert!(!assignments.allows("local", "fixture_provider").unwrap());
        })
        .await;
}

#[tokio::test]
async fn create_distinguishes_an_uncertain_assignment_from_a_definite_unassigned_profile() {
    LocalSet::new()
        .run_until(async {
            for (renamed, expected) in [
                (false, ApiProviderAssignmentStatus::NotAssigned),
                (true, ApiProviderAssignmentStatus::Unknown),
            ] {
                let root = tempfile::tempdir().unwrap();
                let dir = root.path().to_str().unwrap();
                seed_assignments(root.path()).await;
                let profiles = ApiProviderStore::open(dir, Rc::new(SystemClock))
                    .await
                    .unwrap();
                let writer = Rc::new(FaultWriter::default());
                let assignments = ApiProviderAssignmentStore::open_with_writer(dir, writer.clone())
                    .await
                    .unwrap();
                assignments.bind_executor_retention(retain_local()).unwrap();
                let notified = Rc::new(Cell::new(0));
                let _off = assignments.on_changed({
                    let notified = notified.clone();
                    Rc::new(move || {
                        notified.set(notified.get() + 1);
                        Ok(())
                    })
                });
                let access =
                    ApiProviderAccess::new(profiles, assignments, Rc::new(|id| id == "local"));
                let service = ApiProviderService::new(access.clone());
                writer.fail.set(Some(renamed));
                let made = service.create(create_input(), "local").await.unwrap();
                assert_eq!(made.assignment.status, expected);
                assert_eq!(notified.get(), usize::from(renamed));
                assert!(
                    access
                        .store
                        .get_api_provider(&made.entry.id)
                        .unwrap()
                        .is_some()
                );
                assert!(service.get_catalog("local").unwrap().is_empty());
                if renamed {
                    let error: Box<dyn std::error::Error> =
                        service.management().err().unwrap().into();
                    assert_eq!(
                        as_domain_error(error.as_ref()).unwrap().code,
                        ErrorCode::API_PROVIDER_STORAGE_UNAVAILABLE
                    );
                } else {
                    assert!(
                        service
                            .management()
                            .unwrap()
                            .assignments
                            .assignments
                            .is_empty()
                    );
                }
                let reopened = ApiProviderAssignmentStore::open(dir).await.unwrap();
                assert_eq!(reopened.allows("local", &made.entry.id).unwrap(), renamed);
            }
        })
        .await;
}

#[tokio::test]
async fn queued_assignment_changes_recheck_authority_and_hold_references_through_publication() {
    #[derive(Default)]
    struct PausedWriter {
        started: Notify,
        resume: Notify,
    }

    #[async_trait::async_trait(?Send)]
    impl<T: Serialize> AtomicJsonWriter<T> for PausedWriter {
        async fn write_json(
            &self,
            path: &Path,
            value: &T,
        ) -> std::result::Result<(), AtomicWriteFailure> {
            self.started.notify_one();
            self.resume.notified().await;
            JsonFileStore::default().write_json(path, value).await
        }
    }

    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            seed_assignments(root.path()).await;
            let writer = Rc::new(PausedWriter::default());
            let store = ApiProviderAssignmentStore::open_with_writer(
                root.path().to_str().unwrap(),
                writer.clone(),
            )
            .await
            .unwrap();
            let protected = Rc::new(Cell::new(false));
            let retain: RetainReferences = Rc::new({
                let protected = protected.clone();
                move |ids, current| {
                    assert_eq!(ids, ["local", REMOTE]);
                    assert!(current.is_empty());
                    assert!(!protected.replace(true));
                    let protected = protected.clone();
                    Ok(ReferenceLease::new(move || {
                        assert!(protected.replace(false))
                    }))
                }
            });
            store.bind_executor_retention(retain).unwrap();
            let notifications = Rc::new(Cell::new(0));
            let _off = store.on_changed({
                let protected = protected.clone();
                let notifications = notifications.clone();
                Rc::new(move || {
                    assert!(protected.get());
                    notifications.set(notifications.get() + 1);
                    Ok(())
                })
            });
            let first = tokio::task::spawn_local({
                let store = store.clone();
                async move {
                    store
                        .set_provider_executors(
                            "provider_a".into(),
                            vec!["local".into(), REMOTE.into()],
                        )
                        .await
                }
            });
            writer.started.notified().await;
            assert!(protected.get());
            assert_eq!(store.snapshot().unwrap().revision, 0);

            let current = Rc::new(Cell::new(true));
            let checked = Rc::new(Cell::new(0));
            let second = tokio::task::spawn_local({
                let store = store.clone();
                let current = current.clone();
                let checked = checked.clone();
                async move {
                    store
                        .assign(
                            "local".into(),
                            "provider_b".into(),
                            Some(Box::new(move || {
                                checked.set(checked.get() + 1);
                                if current.get() {
                                    Ok(())
                                } else {
                                    Err("delegated authority retired".into())
                                }
                            })),
                        )
                        .await
                }
            });
            tokio::task::yield_now().await;
            tokio::task::yield_now().await;
            assert_eq!(checked.get(), 0);
            current.set(false);
            writer.resume.notify_one();
            first.await.unwrap().unwrap();
            assert!(!protected.get());
            let error = second.await.unwrap().unwrap_err();
            assert_eq!(error.to_string(), "delegated authority retired");
            assert_eq!(checked.get(), 1);
            assert_eq!(notifications.get(), 1);
            let snapshot = store.snapshot().unwrap();
            assert_eq!(snapshot.revision, 1);
            assert_eq!(snapshot.assignments[REMOTE], ["provider_a"]);
        })
        .await;
}

#[tokio::test]
async fn reference_writes_block_deletion_and_uncertain_profiles_are_not_published() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let dir = root.path().to_str().unwrap();
            seed_assignments(root.path()).await;
            let writer = Rc::new(FaultWriter::default());
            let store =
                ApiProviderStore::open_with_writer(dir, Rc::new(SystemClock), writer.clone())
                    .await
                    .unwrap();
            let assignments = ApiProviderAssignmentStore::open(dir).await.unwrap();
            assignments.bind_executor_retention(retain_local()).unwrap();
            let service = ApiProviderService::new(ApiProviderAccess::new(
                store.clone(),
                assignments,
                Rc::new(|id| id == "local"),
            ));
            let made = service.create(create_input(), "local").await.unwrap();
            let id = made.entry.id.clone();
            let release = store
                .retain_references(std::slice::from_ref(&id), &[])
                .unwrap();
            let error: Box<dyn std::error::Error> = service
                .delete(id.clone(), made.entry.revision, |_| Ok(false))
                .await
                .unwrap_err()
                .into();
            assert_eq!(
                as_domain_error(error.as_ref()).unwrap().code,
                ErrorCode::API_PROVIDER_IN_USE
            );
            drop(release);

            let count = Rc::new(Cell::new(0));
            let _off = store.on_changed({
                let count = count.clone();
                Rc::new(move || {
                    count.set(count.get() + 1);
                    Ok(())
                })
            });
            writer.fail.set(Some(false));
            assert!(
                service
                    .update(id.clone(), json!({"label":"definite"}))
                    .await
                    .is_err()
            );
            assert_eq!(
                store.get_api_provider(&id).unwrap().unwrap().label,
                "Fixture"
            );
            writer.fail.set(Some(true));
            assert!(
                service
                    .update(id.clone(), json!({"label":"uncertain"}))
                    .await
                    .is_err()
            );
            assert!(store.get_api_provider(&id).is_err());
            assert_eq!(count.get(), 2);
            let reopened = ApiProviderStore::open(dir, Rc::new(SystemClock))
                .await
                .unwrap();
            assert_eq!(
                reopened.get_api_provider(&id).unwrap().unwrap().label,
                "uncertain"
            );
        })
        .await;
}

#[tokio::test]
async fn unsupported_endpoint_fields_are_refused_without_changing_the_profile() {
    LocalSet::new().run_until(async {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().to_str().unwrap();
        seed_assignments(root.path()).await;
        let profiles = ApiProviderStore::open(dir, Rc::new(SystemClock)).await.unwrap();
        let assignments = ApiProviderAssignmentStore::open(dir).await.unwrap();
        assignments.bind_executor_retention(retain_local()).unwrap();
        let access = ApiProviderAccess::new(profiles.clone(), assignments, Rc::new(|id| id == "local"));
        let service = ApiProviderService::new(access);
        let created = service.create(create_input(), "local").await.unwrap();
        let id = created.entry.id.clone();
        let endpoint = created.entry.endpoints[0].id.clone();
        for edit in [
            json!({"revision":1,"endpoint":{"clearApiKey":true}}),
            json!({"revision":1,"endpoint":{"id":endpoint,"clearApiKey":true}}),
            json!({"revision":1,"endpoint":{"id":endpoint,"defaultModel":"base","headers":{"x-key":"synthetic"}}}),
        ] {
            let refused = service.update(id.clone(), edit.clone()).await.err().unwrap();
            assert!(refused.to_string().ends_with("is not supported"), "{edit}: {refused}");
            let stored = profiles.get_api_provider(&id).unwrap().unwrap();
            assert_eq!(stored.revision, 1);
            assert!(stored.endpoints[0].api_key.is_some());
        }
        let mut input = create_input();
        input["endpoint"]["apiKeyLabel"] = json!("synth...key");
        assert!(service.create(input, "local").await.err().unwrap().to_string().ends_with("is not supported"));
        assert_eq!(profiles.list().unwrap().len(), 1);
    }).await;
}
