mod local_credentials;

use std::cell::RefCell;

use garcon_contract::agent_execution::{AgentCredentialReference, AgentCredentialReferenceKind};
use garcon_http::{
    file_response::buffered_body,
    listener::{HttpRequest, Listener},
};
use garcon_interface::errors::{AgentCallError, AgentDeliveryOutcome, AgentIntegrationErrorCode};
use hyper::{Response, header::AUTHORIZATION};
use serde_json::json;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use super::*;

const PROVIDERS: &str = "/api/v1/api-providers";
const DISCOVERY: &str = "/api/v1/api-providers/models";

type ModelRequest = (String, Option<String>);

struct ModelEndpoint {
    origin: String,
    calls: Rc<RefCell<Vec<ModelRequest>>>,
    task: JoinHandle<()>,
    shutdown: CancellationToken,
}

impl ModelEndpoint {
    async fn respond(body: Value) -> Self {
        let listener = Listener::bind("0.0.0.0", 0, 16 * 1024, 0).await.unwrap();
        let origin = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
        let calls = Rc::new(RefCell::new(Vec::new()));
        let shutdown = CancellationToken::new();
        let task = tokio::task::spawn_local(listener.serve(
            {
                let calls = calls.clone();
                let response = bytes::Bytes::from(body.to_string());
                move |request: HttpRequest, _| {
                    let auth = request
                        .headers()
                        .get(AUTHORIZATION)
                        .map(|value| value.to_str().unwrap().to_owned());
                    calls.borrow_mut().push((request.uri().path().into(), auth));
                    let body = response.clone();
                    async move {
                        Response::builder()
                            .header("Content-Type", "application/json")
                            .body(buffered_body(body))
                            .unwrap()
                    }
                }
            },
            shutdown.clone(),
        ));
        Self {
            origin,
            calls,
            task,
            shutdown,
        }
    }

    async fn stop(self) {
        self.shutdown.cancel();
        self.task.await.unwrap();
    }
}

struct Fixture {
    _root: tempfile::TempDir,
    server: Controller,
    _executor: Executor,
}

impl Fixture {
    async fn start() -> Self {
        let root = tempfile::tempdir().unwrap();
        let mut config = config(root.path());
        config.auth_disabled = true;
        let executor = Executor::start(ExecutorOptions {
            executor_id: LOCAL_EXECUTOR_ID.into(),
            project_base_path: config.project_base_path.clone(),
            terminal_runtime_id: None,
            user_shell: None,
            child_environment: None,
            integrations: None,
        })
        .await
        .unwrap();
        let server = Controller::start(config, executor.api()).await.unwrap();
        Self {
            _root: root,
            server,
            _executor: executor,
        }
    }

    async fn post(&self, route: &str, payload: Value) -> (u16, Value) {
        let encoded = payload.to_string();
        let wire = timeout(Duration::from_secs(8), async {
            let mut socket = TcpStream::connect(SocketAddr::from(([127, 0, 0, 1], self.server.address.port()))).await.unwrap();
            socket.write_all(format!("POST {route} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{encoded}", encoded.len()).as_bytes()).await.unwrap();
            let mut reply = String::new();
            socket.read_to_string(&mut reply).await.unwrap();
            reply
        }).await.unwrap();
        let (header, body) = wire.split_once("\r\n\r\n").unwrap();
        (
            header
                .split_ascii_whitespace()
                .nth(1)
                .unwrap()
                .parse()
                .unwrap(),
            garcon_js::json::from_str(body).unwrap(),
        )
    }

    async fn profile(&self, base: &str, key: &str, mode: &str) -> Value {
        let (status, profile) = self.post(PROVIDERS, json!({"templateId":"custom","label":"Synthetic",
            "endpoint":{"protocol":"openai-compatible","baseUrl":base,"apiKey":key,"defaultModel":"synthetic-model",
                "models":[],"supportsImages":false,"modelDiscovery":mode}})).await;
        assert_eq!(status, 201, "{profile}");
        profile
    }

    async fn discover(&self, input: Value) -> Value {
        let (status, body) = self.post(DISCOVERY, input).await;
        assert_eq!(status, 200, "{body}");
        body
    }
}

fn saved_request(profile: &Value, base: &str, mode: &str) -> Value {
    json!({"protocol":"openai-compatible","baseUrl":base,"modelDiscovery":mode,
        "apiProviderId":profile["id"],"endpointId":profile["endpoints"][0]["id"],"revision":profile["revision"]})
}

#[tokio::test]
async fn local_credential_release_requires_the_installed_agents_endpoint_protocol() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let mut config = config(root.path());
            config.auth_disabled = true;
            let mut owner = None;
            let mut credentials = None;
            let server = Controller::start_with_local(config, async |context| {
                credentials = Some(context.credentials.clone());
                start_local(&mut owner, context).await
            })
            .await
            .unwrap();
            let f = Fixture {
                _root: root,
                server,
                _executor: owner.unwrap(),
            };
            let credentials = credentials.unwrap();
            let profile = f
                .profile(
                    "https://example.invalid/v1",
                    "synthetic-key",
                    "openai-models",
                )
                .await;
            let request = || AgentResolveCredentialRequest {
                reference: AgentCredentialReference {
                    kind: AgentCredentialReferenceKind::ApiProviderEndpoint,
                    api_provider_id: profile["id"].as_str().unwrap().into(),
                    endpoint_id: profile["endpoints"][0]["id"].as_str().unwrap().into(),
                    revision: profile["revision"].as_i64().unwrap(),
                },
                signal: CancellationToken::new(),
            };
            let allowed = credentials
                .resolve_credential("direct-openai-compatible", request())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(allowed.value, "synthetic-key");
            let denied = credentials
                .resolve_credential("direct-anthropic-compatible", request())
                .await
                .err()
                .expect("unmatched protocols must not release a credential");
            let denied = denied.downcast_ref::<AgentCallError>().unwrap();
            assert_eq!(denied.outcome, AgentDeliveryOutcome::Rejected);
            assert_eq!(denied.code, AgentIntegrationErrorCode::INVALID_ENDPOINT);
            assert!(
                credentials
                    .resolve_credential("not-installed", request())
                    .await
                    .is_err()
            );
            f.server.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn uses_stored_endpoint_api_keys_for_model_discovery_requests() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::start().await;
            let upstream =
                ModelEndpoint::respond(json!({"data":[{"id":"acme/model","name":"Acme Model"}]}))
                    .await;
            let profile = f
                .profile(
                    &format!("{}/v1", upstream.origin),
                    "synthetic-stored-key",
                    "openai-models",
                )
                .await;
            let request = saved_request(
                &profile,
                &format!("{}/alternate/v1", upstream.origin),
                "openai-models",
            );
            assert_eq!(
                f.discover(request).await,
                json!({"success":true,"models":[{"value":"acme/model","label":"Acme Model"}]})
            );
            assert_eq!(
                upstream.calls.borrow().as_slice(),
                [(
                    "/alternate/v1/models".into(),
                    Some("Bearer synthetic-stored-key".into())
                )]
            );
            upstream.stop().await;
            f.server.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn requires_an_explicit_api_key_when_stored_provider_references_target_a_different_origin() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::start().await;
            let upstream = ModelEndpoint::respond(json!({"data":[{"id":"synthetic-model"}]})).await;
            let profile = f
                .profile(
                    "http://127.0.0.1:1/v1",
                    "synthetic-stored-key",
                    "openai-models",
                )
                .await;
            let mut request = saved_request(
                &profile,
                &format!("{}/v1", upstream.origin),
                "openai-models",
            );
            assert_eq!(
                f.discover(request.clone()).await,
                json!({"success":false,
            "error":"Enter the API key for this base URL before fetching models."})
            );
            assert!(upstream.calls.borrow().is_empty());
            request["apiKey"] = json!("synthetic-replacement-key");
            assert_eq!(f.discover(request).await["success"], true);
            assert_eq!(
                upstream.calls.borrow().as_slice(),
                [(
                    "/v1/models".into(),
                    Some("Bearer synthetic-replacement-key".into())
                )]
            );
            upstream.stop().await;
            f.server.shutdown().await.unwrap();
        })
        .await;
}

async fn discover_ollama_on_a_replacement_origin(key: &str) {
    LocalSet::new().run_until(async {
        let f = Fixture::start().await;
        let upstream = ModelEndpoint::respond(json!({"models":[{"name":"qwen3"}]})).await;
        let profile = f.profile("http://127.0.0.1:1/v1", key, "ollama-tags").await;
        let request = saved_request(&profile, &format!("{}/v1", upstream.origin), "ollama-tags");
        assert_eq!(f.discover(request).await, json!({"success":true,"models":[{"value":"qwen3","label":"qwen3 (local)","isLocal":true}]}));
        assert_eq!(upstream.calls.borrow().as_slice(), [("/api/tags".into(), None)]);
        upstream.stop().await;
        f.server.shutdown().await.unwrap();
    }).await;
}

#[tokio::test]
async fn discovers_models_after_changing_the_origin_of_a_keyless_endpoint() {
    discover_ollama_on_a_replacement_origin("").await;
}

#[tokio::test]
async fn does_not_require_or_send_stored_keys_for_ollama_discovery_after_changing_origins() {
    discover_ollama_on_a_replacement_origin("synthetic-key").await;
}

#[tokio::test]
async fn discovers_models_from_bare_array_openai_compatible_responses() {
    LocalSet::new().run_until(async {
        let f = Fixture::start().await;
        let upstream = ModelEndpoint::respond(json!([
            {"id":"together/chat-model","display_name":"Together Chat Model"},
            {"id":"together/model-without-label"},
            {"id":"together/chat-model","display_name":"Duplicate"},
            {"id":"  "},null,
        ])).await;
        let request = json!({"protocol":"openai-compatible","baseUrl":format!("{}/v1", upstream.origin),
            "apiKey":"synthetic-key","modelDiscovery":"openai-models"});
        let discovered = f.discover(request).await;
        assert_eq!(discovered, json!({"success":true,"models":[
            {"value":"together/chat-model","label":"Together Chat Model"},
            {"value":"together/model-without-label","label":"together/model-without-label"},
        ]}));
        upstream.stop().await;
        f.server.shutdown().await.unwrap();
    }).await;
}
