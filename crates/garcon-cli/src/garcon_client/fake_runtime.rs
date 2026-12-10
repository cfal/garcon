//! A fake Garcon runtime for unit tests: a private CLI endpoint in a temporary
//! config root that answers each HTTP request from a test-supplied handler, so
//! `GarconClient` runs over its real IPC and HTTP transport.

use std::{cell::RefCell, collections::VecDeque, future::Future};

use bytes::Bytes;
use garcon_contract::server_runtime::CLI_SERVER_INSTANCE_HEADER;
use garcon_ipc::{Endpoint, Listener, RuntimeKind};
use http::{Method, Request, Response, StatusCode};
use http_body_util::{BodyExt, Full};
use hyper::{body::Incoming, server::conn::http1, service::service_fn};
use hyper_util::rt::TokioIo;
use serde_json::{Value, json};

use crate::{
    discovery::RuntimeConnection,
    errors::{CliErrorPhase, CliExitCode},
};

use super::{GarconClient, GarconClientError};

pub(crate) const INSTANCE_ID: &str = "instance-1";
pub(crate) const CHAT_ID: &str = "1785337200123456";
pub(crate) const TIMESTAMP: &str = "2026-08-04T12:00:00.000Z";

/// One request as the fake runtime received it.
#[derive(Debug)]
pub(crate) struct Recorded {
    pub(crate) method: Method,
    pub(crate) target: String,
    pub(crate) instance: Option<String>,
    pub(crate) body: Value,
}

impl Recorded {
    pub(crate) fn path(&self) -> &str {
        self.target
            .split_once('?')
            .map_or(self.target.as_str(), |(path, _)| path)
    }

    /// The query parameters in request order.
    pub(crate) fn query(&self) -> Vec<(String, String)> {
        let query = self.target.split_once('?').map_or("", |(_, query)| query);
        url::form_urlencoded::parse(query.as_bytes())
            .into_owned()
            .collect()
    }

    pub(crate) fn param(&self, name: &str) -> Option<String> {
        self.query()
            .into_iter()
            .find_map(|(key, value)| (key == name).then_some(value))
    }
}

/// The fake runtime's answer to one request.
pub(crate) struct Reply {
    status: u16,
    headers: Vec<(&'static str, String)>,
    body: Option<String>,
}

impl Reply {
    pub(crate) fn json(status: u16, body: Value) -> Self {
        Self {
            status,
            headers: Vec::new(),
            body: Some(body.to_string()),
        }
    }

    pub(crate) fn ok(body: Value) -> Self {
        Self::json(200, body)
    }

    /// A JSON error as the controller writes it.
    pub(crate) fn error(status: u16, code: &str, message: &str) -> Self {
        Self::json(status, json!({ "error": message, "errorCode": code }))
    }

    /// A reply whose body is not JSON.
    pub(crate) fn text(status: u16, body: &str) -> Self {
        Self {
            status,
            headers: Vec::new(),
            body: Some(body.to_owned()),
        }
    }

    /// Closes the connection after reading the request, without a response.
    pub(crate) fn hang_up() -> Self {
        Self {
            status: 0,
            headers: Vec::new(),
            body: None,
        }
    }

    pub(crate) fn with_header(mut self, name: &'static str, value: &str) -> Self {
        self.headers.push((name, value.to_owned()));
        self
    }
}

pub(crate) struct FakeRuntime {
    root: tempfile::TempDir,
    listener: Listener,
}

impl FakeRuntime {
    pub(crate) async fn start() -> Self {
        let root = tempfile::tempdir().expect("temporary config root");
        let endpoint = Endpoint::resolve(root.path(), RuntimeKind::Controller)
            .await
            .expect("fake runtime endpoint");
        let listener = endpoint.listen().await.expect("fake runtime listener");
        Self { root, listener }
    }

    /// A client pinned to this runtime's endpoint generation and instance.
    pub(crate) async fn client(&self) -> GarconClient {
        GarconClient::new(RuntimeConnection {
            endpoint: Endpoint::resolve(self.root.path(), RuntimeKind::Controller)
                .await
                .expect("fake runtime endpoint"),
            generation: self.listener.generation(),
            instance_id: INSTANCE_ID.into(),
            default_executor_id: "local".into(),
            workspace_name: None,
        })
    }

    /// Answers requests in order from `replies` while `operation` runs, and
    /// fails the test on a request beyond the last reply.
    pub(crate) async fn serve<T>(
        &mut self,
        replies: impl IntoIterator<Item = Reply>,
        operation: impl Future<Output = T>,
    ) -> (T, Vec<Recorded>) {
        let replies = RefCell::new(replies.into_iter().collect::<VecDeque<_>>());
        self.serve_with(
            |request| {
                replies.borrow_mut().pop_front().unwrap_or_else(|| {
                    panic!("unexpected request {} {}", request.method, request.target)
                })
            },
            operation,
        )
        .await
    }

    /// Answers each request with `handler` while `operation` runs.
    pub(crate) async fn serve_with<T>(
        &mut self,
        handler: impl FnMut(&Recorded) -> Reply,
        operation: impl Future<Output = T>,
    ) -> (T, Vec<Recorded>) {
        let handler = RefCell::new(handler);
        let recorded = RefCell::new(Vec::new());
        let listener = &mut self.listener;
        let server = async {
            while let Ok(stream) = listener.accept().await {
                let service = service_fn(|request| answer(request, &handler, &recorded));
                let _ = http1::Builder::new()
                    .serve_connection(TokioIo::new(stream), service)
                    .await;
            }
        };
        tokio::select! {
            result = operation => (result, recorded.into_inner()),
            () = server => panic!("the fake runtime stopped accepting connections"),
        }
    }
}

async fn answer(
    request: Request<Incoming>,
    handler: &RefCell<impl FnMut(&Recorded) -> Reply>,
    recorded: &RefCell<Vec<Recorded>>,
) -> Result<Response<Full<Bytes>>, Box<dyn std::error::Error + Send + Sync>> {
    let (parts, body) = request.into_parts();
    let body = body.collect().await?.to_bytes();
    let request = Recorded {
        method: parts.method,
        target: parts.uri.to_string(),
        instance: parts
            .headers
            .get(CLI_SERVER_INSTANCE_HEADER)
            .map(|value| String::from_utf8_lossy(value.as_bytes()).into_owned()),
        body: if body.is_empty() {
            Value::Null
        } else {
            garcon_js::json::from_slice(&body).expect("the CLI sends JSON bodies")
        },
    };
    let reply = (handler.borrow_mut())(&request);
    recorded.borrow_mut().push(request);
    let Some(body) = reply.body else {
        return Err("the fake runtime hung up".into());
    };
    let mut response = Response::builder()
        .status(StatusCode::from_u16(reply.status)?)
        .header(http::header::CONTENT_TYPE, "application/json");
    for (name, value) in reply.headers {
        response = response.header(name, value);
    }
    Ok(response.body(Full::new(Bytes::from(body)))?)
}

/// The phase, message, and exit status of a failed call.
pub(crate) fn failure<T: std::fmt::Debug>(
    result: Result<T, GarconClientError>,
) -> (CliErrorPhase, String, CliExitCode) {
    let error = result.expect_err("the call fails");
    let diagnostic = error.diagnostic();
    (
        diagnostic.phase,
        diagnostic.message.clone(),
        diagnostic.exit_code,
    )
}

/// A command acceptance for `commandType` on the test chat.
pub(crate) fn acceptance(command_type: &str, request_id: &str) -> Value {
    json!({
        "success": true,
        "commandType": command_type,
        "clientRequestId": request_id,
        "chatId": CHAT_ID,
        "turnId": "turn-1",
        "status": "accepted",
        "acceptedAt": TIMESTAMP,
        "parentChatId": null,
        "lineage": null,
    })
}

/// A chat list entry for `id`.
pub(crate) fn chat_entry(id: &str, lineage: Value) -> Value {
    json!({
        "id": id,
        "parentChatId": null,
        "lineage": lineage,
        "agentId": "codex",
        "agentOwnershipEpoch": "epoch-1",
        "model": "gpt-5.4",
        "apiProviderId": null,
        "modelEndpointId": null,
        "modelProtocol": null,
        "permissionMode": "acceptEdits",
        "thinkingMode": "high",
        "agentSettings": { "ownerId": "codex", "schemaVersion": 1, "values": {} },
        "title": "Synthetic chat",
        "projectPath": "/work/project",
        "orderGroup": "normal",
        "tags": [],
        "activity": {
            "createdAt": TIMESTAMP,
            "lastActivityAt": TIMESTAMP,
            "lastReadAt": null,
        },
        "preview": { "firstMessage": "Start", "lastMessage": "Done" },
        "isPinned": false,
        "isArchived": false,
        "isActive": false,
        "isProcessing": false,
        "processingPhase": null,
        "activityStatus": null,
        "canReloadFromNativeHistory": true,
        "isUnread": false,
    })
}

/// The lineage of a fork of `source` at the given view.
pub(crate) fn fork_lineage(source: &str) -> Value {
    json!({
        "sourceChatId": source,
        "kind": "fork",
        "transcriptViewId": "view-1",
        "ordinal": 4,
    })
}

/// A chat snapshot of the test chat whose transcript is `transcript`.
pub(crate) fn snapshot(message_limit: u64, transcript: Value) -> Value {
    json!({
        "observedAt": TIMESTAMP,
        "messageLimit": message_limit,
        "chat": {
            "id": CHAT_ID,
            "title": "Synthetic chat",
            "agentId": "codex",
            "agentOwnershipEpoch": "epoch-1",
            "carryOverRevision": "carry-v1:0",
            "model": "gpt-5.4",
            "apiProviderId": null,
            "modelEndpointId": null,
            "modelProtocol": null,
            "permissionMode": "acceptEdits",
            "thinkingMode": "high",
            "projectPath": "/work/project",
            "tags": [],
            "activityStatus": null,
            "canReloadFromNativeHistory": true,
            "activity": { "createdAt": TIMESTAMP, "lastActivityAt": TIMESTAMP },
        },
        "processingPhase": null,
        "control": control(),
        "transientFeed": {
            "serverInstanceId": INSTANCE_ID,
            "chatId": CHAT_ID,
            "transcriptViewId": "view-1",
            "transientRevision": 0,
            "rows": [],
        },
        "transcript": transcript,
    })
}

/// An available snapshot transcript of view `view-1` holding one message.
pub(crate) fn available_transcript() -> Value {
    json!({
        "availability": "available",
        "transcriptViewId": "view-1",
        "messages": [{ "ordinal": 1, "message": message("assistant-message", "Working") }],
        "lastOrdinal": 1,
        "pageOldestOrdinal": 1,
        "pageNewestOrdinal": 1,
        "nextBeforeOrdinal": null,
        "hasMore": false,
    })
}

/// The execution control state of an idle chat.
pub(crate) fn control() -> Value {
    json!({
        "serverInstanceId": INSTANCE_ID,
        "queue": {
            "entries": [],
            "steeringEntryId": null,
            "recentlyDispatched": [],
            "pause": null,
            "reorderRevision": 0,
        },
        "version": 0,
        "updatedAt": null,
    })
}

/// A transcript message of `kind` with `content`.
pub(crate) fn message(kind: &str, content: &str) -> Value {
    json!({ "type": kind, "timestamp": TIMESTAMP, "content": content })
}
