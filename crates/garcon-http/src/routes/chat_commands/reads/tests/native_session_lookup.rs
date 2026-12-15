use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use garcon_contract::chat_id::ChatId;
use http::{HeaderMap, Request, header::CONTENT_TYPE};
use http_body_util::BodyExt;

use crate::{
    http_route::{HttpRouteOptions, HttpRouter, invoke_raw_route},
    http_route_types::{
        AuthenticateHttpRequest, HttpRouteContext, RouteBody, RouteFuture, RouteResponse,
        ServerPrincipal,
    },
    listener::{HttpRequest, RequestBody},
    route_error::json_error,
};

use super::*;

const CHAT: &str = "1783725900000200";
const OTHER_CHAT: &str = "1783725900000201";
const SESSION: &str = "synthetic-session";
const REMOTE: &str = "22222222-2222-4222-8222-222222222222";

fn request(input: Value) -> HttpRequest {
    Request::post(NATIVE_SESSION_LOOKUP_PATH)
        .header(http::header::HOST, "localhost")
        .header(http::header::CONTENT_TYPE, "application/json")
        .body(RequestBody::new(
            http_body_util::Full::new(serde_json::to_vec(&input).unwrap().into()),
            Default::default(),
        ))
        .unwrap()
}

async fn post(route: &Route, input: Value) -> (StatusCode, Value) {
    let (status, _, body) = post_raw(route, input).await;
    (status, garcon_js::json::from_str(&body).unwrap())
}

async fn post_raw(route: &Route, input: Value) -> (StatusCode, HeaderMap, String) {
    let url = Url::parse(&format!("http://localhost{NATIVE_SESSION_LOOKUP_PATH}")).unwrap();
    let response = invoke_raw_route(
        route,
        request(input),
        url,
        HttpRouteContext::new(None, ([127, 0, 0, 1], 0).into()),
    )
    .await
    .unwrap();
    let RouteBody::Buffered(Some(body)) = response.body() else {
        panic!("expected JSON");
    };
    (
        response.status(),
        response.headers().clone(),
        String::from_utf8(body.to_vec()).unwrap(),
    )
}

fn error(message: &str, code: &str) -> Value {
    json!({"success": false, "error":message, "errorCode":code, "retryable":false})
}

async fn registry(
    dir: &std::path::Path,
    bindings: &[(&str, &str, Option<&str>)],
) -> Rc<ChatRegistry> {
    let sessions: serde_json::Map<String, Value> = bindings
        .iter()
        .map(|(chat, agent, executor)| {
            (
                chat.to_string(),
                json!({
                    "agentId":agent, "executorId":executor, "agentSessionId":SESSION,
                    "agentOwnershipEpoch":"fixture-epoch", "projectPath":"/synthetic",
                    "agentSettingsById": {}, "carryOverSegments": [],
                    "nativeSeedReceipt": null, "carryOverMigrationQuarantine": null,
                    "parentChatId": null, "lineage": null,
                }),
            )
        })
        .collect();
    tokio::fs::write(
        dir.join("chats.json"),
        json!({"version":6,"sessions":sessions}).to_string(),
    )
    .await
    .unwrap();
    ChatRegistry::open(dir).await.unwrap()
}

#[tokio::test]
async fn returns_the_unique_current_binding_with_an_optional_agent_filter() {
    let route = native_session_lookup_route(
        |agent, executor| Some(matches!((agent, executor), ("codex", None | Some(REMOTE)))),
        |session, agent, executor| {
            assert_eq!(session, SESSION);
            assert!(matches!(
                (agent, executor),
                (None, None) | (Some("codex"), None | Some(REMOTE))
            ));
            NativeSessionLookupResult::Found {
                chat_id: ChatId::parse_str(CHAT).unwrap(),
            }
        },
    );
    for input in [
        json!({"nativeSessionId":SESSION}),
        json!({"nativeSessionId":SESSION,"agent":"codex"}),
        json!({"nativeSessionId":SESSION,"agent":"codex","executorId":REMOTE}),
    ] {
        assert_eq!(
            post(&route, input).await,
            (StatusCode::OK, json!({"chatId":CHAT}))
        );
    }
}

#[tokio::test]
async fn returns_exact_not_found_and_ambiguity_responses_without_candidate_details() {
    let workspace = tempfile::tempdir().unwrap();
    let registry = registry(
        workspace.path(),
        &[(CHAT, "codex", None), (OTHER_CHAT, "claude", None)],
    )
    .await;
    let route = native_session_lookup_route(
        |_, _| Some(true),
        move |session, agent, executor| registry.lookup_native_session(session, agent, executor),
    );
    assert_eq!(
        post(&route, json!({"nativeSessionId":"missing"})).await,
        (
            StatusCode::NOT_FOUND,
            error(
                "No chat matches the native session ID",
                "NATIVE_SESSION_NOT_FOUND"
            )
        )
    );
    assert_eq!(
        post(&route, json!({"nativeSessionId":SESSION})).await,
        (
            StatusCode::CONFLICT,
            error(
                "Multiple chats match the native session ID",
                "NATIVE_SESSION_AMBIGUOUS"
            )
        )
    );
    assert_eq!(
        post(&route, json!({"nativeSessionId":SESSION, "agent":"codex"})).await,
        (StatusCode::OK, json!({"chatId":CHAT}))
    );
}

#[tokio::test]
async fn rejects_invalid_input() {
    let route = native_session_lookup_route(
        |_, _| panic!("invalid input checked availability"),
        |_, _, _| panic!("invalid input attempted lookup"),
    );
    for (input, message) in [
        (json!([]), "request body must be an object"),
        (
            json!({"executorId":false,"agent":null}),
            "nativeSessionId is required",
        ),
        (
            json!({"agent":null,"executorId":false,"nativeSessionId":SESSION}),
            "executorId must be a valid executor ID",
        ),
        (json!({}), "nativeSessionId is required"),
        (json!({"nativeSessionId":""}), "nativeSessionId is required"),
        (
            json!({"nativeSessionId":"x".repeat(257)}),
            "nativeSessionId must be at most 256 bytes",
        ),
        (
            json!({"nativeSessionId":"\u{00e9}".repeat(129)}),
            "nativeSessionId must be at most 256 bytes",
        ),
        (
            json!({"nativeSessionId":"session\0id"}),
            "nativeSessionId must not contain control characters",
        ),
        (
            json!({"nativeSessionId":SESSION,"agent":"Codex"}),
            "agent must be a valid agent ID",
        ),
        (
            json!({"nativeSessionId":SESSION,"agent":"codex","executorId":"bad"}),
            "executorId must be a valid executor ID",
        ),
    ] {
        assert_eq!(
            post(&route, input).await,
            (StatusCode::BAD_REQUEST, error(message, "VALIDATION_FAILED"))
        );
    }
}

#[tokio::test]
async fn rejects_syntactically_valid_unsupported_agents_before_lookup() {
    let route = native_session_lookup_route(
        |agent, executor| {
            assert_eq!((agent, executor), ("cursor", None));
            Some(false)
        },
        |_, _, _| panic!("unsupported agent attempted lookup"),
    );
    assert_eq!(
        post(&route, json!({"nativeSessionId":SESSION,"agent":"cursor"})).await,
        (
            StatusCode::UNPROCESSABLE_ENTITY,
            error("Unsupported agent: cursor", "UNSUPPORTED_AGENT")
        )
    );
}

#[tokio::test]
async fn uses_only_the_registry_supplied_for_the_connected_workspace() {
    let first = tempfile::tempdir().unwrap();
    let second = tempfile::tempdir().unwrap();
    let first_registry = registry(first.path(), &[(CHAT, "codex", None)]).await;
    let second_registry = registry(second.path(), &[(OTHER_CHAT, "codex", None)]).await;
    let make_route = |registry: Rc<ChatRegistry>| {
        native_session_lookup_route(
            |_, _| None,
            move |session, agent, executor| {
                registry.lookup_native_session(session, agent, executor)
            },
        )
    };
    let first = make_route(first_registry);
    let second = make_route(second_registry);
    for input in [
        json!({"nativeSessionId":SESSION}),
        json!({"nativeSessionId":SESSION,"agent":"codex"}),
    ] {
        assert_eq!(
            post(&first, input).await,
            (StatusCode::OK, json!({"chatId":CHAT}))
        );
    }
    assert_eq!(
        post(&second, json!({"nativeSessionId":SESSION})).await,
        (StatusCode::OK, json!({"chatId":OTHER_CHAT}))
    );
}

struct MissingCredentials;

impl AuthenticateHttpRequest for MissingCredentials {
    fn authenticate<'a>(
        &'a self,
        request: &'a HttpRequest,
    ) -> RouteFuture<'a, Result<ServerPrincipal, Box<RouteResponse>>> {
        Box::pin(async move {
            assert!(!request.headers().contains_key(http::header::AUTHORIZATION));
            Err(Box::new(
                json_error(
                    "Invalid token",
                    StatusCode::UNAUTHORIZED,
                    Some("AUTH_SESSION_INVALID"),
                    Some(false),
                    None,
                )
                .map(Some),
            ))
        })
    }
}

#[tokio::test]
async fn inherits_authenticated_route_wrapping_and_rejects_missing_credentials() {
    let lookup = native_session_lookup_route(
        |_, _| panic!("anonymous agent check"),
        |_, _, _| panic!("anonymous lookup"),
    );
    let router = HttpRouter::new(
        RouteMap::from([(
            NATIVE_SESSION_LOOKUP_PATH.into(),
            [(Method::POST, lookup)].into(),
        )]),
        HttpRouteOptions {
            base_path: String::new(),
            auth_disabled: false,
            compression_enabled: false,
            server_instance_id: None,
            shutting_down: Rc::new(Cell::new(false)),
        },
        Rc::new(MissingCredentials),
    );
    let response = router
        .handle(
            request(json!({"nativeSessionId":SESSION})),
            ([127, 0, 0, 1], 0).into(),
        )
        .await;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    let body: Value =
        garcon_js::json::from_slice(&response.into_body().collect().await.unwrap().to_bytes())
            .unwrap();
    assert_eq!(body, error("Invalid token", "AUTH_SESSION_INVALID"));
}

#[tokio::test]
async fn lookup_refusals_keep_their_reply_bytes_status_headers_and_executor() {
    let seen = Rc::new(RefCell::new(Vec::new()));
    let (asked, looked) = (seen.clone(), seen.clone());
    let route = native_session_lookup_route(
        move |agent, executor| {
            asked
                .borrow_mut()
                .push(format!("supports {agent} {executor:?}"));
            Some(agent != "cursor")
        },
        move |session, _, executor| {
            looked
                .borrow_mut()
                .push(format!("lookup {session} {executor:?}"));
            match session {
                "ambiguous" => NativeSessionLookupResult::Ambiguous,
                _ => NativeSessionLookupResult::NotFound,
            }
        },
    );
    let refusal = |message: &str, code: &str| {
        format!(r#"{{"success":false,"error":"{message}","errorCode":"{code}","retryable":false}}"#)
    };
    let cases = [
        (
            json!({}),
            StatusCode::BAD_REQUEST,
            refusal("nativeSessionId is required", "VALIDATION_FAILED"),
        ),
        (
            json!({"nativeSessionId":SESSION,"agent":"cursor","executorId":REMOTE}),
            StatusCode::UNPROCESSABLE_ENTITY,
            refusal("Unsupported agent: cursor", "UNSUPPORTED_AGENT"),
        ),
        (
            json!({"nativeSessionId":"missing","executorId":REMOTE}),
            StatusCode::NOT_FOUND,
            refusal(
                "No chat matches the native session ID",
                "NATIVE_SESSION_NOT_FOUND",
            ),
        ),
        (
            json!({"nativeSessionId":"ambiguous","agent":"codex","executorId":REMOTE}),
            StatusCode::CONFLICT,
            refusal(
                "Multiple chats match the native session ID",
                "NATIVE_SESSION_AMBIGUOUS",
            ),
        ),
    ];
    for (input, status, body) in cases {
        let (actual, headers, reply) = post_raw(&route, input).await;
        assert_eq!(actual, status, "{reply}");
        assert_eq!(headers.len(), 1, "{headers:?}");
        assert_eq!(headers[CONTENT_TYPE], "application/json;charset=utf-8");
        assert_eq!(reply, body);
    }
    assert_eq!(
        *seen.borrow(),
        [
            format!("supports cursor Some({REMOTE:?})"),
            format!("lookup missing Some({REMOTE:?})"),
            format!("supports codex Some({REMOTE:?})"),
            format!("lookup ambiguous Some({REMOTE:?})"),
        ]
    );
}

#[tokio::test]
async fn lookup_keeps_explicit_local_distinct_from_an_omitted_executor() {
    for (input, expected) in [
        (json!({"nativeSessionId": SESSION}), None),
        (
            json!({"nativeSessionId": SESSION, "executorId": null}),
            Some(garcon_contract::executors::LOCAL_EXECUTOR_ID),
        ),
    ] {
        let route = native_session_lookup_route(
            |_, _| panic!("no agent supplied"),
            move |_, _, executor| {
                assert_eq!(executor, expected);
                NativeSessionLookupResult::NotFound
            },
        );
        assert_eq!(post(&route, input).await.0, StatusCode::NOT_FOUND);
    }
}

#[tokio::test]
async fn recorded_lookup_refusals_preserve_status_and_code_before_dispatch() {
    let route = native_session_lookup_route(
        |_, _| panic!("invalid input checked availability"),
        |_, _, _| panic!("invalid input attempted lookup"),
    );
    let corpus = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../garcon-contract/tests/cases/common/native-session-lookup");
    let mut count = 0;
    for line in garcon_cases::read_case_text(&corpus).unwrap().lines() {
        let row: Value = garcon_js::json::from_str(line).unwrap();
        if row["fn"] != "parseNativeSessionLookupRequest" || row["result"]["$"] != "error" {
            continue;
        }
        let input =
            garcon_cases::unknown("parseNativeSessionLookupRequest", row["args"].get(0)).unwrap();
        let (status, body) = post(&route, input.into_owned()).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{}", row["id"]);
        assert_eq!(body["errorCode"], "VALIDATION_FAILED", "{}", row["id"]);
        assert_eq!(body["success"], false);
        count += 1;
    }
    assert_eq!(count, 63);
}
