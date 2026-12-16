use std::collections::HashSet;

use garcon_contract::{
    ask_user_question_response::{
        AskUserQuestionDecisionResponse, normalize_ask_user_question_decision_response,
    },
    chat_id::ChatId,
    chat_modes::{
        PERMISSION_MODE_VALUES, THINKING_MODE_VALUES, is_permission_mode, is_thinking_mode,
    },
    chat_row_contracts::parse_chat_row_title,
    chat_title_contracts::{CHAT_TITLE_MAX_BYTES, is_chat_title_within_limit},
    cli_presentation::{
        CLI_PRESENTATION_STYLE_LIST, CliBodyDisclosure, CliCustomStyle, CliPresentation,
        CliRowFormat, is_cli_presentation_style, normalize_cli_hex_color,
    },
    command_request_validation::is_command_correlation_id_within_limit,
    preambles::{PREAMBLE_MAX_COUNT, split_preamble_selection},
    start_selection::ExplicitModes,
    tags::{normalize_tag_slug, normalize_tags},
    user_message_presentation::UserMessagePresentation,
};
use garcon_js::{
    OptionalNullable,
    json::{self as js_json, WellFormedJsonError},
    path::native,
    trim,
};
use serde_json::{Value, json};

use crate::{
    args::parse_options::ParsedOptions,
    commands::{
        catalog_selection::{RequestedModelSelection, RequestedStartSelection},
        chat_metadata::ChatMetadataCommand,
        chat_permission::{PermissionControl, PermissionDecision},
        chat_row::AddRowCliCommand,
        consultation::{ConsultationOptions, ResumeInvocation, StartInvocation},
    },
    errors::{CliError, argument_error},
};

use super::{CliInput, Command, control_chat_id, nonempty, one_chat, reject_except, require};

const PRESENTATION_FLAGS: &[&str] = &["message-title", "message-style", "color", "collapsible"];

pub(super) fn is_exact_id(value: &str) -> bool {
    !value.is_empty() && trim(value) == value && is_command_correlation_id_within_limit(value)
}

pub(super) fn parse_tags(parsed: &ParsedOptions<'_>) -> Result<Vec<String>, CliError> {
    let tags = parsed.repeated("tag");
    require(
        tags.iter().all(|tag| !normalize_tag_slug(tag).is_empty()),
        "--tag must contain letters or numbers",
    )?;
    Ok(normalize_tags(
        &tags.iter().map(|tag| json!(tag)).collect::<Vec<_>>(),
    ))
}

fn parse_color(parsed: &ParsedOptions<'_>) -> Result<Option<CliCustomStyle>, CliError> {
    let Some(value) = parsed.text("color") else {
        return Ok(None);
    };
    let error =
        || argument_error("--color must be one or two six-digit hex colors separated by a comma");
    let mut parts = value.split(',');
    let light = parts
        .next()
        .filter(|value| !value.is_empty())
        .ok_or_else(error)?;
    let dark = parts.next().unwrap_or(light);
    if dark.is_empty() || parts.next().is_some() {
        return Err(error());
    }
    Ok(Some(CliCustomStyle {
        light_accent: normalize_cli_hex_color(light).ok_or_else(error)?,
        dark_accent: normalize_cli_hex_color(dark).ok_or_else(error)?,
    }))
}

fn row_title(value: Option<&str>) -> Result<Option<String>, CliError> {
    let value = value.map_or(Value::Null, |value| json!(value));
    parse_chat_row_title(&value)
        .map(|value| value.map(str::to_owned))
        .map_err(|error| argument_error(error.to_string()).with_cause(error))
}

fn user_presentation(
    parsed: &ParsedOptions<'_>,
) -> Result<Option<UserMessagePresentation>, CliError> {
    let style = parsed.text("message-style");
    if style.is_some_and(|style| is_cli_presentation_style(&json!(style)).is_none()) {
        return Err(argument_error(format!(
            "--message-style must be one of: {CLI_PRESENTATION_STYLE_LIST}"
        )));
    }
    let color = parse_color(parsed)?;
    if color.is_some() && style.is_some_and(|style| style != "custom") {
        return Err(argument_error(
            "--color cannot be combined with a preset --message-style",
        ));
    }
    let title = row_title(parsed.text("message-title"))?;
    let collapsed = parsed.flag("collapsible");
    if style.is_none() && color.is_none() && title.is_none() {
        return Ok(collapsed.then_some(UserMessagePresentation::Collapsed));
    }
    let presentation = if let Some(custom_style) = color {
        CliPresentation::Custom { custom_style }
    } else {
        match style {
            Some("info") => CliPresentation::Info,
            Some("error") => CliPresentation::Error,
            Some("custom") => {
                return Err(argument_error("--message-style custom requires --color"));
            }
            _ => CliPresentation::Notice,
        }
    };
    Ok(Some(UserMessagePresentation::Styled {
        presentation,
        title,
        collapsed,
    }))
}

fn parse_modes(parsed: &ParsedOptions<'_>) -> Result<ExplicitModes, CliError> {
    let permission_mode = parsed
        .text("permissions")
        .map(|value| {
            is_permission_mode(&json!(value)).ok_or_else(|| {
                let modes = PERMISSION_MODE_VALUES
                    .iter()
                    .map(|mode| mode.as_str())
                    .collect::<Vec<_>>()
                    .join(", ");
                argument_error(format!("--permissions must be one of: {modes}"))
            })
        })
        .transpose()?;
    let thinking_mode = parsed.text("reasoning-effort");
    if thinking_mode.is_some_and(|value| is_thinking_mode(&json!(value)).is_none()) {
        let modes = THINKING_MODE_VALUES
            .iter()
            .map(|mode| mode.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        return Err(argument_error(format!(
            "--reasoning-effort must be one of: {modes}"
        )));
    }
    Ok(ExplicitModes {
        permission_mode,
        thinking_mode: thinking_mode.map(str::to_owned),
    })
}

fn preambles(parsed: &ParsedOptions<'_>) -> Result<Option<Vec<String>>, CliError> {
    let ids = parsed.repeated("preamble");
    if parsed.flag("no-preamble") {
        require(
            ids.is_empty(),
            "--no-preamble cannot be combined with --preamble",
        )?;
        return Ok(Some(Vec::new()));
    }
    if ids.is_empty() {
        return Ok(None);
    }
    if ids.len() > PREAMBLE_MAX_COUNT {
        return Err(argument_error(format!(
            "--preamble may be specified at most {PREAMBLE_MAX_COUNT} times"
        )));
    }
    let mut seen = HashSet::new();
    for &selection in ids {
        let (id, _) = split_preamble_selection(selection).ok_or_else(|| {
            if selection.contains(':') {
                argument_error("--preamble requires UUID:group with a valid named group or a bare UUID for default")
            } else {
                argument_error("--preamble must be a canonical UUID v4")
            }
        })?;
        require(seen.insert(id), "--preamble cannot contain duplicate IDs")?;
    }
    Ok(Some(ids.iter().map(|id| (*id).into()).collect()))
}

fn input(args: &[&str], noun: &str) -> Result<CliInput, CliError> {
    if args == ["-"] {
        return Ok(CliInput::Stdin);
    }
    if args.contains(&"-") {
        return Err(argument_error(format!(
            "stdin marker - must be the only {noun} argument"
        )));
    }
    let value = args.join(" ");
    if trim(&value).is_empty() {
        return Err(argument_error(format!("the {noun} must not be empty")));
    }
    Ok(CliInput::Text(value))
}

pub(super) fn parse_consultation(
    parsed: &ParsedOptions<'_>,
    verb: &str,
    tags: &[String],
    cwd: &str,
) -> Result<Command, CliError> {
    let resume = verb == "resume";
    let mut allowed = vec![
        "agent",
        "provider",
        "endpoint",
        "model",
        "permissions",
        "reasoning-effort",
        "title",
        "tag",
        "json",
    ];
    allowed.extend(PRESENTATION_FLAGS);
    if !resume {
        allowed.extend(["cwd", "executor", "parent", "no-preamble", "preamble"]);
    }
    reject_except(parsed, verb, &allowed)?;
    let title = nonempty(parsed, "title")?.map(|title| trim(title).to_owned());
    if title
        .as_deref()
        .is_some_and(|title| !is_chat_title_within_limit(title))
    {
        return Err(argument_error(format!(
            "--title must be at most {CHAT_TITLE_MAX_BYTES} UTF-8 bytes"
        )));
    }
    let options = ConsultationOptions {
        title,
        additional_tags: tags
            .iter()
            .filter(|tag| tag.as_str() != "cli")
            .cloned()
            .collect(),
        user_message_presentation: user_presentation(parsed)?,
    };
    let modes = parse_modes(parsed)?;
    let preambles = if resume { None } else { preambles(parsed)? };
    let provider = parsed.text("provider");
    let endpoint = parsed.text("endpoint");
    let model = parsed.text("model");
    require(
        endpoint.is_none() || provider.is_some(),
        "--endpoint requires --provider",
    )?;
    require(
        !resume || provider.is_none() || model.is_some(),
        "--provider and --endpoint require --model when resuming",
    )?;
    let args = &parsed.positionals[1..];
    if resume && args.len() < 2 {
        return Err(argument_error("resume requires one chat ID and a prompt"));
    }
    let words = if resume { &args[1..] } else { args };
    require(!words.is_empty(), "a prompt is required")?;
    let prompt = input(words, "prompt")?;
    let selection = model.map(|model| RequestedModelSelection {
        model: model.into(),
        endpoint_id: endpoint.map(str::to_owned),
        provider_id: provider.map_or(OptionalNullable::ABSENT, |provider| {
            OptionalNullable::some(provider.into())
        }),
    });
    let agent_id = parsed.text("agent");
    if resume {
        let chat_id = ChatId::parse_str(args[0]).map_err(|error| {
            argument_error("resume chat ID must be a valid Garcon chat ID").with_cause(error)
        })?;
        return Ok(Command::Resume(
            ResumeInvocation {
                chat_id,
                agent_id: agent_id.map(str::to_owned),
                model_selection: selection,
                modes,
                options,
            },
            prompt,
        ));
    }
    let agent_id = agent_id.ok_or_else(|| argument_error("--agent is required for a new chat"))?;
    let model_selection =
        selection.ok_or_else(|| argument_error("--model is required for a new chat"))?;
    let parent_chat_id = parsed
        .text("parent")
        .map(|value| {
            ChatId::parse_str(value).map_err(|error| {
                argument_error("--parent must be a valid Garcon chat ID").with_cause(error)
            })
        })
        .transpose()?;
    let requested_cwd = parsed.text("cwd");
    Ok(Command::Start {
        invocation: StartInvocation {
            selection: RequestedStartSelection {
                agent_id: agent_id.into(),
                model_selection,
                modes,
            },
            cwd: native::resolve(cwd, &[requested_cwd.unwrap_or(".")]),
            executor_id: parsed.text("executor").map(str::to_owned),
            parent_chat_id,
            ordered_preamble_ids: preambles,
            options,
        },
        input: prompt,
        requested_cwd: requested_cwd.map(str::to_owned),
        asynchronous: verb == "start-async",
    })
}

pub(super) fn parse_control(
    parsed: &ParsedOptions<'_>,
    verb: &str,
    tags: &[String],
) -> Result<Command, CliError> {
    let args = &parsed.positionals[1..];
    match verb {
        "resume-async" => {
            let mut allowed = vec!["allow-steer", "json"];
            allowed.extend(PRESENTATION_FLAGS);
            reject_except(parsed, verb, &allowed)?;
            let [chat, message] = args else {
                return Err(argument_error(
                    "resume-async requires a chat ID and one message",
                ));
            };
            let chat_id = control_chat_id(chat, verb)?;
            let input = input(&[message], "message")?;
            Ok(Command::ResumeAsync {
                chat_id,
                input,
                allow_steer: parsed.flag("allow-steer"),
                presentation: user_presentation(parsed)?,
            })
        }
        "fork" | "fork-async" => {
            reject_except(parsed, verb, &["allow-handoff-fork", "json"])?;
            let asynchronous = verb == "fork-async";
            let missing = if asynchronous {
                "fork-async requires a source chat ID and a message"
            } else {
                "fork requires a source chat ID"
            };
            let [source, rest @ ..] = args else {
                return Err(argument_error(missing));
            };
            let source = control_chat_id(source, verb)?;
            if asynchronous {
                require(!rest.is_empty(), missing)?;
            }
            let input = (!rest.is_empty())
                .then(|| input(rest, "message"))
                .transpose()?;
            Ok(Command::Fork {
                source,
                input,
                allow_handoff_fork: parsed.flag("allow-handoff-fork"),
                asynchronous,
            })
        }
        "stop" => {
            reject_except(parsed, verb, &["json"])?;
            Ok(Command::Stop(one_chat(args, verb)?))
        }
        "permission-decision" | "permission-answer" => parse_permission(parsed, verb, args),
        "add-row" => parse_row(parsed, args),
        "rename" => {
            reject_except(parsed, verb, &["json"])?;
            let [chat, title @ ..] = args else {
                return Err(argument_error("rename requires a chat ID and title"));
            };
            require(!title.is_empty(), "rename requires a chat ID and title")?;
            let title = trim(&title.join(" ")).to_owned();
            require(!title.is_empty(), "rename title must not be empty")?;
            if !is_chat_title_within_limit(&title) {
                return Err(argument_error(format!(
                    "title must be at most {CHAT_TITLE_MAX_BYTES} UTF-8 bytes"
                )));
            }
            Ok(Command::Metadata(
                control_chat_id(chat, verb)?,
                ChatMetadataCommand::Rename(title),
            ))
        }
        "set-tags" => {
            reject_except(parsed, verb, &["tag", "clear", "json"])?;
            let [chat] = args else {
                return Err(argument_error("set-tags requires exactly one chat ID"));
            };
            let clear = parsed.flag("clear");
            require(
                clear != parsed.values.contains_key("tag"),
                "set-tags requires either repeatable --tag or --clear",
            )?;
            Ok(Command::Metadata(
                control_chat_id(chat, verb)?,
                ChatMetadataCommand::SetTags(tags.to_vec()),
            ))
        }
        "set-parent" => {
            reject_except(parsed, verb, &["clear", "json"])?;
            let (id, parent) = match (parsed.flag("clear"), args) {
                (true, [id]) => (*id, None),
                (false, [id, parent]) => (*id, Some(*parent)),
                _ => {
                    return Err(argument_error(
                        "set-parent requires a chat ID and either a parent chat ID or --clear",
                    ));
                }
            };
            Ok(Command::Metadata(
                control_chat_id(id, verb)?,
                ChatMetadataCommand::SetParent(
                    parent
                        .map(|parent| control_chat_id(parent, verb))
                        .transpose()?,
                ),
            ))
        }
        "pin" | "unpin" | "archive" | "unarchive" => {
            reject_except(parsed, verb, &["json"])?;
            let chat = one_chat(args, verb)?;
            let command = match verb {
                "pin" | "unpin" => ChatMetadataCommand::Pin(verb == "pin"),
                _ => ChatMetadataCommand::Archive(verb == "archive"),
            };
            Ok(Command::Metadata(chat, command))
        }
        _ => Err(argument_error(format!("unknown command: {verb}"))),
    }
}

fn parse_permission(
    parsed: &ParsedOptions<'_>,
    verb: &str,
    args: &[&str],
) -> Result<Command, CliError> {
    let answer = verb == "permission-answer";
    let allowed = if answer {
        &["run", "server-instance", "answers", "json"][..]
    } else {
        &["run", "server-instance", "json"]
    };
    reject_except(parsed, verb, allowed)?;
    let (chat, occurrence, decision) = if answer {
        let [chat, occurrence] = args else {
            return Err(argument_error(
                "permission-answer requires a chat ID and permission occurrence ID",
            ));
        };
        let input = parsed.text("answers").ok_or_else(|| {
            argument_error("permission-answer requires --answers with a JSON array")
        })?;
        let answers = js_json::parse_well_formed(input).map_err(|error| match error {
            WellFormedJsonError::Syntax(error) => {
                argument_error("--answers must be valid JSON").with_cause(error)
            }
            WellFormedJsonError::LoneSurrogate => {
                argument_error("--answers must be well-formed Unicode")
            }
        })?;
        let response = normalize_ask_user_question_decision_response(&json!({
            "type": "ask-user-question-response", "outcome": "answered", "answers": answers,
        }));
        let Some(AskUserQuestionDecisionResponse::Answered { answers }) = response else {
            return Err(argument_error(
                "--answers must be a bounded array of unique question IDs, selected option IDs, and optional nonblank text of at most 16 KiB UTF-8",
            ));
        };
        (*chat, *occurrence, PermissionDecision::Answer(answers))
    } else {
        let [chat, occurrence, decision] = args else {
            return Err(argument_error(
                "permission-decision requires a chat ID, permission occurrence ID, and allow or deny",
            ));
        };
        let allow = match *decision {
            "allow" => true,
            "deny" => false,
            _ => {
                return Err(argument_error(
                    "permission-decision decision must be allow or deny",
                ));
            }
        };
        (*chat, *occurrence, PermissionDecision::Boolean(allow))
    };
    let exact_id = |value: Option<&str>, flag: &str| {
        value
            .filter(|value| is_exact_id(value))
            .map(str::to_owned)
            .ok_or_else(|| argument_error(format!("{flag} requires one valid exact ID")))
    };
    Ok(Command::Permission(
        PermissionControl {
            chat_id: control_chat_id(chat, verb)?,
            permission_occurrence_id: exact_id(Some(occurrence), "permission occurrence ID")?,
            run_id: exact_id(parsed.text("run"), "--run")?,
            server_instance_id: exact_id(parsed.text("server-instance"), "--server-instance")?,
        },
        decision,
    ))
}

fn parse_row(parsed: &ParsedOptions<'_>, args: &[&str]) -> Result<Command, CliError> {
    let verb = "add-row";
    reject_except(
        parsed,
        verb,
        &["title", "type", "color", "markdown", "collapsible", "json"],
    )?;
    let [chat, content] = args else {
        return Err(argument_error(
            "add-row requires a chat ID and one content argument",
        ));
    };
    let requirement = "add-row requires --type info or --type notice or --type error or --color";
    let style = parsed.text("type");
    if style.is_some_and(|style| is_cli_presentation_style(&json!(style)).is_none()) {
        return Err(argument_error(requirement));
    }
    let color = parse_color(parsed)?;
    if color.is_some() && style.is_some_and(|style| style != "custom") {
        return Err(argument_error(
            "--color cannot be combined with a preset --type",
        ));
    }
    let presentation = if let Some(custom_style) = color {
        CliPresentation::Custom { custom_style }
    } else {
        match style {
            Some("notice") => CliPresentation::Notice,
            Some("error") => CliPresentation::Error,
            Some("info") => CliPresentation::Info,
            Some("custom") => return Err(argument_error("--type custom requires --color")),
            _ => return Err(argument_error(requirement)),
        }
    };
    let title = row_title(parsed.text("title"))?;
    let input = if *content == "-" {
        CliInput::Stdin
    } else {
        require(
            !trim(content).is_empty(),
            "the row content must not be empty",
        )?;
        CliInput::Text((*content).into())
    };
    Ok(Command::Row(
        AddRowCliCommand {
            chat_id: control_chat_id(chat, verb)?,
            presentation,
            title,
            format: if parsed.flag("markdown") {
                CliRowFormat::Markdown
            } else {
                CliRowFormat::Plain
            },
            disclosure: if parsed.flag("collapsible") {
                CliBodyDisclosure::Collapsed
            } else {
                CliBodyDisclosure::Expanded
            },
        },
        input,
    ))
}
