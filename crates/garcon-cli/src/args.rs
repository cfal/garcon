pub mod browser;
pub mod connection_options;
pub mod executor;
pub mod executor_path;
pub mod parse_options;
pub mod schedule;
pub mod schedule_definition;
pub mod shared_options;
pub(crate) mod stdin;
pub mod ticket;
pub mod ticket_stdin;

mod lifecycle;

use std::collections::HashSet;

use garcon_contract::{
    agents::{AgentId, is_agent_id},
    chat_export_contracts::TranscriptExportFormat,
    chat_id::ChatId,
    chat_search::{
        CHAT_SEARCH_DEFAULT_PAGE_SIZE, CHAT_SEARCH_MAX_OFFSET, CHAT_SEARCH_MAX_PAGE_SIZE,
        CHAT_SEARCH_MAX_SNIPPETS_PER_CHAT, ChatSearchRole, ChatSearchSort,
    },
    chat_snapshot::{CHAT_SNAPSHOT_DEFAULT_MESSAGE_LIMIT, CHAT_SNAPSHOT_MAX_MESSAGE_LIMIT},
    cli_runtime_paths::RuntimeSelection,
    config_dir::{ConfigDirectoryEnvironment, resolve_config_directory},
    executors::is_executor_id,
    handoff_sizing::{
        DEFAULT_HANDOFF_CONTEXT_WINDOW_TOKENS, HANDOFF_CONTEXT_WINDOW_MAX_TOKENS,
        HANDOFF_CONTEXT_WINDOW_MIN_TOKENS,
    },
    native_session_lookup::{NativeSessionLookupRequest, parse_native_session_id},
    transcript_entry_categories::{
        TRANSCRIPT_ENTRY_OPTIONAL_CATEGORIES, TranscriptEntryOptionalCategory,
        canonical_transcript_entry_optional_categories, is_transcript_entry_optional_category,
    },
};
use garcon_js::{path::native, trim};
use serde_json::json;

use crate::{
    args::{
        browser::{
            BROWSER_BOOLEAN_OPTIONS, BROWSER_STRING_OPTIONS, BrowserCliCommand,
            parse_browser_cli_command,
        },
        connection_options::CliConnectionOptions,
        executor::{EXECUTOR_STRING_OPTIONS, ExecutorCliCommand, parse_executor_cli_command},
        parse_options::{OptionSpec, OptionToken, OptionType, ParsedOptions, parse_options},
        schedule::{ScheduleCliCommand, parse_schedule_cli_command},
        ticket::{TicketCliCommand, parse_ticket_cli_command, ticket_parse_options},
    },
    commands::{
        catalog_query::{LIST_RESOURCES, ListCliCommand},
        chat_catalog::ChatsCliCommand,
        chat_export::{ExportCliCommand, export_category_name},
        chat_handoff::HandoffCliCommand,
        chat_metadata::ChatMetadataCommand,
        chat_permission::{PermissionControl, PermissionDecision},
        chat_read::ReadCliCommand,
        chat_row::AddRowCliCommand,
        chat_search::SearchCliCommand,
        chat_status::StatusCliCommand,
        chat_wait::WaitCliCommand,
        consultation::{ResumeInvocation, StartInvocation},
        transcript_search::TranscriptSearchAction,
    },
    errors::{CliError, argument_error},
};

pub const CLI_HELP: &str = include_str!("args/help.txt");
const SAFE_INTEGER_MAX: u64 = 9_007_199_254_740_991;

pub enum CliInput {
    Stdin,
    Text(String),
}

pub enum Command {
    Help,
    Version,
    Schedule(ScheduleCliCommand),
    Executor(ExecutorCliCommand),
    Browser(BrowserCliCommand),
    Ticket(TicketCliCommand),
    List(ListCliCommand),
    Show(crate::commands::library::Show),
    Chats(ChatsCliCommand),
    Search(SearchCliCommand),
    Read(ReadCliCommand),
    Status(StatusCliCommand),
    Wait(WaitCliCommand),
    Export(ExportCliCommand),
    Handoff(HandoffCliCommand),
    Lookup(NativeSessionLookupRequest),
    TranscriptSearch(TranscriptSearchAction),
    Metadata(ChatId, ChatMetadataCommand),
    Permission(PermissionControl, PermissionDecision),
    Row(AddRowCliCommand, CliInput),
    Start {
        invocation: StartInvocation,
        input: CliInput,
        requested_cwd: Option<String>,
        asynchronous: bool,
    },
    Resume(ResumeInvocation, CliInput),
    ResumeAsync {
        chat_id: ChatId,
        input: CliInput,
        allow_steer: bool,
        presentation: Option<garcon_contract::user_message_presentation::UserMessagePresentation>,
    },
    Fork {
        source: ChatId,
        input: Option<CliInput>,
        allow_handoff_fork: bool,
        asynchronous: bool,
    },
    Stop(ChatId),
}

pub struct ParsedCommand {
    pub command: Command,
    pub connection: CliConnectionOptions,
    pub json: bool,
}

const STRINGS: &[&str] = &[
    "arguments",
    "chat",
    "definition",
    "config-dir",
    "runtime",
    "executor",
    "parent",
    "agent",
    "provider",
    "endpoint",
    "model",
    "permissions",
    "reasoning-effort",
    "message-title",
    "message-style",
    "color",
    "turn",
    "messages",
    "type",
    "format",
    "output",
    "context-window-size",
    "filter",
    "sort",
    "limit",
    "offset",
    "role",
    "snippets",
    "transcript-view-id",
    "run",
    "server-instance",
    "answers",
];
const BOOLEANS: &[&str] = &[
    "expand",
    "force",
    "allow-steer",
    "allow-handoff-fork",
    "no-preamble",
    "clear",
    "markdown",
    "collapsible",
    "json",
    "help",
    "version",
];
const MULTIPLE: &[&str] = &["preamble", "tag", "exclude", "include"];

fn specs() -> Vec<OptionSpec> {
    ticket_parse_options()
        .chain(
            STRINGS
                .iter()
                .chain(EXECUTOR_STRING_OPTIONS)
                .chain(BROWSER_STRING_OPTIONS)
                .map(|&name| OptionSpec::new(name, OptionType::String)),
        )
        .chain(
            BOOLEANS
                .iter()
                .chain(BROWSER_BOOLEAN_OPTIONS)
                .map(|&name| OptionSpec::new(name, OptionType::Boolean)),
        )
        .chain(
            MULTIPLE
                .iter()
                .map(|&name| OptionSpec::new(name, OptionType::Multiple)),
        )
        .chain([
            OptionSpec::new("before-context", OptionType::String).with_short('B'),
            OptionSpec::new("after-context", OptionType::String).with_short('A'),
        ])
        .collect()
}

pub fn parse_cli_args(
    argv: &[&str],
    environment: &ConfigDirectoryEnvironment,
    runtime_environment: Option<&str>,
    cwd: &str,
) -> Result<ParsedCommand, CliError> {
    let specs = specs();
    let parsed = parse_options(argv, &specs)
        .map_err(|error| argument_error(error.to_string()).with_cause(error))?;
    let single = specs
        .iter()
        .filter(|spec| spec.kind == OptionType::String)
        .map(|spec| spec.name)
        .collect::<HashSet<_>>();
    let mut seen = HashSet::new();
    for token in &parsed.tokens {
        if let OptionToken::Option { name, .. } = token
            && single.contains(name)
            && !seen.insert(*name)
        {
            return Err(argument_error(format!(
                "option may be specified only once: --{name}"
            )));
        }
    }
    if parsed.flag("help") || parsed.flag("version") {
        return Ok(ParsedCommand {
            command: if parsed.flag("help") {
                Command::Help
            } else {
                Command::Version
            },
            connection: CliConnectionOptions {
                config_dir: String::new(),
                runtime: RuntimeSelection::Auto,
            },
            json: false,
        });
    }
    let config_dir = resolve_config_directory(nonempty(&parsed, "config-dir")?, environment, None)
        .map_err(|error| argument_error(error.to_string()))?;
    let runtime = match nonempty(&parsed, "runtime")?
        .or_else(|| runtime_environment.filter(|runtime| !runtime.is_empty()))
        .unwrap_or("auto")
    {
        "auto" => RuntimeSelection::Auto,
        "controller" => RuntimeSelection::Controller,
        "executor" => RuntimeSelection::Executor,
        _ => {
            return Err(argument_error(
                "--runtime / GARCON_RUNTIME must be auto, controller, or executor",
            ));
        }
    };
    let connection = CliConnectionOptions {
        config_dir,
        runtime,
    };
    let agent = nonempty(&parsed, "agent")?;
    let provider = nonempty(&parsed, "provider")?;
    let endpoint = nonempty(&parsed, "endpoint")?;
    nonempty(&parsed, "model")?;
    nonempty(&parsed, "cwd")?;
    let executor = nonempty(&parsed, "executor")?;
    if executor.is_some_and(|value| !is_executor_id(&json!(value))) {
        return Err(argument_error(
            "--executor requires local or a remote executor UUID",
        ));
    }
    nonempty(&parsed, "parent")?;
    let tags = lifecycle::parse_tags(&parsed)?;
    let verb = parsed
        .positionals
        .first()
        .copied()
        .ok_or_else(|| argument_error("a command is required"))?;
    let json = parsed.flag("json");
    let args = &parsed.positionals[1..];
    let command = match verb {
        "schedule" => Command::Schedule(parse_schedule_cli_command(&parsed, connection.clone())?),
        "executor" => Command::Executor(parse_executor_cli_command(
            &parsed,
            connection.clone(),
            cwd,
        )?),
        "ticket" => Command::Ticket(parse_ticket_cli_command(&parsed, connection.clone(), cwd)?),
        "browser" => Command::Browser(parse_browser_cli_command(&parsed, connection.clone(), cwd)?),
        "show" => {
            reject_except(
                &parsed,
                verb,
                &["expand", "arguments", "chat", "cwd", "json"],
            )?;
            let [name] = args else {
                return Err(argument_error("show requires an alias or UUID"));
            };
            let chat = nonempty(&parsed, "chat")?
                .map(|id| control_chat_id(id, verb))
                .transpose()?;
            let project = parsed.text("cwd");
            require(
                chat.is_none() || project.is_none(),
                "--chat and --cwd cannot be combined",
            )?;
            Command::Show(crate::commands::library::Show {
                name: (*name).into(),
                json,
                expand: parsed.flag("expand"),
                arguments: parsed.text("arguments").map(str::to_owned),
                chat,
                cwd: project.map(|path| native::resolve(cwd, &[path])),
            })
        }
        "list" => parse_list(
            &parsed,
            connection.clone(),
            agent,
            provider,
            endpoint,
            executor,
        )?,
        "chats" => {
            reject_except(&parsed, verb, &["filter", "limit", "offset", "json"])?;
            require(args.is_empty(), "chats accepts no positional arguments")?;
            Command::Chats(ChatsCliCommand {
                connection: connection.clone(),
                filter: nonempty(&parsed, "filter")?.unwrap_or_default().into(),
                limit: integer(&parsed, "limit", 1, CHAT_SEARCH_MAX_PAGE_SIZE, 50)?,
                offset: integer(&parsed, "offset", 0, SAFE_INTEGER_MAX, 0)?,
                json,
            })
        }
        "search" => {
            reject_except(
                &parsed,
                verb,
                &[
                    "filter", "sort", "limit", "offset", "role", "snippets", "json",
                ],
            )?;
            require(!args.is_empty(), "search requires a query")?;
            let query = trim(&args.join(" ")).to_owned();
            require(!query.is_empty(), "the search query must not be empty")?;
            let sort = match parsed.text("sort").unwrap_or("relevance") {
                "relevance" => ChatSearchSort::Relevance,
                "activity" => ChatSearchSort::Activity,
                "created" => ChatSearchSort::Created,
                _ => {
                    return Err(argument_error(
                        "--sort must be one of: relevance, activity, created",
                    ));
                }
            };
            Command::Search(SearchCliCommand {
                role: match parsed.text("role") {
                    None => None,
                    Some("user") => Some(ChatSearchRole::User),
                    Some("assistant") => Some(ChatSearchRole::Assistant),
                    Some("tool") => Some(ChatSearchRole::Tool),
                    Some("system") => Some(ChatSearchRole::System),
                    Some(_) => {
                        return Err(argument_error(
                            "--role must be one of: user, assistant, tool, system",
                        ));
                    }
                },
                connection: connection.clone(),
                query,
                sort,
                json,
                filter: nonempty(&parsed, "filter")?.unwrap_or_default().into(),
                limit: integer(
                    &parsed,
                    "limit",
                    1,
                    CHAT_SEARCH_MAX_PAGE_SIZE,
                    CHAT_SEARCH_DEFAULT_PAGE_SIZE,
                )?,
                offset: integer(&parsed, "offset", 0, CHAT_SEARCH_MAX_OFFSET, 0)?,
                snippet_limit: integer(
                    &parsed,
                    "snippets",
                    1,
                    CHAT_SEARCH_MAX_SNIPPETS_PER_CHAT as u64,
                    garcon_contract::chat_search::CHAT_SEARCH_DEFAULT_SNIPPETS_PER_CHAT as u64,
                )?,
            })
        }
        "status" => {
            reject_except(&parsed, verb, &["messages", "json"])?;
            let chat_id = one_chat(args, verb)?;
            Command::Status(StatusCliCommand {
                connection: connection.clone(),
                chat_id,
                json,
                message_limit: integer(
                    &parsed,
                    "messages",
                    0,
                    CHAT_SNAPSHOT_MAX_MESSAGE_LIMIT,
                    CHAT_SNAPSHOT_DEFAULT_MESSAGE_LIMIT,
                )?,
            })
        }
        "wait" => {
            reject_except(&parsed, verb, &["turn", "json"])?;
            let chat_id = one_chat(args, verb)?;
            let turn_id = parsed
                .text("turn")
                .filter(|value| lifecycle::is_exact_id(value))
                .ok_or_else(|| argument_error("wait requires one valid --turn ID"))?
                .into();
            Command::Wait(WaitCliCommand {
                connection: connection.clone(),
                chat_id,
                turn_id,
                json,
            })
        }
        "read" => {
            reject_except(
                &parsed,
                verb,
                &[
                    "before-context",
                    "after-context",
                    "include",
                    "transcript-view-id",
                    "json",
                ],
            )?;
            let [id, ordinal] = args else {
                return Err(argument_error(
                    "read requires one chat ID and one anchor ordinal",
                ));
            };
            let anchor_ordinal = unsigned(ordinal)
                .filter(|value| (1..=SAFE_INTEGER_MAX).contains(value))
                .ok_or_else(|| argument_error("read requires a positive integer anchor ordinal"))?;
            let view = nonempty(&parsed, "transcript-view-id")?.map(str::to_owned);
            Command::Read(ReadCliCommand {
                connection: connection.clone(),
                chat_id: control_chat_id(id, verb)?,
                anchor_ordinal,
                before_context: integer(&parsed, "before-context", 0, 100, 5)? as usize,
                after_context: integer(&parsed, "after-context", 0, 100, 5)? as usize,
                included_categories: categories(&parsed, "include")?,
                transcript_view_id: view,
                json,
            })
        }
        "export" => {
            reject_except(&parsed, verb, &["format", "exclude", "output", "force"])?;
            let chat_id = one_chat(args, verb)?;
            let format = match parsed.text("format").unwrap_or("markdown") {
                "markdown" => TranscriptExportFormat::Markdown,
                "xml" => TranscriptExportFormat::Xml,
                _ => return Err(argument_error("--format must be markdown or xml")),
            };
            let (output_path, force) = document_options(&parsed, "transcript export")?;
            Command::Export(ExportCliCommand {
                connection: connection.clone(),
                chat_id,
                format,
                exclusions: categories(&parsed, "exclude")?,
                output_path,
                force,
            })
        }
        "handoff" => {
            reject_except(&parsed, verb, &["context-window-size", "output", "force"])?;
            let chat_id = one_chat(args, verb)?;
            let context_window_tokens = match parsed.text("context-window-size") {
                None => DEFAULT_HANDOFF_CONTEXT_WINDOW_TOKENS,
                Some(value) => {
                    require(
                        !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit()),
                        "--context-window-size must be a base-10 integer token count",
                    )?;
                    unsigned(value).and_then(|value| u32::try_from(value).ok()).filter(|value| (HANDOFF_CONTEXT_WINDOW_MIN_TOKENS..=HANDOFF_CONTEXT_WINDOW_MAX_TOKENS).contains(value))
                        .ok_or_else(|| argument_error(format!("--context-window-size must be between {HANDOFF_CONTEXT_WINDOW_MIN_TOKENS} and {HANDOFF_CONTEXT_WINDOW_MAX_TOKENS} tokens")))?
                }
            };
            let (output_path, force) = document_options(&parsed, "handoff artifact")?;
            Command::Handoff(HandoffCliCommand {
                connection: connection.clone(),
                chat_id,
                context_window_tokens,
                output_path,
                force,
            })
        }
        "transcript-search" => {
            reject_except(&parsed, verb, &["json"])?;
            Command::TranscriptSearch(match args {
                ["status"] => TranscriptSearchAction::Status,
                ["rebuild"] => TranscriptSearchAction::Rebuild,
                ["enable"] => TranscriptSearchAction::Enable,
                ["disable"] => TranscriptSearchAction::Disable,
                _ => {
                    return Err(argument_error(
                        "transcript-search requires one action: enable, disable, rebuild, or status",
                    ));
                }
            })
        }
        "lookup-native-session" => {
            reject_except(&parsed, verb, &["agent", "executor"])?;
            let id = match args {
                [] => {
                    return Err(argument_error(
                        "lookup-native-session requires one native session ID",
                    ));
                }
                [id] => id,
                _ => {
                    return Err(argument_error(
                        "lookup-native-session accepts exactly one native session ID",
                    ));
                }
            };
            let raw = json!(id);
            let native_session_id = parse_native_session_id(&raw)
                .map_err(|error| {
                    argument_error(error.to_string().replacen(
                        "nativeSessionId",
                        "native session ID",
                        1,
                    ))
                    .with_cause(error)
                })?
                .into();
            require(
                agent.is_none_or(|agent| is_agent_id(&serde_json::json!(agent))),
                "--agent must be a valid agent ID",
            )?;
            Command::Lookup(NativeSessionLookupRequest {
                native_session_id,
                agent: agent.map(AgentId::new),
                executor_id: executor.map(str::to_owned),
            })
        }
        "start" | "start-async" | "resume" => {
            lifecycle::parse_consultation(&parsed, verb, &tags, cwd)?
        }
        "resume-async"
        | "fork"
        | "fork-async"
        | "stop"
        | "add-row"
        | "permission-decision"
        | "permission-answer"
        | "rename"
        | "set-tags"
        | "set-parent"
        | "pin"
        | "unpin"
        | "archive"
        | "unarchive" => lifecycle::parse_control(&parsed, verb, &tags)?,
        _ => return Err(argument_error(format!("unknown command: {verb}"))),
    };
    Ok(ParsedCommand {
        command,
        connection,
        json,
    })
}

fn parse_list(
    parsed: &ParsedOptions<'_>,
    connection: CliConnectionOptions,
    agent: Option<&str>,
    provider: Option<&str>,
    endpoint: Option<&str>,
    executor: Option<&str>,
) -> Result<Command, CliError> {
    let resource = match parsed.positionals.as_slice() {
        [_, resource] if LIST_RESOURCES.contains(resource) => *resource,
        _ => {
            return Err(argument_error(format!(
                "list requires one resource: {}",
                LIST_RESOURCES.join(", ")
            )));
        }
    };
    reject_except(
        parsed,
        "list",
        &["agent", "provider", "endpoint", "executor", "json"],
    )?;
    require(
        !matches!(resource, "prompts" | "scripts") || executor.is_none(),
        "--executor cannot be used with list prompts or list scripts",
    )?;
    require(
        endpoint.is_none() || provider.is_some(),
        "--endpoint requires --provider",
    )?;
    if matches!(resource, "agents" | "prompts" | "scripts") {
        for (flag, value) in [
            ("agent", agent),
            ("provider", provider),
            ("endpoint", endpoint),
        ] {
            if value.is_some() {
                return Err(argument_error(format!(
                    "--{flag} cannot be used with list {resource}"
                )));
            }
        }
    }
    require(
        resource != "providers" || endpoint.is_none(),
        "--endpoint cannot be used with list providers",
    )?;
    require(
        resource != "endpoints" || provider.is_some(),
        "list endpoints requires --provider",
    )?;
    if matches!(resource, "models" | "permissions" | "reasoning-efforts") && agent.is_none() {
        return Err(argument_error(format!("list {resource} requires --agent")));
    }
    if matches!(resource, "permissions" | "reasoning-efforts") {
        for (flag, value) in [("provider", provider), ("endpoint", endpoint)] {
            if value.is_some() {
                return Err(argument_error(format!(
                    "--{flag} cannot be used with list {resource}"
                )));
            }
        }
    }
    Ok(Command::List(ListCliCommand {
        resource: resource.into(),
        connection,
        json: parsed.flag("json"),
        executor_id: executor.map(str::to_owned),
        agent_id: agent.map(str::to_owned),
        provider_id: provider.map(str::to_owned),
        endpoint_id: endpoint.map(str::to_owned),
    }))
}

fn document_options(
    parsed: &ParsedOptions<'_>,
    noun: &str,
) -> Result<(Option<String>, bool), CliError> {
    let output = nonempty(parsed, "output")?;
    if output == Some("-") {
        return Err(argument_error(format!(
            "omit --output to write the {noun} to stdout"
        )));
    }
    let force = parsed.flag("force");
    require(!force || output.is_some(), "--force requires --output")?;
    Ok((output.map(str::to_owned), force))
}

fn categories(
    parsed: &ParsedOptions<'_>,
    flag: &str,
) -> Result<Vec<TranscriptEntryOptionalCategory>, CliError> {
    let mut selected = Vec::new();
    for value in parsed
        .repeated(flag)
        .iter()
        .flat_map(|option| option.split(','))
    {
        let value = trim(value);
        if value.is_empty() {
            return Err(argument_error(format!(
                "--{flag} must not contain an empty category"
            )));
        }
        if value == "tools" {
            selected.extend([
                TranscriptEntryOptionalCategory::ToolCalls,
                TranscriptEntryOptionalCategory::ToolResults,
            ]);
        } else if let Some(category) = is_transcript_entry_optional_category(&json!(value)) {
            selected.push(category);
        } else {
            let categories = TRANSCRIPT_ENTRY_OPTIONAL_CATEGORIES
                .iter()
                .map(|&category| export_category_name(category))
                .collect::<Vec<_>>()
                .join(", ");
            return Err(argument_error(format!(
                "--{flag} must be one of: {categories}, tools"
            )));
        }
    }
    Ok(canonical_transcript_entry_optional_categories(selected))
}

fn nonempty<'a>(parsed: &ParsedOptions<'a>, flag: &str) -> Result<Option<&'a str>, CliError> {
    let value = parsed.text(flag);
    if value.is_some_and(|value| trim(value).is_empty()) {
        return Err(argument_error(format!("--{flag} must not be empty")));
    }
    Ok(value)
}

fn require(valid: bool, message: &str) -> Result<(), CliError> {
    if valid {
        Ok(())
    } else {
        Err(argument_error(message))
    }
}

fn reject_except(
    parsed: &ParsedOptions<'_>,
    command: &str,
    allowed: &[&str],
) -> Result<(), CliError> {
    for flag in parsed.values.keys() {
        if !matches!(*flag, "config-dir" | "runtime") && !allowed.contains(flag) {
            return Err(argument_error(format!(
                "--{flag} cannot be used with {command}"
            )));
        }
    }
    Ok(())
}

fn unsigned(value: &str) -> Option<u64> {
    (!value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit()))
        .then(|| value.parse().ok())
        .flatten()
}

fn integer(
    parsed: &ParsedOptions<'_>,
    flag: &str,
    min: u64,
    max: u64,
    fallback: u64,
) -> Result<u64, CliError> {
    let Some(value) = parsed.text(flag) else {
        return Ok(fallback);
    };
    unsigned(value)
        .filter(|value| (min..=max).contains(value))
        .ok_or_else(|| {
            argument_error(format!(
                "--{flag} must be an integer from {min} through {max}"
            ))
        })
}

fn control_chat_id(value: &str, verb: &str) -> Result<ChatId, CliError> {
    ChatId::parse_str(value).map_err(|error| {
        argument_error(format!("{verb} requires a valid Garcon chat ID")).with_cause(error)
    })
}

fn one_chat(args: &[&str], verb: &str) -> Result<ChatId, CliError> {
    let [chat] = args else {
        return Err(argument_error(format!(
            "{verb} requires exactly one chat ID"
        )));
    };
    control_chat_id(chat, verb)
}

#[cfg(test)]
mod tests;

#[cfg(all(test, windows))]
mod config_directory_tests {
    use super::*;

    #[test]
    fn windows_discovery_uses_userprofile_and_ignores_home() {
        const CHILD: &str = "GARCON_TEST_CLI_PROFILE_CHILD";
        let cwd = std::env::current_dir().unwrap();
        let profile = cwd.join("fixture-profile");
        if std::env::var_os(CHILD).is_some() {
            let parsed = parse_cli_args(
                &["list", "agents"],
                &ConfigDirectoryEnvironment::from_process(),
                None,
                cwd.to_str().unwrap(),
            )
            .unwrap();
            assert_eq!(
                parsed.connection.config_dir,
                profile.join(".garcon").to_str().unwrap()
            );
            return;
        }
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "args::config_directory_tests::windows_discovery_uses_userprofile_and_ignores_home",
            ])
            .env_remove("GARCON_CONFIG_DIR")
            .env("UserProfile", &profile)
            .env("HOME", cwd.join("fixture-shell-home"))
            .env(CHILD, "1")
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("1 passed"),
            "{stdout}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}
