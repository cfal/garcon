use std::{error::Error, fmt, process::Stdio, time::Duration};

use garcon_agents_acp::{shutdown::AcpShutdown, transport::AcpCommand};
use garcon_interface::{
    errors::{AgentIntegrationError, AgentIntegrationErrorCode as Code},
    resources::ExecutorResult,
};
use serde_json::{Map, Value};
use tokio::{
    io::{AsyncRead, AsyncReadExt},
    process::Command,
    time::timeout,
};

use crate::config::{FxConfig, child_environment, integration_error, launch_error};

const MAX_DETAIL_CHARS: usize = 300;
const READ_CHUNK: usize = 16 * 1024;

#[derive(Clone, Copy, Debug)]
pub(crate) enum FxCommand {
    Version,
    Status,
    Models,
}

impl FxCommand {
    fn args(self) -> &'static [&'static str] {
        match self {
            Self::Version => &["--version"],
            Self::Status => &["status", "--json"],
            Self::Models => &["models", "--json"],
        }
    }

    fn output_limit(self) -> usize {
        match self {
            Self::Version => 4 * 1024,
            Self::Status => 1024 * 1024,
            Self::Models => 8 * 1024 * 1024,
        }
    }

    fn deadline(self) -> Duration {
        match self {
            Self::Version | Self::Status => Duration::from_secs(10),
            Self::Models => Duration::from_secs(20),
        }
    }
}

impl fmt::Display for FxCommand {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.args().join(" "))
    }
}

#[derive(Debug)]
pub(crate) struct FxCliTimeout(FxCommand);

impl fmt::Display for FxCliTimeout {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "fx {} timed out after {} ms",
            self.0,
            self.0.deadline().as_millis()
        )
    }
}

impl Error for FxCliTimeout {}

pub(crate) async fn run_fx(
    config: &FxConfig,
    binary: &str,
    command: FxCommand,
) -> ExecutorResult<String> {
    let env = child_environment(&Default::default());
    let shutdown = config.shutdown();
    let _admitted = shutdown.map(AcpShutdown::admit).transpose()?;
    let mut child = Command::new(binary);
    child
        .args(command.args())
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
    let process = AcpCommand::spawn(child, shutdown, |error| launch_error(error, binary)).await?;
    let piped = || integration_error(Code::UNAVAILABLE, "The Vercel fx CLI could not be piped.");
    let stdout = process.take_stdout().ok_or_else(piped)?;
    let stderr = process.take_stderr().ok_or_else(piped)?;
    let (out, err, exit_code) = timeout(command.deadline(), async {
        tokio::try_join!(
            read_output(stdout, command, binary),
            read_output(stderr, command, binary),
            process.wait(),
        )
    })
    .await
    .map_err(|_| FxCliTimeout(command))??;
    if exit_code == 0 {
        return Ok(decode_text(&out));
    }
    if matches!(command, FxCommand::Version) {
        return Err(not_fx(binary));
    }
    let detail =
        structured_error(&decode_text(&out), command).or_else(|| plain_detail(&decode_text(&err)));
    let mut message = format!("fx {command} exited with code {exit_code}");
    if let Some(detail) = detail {
        message.push_str(": ");
        message.push_str(&detail);
    }
    Err(AgentIntegrationError::new(Code::UNAVAILABLE, message, true, None).into())
}

async fn read_output(
    mut stream: impl AsyncRead + Unpin,
    command: FxCommand,
    binary: &str,
) -> ExecutorResult<Vec<u8>> {
    let output_limit = command.output_limit();
    let mut bytes = Vec::new();
    let mut chunk = [0u8; READ_CHUNK];
    while let Ok(count) = stream.read(&mut chunk).await {
        if count == 0 {
            break;
        }
        if bytes.len() + count > output_limit {
            return Err(overflow(command, binary, output_limit));
        }
        bytes.extend_from_slice(&chunk[..count]);
    }
    Ok(bytes)
}

fn decode_text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes)).into_owned()
}

fn overflow(command: FxCommand, binary: &str, output_limit: usize) -> Box<dyn Error> {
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

pub(crate) fn unreadable(command: FxCommand) -> AgentIntegrationError {
    AgentIntegrationError::new(
        Code::UNAVAILABLE,
        format!(
            "The Vercel fx CLI printed an unreadable reply to `fx {command}`. Install Vercel fx 0.0.20 or newer, or set GARCON_FX_BINARY."
        ),
        false,
        None,
    )
}

pub(crate) fn parse_object(stdout: &str) -> Option<Map<String, Value>> {
    match garcon_js::json::parse(garcon_js::trim(stdout)).ok()? {
        Value::Object(value) => Some(value),
        _ => None,
    }
}

fn structured_error(stdout: &str, command: FxCommand) -> Option<String> {
    let value = parse_object(stdout)?;
    if value.get("kind").and_then(Value::as_str) != command.args().first().copied() {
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
