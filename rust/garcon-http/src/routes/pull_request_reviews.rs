//! Ports `server/controller/routes/pull-request-reviews.ts`.

use std::rc::Rc;

use async_trait::async_trait;
use garcon_base::{
    errors::ErrorInput,
    http_body::{JsonBodyError, parse_json_body},
    http_error::{json_error, json_error_from_unknown},
};
use garcon_contract::pull_request_reviews::{
    PullRequestReviewMutationResponse, PullRequestReviewRecoveryResponse,
    PullRequestReviewRepository, PullRequestReviewRun, PullRequestReviewRunDetail,
    PullRequestReviewRunDetailResponse, PullRequestReviewRunMutationResponse,
    PullRequestReviewRunsResponse, PullRequestReviewsSnapshot,
};
use garcon_interface::resources::ExecutorResult;
use garcon_js::{Number, date_parse::date_parse, is_safe_integer, json::as_number, utf16};
use garcon_stores::pull_request_reviews::{errors::review_invalid, store::ReviewRunCursor};
use http::{Method, StatusCode};
use serde::Serialize;
use serde_json::{Map, Value};
use url::Url;

use crate::{
    compose_routes::RouteMap,
    http_route_types::{Route, RouteMetadata, RouteResult},
    json_route::json_response,
};

#[async_trait(?Send)]
pub trait PullRequestReviewRoutes {
    fn snapshot(&self) -> ExecutorResult<PullRequestReviewsSnapshot>;
    async fn connect(&self, value: &Value) -> ExecutorResult<PullRequestReviewRepository>;
    async fn update(&self, id: &str, value: &Value) -> ExecutorResult<PullRequestReviewRepository>;
    fn remove(&self, id: &str) -> ExecutorResult<()>;
    fn scan(&self, repository: Option<&str>) -> ExecutorResult<()>;
    fn runs(
        &self,
        id: &str,
        number: Number,
        cursor: Option<&ReviewRunCursor>,
    ) -> ExecutorResult<PullRequestReviewRunsResponse>;
    fn run_detail(&self, id: &str) -> ExecutorResult<PullRequestReviewRunDetail>;
    fn recovery_runs(
        &self,
        cursor: Option<&ReviewRunCursor>,
    ) -> ExecutorResult<PullRequestReviewRecoveryResponse>;
    fn review(&self, id: &str, number: Number) -> ExecutorResult<PullRequestReviewRun>;
    async fn stop_run(&self, id: &str) -> ExecutorResult<()>;
    async fn post_run(&self, id: &str) -> ExecutorResult<PullRequestReviewRun>;
    fn abandon_post(&self, id: &str) -> ExecutorResult<PullRequestReviewRun>;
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
        let route = Route::new(RouteMetadata::default(), move |request, url, _| {
            let reviews = reviews.clone();
            async move {
                let body = if matches!(action, Snapshot | Runs | Detail | Recovery) {
                    Value::Null
                } else {
                    match parse_json_body(request).await {
                        Ok(body) => body,
                        Err(JsonBodyError::Malformed(_)) => {
                            return Ok(
                                json_error("Malformed JSON", 400.0, None, None, None)?.map(Some)
                            );
                        }
                        Err(JsonBodyError::Read(error)) => {
                            return Err(error as Box<dyn std::error::Error>);
                        }
                    }
                };
                match handle(reviews.as_ref(), action, &body, &url).await {
                    Ok(response) => Ok(response),
                    Err(error) => Ok(json_error_from_unknown(
                        ErrorInput::Error(error.as_ref()),
                        None,
                        None,
                        None,
                    )?
                    .map(Some)),
                }
            }
        });
        routes
            .entry(format!("/api/v1/pull-request-reviews{path}"))
            .or_default()
            .insert(method, route);
    }
    routes
}

async fn handle(
    reviews: &dyn PullRequestReviewRoutes,
    action: Action,
    raw: &Value,
    url: &Url,
) -> RouteResult {
    use Action::*;
    let ok = StatusCode::OK;
    let mutation = || -> ExecutorResult<_> {
        Ok(PullRequestReviewMutationResponse {
            success: true,
            snapshot: reviews.snapshot()?,
        })
    };
    let result = |status, run| -> RouteResult {
        Ok(json_response(
            status,
            &PullRequestReviewRunMutationResponse {
                mutation: mutation()?,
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
            return result(ok, reviews.abandon_post(field_id(body, "runId")?)?);
        }
        Snapshot => json_response(ok, &reviews.snapshot()?)?,
        Connect | Update => {
            let body = object(raw)?;
            let (status, repository) = if matches!(action, Connect) {
                (StatusCode::CREATED, reviews.connect(raw).await?)
            } else {
                (
                    ok,
                    reviews
                        .update(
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
                    mutation: mutation()?,
                    repository,
                },
            )?
        }
        Remove => {
            reviews.remove(field_id(object(raw)?, "id")?)?;
            json_response(ok, &mutation()?)?
        }
        Scan => {
            let body = object(raw)?;
            let id = body
                .contains_key("repositoryId")
                .then(|| field_id(body, "repositoryId"))
                .transpose()?;
            reviews.scan(id)?;
            json_response(
                StatusCode::ACCEPTED,
                &serde_json::json!({ "success": true }),
            )?
        }
        Runs => {
            let id = query_id("repositoryId")?;
            let number = required_number(query("number").map(Value::String).as_ref())?;
            let cursor = page_cursor(query("cursor").as_deref())?;
            json_response(ok, &reviews.runs(&id, number, cursor.as_ref())?)?
        }
        Review => {
            let body = object(raw)?;
            return result(
                StatusCode::CREATED,
                reviews.review(
                    field_id(body, "repositoryId")?,
                    required_number(body.get("number"))?,
                )?,
            );
        }
        Detail => json_response(
            ok,
            &PullRequestReviewRunDetailResponse {
                run: reviews.run_detail(&query_id("runId")?)?,
            },
        )?,
        Recovery => json_response(
            ok,
            &reviews.recovery_runs(page_cursor(query("cursor").as_deref())?.as_ref())?,
        )?,
        Stop => {
            reviews.stop_run(field_id(object(raw)?, "runId")?).await?;
            json_response(ok, &mutation()?)?
        }
        Post => {
            return result(
                ok,
                reviews.post_run(field_id(object(raw)?, "runId")?).await?,
            );
        }
    };
    Ok(reply)
}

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
        && date_parse(&created_at).is_some()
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

#[cfg(test)]
mod tests {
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
