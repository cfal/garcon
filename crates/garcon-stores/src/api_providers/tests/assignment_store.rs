use super::*;

const OTHER: &str = "22222222-2222-4222-8222-222222222222";

#[cfg(target_os = "linux")]
#[tokio::test]
async fn failed_assignment_seed_write_does_not_report_initialization() {
    use garcon_cases::child_test::{file_size_limited_test_dir, run_file_size_limited_test};
    use std::io::ErrorKind;

    use super::super::assignments::ASSIGNMENT_FILE;

    if let Some(dir) = file_size_limited_test_dir() {
        let result = ApiProviderAssignmentStore::initialize_fresh_workspace(&dir).await;
        let length = std::fs::metadata(dir.join(ASSIGNMENT_FILE)).unwrap().len();
        assert!(
            matches!(&result, Err(error) if error.kind() == ErrorKind::FileTooLarge),
            "expected the seed write error, got {result:?}; seed length: {length}"
        );
        assert_eq!(length, 0, "a failed exclusive seed remains fail-closed");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    run_file_size_limited_test(
        "api_providers::tests::assignment_store::failed_assignment_seed_write_does_not_report_initialization",
        dir.path(),
    )
    .await;
}

struct Fixture {
    root: tempfile::TempDir,
    store: Rc<ApiProviderStore>,
    assignments: Rc<ApiProviderAssignmentStore>,
    access: Rc<ApiProviderAccess>,
    service: Rc<ApiProviderService>,
    profile: garcon_contract::api_providers::ApiProviderCatalogEntry,
    reference: AgentCredentialReference,
    profile_writer: Rc<FaultWriter>,
    assignment_writer: Rc<FaultWriter>,
}

impl Fixture {
    async fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        seed_assignments(root.path()).await;
        let dir = root.path().to_str().unwrap();
        let profile_writer = Rc::new(FaultWriter::default());
        let assignment_writer = Rc::new(FaultWriter::default());
        let store =
            ApiProviderStore::open_with_writer(dir, Rc::new(SystemClock), profile_writer.clone())
                .await
                .unwrap();
        let assignments =
            ApiProviderAssignmentStore::open_with_writer(dir, assignment_writer.clone())
                .await
                .unwrap();
        assignments
            .bind_executor_retention(Rc::new(|_, _| Ok(ReferenceLease::new(|| {}))))
            .unwrap();
        let access = ApiProviderAccess::new(
            store.clone(),
            assignments.clone(),
            Rc::new(|id| matches!(id, "local" | REMOTE | OTHER)),
        );
        let service = ApiProviderService::new(access.clone());
        let mut input = create_input();
        input["executorIds"] = json!([]);
        let profile = service.create(input, "local").await.unwrap().entry;
        let reference = AgentCredentialReference {
            kind: AgentCredentialReferenceKind::ApiProviderEndpoint,
            api_provider_id: profile.id.clone(),
            endpoint_id: profile.endpoints[0].id.clone(),
            revision: profile.revision,
        };
        Self {
            root,
            store,
            assignments,
            access,
            service,
            profile,
            reference,
            profile_writer,
            assignment_writer,
        }
    }

    async fn grant(&self, executor: &str) {
        self.access
            .assign(executor.into(), self.profile.id.clone(), None)
            .await
            .unwrap();
    }

    async fn reopen_assignments(&self) -> Rc<ApiProviderAssignmentStore> {
        ApiProviderAssignmentStore::open(self.root.path().to_str().unwrap())
            .await
            .unwrap()
    }

    fn credential(&self, executor: &str) -> Result<String> {
        Ok(self
            .access
            .resolve_integration_credential(
                executor,
                &self.reference,
                &[ApiProtocol::OpenAiCompatible],
            )?
            .value)
    }
}

#[tokio::test]
async fn explicit_grants_include_local_inherit_all_endpoints_and_persist_independent_concurrent_changes()
 {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::new().await;
            assert!(f.access.list("local").unwrap().is_empty());
            assert!(
                f.credential(REMOTE)
                    .unwrap_err()
                    .to_string()
                    .contains("unavailable")
            );
            tokio::join!(f.grant("local"), f.grant(REMOTE));
            let revision = f.assignments.snapshot().unwrap().revision;
            f.grant(REMOTE).await;
            assert_eq!(f.assignments.snapshot().unwrap().revision, revision);
            assert_eq!(f.credential(REMOTE).unwrap(), "RustSyntheticKey");
            let denied: Box<dyn std::error::Error> = f.credential(OTHER).unwrap_err().into();
            let denied = denied.downcast_ref::<AgentCallError>().unwrap();
            assert_eq!(
                denied.code,
                AgentIntegrationErrorCode::API_PROVIDER_UNAVAILABLE
            );
            assert_eq!(
                denied.outcome,
                garcon_interface::errors::AgentDeliveryOutcome::Rejected
            );

            f.assignments
                .unassign(REMOTE.into(), f.profile.id.clone(), None)
                .await
                .unwrap();
            assert_eq!(f.credential("local").unwrap(), "RustSyntheticKey");
            let reopened = f.reopen_assignments().await;
            assert_eq!(
                reopened.snapshot().unwrap(),
                f.assignments.snapshot().unwrap()
            );
            reopened.prune(vec![]).await.unwrap();
            assert!(
                !reopened
                    .snapshot()
                    .unwrap()
                    .assignments
                    .contains_key(REMOTE)
            );
            assert!(reopened.allows("local", &f.profile.id).unwrap());
        })
        .await;
}

#[tokio::test]
async fn assignment_write_failure_never_reports_or_authorizes_a_grant_renamed_s() {
    LocalSet::new()
        .run_until(async {
            for renamed in [false, true] {
                let f = Fixture::new().await;
                f.assignment_writer.fail.set(Some(renamed));
                let failure = f
                    .assignments
                    .assign(REMOTE.into(), f.profile.id.clone(), None)
                    .await
                    .unwrap_err();
                assert!(
                    failure
                        .to_string()
                        .contains("synthetic provider disk failure")
                );
                if renamed {
                    let error: Box<dyn std::error::Error> = f
                        .assignments
                        .allows(REMOTE, &f.profile.id)
                        .unwrap_err()
                        .into();
                    assert_eq!(
                        as_domain_error(error.as_ref()).unwrap().code,
                        ErrorCode::API_PROVIDER_STORAGE_UNAVAILABLE
                    );
                } else {
                    assert!(!f.assignments.allows(REMOTE, &f.profile.id).unwrap());
                }
                assert!(f.credential(REMOTE).is_err());
                assert_eq!(
                    f.reopen_assignments()
                        .await
                        .allows(REMOTE, &f.profile.id)
                        .unwrap(),
                    renamed
                );
            }
        })
        .await;
}

#[tokio::test]
async fn batch_write_failure_does_not_publish_an_executor_set_renamed_s() {
    LocalSet::new()
        .run_until(async {
            for renamed in [false, true] {
                let f = Fixture::new().await;
                f.grant("local").await;
                let before = f.assignments.snapshot().unwrap();
                f.assignment_writer.fail.set(Some(renamed));
                let failure = f
                    .access
                    .set_assignments(
                        f.profile.id.clone(),
                        vec![REMOTE.into(), OTHER.into()],
                        f.profile.revision,
                    )
                    .await
                    .unwrap_err();
                assert!(
                    failure
                        .to_string()
                        .contains("synthetic provider disk failure")
                );
                if renamed {
                    let error: Box<dyn std::error::Error> =
                        f.assignments.snapshot().unwrap_err().into();
                    assert_eq!(
                        as_domain_error(error.as_ref()).unwrap().code,
                        ErrorCode::API_PROVIDER_STORAGE_UNAVAILABLE
                    );
                    assert!(f.credential("local").is_err());
                } else {
                    assert_eq!(f.assignments.snapshot().unwrap(), before);
                    assert_eq!(f.credential("local").unwrap(), "RustSyntheticKey");
                }
                assert!(f.credential(REMOTE).is_err());
                assert!(f.credential(OTHER).is_err());
                let disk = f.reopen_assignments().await;
                for (executor, allowed) in
                    [("local", !renamed), (REMOTE, renamed), (OTHER, renamed)]
                {
                    assert_eq!(disk.allows(executor, &f.profile.id).unwrap(), allowed);
                }
            }
        })
        .await;
}

#[tokio::test]
async fn profile_deletion_fails_closed_on_uncertain_persistence_renamed_s() {
    LocalSet::new()
        .run_until(async {
            for renamed in [false, true] {
                let f = Fixture::new().await;
                f.grant(REMOTE).await;
                let policy = f.assignments.snapshot().unwrap();
                f.profile_writer.fail.set(Some(renamed));
                let failure = f
                    .store
                    .delete_api_provider(f.profile.id.clone(), |_| Ok(false))
                    .await
                    .unwrap_err();
                assert!(
                    failure
                        .to_string()
                        .contains("synthetic provider disk failure")
                );
                assert_eq!(f.assignments.snapshot().unwrap(), policy);
                if renamed {
                    assert!(
                        f.credential(REMOTE)
                            .unwrap_err()
                            .to_string()
                            .contains("durability")
                    );
                    let result = f
                        .store
                        .retain_references(std::slice::from_ref(&f.profile.id), &[]);
                    assert!(result.err().unwrap().to_string().contains("durability"));
                } else {
                    assert_eq!(f.credential(REMOTE).unwrap(), "RustSyntheticKey");
                }
                let reopened =
                    ApiProviderStore::open(f.root.path().to_str().unwrap(), Rc::new(SystemClock))
                        .await
                        .unwrap();
                assert_eq!(
                    reopened.get_api_provider(&f.profile.id).unwrap().is_none(),
                    renamed
                );
            }
        })
        .await;
}

#[tokio::test]
async fn a_partial_s_can_retry_assignments_without_rewriting_the_profile() {
    LocalSet::new().run_until(async {
        for create in [true,false] {
            let f = Fixture::new().await;
            let executor_ids = json!(["local", REMOTE]);
            f.assignment_writer.fail.set(Some(false));
            let (profile, outcome) = if create {
                let mut input = create_input();
                input["executorIds"] = executor_ids.clone();
                let saved = f.service.create(input, "local").await.unwrap();
                (saved.entry, saved.assignment)
            } else {
                let saved = f.service.update(f.profile.id.clone(), json!({
                    "revision":f.profile.revision,"label":"Updated account","executorIds":executor_ids,
                })).await.unwrap();
                (saved.entry, saved.assignment.unwrap())
            };
            assert_eq!(outcome.status, ApiProviderAssignmentStatus::NotAssigned);
            let original = f.store.get_api_provider(&profile.id).unwrap().unwrap();
            let writes = f.profile_writer.writes.get();
            let retried = f.service.update(profile.id.clone(), json!({
                "revision":profile.revision,"executorIds":executor_ids
            })).await.unwrap();
            assert_eq!(retried.assignment.unwrap().status, ApiProviderAssignmentStatus::Assigned);
            assert_eq!(f.profile_writer.writes.get(), writes);
            assert_eq!(
                serde_json::to_vec(&f.store.get_api_provider(&profile.id).unwrap().unwrap()).unwrap(),
                serde_json::to_vec(&original).unwrap(),
            );
            let catalog = f.access.list(REMOTE).unwrap();
            assert_eq!(catalog.len(), 1);
            assert_eq!(catalog[0].id, profile.id);
        }
    }).await;
}

#[tokio::test]
async fn replaces_one_profile_executor_set_in_one_write_without_disturbing_other_profiles() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::new().await;
            let mut input = create_input();
            input["label"] = json!("Second account");
            let second = f.service.create(input, OTHER).await.unwrap().entry;
            let revision = f.assignments.snapshot().unwrap().revision;
            let baseline = f.assignment_writer.writes.get();
            let change = |profile: &garcon_contract::api_providers::ApiProviderCatalogEntry,
                          ids: Vec<&str>| {
                f.access.set_assignments(
                    profile.id.clone(),
                    ids.into_iter().map(str::to_owned).collect(),
                    profile.revision,
                )
            };
            change(&f.profile, vec!["local", REMOTE]).await.unwrap();
            assert_eq!(f.assignment_writer.writes.get(), baseline + 1);
            assert_eq!(f.assignments.snapshot().unwrap().revision, revision + 1);
            change(&f.profile, vec![REMOTE, "local"]).await.unwrap();
            assert_eq!(f.assignment_writer.writes.get(), baseline + 1);
            assert!(f.assignments.allows(OTHER, &second.id).unwrap());

            let (first, second_change) = tokio::join!(
                change(&f.profile, vec![OTHER]),
                change(&second, vec!["local", REMOTE]),
            );
            first.unwrap();
            second_change.unwrap();
            let snapshot = f.assignments.snapshot().unwrap();
            assert_eq!(snapshot.assignments.len(), 3);
            assert_eq!(snapshot.assignments["local"], [second.id.as_str()]);
            assert_eq!(snapshot.assignments[REMOTE], [second.id.as_str()]);
            assert_eq!(snapshot.assignments[OTHER], [f.profile.id.as_str()]);
            change(&f.profile, vec![]).await.unwrap();
            let removed = f.assignments.snapshot().unwrap();
            change(&f.profile, vec![]).await.unwrap();
            assert_eq!(f.assignments.snapshot().unwrap(), removed);
        })
        .await;
}

#[tokio::test]
async fn rejects_malformed_or_unknown_executor_sets_before_modifying_the_profile_or_assignments() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::new().await;
            let path = f.root.path();
            let profile_file = path.join("api-providers.json");
            let policy_file = path.join("api-provider-assignments.json");
            let profiles = tokio::fs::read(&profile_file).await.unwrap();
            let policy = tokio::fs::read(&policy_file).await.unwrap();
            let snapshot = f.assignments.snapshot().unwrap();
            for executor_ids in [
                Value::Null,
                json!("local"),
                json!(["local", "local"]),
                json!(["invalid"]),
                json!(["44444444-4444-4444-8444-444444444444"]),
            ] {
                let mut input = create_input();
                input["label"] = json!("Must not save");
                input["executorIds"] = executor_ids;
                let create = f
                    .service
                    .create(input.clone(), "local")
                    .await
                    .err()
                    .unwrap();
                let update = f
                    .service
                    .update(f.profile.id.clone(), input)
                    .await
                    .err()
                    .unwrap();
                for error in [create, update].map(Box::<dyn std::error::Error>::from) {
                    let code = as_domain_error(error.as_ref()).unwrap().code;
                    assert!(
                        matches!(
                            code,
                            ErrorCode::VALIDATION_FAILED | ErrorCode::EXECUTOR_NOT_FOUND
                        ),
                        "{error}"
                    );
                }
                assert_eq!(tokio::fs::read(&profile_file).await.unwrap(), profiles);
                assert_eq!(tokio::fs::read(&policy_file).await.unwrap(), policy);
            }
            assert_eq!(f.store.list().unwrap().len(), 1);
            assert_eq!(f.assignments.snapshot().unwrap(), snapshot);
        })
        .await;
}

#[tokio::test]
async fn one_controller_serializes_concurrent_profile_mutations() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::new().await;
            let create = |label| {
                let mut input = create_input();
                input["label"] = json!(label);
                input["executorIds"] = json!([]);
                f.service.create(input, "local")
            };
            let (first, second) = tokio::join!(create("First account"), create("Second account"));
            first.unwrap();
            second.unwrap();
            let mut labels: Vec<_> = f
                .store
                .list()
                .unwrap()
                .into_iter()
                .map(|profile| profile.label)
                .collect();
            labels.sort();
            assert_eq!(labels, ["First account", "Fixture", "Second account"]);
        })
        .await;
}

#[tokio::test]
async fn long_labels_generate_readable_bounded_s_identities() {
    LocalSet::new()
        .run_until(async {
            for protocol in ["openai-compatible", "anthropic-messages"] {
                let f = Fixture::new().await;
                for length in [51, 64, 1000] {
                    let mut input = create_input();
                    let label = "a".repeat(length);
                    input["label"] = json!(label);
                    input["endpoint"]["protocol"] = json!(protocol);
                    input["executorIds"] = json!([]);
                    let profile = f.service.create(input, "local").await.unwrap().entry;
                    assert!(profile.endpoints[0].id.len() <= 64);
                    assert!(profile.endpoints[0].id.starts_with('a'));
                    assert_eq!(
                        f.store
                            .get_api_provider(&profile.id)
                            .unwrap()
                            .unwrap()
                            .label,
                        label
                    );
                }
                let reopened =
                    ApiProviderStore::open(f.root.path().to_str().unwrap(), Rc::new(SystemClock))
                        .await
                        .unwrap();
                assert_eq!(reopened.list().unwrap().len(), 4);
            }
        })
        .await;
}

#[tokio::test]
async fn missing_historical_model_classification_cannot_authorize_switching_a_local_session_to_cloud()
 {
    LocalSet::new().run_until(async {
        let f = Fixture::new().await;
        f.grant(REMOTE).await;
        f.service.update(f.profile.id.clone(), json!({
            "endpoint":{"models":[{"value":"base","label":"Synthetic","isLocal":true}]},
        })).await.unwrap();
        let resolver = ApiProviderEndpointResolver::new(f.access.clone(), Rc::new(|_,_| Ok(vec![
            garcon_contract::api_providers::ApiProtocol::OpenAiCompatible,
        ])));
        let selection = PreviousModelSelectionInput {
            model:"base",api_provider_id:Some(&f.profile.id),model_endpoint_id:Some(&f.reference.endpoint_id),
        };
        assert!(resolver.describe_previous(selection).unwrap().is_local);
        f.service.update(f.profile.id.clone(), json!({
            "endpoint":{"defaultModel":"replacement","models":[{"value":"replacement","label":"Replacement"}]},
        })).await.unwrap();
        let error = resolver.describe_previous(selection).err().unwrap();
        assert!(error.to_string().contains("classification is unknown"), "{error}");
    }).await;
}

#[tokio::test]
async fn catalog_listing_does_not_suppress_executor_errors() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::new().await;
            let resolver =
                ApiProviderEndpointResolver::new(f.access.clone(), Rc::new(|_, _| Ok(vec![])));
            let id = "44444444-4444-4444-8444-444444444444";
            let error: Box<dyn std::error::Error> = resolver
                .get_model_options("codex", Some(id))
                .unwrap_err()
                .into();
            assert_eq!(
                as_domain_error(error.as_ref()).unwrap().code,
                ErrorCode::EXECUTOR_NOT_FOUND
            );
        })
        .await;
}

#[tokio::test]
async fn migration_grants_only_the_legacy_seed_once_never_newer_profiles_or_executors() {
    LocalSet::new().run_until(async {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().to_str().unwrap();
        tokio::fs::write(root.path().join("api-providers.json"), br#"{
            "version":1,"apiProviders":[{"id":"legacy_profile","label":"Legacy","endpoints":[
              {"id":"legacy_openai","protocol":"openai-compatible","baseUrl":"legacy.example.invalid/v1","defaultModel":"base"}
            ]}]
        }"#).await.unwrap();
        let profiles = ApiProviderStore::open(dir, Rc::new(SystemClock)).await.unwrap();
        let legacy = profiles.legacy_provider_ids().unwrap();
        assert_eq!(legacy, ["legacy_profile"]);
        let work = root.path().join("migrated");
        let workspace = work.to_str().unwrap();
        ApiProviderAssignmentStore::migrate(workspace, &["local".into(),REMOTE.into()], &legacy).await.unwrap();
        let assignments = ApiProviderAssignmentStore::open(workspace).await.unwrap();
        assignments.bind_executor_retention(Rc::new(|_, _| Ok(ReferenceLease::new(|| {})))).unwrap();
        let access = ApiProviderAccess::new(profiles.clone(), assignments.clone(), Rc::new(|id| matches!(id,"local" | REMOTE | OTHER)));
        let service = ApiProviderService::new(access);
        let mut input = create_input();
        input["executorIds"] = json!([]);
        let newer = service.create(input, "local").await.unwrap().entry.id;
        assert_eq!(profiles.legacy_provider_ids().unwrap(), legacy);
        assert!(assignments.allows(REMOTE, "legacy_profile").unwrap());
        assert!(!assignments.allows(REMOTE, &newer).unwrap());
        assert!(!assignments.allows(OTHER, "legacy_profile").unwrap());
        assignments.unassign(REMOTE.into(), "legacy_profile".into(), None).await.unwrap();
        ApiProviderAssignmentStore::migrate(workspace, &["local".into(),REMOTE.into(),OTHER.into()], &legacy).await.unwrap();
        let reopened = ApiProviderAssignmentStore::open(workspace).await.unwrap();
        assert!(reopened.allows("local", "legacy_profile").unwrap());
        assert!(!reopened.allows(REMOTE, "legacy_profile").unwrap());
        assert!(!reopened.allows(OTHER, "legacy_profile").unwrap());
    }).await;
}

#[tokio::test]
async fn fresh_assignment_initialization_survives_a_later_startup_failure_without_legacy_grants() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().to_str().unwrap();
    seed_assignments(root.path()).await;
    ApiProviderAssignmentStore::migrate(
        dir,
        &["local".into(), REMOTE.into()],
        &["legacy_profile".into()],
    )
    .await
    .unwrap();
    let store = ApiProviderAssignmentStore::open(dir).await.unwrap();
    assert_eq!(store.snapshot().unwrap().revision, 0);
    assert!(store.snapshot().unwrap().assignments.is_empty());
    assert!(!store.allows("local", "legacy_profile").unwrap());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(root.path().join("api-provider-assignments.json"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    assert_eq!(
        ApiProviderAssignmentStore::initialize_fresh_workspace(root.path())
            .await
            .unwrap_err()
            .kind(),
        std::io::ErrorKind::AlreadyExists,
    );
}

#[tokio::test]
async fn a_crash_during_the_first_assignment_write_fails_closed_and_empty_policy_recovery_grants_nothing()
 {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("api-provider-assignments.json");
    let dir = root.path().to_str().unwrap();
    let executors = ["local".into(), REMOTE.into()];
    let legacy = ["legacy_profile".into()];
    tokio::fs::write(&path, []).await.unwrap();
    for _ in 0..2 {
        let error = ApiProviderAssignmentStore::migrate(dir, &executors, &legacy)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("corrupt"));
    }
    assert!(ApiProviderAssignmentStore::open(dir).await.is_err());
    let quarantine = std::fs::read_dir(root.path())
        .unwrap()
        .filter_map(std::result::Result::ok)
        .find(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .starts_with("api-provider-assignments.json.corrupt-")
        })
        .unwrap();
    tokio::fs::write(&path, br#"{"version":1,"revision":0,"assignments":{}}"#)
        .await
        .unwrap();
    ApiProviderAssignmentStore::migrate(dir, &executors, &legacy)
        .await
        .unwrap();
    let recovered = ApiProviderAssignmentStore::open(dir).await.unwrap();
    assert_eq!(recovered.snapshot().unwrap().revision, 0);
    assert!(recovered.snapshot().unwrap().assignments.is_empty());
    assert!(!recovered.allows("local", "legacy_profile").unwrap());
    assert!(tokio::fs::read(quarantine.path()).await.unwrap().is_empty());
}
