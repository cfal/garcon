use std::cell::RefCell;

use garcon_contract::agents::{AgentId, AgentModelOption};
use garcon_interface::errors::{AgentCallError, AgentDeliveryOutcome};

use super::*;

const WORKER: &str = "22222222-2222-4222-8222-222222222222";
const DISCOVERY_FAILURE: &str = "Synthetic auth storage failure";

enum Strict {
    Success,
    Failure(Vec<AgentModelOption>),
    Offline { success: bool },
    LostReply,
}

struct Fixture {
    agent: &'static str,
    executor: &'static str,
    strict: Option<Strict>,
    online: Cell<bool>,
    calls: RefCell<Vec<&'static str>>,
    providers: Vec<ApiProviderCatalogEntry>,
}

impl Fixture {
    fn pi(strict: Strict) -> Self {
        Self {
            agent: "pi",
            executor: LOCAL_EXECUTOR_ID,
            strict: Some(strict),
            online: Cell::new(true),
            calls: RefCell::default(),
            providers: Vec::new(),
        }
    }

    async fn request(&self) -> (StatusCode, Value) {
        let response = agent_models(self, self.agent, self.executor)
            .await
            .or_else(|error| RouteError::reported(error).into_response())
            .unwrap();
        (
            response.status(),
            garcon_js::json::from_slice(response.body().as_deref().unwrap()).unwrap(),
        )
    }
}

fn model(value: &str) -> AgentModelOption {
    let mut model = entry().models.remove(0);
    model.value = value.into();
    model.label = value.into();
    model.supports_images = Some(true);
    model
}

#[async_trait(?Send)]
impl ModelCatalog for Fixture {
    async fn get_agent_catalog_entries(
        &self,
        _: &str,
        _: Option<&[String]>,
    ) -> ExecutionOperationResult<Vec<AgentCatalogEntry>> {
        panic!("selected discovery must not query the aggregate catalog");
    }

    fn get_catalog(
        &self,
        executor: &str,
    ) -> ExecutionOperationResult<Vec<ApiProviderCatalogEntry>> {
        assert_eq!(executor, self.executor);
        self.calls.borrow_mut().push("providers");
        Ok(self.providers.clone())
    }
}

#[async_trait(?Send)]
impl SelectedAgentModels for Fixture {
    async fn get_entry(
        &self,
        agent: &str,
        executor: &str,
        strict: bool,
    ) -> ExecutionOperationResult<Option<AgentCatalogEntry>> {
        assert_eq!((agent, executor), (self.agent, self.executor));
        self.calls
            .borrow_mut()
            .push(if strict { "strict" } else { "ordinary" });
        let mut entry = entry();
        entry.id = AgentId::new(self.agent);
        entry.requires_strict_model_discovery = self.strict.is_some();
        entry.models = vec![model(if strict {
            "strict-model"
        } else {
            "fallback-model"
        })];
        entry.default_model.clone_from(&entry.models[0].value);
        if strict {
            match self.strict.as_ref().expect("strict discovery configured") {
                Strict::Success => {}
                Strict::Failure(stale_models) => {
                    return Err(ModelDiscoveryUnavailableError::new(
                        DISCOVERY_FAILURE,
                        stale_models.clone(),
                    )
                    .into());
                }
                Strict::Offline { success } => {
                    self.online.set(false);
                    if !success {
                        return Err(unavailable());
                    }
                }
                Strict::LostReply => {
                    return Err(AgentCallError::new(
                        AgentDeliveryOutcome::Unknown,
                        "Synthetic lost reply",
                    )
                    .into());
                }
            }
        }
        Ok(Some(entry))
    }

    fn assert_available(&self, agent: &str, executor: &str) -> ExecutionOperationResult<()> {
        assert_eq!((agent, executor), (self.agent, self.executor));
        self.calls.borrow_mut().push("availability");
        self.online.get().then_some(()).ok_or_else(unavailable)
    }

    fn requires_strict(&self, _: &str, _: &str) -> bool {
        false
    }
}

fn unavailable() -> Box<dyn std::error::Error> {
    DomainError::new(
        ErrorCode::EXECUTOR_UNAVAILABLE,
        "Synthetic link loss",
        503,
        true,
    )
    .into()
}

#[tokio::test]
async fn scopes_selected_agent_discovery_and_custom_providers_to_the_requested_executor() {
    let fixture = Fixture {
        agent: "direct-openai-compatible",
        executor: WORKER,
        strict: None,
        online: Cell::new(true),
        calls: RefCell::default(),
        providers: vec![
            garcon_js::json::from_str(
                r#"{
            "id":"synthetic-provider", "label":"Synthetic provider", "revision":1, "endpoints":[],
            "createdAt":"2026-01-01T00:00:00Z", "updatedAt":"2026-01-01T00:00:00Z"
        }"#,
            )
            .unwrap(),
        ],
    };
    let (status, body) = fixture.request().await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body["catalog"]["apiProviders"],
        serde_json::to_value(&fixture.providers).unwrap()
    );
    assert_eq!(body["catalog"]["agents"][0]["id"], fixture.agent);
    assert_eq!(
        *fixture.calls.borrow(),
        ["ordinary", "availability", "providers"]
    );
}

#[tokio::test]
async fn uses_the_first_selected_snapshot_to_discover_strict_pi_policy_without_querying_other_agents()
 {
    let fixture = Fixture::pi(Strict::Success);
    let (status, body) = fixture.request().await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["catalog"]["agents"].as_array().unwrap().len(), 1);
    assert_eq!(body["catalog"]["agents"][0]["id"], "pi");
    assert_eq!(
        body["catalog"]["agents"][0]["models"],
        serde_json::to_value([model("strict-model")]).unwrap()
    );
    assert_eq!(
        *fixture.calls.borrow(),
        [
            "ordinary",
            "availability",
            "providers",
            "strict",
            "availability"
        ]
    );
}

#[tokio::test]
async fn returns_a_503_when_strict_model_discovery_has_no_stale_models() {
    let fixture = Fixture::pi(Strict::Failure(vec![]));
    let (status, body) = fixture.request().await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        body,
        json!({"error": "Model discovery unavailable", "reason": DISCOVERY_FAILURE})
    );
}

#[tokio::test]
async fn returns_stale_pi_models_in_the_503_body_when_available() {
    let models = vec![model("synthetic/stale-model")];
    let fixture = Fixture::pi(Strict::Failure(models.clone()));
    let (status, body) = fixture.request().await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(body["error"], "Model discovery unavailable");
    assert_eq!(body["catalog"]["agents"].as_array().unwrap().len(), 1);
    assert_eq!(body["catalog"]["agents"][0]["id"], "pi");
    assert_eq!(
        body["catalog"]["agents"][0]["models"],
        serde_json::to_value(models).unwrap()
    );
}

#[tokio::test]
async fn rejects_executor_loss_during_strict_discovery_even_on_s() {
    for success in [true, false] {
        let fixture = Fixture::pi(Strict::Offline { success });
        let (status, body) = fixture.request().await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(body["errorCode"], "EXECUTOR_UNAVAILABLE");
        assert!(body.get("catalog").is_none());
        assert_eq!(
            *fixture.calls.borrow(),
            [
                "ordinary",
                "availability",
                "providers",
                "strict",
                "availability"
            ]
        );
    }
}

#[tokio::test]
async fn returns_the_delivery_error_when_strict_discovery_loses_its_reply() {
    let fixture = Fixture::pi(Strict::LostReply);
    let (status, body) = fixture.request().await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(body["errorCode"], "OUTCOME_UNKNOWN");
    assert!(body.get("catalog").is_none());
}
