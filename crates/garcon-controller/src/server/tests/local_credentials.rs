use garcon_contract::agent_execution::{AgentCredentialReference, AgentCredentialReferenceKind};
use garcon_interface::{
    errors::{AgentCallError, AgentDeliveryOutcome},
    host::AgentResolveCredentialRequest,
};
use garcon_stores::api_providers::assignments::ApiProviderAssignmentStore;

use super::{super::rollback_fixture::DisposeProbe, *};

#[tokio::test]
async fn credential_adapter_refuses_a_dropped_runtime() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let path = root.path().to_str().unwrap();
            ApiProviderAssignmentStore::initialize_fresh_workspace(root.path())
                .await
                .unwrap();
            let profiles = ProviderProfiles::open(path, Rc::new(SystemClock))
                .await
                .unwrap();
            let executors = ExecutorConfigStore::open(path).await.unwrap();
            let configuration = ProviderConfiguration::open(profiles, root.path(), &executors)
                .await
                .unwrap();
            let credentials = configuration.local_credentials();
            // No controller or listener owns this runtime besides the test.
            let runtime: Rc<dyn ExecutionRuntimeApi> = Rc::new(DisposeProbe::default());
            let weak = Rc::downgrade(&runtime);
            credentials.bind(&runtime);
            drop(runtime);
            assert!(
                weak.upgrade().is_none(),
                "credential adapter retained the dropped runtime"
            );

            let error = credentials
                .resolve_credential(
                    "test",
                    AgentResolveCredentialRequest {
                        reference: AgentCredentialReference {
                            kind: AgentCredentialReferenceKind::ApiProviderEndpoint,
                            api_provider_id: "not-looked-up".into(),
                            endpoint_id: "not-looked-up".into(),
                            revision: 0,
                        },
                        signal: CancellationToken::new(),
                    },
                )
                .await
                .err()
                .expect("dropped runtime did not refuse");
            assert_eq!(
                error.downcast_ref::<AgentCallError>(),
                Some(&AgentCallError::new(
                    AgentDeliveryOutcome::Rejected,
                    "Local executor is unavailable",
                ))
            );
        })
        .await;
}
