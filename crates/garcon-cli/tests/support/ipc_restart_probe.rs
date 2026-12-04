use std::{
    io::{self, Write},
    path::Path,
};

use garcon_cli::{
    discovery::{RuntimeDiscoveryOptions, discover_runtime},
    garcon_client::{GarconClient, GarconClientError},
};
use garcon_contract::{
    cli_runtime_paths::RuntimeSelection,
    ticket_commands::{
        CreateProject, HttpTicketMutationRequest, TicketCreateFields, TicketMutationPayload,
    },
    tickets::TicketPriority,
};
use garcon_ipc::{Endpoint, Error, RuntimeKind};
use serde_json::{Value, json};

mod ipc_shared_operations;

#[cfg(windows)]
mod ipc_teardown_descendants;
#[cfg(windows)]
#[path = "ipc_restart_probe_windows.rs"]
mod windows_teardown;

fn report(event: Value) -> io::Result<()> {
    let mut stdout = io::stdout().lock();
    serde_json::to_writer(&mut stdout, &event)?;
    stdout.write_all(b"\n")?;
    stdout.flush()
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    #[cfg(windows)]
    match args.as_slice() {
        [mode, pid, config, role] if mode == "windows-forced-teardown" => {
            return windows_teardown::run(pid.parse()?, Path::new(config), role).await;
        }
        [mode, config, port] if mode == "windows-teardown-fixture" => {
            return windows_teardown::survivor_fixture(Path::new(config), port).await;
        }
        [mode, port] if mode == "windows-teardown-survivor" => {
            return Ok(windows_teardown::hold_survivor(port.parse()?)?);
        }
        _ => {}
    }
    let [config, role, operation, project] = args.as_slice() else {
        return Err(io::Error::other("expected config, role, operation and project").into());
    };
    let (runtime, kind) = match role.as_str() {
        "controller" => (RuntimeSelection::Controller, RuntimeKind::Controller),
        "executor" => (RuntimeSelection::Executor, RuntimeKind::Executor),
        _ => return Err(io::Error::other("invalid role").into()),
    };
    if let Some(operation) = operation.strip_prefix("invoke:") {
        return ipc_shared_operations::invoke(config, runtime, kind, operation, project).await;
    }
    let endpoint = Endpoint::resolve(Path::new(config), kind).await?;
    let generation = endpoint.connect(None).await?.generation;
    let discovered = discover_runtime(RuntimeDiscoveryOptions {
        config_dir: config,
        runtime,
        signal: None,
    })
    .await?;
    let client = GarconClient::new(discovered.connection);
    let bootstrap = match operation.as_str() {
        "read" | "create" => Some(client.get_ticket_bootstrap(None).await?),
        _ => None,
    };
    let request_id = uuid::Uuid::new_v4().to_string();
    report(json!({
        "event": "pinned", "endpointGeneration": generation.to_string(), "controllerInstance": client.server_instance_id(),
        "target": client.default_executor_id(), "workspaceName": client.workspace_name(),
        "storeId": bootstrap.as_ref().map(|value| &value.version.store_id), "requestId": request_id,
    }))?;
    if operation == "context" {
        return Ok(());
    }
    let mut release = String::new();
    if io::stdin().read_line(&mut release)? == 0 {
        return Ok(());
    }
    let result = match operation.as_str() {
        "read" => client.get_ticket_bootstrap(None).await.map(|_| ()),
        "create" => client
            .mutate_ticket(
                &HttpTicketMutationRequest {
                    request_id,
                    expected_store_id: bootstrap
                        .expect("create pins the ticket store")
                        .version
                        .store_id,
                    from_chat_id: None,
                    payload: TicketMutationPayload::Create {
                        input: TicketCreateFields {
                            title: "Stale invocation must not create this ticket".into(),
                            description: String::new(),
                            priority: TicketPriority::P2,
                            labels: vec![],
                            assignee: None,
                            parent_id: None,
                            project: CreateProject {
                                project: project.clone(),
                            },
                        },
                    },
                },
                None,
            )
            .await
            .map(|_| ()),
        "create-executor" => ipc_shared_operations::create_stale_executor(&client).await,
        _ => return Err(io::Error::other("invalid operation").into()),
    };
    let outcome = match result {
        Ok(()) => json!({ "kind": "success" }),
        Err(GarconClientError::BeforeDispatch(error)) => json!({
            "kind": "beforeDispatch", "message": error.message,
            "generationMismatch": matches!(error.cause.as_deref().and_then(|cause| cause.downcast_ref::<Error>()), Some(Error::GenerationMismatch)),
        }),
        Err(GarconClientError::Http(error)) => {
            json!({ "kind": "http", "status": error.status, "errorCode": error.error_code, "message": error.to_string() })
        }
        Err(error) => json!({ "kind": "other", "message": error.to_string() }),
    };
    report(json!({ "event": "result", "outcome": outcome }))?;
    Ok(())
}
