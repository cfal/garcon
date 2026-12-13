use garcon_contract::browser::{
    BROWSER_MAX_TEXT_BYTES, BrowserAutomationAction, BrowserMouseButton, BrowserNavigation,
    BrowserTabTarget,
};
use garcon_js::{path::native, trim};
use serde::Serialize;
use tokio::io::AsyncRead;
use tokio_util::sync::CancellationToken;

use crate::{
    args::{
        connection_options::CliConnectionOptions, parse_options::ParsedOptions,
        stdin::read_bounded_utf8,
    },
    errors::{CliError, argument_error},
};

pub const BROWSER_STRING_OPTIONS: &[&str] = &[
    "button",
    "ref",
    "dx",
    "dy",
    "text",
    "url",
    "timeout-ms",
    "dialog-id",
];
pub const BROWSER_BOOLEAN_OPTIONS: &[&str] = &["double", "submit"];
const BROWSER_ACTIONS: &[&str] = &[
    "tabs",
    "open",
    "close",
    "navigate",
    "back",
    "forward",
    "reload",
    "snapshot",
    "click",
    "hover",
    "type",
    "press",
    "select",
    "scroll",
    "upload",
    "evaluate",
    "wait",
    "screenshot",
    "dialog",
    "release",
];
const DEFAULT_WAIT_MS: u32 = 10_000;
const BROWSER_STDIN_BYTES: usize = BROWSER_MAX_TEXT_BYTES + 2;

#[derive(Debug, Clone, Serialize)]
#[serde(
    tag = "operation",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
pub enum BrowserOperation {
    Tabs,
    Open {
        url: Option<String>,
    },
    Close {
        tab_id: String,
    },
    Navigate {
        tab_id: String,
        navigation: BrowserNavigation,
    },
    Release {
        tab_id: String,
    },
    Dialog {
        tab_id: String,
        dialog_id: String,
        accept: bool,
        prompt_text: Option<String>,
    },
    Automate {
        tab_id: String,
        action: BrowserAutomationAction,
    },
    Screenshot {
        tab_id: String,
        output_path: String,
        force: bool,
    },
}

impl BrowserOperation {
    pub fn mutates(&self) -> bool {
        !matches!(self, Self::Tabs)
    }
}

#[derive(Debug, Serialize)]
#[serde(tag = "kind", rename = "browser", rename_all = "camelCase")]
pub struct BrowserCliCommand {
    #[serde(flatten)]
    pub connection: CliConnectionOptions,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub executor_id: Option<String>,
    pub operation: BrowserOperation,
    pub json: bool,
    pub reads_stdin: bool,
}

pub fn parse_browser_cli_command(
    parsed: &ParsedOptions<'_>,
    connection: CliConnectionOptions,
    cwd: &str,
) -> Result<BrowserCliCommand, CliError> {
    let action = parsed.positionals.get(1).copied().unwrap_or_default();
    let args = parsed.positionals.get(2..).unwrap_or_default();
    let allowed: &[&str] = match action {
        "click" => &["button", "double"],
        "type" => &["submit"],
        "scroll" => &["ref", "dx", "dy"],
        "wait" => &["text", "url", "timeout-ms"],
        "screenshot" => &["output", "force"],
        "dialog" => &["dialog-id", "text"],
        action if BROWSER_ACTIONS.contains(&action) => &[],
        _ => {
            return Err(argument_error(format!(
                "browser requires one verb: {}",
                BROWSER_ACTIONS.join(", ")
            )));
        }
    };
    for key in parsed.values.keys() {
        if !["config-dir", "runtime", "json", "executor"].contains(key) && !allowed.contains(key) {
            return Err(argument_error(format!(
                "--{key} cannot be used with browser {action}"
            )));
        }
    }
    let usage = |shape: &str| argument_error(format!("usage: browser {action} {shape}"));
    let tab = |id: &str| -> Result<String, CliError> {
        BrowserTabTarget {
            runtime_id: None,
            tab_id: id.to_owned(),
        }
        .validate()
        .map_err(|_| {
            argument_error(format!(
                "browser {action} requires a tab ID from `browser tabs` or `browser open`"
            ))
        })?;
        Ok(id.to_owned())
    };
    let automate = |tab_id: &str, action: BrowserAutomationAction| -> Result<_, CliError> {
        Ok(BrowserOperation::Automate {
            tab_id: tab(tab_id)?,
            action,
        })
    };
    let mut reads_stdin = false;
    let operation = match (action, args) {
        ("tabs", []) => BrowserOperation::Tabs,
        ("tabs", _) => return Err(argument_error("browser tabs takes no arguments")),
        ("open", [] | [_]) => BrowserOperation::Open {
            url: match args.first() {
                Some(url) if trim(url).is_empty() => {
                    return Err(argument_error("the URL must not be empty"));
                }
                url => url.map(|url| (*url).to_owned()),
            },
        },
        ("open", _) => return Err(usage("[<url>]")),
        ("close", [id]) => BrowserOperation::Close { tab_id: tab(id)? },
        ("release", [id]) => BrowserOperation::Release { tab_id: tab(id)? },
        ("navigate", [id, url]) => BrowserOperation::Navigate {
            tab_id: tab(id)?,
            navigation: BrowserNavigation::Url {
                url: (*url).to_owned(),
            },
        },
        ("navigate", _) => return Err(usage("<tab-id> <url>")),
        ("back" | "forward" | "reload", [id]) => BrowserOperation::Navigate {
            tab_id: tab(id)?,
            navigation: match action {
                "back" => BrowserNavigation::Back,
                "forward" => BrowserNavigation::Forward,
                _ => BrowserNavigation::Reload,
            },
        },
        ("snapshot", [id]) => automate(id, BrowserAutomationAction::Snapshot)?,
        ("click", [id, reference]) => automate(
            id,
            BrowserAutomationAction::Click {
                reference: (*reference).to_owned(),
                button: match parsed.text("button").unwrap_or("left") {
                    "left" => BrowserMouseButton::Left,
                    "middle" => BrowserMouseButton::Middle,
                    "right" => BrowserMouseButton::Right,
                    _ => return Err(argument_error("--button must be left, middle, or right")),
                },
                click_count: if parsed.flag("double") { 2 } else { 1 },
            },
        )?,
        ("click", _) => return Err(usage("<tab-id> <ref>")),
        ("hover", [id, reference]) => automate(
            id,
            BrowserAutomationAction::Hover {
                reference: (*reference).to_owned(),
            },
        )?,
        ("hover", _) => return Err(usage("<tab-id> <ref>")),
        ("type", [id, reference, text]) => {
            reads_stdin = *text == "-";
            automate(
                id,
                BrowserAutomationAction::Type {
                    reference: (*reference).to_owned(),
                    text: if reads_stdin { "" } else { *text }.to_owned(),
                    submit: parsed.flag("submit"),
                },
            )?
        }
        ("type", _) => return Err(usage("<tab-id> <ref> <text|->")),
        ("press", [id, key]) => automate(
            id,
            BrowserAutomationAction::Press {
                key: (*key).to_owned(),
            },
        )?,
        ("press", _) => return Err(usage("<tab-id> <key>")),
        ("select", [id, reference, values @ ..]) if !values.is_empty() => automate(
            id,
            BrowserAutomationAction::Select {
                reference: (*reference).to_owned(),
                values: values.iter().map(|value| (*value).to_owned()).collect(),
            },
        )?,
        ("select", _) => return Err(usage("<tab-id> <ref> <value>...")),
        ("scroll", [id]) => {
            let delta = |flag: &str| -> Result<Option<f64>, CliError> {
                parsed
                    .text(flag)
                    .map(|value| {
                        value
                            .parse::<f64>()
                            .ok()
                            .filter(|value| value.is_finite())
                            .ok_or_else(|| {
                                argument_error(format!(
                                    "--{flag} must be a number of CSS pixels; write negative values as --{flag}=-300"
                                ))
                            })
                    })
                    .transpose()
            };
            let (delta_x, delta_y) = (delta("dx")?, delta("dy")?);
            if delta_x.is_none() && delta_y.is_none() && parsed.text("ref").is_none() {
                return Err(argument_error("browser scroll requires --dx or --dy"));
            }
            automate(
                id,
                BrowserAutomationAction::Scroll {
                    reference: parsed.text("ref").map(str::to_owned),
                    delta_x: delta_x.unwrap_or_default(),
                    delta_y: delta_y.unwrap_or_default(),
                },
            )?
        }
        ("scroll", _) => return Err(usage("<tab-id> [--ref <ref>] [--dx <px>] [--dy <px>]")),
        ("upload", [id, reference, paths @ ..]) if !paths.is_empty() => automate(
            id,
            BrowserAutomationAction::Upload {
                reference: (*reference).to_owned(),
                paths: paths.iter().map(|path| (*path).to_owned()).collect(),
            },
        )?,
        ("upload", _) => return Err(usage("<tab-id> <ref> <path>...")),
        ("evaluate", [id, expression]) => {
            reads_stdin = *expression == "-";
            automate(
                id,
                BrowserAutomationAction::Evaluate {
                    expression: if reads_stdin { "" } else { *expression }.to_owned(),
                },
            )?
        }
        ("evaluate", _) => return Err(usage("<tab-id> <expression|->")),
        ("wait", [id]) => automate(
            id,
            BrowserAutomationAction::Wait {
                text: parsed.text("text").map(str::to_owned),
                url_includes: parsed.text("url").map(str::to_owned),
                timeout_ms: match parsed.text("timeout-ms") {
                    None => DEFAULT_WAIT_MS,
                    Some(value) => value
                        .parse::<u32>()
                        .ok()
                        .filter(|_| value.bytes().all(|byte| byte.is_ascii_digit()))
                        .ok_or_else(|| {
                            argument_error("--timeout-ms must be an integer from 1 through 30000")
                        })?,
                },
            },
        )?,
        ("wait", _) => return Err(usage("<tab-id> [--text <text>] [--url <fragment>]")),
        ("screenshot", [id]) => {
            let output = parsed
                .text("output")
                .filter(|path| !trim(path).is_empty() && *path != "-")
                .ok_or_else(|| {
                    argument_error("browser screenshot requires --output <file> for the PNG")
                })?;
            BrowserOperation::Screenshot {
                tab_id: tab(id)?,
                output_path: native::resolve(cwd, &[output]),
                force: parsed.flag("force"),
            }
        }
        ("screenshot", _) => return Err(usage("<tab-id> --output <file> [--force]")),
        ("dialog", [id, answer @ ("accept" | "dismiss")]) => {
            let accept = *answer == "accept";
            let prompt_text = parsed.text("text").map(str::to_owned);
            if prompt_text.is_some() && !accept {
                return Err(argument_error("--text can only be used with dialog accept"));
            }
            BrowserOperation::Dialog {
                tab_id: tab(id)?,
                dialog_id: parsed
                    .text("dialog-id")
                    .filter(|id| {
                        garcon_contract::browser::is_valid_browser_id(id) && !id.trim().is_empty()
                    })
                    .ok_or_else(|| argument_error("browser dialog requires --dialog-id <id>"))?
                    .to_owned(),
                accept,
                prompt_text,
            }
        }
        ("dialog", _) => {
            return Err(usage(
                "<tab-id> accept|dismiss --dialog-id <id> [--text <prompt-text>]",
            ));
        }
        (_, _) => return Err(usage("<tab-id>")),
    };
    if !reads_stdin {
        validate(&operation)?;
    }
    Ok(BrowserCliCommand {
        connection,
        executor_id: parsed.text("executor").map(str::to_owned),
        operation,
        json: parsed.flag("json"),
        reads_stdin,
    })
}

fn validate(operation: &BrowserOperation) -> Result<(), CliError> {
    match operation {
        BrowserOperation::Automate { action, .. } => action
            .validate()
            .map_err(|error| argument_error(error.message)),
        _ => Ok(()),
    }
}

pub fn apply_browser_stdin(command: &mut BrowserCliCommand, input: &str) -> Result<(), CliError> {
    let BrowserOperation::Automate { action, .. } = &mut command.operation else {
        return Err(argument_error("this command does not accept stdin"));
    };
    match action {
        BrowserAutomationAction::Type { text, .. } => {
            let input = input
                .strip_suffix('\n')
                .map_or(input, |input| input.strip_suffix('\r').unwrap_or(input));
            *text = input.to_owned();
        }
        BrowserAutomationAction::Evaluate { expression } => *expression = input.to_owned(),
        _ => return Err(argument_error("this command does not accept stdin")),
    }
    validate(&command.operation)
}

pub async fn read_browser_stdin(
    source: impl AsyncRead + Unpin,
    signal: Option<&CancellationToken>,
) -> Result<String, CliError> {
    read_bounded_utf8(
        source,
        signal,
        BROWSER_STDIN_BYTES,
        "browser stdin must be valid UTF-8 of at most 64 KiB",
    )
    .await
}
