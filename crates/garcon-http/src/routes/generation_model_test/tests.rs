use std::cell::RefCell;

use garcon_contract::{
    agents::AgentCatalogEntry, generation_test_contracts::generation_model_test_configuration_key,
};
use garcon_execution::{
    generation_config_source::{AgentAuthMap, AgentReadinessMap, GenerationDiscoveryAgents},
    generation_services::{GenerationQuery, GenerationUiSettings},
    runtime_router::SingleQueryOptions,
    types::ExecutionOperationResult,
};
use garcon_interface::errors::{
    AgentCallError, AgentDeliveryOutcome, executor_disconnect::ExecutorSessionLostError,
};
use garcon_js::json::Opaque;
use http::Request;
use serde_json::{Value, json};
use tokio::task::LocalSet;
use url::Url;

use crate::{
    http_route::invoke_raw_route,
    http_route_types::{HttpRouteContext, RouteBody},
    listener::{RequestBody, panic_child},
};

use super::*;

const PATH: &str = "/api/v1/app/generation/test";
const REMOTE: &str = "33333333-3333-4333-8333-333333333333";

type Failure = fn() -> Box<dyn std::error::Error>;

struct Model {
    failure: Option<Failure>,
    executors: RefCell<Vec<String>>,
}

fn selection() -> Value {
    json!({"agentId": "claude", "model": "opus", "executorId": REMOTE})
}

impl GenerationUiSettings for Model {
    fn ui_settings(&self) -> Opaque {
        json!({"commitMessage": selection()}).into()
    }
}

#[async_trait::async_trait(?Send)]
impl GenerationDiscoveryAgents for Model {
    async fn get_agent_auth_status_map(&self) -> ExecutionOperationResult<AgentAuthMap> {
        panic!("explicit model selection does not require discovery");
    }

    async fn get_agent_readiness_map(
        &self,
        _: &AgentAuthMap,
    ) -> ExecutionOperationResult<AgentReadinessMap> {
        panic!("explicit model selection does not require readiness");
    }

    async fn get_agent_catalog_entries(&self) -> ExecutionOperationResult<Vec<AgentCatalogEntry>> {
        panic!("explicit model selection does not require a catalog");
    }
}

#[async_trait::async_trait(?Send)]
impl GenerationQuery for Model {
    async fn run(
        &self,
        _: &str,
        options: &SingleQueryOptions<'_>,
    ) -> ExecutionOperationResult<String> {
        self.executors
            .borrow_mut()
            .push(options.executor_id.unwrap_or("unresolved").to_owned());
        match self.failure {
            Some(failure) => Err(failure()),
            None => Ok("OK".into()),
        }
    }

    fn runs_tools_without_permission(&self, _: &str, _: &str) -> bool {
        false
    }
}

struct ModelTestRefusal {
    request: Value,
    failure: Option<Failure>,
    status: StatusCode,
    reply: &'static str,
    executors: &'static [&'static str],
}

fn refusals() -> [ModelTestRefusal; 7] {
    let key = generation_model_test_configuration_key(selection().as_object().unwrap());
    [
        ModelTestRefusal {
            request: json!({"target": "synthetic", "configurationKey": key}),
            failure: None,
            status: StatusCode::BAD_REQUEST,
            reply: r#"{"success":false,"error":"Invalid generation test target.","errorCode":"GENERATION_TEST_INVALID_TARGET","retryable":false}"#,
            executors: &[],
        },
        ModelTestRefusal {
            request: json!({"target": "commitMessage", "configurationKey": 7}),
            failure: None,
            status: StatusCode::BAD_REQUEST,
            reply: r#"{"success":false,"error":"Invalid generation test configuration.","errorCode":"GENERATION_TEST_INVALID_CONFIGURATION","retryable":false}"#,
            executors: &[],
        },
        ModelTestRefusal {
            request: json!({"configurationKey":false,"target":{"chatTitle":null}}),
            failure: None,
            status: StatusCode::BAD_REQUEST,
            reply: r#"{"success":false,"error":"Invalid generation test target.","errorCode":"GENERATION_TEST_INVALID_TARGET","retryable":false}"#,
            executors: &[],
        },
        ModelTestRefusal {
            request: json!({"target": "commitMessage", "configurationKey": "\u{10000}".repeat(1025)}),
            failure: None,
            status: StatusCode::BAD_REQUEST,
            reply: r#"{"success":false,"error":"Invalid generation test configuration.","errorCode":"GENERATION_TEST_INVALID_CONFIGURATION","retryable":false}"#,
            executors: &[],
        },
        ModelTestRefusal {
            request: json!({"target": "commitMessage", "configurationKey": "stale"}),
            failure: None,
            status: StatusCode::CONFLICT,
            reply: r#"{"success":false,"error":"Generation settings changed before the test started.","errorCode":"GENERATION_TEST_CONFIGURATION_CHANGED","retryable":false}"#,
            executors: &[],
        },
        ModelTestRefusal {
            request: json!({"target": "commitMessage", "configurationKey": key}),
            failure: Some(|| {
                AgentCallError::new(
                    AgentDeliveryOutcome::NotDispatched,
                    "synthetic executor offline",
                )
                .into()
            }),
            status: StatusCode::SERVICE_UNAVAILABLE,
            reply: r#"{"success":false,"error":"The selected executor is unavailable.","errorCode":"GENERATION_TEST_UNAVAILABLE","retryable":true}"#,
            executors: &[REMOTE],
        },
        ModelTestRefusal {
            request: json!({"target": "commitMessage", "configurationKey": key}),
            failure: Some(|| {
                ExecutorSessionLostError::new(
                    AgentDeliveryOutcome::Unknown,
                    "synthetic session lost during the model test",
                )
                .into()
            }),
            status: StatusCode::BAD_GATEWAY,
            reply: r#"{"success":false,"error":"Model test failed. Check the provider, model, protocol, and effort.","errorCode":"GENERATION_TEST_FAILED","retryable":true}"#,
            executors: &[REMOTE],
        },
    ]
}

async fn post(model: &Rc<Model>, body: &Value) -> (StatusCode, http::HeaderMap, String) {
    let routes = create_generation_model_test_routes(Rc::new(GenerationServices {
        settings: model.clone(),
        discovery: model.clone(),
        query: model.clone(),
    }));
    let url = Url::parse(&format!("http://localhost{PATH}")).unwrap();
    let request = Request::post(url.as_str())
        .header(http::header::CONTENT_TYPE, "application/json")
        .body(RequestBody::new(
            http_body_util::Full::new(body.to_string().into_bytes().into()),
            Default::default(),
        ))
        .unwrap();
    let reply = invoke_raw_route(
        &routes[PATH][&Method::POST],
        request,
        url,
        HttpRouteContext::new(None, ([127, 0, 0, 1], 0).into()),
    )
    .await
    .unwrap();
    let RouteBody::Buffered(Some(bytes)) = reply.body() else {
        panic!("expected a JSON reply");
    };
    let text = String::from_utf8(bytes.to_vec()).unwrap();
    (reply.status(), reply.headers().clone(), text)
}

struct Replay {
    case: ModelTestRefusal,
    executors: Vec<String>,
    status: StatusCode,
    headers: http::HeaderMap,
    reply: String,
}

async fn replay_refusals() -> Vec<Replay> {
    let mut replays = Vec::new();
    for case in refusals() {
        let model = Rc::new(Model {
            failure: case.failure,
            executors: RefCell::default(),
        });
        let (status, headers, reply) = post(&model, &case.request).await;
        replays.push(Replay {
            case,
            executors: model.executors.take(),
            status,
            headers,
            reply,
        });
    }
    replays
}

#[tokio::test]
async fn model_test_refusals_keep_their_reply_bytes_status_headers_and_executor() {
    LocalSet::new()
        .run_until(async {
            for replay in replay_refusals().await {
                let reply = &replay.reply;
                assert_eq!(replay.status, replay.case.status, "{reply}");
                assert_eq!(replay.headers.len(), 1, "{:?}", replay.headers);
                assert_eq!(
                    replay.headers[http::header::CONTENT_TYPE],
                    "application/json;charset=utf-8"
                );
                assert_eq!(*reply, replay.case.reply);
                assert_eq!(replay.executors, replay.case.executors);
            }
        })
        .await;
}

#[test]
fn model_test_refusals_are_never_reported_as_unhandled() {
    if let Some(stderr) = panic_child::stderr_of(
        "routes::generation_model_test::tests::model_test_refusals_are_never_reported_as_unhandled",
    ) {
        assert_eq!(
            stderr.matches("Unhandled route error").count(),
            0,
            "{stderr}"
        );
        return;
    }
    panic_child::run_local(async {
        assert_eq!(replay_refusals().await.len(), 7);
    });
}
