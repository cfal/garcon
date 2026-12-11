use std::{error::Error, fmt, process::Stdio, time::Duration};

use garcon_agents_acp::{shutdown::AcpShutdown, transport::AcpCommand};
use garcon_agents_common::shared::shared_probe::wait_unless_aborted;
use garcon_interface::{errors::AgentIntegrationErrorCode as Code, resources::ExecutorResult};
use serde_json::{Map, Value};
use tokio::{
    io::{AsyncRead, AsyncReadExt},
    process::Command,
    time::timeout,
};
use tokio_util::sync::CancellationToken;

use crate::config::{FxConfig, child_environment, integration_error, launch_error};

pub const VERSION_COMMAND: &str = "--version";
pub const STATUS_COMMAND: &str = "status --json";
pub const MODELS_COMMAND: &str = "models --json";

pub const PROBE_TIMEOUT: Duration = Duration::from_secs(10);
pub const MODELS_TIMEOUT: Duration = Duration::from_secs(20);

const MAX_VERSION_BYTES: usize = 4 * 1024;
const MAX_STATUS_BYTES: usize = 1024 * 1024;
const MAX_MODELS_BYTES: usize = 8 * 1024 * 1024;
const MAX_DETAIL_CHARS: usize = 300;
const READ_CHUNK: usize = 16 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FxCliResult {
    pub stdout: String,
    pub stderr: String,
    pub exit_code: Option<i32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FxCliTimeout {
    pub command: &'static str,
    pub limit: Duration,
}

impl fmt::Display for FxCliTimeout {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "fx {} timed out after {} ms",
            self.command,
            self.limit.as_millis()
        )
    }
}

impl Error for FxCliTimeout {}

pub(crate) async fn run_fx(
    config: &FxConfig,
    command: &'static str,
    args: &[&str],
    deadline: Duration,
    output_limit: usize,
    signal: Option<&CancellationToken>,
) -> ExecutorResult<FxCliResult> {
    let binary = wait_unless_aborted(config.binary_async(), signal).await?;
    let env = child_environment(&Default::default())?;
    let shutdown = config.shutdown();
    let _admitted = shutdown.map(AcpShutdown::admit).transpose()?;
    let mut child = Command::new(&binary);
    child
        .args(args)
        .env_clear()
        .envs(
            env.into_iter()
                .filter_map(|(name, value)| Some((name, value?))),
        )
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(unix)]
    child.kill_on_drop(true);
    let process = AcpCommand::spawn(child, shutdown, |error| launch_error(error, &binary)).await?;
    let piped = || integration_error(Code::UNAVAILABLE, "The Vercel fx CLI could not be piped.");
    let stdout = process.take_stdout().ok_or_else(piped)?;
    let stderr = process.take_stderr().ok_or_else(piped)?;
    wait_unless_aborted(
        async {
            timeout(
                deadline,
                collect(&process, stdout, stderr, command, &binary, output_limit),
            )
            .await
            .map_err(|_| timeout_error(command, deadline))
        },
        signal,
    )
    .await?
}

async fn collect(
    process: &AcpCommand,
    mut stdout: Box<dyn AsyncRead + Unpin>,
    mut stderr: Box<dyn AsyncRead + Unpin>,
    command: &'static str,
    binary: &str,
    output_limit: usize,
) -> Result<FxCliResult, Box<dyn Error>> {
    let mut wait = process.wait();
    let mut out = Vec::new();
    let mut err = Vec::new();
    let mut out_chunk = [0u8; READ_CHUNK];
    let mut err_chunk = [0u8; READ_CHUNK];
    let (mut out_open, mut err_open) = (true, true);
    let mut exit_code = None;
    while out_open || err_open || exit_code.is_none() {
        tokio::select! {
            read = stdout.read(&mut out_chunk), if out_open => {
                match read {
                    Ok(0) | Err(_) => out_open = false,
                    Ok(count) => {
                        out.extend_from_slice(&out_chunk[..count]);
                        if out.len() > output_limit {
                            return Err(overflow(command, binary, output_limit));
                        }
                    }
                }
            }
            read = stderr.read(&mut err_chunk), if err_open => {
                match read {
                    Ok(0) | Err(_) => err_open = false,
                    Ok(count) => {
                        err.extend_from_slice(&err_chunk[..count]);
                        if err.len() > output_limit {
                            return Err(overflow(command, binary, output_limit));
                        }
                    }
                }
            }
            status = &mut wait, if exit_code.is_none() => {
                exit_code = Some(status?);
            }
        }
    }
    Ok(FxCliResult {
        stdout: decode_text(&out),
        stderr: decode_text(&err),
        exit_code,
    })
}

fn decode_text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes)).into_owned()
}

fn timeout_error(command: &'static str, limit: Duration) -> Box<dyn Error> {
    FxCliTimeout { command, limit }.into()
}

fn overflow(command: &'static str, binary: &str, output_limit: usize) -> Box<dyn Error> {
    integration_error(
        Code::BINARY_NOT_FOUND,
        format!(
            "{binary} is not the Vercel fx coding agent: its reply to `fx {command}` exceeded {output_limit} bytes."
        ),
    )
}

pub(crate) fn not_fx(binary: &str) -> Box<dyn Error> {
    integration_error(
        Code::BINARY_NOT_FOUND,
        format!(
            "{binary} is not the Vercel fx coding agent. Install Vercel fx or set GARCON_FX_BINARY."
        ),
    )
}

pub(crate) fn unreadable(command: &'static str) -> Box<dyn Error> {
    integration_error(
        Code::UNAVAILABLE,
        format!(
            "The Vercel fx CLI printed an unreadable reply to `fx {command}`. Install Vercel fx 0.0.20 or newer, or set GARCON_FX_BINARY."
        ),
    )
}

pub(crate) fn parse_object(stdout: &str) -> Option<Map<String, Value>> {
    garcon_js::json::parse(garcon_js::trim(stdout))
        .ok()?
        .as_object()
        .cloned()
}

pub(crate) fn cli_failure(command: &'static str, result: &FxCliResult) -> String {
    let detail = structured_error(&result.stdout, command)
        .or_else(|| plain_detail(&result.stderr))
        .unwrap_or_default();
    let code = result
        .exit_code
        .map_or_else(|| "unknown".to_owned(), |code| code.to_string());
    if detail.is_empty() {
        format!("fx {command} exited with code {code}")
    } else {
        format!("fx {command} exited with code {code}: {detail}")
    }
}

fn structured_error(stdout: &str, command: &'static str) -> Option<String> {
    let value = parse_object(stdout)?;
    let kind = command.split(' ').next()?;
    if value.get("kind").and_then(Value::as_str) != Some(kind) {
        return None;
    }
    let message = value
        .get("error")
        .and_then(Value::as_str)
        .filter(|message| !message.is_empty())?;
    let code = value
        .get("code")
        .and_then(Value::as_str)
        .filter(|code| !code.is_empty())
        .map(|code| format!(" ({code})"))
        .unwrap_or_default();
    Some(format!("{message}{code}"))
}

fn plain_detail(stderr: &str) -> Option<String> {
    let detail = stderr
        .lines()
        .map(garcon_js::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let detail = garcon_js::trim(detail.strip_prefix("Error:").unwrap_or(&detail));
    (!detail.is_empty()).then(|| clip(detail))
}

pub(crate) fn clip(text: &str) -> String {
    let mut clipped: String = text.chars().take(MAX_DETAIL_CHARS).collect();
    if clipped.len() < text.len() {
        clipped.push('…');
    }
    clipped
}
