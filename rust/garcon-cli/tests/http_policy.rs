use std::{path::Path, process::ExitCode};

use garcon_cli::{
    automation_output::{
        CliAutomationContext, add_row_json_envelope, resume_async_json_envelope, stop_json_envelope,
    },
    catalog_selection::{RequestedModelSelection, RequestedStartSelection},
    chat_control::{ResumeChatAsyncInput, resume_chat_async, stop_chat},
    chat_export::{ExportCliCommand, run_chat_export},
    chat_fork::{ChatForkDependencies, create_fork, settle_fork_run, submit_fork_run},
    chat_handoff::{HandoffCliCommand, run_chat_handoff},
    chat_metadata::{ChatMetadataCommand, run_chat_metadata},
    chat_permission::{PermissionControl, PermissionDecision, run_permission_decision},
    chat_read::{ReadCliCommand, run_chat_read},
    chat_row::{AddRowCliCommand, add_row, write_added_row},
    chat_search::{SearchCliCommand, run_chat_search},
    chat_status::{StatusCliCommand, run_chat_status},
    chat_wait::{WaitCliCommand, run_chat_wait},
    connection_options::CliConnectionOptions,
    consultation::{
        ConsultationDependencies, ConsultationInvocation, ConsultationOptions, ResumeInvocation,
        StartInvocation, run_consultation, start_consultation_async, title_update_result,
    },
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
    terminal_receipt::write_terminal_result,
    ticket_args::{parse_ticket_cli_command, ticket_parse_options},
    ticket_commands::{apply_ticket_stdin, run_ticket_command},
    ticket_stdin::read_ticket_stdin,
    transcript_search::{TranscriptSearchAction, run_transcript_search_administration},
};
use garcon_contract::{
    chat_export_contracts::{TranscriptExportCategory, TranscriptExportFormat},
    chat_id::parse_chat_id,
    chat_search::ChatSearchSort,
    cli_presentation::{CliBodyDisclosure, CliPresentation, CliRowFormat},
    cli_runtime_paths::RuntimeSelection,
    executors::UpdateExecutorRequest,
    native_session_lookup::NativeSessionLookupRequest,
};
use garcon_js::OptionalNullable;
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
        if let [verb, id] = args
            && verb == "reserved-executor-id"
        {
            let diagnostic = |error: garcon_cli::garcon_client::GarconClientError| {
                let error = error.diagnostic();
                CliError::new(error.phase, error.message.clone(), error.exit_code)
            };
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
                .await
                .map_err(diagnostic)?;
            client.delete_executor(id, None).await.map_err(diagnostic)?;
            client
                .get_executor_connection(id, None)
                .await
                .map_err(diagnostic)?;
            return Ok(false);
        }
        if !args.is_empty() {
            let argv = args.iter().map(String::as_str).collect::<Vec<_>>();
            let connection = CliConnectionOptions {
                config_dir: config.into(),
                runtime: RuntimeSelection::Controller,
                server_url: None,
            };
            if matches!(
                argv[0],
                "search"
                    | "transcript-search"
                    | "lookup-native-session"
                    | "pin"
                    | "unpin"
                    | "archive"
                    | "unarchive"
                    | "set-parent"
                    | "set-tags"
                    | "rename"
                    | "add-row"
            ) {
                run_chat_operation(&argv, connection, &client)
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
            if argv[0] == "ticket" {
                let specs = ticket_parse_options()
                    .chain([OptionSpec::new("json", OptionType::Boolean)])
                    .collect::<Vec<_>>();
                let parsed = parse_options(&argv, &specs).unwrap();
                let mut command = parse_ticket_cli_command(&parsed, connection, config)?;
                if command.reads_body_from_stdin {
                    let text = read_ticket_stdin(tokio::io::stdin(), None).await?;
                    command = apply_ticket_stdin(command, &text)?;
                }
                run_ticket_command(
                    &command,
                    &client,
                    &mut CliOutput::for_process(),
                    None,
                    || {},
                )
                .await
                .map_err(|error| {
                    let error = error.diagnostic();
                    CliError::new(error.phase, error.message.clone(), error.exit_code)
                })?;
                return Ok(false);
            }
            if argv[0] == "status" {
                let parsed = parse_options(
                    &argv,
                    &[
                        OptionSpec::new("messages", OptionType::String),
                        OptionSpec::new("json", OptionType::Boolean),
                    ],
                )
                .unwrap();
                run_chat_status(
                    &StatusCliCommand {
                        connection,
                        chat_id: parse_chat_id(&serde_json::json!(parsed.positionals[1])).unwrap(),
                        message_limit: parsed
                            .text("messages")
                            .map_or(10, |value| value.parse().unwrap()),
                        json: parsed.flag("json"),
                    },
                    &client,
                    &mut CliOutput::for_process(),
                    None,
                )
                .await
                .map_err(|error| {
                    let error = error.diagnostic();
                    CliError::new(error.phase, error.message.clone(), error.exit_code)
                })?;
                return Ok(false);
            }
            if matches!(
                argv[0],
                "resume-async" | "stop" | "permission-decision" | "permission-answer"
            ) {
                run_control_command(&argv, &client).await?;
                return Ok(false);
            }
            if matches!(argv[0], "fork" | "fork-async") {
                run_fork_command(&argv, &client).await?;
                return Ok(false);
            }
            if matches!(argv[0], "start" | "start-async" | "resume") {
                run_consultation_command(&argv, &client)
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

async fn run_chat_operation(
    argv: &[&str],
    connection: CliConnectionOptions,
    client: &GarconClient,
) -> Result<(), garcon_cli::garcon_client::GarconClientError> {
    let parsed = parse_options(
        argv,
        &[
            OptionSpec::new("json", OptionType::Boolean),
            OptionSpec::new("filter", OptionType::String),
            OptionSpec::new("offset", OptionType::String),
            OptionSpec::new("snippets", OptionType::String),
            OptionSpec::new("agent", OptionType::String),
            OptionSpec::new("type", OptionType::String),
            OptionSpec::new("tag", OptionType::Multiple),
            OptionSpec::new("clear", OptionType::Boolean),
        ],
    )
    .unwrap();
    let mut output = CliOutput::for_process();
    let json = parsed.flag("json");
    let context = CliAutomationContext {
        workspace: client.workspace_name.as_deref(),
        server_instance_id: client.server_instance_id(),
    };
    let chat_id = |value| parse_chat_id(&serde_json::json!(value)).unwrap();
    match argv[0] {
        "search" => {
            run_chat_search(
                &SearchCliCommand {
                    connection,
                    query: parsed.positionals[1].into(),
                    filter: parsed.text("filter").unwrap_or("").into(),
                    sort: ChatSearchSort::Relevance,
                    limit: 20,
                    offset: parsed.text("offset").map_or(0, |n| n.parse().unwrap()),
                    snippet_limit: parsed.text("snippets").map_or(3, |n| n.parse().unwrap()),
                    json,
                },
                client,
                &mut output,
                None,
            )
            .await
        }
        "transcript-search" => {
            run_transcript_search_administration(
                match parsed.positionals[1] {
                    "status" => TranscriptSearchAction::Status,
                    "rebuild" => TranscriptSearchAction::Rebuild,
                    "enable" => TranscriptSearchAction::Enable,
                    _ => TranscriptSearchAction::Disable,
                },
                json,
                client,
                &mut output,
                None,
            )
            .await
        }
        "lookup-native-session" => {
            let response = client
                .lookup_native_session(
                    &NativeSessionLookupRequest {
                        native_session_id: parsed.positionals[1].into(),
                        executor_id: None,
                        agent: parsed.text("agent").map(str::to_owned),
                    },
                    None,
                )
                .await?;
            output.result(response.as_str()).unwrap();
            Ok(())
        }
        "add-row" => {
            let response = add_row(
                &AddRowCliCommand {
                    chat_id: chat_id(parsed.positionals[1]),
                    presentation: CliPresentation::Notice,
                    format: CliRowFormat::Plain,
                    disclosure: CliBodyDisclosure::Expanded,
                    title: None,
                },
                parsed.positionals[2],
                client,
                None,
                || uuid::Uuid::new_v4().to_string(),
            )
            .await?;
            if json {
                output
                    .result(
                        &serde_json::to_string_pretty(&add_row_json_envelope(context, &response))
                            .unwrap(),
                    )
                    .unwrap();
            } else {
                write_added_row(&response, &mut output)?;
            }
            Ok(())
        }
        verb => {
            let command = match verb {
                "pin" | "unpin" => ChatMetadataCommand::Pin(verb == "pin"),
                "archive" | "unarchive" => ChatMetadataCommand::Archive(verb == "archive"),
                "set-parent" => ChatMetadataCommand::SetParent(
                    parsed.positionals.get(2).map(|value| chat_id(*value)),
                ),
                "set-tags" => ChatMetadataCommand::SetTags(
                    parsed
                        .repeated("tag")
                        .iter()
                        .map(|value| (*value).to_owned())
                        .collect(),
                ),
                "rename" => ChatMetadataCommand::Rename(parsed.positionals[2].into()),
                _ => unreachable!(),
            };
            run_chat_metadata(
                &command,
                &chat_id(parsed.positionals[1]),
                json,
                client,
                &mut output,
                None,
            )
            .await
        }
    }
}

async fn run_control_command(argv: &[&str], client: &GarconClient) -> Result<(), CliError> {
    let parsed = parse_options(
        argv,
        &[
            OptionSpec::new("json", OptionType::Boolean),
            OptionSpec::new("allow-steer", OptionType::Boolean),
            OptionSpec::new("run", OptionType::String),
            OptionSpec::new("server-instance", OptionType::String),
            OptionSpec::new("answers", OptionType::String),
        ],
    )
    .unwrap();
    let chat_id = parse_chat_id(&serde_json::json!(parsed.positionals[1])).unwrap();
    let context = CliAutomationContext {
        workspace: client.workspace_name.as_deref(),
        server_instance_id: client.server_instance_id(),
    };
    let diagnostic = |error: garcon_cli::garcon_client::GarconClientError| {
        let error = error.diagnostic();
        CliError::new(error.phase, error.message.clone(), error.exit_code)
    };
    let create_id = || uuid::Uuid::new_v4().to_string();
    let mut output = CliOutput::for_process();
    match argv[0] {
        "resume-async" => {
            let result = resume_chat_async(
                ResumeChatAsyncInput {
                    chat_id: &chat_id,
                    content: parsed.positionals[2],
                    allow_steer: parsed.flag("allow-steer"),
                    user_message_presentation: None,
                },
                client,
                None,
                create_id,
            )
            .await
            .map_err(diagnostic)?;
            if parsed.flag("json") {
                let value = resume_async_json_envelope(context, &result.response, result.delivery);
                output
                    .result(&serde_json::to_string_pretty(&value).unwrap())
                    .unwrap();
            } else {
                output
                    .sent(
                        chat_id.as_str(),
                        result.delivery,
                        &result.response.accepted.turn_id,
                    )
                    .unwrap();
            }
        }
        "stop" => {
            let response = stop_chat(&chat_id, client, None, create_id)
                .await
                .map_err(diagnostic)?;
            let value = stop_json_envelope(context, &response)?;
            output
                .result(&serde_json::to_string_pretty(&value).unwrap())
                .unwrap();
        }
        "permission-answer" | "permission-decision" => {
            let control = PermissionControl {
                chat_id,
                permission_occurrence_id: parsed.positionals[2].into(),
                run_id: parsed.text("run").unwrap().into(),
                server_instance_id: parsed.text("server-instance").unwrap().into(),
            };
            let decision = if let Some(answers) = parsed.text("answers") {
                PermissionDecision::Answer(garcon_js::json::from_str(answers).unwrap())
            } else {
                PermissionDecision::Boolean(parsed.positionals[3] == "allow")
            };
            run_permission_decision(
                &control,
                &decision,
                parsed.flag("json"),
                client,
                &mut output,
                None,
            )
            .await
            .map_err(diagnostic)?;
        }
        _ => unreachable!(),
    }
    Ok(())
}

async fn run_fork_command(argv: &[&str], client: &GarconClient) -> Result<(), CliError> {
    let parsed = parse_options(
        argv,
        &[OptionSpec::new("allow-handoff-fork", OptionType::Boolean)],
    )
    .unwrap();
    let source = parse_chat_id(&serde_json::json!(parsed.positionals[1])).unwrap();
    let deps = ChatForkDependencies::default();
    let diagnostic = |error: garcon_cli::garcon_client::GarconClientError| {
        let error = error.diagnostic();
        CliError::new(error.phase, error.message.clone(), error.exit_code)
    };
    let allow = parsed.flag("allow-handoff-fork");
    let mut output = CliOutput::for_process();
    if let Some(prompt) = parsed.positionals.get(2) {
        let response = submit_fork_run(&source, allow, prompt, client, None, &deps, |_| {})
            .await
            .map_err(diagnostic)?;
        output
            .accepted(
                response.accepted.chat_id.as_str(),
                &response.accepted.turn_id,
            )
            .unwrap();
        if argv[0] == "fork" {
            let settled = settle_fork_run(source, response, client, None, deps.poller)
                .await
                .map_err(diagnostic)?;
            write_terminal_result(&settled.turn_receipt, &mut output).unwrap();
        }
    } else {
        let response = create_fork(&source, allow, client, None, &deps, |_| {})
            .await
            .map_err(diagnostic)?;
        output
            .result(&format!("chat id: {}", response.chat.id))
            .unwrap();
    }
    Ok(())
}

async fn run_consultation_command(
    argv: &[&str],
    client: &GarconClient,
) -> Result<(), garcon_cli::garcon_client::GarconClientError> {
    let parsed = parse_options(
        argv,
        &[
            OptionSpec::new("cwd", OptionType::String),
            OptionSpec::new("agent", OptionType::String),
            OptionSpec::new("model", OptionType::String),
            OptionSpec::new("title", OptionType::String),
            OptionSpec::new("tag", OptionType::Multiple),
        ],
    )
    .unwrap();
    let selection = RequestedModelSelection {
        model: parsed.text("model").unwrap().into(),
        provider_id: OptionalNullable::ABSENT,
        endpoint_id: None,
    };
    let options = ConsultationOptions {
        title: parsed.text("title").map(str::to_owned),
        additional_tags: parsed
            .repeated("tag")
            .iter()
            .map(|tag| (*tag).to_owned())
            .collect(),
        user_message_presentation: None,
    };
    let deps = ConsultationDependencies::default();
    let mut output = CliOutput::for_process();
    let prompt = parsed.positionals.last().unwrap();
    if argv[0] == "resume" {
        let invocation = ResumeInvocation {
            chat_id: parse_chat_id(&serde_json::json!(parsed.positionals[1])).unwrap(),
            agent_id: parsed.text("agent").map(str::to_owned),
            model_selection: Some(selection),
            modes: Default::default(),
            options,
        };
        return run_consultation(
            ConsultationInvocation::Resume(&invocation),
            prompt,
            client,
            &mut output,
            None,
            &deps,
        )
        .await;
    }
    let invocation = StartInvocation {
        selection: RequestedStartSelection {
            agent_id: parsed.text("agent").unwrap().into(),
            model_selection: selection,
            modes: Default::default(),
        },
        cwd: parsed.text("cwd").unwrap().into(),
        executor_id: None,
        parent_chat_id: None,
        ordered_preamble_ids: None,
        options,
    };
    if argv[0] == "start-async" {
        let result = start_consultation_async(&invocation, prompt, client, None, &deps).await?;
        output
            .accepted(
                result.accepted.accepted.chat_id.as_str(),
                &result.accepted.accepted.turn_id,
            )
            .unwrap();
        return title_update_result(result.title_update);
    }
    run_consultation(
        ConsultationInvocation::Start(&invocation),
        prompt,
        client,
        &mut output,
        None,
        &deps,
    )
    .await
}
