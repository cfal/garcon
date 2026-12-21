use std::rc::Rc;

use tokio::sync::mpsc::unbounded_channel;

use crate::noise_ws::{
    NoiseCloseInfo, NoiseErrorCode, NoiseLimits, NoiseMessage, NoiseOptions, NoiseServerOptions,
    connect_noise_web_socket, create_noise_server,
};

use super::helpers::{
    client_options, code, deadline, ignoring, inbox, options, real, received, text,
};
use super::listener::{Reply, serve};

#[test]
fn native_noise_peers_exchange_text_and_large_binary_messages() {
    real(async {
        let server = Rc::new(create_noise_server(NoiseServerOptions::default()).unwrap());
        let (accepted, mut ready) = unbounded_channel();
        let (server_messages, handler) = inbox();
        let listener = serve(None, {
            let server = server.clone();
            move |_| Reply::Noise {
                server: server.clone(),
                options: NoiseOptions {
                    on_open: Some(Rc::new({
                        let accepted = accepted.clone();
                        move |socket, ()| {
                            accepted.send(socket.clone()).unwrap();
                            Ok(())
                        }
                    })),
                    ..options(handler.clone())
                },
            }
        })
        .await;
        let (client_messages, handler) = inbox();
        let client =
            connect_noise_web_socket(&listener.url("ws", "/"), client_options(handler)).unwrap();
        deadline(client.ready(), 2_000).await.unwrap();
        let peer = deadline(ready.recv(), 2_000).await.unwrap();

        let outbound = [
            text("client to server"),
            NoiseMessage::Binary(vec![19; 150_000]),
        ];
        let inbound = [
            text("server to client"),
            NoiseMessage::Binary(vec![73; 170_000]),
        ];
        for (to_server, to_client) in outbound.iter().zip(&inbound) {
            client.send(to_server.clone()).unwrap();
            peer.send(to_client.clone()).unwrap();
        }
        assert_eq!(received(&server_messages, outbound.len()).await, outbound);
        assert_eq!(received(&client_messages, inbound.len()).await, inbound);
        client.close();
        assert!(deadline(peer.closed(), 2_000).await.authenticated);
        assert_eq!(server.size(), 0);
    });
}

#[test]
fn native_noise_peers_reject_wrong_keys_contexts_and_oversized_messages() {
    real(async {
        let server = Rc::new(create_noise_server(NoiseServerOptions::default()).unwrap());
        let (closed, mut closes) = unbounded_channel();
        let listener = serve(None, {
            let server = server.clone();
            move |request| {
                let oversized = request.uri().path() == "/oversized";
                Reply::Noise {
                    server: server.clone(),
                    options: NoiseOptions {
                        limits: oversized.then_some(NoiseLimits {
                            max_message_bytes: Some(8),
                            ..NoiseLimits::default()
                        }),
                        on_close: Some(Rc::new({
                            let closed = closed.clone();
                            move |_, info| {
                                closed.send(info).unwrap();
                                Ok(())
                            }
                        })),
                        ..options(ignoring())
                    },
                }
            }
        })
        .await;
        for change_key in [true, false] {
            let mut options = client_options(ignoring());
            if change_key {
                options.psk.fill(99);
            } else {
                options.context.push_str("-wrong");
            }
            let wrong = connect_noise_web_socket(&listener.url("ws", "/"), options).unwrap();
            assert_eq!(
                deadline(wrong.ready(), 2_000).await.unwrap_err().code,
                NoiseErrorCode::TransportClosed
            );
            assert_eq!(
                deadline(closes.recv(), 2_000).await.unwrap(),
                NoiseCloseInfo {
                    authenticated: false,
                    error: Some(NoiseErrorCode::AuthenticationFailed.into()),
                }
            );
        }

        let client = connect_noise_web_socket(
            &listener.url("ws", "/oversized"),
            client_options(ignoring()),
        )
        .unwrap();
        deadline(client.ready(), 2_000).await.unwrap();
        client.send(text("more than eight bytes")).unwrap();
        assert_eq!(
            code(deadline(client.closed(), 2_000).await),
            NoiseErrorCode::TransportClosed
        );
        assert_eq!(
            deadline(closes.recv(), 2_000).await.unwrap(),
            NoiseCloseInfo {
                authenticated: false,
                error: Some(NoiseErrorCode::MessageTooLarge.into()),
            }
        );
        assert_eq!(server.size(), 0);
    });
}
