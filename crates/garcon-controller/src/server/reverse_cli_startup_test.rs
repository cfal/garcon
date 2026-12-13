use std::{cell::Cell, path::Path, rc::Rc, time::Duration};

use garcon_base::executor_secret::create_executor_secret;
use garcon_contract::executor_connection_url::executor_connection_url;
use garcon_js::json::Opaque;
use garcon_link::{
    link_handshake::LinkRole,
    rpc::RpcCallOptions,
    rpc_connection::{ExecutorRpcConnection, RpcConnectionOptions},
    websocket_link::{WebSocketLink, WebSocketLinkOptions},
};
use serde_json::{Value, json};
use tokio::{fs, sync::oneshot, task::LocalSet, time::timeout};
use tokio_util::sync::CancellationToken;

use super::{
    Controller, ControllerResources, ExecutorConfigStore, bind_listener, open_workspace,
    tests::config,
};
use garcon_link::rpc_protocol::RpcMethod;

#[tokio::test]
async fn reverse_cli_answers_while_the_controller_is_binding_its_listener() {
    LocalSet::new()
        .run_until(timeout(Duration::from_secs(15), async {
            let root = tempfile::tempdir().unwrap();
            let config = config(root.path());
            let workspace = Path::new(&config.workspace_dir);
            fs::create_dir_all(workspace).await.unwrap();
            open_workspace(workspace).await.unwrap();

            let secret = create_executor_secret().unwrap();
            let mut options = WebSocketLinkOptions::new(LinkRole::Worker, secret.clone());
            options.no_tls = true;
            let worker = WebSocketLink::new(options).unwrap();
            let (connected, connection) = oneshot::channel();
            let connected = Cell::new(Some(connected));
            let allow_description = CancellationToken::new();
            let off = worker
                .on_session(Rc::new({
                    let worker = worker.clone();
                    let allow_description = allow_description.clone();
                    move |transport| {
                        let integration_reply = Opaque::from_value(json!({
                            "info": {
                                "executorId": transport.executor_id,
                                "instanceId": worker.runtime_id,
                                "projectBasePath": "/synthetic",
                                "integrationIds": [],
                                "services": {
                                    "files": false, "git": false, "gh": false,
                                    "terminals": false, "directoryCreation": false, "browser": false, "scriptEvaluation": false,
                                },
                            },
                            "integrations": [],
                        }));
                        let connection = ExecutorRpcConnection::new(
                            worker.clone(),
                            transport,
                            RpcConnectionOptions::default(),
                        )?;
                        let ready = allow_description.clone();
                        connection.primary.handle(Rc::new(move |call, _, _, _| {
                            assert_eq!(call.method, RpcMethod::ExecutorDescribe);
                            let reply = integration_reply.clone();
                            let ready = ready.clone();
                            Box::pin(async move {
                                ready.cancelled().await;
                                Ok(Some(reply))
                            })
                        }));
                        connection.activate()?;
                        if let Some(connected) = connected.take() {
                            assert!(connected.send(connection).is_ok());
                        }
                        Ok(())
                    }
                }))
                .unwrap();
            let address = worker.listen(0, "127.0.0.1", None).await.unwrap();
            let connection_url = executor_connection_url(&address, &secret).unwrap();
            let store = ExecutorConfigStore::open(&config.workspace_dir)
                .await
                .unwrap();
            let executor = store
                .create(
                    json!({
                        "direction": "controller-connects",
                        "connectionUrl": connection_url,
                        "label": "Synthetic startup worker",
                        "noTls": true,
                        "allowControllerCli": true,
                    }),
                    None,
                )
                .await
                .unwrap();
            drop(store);

            let (entered, binding) = oneshot::channel();
            let (resume, release) = oneshot::channel();
            let start = tokio::task::spawn_local(Controller::start_with_resources(
                config,
                async |_| Ok(None),
                ControllerResources::default(),
                Rc::new(garcon_base::log::create_logger("server")),
                async move |config| {
                    entered.send(()).unwrap();
                    release.await.unwrap();
                    bind_listener(config).await
                },
            ));
            binding.await.unwrap();
            allow_description.cancel();
            let link = connection.await.unwrap();
            let context = loop {
                match link
                    .primary
                    .call(
                        "",
                        RpcMethod::ControllerCliDescribe,
                        Opaque::from_value(Value::Null),
                        RpcCallOptions::default(),
                    )
                    .await
                {
                    Ok(value) => break value.unwrap(),
                    Err(error)
                        if error.to_string() == "Controller CLI connection is unavailable" =>
                    {
                        tokio::task::yield_now().await;
                    }
                    Err(error) => panic!("CLI unavailable during listener bind: {error}"),
                }
            };
            assert_eq!(context["defaultExecutorId"], executor.id);
            resume.send(()).unwrap();
            let controller = start.await.unwrap().unwrap();
            assert_eq!(context["serverInstanceId"], controller.instance_id);
            drop(off);
            controller.shutdown().await.unwrap();
            worker.dispose().await;
        }))
        .await
        .expect("controller and worker did not complete the bind barrier");
}
