use std::borrow::Cow;

use bytes::Bytes;
use garcon_base::http_body::{MalformedJsonError, fetch_header_value, parse_json_body};
use garcon_interface::resources::ExecutorResult;
use garcon_js::json::{MAX_JSON_DEPTH, Opaque, drop_value};
use http::{
    Request,
    header::{HOST, IF_NONE_MATCH},
};
use serde::de::DeserializeOwned;
use serde_json::Value;
use tokio_util::sync::CancellationToken;
use url::{Url, form_urlencoded};

use crate::{
    http_route_types::WorkspaceWriteFence,
    json_codec::{BodyBudget, ByteLimit, JsonBody, bound_encoded_json, read_bounded_body},
    json_route::{InvalidRequestBody, body_result, deserialize_request, nests_deeper_than},
    listener::HttpRequest,
};

pub struct RouteRequest {
    source: RouteSource,
    writes: Option<WorkspaceWriteFence>,
}

enum RouteSource {
    Http { request: Box<HttpRequest>, url: Url },
    Forwarded(ForwardedCall),
}

pub(crate) struct ForwardedCall {
    pub(crate) path: String,
    pub(crate) query: Vec<[String; 2]>,
    pub(crate) body: Opaque,
    pub(crate) signal: CancellationToken,
}

impl RouteRequest {
    pub(crate) fn http(request: HttpRequest, url: Url) -> Self {
        Self {
            source: RouteSource::Http {
                request: Box::new(request),
                url,
            },
            writes: None,
        }
    }

    pub(crate) fn forwarded(call: ForwardedCall) -> Self {
        Self {
            source: RouteSource::Forwarded(call),
            writes: None,
        }
    }

    pub(crate) fn with_workspace_writes(mut self, writes: WorkspaceWriteFence) -> Self {
        self.writes = Some(writes);
        self
    }

    pub fn path(&self) -> &str {
        match &self.source {
            RouteSource::Http { url, .. } => url.path(),
            RouteSource::Forwarded(call) => &call.path,
        }
    }

    pub fn addressed_path(&self) -> &str {
        match &self.source {
            RouteSource::Http { request, .. } => request.uri().path(),
            RouteSource::Forwarded(call) => &call.path,
        }
    }

    pub fn query_pairs(&self) -> QueryPairs<'_> {
        QueryPairs(match &self.source {
            RouteSource::Http { url, .. } => QuerySource::Url(url.query_pairs()),
            RouteSource::Forwarded(call) => QuerySource::Pairs(call.query.iter()),
        })
    }

    pub fn if_none_match(&self) -> Option<String> {
        match &self.source {
            RouteSource::Http { request, .. } => {
                fetch_header_value(request.headers(), &IF_NONE_MATCH)
            }
            RouteSource::Forwarded(_) => None,
        }
    }

    pub fn public_origin(&self) -> Option<(&Url, Option<String>)> {
        match &self.source {
            RouteSource::Http { request, url } => Some((url, public_host(request))),
            RouteSource::Forwarded(_) => None,
        }
    }

    pub fn cancellation(&self) -> &CancellationToken {
        match &self.source {
            RouteSource::Http { request, .. } => request.body().cancellation(),
            RouteSource::Forwarded(call) => &call.signal,
        }
    }

    pub fn disable_idle_timeout(&self) {
        if let RouteSource::Http { request, .. } = &self.source {
            request.body().disable_idle_timeout();
        }
    }

    pub fn idle_timeout_disabler(&self) -> impl FnOnce() + use<> {
        let disabler = match &self.source {
            RouteSource::Http { request, .. } => Some(request.body().idle_timeout_disabler()),
            RouteSource::Forwarded(_) => None,
        };
        move || {
            if let Some(disable) = disabler {
                disable();
            }
        }
    }

    pub async fn read_json_body(&mut self) -> ExecutorResult<Value> {
        let body = match &mut self.source {
            RouteSource::Http { request, .. } => {
                let headers = request.headers().clone();
                let mut read = Request::new(request.body_mut());
                *read.headers_mut() = headers;
                body_result(parse_json_body(read).await)?
            }
            RouteSource::Forwarded(call) => call.read_json_body()?,
        };
        if let Some(writes) = &self.writes {
            writes.check()?;
        }
        Ok(body)
    }

    pub async fn read_json_request<T: DeserializeOwned>(
        &mut self,
        code: &'static str,
    ) -> ExecutorResult<T> {
        Ok(self.read_json_input(code).await??)
    }

    pub(crate) async fn read_json_input<T: DeserializeOwned>(
        &mut self,
        code: &'static str,
    ) -> ExecutorResult<Result<T, InvalidRequestBody>> {
        let body = self.read_json_body().await?;
        let request = deserialize_request(&body, code);
        drop_value(body);
        Ok(request)
    }

    pub(crate) async fn read_bounded_body(
        self,
        limit: ByteLimit,
        budget: BodyBudget,
    ) -> ExecutorResult<JsonBody> {
        let Self { source, writes } = self;
        let body = match source {
            RouteSource::Http { request, .. } => read_bounded_body(*request, limit, budget).await?,
            RouteSource::Forwarded(call) => call.read_encoded_body(limit, budget)?,
        };
        if let Some(writes) = &writes {
            writes.check()?;
        }
        Ok(body)
    }

    pub(crate) fn raw_body(&mut self) -> RawBody<'_> {
        match &mut self.source {
            RouteSource::Http { request, .. } => RawBody::Http(request),
            RouteSource::Forwarded(call) => RawBody::Forwarded(call),
        }
    }
}

pub(crate) enum RawBody<'a> {
    Http(&'a mut HttpRequest),
    Forwarded(&'a mut ForwardedCall),
}

impl ForwardedCall {
    pub(crate) fn read_json_body(&mut self) -> ExecutorResult<Value> {
        let body = std::mem::take(&mut self.body).into_value();
        if nests_deeper_than(&body, MAX_JSON_DEPTH) {
            drop_value(body);
            return Err(MalformedJsonError::Syntax.into());
        }
        Ok(match body {
            Value::Null => Value::Object(Default::default()),
            body => body,
        })
    }

    fn read_encoded_body(self, limit: ByteLimit, budget: BodyBudget) -> ExecutorResult<JsonBody> {
        let bytes = if self.body.is_null() {
            Bytes::new()
        } else {
            Bytes::from(garcon_js::json::to_vec(&self.body)?)
        };
        bound_encoded_json(bytes, limit, budget)
    }
}

fn public_host(request: &HttpRequest) -> Option<String> {
    if request.uri().scheme().is_some() {
        return None;
    }
    fetch_header_value(request.headers(), &HOST)
}

pub struct QueryPairs<'a>(QuerySource<'a>);

enum QuerySource<'a> {
    Url(form_urlencoded::Parse<'a>),
    Pairs(std::slice::Iter<'a, [String; 2]>),
}

impl<'a> Iterator for QueryPairs<'a> {
    type Item = (Cow<'a, str>, Cow<'a, str>);

    fn next(&mut self) -> Option<Self::Item> {
        match &mut self.0 {
            QuerySource::Url(pairs) => pairs.next(),
            QuerySource::Pairs(pairs) => pairs
                .next()
                .map(|[name, value]| (Cow::Borrowed(name.as_str()), Cow::Borrowed(value.as_str()))),
        }
    }
}
