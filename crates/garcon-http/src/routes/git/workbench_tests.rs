use garcon_contract::git::{GIT_DIFF_LIMITS, GIT_REVIEW_DOCUMENT_LIMITS};
use http::Request;
use tokio::task::LocalSet;
use url::Url;

use crate::{
    http_route::invoke_raw_route,
    http_route_types::{HttpRouteContext, RouteBody},
    listener::RequestBody,
    test_bodies::FailingBody,
};

use super::*;

async fn send(
    routes: &RouteMap<Route>,
    path: &str,
    method: Method,
    body: Vec<u8>,
) -> (StatusCode, Value) {
    let url = Url::parse(&format!("http://localhost/api/v1/git/{path}")).unwrap();
    let response = invoke_raw_route(
        &routes[url.path()][&method],
        Request::builder()
            .method(method)
            .uri(url.as_str())
            .header(http::header::CONTENT_TYPE, "application/json")
            .body(RequestBody::new(
                http_body_util::Full::new(body.into()),
                CancellationToken::new(),
            ))
            .unwrap(),
        url,
        HttpRouteContext::new(None, ([127, 0, 0, 1], 0).into()),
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

fn invalid() -> RouteMap<Route> {
    create_git_routes_with(async |_, _, call| {
        panic!("invalid {:?} reached dispatch", call.method())
    })
}

async fn rejected(path: &str, input: Value, expected_message: Option<&str>) -> Value {
    let (status, body) = send(
        &invalid(),
        path,
        Method::POST,
        serde_json::to_vec(&input).unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{path}: {body}");
    if let Some(message) = expected_message {
        assert_eq!(body["error"], message, "{path}");
    }
    body
}

macro_rules! post_rejections {
    ($path:literal; $( $title:ident => ($input:expr, $message:expr); )+) => {
        $(
            #[tokio::test]
            async fn $title() {
                rejected($path, $input, $message).await;
            }
        )+
    };
}

mod commit_index {
    use super::*;

    const MISSING: &str = "Missing required parameters: project and message.";
    post_rejections!("commit-index";
        returns_400_when_project_is_missing => (json!({"message":"synthetic"}), Some(MISSING));
        returns_400_when_message_is_missing => (json!({"project":"/proj"}), Some(MISSING));
        returns_400_when_both_fields_are_empty_strings => (json!({"project":"","message":""}), Some(MISSING));
    );
}

mod stage_paths {
    use super::*;

    const MISSING: &str = "Missing required parameters: project, paths, and mode.";
    const PATHS: &str = "Invalid paths. Expected a non-empty array of non-empty strings.";
    post_rejections!("stage-paths";
        returns_400_when_project_is_missing => (json!({"paths":["a.ts"],"mode":"stage"}), Some(MISSING));
        returns_400_when_paths_are_missing => (json!({"project":"/proj","mode":"stage"}), Some(MISSING));
        returns_400_when_paths_are_empty => (json!({"project":"/proj","paths":[],"mode":"stage"}), Some(PATHS));
        returns_400_when_paths_contain_invalid_entries => (json!({"project":"/proj","paths":["a.ts",""],"mode":"stage"}), Some(PATHS));
        returns_400_when_paths_contain_nul_bytes => (
            json!({"project":"/proj","paths":["bad\0path"],"mode":"stage"}),
            Some("Invalid paths. Pathspecs cannot contain NUL bytes.")
        );
        returns_400_when_mode_is_missing => (json!({"project":"/proj","paths":["a.ts"]}), Some(MISSING));
        returns_400_for_invalid_mode_value => (
            json!({"project":"/proj","paths":["a.ts"],"mode":"invalid"}),
            Some("Invalid mode. Expected one of: stage, unstage.")
        );
    );

    async fn assert_valid_mode(mode: &'static str) {
        let routes = create_git_routes_with(async move |executor, _, call| {
            assert_eq!(executor, "local");
            assert_eq!(call.method(), GitMethod::StagePaths);
            assert_eq!(json!(call)["request"]["mode"], mode);
            Ok(json_response(StatusCode::OK, &json!({"success":true}))?)
        });
        let body =
            serde_json::to_vec(&json!({"project":"/proj","paths":["a.ts"],"mode":mode})).unwrap();
        assert_eq!(
            send(&routes, "stage-paths", Method::POST, body).await.0,
            StatusCode::OK
        );
    }

    #[tokio::test]
    async fn accepts_stage_as_valid_mode_passes_validation() {
        assert_valid_mode("stage").await;
    }

    #[tokio::test]
    async fn accepts_unstage_as_valid_mode_passes_validation() {
        assert_valid_mode("unstage").await;
    }
}

mod refs {
    use super::*;

    #[tokio::test]
    async fn returns_400_when_limit_is_above_the_route_maximum() {
        let max = GIT_REF_RESULT_LIMITS.max;
        let path = format!("refs?project=/proj&limit={}&sort=updated", max + 1);
        let (status, body) = send(&invalid(), &path, Method::GET, Vec::new()).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(
            body["error"],
            format!("Invalid limit. Expected an integer between 1 and {max}.")
        );
    }

    #[tokio::test]
    async fn returns_400_for_label() {
        let routes = invalid();
        for query in [
            "sort=updated",
            "direction=desc",
            "sort=&direction=asc",
            "sort=created&direction=asc",
            "sort=name&direction=forward",
        ] {
            let (status, body) = send(
                &routes,
                &format!("refs?project=/proj&{query}"),
                Method::GET,
                Vec::new(),
            )
            .await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{query}");
            assert_eq!(
                body["error"],
                "Invalid ref sort. Expected sort=name|updated and direction=asc|desc together.",
                "{query}",
            );
        }
    }

    #[tokio::test]
    async fn accepts_an_omitted_sort_pair_and_valid_explicit_pairs() {
        let routes = create_git_routes_with(async |executor, _, call| {
            assert_eq!(executor, "local");
            assert_eq!(call.method(), GitMethod::GetRefs);
            Ok(json_response(StatusCode::OK, &json!({"refs":[]}))?)
        });
        for query in [
            "",
            "&sort=name&direction=asc",
            "&sort=updated&direction=desc",
        ] {
            let (status, _) = send(
                &routes,
                &format!("refs?project=/proj{query}"),
                Method::GET,
                Vec::new(),
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{query}");
        }
    }
}

post_rejections!("comparisons/snapshot";
    requires_a_revision_from_endpoint => (
        json!({"project":"/proj","from":{"kind":"working-tree"},"to":{"kind":"revision","revision":"HEAD"},"mode":"direct"}),
        Some("Missing or invalid comparison endpoints, project, or mode.")
    );
    rejects_merge_base_mode_for_a_working_tree_target => (
        json!({"project":"/proj","from":{"kind":"revision","revision":"HEAD"},"to":{"kind":"working-tree"},"mode":"merge-base"}),
        Some("Working Tree comparisons require direct mode.")
    );
);

mod snapshot {
    use super::*;

    post_rejections!("workbench/snapshot";
        returns_400_when_project_is_missing => (
            json!({"mode":"working","context":5}), Some("Missing required parameter: project.")
        );
        returns_400_when_mode_is_invalid => (
            json!({"project":"/proj","mode":"invalid","context":5}),
            Some("Invalid mode. Expected one of: working, staged.")
        );
        returns_400_when_context_is_invalid => (
            json!({"project":"/proj","mode":"working","context":GIT_DIFF_LIMITS.max_context_lines + 1}),
            Some(&format!("Invalid context. Expected an integer between 0 and {}.", GIT_DIFF_LIMITS.max_context_lines))
        );
        returns_400_when_body_candidate_count_is_invalid => (
            json!({"project":"/proj","mode":"working","context":5,"bodyCandidateCount":-1}),
            Some("Invalid bodyCandidateCount.")
        );
    );
}

mod fingerprint {
    use super::*;

    #[tokio::test]
    async fn returns_400_when_project_is_missing() {
        let body = rejected("working-tree/fingerprint", json!({}), None).await;
        assert_eq!(body["errorCode"], "VALIDATION_FAILED");
    }
}

post_rejections!("history/commits";
    validates_commit_list_pagination => (
        json!({"project":"/proj","limit":201}), Some("Invalid history pagination parameters.")
    );
);
post_rejections!("history/commit/snapshot";
    requires_project_and_commit_for_snapshot_requests => (
        json!({"project":"/proj","context":5}), Some("Missing required parameters: project and commit.")
    );
    validates_commit_snapshot_context_and_candidate_count => (
        json!({"project":"/proj","commit":"HEAD","context":GIT_DIFF_LIMITS.max_context_lines + 1,"bodyCandidateCount":8}),
        Some("Invalid commit snapshot parameters.")
    );
);

fn document_request(purpose: &str, files: Vec<String>) -> Value {
    json!({"project":"/proj","document":{"executorId":"local","instanceId":"test-instance","documentId":"doc"},
        "files":files,"purpose":purpose})
}

post_rejections!("review-documents/files";
    returns_400_when_body_files_exceed_the_batch_limit => (
        document_request("visible", (0..=GIT_REVIEW_DOCUMENT_LIMITS.max_body_batch_files)
            .map(|index| format!("file-{index}.ts")).collect()),
        Some(&format!("Too many files. Maximum is {}.", GIT_REVIEW_DOCUMENT_LIMITS.max_body_batch_files))
    );
    returns_400_when_purpose_is_invalid => (document_request("background", vec!["a.ts".into()]), None);
);

mod stage_selection {
    use super::*;

    post_rejections!("stage-selection";
        returns_400_when_required_fields_are_missing => (json!({"project":"/proj"}), None);
        returns_400_for_invalid_mode => (
            json!({"project":"/proj","file":"a.ts","mode":"invalid","selection":{"lineIndices":[0]}}),
            Some("Invalid mode. Expected one of: stage, unstage.")
        );
        returns_400_for_invalid_line_indices => (
            json!({"project":"/proj","file":"a.ts","mode":"stage","selection":{"lineIndices":[0,-1]}}),
            Some("selection.lineIndices must be an array of non-negative integers.")
        );
    );
}

mod stage_hunk {
    use super::*;

    post_rejections!("stage-hunk";
        returns_400_when_required_fields_are_missing => (json!({"project":"/proj"}), None);
        returns_400_for_invalid_mode => (
            json!({"project":"/proj","file":"a.ts","mode":"invalid","hunkIndex":0}),
            Some("Invalid mode. Expected one of: stage, unstage.")
        );
        returns_400_for_invalid_hunk_index => (
            json!({"project":"/proj","file":"a.ts","mode":"stage","hunkIndex":-1}),
            Some("hunkIndex must be a non-negative integer.")
        );
    );
}

#[tokio::test]
async fn returns_400_when_project_or_commit_is_missing() {
    for input in [
        json!({}),
        json!({"project":"/proj"}),
        json!({"commit":"HEAD"}),
    ] {
        let body = rejected("revert-commit", input, None).await;
        assert_eq!(body["errorCode"], "VALIDATION_FAILED");
    }
}

#[tokio::test]
async fn returns_400_with_typed_error_when_body_is_not_valid_json() {
    for (payload, message) in [
        ("{", "Malformed JSON"),
        (
            r#"{"project":"\ud800"}"#,
            "Request body is not well-formed Unicode.",
        ),
    ] {
        let (status, body) = send(
            &invalid(),
            "commit-index",
            Method::POST,
            payload.as_bytes().to_vec(),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{message}");
        assert_eq!(
            body,
            json!({
                "success": false,
                "error": message,
                "errorCode": "VALIDATION_FAILED",
                "retryable": false,
            })
        );
    }
}

#[tokio::test]
async fn propagates_non_json_parse_errors_to_the_caller() {
    LocalSet::new()
        .run_until(assert_failed_git_body_reaches_outer_handler())
        .await;
}

async fn assert_failed_git_body_reaches_outer_handler() {
    use garcon_base::log::create_logger;
    use std::io;

    let expected: Value = garcon_js::json::from_str(include_str!(
        "../../../tests/fixtures/git-body-read-error.json"
    ))
    .unwrap();
    assert_eq!(
        expected,
        json!({"status": 500, "body": {
            "success": false, "error": "Internal server error", "errorCode": "INTERNAL_ERROR", "retryable": true,
        }})
    );

    let routes = invalid();
    let invoke = async |route: &Route, path: &str| {
        let url = Url::parse(&format!("http://localhost{path}")).unwrap();
        let response = invoke_raw_route(
            route,
            Request::post(url.as_str())
                .header(http::header::CONTENT_TYPE, "application/json")
                .body(RequestBody::new(
                    FailingBody::new(io::Error::other("Stream aborted")),
                    Default::default(),
                ))
                .unwrap(),
            url,
            HttpRouteContext::new(None, ([127, 0, 0, 1], 0).into()),
        )
        .await;
        let Err(failure) = response else {
            panic!("{path} answered with a Git error instead of propagating the failed stream");
        };
        let io_failure = failure.downcast_ref::<io::Error>().unwrap();
        assert_eq!(io_failure.to_string(), "Stream aborted");
        let response =
            crate::http_route::unhandled_route_error(&create_logger("routes"), failure.as_ref());
        let body: Value = garcon_js::json::from_slice(response.body().as_ref().unwrap()).unwrap();
        assert_eq!(
            json!({"status": response.status().as_u16(), "body": body}),
            expected,
            "{path}"
        );
    };
    for path in [
        "/api/v1/git/commit-index",
        "/api/v1/git/comparisons/snapshot",
    ] {
        invoke(&routes[path][&Method::POST], path).await;
    }
    let failure = generation::failed_body_read_for_test().await;
    assert_eq!(
        failure.downcast_ref::<io::Error>().unwrap().to_string(),
        "Stream aborted"
    );
    let response =
        crate::http_route::unhandled_route_error(&create_logger("routes"), failure.as_ref());
    let body: Value = garcon_js::json::from_slice(response.body().as_ref().unwrap()).unwrap();
    assert_eq!(
        json!({"status": response.status().as_u16(), "body": body}),
        expected
    );
}

#[test]
fn caps_the_operation_timeout_at_the_git_limit_whatever_the_idle_budget() {
    let limit = GIT_OPERATION_TIMEOUT_MS as f64;
    assert_eq!(operation_timeout_ms(1_000.0), 1_000.0);
    assert_eq!(operation_timeout_ms(limit), limit);
    assert_eq!(operation_timeout_ms(86_400_000.0), limit);
}
