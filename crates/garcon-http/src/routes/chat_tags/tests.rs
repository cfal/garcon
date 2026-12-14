use std::cell::RefCell;

use garcon_base::{KeyedLock, json_file_store::testing::fail_directory_sync};
use garcon_chats::{
    chat_tag_mutation_service::{TagArchiveState, TagBoardCatalog, TagCatalogLease},
    store::ChatRegistry,
};
use garcon_contract::chat_tags_contracts::SetChatTagsResponse;
use garcon_stores::chat_boards::errors::ChatBoardDomainError;
use http::Request;
use serde_json::{Value, json};
use tokio::task::LocalSet;
use url::Url;

use crate::{
    http_route::{invoke_raw_route, invoke_shared_route},
    http_route_types::{ForwardedDispatch, HttpRouteContext, RouteBody},
    listener::{RequestBody, panic_child},
    route_request::ForwardedCall,
};

use super::*;

const TAGS: &str = "/api/v1/chats/tags";
const DELTA: &str = "/api/v1/chats/tags/delta";
const TRANSITION: &str = "/api/v1/chats/tag-transition";
const BOARD: &str = "11111111-1111-4111-8111-111111111111";
const SOURCE: &str = "22222222-2222-4222-8222-222222222222";
const TARGET: &str = "33333333-3333-4333-8333-333333333333";
const CHAT: &str = "1000000000000001";

#[test]
fn tag_errors_carry_the_envelope_and_only_the_extras_that_exist() {
    let mut conflict =
        ChatBoardDomainError::new("CHAT_TAG_REVISION_CONFLICT", "Tags changed", 409, true);
    conflict.current_tags = Some(vec!["review".into(), "release".into()]);
    conflict.catalog = Some(serde_json::from_value(json!({"revision": 1, "boards": []})).unwrap());
    let response = route_failure(Box::new(conflict)).unwrap();
    assert_eq!(response.status(), StatusCode::CONFLICT);
    assert_eq!(
        response.body().as_deref(),
        Some(br#"{"success":false,"error":"Tags changed","errorCode":"CHAT_TAG_REVISION_CONFLICT","retryable":true,"currentTags":["review","release"],"catalog":{"revision":1,"boards":[]}}"#.as_slice())
    );

    let unknown =
        ChatBoardDomainError::new("CHAT_TAG_SAVE_UNKNOWN", "Save unconfirmed", 503, false);
    let response = route_failure(Box::new(unknown)).unwrap();
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        response.body().as_deref(),
        Some(br#"{"success":false,"error":"Save unconfirmed","errorCode":"CHAT_TAG_SAVE_UNKNOWN","retryable":false,"recoveryRequired":true}"#.as_slice())
    );
}

#[test]
fn other_tag_failures_stay_reported_and_answer_the_unhandled_error() {
    let root = tempfile::tempdir().unwrap();
    let error = std::fs::read(root.path().join("missing")).unwrap_err();
    let response = route_failure(Box::new(error)).unwrap();
    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(
        response.body().as_deref(),
        Some(br#"{"success":false,"error":"Internal server error","errorCode":"INTERNAL_ERROR","retryable":true}"#.as_slice())
    );
}

async fn call(route: &Route, method: Method, path: &str, body: Value) -> (StatusCode, Value) {
    let (status, _, body) = exchange(route, method, path, body).await;
    (status, garcon_js::json::from_slice(&body).unwrap())
}

async fn exchange(
    route: &Route,
    method: Method,
    path: &str,
    body: Value,
) -> (StatusCode, http::HeaderMap, Vec<u8>) {
    let url = Url::parse(&format!("http://localhost{path}")).unwrap();
    let request = Request::builder()
        .method(method)
        .uri(url.as_str())
        .header(http::header::CONTENT_TYPE, "application/json")
        .body(RequestBody::new(
            http_body_util::Full::new(serde_json::to_vec(&body).unwrap().into()),
            Default::default(),
        ))
        .unwrap();
    let reply = invoke_raw_route(
        route,
        request,
        url,
        HttpRouteContext::new(None, ([127, 0, 0, 1], 0).into()),
    )
    .await
    .unwrap();
    let RouteBody::Buffered(Some(body)) = reply.body() else {
        panic!("expected JSON");
    };
    (reply.status(), reply.headers().clone(), body.to_vec())
}

struct TagRefusal {
    method: Method,
    path: &'static str,
    query: &'static str,
    body: Value,
    message: &'static str,
}

fn tag_refusal_cases() -> [TagRefusal; 5] {
    let required = |query| TagRefusal {
        method: Method::GET,
        path: TAGS,
        query,
        body: Value::Null,
        message: "chatId is required",
    };
    let delta = |body, message| TagRefusal {
        method: Method::PATCH,
        path: DELTA,
        query: "",
        body,
        message,
    };
    [
        required("?other=1"),
        required(""),
        required("?chatId=%20"),
        delta(
            json!({"chatId":CHAT,"addTags":null,"removeTags":["ops"]}),
            "addTags must be a tag list",
        ),
        delta(
            json!({"chatId":CHAT,"addTags":[]}),
            "chatId and at least one tag change are required",
        ),
    ]
}

async fn tag_refusals() -> Vec<(StatusCode, http::HeaderMap, Vec<u8>)> {
    let root = tempfile::tempdir().unwrap();
    let registry = ChatRegistry::open(root.path()).await.unwrap();
    let ports = Rc::new(UnusedTransitionPorts);
    let service =
        ChatTagMutationService::new(registry, Rc::new(KeyedLock::new()), ports.clone(), ports);
    let routes = create_chat_tag_routes(&service);
    let mut replies = Vec::new();
    for case in tag_refusal_cases() {
        let path = format!("{}{}", case.path, case.query);
        let route = &routes[case.path][&case.method];
        replies.push(exchange(route, case.method, &path, case.body).await);
    }
    replies
}

#[tokio::test]
async fn tag_refusals_keep_their_reply_bytes_status_and_headers() {
    LocalSet::new()
        .run_until(async {
            let replies = tag_refusals().await;
            let cases = tag_refusal_cases();
            assert_eq!(replies.len(), cases.len());
            for ((status, headers, body), case) in replies.into_iter().zip(cases) {
                let body = String::from_utf8(body).unwrap();
                assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
                assert_eq!(headers.len(), 1, "{headers:?}");
                assert_eq!(
                    headers[http::header::CONTENT_TYPE],
                    "application/json;charset=utf-8"
                );
                assert_eq!(
                    body,
                    format!(
                        r#"{{"success":false,"error":"{}","errorCode":"CHAT_TAG_VALIDATION_FAILED","retryable":false}}"#,
                        case.message
                    )
                );
            }
        })
        .await;
}

#[test]
fn tag_refusals_are_never_reported_as_unhandled() {
    if let Some(stderr) = panic_child::stderr_of(
        "routes::chat_tags::tests::tag_refusals_are_never_reported_as_unhandled",
    ) {
        assert_eq!(
            stderr.matches("Unhandled route error").count(),
            0,
            "{stderr}"
        );
        return;
    }
    panic_child::run_local(async {
        tag_refusals().await;
    });
}

#[tokio::test]
async fn accepts_a_desired_set_without_weakening_patch_baseline_validation() {
    let set = mutation_route(Mutation::Set, async |input, _| {
        let TagWrite::Set(input) = input else {
            panic!("wrong command");
        };
        assert_eq!(input.tags, ["review"]);
        reply(Ok(SetChatTagsResponse {
            success: true,
            chat_id: input.chat_id,
            tags: input.tags,
            changed: true,
        }))
    });
    let replace = mutation_route(Mutation::Replace, async |_, _| {
        panic!("PATCH without a baseline")
    });
    let input = json!({"chatId":CHAT,"tags":["Review"]});
    assert_eq!(
        call(&set, Method::PUT, TAGS, input.clone()).await,
        (
            StatusCode::OK,
            json!({"success":true,"chatId":CHAT,"tags":["review"],"changed":true})
        ),
    );
    assert_eq!(call(&replace, Method::PATCH, TAGS, input).await.0, 400);
    let invalid_set = mutation_route(Mutation::Set, async |_, _| {
        panic!("PUT accepted a baseline")
    });
    assert_eq!(
        call(
            &invalid_set,
            Method::PUT,
            TAGS,
            json!({"chatId":CHAT,"tags":["Review"],"expectedTags":[]})
        )
        .await
        .0,
        400,
    );
}

#[tokio::test]
async fn normalizes_replacement_and_delta_input_at_the_boundary() {
    let replace = mutation_route(Mutation::Replace, async |input, _| {
        let TagWrite::Replace(input) = input else {
            panic!("wrong command");
        };
        assert_eq!(
            serde_json::to_value(input).unwrap(),
            json!({"chatId":CHAT,"expectedTags":["ready"],"tags":["in-review"]})
        );
        reply(Ok(json!({"success":true})))
    });
    let delta = mutation_route(Mutation::Delta, async |input, _| {
        let TagWrite::Delta(input) = input else {
            panic!("wrong command");
        };
        assert_eq!(
            serde_json::to_value(input).unwrap(),
            json!({"chatId":CHAT,"addTags":["needs-review"],"removeTags":["ready"]})
        );
        reply(Ok(json!({"success":true})))
    });
    assert_eq!(
        call(
            &replace,
            Method::PATCH,
            TAGS,
            json!({"chatId":CHAT,"expectedTags":["Ready"],"tags":["In Review"]})
        )
        .await
        .0,
        200
    );
    assert_eq!(
        call(
            &delta,
            Method::PATCH,
            DELTA,
            json!({"chatId":CHAT,"addTags":["Needs Review"],"removeTags":["Ready"]})
        )
        .await
        .0,
        200
    );
}

#[tokio::test]
async fn patch_chat_tags_normalization() {
    for (tags, expected) in [
        (vec!["hello world"], vec!["hello-world"]),
        (vec!["ops!@#$"], vec!["ops"]),
        (vec!["a---b"], vec!["a-b"]),
        (vec!["-leading-trailing-"], vec!["leading-trailing"]),
        (vec!["!!!", "valid"], vec!["valid"]),
        (vec!["Ops", "ops", "OPS"], vec!["ops"]),
        (vec!["zebra", "alpha", "mid"], vec!["alpha", "mid", "zebra"]),
    ] {
        let captured = Rc::new(RefCell::new(Vec::new()));
        let route = mutation_route(Mutation::Replace, {
            let captured = captured.clone();
            async move |input, _| {
                let TagWrite::Replace(input) = input else {
                    panic!("wrong command");
                };
                let response = json!({"success":true,"chatId":input.chat_id,"tags":input.tags,
                    "addedTags":input.tags,"removedTags":[]});
                captured
                    .borrow_mut()
                    .push(serde_json::to_value(input).unwrap());
                reply(Ok(response))
            }
        });
        let (status, result) = call(
            &route,
            Method::PATCH,
            TAGS,
            json!({"chatId":CHAT,"expectedTags":[],"tags":tags}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{tags:?}");
        assert_eq!(result["tags"], json!(expected), "{tags:?}");
        assert_eq!(
            *captured.borrow(),
            [json!({"chatId":CHAT,"expectedTags":[],"tags":expected})],
            "{tags:?}"
        );
    }
}

fn transition_input(target: Value) -> Value {
    json!({"chatId":CHAT,"boardId":BOARD,"sourceColumnId":SOURCE,"target":target,
        "expectedCatalogRevision":4,"expectedTags":["ready"]})
}

fn transition_route(calls: Rc<RefCell<Vec<Value>>>) -> Route {
    mutation_route(Mutation::Transition, async move |input, _| {
        let TagWrite::Transition(input) = input else {
            panic!("wrong command");
        };
        calls
            .borrow_mut()
            .push(serde_json::to_value(input).unwrap());
        reply(Ok(json!({"success":true})))
    })
}

#[tokio::test]
async fn forwards_transition_identities_and_selected_any_tags() {
    let calls = Rc::new(RefCell::new(vec![]));
    let route = transition_route(calls.clone());
    assert_eq!(
        call(
            &route,
            Method::POST,
            TRANSITION,
            transition_input(
                json!({"kind":"column","columnId":TARGET,"selectedTargetTags":["Review"]})
            )
        )
        .await
        .0,
        200,
    );
    assert_eq!(
        *calls.borrow(),
        [transition_input(
            json!({"kind":"column","columnId":TARGET,"selectedTargetTags":["review"]})
        )]
    );
}

#[tokio::test]
async fn forwards_the_explicit_none_target_and_rejects_mixed_target_intent() {
    let calls = Rc::new(RefCell::new(vec![]));
    let route = transition_route(calls.clone());
    let valid = transition_input(json!({"kind":"none"}));
    assert_eq!(
        call(&route, Method::POST, TRANSITION, valid.clone())
            .await
            .0,
        200
    );
    for target in [
        json!({"kind":"none","columnId":TARGET}),
        json!({"kind":"unknown"}),
        json!({"kind":"none","selectedTargetTags":[]}),
        json!({"kind":{"none":null}}),
        json!({"kind":{"column":null},"columnId":TARGET,"selectedTargetTags":["review"]}),
    ] {
        let (status, body) = call(
            &route,
            Method::POST,
            TRANSITION,
            transition_input(target.clone()),
        )
        .await;
        assert_eq!(status, 400, "{target}");
        assert_eq!(body["errorCode"], "CHAT_TAG_VALIDATION_FAILED", "{target}");
    }
    assert_eq!(*calls.borrow(), [valid]);
}

struct UnusedTransitionPorts;

#[async_trait::async_trait(?Send)]
impl TagBoardCatalog for UnusedTransitionPorts {
    async fn acquire_revision(
        &self,
        _: u64,
    ) -> Result<Box<dyn TagCatalogLease + '_>, Box<dyn Error>> {
        panic!("replacement must not acquire a board revision");
    }
}

#[async_trait::async_trait(?Send)]
impl TagArchiveState for UnusedTransitionPorts {
    async fn confirm_archive_state(&self, _: &str) -> Result<bool, Box<dyn Error>> {
        panic!("replacement must not inspect archive state");
    }
}

async fn seeded_tag_service(root: &std::path::Path) -> Rc<ChatTagMutationService> {
    let chats = json!({"version":6,"sessions":{(CHAT):{
        "agentId":"shell","agentOwnershipEpoch":"epoch","agentSettingsById":{},
        "projectPath":"/synthetic","tags":["ready"],"carryOverSegments":[],
        "parentChatId":null,"lineage":null,"nativeSeedReceipt":null,"carryOverMigrationQuarantine":null
    }}});
    tokio::fs::write(root.join("chats.json"), chats.to_string())
        .await
        .unwrap();
    let registry = ChatRegistry::open(root).await.unwrap();
    let ports = Rc::new(UnusedTransitionPorts);
    ChatTagMutationService::new(registry, Rc::new(KeyedLock::new()), ports.clone(), ports)
}

#[tokio::test]
async fn rejects_empty_deltas_and_preserves_unknown_durability_recovery_metadata() {
    let invalid = mutation_route(Mutation::Delta, async |_, _| {
        panic!("empty delta reached the writer")
    });
    assert_eq!(
        call(
            &invalid,
            Method::PATCH,
            DELTA,
            json!({"chatId":CHAT,"addTags":[]})
        )
        .await
        .0,
        400
    );

    LocalSet::new().run_until(async {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("chats.json");
        let service = seeded_tag_service(root.path()).await;
        let routes = create_chat_tag_routes(&service);
        let (status, body) = call(&routes[TAGS][&Method::PATCH], Method::PATCH, TAGS,
            json!({"chatId":CHAT,"expectedTags":[],"tags":["review"]})).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(body, json!({
            "success":false,
            "error":"Chat tags changed in another client; review the latest tags",
            "errorCode":"CHAT_TAG_REVISION_CONFLICT",
            "retryable":true,
            "currentTags":["ready"],
        }));
        let failure = fail_directory_sync(root.path());
        let (status, body) = call(&routes[TAGS][&Method::PATCH], Method::PATCH, TAGS,
            json!({"chatId":CHAT,"expectedTags":["ready"],"tags":["review"]})).await;
        drop(failure);
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(body, json!({
            "success":false,
            "error":"The tag save may have completed and must be confirmed before another change",
            "errorCode":"CHAT_TAG_SAVE_UNKNOWN",
            "retryable":false,
            "recoveryRequired":true,
        }));
        let disk: Value = garcon_js::json::from_slice(&tokio::fs::read(file).await.unwrap()).unwrap();
        assert_eq!(disk["sessions"][CHAT]["tags"], json!(["review"]));
        service.drain().await;
    }).await;
}

#[tokio::test]
async fn reads_a_desired_set_as_the_normalized_tag_list() {
    let calls = Rc::new(RefCell::new(vec![]));
    let set = mutation_route(Mutation::Set, {
        let calls = calls.clone();
        async move |input, _| {
            let TagWrite::Set(input) = input else {
                panic!("wrong command");
            };
            calls.borrow_mut().push((input.chat_id, input.tags));
            reply(Ok(json!({"success":true})))
        }
    });
    for (body, tags) in [
        (
            json!({"chatId":" chat-a ","tags":["Review Needed","review-needed","ops!",""]}),
            json!(["ops", "review-needed"]),
        ),
        (
            json!({"chatId":"chat-a","tags":["\u{dc}n\u{ef}c\u{f6}d\u{e9}","\u{212a}"]}),
            json!(["k", "ncd"]),
        ),
    ] {
        assert_eq!(
            call(&set, Method::PUT, TAGS, body.clone()).await.0,
            200,
            "{body}"
        );
        let (chat_id, read) = calls.borrow_mut().pop().unwrap();
        assert_eq!((chat_id.as_str(), json!(read)), ("chat-a", tags));
    }
}

#[tokio::test]
async fn refuses_requests_that_are_not_tag_writes_with_the_tag_code() {
    let refused = |kind| {
        mutation_route(kind, async |_, _| {
            panic!("an invalid request reached the writer")
        })
    };
    let column = json!({"kind":"column","columnId":TARGET});
    let cases = [
        (Mutation::Set, TAGS, json!({"chatId":"chat-a"})),
        (Mutation::Set, TAGS, json!({"chatId":"chat-a","tags":"ops"})),
        (Mutation::Set, TAGS, json!({"chatId":"chat-a","tags":[1]})),
        (
            Mutation::Set,
            TAGS,
            json!({"chatId":"chat-a","tags":[],"expectedTags":[]}),
        ),
        (Mutation::Set, TAGS, json!({"chatId":"","tags":["ops"]})),
        (
            Mutation::Set,
            TAGS,
            json!({"chatId":"\u{a0}","tags":["ops"]}),
        ),
        (Mutation::Set, TAGS, json!(["chat-a", ["ops"]])),
        (
            Mutation::Replace,
            TAGS,
            json!({"chatId":CHAT,"tags":["ops"]}),
        ),
        (
            Mutation::Delta,
            DELTA,
            json!({"chatId":CHAT,"addTags":null,"removeTags":["ops"]}),
        ),
        (
            Mutation::Delta,
            DELTA,
            json!({"chatId":CHAT,"addTags":[""],"removeTags":[]}),
        ),
        (
            Mutation::Delta,
            DELTA,
            json!({"chatId":CHAT,"addTags":["ops"],"tags":[]}),
        ),
        (Mutation::Transition, TRANSITION, json!({"chatId":CHAT})),
        (Mutation::Transition, TRANSITION, {
            let mut input = transition_input(column.clone());
            input["expectedCatalogRevision"] = json!(-1);
            input
        }),
        (Mutation::Transition, TRANSITION, {
            let mut input = transition_input(column.clone());
            input["expectedCatalogRevision"] = json!(1.5);
            input
        }),
        (Mutation::Transition, TRANSITION, {
            let mut input = transition_input(column.clone());
            input["expectedCatalogRevision"] = json!(9_007_199_254_740_992_u64);
            input
        }),
        (Mutation::Transition, TRANSITION, {
            let mut input = transition_input(column.clone());
            input["boardId"] = json!("AAAAAAAA-1111-4111-8111-111111111111");
            input
        }),
        (
            Mutation::Transition,
            TRANSITION,
            transition_input(json!({"kind":"column"})),
        ),
        (
            Mutation::Transition,
            TRANSITION,
            transition_input(json!({"kind":"column","columnId":TARGET,"selectedTargetTags":null})),
        ),
        (
            Mutation::Transition,
            TRANSITION,
            transition_input(json!({"kind":"column","columnId":TARGET,"extra":true})),
        ),
        (
            Mutation::Transition,
            TRANSITION,
            transition_input(json!(["column", TARGET])),
        ),
    ];
    for (kind, path, body) in cases {
        let method = match kind {
            Mutation::Set => Method::PUT,
            Mutation::Replace | Mutation::Delta => Method::PATCH,
            Mutation::Transition => Method::POST,
        };
        let (status, reply) = call(&refused(kind), method, path, body.clone()).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(
            reply["errorCode"], CHAT_TAG_ERROR_CODES.validation_failed,
            "{body}"
        );
        assert_eq!(reply["retryable"], false, "{body}");
    }
}

fn peer_context() -> HttpRouteContext {
    HttpRouteContext::new(None, ([127, 0, 0, 1], 0).into())
}

async fn recover_through_http(route: &Route, query: &[[&str; 2]]) -> (StatusCode, Value) {
    let url = Url::parse_with_params(
        &format!("http://localhost{TAGS}"),
        query.iter().map(|[key, value]| (*key, *value)),
    )
    .unwrap();
    let request = Request::get(url.as_str())
        .body(RequestBody::new(
            http_body_util::Full::new(bytes::Bytes::new()),
            Default::default(),
        ))
        .unwrap();
    let reply = invoke_raw_route(route, request, url, peer_context())
        .await
        .unwrap();
    let RouteBody::Buffered(Some(body)) = reply.body() else {
        panic!("expected JSON");
    };
    (reply.status(), garcon_js::json::from_slice(body).unwrap())
}

async fn recover_forwarded(route: &Route, query: &[[&str; 2]]) -> (StatusCode, Value) {
    let call = ForwardedCall {
        path: TAGS.into(),
        query: query.iter().map(|pair| pair.map(str::to_owned)).collect(),
        body: garcon_js::json::Opaque::from_value(Value::Null),
        signal: Default::default(),
    };
    let ForwardedDispatch::Shared(reply) = route.handle_forwarded(call, peer_context()) else {
        panic!("tag recovery must be a shared route");
    };
    let reply = invoke_shared_route(reply).await.unwrap();
    let body = reply.body().as_deref().expect("expected JSON");
    (reply.status(), garcon_js::json::from_slice(body).unwrap())
}

#[tokio::test]
async fn forwarded_and_http_tag_recovery_read_the_same_chat_id() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let service = seeded_tag_service(root.path()).await;
            let routes = create_chat_tag_routes(&service);
            let route = &routes[TAGS][&Method::GET];
            let padded = format!(" {CHAT} ");
            let missing = "1000000000000009";
            for (query, status) in [
                (vec![], StatusCode::BAD_REQUEST),
                (vec![["chatId", CHAT]], StatusCode::OK),
                (vec![["chatId", padded.as_str()]], StatusCode::OK),
                (vec![["chatId", CHAT], ["chatId", missing]], StatusCode::OK),
                (vec![["chatId", " "]], StatusCode::BAD_REQUEST),
                (
                    vec![["chatId", CHAT], ["tag", "ready"]],
                    StatusCode::BAD_REQUEST,
                ),
                (vec![["chatId", missing]], StatusCode::NOT_FOUND),
            ] {
                let http = recover_through_http(route, &query).await;
                assert_eq!(http.0, status, "{query:?}");
                assert_eq!(recover_forwarded(route, &query).await, http, "{query:?}");
            }
            assert_eq!(
                recover_through_http(route, &[["chatId", CHAT]]).await.1,
                json!({"success":true,"chatId":CHAT,"tags":["ready"]})
            );
            service.drain().await;
        })
        .await;
}
