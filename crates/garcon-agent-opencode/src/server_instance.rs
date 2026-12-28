use std::{ffi::OsStr, rc::Rc};

use futures::FutureExt;
use garcon_contract::provider_proxy::ProviderProxyPolicy;
use garcon_interface::{abort_signal::AbortSignal, resources::ExecutorResult};
use tokio_util::task::TaskTracker;

use super::{
    instance_lifecycle::{OpenCodeInstance, OpenCodeServer, OpenCodeServerTermination},
    managed_service::ManagedService,
    sdk_client::{OpenCodeSdkClient, PORTED_OPENCODE_SDK_VERSION},
};
use crate::errors::{error, shared_error};

pub(super) async fn create_open_code_instance(
    signal: AbortSignal,
    applied_proxy: ProviderProxyPolicy,
    processes: TaskTracker,
    writes: super::sdk_client::PermissionWrites,
) -> ExecutorResult<Rc<OpenCodeInstance>> {
    signal.throw_if_aborted()?;
    if processes.is_closed() {
        return Err(error("Error", "OpenCode runtime is shutting down"));
    }
    let service =
        ManagedService::connect(OsStr::new("opencode"), PORTED_OPENCODE_SDK_VERSION, &signal)
            .await?;
    signal.throw_if_aborted()?;
    if processes.is_closed() {
        return Err(error("Error", "OpenCode runtime is shutting down"));
    }
    Ok(client_instance(service, applied_proxy, processes, writes))
}

fn client_instance(
    service: ManagedService,
    applied_proxy: ProviderProxyPolicy,
    processes: TaskTracker,
    writes: super::sdk_client::PermissionWrites,
) -> Rc<OpenCodeInstance> {
    let lifetime = processes.token();
    let disconnected = service.disconnected.clone();
    let observed = disconnected.clone();
    let closed = disconnected.clone();
    let termination = async move {
        let _lifetime = lifetime;
        disconnected.cancelled().await;
        OpenCodeServerTermination::Error(shared_error(
            "Error",
            "Shared OpenCode service disconnected. Native work may continue or resume.",
        ))
    }
    .boxed_local()
    .shared();
    let base_url = service.base_url.clone();
    let mut client = OpenCodeSdkClient::managed(service);
    client.writes = writes;
    Rc::new(OpenCodeInstance {
        applied_proxy,
        base_url: Some(base_url),
        client: Rc::new(client),
        server: Some(OpenCodeServer {
            close: Some(Rc::new(move || {
                closed.cancel();
                Ok(())
            })),
            termination: Some(termination),
            exit_observed: Some(Rc::new(move || observed.is_cancelled())),
        }),
        close: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sdk_client::{OpenCodeClient, OpenCodeRequest};

    #[tokio::test]
    async fn connection_loss_with_stale_registration_retires_even_before_stream_readiness() {
        for op in ["request", "stream", "verify"] {
            let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
                .await
                .unwrap();
            let directory = tempfile::tempdir().unwrap();
            let (service, _) = attach(&listener, &directory.path().join("service.json")).await;
            let disconnected = service.disconnected.clone();
            let client = OpenCodeSdkClient::managed(service);
            drop(listener);
            let cancelled = AbortSignal::new();
            cancelled.token().cancel();
            assert!(client.verify(&cancelled).await.is_err());
            assert!(!disconnected.is_cancelled());
            let signal = AbortSignal::new();
            match op {
                "request" => {
                    let result = client
                        .request(OpenCodeRequest::SessionActive, Default::default(), &signal)
                        .await
                        .unwrap();
                    assert!(!result["error"].is_null());
                }
                "stream" => assert!(client.global_events(&signal).await.is_err()),
                _ => assert!(client.verify(&signal).await.is_err()),
            }
            assert!(disconnected.is_cancelled(), "{op}");
        }
    }

    #[tokio::test]
    async fn service_loss_between_headers_and_body_retires_a_cached_connection() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let directory = tempfile::tempdir().unwrap();
        let (service, _) = attach(&listener, &directory.path().join("service.json")).await;
        let disconnected = service.disconnected.clone();
        let client = OpenCodeSdkClient::managed(service);
        let signal = AbortSignal::new();
        let (result, ()) = tokio::join!(
            client.request(OpenCodeRequest::SessionActive, Default::default(), &signal),
            async move {
                let (mut socket, _) = listener.accept().await.unwrap();
                drop(listener);
                let mut request = Vec::new();
                while !request.ends_with(b"\r\n\r\n") {
                    assert_ne!(socket.read_buf(&mut request).await.unwrap(), 0);
                }
                socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 32\r\nConnection: close\r\n\r\n{\"data\":").await.unwrap();
                socket.shutdown().await.unwrap();
            }
        );
        assert!(result.is_err());
        assert!(disconnected.is_cancelled());
    }

    #[tokio::test]
    async fn changed_identity_on_the_same_origin_retires_the_original_registration() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let directory = tempfile::tempdir().unwrap();
        let (service, _) = attach(&listener, &directory.path().join("service.json")).await;
        let signal = AbortSignal::new();
        let (result, ()) = tokio::join!(service.verify(&signal), async {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            while !request.ends_with(b"\r\n\r\n") {
                assert_ne!(socket.read_buf(&mut request).await.unwrap(), 0);
            }
            let body =
                serde_json::json!({"pid":987,"version":PORTED_OPENCODE_SDK_VERSION}).to_string();
            socket
                .write_all(
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    )
                    .as_bytes(),
                )
                .await
                .unwrap();
        });
        assert!(result.is_err());
        assert!(service.disconnected.is_cancelled());
    }

    async fn attach(
        listener: &tokio::net::TcpListener,
        registration: &std::path::Path,
    ) -> (ManagedService, serde_json::Value) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let url = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
        let fixture = serde_json::json!({
            "id": "generation",
            "pid": 123,
            "version": PORTED_OPENCODE_SDK_VERSION,
            "url": url,
            "password": "test"
        });
        tokio::fs::write(registration, fixture.to_string())
            .await
            .unwrap();
        let signal = AbortSignal::new();
        let (connected, ()) = tokio::join!(
            ManagedService::attach(
                registration.to_owned(),
                &url,
                PORTED_OPENCODE_SDK_VERSION,
                &signal
            ),
            async {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut request = Vec::new();
                while !request.ends_with(b"\r\n\r\n") {
                    assert_ne!(socket.read_buf(&mut request).await.unwrap(), 0);
                }
                let headers = String::from_utf8(request).unwrap();
                assert!(headers.starts_with("GET /api/info "));
                assert!(headers.contains("Basic b3BlbmNvZGU6dGVzdA=="));
                let body =
                    serde_json::json!({ "pid": 123, "version": PORTED_OPENCODE_SDK_VERSION })
                        .to_string();
                socket
                    .write_all(
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            body.len(),
                            body
                        )
                        .as_bytes(),
                    )
                    .await
                    .unwrap();
            }
        );
        (connected.unwrap(), fixture)
    }

    #[tokio::test]
    async fn rejected_event_subscription_rechecks_the_registered_service_identity() {
        use crate::sdk_client::tests::{accept_request, serve_json};
        use tokio::io::AsyncWriteExt;

        for pid in [987, 123] {
            let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
                .await
                .unwrap();
            let directory = tempfile::tempdir().unwrap();
            let (service, _) = attach(&listener, &directory.path().join("service.json")).await;
            let disconnected = service.disconnected.clone();
            let client = OpenCodeSdkClient::managed(service);
            let request = async {
                assert!(client.global_events(&AbortSignal::new()).await.is_err());
                assert_eq!(disconnected.is_cancelled(), pid != 123);
            };
            let server = async {
                let mut stream = accept_request(&listener, "GET /api/event ").await;
                stream.write_all(b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await.unwrap();
                let body = serde_json::json!({"pid":pid, "version":PORTED_OPENCODE_SDK_VERSION});
                serve_json(&listener, "GET /api/info ", &body.to_string()).await;
            };
            tokio::time::timeout(std::time::Duration::from_secs(3), async {
                tokio::join!(request, server);
            })
            .await
            .unwrap();
        }
    }

    #[tokio::test]
    async fn registration_rotation_retires_the_connection_even_if_restored() {
        let listener = tokio::net::TcpListener::bind(("0.0.0.0", 0)).await.unwrap();
        let directory = tempfile::tempdir().unwrap();
        let registration = directory.path().join("service.json");
        let (service, fixture) = attach(&listener, &registration).await;
        let mut rotated = fixture.clone();
        rotated["password"] = serde_json::json!("replacement");
        tokio::fs::write(&registration, rotated.to_string())
            .await
            .unwrap();
        assert!(service.check_registration().await.is_err());
        assert!(service.disconnected.is_cancelled());
        tokio::fs::write(&registration, fixture.to_string())
            .await
            .unwrap();
        assert!(service.check_registration().await.is_err());
    }

    #[tokio::test]
    async fn disconnect_preserves_the_shared_service() {
        let listener = tokio::net::TcpListener::bind(("0.0.0.0", 0)).await.unwrap();
        let directory = tempfile::tempdir().unwrap();
        let registration = directory.path().join("service.json");
        let (service, fixture) = attach(&listener, &registration).await;
        assert!(!service.disconnected.is_cancelled());
        let instance = client_instance(
            service,
            ProviderProxyPolicy::Inherit,
            TaskTracker::new(),
            Default::default(),
        );
        crate::instance_lifecycle::close_open_code_instance(&instance);
        assert_eq!(
            tokio::fs::read_to_string(&registration).await.unwrap(),
            fixture.to_string()
        );
        let (connected, accepted) = tokio::join!(
            tokio::net::TcpStream::connect(("127.0.0.1", listener.local_addr().unwrap().port())),
            listener.accept()
        );
        connected.unwrap();
        accepted.unwrap();
    }
}
