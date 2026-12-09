use std::cell::Cell;

use garcon_base::errors::is_abort_error;
use garcon_contract::{
    agent_execution::AgentEndpointSelection,
    agent_integration::AgentSettingsEnvelope,
    agents::{
        DIRECT_ANTHROPIC_COMPATIBLE_AGENT_ID as ANTHROPIC,
        DIRECT_OPENAI_CHAT_COMPLETIONS_COMPATIBLE_AGENT_ID as OPENAI,
    },
    api_providers::{ApiProtocol, ApiProviderModelDiscoveryResponse},
    chat_modes::ThinkingMode,
};
use garcon_controller::server::LocalCredentials;
use garcon_interface::{
    abort_signal::AbortSignal,
    execution_runtime::{ApiProviderDiscoveryRequest, ExecutionProjectService, ExecutorInfo},
    files::ExecutionFilesService,
    git::{ExecutionGhService, ExecutionGitService},
    host::AgentResolvedCredential,
    integration::AgentIntegration,
    resources::ExecutorCallOptions,
    services::AgentSingleQueryRequest,
    terminals::ExecutionTerminalService,
};
use garcon_js::json::Opaque;

use super::*;

struct ObserveLookup {
    inner: Rc<dyn ExecutionRuntimeApi>,
    lookups: RefCell<Vec<String>>,
    cancel_on_return: Cell<bool>,
}

#[async_trait::async_trait(?Send)]
impl ExecutionRuntimeApi for ObserveLookup {
    fn id(&self) -> &str {
        self.inner.id()
    }

    fn availability(&self) -> ExecutorAvailability {
        self.inner.availability()
    }

    async fn get_info(&self, options: Option<ExecutorCallOptions>) -> ExecutorResult<ExecutorInfo> {
        self.inner.get_info(options).await
    }

    async fn get_agent_integration(
        &self,
        agent: &str,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Rc<AgentIntegration>> {
        self.lookups.borrow_mut().push(agent.into());
        let result = self
            .inner
            .get_agent_integration(agent, options.clone())
            .await?;
        if self.cancel_on_return.replace(false) {
            options.unwrap().signal.unwrap().cancel();
        }
        Ok(result)
    }

    async fn get_project_service(
        &self,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Rc<dyn ExecutionProjectService>> {
        self.inner.get_project_service(options).await
    }

    async fn discover_api_provider_models(
        &self,
        request: ApiProviderDiscoveryRequest,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<ApiProviderModelDiscoveryResponse> {
        self.inner
            .discover_api_provider_models(request, options)
            .await
    }

    async fn get_files_service(
        &self,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Rc<dyn ExecutionFilesService>> {
        self.inner.get_files_service(options).await
    }

    async fn get_git_service(
        &self,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Rc<dyn ExecutionGitService>> {
        self.inner.get_git_service(options).await
    }

    async fn get_gh_service(
        &self,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Rc<dyn ExecutionGhService>> {
        self.inner.get_gh_service(options).await
    }

    async fn get_terminal_service(
        &self,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Rc<dyn ExecutionTerminalService>> {
        self.inner.get_terminal_service(options).await
    }

    async fn get_network_proxy_service(
        &self,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Rc<dyn garcon_interface::network_proxy::ExecutionNetworkProxyService>> {
        self.inner.get_network_proxy_service(options).await
    }

    fn on_availability_changed(&self, listener: Rc<dyn Fn(ExecutorAvailability)>) -> Box<dyn Fn()> {
        self.inner.on_availability_changed(listener)
    }

    async fn dispose(&self) -> ExecutorResult<()> {
        self.inner.dispose().await
    }
}

async fn observed_local() -> (Fixture, Rc<LocalCredentials>, Rc<ObserveLookup>) {
    let root = tempfile::tempdir().unwrap();
    let mut config = config(root.path());
    config.auth_disabled = true;
    let mut owner = None;
    let mut credentials = None;
    let mut runtime = None;
    let server = Controller::start_with_local(config, async |context| {
        let unbound = context
            .credentials
            .resolve_credential(
                OPENAI,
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
            .await;
        assert_refusal(
            unbound,
            AgentDeliveryOutcome::Rejected,
            "Local executor is unavailable",
            "unbound runtime",
        );
        credentials = Some(context.credentials.clone());
        let inner = start_local(&mut owner, context).await?;
        let lookup = Rc::new(ObserveLookup {
            inner,
            lookups: RefCell::default(),
            cancel_on_return: Cell::new(false),
        });
        runtime = Some(lookup.clone());
        let api: Rc<dyn ExecutionRuntimeApi> = lookup;
        Ok(api)
    })
    .await
    .unwrap();
    (
        Fixture {
            _root: root,
            server,
            _executor: owner.unwrap(),
        },
        credentials.unwrap(),
        runtime.unwrap(),
    )
}

fn reference(profile: &Value) -> AgentCredentialReference {
    AgentCredentialReference {
        kind: AgentCredentialReferenceKind::ApiProviderEndpoint,
        api_provider_id: profile["id"].as_str().unwrap().into(),
        endpoint_id: profile["endpoints"][0]["id"].as_str().unwrap().into(),
        revision: profile["revision"].as_i64().unwrap(),
    }
}

fn assert_refusal(
    result: ExecutorResult<Option<AgentResolvedCredential>>,
    outcome: AgentDeliveryOutcome,
    message: &str,
    stage: &str,
) {
    let error = result
        .err()
        .unwrap_or_else(|| panic!("{stage}: expected a typed refusal"));
    assert_eq!(
        error.downcast_ref::<AgentCallError>(),
        Some(&AgentCallError::new(outcome, message)),
        "{stage}"
    );
}

#[tokio::test]
async fn local_credentials_fail_closed_across_cancellation_and_runtime_lifetime() {
    LocalSet::new()
        .run_until(async {
            let (f, credentials, runtime) = observed_local().await;
            let profile = f
                .profile(
                    "https://example.invalid/v1",
                    "synthetic-key",
                    "openai-models",
                )
                .await;
            let request = |signal| AgentResolveCredentialRequest {
                reference: reference(&profile),
                signal,
            };
            runtime.lookups.borrow_mut().clear();

            let signal = CancellationToken::new();
            signal.cancel();
            let before = credentials
                .resolve_credential(OPENAI, request(signal))
                .await;
            assert!(
                runtime.lookups.borrow().is_empty(),
                "pre-cancelled credential request performed an integration lookup"
            );
            assert!(is_abort_error(
                before
                    .err()
                    .expect("pre-cancelled request did not refuse")
                    .as_ref()
            ));

            let signal = CancellationToken::new();
            runtime.cancel_on_return.set(true);
            let after = credentials
                .resolve_credential(OPENAI, request(signal.clone()))
                .await;
            assert!(signal.is_cancelled());
            assert_eq!(*runtime.lookups.borrow(), [OPENAI]);
            assert!(is_abort_error(
                after
                    .err()
                    .expect("post-lookup cancellation did not refuse")
                    .as_ref()
            ));
            assert_eq!(
                credentials
                    .resolve_credential(OPENAI, request(CancellationToken::new()))
                    .await
                    .unwrap()
                    .unwrap()
                    .value,
                "synthetic-key"
            );

            f.server.shutdown().await.unwrap();
            assert_eq!(runtime.availability(), ExecutorAvailability::Disposed);
            assert_refusal(
                credentials
                    .resolve_credential(OPENAI, request(CancellationToken::new()))
                    .await,
                AgentDeliveryOutcome::NotDispatched,
                "Executor is disposed",
                "disposed live runtime",
            );
        })
        .await;
}

#[tokio::test]
async fn local_credentials_forward_the_installed_host_request() {
    LocalSet::new()
        .run_until(async {
            let (f, _, runtime) = observed_local().await;
            let upstream = ModelEndpoint::respond(
                json!({"choices":[{"message":{"content":"Synthetic answer"}}]}),
            )
            .await;
            let base = format!("{}/v1", upstream.origin);
            let profile = f
                .profile(&base, "synthetic-forwarded-key", "openai-models")
                .await;
            let reference = reference(&profile);
            let query = |agent: &str, signal| AgentSingleQueryRequest {
                prompt: "Synthetic question".into(),
                model: "synthetic-model".into(),
                thinking_mode: ThinkingMode::None,
                timeout_ms: None,
                settings: AgentSettingsEnvelope {
                    owner_id: agent.into(),
                    schema_version: 1,
                    values: Opaque::from_value(json!({})),
                },
                endpoint: Some(AgentEndpointSelection {
                    api_provider_id: reference.api_provider_id.clone(),
                    endpoint_id: reference.endpoint_id.clone(),
                    provider_label: "Synthetic".into(),
                    protocol: ApiProtocol::OpenAiCompatible,
                    base_url: base.clone(),
                    model: "synthetic-model".into(),
                    is_local: false,
                    capabilities: None,
                    headers: Default::default(),
                    credential: Some(reference.clone()),
                }),
                signal,
            };
            let openai = runtime
                .inner
                .get_agent_integration(OPENAI, None)
                .await
                .unwrap();
            let anthropic = runtime
                .inner
                .get_agent_integration(ANTHROPIC, None)
                .await
                .unwrap();
            runtime.lookups.borrow_mut().clear();

            let denied = anthropic
                .single_query
                .as_ref()
                .unwrap()
                .run(query(ANTHROPIC, AbortSignal::new()))
                .await;
            assert_eq!(
                *runtime.lookups.borrow(),
                [ANTHROPIC],
                "combined resolver did not forward the installed host's agent id"
            );
            assert_eq!(
                denied
                    .unwrap_err()
                    .downcast_ref::<AgentCallError>()
                    .unwrap()
                    .code,
                AgentIntegrationErrorCode::INVALID_ENDPOINT
            );
            assert!(upstream.calls.borrow().is_empty());

            let signal = AbortSignal::new();
            runtime.cancel_on_return.set(true);
            let cancelled = openai
                .single_query
                .as_ref()
                .unwrap()
                .run(query(OPENAI, signal.clone()))
                .await;
            assert!(
                signal.aborted(),
                "combined resolver did not forward the installed host's signal"
            );
            assert!(is_abort_error(cancelled.unwrap_err().as_ref()));
            assert!(upstream.calls.borrow().is_empty());

            let answer = openai
                .single_query
                .as_ref()
                .unwrap()
                .run(query(OPENAI, AbortSignal::new()))
                .await
                .unwrap();
            assert_eq!(answer, "Synthetic answer");
            assert_eq!(
                upstream.calls.borrow().as_slice(),
                [(
                    "/v1/chat/completions".into(),
                    Some("Bearer synthetic-forwarded-key".into())
                )]
            );
            upstream.stop().await;
            f.server.shutdown().await.unwrap();
        })
        .await;
}
