use std::any::Any;
use std::cell::Cell;
use std::error::Error;

use bytes::{Bytes, BytesMut};
use garcon_base::errors::abort_error;
use garcon_base::http_body::{fetch_header_value, parse_json_text_body};
use garcon_base::task_worker::{TaskFailure, TaskWorker};
use garcon_execution::execution_errors::server_shutting_down_error;
use garcon_interface::domain_error::DomainError;
use garcon_interface::resources::ExecutorResult;
use garcon_js::json::drop_value;
use garcon_js::trim;
use http::header::{CONTENT_LENGTH, CONTENT_TYPE, HeaderValue};
use http::{Response, StatusCode};
use http_body_util::BodyExt;
use serde::{Serialize, de::DeserializeOwned};
use serde_json::Value;
use tokio::sync::{Semaphore, SemaphorePermit};
use tokio_util::sync::CancellationToken;

use crate::http_route_types::{RouteResponse, WorkspaceWriteFence};
use crate::json_route::deserialize_request;
use crate::listener::HttpRequest;

pub type SendError = Box<dyn Error + Send + Sync>;

const JSON_MEDIA: &str = "application/json";

#[derive(Debug, Clone, Copy)]
pub struct ByteLimit {
    pub bytes: usize,
    pub exceeded: fn(usize) -> DomainError,
}

impl ByteLimit {
    fn error(self) -> DomainError {
        (self.exceeded)(self.bytes)
    }
}

#[derive(Clone, Copy)]
pub struct BodyBudget {
    pub buffered: &'static Semaphore,
    pub exhausted: fn() -> DomainError,
}

pub struct JsonBody {
    bytes: Bytes,
    json: bool,
    _reserved: Option<SemaphorePermit<'static>>,
}

impl std::fmt::Debug for JsonBody {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("JsonBody")
            .field("bytes", &self.bytes.len())
            .field("json", &self.json)
            .finish()
    }
}

impl JsonBody {
    pub fn json(bytes: impl Into<Bytes>) -> Self {
        Self {
            bytes: bytes.into(),
            json: true,
            _reserved: None,
        }
    }

    pub fn len(&self) -> usize {
        self.bytes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EncodedJson(Bytes);

impl EncodedJson {
    pub fn bytes(&self) -> &Bytes {
        &self.0
    }
}

#[derive(Debug, thiserror::Error)]
pub enum EncodeError {
    #[error("the encoded reply has {encoded} bytes; at most {limit} are allowed")]
    TooLarge { encoded: usize, limit: usize },
    #[error(transparent)]
    Serialize(#[from] serde_json::Error),
}

fn exceeds_byte_limit(length: &str, limit: usize) -> bool {
    let length = trim(length);
    if let Ok(bytes) = length.parse::<usize>()
        && (bytes.max(limit) as u64) < (1_u64 << 53)
    {
        return bytes > limit;
    }
    length
        .parse::<f64>()
        .is_ok_and(|value| value > limit as f64)
}

fn is_json_media(request: &HttpRequest) -> bool {
    fetch_header_value(request.headers(), &CONTENT_TYPE)
        .is_some_and(|media| media.to_lowercase().contains(JSON_MEDIA))
}

fn reserve(
    budget: BodyBudget,
    reserved: &mut Option<SemaphorePermit<'static>>,
    bytes: usize,
) -> Result<(), DomainError> {
    if bytes == 0 {
        return Ok(());
    }
    let permit = u32::try_from(bytes)
        .ok()
        .and_then(|bytes| budget.buffered.try_acquire_many(bytes).ok())
        .ok_or_else(budget.exhausted)?;
    match reserved {
        Some(reserved) => reserved.merge(permit),
        None => *reserved = Some(permit),
    }
    Ok(())
}

pub async fn read_bounded_body(
    request: HttpRequest,
    limit: ByteLimit,
    budget: BodyBudget,
) -> ExecutorResult<JsonBody> {
    let fence = request.extensions().get::<WorkspaceWriteFence>().cloned();
    if fetch_header_value(request.headers(), &CONTENT_LENGTH)
        .is_some_and(|length| exceeds_byte_limit(&length, limit.bytes))
    {
        return Err(limit.error().into());
    }
    let json = is_json_media(&request);
    let mut buffer = BytesMut::new();
    let mut reserved = None;
    if json {
        let mut body = request.into_body();
        while let Some(frame) = body.frame().await {
            let frame = frame.map_err(|error| -> Box<dyn Error> { error })?;
            if let Ok(data) = frame.into_data() {
                if data.len() > limit.bytes - buffer.len() {
                    return Err(limit.error().into());
                }
                reserve(budget, &mut reserved, data.len())?;
                buffer.extend_from_slice(&data);
            }
        }
    }
    if let Some(fence) = fence {
        fence.check()?;
    }
    Ok(JsonBody {
        bytes: buffer.freeze(),
        json,
        _reserved: reserved,
    })
}

pub(crate) fn bound_encoded_json(
    bytes: Bytes,
    limit: ByteLimit,
    budget: BodyBudget,
) -> ExecutorResult<JsonBody> {
    if bytes.len() > limit.bytes {
        return Err(limit.error().into());
    }
    let mut reserved = None;
    reserve(budget, &mut reserved, bytes.len())?;
    Ok(JsonBody {
        bytes,
        json: true,
        _reserved: reserved,
    })
}

pub fn decode_json_body<T: DeserializeOwned>(
    body: &JsonBody,
    code: &'static str,
) -> Result<T, SendError> {
    let value = if body.json {
        let bytes = body
            .bytes
            .strip_prefix(b"\xef\xbb\xbf")
            .unwrap_or(&body.bytes);
        parse_json_text_body(Some(JSON_MEDIA), &String::from_utf8_lossy(bytes))?
    } else {
        Value::Object(Default::default())
    };
    let request = deserialize_request(&value, code);
    drop_value(value);
    Ok(request?)
}

pub fn encode_json_bounded<T: Serialize + ?Sized>(
    value: &T,
    limit: usize,
) -> Result<EncodedJson, EncodeError> {
    let bytes = garcon_js::json::to_vec(value)?;
    if bytes.len() > limit {
        return Err(EncodeError::TooLarge {
            encoded: bytes.len(),
            limit,
        });
    }
    Ok(EncodedJson(Bytes::from(bytes)))
}

pub fn encode_failure(error: SendError, limit: ByteLimit) -> Box<dyn Error> {
    if matches!(
        error.downcast_ref::<EncodeError>(),
        Some(EncodeError::TooLarge { .. })
    ) {
        return limit.error().into();
    }
    error
}

pub fn json_bytes_response(status: StatusCode, body: EncodedJson) -> RouteResponse {
    let mut response = Response::new(Some(body.0));
    *response.status_mut() = status;
    response.headers_mut().insert(
        CONTENT_TYPE,
        HeaderValue::from_static("application/json;charset=utf-8"),
    );
    response
}

type CodecOutput = Result<Box<dyn Any + Send>, SendError>;
type CodecJob = Box<dyn FnOnce() -> CodecOutput + Send>;

pub struct JsonCodec {
    worker: TaskWorker<CodecJob, (), CodecOutput>,
    closed: Cell<bool>,
}

impl Default for JsonCodec {
    fn default() -> Self {
        Self::new()
    }
}

impl JsonCodec {
    pub fn new() -> Self {
        Self {
            worker: TaskWorker::new(
                "json-codec",
                "JSON transport",
                garcon_chats::transcript_work_busy,
                |job: CodecJob,
                 _: Vec<()>,
                 _: &CancellationToken|
                 -> Result<CodecOutput, TaskFailure> { Ok(job()) },
            ),
            closed: Cell::new(false),
        }
    }

    async fn run<T: Send + 'static>(
        &self,
        job: CodecJob,
        signal: &CancellationToken,
    ) -> Result<T, Box<dyn Error>> {
        if self.closed.get() {
            return Err(server_shutting_down_error().into());
        }
        let output = match self
            .worker
            .run_with_abort_reason(job, Vec::new(), Some(signal), abort_error)
            .await
        {
            Ok(output) => output,
            Err(_) if self.closed.get() => return Err(server_shutting_down_error().into()),
            Err(error) => return Err(error),
        };
        let value = output.map_err(|error| -> Box<dyn Error> { error })?;
        value
            .downcast::<T>()
            .map(|value| *value)
            .map_err(|_| "the JSON codec returned an unexpected value".into())
    }

    pub async fn decode<T: DeserializeOwned + Send + 'static>(
        &self,
        body: JsonBody,
        code: &'static str,
        signal: &CancellationToken,
    ) -> ExecutorResult<T> {
        self.decode_then(body, code, signal, Ok).await
    }

    pub async fn decode_then<T, U, F>(
        &self,
        body: JsonBody,
        code: &'static str,
        signal: &CancellationToken,
        finish: F,
    ) -> ExecutorResult<U>
    where
        T: DeserializeOwned,
        U: Send + 'static,
        F: FnOnce(T) -> Result<U, SendError> + Send + 'static,
    {
        self.run(
            Box::new(move || {
                let decoded = decode_json_body::<T>(&body, code);
                drop(body);
                finish(decoded?).map(|value| Box::new(value) as Box<dyn Any + Send>)
            }),
            signal,
        )
        .await
    }

    pub async fn encode<T: Serialize + Send + 'static>(
        &self,
        value: T,
        limit: ByteLimit,
        signal: &CancellationToken,
    ) -> ExecutorResult<EncodedJson> {
        self.encode_from(value, |value| value, limit, signal).await
    }

    pub async fn encode_from<I, R, F>(
        &self,
        input: I,
        build: F,
        limit: ByteLimit,
        signal: &CancellationToken,
    ) -> ExecutorResult<EncodedJson>
    where
        I: Send + 'static,
        R: Serialize,
        F: FnOnce(I) -> R + Send + 'static,
    {
        let bytes = limit.bytes;
        self.run::<EncodedJson>(
            Box::new(move || {
                let value = build(input);
                let encoded = encode_json_bounded(&value, bytes);
                drop(value);
                encoded
                    .map(|encoded| Box::new(encoded) as Box<dyn Any + Send>)
                    .map_err(|error| -> SendError { Box::new(error) })
            }),
            signal,
        )
        .await
        .map_err(|error| match error.downcast::<EncodeError>() {
            Ok(error) => encode_failure(error, limit),
            Err(error) => error,
        })
    }

    pub async fn close_and_join(&self) {
        self.closed.set(true);
        self.worker.close_and_join().await;
    }
}

#[cfg(test)]
mod tests;
