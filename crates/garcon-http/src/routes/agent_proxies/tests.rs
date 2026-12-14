use super::*;
use crate::{http_route::invoke_raw_route, http_route_types::RouteBody, listener::RequestBody};
use http::Request;
use serde_json::{Value, json};
use tokio::task::LocalSet;
use tokio_util::sync::CancellationToken;

const PATH: &str = "/api/v1/agent-proxies";
async fn request(
    routes: &RouteMap<Route>,
    method: Method,
    query: &str,
    body: Value,
    context: HttpRouteContext,
) -> (StatusCode, Value) {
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
    let reply = invoke_raw_route(&routes[PATH][&method], request, url, context)
        .await
        .unwrap();
    let RouteBody::Buffered(Some(body)) = reply.body() else {
        panic!("expected JSON")
    };
    (reply.status(), garcon_js::json::from_slice(body).unwrap())
}

#[tokio::test]
async fn browser_only_conditional_edits() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let store = ExecutorConfigStore::open(root.path()).await.unwrap();
            let changes = Rc::new(std::cell::Cell::new(0));
            let routes = create_agent_proxy_routes(
                store,
                Rc::new({
                    let changes = changes.clone();
                    move || {
                        changes.set(changes.get() + 1);
                        Ok(())
                    }
                }),
            );
            let browser = || HttpRouteContext::new(None, ([127, 0, 0, 1], 0).into());
            let local = "?executorId=local";
            let edit =
                json!({"agentId":"codex","expected":{"mode":"inherit"},"proxy":{"mode":"direct"}});
            for method in [Method::GET, Method::PUT] {
                assert_eq!(
                    request(
                        &routes,
                        method.clone(),
                        local,
                        edit.clone(),
                        HttpRouteContext::private_cli(None)
                    )
                    .await
                    .0,
                    StatusCode::FORBIDDEN
                );
                for query in ["", "?executorId=bad", "?executorId=local&executorId=local"] {
                    assert_eq!(
                        request(&routes, method.clone(), query, edit.clone(), browser())
                            .await
                            .0,
                        StatusCode::BAD_REQUEST
                    );
                }
            }
            for agent in ["shell", "openai", "unknown"] {
                let mut bad = edit.clone();
                bad["agentId"] = json!(agent);
                assert_eq!(
                    request(&routes, Method::PUT, local, bad, browser()).await.0,
                    StatusCode::BAD_REQUEST
                );
            }
            for bad in [
                json!(["codex", {"mode":"inherit"}, {"mode":"direct"}]),
                json!({"agentId":"codex","expected":{"mode":"inherit"},"proxy":["custom","http://secret"]}),
            ] {
                let (status, error) = request(&routes, Method::PUT, local, bad, browser()).await;
                assert_eq!(status, StatusCode::BAD_REQUEST);
                assert!(!error.to_string().contains("secret"));
            }
            let mut bad = edit.clone();
            bad["proxy"] = json!({"mode":"custom","httpProxy":null});
            let (status, error) = request(&routes, Method::PUT, local, bad, browser()).await;
            assert_eq!(status, StatusCode::BAD_REQUEST);
            assert!(error["error"].as_str().unwrap().contains("proxy.httpProxy"));
            for field in ["expected", "proxy"] {
                let mut bad = edit.clone();
                bad[field] = json!({"mode":"custom","httpProxy":"http://secret@proxy.test"});
                let (status, error) = request(&routes, Method::PUT, local, bad, browser()).await;
                assert_eq!(status, StatusCode::BAD_REQUEST);
                assert_eq!(error["errorCode"], "VALIDATION_FAILED");
                let message = error["error"].as_str().unwrap();
                assert!(message.contains(field));
                assert!(message.contains("httpProxy"));
                assert!(!error.to_string().contains("secret"));
                assert!(!error.to_string().contains("proxy.test"));
            }
            let snapshot = json!({"byAgent":{"codex":{"mode":"direct"}}});
            assert_eq!(
                request(&routes, Method::PUT, local, edit.clone(), browser()).await,
                (StatusCode::OK, snapshot.clone())
            );
            assert_eq!(
                request(&routes, Method::GET, local, Value::Null, browser()).await,
                (StatusCode::OK, snapshot)
            );
            assert_eq!(
                request(&routes, Method::PUT, local, edit.clone(), browser())
                    .await
                    .0,
                StatusCode::CONFLICT
            );
            let mut same = edit;
            same["expected"] = json!({"mode":"direct"});
            assert_eq!(
                request(&routes, Method::PUT, local, same, browser())
                    .await
                    .0,
                StatusCode::OK
            );
            assert_eq!(changes.get(), 1);
        })
        .await;
}
