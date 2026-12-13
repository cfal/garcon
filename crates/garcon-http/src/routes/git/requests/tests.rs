use std::cell::RefCell;
use std::rc::Rc;

use garcon_contract::{executors::parse_executor_id, git::GIT_METHODS};
use http::{Method, Request, StatusCode};
use serde_json::{Map, json};
use tokio::task::LocalSet;
use tokio_util::sync::CancellationToken;

use super::super::{create_git_routes_with, match_request, request_fields::validate_fields};
use super::*;
use crate::{
    http_route::invoke_raw_route,
    http_route_types::{HttpRouteContext, RouteBody},
    json_route::json_response,
    listener::RequestBody,
};

const REMOTE: &str = "22222222-2222-4222-8222-222222222222";
const HASH: &str = "0123456789abcdef0123456789abcdef01234567";

type Read = Result<(String, ExecutionGitRequests), GitInputError>;

fn typed(method: GitMethod, body: &Value) -> Read {
    typed_input(typed_reader(method).unwrap(), method, body)
}

fn refusal(error: GitInputError) -> (u16, Value) {
    let response = error.response().unwrap();
    let body: Value = garcon_js::json::from_slice(response.body().as_deref().unwrap()).unwrap();
    (response.status().as_u16(), body["errorCode"].clone())
}

fn refused(method: GitMethod, body: &Value) -> (u16, Value) {
    match typed(method, body) {
        Ok(read) => panic!("{body} was read as {read:?}"),
        Err(error) => refusal(error),
    }
}

fn rule<B: DeserializeOwned, T: TryFrom<B, Error = InvalidGitRequest>>(
    body: &Value,
) -> &'static str {
    let read: B = deserialize_request(body, "GIT_INVALID_INPUT").unwrap();
    match T::try_from(read).err().unwrap() {
        InvalidGitRequest::Required(message) | InvalidGitRequest::OptionalText(message) => message,
    }
}

fn field_refusal<B: DeserializeOwned>(body: &Value) -> String {
    match deserialize_request::<B>(body, "GIT_INVALID_INPUT") {
        Ok(_) => panic!("{body} was read"),
        Err(refusal) => refusal.message().to_owned(),
    }
}

fn typed_methods() -> Vec<GitMethod> {
    GIT_METHODS
        .iter()
        .copied()
        .filter(|method| typed_reader(*method).is_some())
        .collect()
}

fn base(method: GitMethod) -> Value {
    use GitMethod::*;
    let mut body = json!({ "project": "/repo", "executorId": "local" });
    let fields = match method {
        Commit => json!({ "message": "Synthetic commit", "files": ["a.txt"] }),
        Checkout => json!({ "ref": "main", "refKind": "local-branch" }),
        CreateBranch => json!({ "branch": "feature", "baseRef": "main" }),
        Push => json!({ "remote": "origin", "remoteBranch": "main" }),
        Discard | DeleteUntracked | MarkConflictResolved => json!({ "file": "a.txt" }),
        AcceptConflictSide => json!({ "file": "a.txt", "side": "ours" }),
        CreateStash => json!({ "message": "Synthetic stash", "includeUntracked": true }),
        ApplyStash | PopStash | DropStash => {
            json!({ "stashRef": "stash@{0}", "expectedHash": HASH })
        }
        RevertCommit => json!({ "commit": HASH }),
        _ => json!({}),
    };
    body.as_object_mut()
        .unwrap()
        .extend(fields.as_object().unwrap().clone());
    body
}

fn keys(method: GitMethod) -> Vec<&'static str> {
    let mut keys = vec!["project", "executorId", "unknown"];
    keys.extend(git_request_fields_for(method));
    if method == GitMethod::Checkout {
        keys.push("branch");
    }
    keys
}

fn git_request_fields_for(method: GitMethod) -> &'static [&'static str] {
    garcon_contract::git_request_validation::git_request_fields(method)
}

fn palette() -> Vec<Option<Value>> {
    [
        Value::Null,
        json!(true),
        json!(0),
        json!(1.5),
        json!(""),
        json!("x"),
        json!("/repo"),
        json!("ours"),
        json!("tag"),
        json!("local-branch"),
        json!(REMOTE),
        json!(HASH),
        json!("nope"),
        json!("p".repeat(5000)),
        json!("h".repeat(GIT_MAX_REQUEST_BYTES + 1)),
        json!([]),
        json!(["a.txt"]),
        json!([""]),
        json!([1]),
        json!({}),
        json!({ "tag": null }),
        json!({ "ours": null }),
    ]
    .into_iter()
    .map(Some)
    .chain([None])
    .collect()
}

fn pair_palette() -> Vec<Option<Value>> {
    [
        Value::Null,
        json!(""),
        json!("x"),
        json!(1),
        json!(["a.txt"]),
        json!("nope"),
    ]
    .into_iter()
    .map(Some)
    .chain([None])
    .collect()
}

fn assigned(base: &Value, assignments: &[(&str, &Option<Value>)]) -> Value {
    let mut body = base.clone();
    let entries = body.as_object_mut().unwrap();
    for (key, value) in assignments {
        match value {
            Some(value) => entries.insert((*key).to_owned(), value.clone()),
            None => entries.shift_remove(*key),
        };
    }
    body
}

fn generated(method: GitMethod) -> Vec<Value> {
    let base = base(method);
    let keys = keys(method);
    let mut bodies = vec![base.clone(), Value::Null, json!([]), json!("body")];
    for key in &keys {
        for value in &palette() {
            bodies.push(assigned(&base, &[(key, value)]));
        }
    }
    for (index, first) in keys.iter().enumerate() {
        for second in &keys[index + 1..] {
            for first_value in &pair_palette() {
                for second_value in &pair_palette() {
                    bodies.push(assigned(
                        &base,
                        &[(first, first_value), (second, second_value)],
                    ));
                }
            }
        }
    }
    bodies
}

#[test]
fn every_typed_method_reads_its_fully_populated_body() {
    let methods = typed_methods();
    assert_eq!(methods.len(), 18);
    for method in methods {
        let (executor, call) = typed(method, &base(method)).unwrap();
        assert_eq!(executor, "local");
        assert_eq!(call.method(), method);
        let mut remote = base(method);
        remote["executorId"] = json!(REMOTE);
        assert_eq!(typed(method, &remote).unwrap().0, REMOTE);
    }
}

#[test]
fn git_body_rules_refuse_with_their_own_message() {
    let commit = base(GitMethod::Commit);
    assert_eq!(
        rule::<CommitBody, CommitOptions>(&assigned(&commit, &[("files", &Some(json!([])))])),
        NO_FILES
    );
    let checkout = assigned(&base(GitMethod::Checkout), &[("ref", &None)]);
    for (fields, refusal) in [
        (json!({}), CHECKOUT_WITHOUT_REF),
        (json!({ "ref": "" }), CHECKOUT_WITHOUT_REF),
        (json!({ "ref": "", "branch": "" }), CHECKOUT_WITHOUT_REF),
        (json!({ "ref": null, "branch": null }), CHECKOUT_WITHOUT_REF),
    ] {
        let mut body = checkout.clone();
        body.as_object_mut()
            .unwrap()
            .extend(fields.as_object().unwrap().clone());
        assert_eq!(
            rule::<CheckoutBody, CheckoutOptions>(&body),
            refusal,
            "{fields}"
        );
    }
    for (method, key) in [
        (GitMethod::Discard, "project"),
        (GitMethod::Discard, "file"),
        (GitMethod::Commit, "message"),
        (GitMethod::ApplyStash, "stashRef"),
        (GitMethod::RevertCommit, "commit"),
    ] {
        let body = assigned(&base(method), &[(key, &Some(json!("")))]);
        let message = match method {
            GitMethod::Commit => field_refusal::<CommitBody>(&body),
            GitMethod::ApplyStash => field_refusal::<StashRefBody>(&body),
            GitMethod::RevertCommit => field_refusal::<RevertCommitBody>(&body),
            _ => field_refusal::<FileBody>(&body),
        };
        assert!(message.contains(EMPTY_TEXT), "{key}: {message}");
    }
    let files = assigned(&commit, &[("files", &Some(json!(["a.txt", ""])))]);
    assert!(field_refusal::<CommitBody>(&files).contains(EMPTY_TEXT));
}

#[test]
fn git_body_rules_accept_what_they_allow() {
    let checkout = assigned(&base(GitMethod::Checkout), &[("ref", &None)]);
    for (fields, expected) in [
        (json!({ "ref": "main" }), "main"),
        (json!({ "branch": "main" }), "main"),
        (json!({ "ref": "", "branch": "main" }), "main"),
        (json!({ "ref": null, "branch": "main" }), "main"),
        (json!({ "ref": "tag", "branch": "main" }), "tag"),
    ] {
        let mut body = checkout.clone();
        body.as_object_mut()
            .unwrap()
            .extend(fields.as_object().unwrap().clone());
        let (_, call) = typed(GitMethod::Checkout, &body).unwrap();
        let GitRequests::Checkout(options) = call else {
            panic!("{call:?}")
        };
        assert_eq!(options.reference, expected, "{fields}");
    }
    let branch = base(GitMethod::CreateBranch);
    for base_ref in [Some(json!("")), Some(Value::Null), None] {
        let (_, call) = typed(
            GitMethod::CreateBranch,
            &assigned(&branch, &[("baseRef", &base_ref)]),
        )
        .unwrap();
        let GitRequests::CreateBranch(options) = call else {
            panic!("{call:?}")
        };
        assert_eq!(options.base_ref, None, "{base_ref:?}");
    }
    let stash = base(GitMethod::CreateStash);
    for (fields, message, include_untracked) in [
        (json!({ "message": "" }), Some(""), Some(true)),
        (
            json!({ "message": null, "includeUntracked": false }),
            None,
            Some(false),
        ),
        (
            json!({ "includeUntracked": true }),
            Some("Synthetic stash"),
            Some(true),
        ),
    ] {
        let mut body = stash.clone();
        body.as_object_mut()
            .unwrap()
            .extend(fields.as_object().unwrap().clone());
        let (_, call) = typed(GitMethod::CreateStash, &body).unwrap();
        let GitRequests::CreateStash(options) = call else {
            panic!("{call:?}")
        };
        assert_eq!(options.message.as_deref(), message, "{fields}");
        assert_eq!(options.include_untracked, include_untracked, "{fields}");
    }
    let (_, call) = typed(
        GitMethod::CreateStash,
        &assigned(&stash, &[("includeUntracked", &None)]),
    )
    .unwrap();
    let GitRequests::CreateStash(options) = call else {
        panic!("{call:?}")
    };
    assert_eq!(options.include_untracked, Some(false));
}

#[test]
fn git_request_enums_refuse_the_object_form_of_their_variant() {
    for (method, key, object_form) in [
        (
            GitMethod::AcceptConflictSide,
            "side",
            json!({ "ours": null }),
        ),
        (
            GitMethod::Checkout,
            "refKind",
            json!({ "local-branch": null }),
        ),
    ] {
        typed(method, &base(method)).unwrap();
        let body = assigned(&base(method), &[(key, &Some(object_form))]);
        assert_eq!(
            refused(method, &body),
            (
                400,
                json!(if key == "side" {
                    "VALIDATION_FAILED"
                } else {
                    "GIT_INVALID_INPUT"
                })
            ),
            "{key}"
        );
    }
}

#[test]
fn git_bodies_differ_from_the_old_edge_only_where_declared() {
    let invalid = (400, json!("GIT_INVALID_INPUT"));
    for (method, key) in [
        (GitMethod::CreateStash, "message"),
        (GitMethod::CreateBranch, "baseRef"),
        (GitMethod::Checkout, "branch"),
    ] {
        let body = assigned(&base(method), &[(key, &Some(json!(3)))]);
        assert_eq!(refused(method, &body), invalid, "{key}");
    }
    for (method, key) in [
        (GitMethod::Discard, "project"),
        (GitMethod::Discard, "file"),
        (GitMethod::AcceptConflictSide, "side"),
        (GitMethod::Commit, "files"),
        (GitMethod::ApplyStash, "expectedHash"),
    ] {
        let body = assigned(&base(method), &[(key, &None)]);
        assert_eq!(
            refused(method, &body),
            (400, json!("VALIDATION_FAILED")),
            "{key}"
        );
    }
    let oversized = assigned(
        &base(GitMethod::Fetch),
        &[("unknown", &Some(json!("h".repeat(GIT_MAX_REQUEST_BYTES))))],
    );
    assert_eq!(
        refused(GitMethod::Fetch, &oversized),
        (413, json!("GIT_REQUEST_TOO_LARGE"))
    );
    for (method, key) in [
        (GitMethod::Checkout, "refKind"),
        (GitMethod::CreateStash, "includeUntracked"),
        (GitMethod::Push, "remote"),
        (GitMethod::Push, "remoteBranch"),
    ] {
        let body = assigned(&base(method), &[(key, &Some(Value::Null))]);
        assert_eq!(refused(method, &body), invalid, "{key}");
    }
}

#[test]
fn git_body_keys_precede_target_validation_which_precedes_field_deserialization() {
    for (fields, code) in [
        (json!({ "file": [] }), "VALIDATION_FAILED"),
        (json!({ "executorId": "nope" }), "VALIDATION_FAILED"),
        (
            json!({ "executorId": "nope", "file": [] }),
            "VALIDATION_FAILED",
        ),
        (
            json!({ "executorId": "nope", "unknown": [] }),
            "GIT_INVALID_INPUT",
        ),
    ] {
        let mut body = base(GitMethod::Discard);
        body.as_object_mut()
            .unwrap()
            .extend(fields.as_object().unwrap().clone());
        assert_eq!(
            refused(GitMethod::Discard, &body),
            (400, json!(code)),
            "{fields}"
        );
    }
}

fn worker_view(method: GitMethod, body: &Value) -> Option<Value> {
    let fields = body.as_object()?;
    let null_as_absent: &[&str] = match method {
        GitMethod::CreateStash => &["message"],
        GitMethod::CreateBranch => &["baseRef"],
        GitMethod::Checkout => &["ref", "branch"],
        _ => &[],
    };
    let mut mapped = Map::new();
    for (key, value) in fields {
        match key.as_str() {
            "executorId" => {}
            "project" => {
                mapped.insert("projectPath".into(), value.clone());
            }
            key if value.is_null() && null_as_absent.contains(&key) => {}
            key => {
                mapped.insert(key.to_owned(), value.clone());
            }
        }
    }
    Some(Value::Object(mapped))
}

fn edge_rewrites(method: GitMethod, body: &Value) -> bool {
    let field = |key| body.get(key).filter(|value| !value.is_null());
    match method {
        GitMethod::Checkout => field("branch").is_some() || field("ref") == Some(&json!("")),
        GitMethod::CreateBranch => field("baseRef") == Some(&json!("")),
        _ => false,
    }
}

#[test]
fn the_typed_edge_accepts_exactly_what_the_worker_validator_accepts() {
    let mut accepted = 0;
    let mut refused_by_both = 0;
    for method in typed_methods() {
        for body in generated(method) {
            let edge = typed(method, &body);
            if let Ok((_, call)) = &edge {
                let payload = serde_json::to_value(call).unwrap();
                validate_git_request(method, &payload["request"]).unwrap();
                assert_eq!(
                    &serde_json::from_value::<ExecutionGitRequests>(payload).unwrap(),
                    call
                );
            }
            let executor = body.get("executorId").unwrap_or(&Value::Null);
            if parse_executor_id(executor).is_none() || edge_rewrites(method, &body) {
                continue;
            }
            let Some(mapped) = worker_view(method, &body) else {
                assert!(edge.is_err(), "{body}");
                continue;
            };
            match (edge, validate_git_request(method, &mapped)) {
                (Ok(_), Ok(())) => accepted += 1,
                (Err(error), Err(_)) => {
                    let (_, code) = refusal(error);
                    assert!(
                        code == "GIT_INVALID_INPUT"
                            || code == "GIT_REQUEST_TOO_LARGE"
                            || code == "VALIDATION_FAILED",
                        "{method:?} {body}: {code}"
                    );
                    refused_by_both += 1;
                }
                (edge, worker) => panic!(
                    "{method:?} {body}: the edge read {:?}, the worker answered {worker:?}",
                    edge.map(|(_, call)| call).map_err(refusal)
                ),
            }
        }
    }
    assert!(
        accepted > 0 && refused_by_both > 0,
        "{accepted} {refused_by_both}"
    );
}

#[derive(Debug, Default)]
struct Deltas {
    same: usize,
    non_string_optional_text: usize,
    size_before_fields: usize,
}

fn old_edge(method: GitMethod, body: &Value) -> Read {
    let Some(fields) = body.as_object() else {
        return Err(GitServiceError::new(GitServiceErrorCode::GIT_INVALID_INPUT, "fields").into());
    };
    let executor = validate_fields(method, body, &[])?;
    Ok((executor, match_request(method, fields)?))
}

fn non_string_optional_text(method: GitMethod, body: &Value) -> bool {
    let keys: &[&str] = match method {
        GitMethod::CreateStash => &["message"],
        GitMethod::CreateBranch => &["baseRef"],
        GitMethod::Checkout => &["ref", "branch"],
        _ => &[],
    };
    keys.iter().any(|key| {
        body.get(*key)
            .is_some_and(|value| !value.is_null() && !value.is_string())
    })
}

#[test]
fn the_typed_edge_matches_the_old_edge_except_for_the_declared_deltas() {
    let mut deltas = Deltas::default();
    for method in typed_methods() {
        for body in generated(method) {
            match (old_edge(method, &body), typed(method, &body)) {
                (Ok(old), Ok(new)) => {
                    assert_eq!(old, new, "{method:?} {body}");
                    deltas.same += 1;
                }
                (Err(old), Err(new)) => {
                    let (old, new) = (refusal(old), refusal(new));
                    if old == new {
                        deltas.same += 1;
                    } else if new == (413, json!("GIT_REQUEST_TOO_LARGE"))
                        && old == (400, json!("GIT_INVALID_INPUT"))
                    {
                        deltas.size_before_fields += 1;
                    } else {
                        panic!("{method:?} {body}: old {old:?}, new {new:?}");
                    }
                }
                (Ok(_), Err(new)) if non_string_optional_text(method, &body) => {
                    assert_eq!(refusal(new), (400, json!("GIT_INVALID_INPUT")));
                    deltas.non_string_optional_text += 1;
                }
                (old, new) => panic!(
                    "{method:?} {body}: old {:?}, new {:?}",
                    old.map_err(refusal),
                    new.map_err(refusal)
                ),
            }
        }
    }
    println!("{deltas:?}");
    assert!(
        deltas.size_before_fields > 0 && deltas.non_string_optional_text > 0,
        "{deltas:?}"
    );
}

async fn send(
    path: &str,
    url_query: &str,
    body: Value,
) -> (StatusCode, Value, Vec<(String, ExecutionGitRequests)>) {
    let calls = Rc::new(RefCell::new(Vec::new()));
    let routes = create_git_routes_with({
        let calls = calls.clone();
        async move |executor: &str, _: &CancellationToken, call| {
            calls.borrow_mut().push((executor.to_owned(), call));
            Ok(json_response(StatusCode::OK, &json!({ "success": true }))?)
        }
    });
    let url = url::Url::parse(&format!("http://localhost/api/v1/git/{path}{url_query}")).unwrap();
    let response = invoke_raw_route(
        &routes[url.path()][&Method::POST],
        Request::builder()
            .method(Method::POST)
            .uri(url.as_str())
            .header(http::header::CONTENT_TYPE, "application/json")
            .body(RequestBody::buffered(
                serde_json::to_vec(&body).unwrap().into(),
                CancellationToken::new(),
            ))
            .unwrap(),
        url,
        HttpRouteContext::new(None, ([127, 0, 0, 1], 0).into()),
    )
    .await
    .unwrap();
    let RouteBody::Buffered(Some(reply)) = response.body() else {
        panic!("expected a JSON response");
    };
    let reply = garcon_js::json::from_slice(reply).unwrap();
    let calls = calls.borrow().clone();
    (response.status(), reply, calls)
}

#[tokio::test]
async fn git_body_routes_dispatch_typed_requests_and_refuse_through_the_family_envelope() {
    LocalSet::new()
        .run_until(async {
            let (status, _, calls) = send("stash/create", "", base(GitMethod::CreateStash)).await;
            assert_eq!(status, StatusCode::OK);
            assert_eq!(
                calls,
                vec![typed(GitMethod::CreateStash, &base(GitMethod::CreateStash)).unwrap()]
            );
            for (path, query, body, status, code) in [
                (
                    "checkout",
                    "",
                    json!({ "project": "/repo" }),
                    400,
                    "VALIDATION_FAILED",
                ),
                (
                    "fetch",
                    "",
                    json!({"project": "/repo", "unknown": "x".repeat(GIT_MAX_REQUEST_BYTES)}),
                    413,
                    "GIT_REQUEST_TOO_LARGE",
                ),
                (
                    "discard",
                    "?file=a.txt",
                    base(GitMethod::Discard),
                    400,
                    "GIT_INVALID_INPUT",
                ),
                (
                    "conflict/accept",
                    "",
                    json!({ "project": "/repo", "file": "a", "side": "both" }),
                    400,
                    "VALIDATION_FAILED",
                ),
                (
                    "fetch",
                    "",
                    json!({ "project": "/repo", "executorId": "nope" }),
                    400,
                    "VALIDATION_FAILED",
                ),
                (
                    "discard",
                    "",
                    json!({"project":"/repo", "executorId":"bad", "file":[]}),
                    400,
                    "VALIDATION_FAILED",
                ),
                (
                    "discard",
                    "",
                    json!({"project":"/repo", "executorId":"bad", "unknown":[]}),
                    400,
                    "GIT_INVALID_INPUT",
                ),
                (
                    "checkout",
                    "",
                    json!({"refKind":"bad"}),
                    400,
                    "GIT_INVALID_INPUT",
                ),
                (
                    "stash/create",
                    "",
                    json!({"includeUntracked":null}),
                    400,
                    "GIT_INVALID_INPUT",
                ),
                (
                    "stash/create",
                    "",
                    json!({"message":42}),
                    400,
                    "VALIDATION_FAILED",
                ),
                ("push", "", json!({"remote":[]}), 400, "VALIDATION_FAILED"),
                (
                    "push",
                    "",
                    json!({"project":"/repo", "remote":[]}),
                    400,
                    "GIT_INVALID_INPUT",
                ),
                (
                    "checkout",
                    "",
                    json!({"project":"/repo", "ref":[]}),
                    400,
                    "VALIDATION_FAILED",
                ),
                (
                    "checkout",
                    "",
                    json!({"project":"/repo", "ref":[], "branch":"main"}),
                    400,
                    "GIT_INVALID_INPUT",
                ),
            ] {
                let (actual, reply, calls) = send(path, query, body).await;
                assert_eq!(actual.as_u16(), status, "{path}: {reply}");
                assert_eq!(reply["errorCode"], code, "{path}");
                assert!(calls.is_empty(), "{path}");
            }
        })
        .await;
}
