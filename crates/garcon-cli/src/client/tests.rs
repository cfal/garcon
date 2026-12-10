use garcon_ipc::Generation;
use serde_json::json;
use tokio_util::sync::CancellationToken;

use crate::errors::{CliErrorPhase, CliExitCode};

use super::{
    GarconClientError,
    fake_runtime::{FakeRuntime, Reply, failure},
};

#[tokio::test]
async fn reports_an_http_error_with_its_code_phase_and_exit_status() {
    let mut runtime = FakeRuntime::start().await;
    let client = runtime.client().await;
    let (result, _) = runtime
        .serve(
            [Reply::error(404, "SESSION_NOT_FOUND", "Chat not found")],
            client.list_chats(None),
        )
        .await;
    let Err(GarconClientError::Http(error)) = result else {
        panic!("expected an HTTP error, got {result:?}");
    };
    assert_eq!(error.status, 404);
    assert_eq!(error.error_code.as_deref(), Some("SESSION_NOT_FOUND"));
    assert_eq!(error.response_error.as_deref(), Some("Chat not found"));
    assert!(!error.retryable);
    assert_eq!(error.diagnostic.phase, CliErrorPhase::ChatDiscovery);
    assert_eq!(
        error.diagnostic.message,
        "Chat not found (HTTP 404, SESSION_NOT_FOUND)"
    );
    assert_eq!(error.diagnostic.exit_code, CliExitCode::InvalidArguments);
}

#[tokio::test]
async fn reports_an_http_error_without_a_body_as_a_retryable_connection_failure() {
    let mut runtime = FakeRuntime::start().await;
    let client = runtime.client().await;
    let (result, _) = runtime
        .serve([Reply::text(500, "")], client.list_chats(None))
        .await;
    let Err(GarconClientError::Http(error)) = result else {
        panic!("expected an HTTP error, got {result:?}");
    };
    assert!(error.retryable);
    assert_eq!(error.error_code, None);
    assert_eq!(
        error.diagnostic.message,
        "Garcon server returned HTTP 500 (HTTP 500)"
    );
    assert_eq!(error.diagnostic.exit_code, CliExitCode::ConnectionFailure);
}

#[tokio::test]
async fn reports_refused_authority_in_the_authentication_phase() {
    for status in [401, 403] {
        let mut runtime = FakeRuntime::start().await;
        let client = runtime.client().await;
        let (result, _) = runtime
            .serve(
                [Reply::error(status, "CLI_FORBIDDEN", "Denied")],
                client.list_chats(None),
            )
            .await;
        assert_eq!(
            failure(result),
            (
                CliErrorPhase::Authentication,
                format!("Denied (HTTP {status}, CLI_FORBIDDEN)"),
                CliExitCode::ConnectionFailure
            )
        );
    }
}

#[tokio::test]
async fn reads_retry_after_as_bounded_milliseconds() {
    for (header, expected) in [
        ("2", 2_000),
        ("0.25", 250),
        ("10", 5_000),
        ("Thu, 01 Jan 1970 00:00:00 GMT", 0),
    ] {
        let mut runtime = FakeRuntime::start().await;
        let client = runtime.client().await;
        let (result, _) = runtime
            .serve(
                [Reply::error(503, "SERVICE_BUSY", "Busy").with_header("retry-after", header)],
                client.list_chats(None),
            )
            .await;
        let Err(GarconClientError::Http(error)) = result else {
            panic!("expected an HTTP error, got {result:?}");
        };
        assert_eq!(error.retry_after_ms, Some(expected), "{header}");
    }
}

#[tokio::test]
async fn reports_an_unknown_outcome_as_a_transport_failure() {
    let mut runtime = FakeRuntime::start().await;
    let client = runtime.client().await;
    let (result, _) = runtime
        .serve(
            [Reply::error(
                502,
                "CLI_OUTCOME_UNKNOWN",
                "Delivery is unknown",
            )],
            client.list_chats(None),
        )
        .await;
    assert!(matches!(&result, Err(GarconClientError::Transport(_))));
    assert_eq!(
        failure(result),
        (
            CliErrorPhase::ChatDiscovery,
            "Delivery is unknown".into(),
            CliExitCode::ConnectionFailure
        )
    );
}

#[tokio::test]
async fn refuses_a_success_body_that_is_not_json() {
    let mut runtime = FakeRuntime::start().await;
    let client = runtime.client().await;
    let (result, _) = runtime
        .serve([Reply::text(200, "not json")], client.list_chats(None))
        .await;
    assert_eq!(
        failure(result),
        (
            CliErrorPhase::ChatDiscovery,
            "server returned invalid JSON".into(),
            CliExitCode::ConnectionFailure
        )
    );
}

#[tokio::test]
async fn reports_a_lost_response_as_unconfirmed() {
    let mut runtime = FakeRuntime::start().await;
    let client = runtime.client().await;
    let (result, requests) = runtime
        .serve([Reply::hang_up()], client.list_chats(None))
        .await;
    assert_eq!(requests.len(), 1);
    assert!(matches!(&result, Err(GarconClientError::Transport(_))));
    assert_eq!(
        failure(result),
        (
            CliErrorPhase::ChatDiscovery,
            "no confirmed response from the Garcon server".into(),
            CliExitCode::ConnectionFailure
        )
    );
}

#[tokio::test]
async fn sends_nothing_after_cancellation() {
    let mut runtime = FakeRuntime::start().await;
    let client = runtime.client().await;
    let signal = CancellationToken::new();
    signal.cancel();
    let (result, requests) = runtime.serve([], client.list_chats(Some(&signal))).await;
    assert!(requests.is_empty());
    assert!(matches!(&result, Err(GarconClientError::BeforeDispatch(_))));
    assert_eq!(
        failure(result),
        (
            CliErrorPhase::ChatDiscovery,
            "terminal interrupted".into(),
            CliExitCode::Interrupted
        )
    );
}

#[tokio::test]
async fn sends_nothing_to_a_replaced_endpoint() {
    let mut runtime = FakeRuntime::start().await;
    let mut client = runtime.client().await;
    client.generation = Generation::new_v4();
    let (result, requests) = runtime.serve([], client.list_chats(None)).await;
    assert!(requests.is_empty());
    let error = result.unwrap_err();
    assert!(error.is_generation_mismatch());
    assert!(!error.is_retryable_before_dispatch());
    assert_eq!(error.diagnostic().exit_code, CliExitCode::ConnectionFailure);
}

#[tokio::test]
async fn treats_a_changed_controller_as_a_generation_mismatch() {
    let mut runtime = FakeRuntime::start().await;
    let client = runtime.client().await;
    let (result, _) = runtime
        .serve(
            [Reply::json(
                409,
                json!({ "error": "Changed", "errorCode": "CLI_CONTROLLER_CHANGED" }),
            )],
            client.list_chats(None),
        )
        .await;
    assert!(result.unwrap_err().is_generation_mismatch());
}
