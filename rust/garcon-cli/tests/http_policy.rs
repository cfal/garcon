use std::{path::Path, process::ExitCode};

use garcon_cli::{
    discovery::{RuntimeDiscoveryOptions, discover_runtime},
    garcon_client::{GarconClient, GarconClientError},
};
use garcon_contract::{cli_runtime_paths::RuntimeSelection, executors::UpdateExecutorRequest};
use tokio::process::Command;

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    // The probe mode is named explicitly so that test-runner flags are never read as its arguments.
    if let [mode, config, id] = args.as_slice()
        && mode == "probe-reserved-executor-id"
    {
        return match probe_reserved_executor_id(config, id).await {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                let error = error.diagnostic();
                eprintln!("{}: {error}", error.phase);
                ExitCode::from(error.exit_code as u8)
            }
        };
    }
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap();
    let output = Command::new("bun")
        .current_dir(root)
        .arg("rust/garcon-cli/tests/oracles/http-policy.ts")
        .arg(env!("CARGO_BIN_EXE_garcon-cli"))
        .arg(std::env::current_exe().unwrap())
        .output()
        .await
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    ExitCode::SUCCESS
}

async fn probe_reserved_executor_id(config_dir: &str, id: &str) -> Result<(), GarconClientError> {
    let runtime = discover_runtime(
        RuntimeDiscoveryOptions {
            config_dir,
            runtime: RuntimeSelection::Controller,
            server_url: None,
            signal: None,
        },
        |message| eprintln!("{message}"),
    )
    .await?;
    let client = GarconClient::new(runtime.connection);
    client
        .update_executor(
            id,
            &UpdateExecutorRequest {
                allow_executor_management: None,
                label: Some("Synthetic".into()),
                enabled: None,
                allow_controller_cli: None,
                connection: None,
            },
            None,
        )
        .await?;
    client.delete_executor(id, None).await?;
    client.get_executor_connection(id, None).await?;
    Ok(())
}
