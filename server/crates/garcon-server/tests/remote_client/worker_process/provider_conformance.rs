//! Native counterpart to server/legacy/server/remote/__tests__/integration-conformance.test.ts.

use std::{path::Path, rc::Rc};

use garcon_base::executor_connection_url::{create_executor_secret, executor_connection_url};
use garcon_executor::{Executor, ExecutorIntegrationOptions, ExecutorOptions};
use garcon_interface::{
    execution::AgentPrepareProjectPathUpdateRequest,
    execution_runtime::{ExecutionRuntimeApi, ExecutorAvailability},
    integration::AGENT_INTEGRATION_API_VERSION,
    terminals::TerminalAuthority,
    testing::{AgentIntegrationConformanceOptions, run_agent_integration_conformance},
    transcript::AgentChatReference,
};
use garcon_link::{
    link_handshake::LinkRole,
    websocket_link::{WebSocketLink, WebSocketLinkOptions},
};
use tokio::{process::Child, sync::Notify, task::LocalSet, time::timeout};

use super::{FIRST, LIMIT, Worker, remote_client, worker_command};

async fn dial_controller(root: &Path) -> (Child, Rc<WebSocketLink>) {
    let secret = create_executor_secret().unwrap();
    let mut options = WebSocketLinkOptions::new(LinkRole::Controller, secret.clone());
    options.executor_id = Some(FIRST.into());
    options.no_tls = true;
    let link = WebSocketLink::new(options).unwrap();
    let address = link.listen(0, "0.0.0.0", None).await.unwrap();
    let address = address.replace("0.0.0.0", "127.0.0.1");
    let mut child = worker_command(root);
    child
        .env(
            "GARCON_CONTROLLER_URL",
            executor_connection_url(&address, &secret).unwrap(),
        )
        .arg("--no-tls")
        .arg("--config-dir")
        .arg(root.join("config"))
        .arg("--project-base-dir")
        .arg(root);
    (child.spawn().unwrap(), link)
}

async fn assert_conforms(executor: &dyn ExecutionRuntimeApi, local: &dyn ExecutionRuntimeApi) {
    let info = executor.get_info(None).await.unwrap();
    let original = local.get_info(None).await.unwrap();
    assert_eq!(info.integration_ids, original.integration_ids);
    assert!(!info.integration_ids.is_empty());
    assert_eq!(info.services, original.services);
    assert!(
        info.services.files && info.services.terminals && info.services.git && info.services.gh
    );
    assert_eq!(
        info.services.directory_creation,
        garcon_runtime::files::directory_creation::descriptor_paths_directory().is_some()
    );
    for id in &info.integration_ids {
        let integration = executor.get_agent_integration(id, None).await.unwrap();
        let native = local.get_agent_integration(id, None).await.unwrap();
        assert_eq!(
            integration.literal_execution, native.literal_execution,
            "{id}"
        );
        assert_eq!(
            integration.readiness.is_some(),
            native.readiness.is_some(),
            "{id}"
        );
        if id == "shell" {
            let project = info.project_base_path.clone();
            let request = AgentPrepareProjectPathUpdateRequest {
                next_project_path: project.clone(),
                chat: AgentChatReference {
                    chat_id: "1783725900000000".into(),
                    agent_id: id.clone(),
                    agent_session_id: None,
                    project_path: project,
                    model: "sh".into(),
                    native_session: None,
                    carry_over_revision: String::new(),
                    native_seed_receipt: None,
                    settings: integration.settings.defaults().unwrap(),
                },
            };
            let facet = integration.project_path_updates.as_ref().unwrap();
            let _ = facet.prepare(request.clone(), None).await.unwrap();
            assert!(facet.prepare(request, None).await.unwrap().is_none());
        }
        run_agent_integration_conformance(AgentIntegrationConformanceOptions {
            integration_id: id,
            api_version: AGENT_INTEGRATION_API_VERSION,
            integration: &integration,
        })
        .await
        .unwrap_or_else(|error| panic!("{id}: {error}"));
        let again = executor.get_agent_integration(id, None).await.unwrap();
        assert!(Rc::ptr_eq(&integration, &again));
    }
    executor.get_files_service(None).await.unwrap();
    executor.get_git_service(None).await.unwrap();
    executor.get_gh_service(None).await.unwrap();
    let terminals = executor.get_terminal_service(None).await.unwrap();
    let listed = terminals
        .list(
            TerminalAuthority {
                key: "synthetic-principal".into(),
                expires_at_ms: None,
            },
            None,
        )
        .await
        .unwrap();
    assert!(listed.success && listed.terminals.is_empty());
    assert!(listed.terminal_runtime_id.is_some() && listed.attachment_epoch.is_some());
}

#[tokio::test]
async fn every_shipped_integration_conforms_on_local_and_in_both_dial_directions() {
    LocalSet::new()
        .run_until(async {
            for worker_dials in [false, true] {
                timeout(LIMIT, async {
                    let root = tempfile::tempdir().unwrap();
                    let local_root = tempfile::tempdir().unwrap();
                    let local_path = local_root.path().to_str().unwrap().to_owned();
                    let local_executor = Executor::start(ExecutorOptions {
                        executor_id: "local".into(),
                        project_base_path: local_path.clone(),
                        terminal_runtime_id: None,
                        user_shell: None,
                        child_environment: Some(Vec::new().into()),
                        integrations: Some(ExecutorIntegrationOptions {
                            workspace_dir: local_path,
                            resolve_credential: Rc::new(|_| Box::pin(async { Ok(None) })),
                        }),
                    })
                    .await
                    .unwrap();
                    let local = local_executor.api();
                    let (mut child, link, address, _stdout) = if worker_dials {
                        let (child, link) = dial_controller(root.path()).await;
                        (child, link, None, None)
                    } else {
                        let worker = Worker::start(root.path()).await;
                        let link = worker.controller(FIRST);
                        (worker.child, link, Some(worker.url), Some(worker.stdout))
                    };
                    let client =
                        remote_client(link.clone(), FIRST, Rc::new(|error| panic!("{error}")));
                    let ready = Rc::new(Notify::new());
                    let _availability = client.on_availability_changed(Rc::new({
                        let ready = ready.clone();
                        move |availability| {
                            if availability == ExecutorAvailability::Ready {
                                ready.notify_one();
                            }
                        }
                    }));
                    if let Some(address) = address {
                        link.dial(&address).unwrap();
                    }
                    if client.availability() != ExecutorAvailability::Ready {
                        ready.notified().await;
                    }
                    assert_conforms(local.as_ref(), local.as_ref()).await;
                    assert_conforms(client.as_ref(), local.as_ref()).await;
                    client.dispose().await.unwrap();
                    link.dispose().await;
                    local.dispose().await.unwrap();
                    child.kill().await.unwrap();
                })
                .await
                .expect("provider conformance did not finish");
            }
        })
        .await;
}
