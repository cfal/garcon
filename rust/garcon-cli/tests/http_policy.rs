use std::{path::Path, process::ExitCode};

use garcon_cli::{
    discovery::{RuntimeDiscoveryOptions, discover_runtime},
    errors::CliError,
    garcon_client::GarconClient,
};
use garcon_contract::cli_runtime_paths::RuntimeSelection;
use tokio::process::Command;

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let mut args = std::env::args().skip(1);
    if args.next().as_deref() == Some("--http-policy") {
        let config = args.next().expect("fixture root");
        return run_child(&config).await;
    }
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap();
    let output = Command::new("bun")
        .current_dir(root)
        .arg("rust/garcon-cli/tests/oracles/http-policy.ts")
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

async fn run_child(config: &str) -> ExitCode {
    let result = async {
        let runtime = discover_runtime(
            RuntimeDiscoveryOptions {
                config_dir: config,
                runtime: RuntimeSelection::Controller,
                server_url: None,
                signal: None,
            },
            |message| eprintln!("{message}"),
        )
        .await?;
        let client = GarconClient::new(runtime.connection);
        client
            .get_model_catalog(None, None, None)
            .await
            .map_err(|error| {
                let diagnostic = error.diagnostic();
                CliError::new(
                    diagnostic.phase,
                    diagnostic.message.clone(),
                    diagnostic.exit_code,
                )
            })?;
        Ok::<_, CliError>(())
    }
    .await;
    match result {
        Ok(()) => {
            println!("{{\n  \"agents\": []\n}}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("{}: {error}", error.phase);
            ExitCode::from(error.exit_code as u8)
        }
    }
}
