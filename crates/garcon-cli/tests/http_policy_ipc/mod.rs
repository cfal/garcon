use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    io::{self, Write},
    path::Path,
    pin::Pin,
    rc::Rc,
    task::{Context, Poll},
};

use bytes::Bytes;
use garcon_ipc::{Endpoint, RuntimeKind};
use http::{HeaderMap, HeaderName, HeaderValue, Request, Response, StatusCode};
use http_body_util::BodyExt;
use hyper::{
    body::{Body, Frame, Incoming, SizeHint},
    server::conn::http1,
    service::service_fn,
};
use hyper_util::rt::TokioIo;
use serde::{Deserialize, Serialize};
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    sync::oneshot,
    task::{JoinSet, LocalSet},
};

type BytesHeaders = Vec<(String, Vec<u8>)>;

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
enum Event<'a> {
    Ready {
        role: RuntimeKind,
        generation: &'a str,
    },
    Request {
        id: u64,
        method: &'a str,
        target: &'a str,
        headers: BytesHeaders,
        body: &'a [u8],
    },
    Cancelled {
        id: u64,
    },
    Connected,
}

#[derive(Deserialize)]
struct Reply {
    id: u64,
    status: u16,
    headers: BytesHeaders,
    body: Vec<u8>,
    #[serde(default)]
    truncated: bool,
    #[serde(default)]
    close: bool,
}

type Pending = Rc<RefCell<HashMap<u64, oneshot::Sender<Reply>>>>;

struct Exchange {
    id: u64,
    pending: Pending,
}

impl Drop for Exchange {
    fn drop(&mut self) {
        if self.pending.borrow_mut().remove(&self.id).is_some() {
            let _ = emit(Event::Cancelled { id: self.id });
        }
    }
}

pub async fn serve(
    root: &Path,
    role: &str,
    occupy_pipe: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    let role = match role {
        "controller" => RuntimeKind::Controller,
        "executor" => {
            tokio::fs::create_dir_all(root.join("executor")).await?;
            RuntimeKind::Executor
        }
        _ => return Err(io::Error::other("unknown policy fixture role").into()),
    };
    let endpoint = Endpoint::resolve(root, role).await?;
    let mut listener = endpoint.listen().await?;
    let mut setup = occupy_pipe.then(|| Box::pin(endpoint.connect(None)));
    if let Some(hold) = &mut setup {
        if !cfg!(windows) {
            return Err(io::Error::other("only Windows has a single waiting pipe instance").into());
        }
        // The Windows connector opens and verifies the handle before its first await for the preface.
        tokio::select! {
            biased;
            _ = hold => return Err(io::Error::other("the setup client did not occupy the pipe").into()),
            () = std::future::ready(()) => {}
        }
    }
    emit(Event::Ready {
        role,
        generation: &listener.generation().to_string(),
    })?;

    let pending = Pending::default();
    let next = Rc::new(Cell::new(0));
    let mut input = BufReader::new(tokio::io::stdin()).lines();
    if setup.is_some() {
        let _ = input.next_line().await?;
        drop(setup);
        listener.close().await?;
        return Ok(());
    }
    let mut streams = JoinSet::new();
    LocalSet::new()
        .run_until(async {
            loop {
                tokio::select! {
                    line = input.next_line() => {
                        let Some(line) = line? else { break };
                        let reply: Reply = garcon_js::json::from_str(&line)?;
                        if let Some(sender) = pending.borrow_mut().remove(&reply.id) {
                            let _ = sender.send(reply);
                        }
                    }
                    stream = listener.accept() => {
                        let Ok(stream) = stream else { continue };
                        emit(Event::Connected)?;
                        let (pending, next) = (pending.clone(), next.clone());
                        streams.spawn_local(async move {
                            let service = service_fn(move |request| {
                                let id = next.get();
                                next.set(id + 1);
                                exchange(id, pending.clone(), request)
                            });
                            let _ = http1::Builder::new()
                                .keep_alive(false)
                                .serve_connection(TokioIo::new(stream), service)
                                .await;
                        });
                    }
                    result = streams.join_next(), if !streams.is_empty() => {
                        result.expect("active policy fixture connection")?;
                    }
                }
            }
            streams.shutdown().await;
            listener.close().await?;
            Ok(())
        })
        .await
}

async fn exchange(
    id: u64,
    pending: Pending,
    request: Request<Incoming>,
) -> Result<Response<FixtureBody>, Box<dyn std::error::Error + Send + Sync>> {
    let (head, body) = request.into_parts();
    let body = body.collect().await?.to_bytes();
    let (send, receive) = oneshot::channel();
    pending.borrow_mut().insert(id, send);
    let _exchange = Exchange { id, pending };
    emit(Event::Request {
        id,
        method: head.method.as_str(),
        target: head.uri.path_and_query().map_or("/", |path| path.as_str()),
        headers: bytes_headers(&head.headers),
        body: &body,
    })?;
    let reply = receive.await?;
    if reply.close {
        return Err(io::Error::other("synthetic response loss").into());
    }
    let mut response = Response::new(FixtureBody {
        bytes: Some(Bytes::from(reply.body)),
        truncated: reply.truncated,
        yielded: false,
    });
    *response.status_mut() = StatusCode::from_u16(reply.status)?;
    for (name, value) in reply.headers {
        response.headers_mut().append(
            HeaderName::from_bytes(name.as_bytes())?,
            HeaderValue::from_bytes(&value)?,
        );
    }
    Ok(response)
}

fn bytes_headers(headers: &HeaderMap) -> BytesHeaders {
    headers
        .iter()
        .map(|(name, value)| (name.as_str().to_owned(), value.as_bytes().to_vec()))
        .collect()
}

fn emit(event: Event<'_>) -> io::Result<()> {
    // Stdio carries opaque header and body bytes, not re-encoded application JSON.
    // The oracle compares application traffic separately from transport setup.
    let mut stdout = io::stdout().lock();
    serde_json::to_writer(&mut stdout, &event)?;
    stdout.write_all(b"\n")?;
    stdout.flush()
}

struct FixtureBody {
    bytes: Option<Bytes>,
    truncated: bool,
    yielded: bool,
}

impl Body for FixtureBody {
    type Data = Bytes;
    type Error = io::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Self::Data>, Self::Error>>> {
        if let Some(bytes) = self.bytes.take() {
            Poll::Ready(Some(Ok(Frame::data(bytes))))
        } else if self.truncated && !std::mem::replace(&mut self.yielded, true) {
            // Gives Hyper a poll to flush the partial body before the stream error.
            cx.waker().wake_by_ref();
            Poll::Pending
        } else if std::mem::take(&mut self.truncated) {
            Poll::Ready(Some(Err(io::Error::other(
                "synthetic broken response body",
            ))))
        } else {
            Poll::Ready(None)
        }
    }

    fn size_hint(&self) -> SizeHint {
        if self.truncated {
            SizeHint::default()
        } else {
            SizeHint::with_exact(self.bytes.as_ref().map_or(0, |bytes| bytes.len() as u64))
        }
    }
}
