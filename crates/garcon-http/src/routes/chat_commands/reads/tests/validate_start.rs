use garcon_base::errors::abort_error_with_message;
use garcon_interface::errors::executor_disconnect::ExecutorSessionLostError;
use garcon_interface::errors::{AgentCallError, AgentDeliveryOutcome};

use super::*;

fn url(path: &str) -> Url {
    let mut url = Url::parse("http://localhost/api/v1/chats/validate-start").unwrap();
    url.query_pairs_mut().append_pair("path", path);
    url
}

fn json_body(reply: http::Response<Option<bytes::Bytes>>) -> Value {
    garcon_js::json::from_slice(reply.body().as_ref().unwrap()).unwrap()
}

#[tokio::test]
async fn forwards_the_request_signal_to_project_and_git_validation() {
    let workspace = tempfile::tempdir().unwrap();
    let registry = ChatRegistry::open(workspace.path()).await.unwrap();
    let request_url = url("/synthetic project ");
    let signal = CancellationToken::new();
    let (entered, wait) = oneshot::channel();
    let inspect = validate_start_path(
        &registry,
        &request_url,
        &signal,
        |executor, req, options| async move {
            assert_eq!(executor, "local");
            assert_eq!(req.project_path, "/synthetic project ");
            assert_eq!(req.include_git_repository, Some(true));
            let signal = options.signal.unwrap();
            assert!(!signal.is_cancelled());
            entered.send(()).unwrap();
            signal.cancelled().await;
            Err(abort_error_with_message("Aborted inspection").into())
        },
    );
    let cancel = async {
        wait.await.unwrap();
        signal.cancel();
    };
    let (reply, ()) = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        tokio::join!(inspect, cancel)
    })
    .await
    .unwrap();
    let reply = reply.unwrap();
    assert_eq!(reply.status(), 499);
    assert!(reply.body().is_none());
}

#[tokio::test]
async fn preserves_invalid_and_offline_executor_http_errors() {
    let workspace = tempfile::tempdir().unwrap();
    let registry = ChatRegistry::open(workspace.path()).await.unwrap();
    let mut request_url = url("/project");
    request_url
        .query_pairs_mut()
        .append_pair("executorId", "invalid");
    let signal = CancellationToken::new();
    let reply = validate_start_path(&registry, &request_url, &signal, |_, _, _| async {
        panic!("an invalid executor selection must not dispatch inspection");
    })
    .await
    .unwrap();
    assert_eq!(reply.status(), 400);
    assert_eq!(json_body(reply)["error"], "Invalid executor ID");

    let reply = validate_start_path(
        &registry,
        &url("/project"),
        &signal,
        |executor, _, _| async move {
            assert_eq!(executor, "local");
            Err(ExecutorSessionLostError::new(
                AgentDeliveryOutcome::NotDispatched,
                "Executor offline",
            )
            .into())
        },
    )
    .await
    .unwrap();
    assert_eq!(reply.status(), 503);
    let body = json_body(reply);
    assert_eq!(body["errorCode"], "UNAVAILABLE");
    assert_eq!(body["error"], "Executor offline");
}

#[tokio::test]
async fn returns_permission_denied_for_inaccessible_directories() {
    let workspace = tempfile::tempdir().unwrap();
    let registry = ChatRegistry::open(workspace.path()).await.unwrap();
    let reply = validate_start_path(
        &registry,
        &url("/project"),
        &CancellationToken::new(),
        |_, _, _| async {
            Ok(ExecutionProjectInspectResponse {
                resolution: ProjectResolution::Unavailable {
                    reason: ProjectUnavailableReason::PermissionDenied,
                },
                is_git_repository: None,
            })
        },
    )
    .await
    .unwrap();
    assert_eq!(reply.status(), 200);
    assert_eq!(
        json_body(reply),
        json!({
            "success":false,"valid":false,"error":"Permission denied","errorCode":"permission_denied","retryable":false,
        })
    );
}

#[tokio::test]
async fn reports_an_executor_failure_as_unavailable_not_a_missing_project() {
    let workspace = tempfile::tempdir().unwrap();
    let registry = ChatRegistry::open(workspace.path()).await.unwrap();
    let reply = validate_start_path(
        &registry,
        &url("/worker/project"),
        &CancellationToken::new(),
        |_, _, _| async {
            Err(AgentCallError::new(AgentDeliveryOutcome::NotDispatched, "Executor offline").into())
        },
    )
    .await
    .unwrap();
    assert_eq!(reply.status(), 503);
    assert_eq!(json_body(reply)["errorCode"], "UNAVAILABLE");
}
