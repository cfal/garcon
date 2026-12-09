//! Native counterpart to legacy/server/remote/__tests__/integration-conformance.test.ts.

use std::{path::Path, rc::Rc};

use garcon_base::executor_connection_url::{create_executor_secret, executor_connection_url};
use garcon_contract::models::{AMP_MODELS, CODEX_MODELS, FACTORY_MODELS};
use garcon_interface::{
    execution::AgentPrepareProjectPathUpdateRequest,
    execution_runtime::{ExecutionRuntimeApi, ExecutorAvailability, ExecutorServices},
    integration::AGENT_INTEGRATION_API_VERSION,
    services::{AgentGenerationModel, AgentLiteralExecution},
    terminals::TerminalAuthority,
    testing::{AgentIntegrationConformanceOptions, run_agent_integration_conformance},
    transcript::AgentChatReference,
};
use garcon_js::Number;
use garcon_link::{
    link_handshake::LinkRole,
    websocket_link::{WebSocketLink, WebSocketLinkOptions},
};
use serde_json::json;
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

/// What a decoded integration manifest reports for one integration.
#[derive(Debug, PartialEq)]
struct Reported {
    id: String,
    literal_execution: Option<AgentLiteralExecution>,
    readiness: bool,
    generation: Option<AgentGenerationModel>,
}

/// The shipped roster in registration order, written out so that a facet the
/// codec drops in both dial directions still fails.
fn expected_roster() -> Vec<Reported> {
    let generation = |priority: f64, model: &str| {
        Some(AgentGenerationModel {
            priority: Number(priority),
            model: model.into(),
        })
    };
    let mut roster = Vec::from(
        [
            ("claude", generation(10.0, "haiku")),
            ("codex", generation(30.0, CODEX_MODELS.default)),
            ("direct-openai-responses-compatible", generation(40.0, "")),
            ("direct-openai-compatible", generation(50.0, "")),
            ("direct-anthropic-compatible", generation(20.0, "")),
            ("opencode", generation(60.0, "")),
            ("amp", generation(70.0, AMP_MODELS.default)),
            ("cursor", None),
            ("antigravity", None),
            ("factory", generation(80.0, FACTORY_MODELS.default)),
            ("pi", None),
        ]
        .map(|(id, generation)| Reported {
            id: id.into(),
            literal_execution: None,
            readiness: false,
            generation,
        }),
    );
    if cfg!(any(target_os = "linux", target_os = "macos")) {
        roster.push(Reported {
            id: "shell".into(),
            literal_execution: Some(AgentLiteralExecution {
                selection_label: "Mode".into(),
                input_format_by_model: json!({ "notes-markdown": "markdown" }).into(),
            }),
            readiness: true,
            generation: None,
        });
    }
    roster
}

async fn assert_conforms(executor: &dyn ExecutionRuntimeApi) -> Vec<Reported> {
    let info = executor.get_info(None).await.unwrap();
    assert_eq!(
        info.services,
        ExecutorServices {
            files: true,
            git: true,
            gh: true,
            terminals: true,
            directory_creation:
                garcon_runtime::files::directory_creation::descriptor_paths_directory().is_some(),
        }
    );
    let mut roster = Vec::new();
    for id in &info.integration_ids {
        let integration = executor.get_agent_integration(id, None).await.unwrap();
        roster.push(Reported {
            id: id.clone(),
            literal_execution: integration.literal_execution.clone(),
            readiness: integration.readiness.is_some(),
            generation: integration.catalog.generation().cloned(),
        });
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
    roster
}

#[tokio::test]
async fn every_shipped_integration_conforms_in_both_dial_directions() {
    LocalSet::new()
        .run_until(async {
            for worker_dials in [false, true] {
                let report = timeout(LIMIT, async {
                    let root = tempfile::tempdir().unwrap();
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
                    let report = assert_conforms(client.as_ref()).await;
                    client.dispose().await.unwrap();
                    link.dispose().await;
                    child.kill().await.unwrap();
                    report
                })
                .await
                .expect("provider conformance did not finish");
                assert_eq!(report, expected_roster(), "worker dials: {worker_dials}");
            }
        })
        .await;
}
