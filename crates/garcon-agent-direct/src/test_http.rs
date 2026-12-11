use std::collections::VecDeque;
use std::time::Duration;

use serde_json::Value;
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
    sync::{mpsc, oneshot},
    task::JoinHandle,
    time::timeout,
};

pub(super) struct Reply {
    status: &'static str,
    media_type: &'static str,
    body: String,
    hold: Option<oneshot::Sender<()>>,
    delay: Duration,
}

impl Reply {
    pub(super) fn json(body: Value) -> Self {
        Self::raw("200 OK", "application/json", body.to_string())
    }

    pub(super) fn sse(events: impl IntoIterator<Item = Value>) -> Self {
        Self::raw(
            "200 OK",
            "text/event-stream",
            events
                .into_iter()
                .map(|e| format!("data: {e}\n\n"))
                .collect::<String>(),
        )
    }

    pub(super) fn raw(
        status: &'static str,
        media_type: &'static str,
        body: impl Into<String>,
    ) -> Self {
        Self {
            status,
            media_type,
            body: body.into(),
            hold: None,
            delay: Duration::ZERO,
        }
    }

    pub(super) fn hold_body(mut self, entered: oneshot::Sender<()>) -> Self {
        self.hold = Some(entered);
        self
    }

    pub(super) fn after(mut self, delay: Duration) -> Self {
        self.delay = delay;
        self
    }
}

pub(super) struct Request {
    pub line: String,
    pub fields: Vec<(String, String)>,
    pub body: Value,
}

impl Request {
    pub(super) fn header(&self, key: &str) -> Option<&str> {
        self.fields
            .iter()
            .find_map(|(name, value)| name.eq_ignore_ascii_case(key).then_some(value.as_str()))
    }
}

pub(super) struct Wire {
    pub base_url: String,
    requests: mpsc::UnboundedReceiver<Request>,
    server: JoinHandle<()>,
}

impl Wire {
    pub(super) async fn start(responses: impl IntoIterator<Item = Reply>) -> Self {
        let listener = TcpListener::bind(("0.0.0.0", 0)).await.unwrap();
        let base_url = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
        let mut responses: VecDeque<_> = responses.into_iter().collect();
        let (send, requests) = mpsc::unbounded_channel();
        let server = tokio::spawn(async move {
            loop {
                let (mut socket, _) = listener.accept().await.unwrap();
                let request = read_request(&mut socket).await;
                send.send(request).ok().unwrap();
                let reply = responses.pop_front().unwrap_or_else(|| {
                    Reply::raw("500 Unexpected retry", "text/plain", "Unexpected request")
                });
                if !reply.delay.is_zero() {
                    tokio::time::sleep(reply.delay).await;
                }
                let length = reply.body.len() + usize::from(reply.hold.is_some());
                let headers = format!(
                    "HTTP/1.1 {}\r\nContent-Type: {}\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n",
                    reply.status, reply.media_type
                );
                socket.write_all(headers.as_bytes()).await.unwrap();
                socket.write_all(reply.body.as_bytes()).await.unwrap();
                if let Some(entered) = reply.hold {
                    entered.send(()).unwrap();
                    let mut next = [0];
                    assert_eq!(socket.read(&mut next).await.unwrap_or_default(), 0);
                }
            }
        });
        Self {
            base_url,
            requests,
            server,
        }
    }

    pub(super) async fn next(&mut self) -> Request {
        timeout(Duration::from_secs(5), self.requests.recv())
            .await
            .unwrap()
            .unwrap()
    }

    pub(super) fn assert_no_more_requests(&mut self) {
        assert!(matches!(
            self.requests.try_recv(),
            Err(mpsc::error::TryRecvError::Empty)
        ));
    }
}

impl Drop for Wire {
    fn drop(&mut self) {
        self.server.abort();
    }
}

async fn read_request(socket: &mut TcpStream) -> Request {
    let mut input = BufReader::new(socket);
    let mut line = String::new();
    input.read_line(&mut line).await.unwrap();
    let mut fields = Vec::new();
    loop {
        let mut field = String::new();
        assert_ne!(input.read_line(&mut field).await.unwrap(), 0);
        if field == "\r\n" {
            break;
        }
        let (key, value) = field.split_once(':').unwrap();
        fields.push((key.to_owned(), value.trim().to_owned()));
    }
    let length = fields
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case("content-length"))
        .unwrap()
        .1
        .parse::<usize>()
        .unwrap();
    let mut bytes = vec![0; length];
    input.read_exact(&mut bytes).await.unwrap();
    Request {
        line: line.trim_end().to_owned(),
        fields,
        body: garcon_js::json::from_slice(&bytes).unwrap(),
    }
}
