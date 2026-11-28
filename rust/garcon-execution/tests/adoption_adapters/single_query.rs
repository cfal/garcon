use std::cell::Cell;

use garcon_base::domain_error::{DomainError, as_domain_error};
use garcon_cases::javascript_number;
use garcon_contract::{chat_modes::ThinkingMode, error_codes::ErrorCode};
use garcon_execution::{
    runtime_router::{SingleQueryOptions, SingleQueryService},
    types::ExecutionOperationResult,
};
use garcon_interface::services::{AgentSingleQuery, AgentSingleQueryRequest};
use garcon_stores::api_providers::{
    access::ApiProviderAccess, assignments::ApiProviderAssignmentStore,
    endpoint_resolver::ApiProviderEndpointResolver, store::ApiProviderStore,
};

use super::*;

struct Query {
    executor: &'static str,
    effects: Rc<RefCell<Vec<Value>>>,
}

#[async_trait(?Send)]
impl AgentSingleQuery for Query {
    async fn run(&self, input: AgentSingleQueryRequest) -> ExecutorResult<String> {
        self.effects.borrow_mut().push(json!([
            self.executor,
            input.prompt,
            input.model,
            input.thinking_mode,
            input.timeout_ms,
            input.settings,
            input.endpoint,
        ]));
        Ok("query result".into())
    }

    fn runs_tools_without_permission(&self) -> bool {
        false
    }
}

struct Executors {
    online: Cell<bool>,
    local: Rc<AgentIntegration>,
    remote: Rc<AgentIntegration>,
}

impl ExecutionIntegrationDirectory for Executors {
    fn require_integration(
        &self,
        target: &AgentExecutionTarget,
    ) -> ExecutionOperationResult<Rc<AgentIntegration>> {
        if self.is_ready(&target.executor_id)
            && let Some(integration) = self.known_integration(target)
        {
            return Ok(integration);
        }
        Err(DomainError::new(
            ErrorCode::EXECUTOR_UNAVAILABLE,
            "Executor unavailable",
            503,
            true,
        )
        .into())
    }

    fn known_integration(&self, target: &AgentExecutionTarget) -> Option<Rc<AgentIntegration>> {
        if target.agent_id != "test" {
            return None;
        }
        match target.executor_id.as_str() {
            "local" => Some(self.local.clone()),
            REMOTE => Some(self.remote.clone()),
            _ => None,
        }
    }

    fn integrations_for(&self, id: &str) -> ExecutionOperationResult<Vec<Rc<AgentIntegration>>> {
        Ok(vec![self.require_integration(&AgentExecutionTarget {
            executor_id: id.into(),
            agent_id: "test".into(),
        })?])
    }

    fn is_ready(&self, id: &str) -> bool {
        id == "local" || (id == REMOTE && self.online.get())
    }
}

fn query_integration(
    executor: &'static str,
    effects: Rc<RefCell<Vec<Value>>>,
) -> Rc<AgentIntegration> {
    let mut integration = Rc::into_inner(fixture_integration(None, None, None)).unwrap();
    integration.descriptor.supported_thinking_modes = vec![ThinkingMode::Medium];
    integration.settings = Rc::new(VersionedSettings::new(
        AgentSettingsEnvelope {
            owner_id: "test".into(),
            schema_version: 1,
            values: Opaque::from_value(json!({})),
        },
        Vec::new(),
        None,
    ));
    integration.single_query = Some(Rc::new(Query { executor, effects }));
    Rc::new(integration)
}

#[test]
fn replays_single_queries_on_the_selected_executor() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let local = LocalSet::new();
    let root = tempfile::tempdir().unwrap();
    let path = root.path().to_str().unwrap();
    let endpoints = local.block_on(&runtime, async {
        tokio::fs::write(
            root.path().join("api-provider-assignments.json"),
            r#"{"version":1,"revision":0,"assignments":{}}"#,
        )
        .await
        .unwrap();
        let store = ApiProviderStore::open(path, Rc::new(garcon_js::SystemClock))
            .await
            .unwrap();
        let assignments = ApiProviderAssignmentStore::open(path).await.unwrap();
        Rc::new(ApiProviderEndpointResolver::new(
            ApiProviderAccess::new(store, assignments, Rc::new(|_| true)),
            Rc::new(|_, _| Vec::new()),
        ))
    });
    replay(
        concat!(env!("CARGO_MANIFEST_DIR"), "/tests/cases/single-query"),
        |name, args| {
            if name != "singleQueryTrace" {
                return Err(CaseError::unhandled(name));
            }
            let scenario = text(name, args.first())?.expect("query scenario");
            let timeout = javascript_number(name, args.get(1))?;
            let effects = Rc::new(RefCell::new(Vec::new()));
            let query = SingleQueryService {
                directory: Rc::new(AgentDirectory::new(Rc::new(Executors {
                    online: Cell::new(scenario != "offline"),
                    local: query_integration("local", effects.clone()),
                    remote: query_integration(REMOTE, effects.clone()),
                }))),
                endpoints: endpoints.clone(),
            };
            let is_local = scenario == "local";
            let result = local.block_on(
                &runtime,
                query.run(
                    "synthetic query",
                    &SingleQueryOptions {
                        executor_id: (!is_local).then_some(REMOTE),
                        agent_id: "test",
                        model: is_local.then_some("synthetic-model"),
                        thinking_mode: Some(if is_local {
                            ThinkingMode::Medium
                        } else {
                            ThinkingMode::High
                        }),
                        timeout_ms: Some(timeout),
                        api_provider_id: None,
                        model_endpoint_id: None,
                        agent_settings: None,
                        signal: None,
                    },
                ),
            );
            Ok(match result {
                Ok(result) => json!({"result":result, "effects":&*effects.borrow()}),
                Err(error) => {
                    let code = as_domain_error(error.as_ref()).map(|error| error.code.as_str());
                    json!({"error":{"code":code, "message":error.to_string()}, "effects":&*effects.borrow()})
                }
            })
        },
    );
}
