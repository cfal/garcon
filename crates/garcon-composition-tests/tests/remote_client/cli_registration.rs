use crate::support::{
    cli_calls::{TAGGED_CHAT, call_every_client_method},
    remote_faults::LIMIT,
};

use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

use garcon_chats::store::{ChatRegistry, NewChatRegistryEntry};
use garcon_cli::client::{
    GarconClient, GarconClientError,
    discovery::{RuntimeDiscoveryOptions, discover_runtime},
};
use garcon_contract::{cli_runtime_paths::RuntimeSelection, preambles::ChatPreambleSelection};
use garcon_controller::{
    config::{ConfigEnvironment, parse_server_config},
    server::Controller,
    workspace_version::open_workspace,
};
use garcon_link::cli_protocol::CLI_OPERATIONS;
use tokio::task::LocalSet;

#[tokio::test]
async fn every_cli_operation_reaches_a_shared_handler_in_the_production_router() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let project = root.path().canonicalize().unwrap();
            let project = project.to_str().unwrap();
            let config = parse_server_config(
                &[
                    "--port=0".to_owned(),
                    "--bind-address=127.0.0.1".to_owned(),
                    format!("--config-dir={project}/config"),
                    format!("--workspace-dir={project}/workspace"),
                ],
                &ConfigEnvironment {
                    variables: &BTreeMap::new(),
                    server_root: project,
                    process_home: project,
                },
            )
            .unwrap();
            let workspace = config.workspace_dir.clone();
            tokio::fs::create_dir_all(&workspace).await.unwrap();
            open_workspace(&workspace).await.unwrap();
            seed_tagged_chat(&workspace, project).await;
            let config_dir = config.config_dir.clone();
            let controller = Controller::start_without_local(config).await.unwrap();
            let unanswered = tokio::time::timeout(LIMIT, calls_no_handler_answered(&config_dir))
                .await
                .expect("CLI calls to the production router timed out");
            controller.shutdown().await.unwrap();
            assert!(
                unanswered.is_empty(),
                "CLI operations no shared handler answered: {unanswered:#?}"
            );
        })
        .await;
}

async fn seed_tagged_chat(workspace: &Path, project: &str) {
    let registry = ChatRegistry::open(workspace).await.unwrap();
    registry
        .add_chat(NewChatRegistryEntry::new(
            TAGGED_CHAT.parse().unwrap(),
            "fixture".into(),
            "synthetic".into(),
            project.into(),
            ChatPreambleSelection {
                revision: 0,
                ordered_preamble_ids: vec![],
            },
        ))
        .unwrap();
    registry.flush().await.unwrap();
}

async fn calls_no_handler_answered(config_dir: &Path) -> Vec<String> {
    let discovered = discover_runtime(RuntimeDiscoveryOptions {
        config_dir: config_dir.to_str().unwrap(),
        runtime: RuntimeSelection::Controller,
        signal: None,
    })
    .await
    .unwrap();
    let client = GarconClient::new(discovered.connection);
    let mut sent = BTreeSet::<&str>::new();
    let mut unanswered = Vec::new();
    call_every_client_method(&client, |call| {
        sent.extend(call.operations);
        match call.result {
            Ok(()) => {}
            Err(error) if call.operations.len() == 1 && handler_answered(&error) => {}
            Err(error) => {
                unanswered.push(format!("{} {:?}: {error:?}", call.method, call.operations))
            }
        }
    })
    .await;
    assert_eq!(
        sent,
        CLI_OPERATIONS
            .iter()
            .map(|operation| operation.as_str())
            .collect()
    );
    unanswered
}

fn handler_answered(error: &GarconClientError) -> bool {
    match error {
        GarconClientError::Http(error) => error.response_error.is_some(),
        GarconClientError::Cli(error) => error
            .cause
            .as_deref()
            .and_then(|cause| cause.downcast_ref::<GarconClientError>())
            .is_some_and(handler_answered),
        _ => false,
    }
}
