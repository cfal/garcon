use std::path::Path;

use garcon_base::{
    json_file_store::testing::fail_directory_sync, reference_retention::ReferenceLease,
};
use garcon_js::{SystemClock, json::from_slice};
use garcon_stores::api_providers::{
    access::ApiProviderAccess,
    assignments::{ASSIGNMENT_FILE, ApiProviderAssignmentStore},
    store::ApiProviderStore,
};
use http::Request;
use serde_json::json;
use tokio::task::LocalSet;
use tokio_util::sync::CancellationToken;
use url::Url;

use super::*;
use crate::{
    http_route::invoke_raw_route,
    http_route_types::{HttpRouteContext, RouteBody},
    listener::RequestBody,
};

const PATH: &str = "/api/v1/api-providers";

#[test]
fn an_unclassified_failure_answers_400_as_the_unknown_error_policy_does() {
    use garcon_base::errors::ErrorInput;

    use crate::route_error::json_error_from_unknown;

    let root = tempfile::tempdir().unwrap();
    let missing = root.path().join("missing");
    let cause = std::fs::read(&missing).unwrap_err();
    let direct = json_error_from_unknown(
        ErrorInput::Error(&cause),
        Some(StatusCode::BAD_REQUEST),
        None,
        None,
    );
    let response = provider_error(Box::new(std::fs::read(missing).unwrap_err())).unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let policy_body: &[u8] = direct.body();
    assert_eq!(response.body().as_deref(), Some(policy_body));
    assert_eq!(direct.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn a_corrupt_provider_state_file_answers_the_reported_internal_error() {
    use garcon_base::json_file_store::{JsonFileStore, ReadJsonStateError};

    let root = tempfile::tempdir().unwrap();
    let file = root.path().join("api-providers.json");
    tokio::fs::write(&file, "{broken").await.unwrap();
    let store = JsonFileStore::default();
    let read_corrupt = store
        .read_json_state_file(&file, || (), |_| Ok(()))
        .await
        .unwrap_err();
    let ReadJsonStateError::Corrupt(bare_corrupt) = store
        .read_json_state_file(&file, || (), |_| Ok(()))
        .await
        .unwrap_err()
    else {
        panic!("a quarantined state file reads as corrupt");
    };
    let corrupt: [(&str, Box<dyn std::error::Error>); 2] = [
        ("read corrupt", Box::new(read_corrupt)),
        ("bare corrupt", Box::new(bare_corrupt)),
    ];
    for (shape, error) in corrupt {
        let response = provider_error(error).unwrap();
        assert_eq!(
            response.status(),
            StatusCode::INTERNAL_SERVER_ERROR,
            "{shape}"
        );
        assert_eq!(
            response.body().as_deref(),
            Some(br#"{"success":false,"error":"Internal server error","errorCode":"INTERNAL_ERROR","retryable":true}"#.as_slice()),
            "{shape}"
        );
    }
}

struct Fixture {
    config: tempfile::TempDir,
    workspace: tempfile::TempDir,
    profiles: Rc<ApiProviderStore>,
    assignments: Rc<ApiProviderAssignmentStore>,
    routes: RouteMap<Route>,
}

impl Fixture {
    async fn new() -> Self {
        let config = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        ApiProviderAssignmentStore::initialize_fresh_workspace(workspace.path())
            .await
            .unwrap();
        let assignments = ApiProviderAssignmentStore::open(workspace.path().to_str().unwrap())
            .await
            .unwrap();
        assignments
            .bind_executor_retention(Rc::new(|next, _| {
                assert!(next.iter().all(|executor| executor == "local"));
                Ok(ReferenceLease::new(|| {}))
            }))
            .unwrap();
        let profiles =
            ApiProviderStore::open(config.path().to_str().unwrap(), Rc::new(SystemClock))
                .await
                .unwrap();
        let service = ApiProviderService::new(ApiProviderAccess::new(
            profiles.clone(),
            assignments.clone(),
            Rc::new(|executor| executor == "local"),
        ));
        let routes = create_api_provider_routes(service, Rc::new(|_| false), Rc::new(|| {}));
        Self {
            config,
            workspace,
            profiles,
            assignments,
            routes,
        }
    }

    async fn request(&self, method: Method, query: &str, body: Value) -> (StatusCode, Value) {
        let (status, _, body) = self.raw(method, query, body).await;
        (status, from_slice(&body).unwrap())
    }

    async fn raw(
        &self,
        method: Method,
        query: &str,
        body: Value,
    ) -> (StatusCode, http::HeaderMap, Vec<u8>) {
        let url = Url::parse(&format!("http://localhost{PATH}{query}")).unwrap();
        let request = Request::builder()
            .method(&method)
            .uri(url.as_str())
            .header(http::header::CONTENT_TYPE, "application/json")
            .body(RequestBody::new(
                http_body_util::Full::new(serde_json::to_vec(&body).unwrap().into()),
                CancellationToken::new(),
            ))
            .unwrap();
        let reply = invoke_raw_route(
            &self.routes[PATH][&method],
            request,
            url,
            HttpRouteContext::new(None, ([127, 0, 0, 1], 0).into()),
        )
        .await
        .unwrap();
        let RouteBody::Buffered(Some(body)) = reply.body() else {
            panic!("expected a JSON response");
        };
        (reply.status(), reply.headers().clone(), body.to_vec())
    }

    async fn drain(&self) {
        self.profiles.drain().await;
        self.assignments.drain().await;
    }

    async fn read_profiles(&self) -> Value {
        read_json(&self.config.path().join("api-providers.json")).await
    }
}

async fn read_json(path: &Path) -> Value {
    from_slice(&tokio::fs::read(path).await.unwrap()).unwrap()
}

fn provider(label: &str) -> Value {
    json!({
        "templateId": "custom", "label": label,
        "endpoint": {
            "protocol": "openai-compatible", "baseUrl": "https://api.example.test/v1",
            "capabilities": {"chatCompletions": false, "responses": true},
            "defaultModel": "synthetic-model", "models": [], "apiKey":{"action":"replace","value":"synthetic-key"},
        }
    })
}

#[tokio::test]
async fn codes_existing_provider_input_failures_at_s() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new().await;
            let mut input = provider("Invalid");
            input["endpoint"].as_object_mut().unwrap().remove("baseUrl");
            let (status, body) = fixture.request(Method::POST, "", input).await;
            assert_eq!(status, StatusCode::BAD_REQUEST);
            assert_eq!(
                body,
                json!({
                    "success": false, "error": "endpoint.baseUrl is required",
                    "errorCode": "VALIDATION_FAILED", "retryable": false,
                })
            );
            let (status, state) = fixture.request(Method::GET, "", Value::Null).await;
            assert_eq!(status, StatusCode::OK);
            assert_eq!(state["providers"], json!([]));
            fixture.drain().await;
        })
        .await;
}

#[tokio::test]
async fn creates_api_providers_through_the_api_provider_route() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new().await;
            let (status, body) = fixture
                .request(Method::POST, "?executorId=local", provider("Example"))
                .await;
            assert_eq!(status, StatusCode::CREATED, "{body}");
            let id = body["id"].as_str().unwrap();
            assert!(is_api_provider_id(&body["id"]));
            assert_eq!(
                body["assignment"],
                json!({"executorIds": ["local"], "status": "assigned"})
            );
            assert_eq!(body["endpoints"][0]["hasApiKey"], true);
            assert!(body["endpoints"][0].get("apiKey").is_none());
            let disk = fixture.read_profiles().await;
            let saved = &disk["apiProviders"][0];
            assert_eq!(saved["id"], id);
            assert_eq!(saved["label"], "Example");
            assert_eq!(
                saved["endpoints"][0]["capabilities"],
                json!({"chatCompletions": false, "responses": true})
            );
            fixture.drain().await;
        })
        .await;
}

#[tokio::test]
async fn reports_uncertain_provider_persistence_explicitly_for_s() {
    LocalSet::new()
        .run_until(async {
            for (method, label) in [(Method::POST, "Create"), (Method::PUT, "Update")] {
                let fixture = Fixture::new().await;
                let (query, payload) = if method == Method::PUT {
                    let (status, created) =
                        fixture.request(Method::POST, "", provider("Before")).await;
                    assert_eq!(status, StatusCode::CREATED, "{created}");
                    (
                        format!("?id={}", created["id"].as_str().unwrap()),
                        json!({"label": label, "revision": created["revision"]}),
                    )
                } else {
                    (String::new(), provider(label))
                };
                let assignment_file = fixture.workspace.path().join(ASSIGNMENT_FILE);
                let assignments = read_json(&assignment_file).await;
                let fault = fail_directory_sync(fixture.config.path());
                let (status, body) = fixture
                    .request(method.clone(), &query, payload.clone())
                    .await;
                drop(fault);
                assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{method}: {body}");
                assert_eq!(body["errorCode"], "API_PROVIDER_STORAGE_UNAVAILABLE");
                assert_eq!(body["retryable"], false);
                assert_eq!(
                    fixture.read_profiles().await["apiProviders"][0]["label"],
                    label
                );
                assert_eq!(read_json(&assignment_file).await, assignments);
                let (status, body) = fixture.request(method, &query, payload).await;
                assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
                assert_eq!(body["errorCode"], "API_PROVIDER_STORAGE_UNAVAILABLE");
                assert_eq!(body["retryable"], false);
                fixture.drain().await;
            }
        })
        .await;
}

#[tokio::test]
async fn browser_proxy_edits_require_revision_and_survive_restart() {
    LocalSet::new().run_until(check_browser_proxy_edits()).await;
}

async fn check_browser_proxy_edits() {
    let f = Fixture::new().await;
    let (_, created) = f.request(Method::POST, "", provider("Example")).await;
    let query = format!("?id={}", created["id"].as_str().unwrap());
    let (_, snapshot) = f.request(Method::GET, "", Value::Null).await;
    assert_eq!(snapshot["providers"][0]["proxy"], json!({"mode":"inherit"}));
    assert!(
        f.read_profiles().await["apiProviders"][0]
            .get("proxy")
            .is_none()
    );
    let direct = json!({"mode":"direct"});
    let invalid = json!({"mode":"custom","httpProxy":"http://secret@proxy.example"});
    for bad in [
        json!({"proxy":direct}),
        json!({"revision":1,"proxy":null}),
        json!({"revision":1,"proxy":["direct"]}),
        json!({"revision":1,"proxy":invalid}),
    ] {
        let (status, body) = f.request(Method::PUT, &query, bad).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(body.to_string().contains("proxy"));
        assert!(!body.to_string().contains("secret"));
    }
    let patch = json!({"revision":1,"proxy":direct});
    let (status, result) = f.request(Method::PUT, &query, patch.clone()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(result["revision"], 2);
    assert_eq!(
        f.request(Method::PUT, &query, patch).await.0,
        StatusCode::CONFLICT
    );
    let (_, snapshot) = f.request(Method::GET, "", Value::Null).await;
    assert_eq!(snapshot["providers"][0]["proxy"], direct);
    let reopened = ApiProviderStore::open(f.config.path().to_str().unwrap(), Rc::new(SystemClock))
        .await
        .unwrap();
    assert_eq!(
        reopened.list().unwrap()[0].proxy,
        garcon_contract::provider_proxy::ProviderProxyPolicy::Direct
    );
    let reset = json!({"revision":2,"proxy":{"mode":"inherit"}});
    assert_eq!(
        f.request(Method::PUT, &query, reset).await.0,
        StatusCode::OK
    );
    let mut disk = f.read_profiles().await;
    assert!(disk["apiProviders"][0].get("proxy").is_none());
    disk["apiProviders"][0]["proxy"] = Value::Null;
    tokio::fs::write(
        f.config.path().join("api-providers.json"),
        serde_json::to_vec(&disk).unwrap(),
    )
    .await
    .unwrap();
    assert!(
        ApiProviderStore::open(f.config.path().to_str().unwrap(), Rc::new(SystemClock))
            .await
            .is_err()
    );
    f.drain().await;
}

#[tokio::test]
async fn cli_cannot_read_editor_profiles() {
    let f = Fixture::new().await;
    let url = Url::parse(&format!("http://localhost{PATH}")).unwrap();
    let request = Request::get(url.as_str())
        .body(RequestBody::new(
            http_body_util::Full::new(bytes::Bytes::new()),
            CancellationToken::new(),
        ))
        .unwrap();
    let response = invoke_raw_route(
        &f.routes[PATH][&Method::GET],
        request,
        url,
        HttpRouteContext::private_cli(None),
    )
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn a_deletion_requires_the_revision_it_was_confirmed_against() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new().await;
            let (_, created) = fixture.request(Method::POST, "", provider("Shared")).await;
            let id = created["id"].as_str().unwrap();
            let delete = async |revision: &str| {
                let query = format!("?id={id}&acknowledgeSharedImpact=true{revision}");
                fixture.request(Method::DELETE, &query, Value::Null).await
            };
            for revision in ["", "&revision=", "&revision=0", "&revision=latest"] {
                let (status, refused) = delete(revision).await;
                assert_eq!(status, StatusCode::BAD_REQUEST, "{refused}");
                assert_eq!(refused["errorCode"], "VALIDATION_FAILED");
            }
            let update = json!({"label": "Changed", "revision": created["revision"]});
            let (status, updated) = fixture
                .request(Method::PUT, &format!("?id={id}"), update)
                .await;
            assert_eq!(status, StatusCode::OK, "{updated}");
            let (status, refused) = delete(&format!("&revision={}", created["revision"])).await;
            assert_eq!(status, StatusCode::CONFLICT, "{refused}");
            assert_eq!(refused["errorCode"], "API_PROVIDER_CONFIGURATION_CHANGED");
            let (status, deleted) = delete(&format!("&revision={}", updated["revision"])).await;
            assert_eq!(status, StatusCode::OK, "{deleted}");
        })
        .await;
}

#[tokio::test]
async fn missing_profile_ids_keep_their_reply_bytes_status_and_headers() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new().await;
            let (status, created) = fixture.request(Method::POST, "", provider("Kept")).await;
            assert_eq!(status, StatusCode::CREATED, "{created}");
            let before = fixture.read_profiles().await;
            let update = json!({"label": "Changed", "revision": created["revision"]});
            for (method, query, body) in [
                (Method::PUT, "", update.clone()),
                (Method::PUT, "?id=", update),
                (Method::DELETE, "?acknowledgeSharedImpact=true", Value::Null),
                (
                    Method::DELETE,
                    "?id=&acknowledgeSharedImpact=true",
                    Value::Null,
                ),
            ] {
                let (status, headers, reply) = fixture.raw(method.clone(), query, body).await;
                let reply = String::from_utf8(reply).unwrap();
                assert_eq!(status, StatusCode::BAD_REQUEST, "{method} {query}: {reply}");
                assert_eq!(headers.len(), 1, "{headers:?}");
                assert_eq!(
                    headers[http::header::CONTENT_TYPE],
                    "application/json;charset=utf-8"
                );
                assert_eq!(
                    reply,
                    r#"{"success":false,"error":"id query parameter is required","errorCode":"VALIDATION_FAILED","retryable":false}"#
                );
            }
            assert_eq!(fixture.read_profiles().await, before);
            fixture.drain().await;
        })
        .await;
}
