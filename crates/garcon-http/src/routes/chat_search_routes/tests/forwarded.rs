use http::Request;
use url::Url;

use crate::{
    controller_cli_routes::tests::cli_route_failure,
    http_route::{invoke_raw_route, invoke_shared_route},
    http_route_types::{ForwardedDispatch, HttpRouteContext, RouteBody},
    listener::RequestBody,
    route_request::ForwardedCall,
};

use super::*;

const SEARCH: &str = "/api/v1/chats/search";
const STATUS: &str = "/api/v1/chats/search/status";
const REBUILD: &str = "/api/v1/chats/search/rebuild";

#[derive(Clone, Copy, Debug)]
enum Source {
    Http,
    Forwarded,
}

fn peer_context() -> HttpRouteContext {
    HttpRouteContext::new(None, ([127, 0, 0, 1], 0).into())
}

fn json_body(body: Option<&[u8]>) -> Value {
    body.map_or(Value::Null, |body| {
        garcon_js::json::from_slice(body).unwrap()
    })
}

async fn through_http(
    route: &Route,
    method: &Method,
    path: &str,
    body: &Value,
    signal: CancellationToken,
) -> (StatusCode, Value) {
    let url = Url::parse(&format!("http://localhost{path}")).unwrap();
    let request = Request::builder()
        .method(method)
        .uri(url.as_str())
        .header(http::header::CONTENT_TYPE, "application/json")
        .body(RequestBody::new(
            http_body_util::Full::new(bytes::Bytes::from(serde_json::to_vec(body).unwrap())),
            signal,
        ))
        .unwrap();
    let reply = invoke_raw_route(route, request, url, peer_context())
        .await
        .map(|reply| {
            reply.map(|body| {
                let RouteBody::Buffered(body) = body else {
                    panic!("expected a buffered reply");
                };
                body
            })
        })
        .unwrap_or_else(|error| cli_route_failure(error.as_ref()));
    (reply.status(), json_body(reply.body().as_deref()))
}

async fn forwarded(
    route: &Route,
    path: &str,
    body: &Value,
    signal: CancellationToken,
) -> (StatusCode, Value) {
    let call = ForwardedCall {
        path: path.into(),
        query: Vec::new(),
        body: garcon_js::json::Opaque::from_value(body.clone()),
        signal,
    };
    let ForwardedDispatch::Shared(reply) = route.handle_forwarded(call, peer_context()) else {
        panic!("{path} must be a shared route");
    };
    let reply = invoke_shared_route(reply)
        .await
        .unwrap_or_else(|error| cli_route_failure(error.as_ref()));
    (reply.status(), json_body(reply.body().as_deref()))
}

fn handler_and_method(path: &str) -> (&'static str, Method) {
    match path {
        SEARCH => ("search", Method::POST),
        STATUS => ("status", Method::GET),
        REBUILD => ("rebuild", Method::POST),
        CHAT_SEARCH_PAGE_PATH => ("search-page", Method::POST),
        other => panic!("unknown search route {other}"),
    }
}

async fn answer(source: Source, path: &str, body: &Value, state: &str) -> Value {
    let (_, method) = handler_and_method(path);
    let index = Rc::new(Index {
        state: state.into(),
        calls: RefCell::default(),
    });
    let (_dir, deps) = fixture(
        (state != "absent").then(|| index.clone() as Rc<dyn ChatSearchDep>),
        Some(index.clone()),
    )
    .await;
    let routes = create_chat_search_routes(Rc::new(deps));
    let route = &routes[path][&method];
    let signal = CancellationToken::new();
    if state == "aborted" {
        signal.cancel();
    }
    let (status, reply) = match source {
        Source::Http => through_http(route, &method, path, body, signal).await,
        Source::Forwarded => forwarded(route, path, body, signal).await,
    };
    json!({"status": status.as_u16(), "body": reply, "calls": &*index.calls.borrow()})
}

#[tokio::test]
async fn forwarded_and_http_search_routes_answer_as_their_handlers() {
    LocalSet::new()
        .run_until(async {
            let needle = json!({"query": "needle"});
            let in_a = json!({"query": "needle", "chatIds": [A]});
            for (path, body, state, status) in [
                (SEARCH, needle.clone(), "ready", 200),
                (SEARCH, in_a, "ready", 200),
                (SEARCH, json!({}), "ready", 400),
                (SEARCH, needle.clone(), "timeout", 503),
                (SEARCH, needle.clone(), "aborted", 499),
                (SEARCH, needle.clone(), "cancelled", 499),
                (SEARCH, needle, "absent", 503),
                (STATUS, Value::Null, "absent", 200),
                (REBUILD, Value::Null, "ready", 409),
                (REBUILD, Value::Null, "absent", 503),
            ] {
                let (handler, _) = handler_and_method(path);
                let direct = run_route(handler, &body, state).await;
                assert_eq!(direct["status"], status, "{path} {state} {body}");
                for source in [Source::Http, Source::Forwarded] {
                    assert_eq!(
                        answer(source, path, &body, state).await,
                        direct,
                        "{source:?} {path} {state} {body}"
                    );
                }
            }
        })
        .await;
}

fn search_page(field: &str, value: Value) -> Value {
    let mut page =
        json!({"query":"needle","sort":"relevance","offset":0,"limit":10,"snippetLimit":1});
    page[field] = value;
    page
}

#[tokio::test]
async fn forwarded_and_http_search_pages_answer_alike() {
    LocalSet::new()
        .run_until(async {
            let oversized = search_page("filter", json!("x".repeat(64 * 1024)));
            for (body, state, status) in [
                (search_page("limit", json!(10)), "ready", Some(200)),
                (oversized, "ready", Some(413)),
                (search_page("limit", json!("synthetic")), "ready", Some(400)),
                (search_page("limit", json!(10)), "absent", Some(503)),
                (search_page("limit", json!(10)), "aborted", None),
            ] {
                let http = answer(Source::Http, CHAT_SEARCH_PAGE_PATH, &body, state).await;
                if let Some(status) = status {
                    assert_eq!(http["status"], status, "{state} {body}");
                }
                assert_eq!(
                    answer(Source::Forwarded, CHAT_SEARCH_PAGE_PATH, &body, state).await,
                    http,
                    "{state} {body}"
                );
            }
        })
        .await;
}
