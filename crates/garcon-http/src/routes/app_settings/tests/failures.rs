use garcon_contract::error_codes::ErrorCode;
use garcon_interface::{
    domain_error::DomainError,
    errors::{AgentDeliveryOutcome, executor_disconnect::ExecutorSessionLostError},
};
use http::header::{CONTENT_TYPE, HOST};
use http_body_util::BodyExt;

use super::*;
use crate::{
    http_route::{HttpRouteOptions, HttpRouter},
    http_route_types::{AuthenticateHttpRequest, RouteFuture, RouteResponse},
    listener::{HttpRequest, panic_child},
};

const SETTINGS: &str = "/api/v1/app/settings";
const EFFECTIVE: &str = "/api/v1/app/generation/effective";
const UNEXPECTED: &str = "synthetic settings host failure";
const JSON: &str = "content-type: application/json;charset=utf-8";
const NO_STORE: &str = "cache-control: no-store";
const INTERNAL: &str = r#"{"success":false,"error":"Internal server error","errorCode":"INTERNAL_ERROR","retryable":true}"#;

#[derive(Clone, Copy)]
enum Failure {
    Refused,
    Unexpected,
    Lost,
    Lifecycle,
}

fn failure(kind: Failure) -> Box<dyn std::error::Error> {
    match kind {
        Failure::Refused => DomainError::new(
            ErrorCode::VALIDATION_FAILED,
            "synthetic settings refusal",
            422,
            false,
        )
        .into(),
        Failure::Lost => ExecutorSessionLostError::new(
            AgentDeliveryOutcome::Unknown,
            "synthetic session lost while resolving settings",
        )
        .into(),
        Failure::Unexpected | Failure::Lifecycle => std::io::Error::other(UNEXPECTED).into(),
    }
}

struct FailingHost(Failure);

#[async_trait(?Send)]
impl RemoteSettingsSource for FailingHost {
    async fn remote_settings_snapshot(&self) -> ExecutorResult<AppSettingsSnapshot> {
        Err(failure(self.0))
    }
}

#[async_trait(?Send)]
impl AppSettingsHost for FailingHost {
    fn admit_telegram_change(&self) -> WriteAdmission {
        panic!("this request does not change Telegram notifications")
    }

    async fn telegram_changes_settled(&self) {}

    async fn enable_telegram(&self, _: u64, _: &Map<String, Value>) -> ExecutorResult<()> {
        panic!("this request does not enable Telegram notifications")
    }

    async fn effective_generation_settings(
        &self,
    ) -> ExecutorResult<EffectiveGenerationSettingsWireResponse> {
        Err(failure(self.0))
    }

    async fn assert_generation_selections_supported(
        &self,
        _: &Map<String, Value>,
    ) -> ExecutorResult<()> {
        Err(failure(self.0))
    }

    async fn set_search_enabled(&self, _: bool) -> Result<(), SearchSettingsError> {
        match self.0 {
            Failure::Lifecycle => Err(SearchSettingsError::Lifecycle {
                code: "TRANSCRIPT_SEARCH_ENABLE_FAILED",
                message: "synthetic index start failure".into(),
            }),
            kind => Err(SearchSettingsError::Other(failure(kind))),
        }
    }
}

struct NoAuth;

impl AuthenticateHttpRequest for NoAuth {
    fn authenticate<'a>(
        &'a self,
        _: &'a HttpRequest,
    ) -> RouteFuture<'a, Result<ServerPrincipal, Box<RouteResponse>>> {
        panic!("auth is disabled for the settings failure fixture")
    }
}

type Reply = (StatusCode, Vec<String>, String);

async fn reply(f: &Fixture, failure: Failure, method: Method, path: &str, body: &str) -> Reply {
    let router = HttpRouter::new(
        create_app_settings_routes(f.store.clone(), Rc::new(FailingHost(failure))),
        HttpRouteOptions {
            base_path: String::new(),
            auth_disabled: true,
            compression_enabled: false,
            server_instance_id: None,
            shutting_down: Rc::new(Cell::new(false)),
        },
        Rc::new(NoAuth),
    );
    let request = Request::builder()
        .method(method)
        .uri(path)
        .header(HOST, "localhost")
        .header(CONTENT_TYPE, "application/json")
        .body(RequestBody::new(
            http_body_util::Full::new(Bytes::copy_from_slice(body.as_bytes())),
            Default::default(),
        ))
        .unwrap();
    let response = router.handle(request, ([127, 0, 0, 1], 0).into()).await;
    let status = response.status();
    let mut headers: Vec<String> = response
        .headers()
        .iter()
        .map(|(name, value)| format!("{name}: {}", value.to_str().unwrap()))
        .collect();
    headers.sort();
    let body = response.into_body().collect().await.unwrap().to_bytes();
    (status, headers, String::from_utf8(body.to_vec()).unwrap())
}

async fn settings_failures(f: &Fixture) -> Vec<Reply> {
    let mut replies = Vec::new();
    for (failure, method, path, body) in [
        (Failure::Refused, Method::GET, SETTINGS, ""),
        (Failure::Unexpected, Method::GET, SETTINGS, ""),
        (Failure::Unexpected, Method::GET, EFFECTIVE, ""),
        (Failure::Lost, Method::GET, EFFECTIVE, ""),
        (
            Failure::Unexpected,
            Method::PUT,
            SETTINGS,
            r#"{"features":{"transcriptSearch":{"enabled":"yes"}}}"#,
        ),
        (
            Failure::Unexpected,
            Method::PUT,
            SETTINGS,
            r#"{"ui":{"appIdentity":{"title":"   "}}}"#,
        ),
        (
            Failure::Lifecycle,
            Method::PUT,
            SETTINGS,
            r#"{"features":{"transcriptSearch":{"enabled":true}}}"#,
        ),
        (
            Failure::Unexpected,
            Method::PUT,
            SETTINGS,
            r#"{"ui":{"appIdentity":{"title":"Synthetic"}}}"#,
        ),
        (
            Failure::Refused,
            Method::PUT,
            SETTINGS,
            r#"{"ui":{"appIdentity":{"title":"Synthetic"}}}"#,
        ),
    ] {
        replies.push(reply(f, failure, method, path, body).await);
    }
    replies
}

fn refusal(message: &str, code: &str) -> String {
    format!(r#"{{"success":false,"error":"{message}","errorCode":"{code}","retryable":false}}"#)
}

#[tokio::test]
async fn settings_failures_keep_their_reply_bytes_status_and_headers() {
    let f = Fixture::new().await;
    let json = || vec![JSON.to_owned()];
    let never_stored = || vec![NO_STORE.to_owned(), JSON.to_owned()];
    let expected = [
        (
            StatusCode::UNPROCESSABLE_ENTITY,
            json(),
            refusal("synthetic settings refusal", "VALIDATION_FAILED"),
        ),
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            json(),
            INTERNAL.to_owned(),
        ),
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            never_stored(),
            INTERNAL.to_owned(),
        ),
        (
            StatusCode::SERVICE_UNAVAILABLE,
            never_stored(),
            refusal(
                "synthetic session lost while resolving settings",
                "OUTCOME_UNKNOWN",
            ),
        ),
        (
            StatusCode::BAD_REQUEST,
            json(),
            refusal(
                "features.transcriptSearch.enabled must be a boolean",
                "INVALID_REMOTE_SETTINGS",
            ),
        ),
        (
            StatusCode::BAD_REQUEST,
            json(),
            refusal("Title is required.", "title_required"),
        ),
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            json(),
            refusal(
                "synthetic index start failure",
                "TRANSCRIPT_SEARCH_ENABLE_FAILED",
            ),
        ),
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            json(),
            INTERNAL.to_owned(),
        ),
        (
            StatusCode::UNPROCESSABLE_ENTITY,
            json(),
            refusal("synthetic settings refusal", "VALIDATION_FAILED"),
        ),
    ];
    let replies = settings_failures(&f).await;
    assert_eq!(replies.len(), expected.len());
    for ((status, headers, body), (expected_status, expected_headers, expected_body)) in
        replies.into_iter().zip(expected)
    {
        assert_eq!(status, expected_status, "{body}");
        assert_eq!(headers, expected_headers, "{body}");
        assert_eq!(body, expected_body);
    }
    assert!(!f.root.path().join("project-settings.json").exists());
}

#[test]
fn settings_failures_report_only_the_unexpected_ones() {
    if let Some(stderr) = panic_child::stderr_of(
        "routes::app_settings::tests::failures::settings_failures_report_only_the_unexpected_ones",
    ) {
        let unexpected = format!("[http:error] Unhandled route error: {UNEXPECTED}");
        assert_eq!(stderr.matches(&unexpected).count(), 3, "{stderr}");
        assert_eq!(
            stderr.matches("Unhandled route error").count(),
            3,
            "{stderr}"
        );
        return;
    }
    panic_child::run_local(async {
        let f = Fixture::new().await;
        settings_failures(&f).await;
    });
}
