use std::{cell::RefCell, path::Path};

use garcon_base::{
    json_file_store::testing::{fail_next_directory_sync, hold_rename},
    reference_retention::ReferenceLease,
};
use garcon_contract::{
    executors::ExecutorId, preambles::PreamblesInvalidationReason,
    project_resolution::ProjectResolution,
};
use garcon_js::{ManualClock, OptionalNullable};
use garcon_stores::preambles::{
    errors::PreambleDomainError,
    project_path_service::{ProjectInspectOptions, ProjectInspector},
};
use http::Request;
use serde_json::{Value, json};
use tokio::{fs, task::LocalSet};
use url::Url;

use crate::{
    http_route::invoke_raw_route,
    http_route_types::{HttpRouteContext, RouteBody, RouteResponse},
    listener::RequestBody,
};

use super::*;

const PATH: &str = "/api/v1/preambles";
const EXPAND: &str = "/api/v1/preambles/expand";
const PREVIEW: &str = "/api/v1/preambles/preview";
const REORDER: &str = "/api/v1/preambles/reorder";
const ID: &str = "11111111-1111-4111-8111-111111111111";

fn body(response: &RouteResponse) -> Value {
    garcon_js::json::from_slice(response.body().as_ref().unwrap()).unwrap()
}

#[test]
fn preamble_errors_answer_with_their_status_code_and_own_retryability() {
    for (code, status, retryable) in [
        (
            PreambleErrorCode::VALIDATION_FAILED,
            StatusCode::BAD_REQUEST,
            false,
        ),
        (PreambleErrorCode::NOT_FOUND, StatusCode::NOT_FOUND, false),
        (
            PreambleErrorCode::REVISION_CONFLICT,
            StatusCode::CONFLICT,
            true,
        ),
        (
            PreambleErrorCode::CATALOG_SAVE_UNKNOWN,
            StatusCode::SERVICE_UNAVAILABLE,
            false,
        ),
    ] {
        let mut domain = PreambleDomainError::new(code, "Synthetic refusal", status.as_u16());
        domain.retryable = retryable;
        let response = route_failure(Box::new(domain)).into_response().unwrap();
        assert_eq!(response.status(), status, "{code:?}");
        assert_eq!(response.headers().len(), 1, "{code:?}");
        assert_eq!(
            response.headers()[http::header::CONTENT_TYPE],
            "application/json;charset=utf-8",
            "{code:?}"
        );
        assert_eq!(
            std::str::from_utf8(response.body().as_deref().unwrap()).unwrap(),
            format!(
                r#"{{"success":false,"error":"Synthetic refusal","errorCode":"{}","retryable":{retryable}}}"#,
                code.as_str()
            ),
            "{code:?}"
        );
    }
}

#[test]
fn other_preamble_failures_stay_reported_and_answer_the_unhandled_error() {
    let error = std::fs::read("/nonexistent-garcon-preamble-route-fixture").unwrap_err();
    let response = route_failure(Box::new(error)).into_response().unwrap();
    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(
        body(&response),
        json!({
            "success": false,
            "error": "Internal server error",
            "errorCode": "INTERNAL_ERROR",
            "retryable": true,
        })
    );
}

struct UnexpectedInspection;

#[async_trait::async_trait(?Send)]
impl ProjectInspector for UnexpectedInspection {
    async fn inspect(
        &self,
        _: String,
        _: OptionalNullable<ExecutorId>,
        _: Option<ProjectInspectOptions>,
    ) -> Result<ProjectResolution, Box<dyn Error>> {
        panic!("malformed input must not reach the project inspector");
    }
}

async fn service(
    root: &Path,
    invalidations: Rc<RefCell<Vec<PreamblesInvalidationReason>>>,
) -> Rc<PreambleService> {
    let root = root.to_str().unwrap();
    let store = PreambleStore::open(root).await.unwrap();
    Rc::new(PreambleService {
        store,
        inspect_project: Rc::new(UnexpectedInspection),
        retain: Rc::new(|_, _| Ok(ReferenceLease::new(|| {}))),
        clock: Rc::new(ManualClock::new(0)),
        new_id: Rc::new(|| ID.into()),
        on_invalidated: Rc::new(move |reason| invalidations.borrow_mut().push(reason)),
    })
}

async fn request(
    service: &Rc<PreambleService>,
    method: Method,
    path: &str,
    payload: Value,
) -> (StatusCode, Value) {
    let routes = if path == PREVIEW || method == Method::GET {
        create_preamble_routes(&service.store)
    } else {
        create_preamble_mutation_routes(service, |_| None)
    };
    if path == EXPAND {
        assert!(routes[path][&method].shared_handler().is_some());
    }
    let url = Url::parse(&format!("http://localhost{path}")).unwrap();
    let request = Request::builder()
        .method(&method)
        .uri(url.as_str())
        .header(http::header::CONTENT_TYPE, "application/json")
        .body(RequestBody::new(
            http_body_util::Full::new(serde_json::to_vec(&payload).unwrap().into()),
            Default::default(),
        ))
        .unwrap();
    let response = invoke_raw_route(
        &routes[url.path()][&method],
        request,
        url,
        HttpRouteContext::new(None, ([127, 0, 0, 1], 12345).into()),
    )
    .await
    .unwrap();
    let RouteBody::Buffered(Some(body)) = response.body() else {
        panic!("expected a JSON response");
    };
    (
        response.status(),
        garcon_js::json::from_slice(body).unwrap(),
    )
}

#[tokio::test]
async fn rejects_malformed_and_extra_request_fields_before_calling_the_service() {
    LocalSet::new().run_until(async {
        let root = tempfile::tempdir().unwrap();
        let invalidations = Rc::new(RefCell::new(Vec::new()));
        let service = service(root.path(), invalidations.clone()).await;
        let before = service.store.snapshot();
        let (status, body) = request(&service, Method::POST, PATH, json!({
            "expectedRevision": 0,
            "preamble": {
                "enabled": true,
                "title": "Synthetic preamble",
                "content": "Synthetic guidance",
                "scope": {"type": "project-paths", "rules": [{"projectPath": "/workspace/project", "includeNested": true}]},
            },
            "extra": true,
        })).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(body["errorCode"], PreambleErrorCode::VALIDATION_FAILED.as_str());
        assert!(body["error"].as_str().unwrap().contains("unknown field"), "{body}");

        let (status, body) = request(&service, Method::PUT, REORDER, json!({
            "expectedRevision": 0,
            "orderedPreambleIds": [ID, 2],
        })).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(body["errorCode"], PreambleErrorCode::VALIDATION_FAILED.as_str());
        assert!(body["error"].as_str().unwrap().contains("orderedPreambleIds[1]"), "{body}");
        assert_eq!(service.store.snapshot(), before);
        assert!(invalidations.borrow().is_empty());
        service.store.drain().await;
    }).await;
}

#[tokio::test]
async fn uncertain_catalog_save_returns_the_refusal_and_fences_later_mutations() {
    LocalSet::new().run_until(async {
        let root = tempfile::tempdir().unwrap();
        let invalidations = Rc::new(RefCell::new(Vec::new()));
        let service = service(root.path(), invalidations.clone()).await;
        fs::create_dir_all(root.path().join("preambles").join(ID))
            .await
            .unwrap();
        let preamble = json!({
            "enabled": true, "title": "Synthetic", "content": "Original", "scope": {"type": "global"},
        });
        let gate = hold_rename(&root.path().join("preambles.json"), 0);
        let save = request(&service, Method::POST, PATH, json!({
            "expectedRevision": 0, "preamble": preamble,
        }));
        let fail = async {
            gate.entered.await.unwrap();
            let fault = fail_next_directory_sync(root.path());
            gate.release.send(Ok(())).unwrap();
            fault
        };
        let ((status, body), fault) = tokio::join!(save, fail);
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(body["errorCode"], "PREAMBLE_CATALOG_SAVE_UNKNOWN");
        assert_eq!(body["retryable"], false);
        drop(fault);

        let (status, body) = request(&service, Method::DELETE, PATH, json!({
            "expectedRevision": 1, "id": ID,
        })).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(body["errorCode"], "PREAMBLE_CATALOG_SAVE_UNKNOWN");
        assert_eq!(body["retryable"], false);
        let snapshot = service.store.snapshot();
        assert_eq!(snapshot.revision, 1);
        assert_eq!(snapshot.preambles[0].id, ID);
        assert_eq!(*invalidations.borrow(), [PreamblesInvalidationReason::Created]);
        service.store.drain().await;

        let reopened = PreambleStore::open(root.path().to_str().unwrap()).await.unwrap();
        assert_eq!(reopened.snapshot(), snapshot);
        reopened.drain().await;
    }).await;
}

#[tokio::test]
async fn refuses_requests_that_are_not_preamble_writes_with_the_preamble_code() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let invalidations = Rc::new(RefCell::new(Vec::new()));
            let service = service(root.path(), invalidations.clone()).await;
            let before = service.store.snapshot();
            let preamble =
                json!({"enabled": true, "title": "T", "content": "C", "scope": {"type": "global"}});
            for (method, path, payload) in [
                (Method::POST, PATH, json!({"preamble": preamble})),
                (
                    Method::POST,
                    PATH,
                    json!({"expectedRevision": -1, "preamble": preamble}),
                ),
                (
                    Method::POST,
                    PATH,
                    json!({"expectedRevision": "0", "preamble": preamble}),
                ),
                (Method::POST, PATH, json!({"expectedRevision": 0})),
                (
                    Method::POST,
                    PATH,
                    json!({"expectedRevision": 0, "preamble": null}),
                ),
                (Method::POST, PATH, json!([0, preamble])),
                (
                    Method::PUT,
                    PATH,
                    json!({"expectedRevision": 0, "id": "preamble", "preamble": preamble}),
                ),
                (
                    Method::PUT,
                    PATH,
                    json!({"expectedRevision": 0, "id": ID, "preamble": false}),
                ),
                (
                    Method::DELETE,
                    PATH,
                    json!({"expectedRevision": 0, "id": ID, "preamble": preamble}),
                ),
                (
                    Method::DELETE,
                    PATH,
                    json!({"expectedRevision": 0.5, "id": ID}),
                ),
                (
                    Method::PUT,
                    REORDER,
                    json!({"expectedRevision": 0, "orderedPreambleIds": ID}),
                ),
            ] {
                let (status, body) = request(&service, method, path, payload.clone()).await;
                assert_eq!(status, StatusCode::BAD_REQUEST, "{payload}");
                assert_eq!(
                    body["errorCode"],
                    PreambleErrorCode::VALIDATION_FAILED.as_str(),
                    "{payload}"
                );
                assert_eq!(body["retryable"], false, "{payload}");
            }
            assert_eq!(service.store.snapshot(), before);
            assert!(invalidations.borrow().is_empty());
            service.store.drain().await;
        })
        .await;
}

#[tokio::test]
async fn preview_returns_only_public_metadata_without_changing_the_catalog() {
    LocalSet::new().run_until(async {
        let root = tempfile::tempdir().unwrap();
        let invalidations = Rc::new(RefCell::new(Vec::new()));
        let service = service(root.path(), invalidations.clone()).await;
        let before = service.store.snapshot();
        let script = r#"def helper(body): return "private" + body
def message(body): return helper(body)
preamble(name="Example", version="1", description="Roles", groups={
    "default": {"guidance": "Hello"},
    "member": {"exports": [message]},
})"#;
        let (status, body) = request(&service, Method::POST, PREVIEW, json!({"script": script})).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body, json!({"name":"Example","version":"1","description":"Roles","groups":{
            "default":{"guidance":"Hello","signatures":[],"exports":[]},
            "member":{"guidance":"","signatures":["message(body)"],"exports":["message"]}
        }}));
        let minimal = "preamble(name='Example', groups={'default': {'guidance': 'Hello'}})";
        let (status, body) = request(&service, Method::POST, PREVIEW, json!({"script": minimal})).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body, json!({"name":"Example","groups":{"default":{"guidance":"Hello","signatures":[],"exports":[]}}}));
        let head = "TEXT = '''";
        let tail = "'''\npreamble(name='Sized', groups={'default': {'guidance': 'Hello'}})\n";
        let pairs = "\"\n".repeat((MAX_LIBRARY_BYTES - head.len() - tail.len()) / 2);
        let exact = format!("{head}{pairs}{tail}");
        let exact = format!("{exact}{}", " ".repeat(MAX_LIBRARY_BYTES - exact.len()));
        assert_eq!(exact.len(), MAX_LIBRARY_BYTES);
        let (status, body) = request(&service, Method::POST, PREVIEW, json!({"script": exact})).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["name"], "Sized");
        for payload in [
            json!({"script": "import os"}),
            json!({"script": minimal, "extra": true}),
            json!({"script": 42}),
            json!({}),
        ] {
            let (status, body) = request(&service, Method::POST, PREVIEW, payload).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
            assert_eq!(body["errorCode"], PreambleErrorCode::VALIDATION_FAILED.as_str());
            assert_eq!(body["success"], false);
        }
        let (status, body) = request(&service, Method::POST, PREVIEW, json!({"script": "x".repeat(MAX_LIBRARY_BYTES+1)})).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(body["error"], "Preamble exceeds 256 KiB");
        let (status, body) = request(&service, Method::POST, PREVIEW, json!({"script":"x".repeat(PREVIEW_BODY_MAX_BYTES)})).await;
        assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE, "{body}");
        assert_eq!(body["errorCode"], PreambleErrorCode::VALIDATION_FAILED.as_str());
        assert_eq!(service.store.snapshot(), before);
        assert!(invalidations.borrow().is_empty());
        service.store.drain().await;
    }).await;
}

#[tokio::test]
async fn data_requires_an_explicit_old_value_before_setting_a_key() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let service = service(root.path(), Rc::new(RefCell::new(Vec::new()))).await;
            let path = "/api/v1/preambles/data";
            let mut set =
                json!({"id":ID,"key":"count","value":{"type":"json","text":"9007199254740993"}});
            let (status, _) = request(&service, Method::PUT, path, set.clone()).await;
            assert_eq!(status, StatusCode::BAD_REQUEST);
            set["expected"] = Value::Null;
            let (status, _) = request(&service, Method::PUT, path, set.clone()).await;
            assert_eq!(status, StatusCode::NOT_FOUND);
            let script = r#"preamble(name="Example", groups={"default": {"guidance": "Hello"}})"#;
            let create = json!({"expectedRevision":0,"preamble":{
                "enabled":false,"title":"Example","content":"","script":script,"scope":{"type":"global"}
            }});
            let (status, _) = request(&service, Method::POST, PATH, create).await;
            assert_eq!(status, StatusCode::CREATED);
            let (status, ready) = request(&service, Method::PUT, path, set.clone()).await;
            assert_eq!(status, StatusCode::OK);
            assert_eq!(ready["entries"][0]["value"], set["value"]);
            assert_eq!(ready["entries"][0]["bytes"], 16);
            assert!(ready["entries"][0]["chatId"].is_null());
            let (status, conflict) = request(&service, Method::PUT, path, set.clone()).await;
            assert_eq!(status, StatusCode::CONFLICT);
            assert_eq!(conflict["errorCode"], "PREAMBLE_DATA_CHANGED");
            assert_eq!(request(&service, Method::POST, path, json!({"id":ID})).await.1, ready);
            let stale = json!({"id":ID,"expectedRevision":0});
            assert_eq!(request(&service, Method::DELETE, path, stale).await.0, StatusCode::CONFLICT);
            let delete = json!({"id":ID,"key":"count","value":null,"expected":set["value"]});
            let (status, empty) = request(&service, Method::PUT, path, delete).await;
            assert_eq!(status, StatusCode::OK);
            assert_eq!(empty["entries"], json!([]));
            let directory = root.path().join("preambles").join(ID);
            let fault = garcon_base::json_file_store::testing::fail_directory_sync(&directory);
            let (status, uncertain) = request(&service, Method::PUT, path, set.clone()).await;
            drop(fault);
            assert_eq!(status, StatusCode::CONFLICT);
            assert_eq!(uncertain["errorCode"], "PREAMBLE_DATA_CHANGED");
            assert_eq!(uncertain["error"], "The data may have been saved. Read it again.");
            let (_, saved) = request(&service, Method::POST, path, json!({"id":ID})).await;
            assert_eq!(saved["entries"][0]["value"], set["value"]);
            let file = directory.join("data.json");
            tokio::fs::write(&file, b"invalid").await.unwrap();
            let (_, broken) = request(&service, Method::POST, path, json!({"id":ID})).await;
            assert_eq!(broken["state"], "unreadable");
            assert_ne!(request(&service, Method::PUT, path, set).await.0, StatusCode::OK);
            assert_eq!(tokio::fs::read(&file).await.unwrap(), b"invalid");
            let reset = json!({"id":ID,"expectedRevision":null});
            let (status, cleared) = request(&service, Method::DELETE, path, reset).await;
            assert_eq!(status, StatusCode::OK);
            assert_eq!(cleared["entries"], json!([]));
        })
        .await;
}

#[tokio::test]
async fn read_only_preamble_catalog_reports_the_failed_flush_before_a_stale_revision() {
    LocalSet::new().run_until(async {
        let root = tempfile::tempdir().unwrap();
        let invalidations = Rc::new(RefCell::new(Vec::new()));
        let initial = service(root.path(), invalidations.clone()).await;
        let (status, _) = request(&initial, Method::POST, PATH, json!({
            "expectedRevision":0,"preamble":{"enabled":true,"title":"Example","content":"Original","scope":{"type":"global"}}
        })).await;
        assert!(status.is_success());
        let _fault = fail_next_directory_sync(root.path());
        let reopened = service(root.path(),invalidations).await;
        let (_, snapshot) = request(&reopened,Method::GET,PATH,Value::Null).await;
        assert!(snapshot["readOnlyReason"].as_str().unwrap().contains("flush"));
        let (_, queried) = request(&reopened,Method::GET,"/api/v1/preambles?unknown=1",Value::Null).await;
        assert_eq!(queried, snapshot);
        for (method,path,payload) in [
            (Method::DELETE,PATH,json!({"expectedRevision":0,"id":ID})),
            (Method::POST,"/api/v1/preambles/restore",json!({"expectedRevision":0,"ids":[ID]})),
        ] {
            let (status,body) = request(&reopened,method,path,payload).await;
            assert_eq!(status,StatusCode::SERVICE_UNAVAILABLE);
            let reason = body["error"].as_str().unwrap();
            assert!(reason.contains("flush") && reason.contains("preambles.json"),"{body}");
        }
    }).await;
}

#[tokio::test]
async fn restore_rejects_empty_duplicate_and_ineligible_selections() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let service = service(root.path(), Rc::new(RefCell::new(Vec::new()))).await;
            for (ids, reason) in [
                (json!([ID, ID]), "Preamble is invalid"),
                (
                    json!([]),
                    "Select one or more deleted or edited built-in preambles",
                ),
                (
                    json!([ID]),
                    "Select one or more deleted or edited built-in preambles",
                ),
            ] {
                let (status, body) = request(
                    &service,
                    Method::POST,
                    "/api/v1/preambles/restore",
                    json!({"expectedRevision":0,"ids":ids}),
                )
                .await;
                assert_eq!(status, StatusCode::BAD_REQUEST);
                assert_eq!(body["error"], reason);
                assert_eq!(
                    body["errorCode"],
                    PreambleErrorCode::VALIDATION_FAILED.as_str()
                );
            }
        })
        .await;
}

#[tokio::test]
async fn expands_prompts_by_alias_or_id_for_cli() {
    LocalSet::new().run_until(async {
        let root = tempfile::tempdir().unwrap();
        let service = service(root.path(), Default::default()).await;
        let (status, result) = request(&service, Method::POST, PATH, json!({
            "expectedRevision":0,
            "preamble":{"title":"Review","enabled":false,"scope":{"type":"global"},
                "snippetShortName":"review","content":"Review {{arguments}}","defaultArguments":"changes"}
        })).await;
        assert!(status.is_success(), "{result}");
        for (name, args, text) in [("ReView",json!({"type":"default"}),"Review changes"),
            (ID,json!({"type":"value","value":"files"}),"Review files")] {
            let (status, result) = request(&service, Method::POST, EXPAND,
                json!({"id":name,"arguments":args,"context":{"type":"cli"}})).await;
            assert_eq!(status, StatusCode::OK, "{result}");
            assert_eq!(result["sourceId"], ID);
            assert_eq!(result["expandedText"], text);
        }
        let (status, result) = request(&service, Method::POST, EXPAND,
            json!({"id":"reviw","arguments":{"type":"default"},"context":{"type":"cli"}})).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(result["errorCode"], "PREAMBLE_NOT_FOUND");
        assert_eq!(result["error"], r#"No prompt or script is called "reviw"."#);
    }).await;
}

#[tokio::test]
async fn cli_appends_unused_words_and_refuses_missing_context() {
    LocalSet::new().run_until(async {
        for (content, expected) in [
            ("Review", Some("Review\n\nfiles")),
            ("Review {{project_path}}", None),
            ("Review {{chat_id}}", None),
        ] {
            let root = tempfile::tempdir().unwrap();
            let service = service(root.path(), Default::default()).await;
            let (status, result) = request(&service, Method::POST, PATH, json!({
                "expectedRevision":0,
                "preamble":{"title":"Review","enabled":false,"scope":{"type":"global"},"content":content,"defaultArguments":"unused"}
            })).await;
            assert!(status.is_success(), "{result}");
            let (status, result) = request(&service, Method::POST, EXPAND, json!({
                "id":ID,"arguments":{"type":"value","value":"files"},"context":{"type":"cli"}
            })).await;
            if let Some(text) = expected {
                assert_eq!(status, StatusCode::OK, "{result}");
                assert_eq!(result["expandedText"], text);
                let (status, result) = request(&service, Method::POST, EXPAND, json!({
                    "id":ID,"arguments":{"type":"default"},"context":{"type":"cli"}
                })).await;
                assert_eq!(status, StatusCode::OK);
                assert_eq!(result["expandedText"], content);
            } else {
                assert_eq!(status, StatusCode::BAD_REQUEST, "{result}");
                assert_eq!(result["errorCode"], "PREAMBLE_VALIDATION_FAILED");
                assert!(result.get("expandedText").is_none());
            }
        }
    }).await;
}

struct RemoteProject;

#[async_trait::async_trait(?Send)]
impl ProjectInspector for RemoteProject {
    async fn inspect(
        &self,
        path: String,
        executor: OptionalNullable<ExecutorId>,
        _: Option<ProjectInspectOptions>,
    ) -> Result<ProjectResolution, Box<dyn Error>> {
        assert_eq!(path, "/work");
        assert_eq!(executor.as_deref(), Some("executor-fixture"));
        Ok(ProjectResolution::Available {
            effective_project_key: "/canonical".into(),
        })
    }
}

#[tokio::test]
async fn forwarded_cli_expands_cwd_on_its_own_executor() {
    LocalSet::new().run_until(async {
        let root = tempfile::tempdir().unwrap();
        let mut service = service(root.path(), Default::default()).await;
        Rc::get_mut(&mut service).unwrap().inspect_project = Rc::new(RemoteProject);
        let (status, result) = request(&service, Method::POST, PATH, json!({
            "expectedRevision":0,
            "preamble":{"title":"Path","enabled":false,"scope":{"type":"global"},"content":"{{project_path}}"}
        })).await;
        assert!(status.is_success(), "{result}");
        let routes = create_preamble_mutation_routes(&service, |_| Some(("/chat".into(), OptionalNullable::NULL)));
        let expand = async |context: Value| {
            let call = crate::route_request::ForwardedCall {
                path: EXPAND.into(),
                query: vec![],
                body: garcon_js::json::Opaque::from_value(json!({
                    "id":ID,"arguments":{"type":"default"},"context":context
                })),
                signal: Default::default(),
            };
            let context = HttpRouteContext::delegated("executor-fixture".into(), || Ok(()));
            let reply = routes[EXPAND][&Method::POST].handle_forwarded(call, context).unwrap();
            crate::http_route::invoke_shared_route(reply).await.unwrap()
        };
        for elsewhere in [
            json!({"type":"new-chat","chatId":"1700000000000001","projectPath":"/private","executorId":"local"}),
            json!({"type":"cli","chatId":"1700000000000001","projectPath":"/private"}),
        ] {
            assert_eq!(expand(elsewhere).await.status(), StatusCode::BAD_REQUEST);
        }
        let response = expand(json!({"type":"cli","projectPath":"/work"})).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(body(&response)["contextExecutorId"], "executor-fixture");
        assert_eq!(body(&response)["expandedText"], "/canonical");
    }).await;
}

#[tokio::test]
async fn terminal_views_send_only_metadata_or_one_requested_entry() {
    LocalSet::new().run_until(async {
        let root = tempfile::tempdir().unwrap();
        let service = service(root.path(), Rc::default()).await;
        let (status, response) = request(&service,Method::POST,PATH,json!({
            "expectedRevision":0,
            "preamble":{"title":"Note","enabled":false,"scope":{"type":"global"},
                "snippetShortName":"note","content":format!("\n  {}\nPrivate second line", "字".repeat(201)),"defaultArguments":"字".repeat(201)}
        })).await;
        assert!(status.is_success(), "{response}");
        let (_, list) = request(&service, Method::GET, "/api/v1/preambles?view=prompts",Value::Null).await;
        assert_eq!(list["prompts"][0]["about"], "字".repeat(200));
        assert_eq!(list["prompts"][0]["defaultArguments"], "字".repeat(200));
        assert!(!list.to_string().contains("Private second line"));
        let (_, shown) = request(&service,Method::GET,"/api/v1/preambles?id=NoTe",Value::Null).await;
        assert_eq!(shown["id"],ID);
        assert_eq!(shown["about"], "字".repeat(201));
        assert_eq!(shown["defaultArguments"], "字".repeat(201));
        assert_eq!(shown["content"],format!("\n  {}\nPrivate second line", "字".repeat(201)));
        assert!(shown.get("preambles").is_none());
    }).await;
}
