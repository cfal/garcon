use garcon_cases::{CaseError, ReplayOptions, ResultOrderException, replay_with_options, unknown};
use garcon_cli::{
    args::{CliInput, Command, ParsedCommand, parse_cli_args},
    chat_metadata::ChatMetadataCommand,
    chat_permission::PermissionDecision,
    consultation::ConsultationOptions,
    errors::CliError,
    parse_options::ParseOptionError,
    transcript_search::TranscriptSearchAction,
};
use garcon_contract::{
    chat_id::{InvalidChatIdError, InvalidChatIdValue},
    command_request_validation::CommandRequestValidationError,
    config_dir::ConfigDirectoryEnvironment,
    native_session_lookup::NativeSessionLookupValidationError,
    start_selection::RequestedModelSelection,
};
use serde_json::{Map, Value, json};

#[test]
#[cfg_attr(windows, ignore = "The recordings use POSIX paths and HOME selection")]
fn cli_arguments_match_the_original() {
    // The recorded empty HOME falls back to the process home in both implementations.
    const HOME: &str = "/synthetic/home";
    if std::env::var("HOME").as_deref() != Ok(HOME) {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "cli_arguments_match_the_original"])
            .env("HOME", HOME)
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("1 passed"),
            "CLI argument replay exited with {}:\n{stdout}\n{}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    }
    let options = ReplayOptions {
        result_order_exceptions: &[ResultOrderException {
            function: "parseCliArgs",
            path: "$.result",
            reason: "The Rust parser returns an enum, projected to the original flat private command object",
        }],
        ..Default::default()
    };
    replay_with_options(
        concat!(env!("CARGO_MANIFEST_DIR"), "/tests/cases/args"),
        options,
        |function, args| {
            if function != "parseCliArgs" {
                return Err(CaseError::unhandled(function));
            }
            let argv = unknown(function, args.first())?;
            let argv = argv
                .as_array()
                .unwrap()
                .iter()
                .map(|arg| arg.as_str().unwrap())
                .collect::<Vec<_>>();
            let env = unknown(function, args.get(1))?;
            let cwd = unknown(function, args.get(2))?;
            let environment = ConfigDirectoryEnvironment {
                garcon_config_dir: env["GARCON_CONFIG_DIR"].as_str().map(str::to_owned),
                home: env["HOME"].as_str().map(str::to_owned),
            };
            let command = parse_cli_args(
                &argv,
                &environment,
                env["GARCON_RUNTIME"].as_str(),
                cwd.as_str().unwrap_or("/synthetic"),
            )
            .map_err(case_error)?;
            Ok(project_command(command))
        },
    );
}

fn case_error(error: CliError) -> CaseError {
    let mut result = CaseError::new("CliError", &error.message);
    if let Some(cause) = error.cause.as_deref() {
        let (name, properties) = if let Some(error) = cause.downcast_ref::<InvalidChatIdError>() {
            let value = match &error.value {
                InvalidChatIdValue::Undefined => garcon_cases::markers::undefined(),
                InvalidChatIdValue::Number(value) => json!(value),
                InvalidChatIdValue::Json(value) => value.as_value().clone(),
            };
            ("InvalidChatIdError", json!({"value": value}))
        } else if cause.is::<CommandRequestValidationError>() {
            ("CommandRequestValidationError", json!({}))
        } else if cause.is::<NativeSessionLookupValidationError>() {
            ("NativeSessionLookupValidationError", json!({}))
        } else if cause.is::<ParseOptionError>() {
            ("TypeError", json!({}))
        } else if cause.is::<serde_json::Error>() {
            ("SyntaxError", json!({}))
        } else if let Some(error) = cause.downcast_ref::<CliError>() {
            (
                "CliError",
                json!({"phase": error.phase.to_string(), "exitCode": error.exit_code as u8}),
            )
        } else {
            panic!("unhandled argument error cause: {cause:?}");
        };
        result = result.with_property(
            "cause",
            json!({"$":"error","name":name,"message":cause.to_string(),"properties":properties}),
        );
    }
    result
        .with_property("phase", error.phase.to_string())
        .with_property("exitCode", error.exit_code as u8)
}

fn fields(value: Value) -> Map<String, Value> {
    let Value::Object(value) = value else {
        panic!("expected object")
    };
    value
}

fn optional<T: serde::Serialize>(target: &mut Map<String, Value>, key: &str, value: Option<T>) {
    if let Some(value) = value {
        target.insert(key.into(), json!(value));
    }
}

fn selection(target: &mut Map<String, Value>, value: RequestedModelSelection) {
    target.extend(fields(json!(value)));
}

fn consultation(target: &mut Map<String, Value>, value: ConsultationOptions, input: CliInput) {
    optional(target, "title", value.title);
    optional(
        target,
        "additionalTags",
        (!value.additional_tags.is_empty()).then_some(value.additional_tags),
    );
    optional(
        target,
        "userMessagePresentation",
        value.user_message_presentation,
    );
    add_input(target, "prompt", "readsPromptFromStdin", Some(input));
}

fn add_input(target: &mut Map<String, Value>, text: &str, reads: &str, input: Option<CliInput>) {
    let stdin = matches!(&input, Some(CliInput::Stdin));
    optional(
        target,
        text,
        input.map(|input| match input {
            CliInput::Stdin => Value::Null,
            CliInput::Text(value) => json!(value),
        }),
    );
    target.insert(reads.into(), json!(stdin));
}

fn project_command(parsed: ParsedCommand) -> Value {
    let mut flat = Map::new();
    let command = match parsed.command {
        Command::Help => return json!({"kind":"help"}),
        Command::Version => return json!({"kind":"version"}),
        Command::Schedule(value) => return json!(value),
        Command::Executor(value) => return json!(value),
        Command::Ticket(value) => return json!(value),
        Command::List(value) => {
            flat = fields(json!(value));
            "list"
        }
        Command::Chats(value) => {
            flat = fields(json!(value));
            "chats"
        }
        Command::Search(value) => {
            flat = fields(json!(value));
            "search"
        }
        Command::Read(value) => {
            flat = fields(json!(value));
            "read"
        }
        Command::Status(value) => {
            flat = fields(json!(value));
            "status"
        }
        Command::Wait(value) => {
            flat = fields(json!(value));
            "wait"
        }
        Command::Export(value) => {
            flat = fields(json!(value));
            "export"
        }
        Command::Handoff(value) => {
            flat = fields(json!(value));
            "handoff"
        }
        Command::Lookup(value) => {
            flat = fields(json!(value));
            if let Some(agent) = flat.shift_remove("agent") {
                flat.insert("agentId".into(), agent);
            }
            "lookup-native-session"
        }
        Command::TranscriptSearch(action) => {
            flat.insert(
                "action".into(),
                json!(match action {
                    TranscriptSearchAction::Status => "status",
                    TranscriptSearchAction::Rebuild => "rebuild",
                    TranscriptSearchAction::Enable => "enable",
                    TranscriptSearchAction::Disable => "disable",
                }),
            );
            "transcript-search"
        }
        Command::Metadata(id, mutation) => {
            flat.insert("chatId".into(), json!(id));
            match mutation {
                ChatMetadataCommand::Pin(true) => "pin",
                ChatMetadataCommand::Pin(false) => "unpin",
                ChatMetadataCommand::Archive(true) => "archive",
                ChatMetadataCommand::Archive(false) => "unarchive",
                ChatMetadataCommand::Rename(title) => {
                    flat.insert("title".into(), json!(title));
                    "rename"
                }
                ChatMetadataCommand::SetTags(tags) => {
                    flat.insert("tags".into(), json!(tags));
                    "set-tags"
                }
                ChatMetadataCommand::SetParent(id) => {
                    flat.insert("parentChatId".into(), json!(id));
                    "set-parent"
                }
            }
        }
        Command::Permission(control, decision) => {
            flat = fields(
                json!({"chatId":control.chat_id, "permissionOccurrenceId":control.permission_occurrence_id,
                "runId":control.run_id, "serverInstanceId":control.server_instance_id}),
            );
            match decision {
                PermissionDecision::Boolean(allow) => {
                    flat.insert("allow".into(), json!(allow));
                    "permission-decision"
                }
                PermissionDecision::Answer(answers) => {
                    flat.insert("response".into(), json!({"type":"ask-user-question-response","outcome":"answered","answers":answers}));
                    "permission-answer"
                }
            }
        }
        Command::Row(value, input) => {
            flat = fields(
                json!({"chatId":value.chat_id, "presentation":value.presentation, "format":value.format, "disclosure":value.disclosure}),
            );
            optional(&mut flat, "title", value.title);
            add_input(&mut flat, "content", "readsContentFromStdin", Some(input));
            "add-row"
        }
        Command::Start {
            invocation,
            input,
            requested_cwd,
            asynchronous,
        } => {
            let request = invocation.selection;
            flat = fields(json!({"agentId":request.agent_id, "cwd":invocation.cwd}));
            selection(&mut flat, request.model_selection);
            flat.extend(fields(json!(request.modes)));
            if invocation.executor_id.is_some() {
                optional(&mut flat, "requestedCwd", requested_cwd);
            }
            optional(&mut flat, "executorId", invocation.executor_id);
            optional(&mut flat, "parentChatId", invocation.parent_chat_id);
            optional(
                &mut flat,
                "orderedPreambleIds",
                invocation.ordered_preamble_ids,
            );
            consultation(&mut flat, invocation.options, input);
            if asynchronous { "start-async" } else { "start" }
        }
        Command::Resume(invocation, input) => {
            flat = fields(json!({"chatId":invocation.chat_id}));
            optional(&mut flat, "agentId", invocation.agent_id);
            if let Some(value) = invocation.model_selection {
                selection(&mut flat, value);
            }
            flat.extend(fields(json!(invocation.modes)));
            consultation(&mut flat, invocation.options, input);
            "resume"
        }
        Command::ResumeAsync {
            chat_id,
            input,
            allow_steer,
            presentation,
        } => {
            flat = fields(json!({"chatId":chat_id, "allowSteer":allow_steer}));
            optional(&mut flat, "userMessagePresentation", presentation);
            add_input(&mut flat, "message", "readsMessageFromStdin", Some(input));
            "resume-async"
        }
        Command::Fork {
            source,
            input,
            allow_handoff_fork,
            asynchronous,
        } => {
            flat = fields(json!({"sourceChatId":source,"allowHandoffFork":allow_handoff_fork}));
            add_input(&mut flat, "message", "readsMessageFromStdin", input);
            if asynchronous { "fork-async" } else { "fork" }
        }
        Command::Stop(id) => {
            flat.insert("chatId".into(), json!(id));
            "stop"
        }
    };
    flat.insert("kind".into(), json!(command));
    flat.extend(fields(json!(parsed.connection)));
    if !matches!(command, "lookup-native-session" | "export" | "handoff") {
        flat.insert("json".into(), json!(parsed.json));
    }
    Value::Object(flat)
}
