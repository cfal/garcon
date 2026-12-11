use rusqlite::{Connection, OptionalExtension, params};
use serde::{Serialize, de::DeserializeOwned};

use super::{
    errors::{FaultResult, idempotency_conflict},
    records::Receipt,
    store::fingerprint,
    validation,
};

pub(crate) fn with_receipt<T: Serialize + DeserializeOwned>(
    db: &Connection,
    receipt: &Receipt,
    kind: &str,
    request: &impl Serialize,
    apply: impl FnOnce() -> FaultResult<T>,
) -> FaultResult<T> {
    validation::receipt(receipt)?;
    let fingerprint = fingerprint(kind, request)?;
    let recorded: Option<(String, String)> = db
        .prepare_cached(
            "SELECT fingerprint, result_json FROM workflow_receipts WHERE actor = ? AND operation_id = ?",
        )?
        .query_row([&receipt.actor, &receipt.operation_id], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })
        .optional()?;
    if let Some((recorded, result)) = recorded {
        if recorded != fingerprint {
            return Err(idempotency_conflict());
        }
        return Ok(garcon_js::json::from_str(&result)?);
    }
    let value = apply()?;
    db.prepare_cached("INSERT INTO workflow_receipts VALUES (?, ?, ?, ?)")?
        .execute(params![
            receipt.actor,
            receipt.operation_id,
            fingerprint,
            serde_json::to_string(&value)?
        ])?;
    Ok(value)
}
