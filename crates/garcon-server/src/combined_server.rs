use std::{process::ExitCode, rc::Rc};

use garcon_contract::executors::LOCAL_EXECUTOR_ID;
use garcon_controller::config::ServerBinary;
use garcon_controller::server::{
    ControllerStartup, LocalExecutorContext, run_on_server_thread, run_starting_local,
};
use garcon_executor::{Executor, ExecutorIntegrationOptions, ExecutorOptions};
use garcon_interface::{
    execution_runtime::ExecutionRuntimeApi, host::AgentResolveCredentialRequest,
    resources::ExecutorResult,
};

pub(crate) fn run(startup: ControllerStartup) -> ExitCode {
    run_on_server_thread("garcon-server", move || {
        let mut local = None;
        run_starting_local(ServerBinary::Combined, startup, async |context| {
            start_local(&mut local, context).await.map(Some)
        })
    })
}

async fn start_local(
    owner: &mut Option<Executor>,
    context: LocalExecutorContext<'_>,
) -> ExecutorResult<Rc<dyn ExecutionRuntimeApi>> {
    let executor = Executor::start(ExecutorOptions {
        executor_id: LOCAL_EXECUTOR_ID.into(),
        project_base_path: context.config.project_base_path.clone(),
        terminal_runtime_id: None,
        user_shell: Some(context.config.user_shell.clone()),
        child_environment: None,
        integrations: Some(ExecutorIntegrationOptions {
            workspace_dir: context.workspace_dir.to_string_lossy().into_owned(),
            resolve_credential: Rc::new(move |request| {
                let credentials = context.credentials.clone();
                Box::pin(async move {
                    credentials
                        .resolve_credential(
                            &request.agent_id,
                            AgentResolveCredentialRequest {
                                reference: request.reference,
                                signal: request.signal,
                            },
                        )
                        .await
                })
            }),
        }),
    })
    .await?;
    let api = executor.api();
    // The controller awaits dispose before the executor's synchronous drop.
    *owner = Some(executor);
    Ok(api)
}

#[cfg(test)]
mod tests {
    mod api_provider_service;
    #[cfg(unix)]
    mod files_identity;
    #[cfg(unix)]
    mod git_routing;
    mod git_workbench;
    mod public_shares;
    mod validate_start;

    use std::{collections::BTreeMap, net::SocketAddr, path::Path, time::Duration};

    use garcon_controller::{
        config::{ConfigEnvironment, ServerConfig, parse_server_config},
        server::Controller,
    };
    use garcon_interface::execution_runtime::ExecutorAvailability;
    use serde_json::Value;
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::{TcpListener, TcpStream},
        task::LocalSet,
        time::timeout,
    };

    use super::*;

    fn config(root: &Path) -> ServerConfig {
        parse_server_config(
            &[
                "--port=0".into(),
                "--bind-address=127.0.0.1".into(),
                format!("--config-dir={}", root.join("config").display()),
                format!("--workspace-dir={}", root.join("workspace").display()),
                format!("--project-base-dir={}", root.display()),
            ],
            &ConfigEnvironment {
                variables: &BTreeMap::new(),
                server_root: root.to_str().unwrap(),
                process_home: root.to_str().unwrap(),
            },
        )
        .unwrap()
    }

    async fn get_json(addr: SocketAddr, target: &str, deadline: Duration) -> (u16, Value) {
        let reply = timeout(deadline, async {
            let mut socket = TcpStream::connect(addr).await.unwrap();
            socket
                .write_all(
                    format!(
                        "GET {target} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n"
                    )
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
    async fn native_composition_starts_and_disposes_local_with_the_direct_roster() {
        LocalSet::new()
            .run_until(async {
                let root = tempfile::tempdir().unwrap();
                let mut owner = None;
                let controller =
                    Controller::start_with_local(config(root.path()), async |context| {
                        start_local(&mut owner, context).await
                    })
                    .await
                    .unwrap();
                let local = owner.as_ref().unwrap().api();
                assert_eq!(local.id(), LOCAL_EXECUTOR_ID);
                assert_eq!(local.availability(), ExecutorAvailability::Ready);
                let info = local.get_info(None).await.unwrap();
                let direct: Vec<_> = info
                    .integration_ids
                    .iter()
                    .filter(|id| id.starts_with("direct-"))
                    .map(String::as_str)
                    .collect();
                assert_eq!(
                    direct,
                    [
                        "direct-openai-responses-compatible",
                        "direct-openai-compatible",
                        "direct-anthropic-compatible",
                    ]
                );
                for id in direct {
                    let integration = local.get_agent_integration(id, None).await.unwrap();
                    let scope = integration.producers.scope().unwrap();
                    assert_eq!(scope.executor_id, LOCAL_EXECUTOR_ID);
                    assert_eq!(scope.instance_id, info.instance_id);
                }
                assert!(local.get_project_service(None).await.is_ok());
                assert!(local.get_terminal_service(None).await.is_ok());
                controller.shutdown().await.unwrap();
                assert_eq!(local.availability(), ExecutorAvailability::Disposed);
                assert!(local.get_project_service(None).await.is_err());
            })
            .await;
    }

    #[tokio::test]
    async fn native_composition_disposes_local_when_listener_binding_fails() {
        LocalSet::new()
            .run_until(async {
                let root = tempfile::tempdir().unwrap();
                let mut config = config(root.path());
                let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
                config.port = listener.local_addr().unwrap().port();
                let mut owner = None;
                let result = Controller::start_with_local(config, async |context| {
                    start_local(&mut owner, context).await
                })
                .await;
                assert!(result.is_err());
                let local = owner.unwrap();
                assert_eq!(local.api().availability(), ExecutorAvailability::Disposed);
            })
            .await;
    }
}
