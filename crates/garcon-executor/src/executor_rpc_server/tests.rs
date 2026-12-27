use garcon_base::errors::NamedError;

use crate::worker::{Executor, ExecutorOptions};

use super::*;

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[tokio::test]
async fn dispatches_every_declared_method() {
    garcon_eval_client::install_host(&garcon_cases::evaluation_host()).unwrap();
    use garcon_contract::{gh::GH_METHODS, git::GIT_METHODS};
    use garcon_link::session_transport::{SessionTransport, SessionTransportOptions};
    use serde_json::json;

    use crate::{producer_relay::ProducerRelayOptions, worker::ExecutorIntegrationOptions};

    tokio::task::LocalSet::new()
        .run_until(async {
            let project = tempfile::tempdir().unwrap();
            let path = project.path().to_str().unwrap();
            let (_executor, api) = Executor::start_shell_for_test(ExecutorOptions {
                executor_id: "local".into(),
                project_base_path: path.into(),
                protected_roots: Default::default(),
                terminal_runtime_id: None,
                user_shell: None,
                child_environment: Some(Rc::from([])),
                integrations: Some(ExecutorIntegrationOptions {
                    workspace_dir: path.into(),
                    resolve_proxy: Rc::new(|_, _| Box::pin(async { Ok(Default::default()) })),
                    resolve_credential: Rc::new(|_| Box::pin(async { Ok(None) })),
                    resolve_discovery_credential: Rc::new(|_, _| {
                        Box::pin(async { Err("Discovery credentials are unavailable".into()) })
                    }),
                }),
            })
            .await
            .unwrap();
            let endpoint = ExecutorRpc::new(
                SessionTransport::new(
                    "session".into(),
                    "controller".into(),
                    Rc::new(|_| {}),
                    SessionTransportOptions::default(),
                )
                .unwrap(),
                Default::default(),
            );
            let root = tempfile::tempdir().unwrap();
            let server = ExecutorRpcServer::new(
                api.clone(),
                &endpoint,
                ProducerRelay::new(ProducerRelayOptions::default()),
                Rc::default(),
                crate::script_exports::ScriptExports::start(root.path()),
            );
            let bulk = Rc::new(BulkSession {
                history: Rc::new(HistoryRpcServer::new(server.tasks.clone())),
                frames: BrowserFrameRoute::new(&endpoint),
            });
            let git = GIT_METHODS.iter().map(|method| RpcMethod::Git(*method));
            let gh = GH_METHODS.iter().map(|method| RpcMethod::Gh(*method));
            for method in RpcMethod::DECLARED.iter().copied().chain(git).chain(gh) {
                let name = method.as_str();
                let service = ["files.", "git.", "gh.", "terminals.", "controllerCli.", "projects.",
                    "apiProviders.", "executor.", "script."]
                    .iter().any(|prefix| name.starts_with(prefix));
                let request = if name.starts_with("files.") {
                    json!({"projectPath": path, "filePath": "missing", "parentPath": path, "name": ""})
                } else {
                    Value::Null
                };
                let call = ExecutorRpcRequest {
                    id: "request".into(),
                    seq: 1,
                    integration_id: if service { "" } else { "shell" }.into(),
                    method,
                    request: Opaque::from_value(request),
                };
                let result = server
                    .handle(&call, CancellationToken::new(), Some(&bulk), Rc::new(|_| {}))
                    .await;
                let error = result.as_ref().err().and_then(|err| err.downcast_ref::<AgentCallError>());
                assert_ne!(error.map(|err| err.message.as_str()), Some("Unknown integration"), "{name}");
                assert_ne!(error.map(|err| err.message.as_str()), Some("Unknown history method"), "{name}");
                assert_ne!(
                    error.map(|err| err.message.as_str()),
                    Some(format!("Unknown executor RPC method: {name}").as_str()),
                    "{name}",
                );
            }
            server.dispose();
            api.dispose().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn distinguishes_unknown_integration_from_cancellation_and_disposal() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let project = tempfile::tempdir().unwrap();
            let executor = Executor::start(ExecutorOptions {
                executor_id: "local".into(),
                project_base_path: project.path().to_str().unwrap().into(),
                protected_roots: Default::default(),
                terminal_runtime_id: None,
                user_shell: None,
                child_environment: None,
                integrations: None,
            })
            .await
            .unwrap();
            let api = executor.api();
            let signal = CancellationToken::new();
            let unknown = resolve_worker_integration(api.as_ref(), "missing", signal.clone())
                .await
                .err()
                .unwrap();
            let unknown = unknown.downcast_ref::<AgentCallError>().unwrap();
            assert_eq!(unknown.outcome, AgentDeliveryOutcome::NotDispatched);
            assert_eq!(
                unknown.code,
                AgentIntegrationErrorCode::OPERATION_UNSUPPORTED
            );
            assert_eq!(unknown.message, "Unknown integration");

            let cancelled = CancellationToken::new();
            cancelled.cancel();
            let error = resolve_worker_integration(api.as_ref(), "missing", cancelled)
                .await
                .err()
                .unwrap();
            let error = error.downcast_ref::<NamedError>().unwrap();
            assert_eq!(error.name, "AbortError");
            assert_eq!(error.message, "The operation was aborted.");

            api.dispose().await.unwrap();
            let error = resolve_worker_integration(api.as_ref(), "missing", signal)
                .await
                .err()
                .unwrap();
            let error = error.downcast_ref::<AgentCallError>().unwrap();
            assert_eq!(error.outcome, AgentDeliveryOutcome::NotDispatched);
            assert_eq!(error.code, AgentIntegrationErrorCode::UNAVAILABLE);
            assert_eq!(error.message, "Executor is disposed");
        })
        .await;
}
