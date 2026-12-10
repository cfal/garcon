use garcon_contract::{ticket_validation::ticket_body, tickets::TICKET_LIMITS};
use serde_json::Value;
use tokio::io::AsyncRead;
use tokio_util::sync::CancellationToken;

use crate::{
    args::stdin::read_bounded_utf8,
    errors::{CliError, argument_error},
};

const INVALID: &str = "stdin must be well-formed UTF-8 text of at most 48 KiB";

pub fn validate_ticket_stdin(text: &str) -> Result<String, CliError> {
    let value = Value::String(text.into());
    ticket_body(&value)
        .map(str::to_owned)
        .map_err(|error| argument_error(INVALID).with_cause(error))
}

pub async fn read_ticket_stdin(
    source: impl AsyncRead + Unpin,
    signal: Option<&CancellationToken>,
) -> Result<String, CliError> {
    let text = read_bounded_utf8(source, signal, TICKET_LIMITS.body_bytes, INVALID).await?;
    validate_ticket_stdin(&text)
}
