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
    Ok(client_instance(service, applied_proxy, processes))
}

fn client_instance(
    service: ManagedService,
    applied_proxy: ProviderProxyPolicy,
    processes: TaskTracker,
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
    Rc::new(OpenCodeInstance {
        applied_proxy,
        base_url: Some(service.base_url.clone()),
        client: Rc::new(OpenCodeSdkClient::managed(service)),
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

    async fn attach(
        listener: &tokio::net::TcpListener,
        registration: &std::path::Path,
    ) -> (ManagedService, serde_json::Value) {
        use crate::instance_lifecycle::close_open_code_instance;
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
        let instance = client_instance(service, ProviderProxyPolicy::Inherit, TaskTracker::new());
        close_open_code_instance(&instance);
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
