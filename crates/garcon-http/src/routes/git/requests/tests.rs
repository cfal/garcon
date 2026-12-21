use std::cell::RefCell;
use std::rc::Rc;

use garcon_cases::{markers::expand_repeats, unknown};
use garcon_contract::{executors::parse_executor_id, git::GIT_METHODS};
use garcon_interface::errors::{
    AgentDeliveryOutcome, executor_disconnect::ExecutorSessionLostError,
};
use http::{HeaderMap, Method, Request, StatusCode, header::CONTENT_TYPE};
use serde_json::{Map, json};
use tokio::task::LocalSet;
use tokio_util::sync::CancellationToken;

use super::super::create_git_routes_with;
use super::*;
use crate::{
    http_route::invoke_raw_route,
    http_route_types::{HttpRouteContext, RouteBody, RouteResult},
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
        CreateWorktree => {
            json!({"worktreePath":"../wt", "branch":"feature", "baseRef":"main", "detach":false})
        }
        RemoveWorktree => json!({"worktreePath":"../wt", "force":true}),
        GetCommitSnapshot => {
            json!({"commit":"HEAD","parent":"HEAD~1","context":5,"bodyCandidateCount":8})
        }
        GetHistoryCommits => json!({"ref":"main","limit":50,"offset":0}),
        GetReviewDocumentFileBodies => json!({
            "document":{"executorId":"local", "instanceId":"instance", "documentId":"document"},
            "files":["a.txt"],"purpose":"visible"
        }),
        StagePaths => json!({"paths":["a.txt","b.txt"], "mode":"unstage"}),
        CommitIndex => json!({"message":"Synthetic commit"}),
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
    assert_eq!(methods.len(), 25);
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

fn normalize_history(method: GitMethod, request: &mut Value) -> Option<()> {
    if method == GitMethod::GetCommitSnapshot {
        if request["commit"].as_str().is_none_or(str::is_empty) {
            return None;
        }
        if request["parent"].as_str().is_none_or(str::is_empty) {
            request["parent"] = Value::Null;
        }
        request["context"] = json!(number_in_range(&request["context"], 5, 0, 50)?);
        request["bodyCandidateCount"] =
            json!(number_in_range(&request["bodyCandidateCount"], 8, 1, 24)?);
        return Some(());
    }
    let limit = number_in_range(&request["limit"], 50, 1, 200)?;
    let offset = number_in_range(&request["offset"], 0, 0, 100_000)?;
    if request["ref"].as_str().is_none_or(str::is_empty) {
        request["ref"] = json!("HEAD");
    }
    request["limit"] = json!(limit);
    request["offset"] = json!(offset);
    Some(())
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
    let mut mapped = Value::Object(mapped);
    if matches!(
        method,
        GitMethod::GetHistoryCommits | GitMethod::GetCommitSnapshot
    ) {
        normalize_history(method, &mut mapped)?;
    }
    Some(mapped)
}

fn edge_rewrites(method: GitMethod, body: &Value) -> bool {
    let field = |key| body.get(key).filter(|value| !value.is_null());
    match method {
        GitMethod::Checkout => field("branch").is_some() || field("ref") == Some(&json!("")),
        GitMethod::CreateBranch => field("baseRef") == Some(&json!("")),
        _ => false,
    }
}

fn recorded_http_body(mut request: Value) -> Value {
    if let Some(fields) = request.as_object_mut() {
        if let Some(extra) = fields.shift_remove("project") {
            fields.insert("unexpectedProject".into(), extra);
        }
        if let Some(project) = fields.shift_remove("projectPath") {
            fields.insert("project".into(), project);
        }
    }
    request
}

fn recorded_expected_http_refusal(
    method: GitMethod,
    body: &Value,
    worker_error: &Value,
) -> (u16, Value) {
    let status = worker_error["status"].as_u64().unwrap() as u16;
    let code = &worker_error["code"];
    let Ok(_) = allowed_fields(method, body, &[]) else {
        return (status, code.clone());
    };
    if read_header(body).is_err() || code != "GIT_INVALID_INPUT" {
        return (status, code.clone());
    }
    let nonempty = |key: &str| body[key].as_str().is_some_and(|text| !text.is_empty());
    let missing = !nonempty("project")
        || match method {
            GitMethod::Checkout => !nonempty("ref") && !nonempty("branch"),
            GitMethod::CreateBranch => !nonempty("branch"),
            GitMethod::CreateWorktree | GitMethod::RemoveWorktree => !nonempty("worktreePath"),
            GitMethod::GetReviewDocumentFileBodies => {
                !is_git_document_ref(&body["document"])
                    || !matches!(body["purpose"].as_str(), Some("visible" | "prefetch"))
                    || body["files"].as_array().is_none_or(|files| {
                        files.is_empty()
                            || files.len() > GIT_REVIEW_DOCUMENT_LIMITS.max_body_batch_files
                            || files
                                .iter()
                                .any(|file| file.as_str().is_none_or(str::is_empty))
                    })
            }
            GitMethod::StagePaths => {
                !matches!(body["mode"].as_str(), Some("stage" | "unstage"))
                    || body["paths"].as_array().is_none_or(|paths| {
                        paths.is_empty()
                            || paths.iter().any(|path| {
                                path.as_str()
                                    .is_none_or(|text| text.is_empty() || text.contains('\0'))
                            })
                    })
            }
            GitMethod::CommitIndex => !nonempty("message"),
            GitMethod::Commit => {
                !nonempty("message")
                    || body["files"].as_array().is_none_or(|files| {
                        files.is_empty()
                            || files
                                .iter()
                                .any(|file| file.as_str().is_none_or(str::is_empty))
                    })
            }
            GitMethod::AcceptConflictSide => {
                !nonempty("file") || !matches!(body["side"].as_str(), Some("ours" | "theirs"))
            }
            GitMethod::Discard | GitMethod::DeleteUntracked | GitMethod::MarkConflictResolved => {
                !nonempty("file")
            }
            GitMethod::ApplyStash | GitMethod::DropStash | GitMethod::PopStash => {
                !nonempty("stashRef") || !nonempty("expectedHash")
            }
            GitMethod::RevertCommit => !nonempty("commit"),
            _ => false,
        };
    (
        status,
        if missing {
            json!("VALIDATION_FAILED")
        } else {
            code.clone()
        },
    )
}

#[test]
fn typed_git_bodies_match_the_recorded_worker_corpus_under_http_normalization() {
    let corpus = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../garcon-contract/tests/cases/common/git-request-validation");
    let mut worker_accepted = 0;
    let mut worker_refused = 0;
    let mut normalized_acceptance = 0;
    let mut edge_validation = 0;
    for line in garcon_cases::read_case_text(&corpus).unwrap().lines() {
        let mut row: Value = garcon_js::json::from_str(line).unwrap();
        if row["fn"] != "validateGitRequest" {
            continue;
        }
        let method: GitMethod = serde_json::from_value(row["args"][0].clone()).unwrap();
        if typed_reader(method).is_none() {
            continue;
        }
        expand_repeats([&mut row]).unwrap();
        let id = &row["id"];
        let worker = unknown("validateGitRequest", row["args"].get(1))
            .unwrap()
            .into_owned();
        let expected = &row["result"];
        match validate_git_request(method, &worker) {
            Ok(()) => {
                assert_eq!(expected["$"], "undefined", "{id}");
                worker_accepted += 1;
            }
            Err(error) => {
                assert_eq!(expected["$"], "error", "{id}");
                assert_eq!(expected["properties"]["status"], error.status, "{id}");
                assert_eq!(expected["properties"]["code"], error.code.as_str(), "{id}");
                worker_refused += 1;
            }
        }
        let mut normalized = worker.clone();
        if let Some(fields) = normalized.as_object_mut() {
            let flag = match method {
                GitMethod::CreateStash => Some("includeUntracked"),
                GitMethod::RemoveWorktree => Some("force"),
                _ => None,
            };
            if let Some(key) = flag {
                fields.entry(key).or_insert(Value::Bool(false));
            }
        }
        let empty_base_ref = method == GitMethod::CreateBranch && worker["baseRef"] == "";
        if empty_base_ref {
            normalized.as_object_mut().unwrap().shift_remove("baseRef");
            normalized_acceptance += 1;
        }
        let body = recorded_http_body(worker);
        let actual = typed(method, &body);
        let mut accepted = expected["$"] == "undefined" || empty_base_ref;
        if matches!(
            method,
            GitMethod::GetHistoryCommits | GitMethod::GetCommitSnapshot
        ) && allowed_fields(method, &body, &[]).is_ok()
        {
            if body["project"].as_str().is_none_or(str::is_empty)
                || normalize_history(method, &mut normalized).is_none()
            {
                assert_eq!(
                    refusal(actual.unwrap_err()),
                    (400, json!("VALIDATION_FAILED")),
                    "{id}"
                );
                edge_validation += 1;
                continue;
            }
            accepted = validate_git_request(method, &normalized).is_ok();
            normalized_acceptance += usize::from(accepted && expected["$"] == "error");
        }
        if accepted {
            let payload = json!({"method": method, "request": normalized});
            validate_git_request(method, &payload["request"]).unwrap();
            let expected: ExecutionGitRequests = serde_json::from_value(payload).unwrap();
            assert_eq!(actual.unwrap(), ("local".to_owned(), expected), "{id}");
        } else {
            let expected = recorded_expected_http_refusal(method, &body, &expected["properties"]);
            edge_validation += usize::from(expected.1 == "VALIDATION_FAILED");
            assert_eq!(refusal(actual.unwrap_err()), expected, "{id}");
        }
    }
    assert_eq!(
        (worker_accepted, worker_refused, normalized_acceptance),
        (165, 728, 18)
    );
    println!(
        "893 Git corpus rows: {worker_accepted} worker accepts, {worker_refused} worker refusals; {normalized_acceptance} edge normalization acceptance, {edge_validation} HTTP validation refusals"
    );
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
            .body(RequestBody::new(
                http_body_util::Full::new(serde_json::to_vec(&body).unwrap().into()),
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
async fn commit_snapshot_preserves_explicit_null_parent_and_normalized_limits() {
    for (mut body, parent, context, candidates) in [
        (json!({}), Value::Null, 5, 8),
        (
            json!({"parent":null,"context":null,"bodyCandidateCount":null}),
            Value::Null,
            5,
            8,
        ),
        (
            json!({"parent":"","context":[],"bodyCandidateCount":true}),
            Value::Null,
            0,
            1,
        ),
        (json!({"parent":7}), Value::Null, 5, 8),
        (
            json!({"parent":"HEAD~1","context":"50","bodyCandidateCount":[24]}),
            json!("HEAD~1"),
            50,
            24,
        ),
    ] {
        body["project"] = json!("/repo");
        body["executorId"] = json!(REMOTE);
        body["commit"] = json!("HEAD");
        let (status, _, calls) = send("history/commit/snapshot", "", body).await;
        assert_eq!(status, StatusCode::OK);
        let [(executor, GitRequests::GetCommitSnapshot(options))] = calls.as_slice() else {
            panic!("unexpected dispatch: {calls:?}");
        };
        assert_eq!(executor, REMOTE);
        assert_eq!(
            serde_json::to_value(options).unwrap(),
            json!({
                "projectPath":"/repo","commit":"HEAD","parent":parent,"context":context,"bodyCandidateCount":candidates
            })
        );
    }
}

#[tokio::test]
async fn commit_snapshot_refuses_missing_commit_before_invalid_counts() {
    let invalid = "Invalid commit snapshot parameters.";
    for (body, message) in [
        (
            json!({"project":"/repo","commit":"","context":51}),
            "Missing required parameters: project and commit.",
        ),
        (
            json!({"project":"/repo","commit":"HEAD","context":51}),
            invalid,
        ),
        (
            json!({"project":"/repo","commit":"HEAD","bodyCandidateCount":0}),
            invalid,
        ),
        (
            json!({"project":"/repo","commit":"HEAD","bodyCandidateCount":25}),
            invalid,
        ),
    ] {
        let (status, reply, calls) = send("history/commit/snapshot", "", body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(reply["errorCode"], "VALIDATION_FAILED");
        assert_eq!(reply["error"], message);
        assert!(calls.is_empty());
    }
}

#[tokio::test]
async fn history_dispatches_defaults_and_normalized_pagination_to_the_selected_executor() {
    for (fields, reference, limit, offset) in [
        (json!({}), "HEAD", 50, 0),
        (
            json!({"ref":false, "limit":null, "offset":null}),
            "HEAD",
            50,
            0,
        ),
        (json!({"ref":"", "limit":true, "offset":[]}), "HEAD", 1, 0),
        (
            json!({"ref":"topic", "limit":"200", "offset":[100000]}),
            "topic",
            200,
            100000,
        ),
    ] {
        let mut body = fields;
        body["project"] = json!("/repo");
        body["executorId"] = json!(REMOTE);
        let (status, _, calls) = send("history/commits", "", body).await;
        assert_eq!(status, StatusCode::OK);
        let [(executor, GitRequests::GetHistoryCommits(options))] = calls.as_slice() else {
            panic!("unexpected dispatch: {calls:?}");
        };
        assert_eq!(executor, REMOTE);
        assert_eq!(
            serde_json::to_value(options).unwrap(),
            json!({
                "projectPath":"/repo","ref":reference,"limit":limit,"offset":offset
            })
        );
    }
}

#[tokio::test]
async fn history_refuses_invalid_pagination_after_project_validation() {
    let invalid = "Invalid history pagination parameters.";
    for (body, message) in [
        (json!({"limit":0}), "Missing required parameter: project."),
        (json!({"project":"/repo","limit":false}), invalid),
        (json!({"project":"/repo","limit":201}), invalid),
        (json!({"project":"/repo","offset":100001}), invalid),
        (json!({"project":"/repo","offset":1.5}), invalid),
        (json!({"project":"/repo","limit":{}}), invalid),
    ] {
        let (status, reply, calls) = send("history/commits", "", body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(reply["errorCode"], "VALIDATION_FAILED");
        assert_eq!(reply["error"], message);
        assert!(calls.is_empty());
    }
}

#[tokio::test]
async fn review_files_preserve_document_scope_and_purpose_at_the_batch_limit() {
    let document = json!({"executorId":REMOTE,"instanceId":"instance","documentId":"doc"});
    let files: Vec<_> = (0..GIT_REVIEW_DOCUMENT_LIMITS.max_body_batch_files)
        .map(|index| format!("file-{index}.txt"))
        .collect();
    for purpose in ["visible", "prefetch"] {
        let body = json!({"project":"/repo","executorId":REMOTE,"document":document,"files":files,"purpose":purpose});
        let (status, _, calls) = send("review-documents/files", "", body).await;
        assert_eq!(status, StatusCode::OK);
        let [(executor, GitRequests::GetReviewDocumentFileBodies(options))] = calls.as_slice()
        else {
            panic!("unexpected dispatch: {calls:?}");
        };
        assert_eq!(executor, REMOTE);
        assert_eq!(
            serde_json::to_value(options).unwrap(),
            json!({
                "projectPath":"/repo","document":document,"files":files,"purpose":purpose
            })
        );
    }
}

#[tokio::test]
async fn review_files_reject_unknown_document_keys_before_the_batch_limit() {
    for count in [1, GIT_REVIEW_DOCUMENT_LIMITS.max_body_batch_files + 1] {
        let mut body = base(GitMethod::GetReviewDocumentFileBodies);
        body["document"]["extra"] = Value::Null;
        body["files"] = json!(vec!["file"; count]);
        let (status, reply, calls) = send("review-documents/files", "", body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(reply["errorCode"], "VALIDATION_FAILED");
        assert_eq!(
            reply["error"],
            "Missing or invalid parameters: project, document, files, and purpose."
        );
        assert!(calls.is_empty());
    }
}

#[tokio::test]
async fn stage_paths_preserves_remote_selection_and_path_order() {
    let paths = json!(["z.txt", " a.txt ", "z.txt"]);
    for mode in ["stage", "unstage"] {
        let body = json!({"project":"/repo", "executorId":REMOTE, "paths":paths, "mode":mode});
        let (status, _, calls) = send("stage-paths", "", body).await;
        assert_eq!(status, StatusCode::OK);
        let [(executor, GitRequests::StagePaths(options))] = calls.as_slice() else {
            panic!("unexpected dispatch: {calls:?}");
        };
        assert_eq!(executor, REMOTE);
        assert_eq!(
            serde_json::to_value(options).unwrap(),
            json!({"projectPath":"/repo","paths":paths,"mode":mode})
        );
    }
}

#[tokio::test]
async fn stage_paths_refuses_missing_mode_before_paths_and_invalid_mode_before_nul() {
    let missing = "Missing required parameters: project, paths, and mode.";
    let invalid_paths = "Invalid paths. Expected a non-empty array of non-empty strings.";
    let invalid_mode = "Invalid mode. Expected one of: stage, unstage.";
    for body in [
        json!({"project":"/repo","mode":"stage"}),
        json!({"project":"/repo","paths":[]}),
        json!({"mode":"wrong","paths":null,"project":""}),
    ] {
        let (status, reply, calls) = send("stage-paths", "", body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(reply["errorCode"], "VALIDATION_FAILED");
        assert_eq!(reply["error"], missing);
        assert!(calls.is_empty());
    }
    for (paths, mode, message) in [
        (json!([]), json!(false), missing),
        (json!([null]), json!(0), missing),
        (Value::Null, json!(""), missing),
        (Value::Null, json!("stage"), invalid_paths),
        (json!([""]), json!("wrong"), invalid_paths),
        (json!(["a\0b"]), json!("wrong"), invalid_mode),
        (json!(["a"]), json!({"stage":null}), invalid_mode),
    ] {
        let body = json!({"project":"/repo", "paths":paths, "mode":mode});
        let (status, reply, calls) = send("stage-paths", "", body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(reply["errorCode"], "VALIDATION_FAILED");
        assert_eq!(reply["error"], message);
        assert!(calls.is_empty());
    }
}

#[tokio::test]
async fn create_worktree_preserves_optional_fields_and_refusal_order() {
    let path = "worktrees/create";
    let input = json!({"project":"/repo", "worktreePath":"../wt", "executorId":REMOTE, "newBranch":"topic", "baseRef":"main", "detach":false});
    let (status, _, calls) = send(path, "", input).await;
    assert_eq!(status, StatusCode::OK);
    let [(executor, GitRequests::CreateWorktree(options))] = calls.as_slice() else {
        panic!("unexpected dispatch: {calls:?}");
    };
    assert_eq!(executor, REMOTE);
    assert_eq!(
        serde_json::to_value(options).unwrap(),
        json!({
            "projectPath":"/repo", "worktreePath":"../wt", "newBranch":"topic", "baseRef":"main", "detach":false
        })
    );
    let minimal = json!({"project":"/repo","worktreePath":"../wt"});
    let (_, call) = typed(GitMethod::CreateWorktree, &minimal).unwrap();
    assert_eq!(
        serde_json::to_value(call).unwrap()["request"],
        json!({"projectPath":"/repo","worktreePath":"../wt"})
    );
    for key in ["branch", "newBranch", "baseRef"] {
        let mut body = minimal.clone();
        body[key] = Value::Null;
        let (status, reply, calls) = send(path, "", body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(reply["errorCode"], "GIT_INVALID_INPUT");
        assert_eq!(reply["error"], "Invalid Git createWorktree request");
        assert!(calls.is_empty());
    }
    for (body, message) in [
        (json!({"project":"/repo", "branch":null}), MISSING_WORKTREE),
        (json!({"project":"/repo", "detach":null}), "Invalid detach"),
        (
            json!({"project":"/repo", "worktreePath":"../wt","newBranch":"topic","detach":true}),
            "Invalid Git createWorktree request",
        ),
    ] {
        let (status, reply, calls) = send(path, "", body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(reply["error"], message);
        assert!(calls.is_empty());
    }
}

#[test]
fn create_worktree_checks_normalized_size_before_invalid_references() {
    let mut body = json!({"project":"/repo","worktreePath":"../wt","branch":[ ""]});
    let padding = GIT_MAX_REQUEST_BYTES - stringify(&body).len();
    body["branch"][0] = json!("x".repeat(padding));
    assert_eq!(
        refused(GitMethod::CreateWorktree, &body),
        (413, json!("GIT_REQUEST_TOO_LARGE"))
    );
}

#[tokio::test]
async fn remove_worktree_dispatches_an_explicit_force_flag_only_for_valid_requests() {
    let path = "worktrees/remove";
    let base = json!({"project":"/repo", "worktreePath":"../wt", "executorId":REMOTE});
    for (force, expected) in [(None, false), (Some(false), false), (Some(true), true)] {
        let mut body = base.clone();
        if let Some(force) = force {
            body["force"] = json!(force);
        }
        let (status, _, calls) = send(path, "", body).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            calls,
            vec![(
                REMOTE.to_owned(),
                GitRequests::RemoveWorktree(RemoveWorktreeOptions {
                    project_path: "/repo".to_owned(),
                    worktree_path: "../wt".to_owned(),
                    force: Some(expected),
                })
            )]
        );
    }
    for force in [Value::Null, json!("true"), json!(1)] {
        let mut body = base.clone();
        body["force"] = force;
        let (status, reply, calls) = send(path, "", body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(reply["errorCode"], "GIT_INVALID_INPUT");
        assert_eq!(reply["error"], "Invalid force");
        assert!(calls.is_empty());
    }
    let (status, reply, calls) = send(path, "", json!({"project":"/repo"})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(reply["errorCode"], "VALIDATION_FAILED");
    assert_eq!(
        reply["error"],
        "Missing required parameters: project and worktreePath."
    );
    assert!(calls.is_empty());
}

#[tokio::test]
async fn commit_index_preserves_message_and_rejects_unknown_keys_before_size() {
    let message = "  Synthetic subject\n\nBody\n";
    let body = json!({"project":"/repo", "message":message, "executorId":REMOTE});
    let (status, _, calls) = send("commit-index", "", body).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        calls,
        vec![(
            REMOTE.to_owned(),
            GitRequests::CommitIndex(CommitIndexOptions {
                project_path: "/repo".to_owned(),
                message: message.to_owned(),
            })
        )]
    );

    let mut oversized = json!({"project":"/repo", "message":"x".repeat(GIT_MAX_REQUEST_BYTES)});
    assert_eq!(
        refused(GitMethod::CommitIndex, &oversized),
        (413, json!("GIT_REQUEST_TOO_LARGE"))
    );
    oversized["unknown"] = json!(true);
    assert_eq!(
        refused(GitMethod::CommitIndex, &oversized),
        (400, json!("GIT_INVALID_INPUT"))
    );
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
                    "push",
                    "",
                    json!({"project":"/repo", "executorId":"bad"}),
                    400,
                    "VALIDATION_FAILED",
                ),
                (
                    "push",
                    "",
                    json!({"project":"/repo", "executorId":"bad", "remote":[]}),
                    400,
                    "VALIDATION_FAILED",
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

const LOST_GIT_CALL: &str = "synthetic session lost during the Git call";

fn lost_git_call() -> RouteResult {
    Err(ExecutorSessionLostError::new(AgentDeliveryOutcome::Unknown, LOST_GIT_CALL).into())
}

struct GitRefusal {
    method: Method,
    path: &'static str,
    query: String,
    body: Value,
    targets: &'static [&'static str],
    status: StatusCode,
    reply: &'static str,
}

async fn refusal_reply(case: &GitRefusal) -> (StatusCode, HeaderMap, String, Vec<String>) {
    let targets = Rc::new(RefCell::new(Vec::new()));
    let routes = create_git_routes_with({
        let targets = targets.clone();
        async move |executor: &str, _: &CancellationToken, _| {
            targets.borrow_mut().push(executor.to_owned());
            lost_git_call()
        }
    });
    let url = url::Url::parse(&format!(
        "http://localhost/api/v1/git/{}{}",
        case.path, case.query
    ))
    .unwrap();
    let response = invoke_raw_route(
        &routes[url.path()][&case.method],
        Request::builder()
            .method(case.method.clone())
            .uri(url.as_str())
            .header(CONTENT_TYPE, "application/json")
            .body(RequestBody::new(
                http_body_util::Full::new(serde_json::to_vec(&case.body).unwrap().into()),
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
    let reply = String::from_utf8(reply.to_vec()).unwrap();
    (
        response.status(),
        response.headers().clone(),
        reply,
        targets.take(),
    )
}

#[tokio::test]
async fn git_input_refusals_keep_their_reply_bytes_status_headers_and_executor() {
    LocalSet::new()
        .run_until(async {
            let cases = [
                GitRefusal {
                    method: Method::GET,
                    path: "status",
                    query: format!("?executorId={REMOTE}"),
                    body: Value::Null,
                    targets: &[],
                    status: StatusCode::BAD_REQUEST,
                    reply: r#"{"success":false,"error":"Missing required parameter: project.","errorCode":"VALIDATION_FAILED","retryable":false}"#,
                },
                GitRefusal {
                    method: Method::GET,
                    path: "graph",
                    query: format!("?executorId={REMOTE}&project=/repo&limit=0"),
                    body: Value::Null,
                    targets: &[],
                    status: StatusCode::BAD_REQUEST,
                    reply: r#"{"success":false,"error":"Invalid limit. Expected an integer between 1 and 500.","errorCode":"VALIDATION_FAILED","retryable":false}"#,
                },
                GitRefusal {
                    method: Method::POST,
                    path: "commit-index",
                    query: String::new(),
                    body: json!({"project": "/repo", "executorId": REMOTE}),
                    targets: &[],
                    status: StatusCode::BAD_REQUEST,
                    reply: r#"{"success":false,"error":"Missing required parameters: project and message.","errorCode":"VALIDATION_FAILED","retryable":false}"#,
                },
                GitRefusal {
                    method: Method::POST,
                    path: "commit-index",
                    query: String::new(),
                    body: json!({"project": "/repo", "executorId": REMOTE, "message": "synthetic commit"}),
                    targets: &[REMOTE],
                    status: StatusCode::SERVICE_UNAVAILABLE,
                    reply: r#"{"success":false,"error":"synthetic session lost during the Git call","errorCode":"OUTCOME_UNKNOWN","retryable":false}"#,
                },
            ];
            for case in &cases {
                let (status, headers, reply, targets) = refusal_reply(case).await;
                assert_eq!(targets, case.targets, "{}: {reply}", case.path);
                assert_eq!(status, case.status, "{}: {reply}", case.path);
                assert_eq!(headers.len(), 1, "{headers:?}");
                assert_eq!(headers[CONTENT_TYPE], "application/json;charset=utf-8");
                assert_eq!(reply, case.reply);
            }
        })
        .await;
}

#[test]
fn git_target_precedes_flag_and_ref_kind_validation() {
    let input = json!({"refKind":null, "detach":1,"force":null,"executorId":"invalid"});
    assert!(matches!(
        read_header(&input),
        Err(GitInputError::Failure(_))
    ));
    for input in [
        json!({"force": null}),
        json!({"refKind":{"tag":null}}),
        json!({"includeUntracked":"false"}),
    ] {
        assert!(read_header(&input).is_err());
    }
    assert_eq!(
        read_header(&json!({"executorId":null, "refKind":"tag", "force":false})).unwrap(),
        "local"
    );
}
