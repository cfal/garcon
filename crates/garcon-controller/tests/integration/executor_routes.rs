use std::{cell::Cell, collections::BTreeMap, net::SocketAddr, rc::Rc, time::Duration};

use garcon_base::log::create_logger;
use garcon_controller::{
    config::{ConfigEnvironment, parse_server_config},
    server::Controller,
};
use garcon_http::{
    http_route_types::HttpRouteContext,
    routes::executors::{ExecutorManagementOperation, ExecutorManagementRoutes},
};
use garcon_remote_client::{
    executor_manager::{ExecutorManager, ExecutorManagerOptions},
    remote_client::RemoteExecutorClientFactory,
};
use garcon_stores::executors::config_store::ExecutorConfigStore;
use serde_json::{Value, json};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    task::LocalSet,
};

#[tokio::test]
async fn queued_executor_mutations_recheck_the_captured_delegated_grant() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let config = ExecutorConfigStore::open(root.path().to_str().unwrap())
                .await
                .unwrap();
            let target = config
                .create(
                    json!({"direction":"executor-connects","label":"Fixture"}),
                    None,
                )
                .await
                .unwrap()
                .id;
            let manager = ExecutorManager::start_without_local(ExecutorManagerOptions {
                config,
                remote_factory: Rc::new(RemoteExecutorClientFactory),
                credentials: Rc::new(
                    garcon_remote_client::executor_manager::DeniedExecutorCredentials,
                ),
                logger: Rc::new(create_logger("executor-route-test")),
            })
            .await
            .unwrap();
            let routes = ExecutorManagementRoutes::new(
                manager.clone(),
                Some("https://fixture.invalid".into()),
                String::new(),
            );
            for (operation, suffix, body) in [
                (
                    ExecutorManagementOperation::Create,
                    String::new(),
                    json!({"direction":"executor-connects","label":"Denied"}),
                ),
                (
                    ExecutorManagementOperation::Update,
                    format!("/{target}"),
                    json!({"label":"Denied"}),
                ),
                (
                    ExecutorManagementOperation::Remove,
                    format!("/{target}"),
                    Value::Null,
                ),
            ] {
                let current = Rc::new(Cell::new(true));
                let previous = manager.update(
                    target.clone(),
                    json!({"label":"Previous"}),
                    Some(Rc::new({
                        let current = current.clone();
                        move || {
                            current.set(false);
                            Ok(())
                        }
                    })),
                );
                let context = HttpRouteContext::delegated(
                    "11111111-1111-4111-8111-111111111111".into(),
                    move || {
                        if current.get() {
                            Ok(())
                        } else {
                            Err(garcon_interface::domain_error::DomainError::new(
                                garcon_contract::error_codes::ErrorCode::CLI_ACCESS_DENIED,
                                "Delegated fixture lease retired",
                                403,
                                false,
                            ))
                        }
                    },
                );
                assert!(context.assert_current().is_ok());
                let path = format!("/api/v1/executors{suffix}");
                let reply = routes
                    .handle(operation, body, &path, None, context)
                    .await
                    .unwrap();
                assert_eq!(reply.status(), 403);
                assert_eq!(
                    garcon_js::json::parse(
                        std::str::from_utf8(reply.body().as_ref().unwrap()).unwrap()
                    )
                    .unwrap()["errorCode"],
                    "CLI_ACCESS_DENIED"
                );
                previous.await.unwrap();
                assert_eq!(manager.config.list().len(), 1);
                assert_eq!(manager.config.require(&target).unwrap().label, "Previous");
            }
            manager.dispose().await.unwrap();
        })
        .await;
}

async fn exchange(address: SocketAddr, method: &str, path: &str, value: Value) -> (String, Value) {
    let mut stream = TcpStream::connect(address).await.unwrap();
    let body = value.to_string();
    stream.write_all(format!(
        "{method} {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len(),
    ).as_bytes()).await.unwrap();
    let mut wire = String::new();
    stream.read_to_string(&mut wire).await.unwrap();
    let (head, body) = wire.split_once("\r\n\r\n").unwrap();
    (head.into(), garcon_js::json::parse(body).unwrap())
}

async fn read_event(socket: &mut TcpStream) -> Value {
    assert_eq!(socket.read_u8().await.unwrap(), 0x81);
    let size = match socket.read_u8().await.unwrap() {
        126 => usize::from(socket.read_u16().await.unwrap()),
        size => usize::from(size),
    };
    let mut frame = vec![0; size];
    socket.read_exact(&mut frame).await.unwrap();
    garcon_js::json::from_slice(&frame).unwrap()
}

async fn executors_changed(socket: &mut TcpStream) -> Value {
    loop {
        let event = read_event(socket).await;
        if event["type"] == "executors-changed" {
            return event;
        }
    }
}

#[tokio::test]
async fn executor_mutations_and_broadcast_share_the_managers_wire_snapshot() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let args = [
                "--port=0".to_owned(),
                "--bind-address=127.0.0.1".to_owned(),
                format!("--config-dir={}", root.path().join("config").display()),
                format!("--workspace-dir={}", root.path().join("workspace").display()),
                "--public-url=https://executor.example.invalid".to_owned(),
            ];
            let mut config = parse_server_config(
                &args,
                &ConfigEnvironment {
                    variables: &BTreeMap::new(),
                    server_root: "/fixture",
                    process_home: "/fixture/home",
                },
            ).unwrap();
            config.auth_disabled = true;
            let controller = Controller::start_without_local(config).await.unwrap();
            let address = SocketAddr::from(([127, 0, 0, 1], controller.address.port()));
            tokio::time::timeout(Duration::from_secs(4), async {
                let mut ws = TcpStream::connect(address).await.unwrap();
                ws.write_all(b"GET /ws HTTP/1.1\r\nHost: localhost\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n")
                    .await.unwrap();
                let mut head = Vec::new();
                while !head.ends_with(b"\r\n\r\n") {
                    head.push(ws.read_u8().await.unwrap());
                }
                assert!(head.starts_with(b"HTTP/1.1 101 "));

                let (head, created) = exchange(address, "POST", "/api/v1/executors",
                    json!({"label":"Remote fixture","direction":"executor-connects"})).await;
                assert!(head.starts_with("HTTP/1.1 200 "), "{head}: {created}");
                assert!(head.contains("\r\ncache-control: no-store"), "{head}");
                let id = created["id"].as_str().unwrap();
                assert_eq!(created, json!({"id": id, "revision": created["revision"], "direction": "executor-connects", "noTls": false, "allowUnverifiedTls": false}));
                let (_, list) = exchange(address, "GET", "/api/v1/executors", Value::Null).await;
                assert_eq!(list["executors"][0]["id"], "local");
                assert_eq!(list["executors"][1]["id"], id);
                assert_eq!(list["executors"][1]["label"], "Remote fixture");
                let event = executors_changed(&mut ws).await;
                assert_eq!(event["type"], "executors-changed");
                assert_eq!(event["executors"].to_string(), list["executors"].to_string());
                assert_eq!(list["executors"][1].as_object().unwrap().keys().nth(4).unwrap(), "allowControllerCli");

                let path = format!("/api/v1/executors/{id}");
                let (head, updated) = exchange(address, "PATCH", &path, json!({"label":"Renamed"})).await;
                assert!(head.starts_with("HTTP/1.1 200 "), "{head}: {updated}");
                assert_eq!(updated["executors"][1]["label"], "Renamed");
                assert_eq!(executors_changed(&mut ws).await["executors"].to_string(), updated["executors"].to_string());
                let (head, removed) = exchange(address, "DELETE", &path, Value::Null).await;
                assert!(head.starts_with("HTTP/1.1 200 "), "{head}: {removed}");
                assert_eq!(removed["executors"].as_array().unwrap().len(), 1);
                assert_eq!(executors_changed(&mut ws).await["executors"].to_string(), removed["executors"].to_string());
            }).await.unwrap();
            controller.shutdown().await.unwrap();
        })
        .await;
}
