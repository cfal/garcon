use std::rc::Rc;

use async_trait::async_trait;
use garcon_base::errors::{abort_error, is_abort_error};
use garcon_contract::pull_request_reviews::{
    PullRequestReviewMutationResponse, PullRequestReviewRecoveryResponse,
    PullRequestReviewRepository, PullRequestReviewRun, PullRequestReviewRunDetail,
    PullRequestReviewRunDetailResponse, PullRequestReviewRunMutationResponse,
    PullRequestReviewRunsResponse, PullRequestReviewsSnapshot,
};
use garcon_interface::resources::ExecutorResult;
use garcon_js::{Number, is_safe_integer, json::as_number, parse_iso_timestamp, utf16};
use garcon_stores::pull_request_reviews::{errors::review_invalid, store::ReviewRunCursor};
use http::{Method, StatusCode};
use serde::Serialize;
use serde_json::{Map, Value};
use tokio_util::sync::CancellationToken;
use url::Url;

use crate::{
    compose_routes::RouteMap,
    http_route_types::{HttpRouteContext, Route, RouteMetadata, RouteResult, ServerPrincipal},
    json_route::{json_response, read_json_body, unknown_error_response},
};

fn object(raw: &Value) -> ExecutorResult<&Map<String, Value>> {
    raw.as_object()
        .ok_or_else(|| review_invalid("A JSON object is required").into())
}

fn field_id<'a>(object: &'a Map<String, Value>, field: &str) -> ExecutorResult<&'a str> {
    required_id(object.get(field).and_then(Value::as_str), field)
}

fn required_id<'a>(value: Option<&'a str>, field: &str) -> ExecutorResult<&'a str> {
    value
        .filter(|id| !id.is_empty() && utf16::len(id) <= 128)
        .ok_or_else(|| review_invalid(format!("{field} is required")).into())
}

fn required_number(value: Option<&Value>) -> ExecutorResult<Number> {
    let number = match value {
        Some(Value::String(text))
            if text
                .as_bytes()
                .first()
                .is_some_and(|byte| matches!(byte, b'1'..=b'9'))
                && text.len() <= 16
                && text.bytes().all(|byte| byte.is_ascii_digit()) =>
        {
            text.parse::<f64>().ok()
        }
        Some(value) => as_number(value),
        None => None,
    };
    number
        .filter(|&number| is_safe_integer(number) && number > 0.0)
        .map(Number)
        .ok_or_else(|| review_invalid("number is required").into())
}

fn page_cursor(value: Option<&str>) -> ExecutorResult<Option<ReviewRunCursor>> {
    let Some(value) = value else {
        return Ok(None);
    };
    let invalid = || review_invalid("cursor is invalid");
    if utf16::len(value) <= 512
        && let Ok((created_at, sequence)) = garcon_js::json::from_str::<(String, Number)>(value)
        && utf16::len(&created_at) <= 32
        && parse_iso_timestamp(&created_at).is_some()
        && is_safe_integer(sequence.0)
        && sequence.0 > 0.0
    {
        return Ok(Some(ReviewRunCursor {
            created_at,
            sequence: sequence.0 as i64,
        }));
    }
    Err(invalid().into())
}

#[derive(Clone)]
pub struct ReviewRequest {
    signal: CancellationToken,
    context: Rc<HttpRouteContext>,
    mutation: bool,
}

impl ReviewRequest {
    pub(super) fn browser(
        context: HttpRouteContext,
        signal: CancellationToken,
        mutation: bool,
    ) -> Option<Self> {
        context.browser_principal()?;
        Some(Self {
            signal,
            context: Rc::new(context),
            mutation,
        })
    }

    pub fn signal(&self) -> &CancellationToken {
        &self.signal
    }

    pub fn browser_actor(&self) -> ExecutorResult<String> {
        match self.context.browser_principal() {
            Some(ServerPrincipal::Local) => Ok("browser:local".into()),
            Some(ServerPrincipal::Authenticated { owner_key, .. }) => {
                Ok(format!("account:{owner_key}"))
            }
            _ => Err(review_invalid("A browser session is required.").into()),
        }
    }

    pub fn browser_username(&self) -> Option<&str> {
        match self.context.browser_principal() {
            Some(ServerPrincipal::Authenticated { username, .. }) => Some(username),
            _ => None,
        }
    }

    pub fn assert_current(&self) -> ExecutorResult<()> {
        if self.signal.is_cancelled() {
            return Err(abort_error());
        }
        self.context.assert_current()?;
        if self.mutation {
            self.context.assert_workspace_write()?;
        }
        Ok(())
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn testing() -> Self {
        Self {
            signal: CancellationToken::new(),
            context: Rc::new(HttpRouteContext::new(
                Some(crate::http_route_types::ServerPrincipal::Local),
                ([127, 0, 0, 1], 0).into(),
            )),
            mutation: true,
        }
    }
}

pub type ReviewReadback<T> = (T, PullRequestReviewsSnapshot);

#[async_trait(?Send)]
pub trait PullRequestReviewRoutes {
    async fn snapshot(&self, request: &ReviewRequest)
    -> ExecutorResult<PullRequestReviewsSnapshot>;
    async fn connect(
        &self,
        request: &ReviewRequest,
        value: &Value,
    ) -> ExecutorResult<ReviewReadback<PullRequestReviewRepository>>;
    async fn update(
        &self,
        request: &ReviewRequest,
        id: &str,
        value: &Value,
    ) -> ExecutorResult<ReviewReadback<PullRequestReviewRepository>>;
    async fn remove(
        &self,
        request: &ReviewRequest,
        id: &str,
    ) -> ExecutorResult<PullRequestReviewsSnapshot>;
    async fn scan(&self, request: &ReviewRequest, repository: Option<&str>) -> ExecutorResult<()>;
    async fn runs(
        &self,
        request: &ReviewRequest,
        id: &str,
        number: Number,
        cursor: Option<&ReviewRunCursor>,
    ) -> ExecutorResult<PullRequestReviewRunsResponse>;
    async fn run_detail(
        &self,
        request: &ReviewRequest,
        id: &str,
    ) -> ExecutorResult<PullRequestReviewRunDetail>;
    async fn recovery_runs(
        &self,
        request: &ReviewRequest,
        cursor: Option<&ReviewRunCursor>,
    ) -> ExecutorResult<PullRequestReviewRecoveryResponse>;
    async fn review(
        &self,
        request: &ReviewRequest,
        id: &str,
        number: Number,
    ) -> ExecutorResult<ReviewReadback<PullRequestReviewRun>>;
    async fn stop_run(
        &self,
        request: &ReviewRequest,
        id: &str,
    ) -> ExecutorResult<PullRequestReviewsSnapshot>;
    async fn post_run(
        &self,
        request: &ReviewRequest,
        id: &str,
    ) -> ExecutorResult<ReviewReadback<PullRequestReviewRun>>;
    async fn abandon_post(
        &self,
        request: &ReviewRequest,
        id: &str,
    ) -> ExecutorResult<ReviewReadback<PullRequestReviewRun>>;
}

#[derive(Clone, Copy)]
enum Action {
    Abandon,
    Snapshot,
    Connect,
    Update,
    Remove,
    Scan,
    Runs,
    Review,
    Detail,
    Recovery,
    Stop,
    Post,
}

pub fn create_pull_request_review_routes(
    reviews: Rc<dyn PullRequestReviewRoutes>,
) -> RouteMap<Route> {
    use Action::*;
    let mut routes = RouteMap::new();
    for (path, method, action) in [
        ("/runs/abandon", Method::POST, Abandon),
        ("", Method::GET, Snapshot),
        ("/repositories", Method::POST, Connect),
        ("/repositories", Method::PUT, Update),
        ("/repositories", Method::DELETE, Remove),
        ("/scan", Method::POST, Scan),
        ("/runs", Method::GET, Runs),
        ("/runs", Method::POST, Review),
        ("/runs/detail", Method::GET, Detail),
        ("/runs/recovery", Method::GET, Recovery),
        ("/runs/stop", Method::POST, Stop),
        ("/runs/post", Method::POST, Post),
    ] {
        let reviews = reviews.clone();
        let mutation = !matches!(action, Snapshot | Runs | Detail | Recovery);
        let route = Route::new(RouteMetadata::default(), move |request, url, context| {
            let reviews = reviews.clone();
            async move {
                let access = ReviewRequest {
                    signal: request.body().cancellation().clone(),
                    context: Rc::new(context),
                    mutation,
                };
                let body = if mutation {
                    tokio::select! {
                        biased;
                        () = access.signal.cancelled() => return cancelled_response(),
                        result = read_json_body(request) => result?,
                    }
                } else {
                    Value::Null
                };
                match handle(reviews.as_ref(), &access, action, &body, &url).await {
                    Ok(response) => Ok(response),
                    Err(error) if is_abort_error(error.as_ref()) => cancelled_response(),
                    Err(error) => unknown_error_response(error.as_ref()),
                }
            }
        });
        let route = if mutation {
            route.workspace_mutation()
        } else {
            route
        };
        routes
            .entry(format!("/api/v1/pull-request-reviews{path}"))
            .or_default()
            .insert(method, route);
    }
    routes
}

fn cancelled_response() -> RouteResult {
    Ok(crate::http_route::response(
        StatusCode::from_u16(499)?,
        None,
    ))
}

async fn handle(
    reviews: &dyn PullRequestReviewRoutes,
    request: &ReviewRequest,
    action: Action,
    raw: &Value,
    url: &Url,
) -> RouteResult {
    use Action::*;
    let ok = StatusCode::OK;
    let mutation = |snapshot| PullRequestReviewMutationResponse {
        success: true,
        snapshot,
    };
    let result = |status, (run, snapshot)| -> RouteResult {
        Ok(json_response(
            status,
            &PullRequestReviewRunMutationResponse {
                mutation: mutation(snapshot),
                run,
            },
        )?)
    };
    let query = |name: &str| {
        url.query_pairs()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.into_owned())
    };
    let query_id = |name| required_id(query(name).as_deref(), name).map(str::to_owned);
    let reply = match action {
        Abandon => {
            let body = object(raw)?;
            if body.get("confirm").and_then(Value::as_bool) != Some(true) {
                return Err(
                    review_invalid("Abandoning an unresolved post requires confirmation.").into(),
                );
            }
            return result(
                ok,
                reviews
                    .abandon_post(request, field_id(body, "runId")?)
                    .await?,
            );
        }
        Snapshot => json_response(ok, &reviews.snapshot(request).await?)?,
        Connect | Update => {
            let body = object(raw)?;
            let (status, (repository, snapshot)) = if matches!(action, Connect) {
                (StatusCode::CREATED, reviews.connect(request, raw).await?)
            } else {
                (
                    ok,
                    reviews
                        .update(
                            request,
                            field_id(body, "id")?,
                            body.get("repository").unwrap_or(&Value::Null),
                        )
                        .await?,
                )
            };
            #[derive(Serialize)]
            struct Reply {
                #[serde(flatten)]
                mutation: PullRequestReviewMutationResponse,
                repository: PullRequestReviewRepository,
            }
            json_response(
                status,
                &Reply {
                    mutation: mutation(snapshot),
                    repository,
                },
            )?
        }
        Remove => {
            let snapshot = reviews
                .remove(request, field_id(object(raw)?, "id")?)
                .await?;
            json_response(ok, &mutation(snapshot))?
        }
        Scan => {
            let body = object(raw)?;
            let id = body
                .contains_key("repositoryId")
                .then(|| field_id(body, "repositoryId"))
                .transpose()?;
            reviews.scan(request, id).await?;
            json_response(
                StatusCode::ACCEPTED,
                &serde_json::json!({ "success": true }),
            )?
        }
        Runs => {
            let id = query_id("repositoryId")?;
            let number = required_number(query("number").map(Value::String).as_ref())?;
            let cursor = page_cursor(query("cursor").as_deref())?;
            json_response(
                ok,
                &reviews.runs(request, &id, number, cursor.as_ref()).await?,
            )?
        }
        Review => {
            let body = object(raw)?;
            return result(
                StatusCode::CREATED,
                reviews
                    .review(
                        request,
                        field_id(body, "repositoryId")?,
                        required_number(body.get("number"))?,
                    )
                    .await?,
            );
        }
        Detail => json_response(
            ok,
            &PullRequestReviewRunDetailResponse {
                run: reviews.run_detail(request, &query_id("runId")?).await?,
            },
        )?,
        Recovery => json_response(
            ok,
            &reviews
                .recovery_runs(request, page_cursor(query("cursor").as_deref())?.as_ref())
                .await?,
        )?,
        Stop => {
            let snapshot = reviews
                .stop_run(request, field_id(object(raw)?, "runId")?)
                .await?;
            json_response(ok, &mutation(snapshot))?
        }
        Post => {
            return result(
                ok,
                reviews
                    .post_run(request, field_id(object(raw)?, "runId")?)
                    .await?,
            );
        }
    };
    Ok(reply)
}

#[cfg(test)]
mod parsing_tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn requires_a_canonical_positive_safe_integer() {
        for value in [json!(1), json!("1"), json!(9007199254740991u64)] {
            assert!(required_number(Some(&value)).is_ok());
        }
        for value in [
            json!("01"),
            json!(" 1"),
            json!(0),
            json!(1.5),
            json!(9007199254740992u64),
        ] {
            assert_eq!(
                required_number(Some(&value)).unwrap_err().to_string(),
                "number is required"
            );
        }
    }

    #[test]
    fn accepts_only_a_dated_cursor_with_a_positive_sequence() {
        let at = "2026-01-01T00:00:00.000Z";
        let valid = format!(r#"["{at}",2]"#);
        let cursor = page_cursor(Some(&valid)).unwrap().unwrap();
        assert_eq!(cursor.created_at, at);
        assert_eq!(cursor.sequence, 2);
        for invalid in [
            r#"["invalid",1]"#,
            r#"["2026-01-01",0]"#,
            r#"["2026-01-01","1"]"#,
        ] {
            assert!(page_cursor(Some(invalid)).is_err());
        }
    }
}
