use serde_json::{Value, json};

use super::*;

const REVISION: &str = "v1:synthetic-revision";
const REMOTE: &str = "22222222-2222-4222-8222-222222222222";

fn request() -> Value {
    json!({
        "executorId": REMOTE,
        "projectPath": "/work/flows",
        "entry": "main.lua",
        "files": [
            {"path": "main.lua", "expectedRevision": REVISION, "buffer": {
                "identity": {
                    "executorId": REMOTE,
                    "canonicalFileRootPath": "/work",
                    "normalizedRelativePath": "flows/main.lua"
                },
                "content": "return 1\r\n"
            }},
            {"path": "lib/helper.lua"},
            {"path": "prompts/review.md", "expectedRevision": REVISION}
        ]
    })
}

fn parsed(body: Value) -> WorkflowCaptureRequest {
    serde_json::from_value(body).unwrap()
}

fn problem(edit: impl FnOnce(&mut Value)) -> Option<String> {
    let mut body = request();
    edit(&mut body);
    parsed(body).problem()
}

#[test]
fn a_bounded_manifest_round_trips_without_losing_buffer_bytes() {
    let typed = parsed(request());
    assert_eq!(typed.problem(), None);
    assert_eq!(
        typed.files[0].buffer.as_ref().unwrap().content,
        "return 1\r\n"
    );
    assert_eq!(serde_json::to_value(typed).unwrap(), request());
}

#[test]
fn the_response_carries_the_shared_bundle_shape() {
    let body = json!({
        "executorId": "local",
        "rootPath": "/work/flows",
        "bundle": {"entry": "main.lua", "files": {"main.lua": "return 1\n"}},
        "files": [{"path": "main.lua", "revision": REVISION, "origin": "buffer"}]
    });
    let typed: WorkflowCaptureResponse = serde_json::from_value(body.clone()).unwrap();
    assert_eq!(typed.files[0].origin, WorkflowCaptureOrigin::Buffer);
    assert_eq!(serde_json::to_value(typed).unwrap(), body);
}

#[test]
fn ingress_refuses_more_files_than_a_bundle_may_hold() {
    let files: Vec<Value> = (0..=WORKFLOW_MAX_BUNDLE_FILES)
        .map(|i| json!({"path": format!("f{i}.lua")}))
        .collect();
    let mut body = request();
    body["files"] = json!(files[..WORKFLOW_MAX_BUNDLE_FILES]);
    body["entry"] = json!("f0.lua");
    assert_eq!(parsed(body.clone()).problem(), None);
    body["files"] = json!(files);
    assert!(serde_json::from_value::<WorkflowCaptureRequest>(body).is_err());
}

#[test]
fn ingress_refuses_unknown_fields_and_an_implicit_executor() {
    let mut body = request();
    body["files"][1]["absolutePath"] = json!("/etc/passwd");
    assert!(serde_json::from_value::<WorkflowCaptureRequest>(body).is_err());
    let mut body = request();
    body.as_object_mut().unwrap().remove("executorId");
    assert!(serde_json::from_value::<WorkflowCaptureRequest>(body).is_err());
    let mut body = request();
    body["executorId"] = Value::Null;
    assert!(serde_json::from_value::<WorkflowCaptureRequest>(body).is_err());
}

#[test]
fn only_normalized_relative_paths_name_bundle_files() {
    for path in [
        "main.lua",
        "lib/helper.lua",
        "..hidden/x.lua",
        "a b/c.lua",
        "unicode-\u{e9}.lua",
    ] {
        assert!(is_workflow_capture_path(path), "{path}");
    }
    let long = "a".repeat(WORKFLOW_MAX_BUNDLE_PATH_BYTES + 1);
    for path in [
        "",
        "/abs.lua",
        "./main.lua",
        "lib/./x.lua",
        "lib//x.lua",
        "lib/",
        "../escape.lua",
        "lib/../main.lua",
        "lib\\x.lua",
        "C:/x.lua",
        "stream.lua:alt",
        "nul\0.lua",
        "line\n.lua",
        long.as_str(),
    ] {
        assert!(!is_workflow_capture_path(path), "{path:?}");
    }
    assert!(is_workflow_capture_path(
        &"a".repeat(WORKFLOW_MAX_BUNDLE_PATH_BYTES)
    ));
}

#[test]
fn manifests_with_ambiguous_or_unbound_sources_are_refused_before_any_read() {
    assert!(
        problem(|b| b["executorId"] = json!("not-an-executor"))
            .unwrap()
            .contains("executorId")
    );
    assert!(problem(|b| b["projectPath"] = json!("")).is_some());
    assert!(problem(|b| b["files"] = json!([])).is_some());
    assert!(
        problem(|b| b["files"][1]["path"] = json!("main.lua"))
            .unwrap()
            .contains("more than once")
    );
    assert!(problem(|b| b["files"][1]["path"] = json!("lib/../x.lua")).is_some());
    assert!(
        problem(|b| b["entry"] = json!("missing.lua"))
            .unwrap()
            .contains("entry")
    );
    assert!(problem(|b| b["files"][2]["expectedRevision"] = json!("not-a-revision")).is_some());
    assert!(
        problem(|b| {
            b["files"][0]
                .as_object_mut()
                .unwrap()
                .remove("expectedRevision");
        })
        .unwrap()
        .contains("revision")
    );
    assert!(
        problem(|b| b["files"][0]["buffer"]["identity"]["executorId"] = json!("local"))
            .unwrap()
            .contains("another document")
    );
}

#[test]
fn unsaved_content_is_bounded_in_aggregate() {
    let half = "x".repeat(WORKFLOW_MAX_BUNDLE_BYTES / 2);
    let buffered = |content: &str| {
        json!({
            "identity": {
                "executorId": REMOTE,
                "canonicalFileRootPath": "/work",
                "normalizedRelativePath": "flows/x.lua"
            },
            "content": content
        })
    };
    assert_eq!(
        problem(|b| {
            b["files"][0]["buffer"] = buffered(&half);
            b["files"][2]["buffer"] = buffered(&half);
        }),
        None
    );
    assert!(
        problem(|b| {
            b["files"][0]["buffer"] = buffered(&half);
            b["files"][2]["buffer"] = buffered(&format!("{half}x"));
        })
        .unwrap()
        .contains("exceed")
    );
}
