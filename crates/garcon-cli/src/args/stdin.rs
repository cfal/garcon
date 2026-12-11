use std::io;

use tokio::io::{AsyncRead, AsyncReadExt};
use tokio_util::sync::CancellationToken;

use crate::{
    abortable_delay::cancelled,
    errors::{CliError, CliErrorPhase, CliExitCode, argument_error},
};

pub(crate) async fn read_bounded_utf8(
    source: impl AsyncRead + Unpin,
    signal: Option<&CancellationToken>,
    limit: usize,
    invalid_message: &'static str,
) -> Result<String, CliError> {
    read_utf8(source, signal, Some(limit), true, invalid_message).await
}

pub(crate) async fn read_prompt_stdin(
    source: impl AsyncRead + Unpin,
    signal: Option<&CancellationToken>,
    strict: bool,
) -> Result<String, CliError> {
    read_utf8(
        source,
        signal,
        None,
        strict,
        "stdin must contain valid UTF-8",
    )
    .await
}

async fn read_utf8(
    mut source: impl AsyncRead + Unpin,
    signal: Option<&CancellationToken>,
    limit: Option<usize>,
    strict: bool,
    invalid_message: &'static str,
) -> Result<String, CliError> {
    let read = async {
        let mut bytes = Vec::new();
        let mut buffer = [0; 8 * 1024];
        let mut validated = 0;
        loop {
            let take = limit.map_or(buffer.len(), |limit| {
                (limit - bytes.len() + 1).min(buffer.len())
            });
            let count = source.read(&mut buffer[..take]).await?;
            if count == 0 {
                break;
            }
            if limit.is_some_and(|limit| bytes.len() + count > limit) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "stdin exceeds its byte limit",
                ));
            }
            bytes.extend_from_slice(&buffer[..count]);
            if !strict {
                continue;
            }
            match std::str::from_utf8(&bytes[validated..]) {
                Ok(_) => validated = bytes.len(),
                Err(error) if error.error_len().is_none() => validated += error.valid_up_to(),
                Err(error) => return Err(io::Error::new(io::ErrorKind::InvalidData, error)),
            }
        }
        if bytes.starts_with(b"\xef\xbb\xbf") {
            bytes.drain(..3);
        }
        if strict {
            String::from_utf8(bytes)
                .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
        } else {
            Ok(String::from_utf8_lossy(&bytes).into_owned())
        }
    };
    tokio::select! {
        biased;
        () = cancelled(signal) => Err(CliError::new(CliErrorPhase::Arguments, "terminal interrupted", CliExitCode::Interrupted)),
        value = read => value.map_err(|error| argument_error(invalid_message).with_cause(error)),
    }
}
