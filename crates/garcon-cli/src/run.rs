use std::{cell::Cell, io::Write, process::ExitCode};

use garcon_contract::{
    chat_id::ChatId,
    chat_stop::ChatStopOutcome,
    cli_runtime_paths::{RuntimeKind, RuntimeSelection},
    config_dir::ConfigDirectoryEnvironment,
};
use garcon_js::trim;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::{
    args::{
        CLI_HELP, CliInput, Command, ParsedCommand,
        browser::{apply_browser_stdin, read_browser_stdin},
        connection_options::CliConnectionOptions,
        executor::{apply_executor_connection_stdin, read_executor_connection_stdin},
        executor_path::is_absolute_executor_path,
        parse_cli_args,
        schedule::apply_schedule_definition_stdin,
        schedule_definition::read_schedule_definition_stdin,
        ticket_stdin::read_ticket_stdin,
    },
    client::{
        GarconClient, GarconClientError,
        discovery::{RuntimeDiscoveryOptions, discover_runtime},
    },
    commands::{
        browser::run_browser_command,
        catalog_query::run_catalog_query,
        chat_catalog::run_chat_catalog,
        chat_control::{ResumeChatAsyncInput, resume_chat_async, stop_chat},
        chat_export::run_chat_export,
        chat_fork::{ChatForkDependencies, create_fork, settle_fork_run, submit_fork_run},
        chat_handoff::run_chat_handoff,
        chat_metadata::run_chat_metadata,
        chat_permission::run_permission_decision,
        chat_read::run_chat_read,
        chat_row::{add_row, validate_add_row_content, write_added_row},
        chat_search::run_chat_search,
        chat_status::run_chat_status,
        chat_wait::run_chat_wait,
        consultation::{
            ConsultationDependencies, ConsultationInvocation, report_tag_mutation_outcome,
            run_consultation, settle_consultation, start_consultation_async, title_update_result,
        },
        executor::run_executor_command,
        receipt_poller::SystemReceiptPollerDependencies,
        schedule::run_schedule_command,
        ticket::{apply_ticket_stdin, run_ticket_command},
        transcript_search::{TranscriptSearchAction, run_transcript_search_administration},
    },
    errors::{CliError, CliErrorPhase, CliExitCode, argument_error},
    output::{
        CliOutput, ConfirmedStopOutcome,
        automation::{
            CliAutomationContext, add_row_json_envelope, fork_json_envelope,
            fork_run_json_envelope, resume_async_json_envelope, resume_json_envelope,
            start_async_json_envelope, start_json_envelope, stop_json_envelope,
        },
        terminal::terminal_line,
        terminal_receipt::{require_completed_turn_receipt, write_terminal_result},
    },
    read_prompt_stdin,
};
use serde_json::{Value, json};

#[derive(Default)]
struct Progress {
    submission_started: Cell<bool>,
    fork_target: Option<ChatId>,
}

#[derive(Clone, Copy)]
enum InterruptedCommand {
    None,
    Read,
    Schedule,
    Ticket,
    Executor,
    Browser,
    Consultation,
    ChatMutation,
    Fork,
    Row,
    Export,
    Handoff,
    SearchMutation,
    Other,
}

impl InterruptedCommand {
    fn from_command(command: &Command) -> Self {
        match command {
            Command::Schedule(_) => Self::Schedule,
            Command::Ticket(_) => Self::Ticket,
            Command::Executor(_) => Self::Executor,
            Command::Browser(command) if command.operation.mutates() => Self::Browser,
            Command::Browser(_) => Self::Read,
            Command::Start {
                asynchronous: false,
                ..
            }
            | Command::Resume(..) => Self::Consultation,
            Command::Start {
                asynchronous: true, ..
            }
            | Command::ResumeAsync { .. }
            | Command::Stop(_)
            | Command::Permission(..)
            | Command::Metadata(..) => Self::ChatMutation,
            Command::Fork { .. } => Self::Fork,
            Command::Row(..) => Self::Row,
            Command::Export(_) => Self::Export,
            Command::Handoff(_) => Self::Handoff,
            Command::TranscriptSearch(TranscriptSearchAction::Status)
            | Command::List(_)
            | Command::Show(_)
            | Command::Chats(_)
            | Command::Search(_)
            | Command::Read(_)
            | Command::Status(_)
            | Command::Wait(_)
            | Command::Lookup(_) => Self::Read,
            Command::TranscriptSearch(_) => Self::SearchMutation,
            Command::Help | Command::Version => Self::Other,
        }
    }

    fn diagnostic(self, progress: &Progress) -> String {
        let started = progress.submission_started.get();
        match self {
            Self::None => "terminal interrupted; no Garcon command was run",
            Self::Read => "terminal interrupted; the read-only operation was canceled",
            Self::Schedule if started => "terminal interrupted; schedule mutation may have committed. Inspect schedules before retrying.",
            Self::Schedule => "terminal interrupted; no schedule mutation was submitted",
            Self::Ticket if started => "terminal interrupted; the ticket save is not confirmed. Retry with the printed identity and identical body.",
            Self::Ticket => "terminal interrupted; no ticket mutation was submitted",
            Self::Executor if started => "terminal interrupted; executor configuration may have committed. Inspect before retrying.",
            Self::Executor => "terminal interrupted; no executor mutation was submitted",
            Self::Browser if started => "terminal interrupted; the browser action may have run. Inspect the tab before retrying.",
            Self::Browser => "terminal interrupted; no browser action was submitted",
            Self::Consultation => "terminal interrupted; the command may have reached Garcon; any accepted work may continue without this CLI. Inspect the chat before retrying; no Stop was sent.",
            Self::ChatMutation => "terminal interrupted; the command may have reached Garcon; inspect the chat before retrying",
            Self::Fork => return progress.fork_target.as_ref().map_or_else(
                || "terminal interrupted; no fork request was submitted".into(),
                |id| format!("terminal interrupted; the fork command may have reached Garcon as chat {id}; inspect that chat before retrying"),
            ),
            Self::Row => "terminal interrupted; the add-row command may have reached Garcon; inspect the chat before retrying",
            Self::Export => "terminal interrupted; no transcript export was written",
            Self::Handoff => "terminal interrupted; no handoff artifact was written",
            Self::SearchMutation => "terminal interrupted; the command may have reached Garcon; inspect transcript-search status before retrying",
            Self::Other => "terminal interrupted; no Garcon agent was stopped",
        }.into()
    }
}

fn create_id() -> String {
    Uuid::new_v4().to_string()
}

async fn stdin_input(
    input: CliInput,
    empty: &str,
    strict: bool,
    signal: &CancellationToken,
) -> Result<String, CliError> {
    match input {
        CliInput::Text(text) => Ok(text),
        CliInput::Stdin => {
            let text = read_prompt_stdin(tokio::io::stdin(), Some(signal), strict).await?;
            if !empty.is_empty() && trim(&text).is_empty() {
                return Err(argument_error(empty));
            }
            Ok(text)
        }
    }
}

async fn canonical_project_directory(cwd: &str) -> Result<String, CliError> {
    let canonical = async {
        let path = tokio::fs::canonicalize(cwd).await?;
        if !tokio::fs::metadata(&path).await?.is_dir() {
            return Err(std::io::Error::other("path is not a directory"));
        }
        Ok(path)
    }
    .await
    .map_err(|error| {
        argument_error(format!("--cwd must identify an existing directory: {cwd}"))
            .with_cause(error)
    })?;
    let path = canonical.to_string_lossy();
    #[cfg(windows)]
    {
        if let Some(path) = path.strip_prefix(r"\\?\UNC\") {
            return Ok(format!(r"\\{path}"));
        }
        if let Some(path) = path.strip_prefix(r"\\?\") {
            return Ok(path.to_owned());
        }
    }
    Ok(path.into_owned())
}

async fn connected_client(
    connection: &mut CliConnectionOptions,
    signal: &CancellationToken,
) -> Result<GarconClient, CliError> {
    let runtime = discover_runtime(RuntimeDiscoveryOptions {
        config_dir: &connection.config_dir,
        runtime: connection.runtime,
        signal: Some(signal),
    })
    .await?;
    connection.runtime = match runtime.runtime {
        RuntimeKind::Controller => RuntimeSelection::Controller,
        RuntimeKind::Executor => RuntimeSelection::Executor,
    };
    Ok(GarconClient::new(runtime.connection))
}

async fn dispatch(
    parsed: ParsedCommand,
    cwd: &str,
    signal: &CancellationToken,
    progress: &mut Progress,
    output: &mut CliOutput<impl Write, impl Write>,
) -> Result<(), GarconClientError> {
    let mut selector = parsed.connection;
    let json_output = parsed.json;
    let signal_ref = Some(signal);
    let prompt_empty = "the prompt read from stdin must not be empty";
    let message_empty = "the message read from stdin must not be empty";
    let dependencies = ConsultationDependencies::default();
    let mark_submission = || progress.submission_started.set(true);
    match parsed.command {
        Command::Help => output.document(CLI_HELP).map_err(output_error)?,
        Command::Version => output
            .result(env!("CARGO_PKG_VERSION"))
            .map_err(output_error)?,
        Command::Schedule(mut command) => {
            if command.reads_definition_from_stdin {
                let definition =
                    read_schedule_definition_stdin(tokio::io::stdin(), signal_ref).await?;
                apply_schedule_definition_stdin(&mut command, &definition)?;
            }
            let client = connected_client(&mut command.connection, signal).await?;
            run_schedule_command(&command, &client, output, signal_ref, mark_submission).await?;
        }
        Command::Executor(mut command) => {
            if command.reads_connection_from_stdin {
                let input = read_executor_connection_stdin(tokio::io::stdin(), signal_ref).await?;
                apply_executor_connection_stdin(&mut command, &input)?;
            }
            let client = connected_client(&mut command.connection, signal).await?;
            run_executor_command(&command, &client, output, signal_ref, mark_submission).await?;
        }
        Command::Browser(mut command) => {
            if command.reads_stdin {
                let input = read_browser_stdin(tokio::io::stdin(), signal_ref).await?;
                apply_browser_stdin(&mut command, &input)?;
            }
            let client = connected_client(&mut command.connection, signal).await?;
            run_browser_command(&command, &client, output, cwd, signal_ref, mark_submission)
                .await?;
        }
        Command::Ticket(mut command) => {
            if command.reads_body_from_stdin {
                let input = read_ticket_stdin(tokio::io::stdin(), signal_ref).await?;
                command = apply_ticket_stdin(command, &input)?;
            }
            let client = connected_client(&mut command.connection, signal).await?;
            run_ticket_command(&command, &client, output, signal_ref, mark_submission).await?;
        }
        Command::Start {
            mut invocation,
            input,
            requested_cwd,
            asynchronous,
        } => {
            let prompt = stdin_input(input, prompt_empty, false, signal).await?;
            if invocation.executor_id.is_none() {
                invocation.cwd = canonical_project_directory(&invocation.cwd).await?;
            }
            let client = connected_client(&mut selector, signal).await?;
            if let Some(executor) = &invocation.executor_id {
                invocation.cwd = if executor == client.default_executor_id() {
                    canonical_project_directory(&invocation.cwd).await?
                } else {
                    requested_cwd.filter(|cwd| is_absolute_executor_path(&json!(cwd))).ok_or_else(||
                        argument_error("cross-executor starts require an explicit absolute --cwd on the selected executor"))?
                };
            }
            if asynchronous {
                let result = start_consultation_async(
                    &invocation,
                    &prompt,
                    &client,
                    signal_ref,
                    &dependencies,
                )
                .await?;
                if json_output {
                    write_json(
                        output,
                        &start_async_json_envelope(context(&client), &result),
                    )?;
                } else {
                    let turn = &result.accepted.accepted;
                    output
                        .accepted(turn.chat_id.as_str(), &turn.turn_id)
                        .map_err(output_error)?;
                }
                title_update_result(result.title_update)?;
            } else {
                run_prompt(
                    ConsultationInvocation::Start(&invocation),
                    &prompt,
                    json_output,
                    &client,
                    output,
                    signal,
                )
                .await?;
            }
        }
        Command::Resume(invocation, input) => {
            let prompt = stdin_input(input, prompt_empty, false, signal).await?;
            let client = connected_client(&mut selector, signal).await?;
            run_prompt(
                ConsultationInvocation::Resume(&invocation),
                &prompt,
                json_output,
                &client,
                output,
                signal,
            )
            .await?;
        }
        Command::ResumeAsync {
            chat_id,
            input,
            allow_steer,
            presentation,
        } => {
            let message = stdin_input(input, message_empty, false, signal).await?;
            let client = connected_client(&mut selector, signal).await?;
            let result = resume_chat_async(
                ResumeChatAsyncInput {
                    chat_id: &chat_id,
                    content: &message,
                    allow_steer,
                    user_message_presentation: presentation,
                },
                &client,
                signal_ref,
                create_id,
            )
            .await?;
            if json_output {
                write_json(
                    output,
                    &resume_async_json_envelope(
                        context(&client),
                        &result.response,
                        result.delivery,
                    ),
                )?;
            } else {
                output
                    .sent(
                        chat_id.as_str(),
                        result.delivery,
                        &result.response.accepted.turn_id,
                    )
                    .map_err(output_error)?;
            }
        }
        Command::Fork {
            source,
            input,
            allow_handoff_fork,
            asynchronous,
        } => {
            let message = match input {
                Some(input) => Some(stdin_input(input, message_empty, false, signal).await?),
                None => None,
            };
            let client = connected_client(&mut selector, signal).await?;
            let deps = ChatForkDependencies::default();
            let on_target = |target: &ChatId| progress.fork_target = Some(target.clone());
            if let Some(message) = message {
                let accepted = submit_fork_run(
                    &source,
                    allow_handoff_fork,
                    &message,
                    &client,
                    signal_ref,
                    &deps,
                    on_target,
                )
                .await?;
                if !json_output {
                    output
                        .accepted(
                            accepted.accepted.chat_id.as_str(),
                            &accepted.accepted.turn_id,
                        )
                        .map_err(output_error)?;
                }
                if asynchronous {
                    if json_output {
                        write_json(
                            output,
                            &fork_run_json_envelope(context(&client), &source, &accepted, None)?,
                        )?;
                    }
                } else {
                    let result =
                        settle_fork_run(source, accepted, &client, signal_ref, deps.poller).await?;
                    if json_output {
                        write_json(
                            output,
                            &fork_run_json_envelope(
                                context(&client),
                                &result.source_chat_id,
                                &result.accepted,
                                Some(&result.turn_receipt),
                            )?,
                        )?;
                        require_completed_turn_receipt(&result.turn_receipt)?;
                    } else {
                        write_terminal_result(&result.turn_receipt, output)?;
                    }
                }
            } else {
                let result = create_fork(
                    &source,
                    allow_handoff_fork,
                    &client,
                    signal_ref,
                    &deps,
                    on_target,
                )
                .await?;
                if json_output {
                    write_json(
                        output,
                        &fork_json_envelope(context(&client), &source, &result),
                    )?;
                } else {
                    output
                        .result(&format!("chat id: {}", result.chat.id))
                        .map_err(output_error)?;
                }
            }
        }
        Command::Row(command, input) => {
            let content = stdin_input(input, "", true, signal).await?;
            validate_add_row_content(&content)?;
            let client = connected_client(&mut selector, signal).await?;
            let response = add_row(&command, &content, &client, signal_ref, create_id).await?;
            if json_output {
                write_json(output, &add_row_json_envelope(context(&client), &response))?;
            } else {
                write_added_row(&response, output)?;
            }
        }
        command => {
            let client = connected_client(&mut selector, signal).await?;
            match command {
                Command::Show(command) => {
                    crate::commands::library::show(command, &client, output, signal_ref).await?
                }
                Command::List(command) => {
                    run_catalog_query(&command, &client, output, signal_ref).await?
                }
                Command::Chats(command) => {
                    run_chat_catalog(&command, &client, output, signal_ref).await?
                }
                Command::Search(mut command) => {
                    command.connection = selector;
                    run_chat_search(&command, &client, output, signal_ref).await?;
                }
                Command::Read(command) => {
                    run_chat_read(&command, &client, output, signal_ref).await?
                }
                Command::Status(mut command) => {
                    command.connection = selector;
                    run_chat_status(&command, &client, output, signal_ref).await?;
                }
                Command::Wait(command) => {
                    run_chat_wait(
                        &command,
                        &client,
                        output,
                        signal_ref,
                        &SystemReceiptPollerDependencies,
                    )
                    .await?
                }
                Command::Export(command) => {
                    run_chat_export(&command, &client, output, cwd, signal_ref).await?
                }
                Command::Handoff(command) => {
                    run_chat_handoff(&command, &client, output, cwd, signal_ref).await?
                }
                Command::Lookup(request) => output
                    .result(
                        client
                            .lookup_native_session(&request, signal_ref)
                            .await?
                            .as_str(),
                    )
                    .map_err(output_error)?,
                Command::TranscriptSearch(action) => {
                    run_transcript_search_administration(
                        action,
                        json_output,
                        &client,
                        output,
                        signal_ref,
                    )
                    .await?
                }
                Command::Metadata(id, command) => {
                    run_chat_metadata(&command, &id, json_output, &client, output, signal_ref)
                        .await?
                }
                Command::Permission(control, decision) => {
                    run_permission_decision(
                        &control,
                        &decision,
                        json_output,
                        &client,
                        output,
                        signal_ref,
                    )
                    .await?
                }
                Command::Stop(id) => {
                    let response = stop_chat(&id, &client, signal_ref, create_id).await?;
                    if json_output {
                        write_json(output, &stop_json_envelope(context(&client), &response)?)?;
                    } else {
                        let outcome = match response.outcome {
                            ChatStopOutcome::InterruptRequested => {
                                ConfirmedStopOutcome::InterruptRequested
                            }
                            ChatStopOutcome::AlreadyIdle => ConfirmedStopOutcome::AlreadyIdle,
                            ChatStopOutcome::Failed => {
                                return Err(output_error(std::io::Error::other(
                                    "Garcon returned a failed stop",
                                ))
                                .into());
                            }
                        };
                        output.stopped(id.as_str(), outcome).map_err(output_error)?;
                    }
                }
                _ => {
                    return Err(output_error(std::io::Error::other(
                        "command cannot be dispatched here",
                    ))
                    .into());
                }
            }
        }
    }
    Ok(())
}

async fn run_prompt(
    invocation: ConsultationInvocation<'_>,
    prompt: &str,
    json_output: bool,
    client: &GarconClient,
    output: &mut CliOutput<impl Write, impl Write>,
    signal: &CancellationToken,
) -> Result<(), GarconClientError> {
    let deps = ConsultationDependencies::default();
    if !json_output {
        return run_consultation(invocation, prompt, client, output, Some(signal), &deps).await;
    }
    let start = matches!(invocation, ConsultationInvocation::Start(_));
    let result =
        settle_consultation(invocation, prompt, client, Some(signal), &deps, |_| Ok(())).await?;
    report_tag_mutation_outcome(result.accepted.accepted.tag_mutation.as_ref(), output)
        .map_err(output_error)?;
    let envelope = if start {
        start_json_envelope(context(client), &result)
    } else {
        resume_json_envelope(context(client), &result)
    };
    write_json(output, &envelope)?;
    require_completed_turn_receipt(&result.turn_receipt)?;
    title_update_result(result.title_update)
}

fn context(client: &GarconClient) -> CliAutomationContext<'_> {
    CliAutomationContext {
        workspace: client.workspace_name(),
        server_instance_id: client.server_instance_id(),
    }
}

fn write_json(
    output: &mut CliOutput<impl Write, impl Write>,
    value: &Value,
) -> Result<(), CliError> {
    output
        .result(&serde_json::to_string_pretty(value).map_err(output_error)?)
        .map_err(output_error)
}

fn output_error(error: impl std::error::Error + 'static) -> CliError {
    CliError::new(
        CliErrorPhase::Submission,
        error.to_string(),
        CliExitCode::ConnectionFailure,
    )
    .with_cause(error)
}

pub fn run() -> ExitCode {
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            let _ = writeln!(std::io::stderr(), "submission: {error}");
            return ExitCode::from(CliExitCode::ConnectionFailure as u8);
        }
    };
    let result = runtime.block_on(async {
        let signal = CancellationToken::new();
        let interrupt = async {
            if tokio::signal::ctrl_c().await.is_ok() {
                signal.cancel();
            }
        };
        let command = run_command(&signal);
        tokio::pin!(command);
        tokio::select! {
            biased;
            () = interrupt => command.await,
            result = &mut command => result,
        }
    });
    runtime.shutdown_background();
    result
}

async fn run_command(signal: &CancellationToken) -> ExitCode {
    let mut output = CliOutput::for_process();
    let mut progress = Progress::default();
    let mut command = InterruptedCommand::None;
    let result = async {
        let argv = std::env::args_os()
            .skip(1)
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect::<Vec<_>>();
        let argv = argv.iter().map(String::as_str).collect::<Vec<_>>();
        let cwd = std::env::current_dir()
            .map_err(|error| argument_error(error.to_string()).with_cause(error))?;
        let cwd = cwd.to_string_lossy();
        let environment = ConfigDirectoryEnvironment::from_process();
        let runtime = std::env::var("GARCON_RUNTIME").ok();
        let parsed = parse_cli_args(&argv, &environment, runtime.as_deref(), &cwd)?;
        command = InterruptedCommand::from_command(&parsed.command);
        dispatch(parsed, &cwd, signal, &mut progress, &mut output).await
    }
    .await;
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(_) if signal.is_cancelled() => {
            let _ = output.diagnostic(&command.diagnostic(&progress));
            ExitCode::from(CliExitCode::Interrupted as u8)
        }
        Err(error) => {
            let diagnostic = error.diagnostic();
            let text = format!("{}: {}", diagnostic.phase, diagnostic.message);
            let _ = output.diagnostic(&terminal_line(&text));
            ExitCode::from(diagnostic.exit_code as u8)
        }
    }
}
