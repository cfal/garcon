use garcon_contract::git::GIT_REVIEW_DOCUMENT_LIMITS;
use http::Request;
use url::Url;

use crate::{
    http_route::invoke_raw_route,
    http_route_types::{HttpRouteContext, RouteBody},
    listener::RequestBody,
};

use super::*;

const SNAPSHOT: &str = "/api/v1/git/comparisons/snapshot";
const FRESHNESS: &str = "/api/v1/git/comparisons/freshness";
const REMOTE: &str = "33333333-3333-4333-8333-333333333333";

async fn post(
    routes: &RouteMap<Route>,
    path: &str,
    body: Value,
    signal: CancellationToken,
) -> (StatusCode, Value) {
    let url = Url::parse(&format!("http://localhost{path}")).unwrap();
    let request = Request::builder()
        .method(Method::POST)
        .uri(url.as_str())
        .header(http::header::CONTENT_TYPE, "application/json")
        .body(RequestBody::new(
            http_body_util::Full::new(serde_json::to_vec(&body).unwrap().into()),
            signal,
        ))
        .unwrap();
    let reply = invoke_raw_route(
        &routes[path][&Method::POST],
        request,
        url,
        HttpRouteContext::new(None, ([127, 0, 0, 1], 0).into()),
    )
    .await
    .unwrap();
    let RouteBody::Buffered(Some(bytes)) = reply.body() else {
        panic!("expected JSON");
    };
    (reply.status(), garcon_js::json::from_slice(bytes).unwrap())
}

fn snapshot_request() -> Value {
    json!({"project":"/project","from":{"kind":"revision","revision":"main"},
        "to":{"kind":"working-tree"},"mode":"direct"})
}

fn rejects_before_dispatch() -> RouteMap<Route> {
    create_git_routes_with(async |_, _, _| panic!("invalid comparison reached dispatch"))
}

async fn assert_dispatch(path: &str, input: Value, expected_method: GitMethod, response: Value) {
    let mut expected_request = input.clone();
    expected_request
        .as_object_mut()
        .unwrap()
        .shift_remove("project");
    expected_request["projectPath"] = json!("/project");
    let signal = CancellationToken::new();
    let routes = create_git_routes_with({
        let signal = signal.clone();
        let response = response.clone();
        async move |executor: &str, forwarded: &CancellationToken, call: ExecutionGitRequests| {
            assert_eq!(executor, REMOTE);
            assert_eq!(call.method(), expected_method);
            assert_eq!(
                serde_json::to_value(call).unwrap()["request"],
                expected_request
            );
            assert!(!forwarded.is_cancelled());
            signal.cancel();
            assert!(forwarded.is_cancelled());
            Ok(json_response(StatusCode::OK, &response)?)
        }
    });
    let mut input = input;
    input["executorId"] = json!(REMOTE);
    let (status, body) = post(&routes, path, input, signal.clone()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, response);
    assert!(
        signal.is_cancelled(),
        "dispatch did not receive the request"
    );
}

async fn dispatches_repository_query_to_the_named_executor() {
    let routes = create_git_routes_with(async |executor, _, call: ExecutionGitRequests| {
        assert_eq!(executor, REMOTE);
        assert_eq!(call.method(), GitMethod::GetStatus);
        assert_eq!(
            serde_json::to_value(call).unwrap()["request"]["projectPath"],
            "/remote/project"
        );
        Ok(json_response(
            StatusCode::OK,
            &json!({"executorId":REMOTE}),
        )?)
    });
    let path = "/api/v1/git/status";
    let url = Url::parse(&format!(
        "http://localhost{path}?executorId={REMOTE}&project=/remote/project"
    ))
    .unwrap();
    let request = Request::get(url.as_str())
        .body(RequestBody::new(
            http_body_util::Full::new(Default::default()),
            Default::default(),
        ))
        .unwrap();
    let reply = invoke_raw_route(
        &routes[path][&Method::GET],
        request,
        url,
        HttpRouteContext::new(None, ([127, 0, 0, 1], 0).into()),
    )
    .await
    .unwrap();
    assert_eq!(reply.status(), StatusCode::OK);
}

#[tokio::test]
async fn forwards_query_and_body_targets_to_git_dispatch() {
    dispatches_repository_query_to_the_named_executor().await;
    let mut request = snapshot_request();
    request["context"] = json!(7);
    request["bodyCandidateCount"] = json!(4);
    assert_dispatch(SNAPSHOT, request, GitMethod::GetComparisonSnapshot, json!({
        "status":"not-found","project":"/project","endpoint":"from","revision":"main","message":"Missing revision."
    })).await;
}

#[tokio::test]
async fn rejects_malformed_endpoint_discriminants() {
    let routes = rejects_before_dispatch();
    let main = json!({"kind":"revision","revision":"main"});
    for (from, to) in [
        (json!({"kind":"working-tree"}), main.clone()),
        (json!({"kind":"revision","revision":""}), main.clone()),
        (main.clone(), json!({"kind":"unknown"})),
        (main.clone(), json!(["working-tree"])),
        (json!(["revision", "main"]), main.clone()),
    ] {
        let mut input = snapshot_request();
        input["from"] = from;
        input["to"] = to;
        assert_eq!(
            post(&routes, SNAPSHOT, input, CancellationToken::new())
                .await
                .0,
            StatusCode::BAD_REQUEST
        );
    }
}

#[tokio::test]
async fn rejects_merge_base_mode_with_a_working_tree_target() {
    let mut input = snapshot_request();
    input["mode"] = json!("merge-base");
    assert_eq!(
        post(
            &rejects_before_dispatch(),
            SNAPSHOT,
            input,
            CancellationToken::new()
        )
        .await
        .0,
        StatusCode::BAD_REQUEST
    );
}

#[tokio::test]
async fn rejects_invalid_snapshot_limits_s() {
    let routes = rejects_before_dispatch();
    for (key, value) in [
        ("context", json!(-1)),
        (
            "context",
            json!(GIT_REVIEW_DOCUMENT_LIMITS.max_context_lines + 1),
        ),
        ("bodyCandidateCount", json!(0)),
        (
            "bodyCandidateCount",
            json!(GIT_REVIEW_DOCUMENT_LIMITS.max_body_batch_files + 1),
        ),
    ] {
        let mut input = snapshot_request();
        input[key] = value;
        assert_eq!(
            post(&routes, SNAPSHOT, input, CancellationToken::new())
                .await
                .0,
            StatusCode::BAD_REQUEST
        );
    }
}

#[tokio::test]
async fn forwards_frozen_revision_identities_to_the_freshness_operation() {
    let from_hash = "a".repeat(40);
    let request = json!({"project":"/project",
        "from":{"kind":"revision","revision":"origin/main","hash":from_hash},
        "to":{"kind":"revision","revision":"HEAD","hash":"b".repeat(40)}});
    assert_dispatch(
        FRESHNESS,
        request,
        GitMethod::GetComparisonFreshness,
        json!({
            "status":"ready","project":"/project","changedEndpoints":["to"],"fromHash":from_hash,
            "to":{"kind":"revision","hash":"c".repeat(40)}
        }),
    )
    .await;
}

#[tokio::test]
async fn rejects_malformed_comparison_freshness_identities() {
    let routes = rejects_before_dispatch();
    let main = json!({"kind":"revision","revision":"main","hash":"a".repeat(40)});
    let working = json!({"kind":"working-tree","fingerprint":"fp"});
    for (from, to) in [
        (
            json!({"kind":"revision","revision":"main","hash":"short"}),
            working.clone(),
        ),
        (
            json!({"kind":"revision","revision":"","hash":"a".repeat(40)}),
            working.clone(),
        ),
        (
            main.clone(),
            json!({"kind":"revision","revision":"HEAD","hash":"bad"}),
        ),
        (main, json!({"kind":"working-tree","fingerprint":""})),
    ] {
        let input = json!({"project":"/project","from":from,"to":to});
        assert_eq!(
            post(&routes, FRESHNESS, input, CancellationToken::new())
                .await
                .0,
            StatusCode::BAD_REQUEST
        );
    }
}
