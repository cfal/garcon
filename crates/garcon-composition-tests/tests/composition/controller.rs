mod api_provider_service;
#[cfg(unix)]
mod files_identity;
#[cfg(unix)]
mod git_routing;
mod git_workbench;
mod public_shares;
mod validate_start;

use std::{net::SocketAddr, path::Path, rc::Rc, time::Duration};

use garcon_contract::executors::LOCAL_EXECUTOR_ID;
use garcon_controller::server::Controller;
use serde_json::Value;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    task::LocalSet,
    time::timeout,
};

use super::managed_local::{config, start_controller};

async fn get_json(addr: SocketAddr, target: &str, deadline: Duration) -> (u16, Value) {
    let reply = timeout(deadline, async {
        let mut socket = TcpStream::connect(addr).await.unwrap();
        socket
            .write_all(
                format!("GET {target} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
                    .as_bytes(),
            )
            .await
            .unwrap();
        let mut reply = String::new();
        socket.read_to_string(&mut reply).await.unwrap();
        reply
    })
    .await
    .expect("controller HTTP reply");
    let (headers, body) = reply.split_once("\r\n\r\n").unwrap();
    let status = headers
        .split_ascii_whitespace()
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();
    (status, garcon_js::json::from_str(body).unwrap())
}

#[tokio::test]
async fn the_managed_local_worker_serves_the_direct_roster_until_shutdown() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let mut config = config(root.path());
            config.auth_disabled = true;
            #[cfg(unix)]
            {
                let environment = [
                    ("PATH".into(), std::ffi::OsString::from("/usr/bin:/bin")),
                    ("HOME".into(), root.path().as_os_str().into()),
                ];
                let executor =
                    super::managed_local::executor_with_environment(root.path(), &environment);
                config.executor_binary = Some(executor.to_str().unwrap().into());
            }
            let controller = start_controller(config).await;
            let address = ([127, 0, 0, 1], controller.address.port()).into();
            let (status, executors) =
                get_json(address, "/api/v1/executors", Duration::from_secs(5)).await;
            assert_eq!(status, 200, "{executors}");
            let local = executors["executors"]
                .as_array()
                .unwrap()
                .iter()
                .find(|executor| executor["id"] == LOCAL_EXECUTOR_ID)
                .unwrap();
            assert_eq!(local["availability"], "ready", "{local}");
            assert!(local["bulk"].is_null(), "{local}");
            let (status, catalog) = get_json(
                address,
                "/api/v1/agents?executorId=local",
                Duration::from_secs(10),
            )
            .await;
            assert_eq!(status, 200, "{catalog}");
            let catalog = catalog.to_string();
            for direct in [
                "direct-openai-responses-compatible",
                "direct-openai-compatible",
                "direct-anthropic-compatible",
            ] {
                assert!(catalog.contains(direct), "{direct}: {catalog}");
            }
            controller.shutdown().await.unwrap();
        })
        .await;
}
