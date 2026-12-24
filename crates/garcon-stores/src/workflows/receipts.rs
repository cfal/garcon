use garcon_contract::workflows::workflow_json_digest;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::json;

use super::{
    errors::{FaultResult, idempotency_conflict},
    records::{Receipt, Receipted},
    validation,
};

pub(crate) fn recorded<T: Receipted>(db: &Connection, receipt: &Receipt) -> FaultResult<Option<T>> {
    validation::receipt(receipt)?;
    let stored: Option<(String, String)> = db
        .prepare_cached(
            "SELECT fingerprint, result_json FROM workflow_receipts WHERE actor = ? AND operation_id = ?",
        )?
        .query_row([&receipt.actor, &receipt.operation_id], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })
        .optional()?;
    let Some((stored, result)) = stored else {
        return Ok(None);
    };
    if stored != fingerprint::<T>(receipt) {
        return Err(idempotency_conflict());
    }
    Ok(Some(garcon_js::json::from_str(&result)?))
}

pub(crate) fn with_receipt<T: Receipted>(
    db: &Connection,
    receipt: &Receipt,
    apply: impl FnOnce() -> FaultResult<T>,
) -> FaultResult<T> {
    if let Some(result) = recorded(db, receipt)? {
        return Ok(result);
    }
    let value = apply()?;
    db.prepare_cached("INSERT INTO workflow_receipts VALUES (?, ?, ?, ?)")?
        .execute(params![
            receipt.actor,
            receipt.operation_id,
            fingerprint::<T>(receipt),
            serde_json::to_string(&value)?
        ])?;
    Ok(value)
}

fn fingerprint<T: Receipted>(receipt: &Receipt) -> String {
    workflow_json_digest(json!([T::KIND.as_str(), receipt.intent_digest]))
}
