use std::{rc::Rc, time::Duration};

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use garcon_link::{
    limits::PRODUCER_RELAY_RETENTION_TARGET_BYTES,
    link_handshake::{LinkHello, LinkRole},
    noise_ws::{NoiseClientOptions, NoiseMessage, connect_noise_web_socket},
    rpc_lane::RpcLane,
    rpc_protocol::EXECUTOR_PROTOCOL_REVISION,
    websocket_link::{EXECUTOR_NOISE_CONTEXT, WebSocketLink, WebSocketLinkOptions},
};
use serde_json::Value;
use tokio::{sync::mpsc::unbounded_channel, task::LocalSet, time::timeout};

#[tokio::test]
async fn rejects_different_release_and_protocol_revision_after_noise_authentication() {
    let revision = std::hint::black_box(EXECUTOR_PROTOCOL_REVISION);
    assert!(revision >= 148);
    let manifest: Value =
        garcon_js::json::from_str(include_str!("../../../../package.json")).unwrap();
    let release = manifest["version"].as_str().unwrap();
    LocalSet::new().run_until(timeout(Duration::from_secs(8), async {
        for version in [format!("0.0.0+protocol.{revision}"), format!("{release}+protocol.{}", revision - 1)] {
            let key = [7; 32];
            let mut options = WebSocketLinkOptions::new(LinkRole::Controller, URL_SAFE_NO_PAD.encode(key));
            options.executor_id = Some("22222222-2222-4222-8222-222222222222".into());
            options.no_tls = true;
            let controller = WebSocketLink::new(options).unwrap();
            let (send, mut failures) = unbounded_channel();
            let _failure = controller.on_error(Rc::new(move |failure| {
                send.send(failure.clone()).unwrap();
            }));
            let url = controller.listen(0, "0.0.0.0", None).await.unwrap();
            let worker = connect_noise_web_socket(
                &url,
                NoiseClientOptions {
                    psk: key.to_vec(),
                    context: EXECUTOR_NOISE_CONTEXT.into(),
                    limits: None,
                    on_message: Rc::new(|_, _| Ok(())),
                    on_open: None,
                    on_error: None,
                    on_close: None,
                    tls: None,
                    allow_unverified_tls: false,
                    signal: None,
                },
            ).unwrap();
            worker.ready().await.unwrap();
            worker.send(NoiseMessage::Text(serde_json::to_string(&LinkHello {
                version: version.clone(),
                role: LinkRole::Worker,
                executor_id: None,
                runtime_id: "synthetic-worker".into(),
                nonce: "ab".repeat(32),
                lane: RpcLane::Primary,
                session_id: None,
                primary_session_id: None,
            }).unwrap())).unwrap();
            let failure = failures.recv().await.unwrap();
            assert_eq!(failure.lane, Some(RpcLane::Primary));
            assert_eq!(failure.count, 1);
            assert_eq!(failure.message, format!(
                "Executor version mismatch: local {release}+protocol.{revision}, peer \"{version}\". Use matching builds."
            ));
            worker.closed().await;
            assert!(controller.current().is_none());
            controller.dispose().await;
        }
    })).await.unwrap();
}

#[test]
fn producer_relay_retention_target_is_32_mib() {
    assert_eq!(PRODUCER_RELAY_RETENTION_TARGET_BYTES, 32 * 1024 * 1024);
}
