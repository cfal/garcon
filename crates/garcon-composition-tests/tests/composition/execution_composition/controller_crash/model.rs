use std::convert::Infallible;

use hyper::{Response, server::conn::http1, service::service_fn};
use tokio::{
    net::TcpListener,
    sync::{mpsc, oneshot},
    task::{JoinHandle, JoinSet},
};

use super::{BodyExt, Bytes, Full, TokioIo, Value, Workspace, json, read_json};

pub(super) struct Model {
    pub url: String,
    received: mpsc::UnboundedReceiver<HeldRequest>,
    listener: JoinHandle<()>,
}

pub(super) struct HeldRequest {
    pub request: Value,
    release: oneshot::Sender<&'static str>,
}

impl HeldRequest {
    pub(crate) fn finish(self, response: &'static str) {
        self.release.send(response).unwrap();
    }
}

impl Model {
    pub(crate) async fn start() -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let url = format!(
            "http://127.0.0.1:{}/v1",
            listener.local_addr().unwrap().port()
        );
        let (send, received) = mpsc::unbounded_channel();
        let listener = tokio::spawn(async move {
            let mut requests = JoinSet::new();
            loop {
                tokio::select! {
                    socket = listener.accept() => {
                        let (socket, _) = socket.unwrap();
                        let send = send.clone();
                        requests.spawn(async move {
                            let service = service_fn(|request: hyper::Request<hyper::body::Incoming>| async {
                                assert_eq!(request.uri().path(), "/v1/chat/completions");
                                let body = request.into_body().collect().await.unwrap().to_bytes();
                                let request = garcon_js::json::from_slice(&body).unwrap();
                                let (release, held) = oneshot::channel();
                                send.send(HeldRequest { request, release }).ok().unwrap();
                                let content = held.await.unwrap_or_default();
                                let frames = [
                                    json!({"id":"fixture","created":0,"model":"synthetic","object":"chat.completion.chunk","choices":[{"index":0,"delta":{"role":"assistant","content":content},"finish_reason":null}]}),
                                    json!({"id":"fixture","created":0,"model":"synthetic","object":"chat.completion.chunk","choices":[{"index":0,"delta":{},"finish_reason":"stop"}]}),
                                ];
                                let data = format!("data: {}\n\ndata: {}\n\ndata: [DONE]\n\n", frames[0], frames[1]);
                                Ok::<_, Infallible>(Response::builder().header("content-type", "text/event-stream")
                                    .body(Full::new(Bytes::from(data))).unwrap())
                            });
                            let _ = http1::Builder::new().serve_connection(TokioIo::new(socket), service).await;
                        });
                    }
                    result = requests.join_next(), if !requests.is_empty() => {
                        result.unwrap().unwrap();
                    }
                }
            }
        });
        Self {
            url,
            received,
            listener,
        }
    }

    pub(crate) async fn next(&mut self) -> HeldRequest {
        self.received.recv().await.unwrap()
    }

    pub(crate) fn assert_idle(&mut self) {
        assert!(matches!(
            self.received.try_recv(),
            Err(mpsc::error::TryRecvError::Empty)
        ));
    }

    pub(crate) async fn configure(&self, workspace: &Workspace, chat: &str, executor: &str) {
        let at = "2026-01-03T12:00:00.000Z";
        workspace.seed("config/api-providers.json", json!({
            "version": 2, "legacyProviderIds": [], "apiProviders": [{
                "id": "fixture", "revision": 1, "label": "Fixture", "createdAt": at, "updatedAt": at,
                "endpoints": [{"id":"fixture_endpoint", "protocol":"openai-compatible",
                    "baseUrl": self.url, "apiKey":"", "defaultModel":"synthetic",
                    "models":[{"value":"synthetic","label":"Synthetic"}],
                    "capabilities":{"chatCompletions":true,"responses":false}}],
            }],
        })).await;
        workspace
            .seed(
                "workspace/api-provider-assignments.json",
                json!({
                    "version": 1, "revision": 1, "assignments": {executor: ["fixture"]},
                }),
            )
            .await;
        let mut registry = read_json(&workspace.path("workspace/chats.json")).await;
        let entry = registry["sessions"][chat].as_object_mut().unwrap();
        entry.extend(
            json!({
                "executorId": executor, "model": "synthetic", "apiProviderId":"fixture",
                "modelEndpointId":"fixture_endpoint", "modelProtocol":"openai-compatible",
                "permissionMode":"default", "thinkingMode":"none",
                "agentSettingsById": {"direct-openai-compatible": {
                    "ownerId":"direct-openai-compatible", "schemaVersion":1, "values":{},
                }},
            })
            .as_object()
            .unwrap()
            .clone(),
        );
        workspace.seed("workspace/chats.json", registry).await;
    }
}

impl Drop for Model {
    fn drop(&mut self) {
        self.listener.abort();
    }
}
