use std::io;

use garcon_base::sensitive::{SensitiveBytes, SensitiveString};
use garcon_js::json;
use serde::Serialize;
use serde_json::Value;

use super::identity::CredentialSlot;

const ENVELOPE_VERSION: u8 = 1;
pub(super) const MAX_ENVELOPE_BYTES: u64 = 64 * 1024;
pub const MAX_CREDENTIAL_VALUE_BYTES: usize = 16 * 1024;
pub const MAX_SLOT_IDENTIFIER_BYTES: usize = 256;

#[derive(Serialize)]
struct Envelope<'a> {
    version: u8,
    slot: Value,
    value: &'a str,
}

pub(super) fn encode(slot: &CredentialSlot, value: &SensitiveString) -> io::Result<SensitiveBytes> {
    if value.is_empty() || value.expose().len() > MAX_CREDENTIAL_VALUE_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Credential value is empty or too large",
        ));
    }
    if !slot.identifiers_fit(MAX_SLOT_IDENTIFIER_BYTES) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Credential slot identifier is too long",
        ));
    }
    let mut buffer = Vec::with_capacity(value.expose().len() + 256);
    serde_json::to_writer_pretty(
        &mut buffer,
        &Envelope {
            version: ENVELOPE_VERSION,
            slot: slot.to_value(),
            value: value.expose(),
        },
    )
    .map_err(|_| io::Error::other("Credential envelope could not be encoded"))?;
    buffer.push(b'\n');
    let buffer = SensitiveBytes::new(buffer);
    if buffer.expose().len() as u64 > MAX_ENVELOPE_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Credential envelope exceeds its size limit",
        ));
    }
    Ok(buffer)
}

pub(super) fn decode(slot: &CredentialSlot, bytes: &SensitiveBytes) -> io::Result<SensitiveString> {
    let invalid = || {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "Stored credential does not match its configuration",
        )
    };
    let text = std::str::from_utf8(bytes.expose()).map_err(|_| invalid())?;
    let mut envelope: Value = json::parse_unambiguous(text).map_err(|_| invalid())?;
    let object = envelope.as_object_mut().ok_or_else(invalid)?;
    if object.len() != 3
        || object.get("version").and_then(json::as_number) != Some(f64::from(ENVELOPE_VERSION))
        || object.get("slot") != Some(&slot.to_value())
    {
        return Err(invalid());
    }
    match object.shift_remove("value") {
        Some(Value::String(value))
            if !value.is_empty() && value.len() <= MAX_CREDENTIAL_VALUE_BYTES =>
        {
            Ok(SensitiveString::new(value))
        }
        _ => Err(invalid()),
    }
}
