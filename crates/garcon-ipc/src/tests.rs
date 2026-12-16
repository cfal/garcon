use std::{io, time::Duration};

use http_body_util::{BodyExt, Empty, Full};
use hyper::{Request, Response, body::Bytes, client::conn::http1, service::service_fn};
use hyper_util::rt::TokioIo;
use tokio::{io::AsyncReadExt, time::timeout};

use super::*;

const GUARD: Duration = Duration::from_secs(15);

#[tokio::test]
async fn both_roles_serve_http_over_verified_owned_streams() {
    let root = tempfile::tempdir().unwrap();
    let controller = Endpoint::resolve(root.path(), RuntimeKind::Controller)
        .await
        .unwrap();
    let worker = Endpoint::resolve(root.path(), RuntimeKind::Executor)
        .await
        .unwrap();
    std::fs::create_dir(root.path().join("executor")).unwrap();
    let mut controller_listener = controller.listen().await.unwrap();
    assert!(!worker.is_present().await.unwrap());
    let mut worker_listener = worker.listen().await.unwrap();

    for (endpoint, listener, expected) in [
        (&controller, &mut controller_listener, "controller"),
        (&worker, &mut worker_listener, "executor"),
    ] {
        assert!(endpoint.is_present().await.unwrap());
        let generation = listener.generation();
        for pinned in [None, Some(generation)] {
            let server = async {
                let stream = listener.accept().await.unwrap();
                hyper::server::conn::http1::Builder::new()
                    .keep_alive(false)
                    .serve_connection(
                        TokioIo::new(stream),
                        service_fn(|request| async move {
                            assert_eq!(request.uri().path(), "/api/v1/cli/context");
                            Ok::<_, std::convert::Infallible>(Response::new(Full::new(
                                Bytes::from_static(expected.as_bytes()),
                            )))
                        }),
                    )
                    .await
                    .unwrap();
            };
            let client = async {
                let Connected {
                    stream,
                    generation: connected,
                } = endpoint.connect(pinned).await.unwrap();
                assert_eq!(connected, generation);
                let (mut request, connection) =
                    http1::handshake(TokioIo::new(stream)).await.unwrap();
                let driver = tokio::spawn(connection);
                let reply = request
                    .send_request(
                        Request::builder()
                            .uri("/api/v1/cli/context")
                            .header("Host", "garcon.invalid")
                            .body(Empty::<Bytes>::new())
                            .unwrap(),
                    )
                    .await
                    .unwrap();
                assert_eq!(
                    reply.into_body().collect().await.unwrap().to_bytes(),
                    expected.as_bytes()
                );
                drop(request);
                driver.await.unwrap().unwrap();
            };
            timeout(GUARD, async {
                tokio::join!(server, client);
            })
            .await
            .unwrap();
        }
    }
    controller_listener.close().await.unwrap();
    worker_listener.close().await.unwrap();
    assert!(!controller.is_present().await.unwrap());
    assert!(!worker.is_present().await.unwrap());
}

#[tokio::test]
async fn a_pinned_client_sends_zero_bytes_to_a_replacement() {
    let root = tempfile::tempdir().unwrap();
    let endpoint = Endpoint::resolve(root.path(), RuntimeKind::Controller)
        .await
        .unwrap();
    let mut first = endpoint.listen().await.unwrap();
    let (accepted, connected) = timeout(GUARD, async {
        tokio::join!(first.accept(), endpoint.connect(None))
    })
    .await
    .unwrap();
    drop(accepted.unwrap());
    let pinned = connected.unwrap().generation;
    first.close().await.unwrap();
    assert!(!endpoint.is_present().await.unwrap());

    let mut replacement = endpoint.listen().await.unwrap();
    assert_ne!(replacement.generation(), pinned);
    let witness = async {
        let mut stream = replacement.accept().await.unwrap();
        let mut first_byte = [0u8; 1];
        match stream.read(&mut first_byte).await {
            Ok(0) => {}
            Err(error) if error.kind() == io::ErrorKind::BrokenPipe => {}
            other => {
                panic!("replacement received application bytes or an unexpected error: {other:?}")
            }
        }
    };
    let client = async {
        assert!(matches!(
            endpoint.connect(Some(pinned)).await,
            Err(Error::GenerationMismatch)
        ));
    };
    timeout(GUARD, async {
        tokio::join!(witness, client);
    })
    .await
    .unwrap();

    let (accepted, connected) = timeout(GUARD, async {
        tokio::join!(replacement.accept(), endpoint.connect(None))
    })
    .await
    .unwrap();
    drop(accepted.unwrap());
    assert_eq!(connected.unwrap().generation, replacement.generation());
    replacement.close().await.unwrap();
}

#[tokio::test]
async fn contended_name_preserves_the_incumbent_and_can_be_rebound() {
    let root = tempfile::tempdir().unwrap();
    let endpoint = Endpoint::resolve(root.path(), RuntimeKind::Controller)
        .await
        .unwrap();
    assert!(!endpoint.is_present().await.unwrap());
    assert!(matches!(
        endpoint.connect(None).await,
        Err(Error::Absent(_))
    ));
    let mut incumbent = endpoint.listen().await.unwrap();
    assert!(endpoint.listen().await.is_err());
    let pinned = incumbent.generation();
    let (accepted, connected) = timeout(GUARD, async {
        tokio::join!(incumbent.accept(), endpoint.connect(Some(pinned)))
    })
    .await
    .unwrap();
    drop(accepted.unwrap());
    assert_eq!(connected.unwrap().generation, incumbent.generation());
    incumbent.close().await.unwrap();
    assert!(!endpoint.is_present().await.unwrap());
    let replacement = endpoint.listen().await.unwrap();
    assert_ne!(replacement.generation(), pinned);
    replacement.close().await.unwrap();
    assert!(!endpoint.is_present().await.unwrap());
}

#[test]
fn ipc_streams_are_owned_send_and_unpin() {
    fn check_stream<T: tokio::io::AsyncRead + tokio::io::AsyncWrite + Send + Unpin + 'static>() {}
    check_stream::<ClientStream>();
    check_stream::<ServerStream>();
}

#[tokio::test]
async fn cancelling_connect_while_waiting_for_the_preface_closes_the_stream() {
    let root = tempfile::tempdir().unwrap();
    let endpoint = Endpoint::resolve(root.path(), RuntimeKind::Controller)
        .await
        .unwrap();
    let mut listener = endpoint.listen().await.unwrap();
    let mut opening = Box::pin(endpoint.connect(None));
    let mut accepted = timeout(GUARD, async {
        tokio::select! {
            accepted = listener.inner.accept() => accepted.unwrap(),
            _ = &mut opening => panic!("connect completed without a preface"),
        }
    })
    .await
    .unwrap();
    drop(opening);
    let mut byte = [0; 1];
    match timeout(GUARD, accepted.read(&mut byte)).await.unwrap() {
        Ok(0) => {}
        Err(error) if error.kind() == io::ErrorKind::BrokenPipe => {}
        other => panic!("cancelled stream was not closed: {other:?}"),
    }
    drop(accepted);
    listener.close().await.unwrap();
}

#[tokio::test]
async fn never_returns_an_http_stream_for_a_bad_magic_version_or_truncated_preface() {
    let root = tempfile::tempdir().unwrap();
    let endpoint = Endpoint::resolve(root.path(), RuntimeKind::Controller)
        .await
        .unwrap();
    let mut listener = endpoint.listen().await.unwrap();
    let generation = listener.generation();
    let mut valid = [0; PREFACE_BYTES];
    valid[..PREFACE_MAGIC.len()].copy_from_slice(PREFACE_MAGIC);
    valid[PREFACE_MAGIC.len()..].copy_from_slice(generation.as_bytes());
    let mut bad_magic = valid;
    bad_magic[0] = b'X';
    let mut bad_version = valid;
    bad_version[PREFACE_MAGIC.len() - 1] += 1;

    for preface in [
        bad_magic.as_slice(),
        &bad_version,
        &valid[..PREFACE_BYTES - 1],
    ] {
        let truncated = preface.len() < PREFACE_BYTES;
        let server = async {
            let mut stream = listener.inner.accept().await.unwrap();
            stream.write_all(preface).await.unwrap();
            if truncated {
                #[cfg(windows)]
                return;
                #[cfg(unix)]
                stream.shutdown().await.unwrap();
            }
            let mut byte = [0; 1];
            match stream.read(&mut byte).await {
                Ok(0) => {}
                Err(error) if error.kind() == io::ErrorKind::BrokenPipe => {}
                other => {
                    panic!("rejected stream got application bytes or unexpected I/O: {other:?}")
                }
            }
        };
        let client = async {
            let error = match endpoint.connect(None).await {
                Ok(_) => panic!("malformed preface opened an HTTP stream"),
                Err(error) => error,
            };
            if truncated {
                assert!(
                    matches!(error, Error::Other(e) if matches!(e.kind(), io::ErrorKind::UnexpectedEof | io::ErrorKind::BrokenPipe))
                );
            } else {
                assert!(matches!(
                    error,
                    Error::Invalid("invalid CLI endpoint preface")
                ));
            }
        };
        timeout(GUARD, async { tokio::join!(server, client) })
            .await
            .unwrap();
    }

    let (accepted, connected) = timeout(GUARD, async {
        tokio::join!(listener.accept(), endpoint.connect(Some(generation)))
    })
    .await
    .unwrap();
    drop(accepted.unwrap());
    assert_eq!(connected.unwrap().generation, listener.generation());
    listener.close().await.unwrap();
}
