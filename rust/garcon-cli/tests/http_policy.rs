use std::{path::Path, process::ExitCode};

use garcon_cli::{
    chat_export::{ExportCliCommand, run_chat_export},
    chat_handoff::{HandoffCliCommand, run_chat_handoff},
    chat_read::{ReadCliCommand, run_chat_read},
    chat_wait::{WaitCliCommand, run_chat_wait},
    connection_options::CliConnectionOptions,
    discovery::{RuntimeDiscoveryOptions, discover_runtime},
    errors::CliError,
    executor_args::{EXECUTOR_STRING_OPTIONS, parse_executor_cli_command},
    executor_commands::run_executor_command,
    garcon_client::GarconClient,
    output::CliOutput,
    parse_options::{OptionSpec, OptionType, parse_options},
    receipt_poller::SystemReceiptPollerDependencies,
    schedule_args::parse_schedule_cli_command,
    schedule_commands::run_schedule_command,
    shared_options::SHARED_PARSE_OPTIONS,
};
use garcon_contract::{
    chat_export_contracts::{TranscriptExportCategory, TranscriptExportFormat},
    chat_id::parse_chat_id,
    cli_runtime_paths::RuntimeSelection,
};
use tokio::process::Command;

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let mut args = std::env::args().skip(1);
    if args.next().as_deref() == Some("--http-policy") {
        let config = args.next().expect("fixture root");
        return run_child(&config, &args.collect::<Vec<_>>()).await;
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

async fn run_child(config: &str, args: &[String]) -> ExitCode {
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
        if !args.is_empty() {
            let argv = args.iter().map(String::as_str).collect::<Vec<_>>();
            let connection = CliConnectionOptions {
                config_dir: config.into(),
                runtime: RuntimeSelection::Controller,
                server_url: None,
            };
            if argv[0] == "wait" {
                let parsed = parse_options(
                    &argv,
                    &[
                        OptionSpec::new("turn", OptionType::String),
                        OptionSpec::new("json", OptionType::Boolean),
                    ],
                )
                .unwrap();
                run_chat_wait(
                    &WaitCliCommand {
                        connection,
                        chat_id: parse_chat_id(&serde_json::json!(parsed.positionals[1])).unwrap(),
                        turn_id: parsed.text("turn").unwrap().into(),
                        json: parsed.flag("json"),
                    },
                    &client,
                    &mut CliOutput::for_process(),
                    None,
                    &SystemReceiptPollerDependencies,
                )
                .await
                .map_err(|error| {
                    let diagnostic = error.diagnostic();
                    CliError::new(
                        diagnostic.phase,
                        diagnostic.message.clone(),
                        diagnostic.exit_code,
                    )
                })?;
                return Ok(false);
            }
            if matches!(argv[0], "export" | "handoff" | "read") {
                let parsed = parse_options(
                    &argv,
                    &[
                        OptionSpec::new("output", OptionType::String),
                        OptionSpec::new("exclude", OptionType::Multiple),
                        OptionSpec::new("include", OptionType::Multiple),
                        OptionSpec::new("force", OptionType::Boolean),
                        OptionSpec::new("json", OptionType::Boolean),
                        OptionSpec::new("transcript-view-id", OptionType::String),
                        OptionSpec::new("context-window-size", OptionType::String),
                    ],
                )
                .unwrap();
                let chat_id = parse_chat_id(&serde_json::json!(parsed.positionals[1])).unwrap();
                let output_path = parsed.text("output").map(str::to_owned);
                let mut output = CliOutput::for_process();
                let result = match argv[0] {
                    "export" => {
                        run_chat_export(
                            &ExportCliCommand {
                                connection,
                                chat_id,
                                format: TranscriptExportFormat::Markdown,
                                exclusions: parsed
                                    .repeated("exclude")
                                    .iter()
                                    .map(|_| TranscriptExportCategory::ToolCalls)
                                    .collect(),
                                output_path,
                                force: parsed.flag("force"),
                            },
                            &client,
                            &mut output,
                            config,
                            None,
                        )
                        .await
                    }
                    "handoff" => {
                        run_chat_handoff(
                            &HandoffCliCommand {
                                connection,
                                chat_id,
                                context_window_tokens: parsed
                                    .text("context-window-size")
                                    .map_or(131_072, |value| value.parse().unwrap()),
                                output_path,
                                force: parsed.flag("force"),
                            },
                            &client,
                            &mut output,
                            config,
                            None,
                        )
                        .await
                    }
                    _ => {
                        run_chat_read(
                            &ReadCliCommand {
                                connection,
                                chat_id,
                                anchor_ordinal: parsed.positionals[2].parse().unwrap(),
                                before_context: 5,
                                after_context: 5,
                                included_categories: parsed
                                    .repeated("include")
                                    .iter()
                                    .map(|_| TranscriptExportCategory::Reasoning)
                                    .collect(),
                                transcript_view_id: parsed
                                    .text("transcript-view-id")
                                    .map(str::to_owned),
                                json: parsed.flag("json"),
                            },
                            &client,
                            &mut output,
                            None,
                        )
                        .await
                    }
                };
                result.map_err(|error| {
                    let diagnostic = error.diagnostic();
                    CliError::new(
                        diagnostic.phase,
                        diagnostic.message.clone(),
                        diagnostic.exit_code,
                    )
                })?;
                return Ok(false);
            }
            if argv.first() == Some(&"executor") {
                let specs = SHARED_PARSE_OPTIONS
                    .iter()
                    .copied()
                    .chain(
                        EXECUTOR_STRING_OPTIONS
                            .iter()
                            .chain([&"provider", &"output"])
                            .map(|&name| OptionSpec::new(name, OptionType::String)),
                    )
                    .chain([OptionSpec::new("json", OptionType::Boolean)])
                    .collect::<Vec<_>>();
                let parsed = parse_options(&argv, &specs).unwrap();
                let command = parse_executor_cli_command(&parsed, connection, config)?;
                run_executor_command(
                    &command,
                    &client,
                    &mut CliOutput::for_process(),
                    None,
                    || {},
                )
                .await
                .map_err(|error| {
                    let diagnostic = error.diagnostic();
                    CliError::new(
                        diagnostic.phase,
                        diagnostic.message.clone(),
                        diagnostic.exit_code,
                    )
                })?;
                return Ok(false);
            }
            let parsed = parse_options(
                &argv,
                &[
                    OptionSpec::new("json", OptionType::Boolean),
                    OptionSpec::new("limit", OptionType::String),
                    OptionSpec::new("definition", OptionType::String),
                    OptionSpec::new("expected-revision", OptionType::String),
                ],
            )
            .unwrap();
            let command = parse_schedule_cli_command(&parsed, connection)?;
            run_schedule_command(
                &command,
                &client,
                &mut CliOutput::for_process(),
                None,
                || {},
            )
            .await
            .map_err(|error| {
                let diagnostic = error.diagnostic();
                CliError::new(
                    diagnostic.phase,
                    diagnostic.message.clone(),
                    diagnostic.exit_code,
                )
            })?;
            return Ok(false);
        }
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
        Ok::<_, CliError>(true)
    }
    .await;
    match result {
        Ok(true) => {
            println!("{{\n  \"agents\": []\n}}");
            ExitCode::SUCCESS
        }
        Ok(false) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{}: {error}", error.phase);
            ExitCode::from(error.exit_code as u8)
        }
    }
}
