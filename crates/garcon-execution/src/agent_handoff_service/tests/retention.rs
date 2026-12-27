use garcon_base::json_file_store::testing::{fail_directory_sync, hold_rename};
use garcon_chats::agent_ownership_journal_format::HandoffPhase;
use garcon_contract::{api_providers::ApiProtocol, trimmed_string::NonEmptyTrimmedString};
use garcon_remote_client::reference_writes::ExecutorReferenceWrites;

use super::*;

const OTHER: &str = "3502b645-222b-49d2-ac39-1c91f9fb1176";
const SOURCE: &str = "3502b645-222b-49d2-ac39-1c91f9fb1175";
const PROFILE: &str = "profile";

struct Fixture {
    service: Rc<AgentHandoffService>,
    runtime: Rc<Runtime>,
    providers: Rc<ApiProviderStore>,
    writes: Rc<ExecutorReferenceWrites>,
}

impl Fixture {
    async fn open(root: &Path) -> Self {
        let writes = Rc::new(ExecutorReferenceWrites::new(|id| {
            assert!([SOURCE, EXECUTOR, OTHER].contains(&id));
            Ok(())
        }));
        let (service, runtime, providers) = service_with_references(
            root,
            &root.join("config"),
            Some(writes.retention_callback()),
        )
        .await;
        Self {
            service,
            runtime,
            providers,
            writes,
        }
    }

    async fn close(self) {
        self.service.shutdown();
        self.service.drain().await;
        self.drain_stores().await;
    }

    async fn drain_stores(self) {
        self.service.deps.registry.drain().await;
        self.runtime.journal.drain().await;
        self.runtime
            .ledger
            .drain_managed_for_shutdown()
            .await
            .unwrap();
        self.providers.drain().await;
    }

    fn revision(&self, provider: &str) -> i64 {
        self.providers
            .get_api_provider(provider)
            .unwrap()
            .unwrap()
            .revision
    }

    async fn assert_protected(&self) {
        let journal = self.runtime.journal.clone();
        let registry = self.service.deps.registry.clone();
        let pending = journal.has_pending(CHAT);
        for id in [SOURCE, EXECUTOR] {
            assert_eq!(journal.references_executor(id), pending);
            assert_eq!(journal.blocks_executor_removal(id), pending);
            if !pending {
                self.writes.assert_no_writes(id).unwrap();
            }
        }
        assert!(!journal.blocks_executor_removal(OTHER));
        self.writes.assert_no_writes(OTHER).unwrap();
        assert_eq!(journal.references_api_provider(PROFILE), pending);
        let checked = Rc::new(Cell::new(false));
        let observed = checked.clone();
        let error = self
            .providers
            .delete_api_provider(PROFILE.into(), self.revision(PROFILE), move |id| {
                observed.set(true);
                Ok(registry.references_api_provider(id) || journal.references_api_provider(id))
            })
            .await
            .unwrap_err();
        assert_eq!(
            error.domain_error().unwrap().code,
            ErrorCode::API_PROVIDER_IN_USE
        );
        if !pending {
            assert!(checked.get());
        }
    }

    async fn assert_provider_lease(&self) {
        let error = self
            .providers
            .delete_api_provider(PROFILE.into(), self.revision(PROFILE), |_| Ok(false))
            .await
            .unwrap_err();
        assert_eq!(
            error.domain_error().unwrap().code,
            ErrorCode::API_PROVIDER_IN_USE
        );
    }

    fn assert_fenced(&self, intent: &AgentHandoffIntent) {
        assert!(self.service.is_pending(intent));
        assert_eq!(self.runtime.reopen_attempts.get(), 0);
        assert_eq!(self.runtime.commits.get(), 0);
        assert!(self.runtime.producer.borrow().is_none());
    }

    async fn recover(&self, root: &Path, intent: &AgentHandoffIntent) {
        let writer = &self.runtime.journal_writer;
        writer
            .discharge
            .replace(Some((intent.operation_id.clone(), 0)));
        let (release, hold) = tokio::sync::oneshot::channel();
        writer.hold_discharge.replace(Some(hold));
        let ((), (live, disk, installed)) =
            tokio::join!(self.service.recover_pending_handoffs(), async {
                writer.discharge_held.notified().await;
                let live = self.runtime.journal.pending_handoffs();
                let disk: Value = garcon_js::json::from_slice(
                    &std::fs::read(root.join("agent-ownership-journal.json")).unwrap(),
                )
                .unwrap();
                self.assert_fenced(intent);
                for id in [SOURCE, EXECUTOR] {
                    assert_eq!(
                        self.writes.assert_no_writes(id).unwrap_err().code,
                        ErrorCode::EXECUTOR_IN_USE
                    );
                }
                self.assert_protected().await;
                self.assert_provider_lease().await;
                let registry = ChatRegistry::open(root).await.unwrap();
                assert_installed(&registry);
                assert_installed(&self.service.deps.registry);
                let installed = self.service.deps.registry.get_chat(CHAT).unwrap();
                release.send(()).unwrap();
                (live, disk, installed)
            });
        let mut committed = intent.clone();
        committed.phase = HandoffPhase::RegistryCommitted;
        let proof = &writer.registry;
        assert_eq!(proof.at_phase.borrow().as_deref(), Some(&installed));
        assert_eq!(proof.at_removal.borrow().as_deref(), Some(&installed));
        assert_eq!(live.as_slice(), std::slice::from_ref(&committed));
        assert_eq!(disk["ownershipIntents"], json!([committed]));
        assert_recovered(&self.service, 2).await;
        assert_eq!(self.runtime.reopen_attempts.get(), 1);
        assert_eq!(self.runtime.commits.get(), 1);
        assert!(
            self.service
                .deps
                .registry
                .chat_ownership(CHAT, EXECUTOR)
                .is_some()
        );
        assert_eq!(writer.discharge_attempts.get(), 1);
        self.assert_protected().await;
        assert_producer_publishes(&self.service, &self.runtime, 3).await;
    }
}

fn assert_installed(registry: &ChatRegistry) {
    let entry = registry.get_chat(CHAT).unwrap();
    assert_eq!(entry.executor_id.as_deref(), Some(EXECUTOR));
    assert_eq!(entry.agent_ownership_epoch, "target-epoch");
    assert_eq!(entry.api_provider_id.as_deref(), Some(PROFILE));
    assert_eq!(entry.model_endpoint_id.as_deref(), Some("route"));
    assert_eq!(entry.model_protocol, Some(ApiProtocol::OpenAiCompatible));
    assert_eq!(entry.model, "target-model");
    assert_eq!(entry.project_path, "/target");
    assert!(entry.agent_session_id.is_none());
    assert_eq!(entry.tags, ["preserved"]);
    assert!(registry.references_api_provider(PROFILE));
}

enum Interruption {
    BeforeRename,
    DirectorySync,
}

async fn seed(root: &Path) -> (Fixture, AgentHandoffIntent) {
    let config = root.join("config");
    std::fs::create_dir(&config).unwrap();
    let providers = [(PROFILE, "route"), ("unrelated", "other-route")].map(|(id, route)| json!({
        "id":id,"revision":1,"label":id,"endpoints":[{
            "id":route,"protocol":"openai-compatible","baseUrl":"https://provider.example.invalid/v1",
            "defaultModel":"target-model","models":[{"value":"target-model","label":"Synthetic"}]
        }]
    }));
    let document = json!({"version":2,"legacyProviderIds":[],"apiProviders":providers});
    std::fs::write(config.join("api-providers.json"), document.to_string()).unwrap();
    let first = Fixture::open(root).await;
    add_configured_source(&first.service, CHAT, |entry| {
        entry.executor_id = OptionalNullable::some(SOURCE.into());
        entry.tags = vec!["preserved".into()];
    })
    .await;
    let destination = ResolvedAgentHandoffTarget {
        api_provider_id: NonEmptyTrimmedString::new(PROFILE),
        model_endpoint_id: NonEmptyTrimmedString::new("route"),
        model_protocol: Some(ApiProtocol::OpenAiCompatible),
        ..target()
    };
    let intent = decide_target(&first.service, CHAT, destination).await;
    assert_eq!(intent.phase, HandoffPhase::CommitDecided);
    first.assert_fenced(&intent);
    first.assert_protected().await;
    (first, intent)
}

async fn simulate_crash_without_final_flush(
    root: &Path,
    fault: &Interruption,
) -> AgentHandoffIntent {
    let (first, intent) = seed(root).await;
    let path = root.join("chats.json");
    let install = hold_rename(&path, 0);
    let ((), retry) = tokio::join!(first.service.recover_pending_handoffs(), async {
        install.entered.await.unwrap();
        first.assert_fenced(&intent);
        first.assert_protected().await;
        first.assert_provider_lease().await;
        let providers = &first.providers;
        assert!(providers.get_api_provider("unrelated").unwrap().is_some());
        let registry = first.service.deps.registry.clone();
        let journal = first.runtime.journal.clone();
        providers
            .delete_api_provider("unrelated".into(), first.revision("unrelated"), move |id| {
                Ok(registry.references_api_provider(id) || journal.references_api_provider(id))
            })
            .await
            .unwrap();
        assert!(providers.get_api_provider("unrelated").unwrap().is_none());
        let retry = hold_rename(&path, 0);
        install
            .release
            .send(Err(std::io::Error::other("Synthetic install failure")))
            .unwrap();
        retry
    });
    retry.entered.await.unwrap();
    first.assert_fenced(&intent);
    first.assert_protected().await;
    let prior = ChatRegistry::open(root).await.unwrap();
    assert_eq!(
        prior.get_chat(CHAT).unwrap().executor_id.as_deref(),
        Some(SOURCE)
    );
    drop(prior);
    first.service.shutdown();
    let sync = match fault {
        Interruption::BeforeRename => {
            retry
                .release
                .send(Err(std::io::Error::other("Synthetic retry failure")))
                .unwrap();
            None
        }
        Interruption::DirectorySync => {
            let sync = fail_directory_sync(root);
            retry.release.send(Ok(())).unwrap();
            Some(sync)
        }
    };
    first.service.drain().await;
    drop(sync);
    first.assert_fenced(&intent);
    first.assert_protected().await;
    let renamed = matches!(fault, Interruption::DirectorySync);
    let evidence = &first.runtime.journal_writer.registry;
    assert_eq!(evidence.failed_after_rename.get(), Some(renamed));
    assert!(evidence.confirmed.borrow().is_none());
    assert_eq!(
        first.runtime.journal.pending_handoffs().as_slice(),
        std::slice::from_ref(&intent)
    );
    let registry = &first.service.deps.registry;
    let live = registry.get_chat(CHAT).unwrap();
    assert_eq!(live.tags, ["preserved"]);
    if renamed {
        assert_installed(registry);
        assert!(registry.chat_ownership(CHAT, EXECUTOR).is_none());
    } else {
        assert_eq!(live.executor_id.as_deref(), Some(SOURCE));
        assert_eq!(live.agent_ownership_epoch, "source-epoch");
    }
    first.drain_stores().await;
    intent
}

async fn interrupted_retry(fault: Interruption) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let intent = simulate_crash_without_final_flush(root, &fault).await;
    let resumed = Fixture::open(root).await;
    assert_eq!(
        resumed.runtime.journal.pending_handoffs().as_slice(),
        std::slice::from_ref(&intent)
    );
    resumed.assert_fenced(&intent);
    resumed.assert_protected().await;
    match fault {
        Interruption::BeforeRename => {
            let entry = resumed.service.deps.registry.get_chat(CHAT).unwrap();
            assert_eq!(entry.executor_id.as_deref(), Some(SOURCE));
            assert!(
                !resumed
                    .service
                    .deps
                    .registry
                    .references_api_provider(PROFILE)
            );
        }
        Interruption::DirectorySync => assert_installed(&resumed.service.deps.registry),
    }
    resumed.recover(root, &intent).await;
    resumed.close().await;

    let clean = Fixture::open(root).await;
    assert!(!clean.runtime.journal.has_pending(CHAT));
    clean.service.recover_pending_handoffs().await;
    assert_recovered(&clean.service, 2).await;
    assert_installed(&clean.service.deps.registry);
    clean.assert_protected().await;
    assert_eq!(clean.runtime.reopen_attempts.get(), 0);
    assert_eq!(clean.runtime.commits.get(), 0);
    clean.close().await;
}

#[tokio::test]
async fn interrupted_install_retains_references_until_restarted_confirmation() {
    run_recovery_case(interrupted_retry(Interruption::BeforeRename)).await;
}

#[tokio::test]
async fn unconfirmed_rename_requires_confirmation_before_restarted_discharge() {
    run_recovery_case(interrupted_retry(Interruption::DirectorySync)).await;
}
