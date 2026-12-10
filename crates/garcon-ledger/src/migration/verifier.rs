use std::{fmt::Debug, ops::ControlFlow, path::Path, time::Duration};

use rusqlite::{Connection, OpenFlags, OptionalExtension};

use crate::{
    connection_entry::LedgerDatabase,
    connection_setup::{load_views, validated_current_view},
    contracts::{TranscriptView, transcript_view_id},
    directories::LedgerFormat,
    input_submission::read_submission,
    ledger_v4::{ViewRows, schema::check_schema},
    native_activity_query::read_provider_activity_watermark,
    preamble_application::has_preamble_boundary_proof,
    session_query::find_current_session,
    sqlite_operations::{LedgerResult, as_error, non_negative_integer},
    store::run_outcome_before,
    ticket_outcome_query::find_ticket_outcome_ordinal,
};

use super::{
    builder::{BuildRequest, BuiltLedger, MigrationReceipt},
    control::BuildControl,
    digest::RowDigest,
    failure::MigrationFailure,
};

const VERIFY_BUSY_TIMEOUT: Duration = Duration::from_millis(5_000);

pub trait MigrationVerifier: Send + Sync {
    fn verify(
        &self,
        request: &BuildRequest,
        built: &BuiltLedger,
        control: &BuildControl,
    ) -> Result<(), MigrationFailure>;
}

pub struct IndependentVerifier;

impl MigrationVerifier for IndependentVerifier {
    fn verify(
        &self,
        request: &BuildRequest,
        built: &BuiltLedger,
        control: &BuildControl,
    ) -> Result<(), MigrationFailure> {
        control.check()?;
        let target = open_query_only(&request.temporary).map_err(parity_error)?;
        let checked = control
            .watch(&target)
            .and_then(|()| verify_target(&target, built, control));
        let closed = target
            .close()
            .map_err(|(_, error)| parity_error(as_error(error)));
        checked.map_err(|failure| control.interrupted(failure))?;
        closed?;
        let target = open_query_only(&request.temporary).map_err(parity_error)?;
        let source = match open_query_only(&request.files.legacy()) {
            Ok(source) => source,
            Err(error) => {
                let _ = target.close();
                return Err(MigrationFailure::from_source(error.as_ref()));
            }
        };
        let compared = control
            .watch(&target)
            .and_then(|()| control.watch(&source))
            .and_then(|()| compare_lookups(&source, &target, built, control));
        let closed_source = source.close();
        let closed_target = target.close();
        compared.map_err(|failure| control.interrupted(failure))?;
        closed_source
            .map_err(|(_, error)| MigrationFailure::from_source(as_error(error).as_ref()))?;
        closed_target.map_err(|(_, error)| parity_error(as_error(error)))
    }
}

pub(crate) fn open_query_only(path: &Path) -> LedgerResult<Connection> {
    let db = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(as_error)?;
    let configured = db
        .busy_timeout(VERIFY_BUSY_TIMEOUT)
        .and_then(|()| db.pragma_update(None, "query_only", true));
    if let Err(error) = configured {
        let _ = db.close();
        return Err(as_error(error));
    }
    Ok(db)
}

fn parity_error(error: Box<dyn std::error::Error>) -> MigrationFailure {
    MigrationFailure::parity(format!("Migrated ledger failed verification: {error}"))
}

fn verify_target(
    target: &Connection,
    built: &BuiltLedger,
    control: &BuildControl,
) -> Result<(), MigrationFailure> {
    let integrity: Vec<String> = target
        .prepare("PRAGMA integrity_check")
        .and_then(|mut statement| {
            statement
                .query_map([], |row| row.get::<_, String>(0))?
                .collect::<rusqlite::Result<_>>()
        })
        .map_err(|error| parity_error(as_error(error)))?;
    if integrity != ["ok"] {
        return Err(MigrationFailure::parity(format!(
            "Migrated ledger integrity check failed: {}",
            integrity.join("; ")
        )));
    }
    check_schema(target).map_err(parity_error)?;
    let views = load_views(target).map_err(parity_error)?;
    let current = validated_current_view(&views).map_err(parity_error)?;
    expect_equal("view count", &views.len(), &1)?;
    expect_equal(
        "current view",
        &current.as_ref(),
        &Some(&built.receipt.view),
    )?;
    expect_equal(
        "migration receipt",
        &read_receipt(target).map_err(parity_error)?,
        &Some(built.receipt.clone()),
    )?;
    let view_id = built.receipt.view.view_id.as_str();
    let rows = ViewRows::open(target, view_id)
        .map_err(parity_error)?
        .ok_or_else(|| MigrationFailure::parity("Migrated ledger lost its view"))?;
    let mut digest = RowDigest::new();
    let mut expected_ordinal = 1;
    let mut mismatch = None;
    rows.ascending(0, u64::MAX, &mut |row| {
        if control.is_cancelled() {
            return Ok(ControlFlow::Break(()));
        }
        if row.ordinal.0 != expected_ordinal as f64 {
            mismatch = Some(format!(
                "ordinal {} where {expected_ordinal} was expected",
                row.ordinal.0
            ));
            return Ok(ControlFlow::Break(()));
        }
        digest.add(&row, None)?;
        expected_ordinal += 1;
        Ok(ControlFlow::Continue(()))
    })
    .map_err(parity_error)?;
    control.check()?;
    if let Some(mismatch) = mismatch {
        return Err(MigrationFailure::parity(format!(
            "Migrated rows are not contiguous: {mismatch}"
        )));
    }
    expect_equal(
        "last ordinal",
        &rows.last_ordinal().map_err(parity_error)?,
        &built.receipt.row_count,
    )?;
    expect_equal("row count", &digest.rows(), &built.receipt.row_count)?;
    expect_equal("row digest", &digest.finish(), &built.receipt.rows_sha256)
}

pub(crate) fn read_receipt(db: &Connection) -> LedgerResult<Option<MigrationReceipt>> {
    db.query_row(
        "SELECT view_id, content_start_ordinal, row_count, rows_sha256, migrated_at
         FROM ledger_migration_receipt WHERE singleton = 1",
        [],
        |row| {
            Ok((
                row.get::<_, String>(0)?,
                non_negative_integer(row.get(1)?, 1)?,
                non_negative_integer(row.get(2)?, 2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
            ))
        },
    )
    .optional()
    .map_err(as_error)?
    .map(
        |(view_id, content_start_ordinal, row_count, rows_sha256, migrated_at)| {
            let view = load_views(db)?
                .iter()
                .find(|view| view.view_id == view_id)
                .map(crate::connection_setup::to_view)
                .transpose()?
                .unwrap_or(TranscriptView {
                    view_id: transcript_view_id(&view_id)?,
                    status: crate::contracts::TranscriptViewStatus::Current,
                    created_at: String::new(),
                    content_start_ordinal,
                });
            Ok(MigrationReceipt {
                view: TranscriptView {
                    content_start_ordinal,
                    ..view
                },
                row_count,
                rows_sha256,
                migrated_at,
            })
        },
    )
    .transpose()
}

fn compare_lookups(
    source: &Connection,
    target: &Connection,
    built: &BuiltLedger,
    control: &BuildControl,
) -> Result<(), MigrationFailure> {
    let legacy = LedgerDatabase {
        db: source,
        format: LedgerFormat::Legacy,
    };
    let v4 = LedgerDatabase {
        db: target,
        format: LedgerFormat::V4,
    };
    let view = &built.receipt.view;
    let view_id = &view.view_id;
    let expectations = &built.expectations;
    compare(
        "current session",
        || find_current_session(legacy, view),
        || find_current_session(v4, view),
    )?;
    compare(
        "provider activity watermark",
        || read_provider_activity_watermark(legacy, view_id, view.content_start_ordinal),
        || read_provider_activity_watermark(v4, view_id, view.content_start_ordinal),
    )?;
    for client_message_id in &expectations.submissions {
        control.check()?;
        compare(
            "submission",
            || read_submission(legacy, view_id, client_message_id),
            || read_submission(v4, view_id, client_message_id),
        )?;
    }
    for &request_ordinal in &expectations.ticket_requests {
        control.check()?;
        compare(
            "ticket outcome",
            || find_ticket_outcome_ordinal(legacy, view_id.as_str(), request_ordinal),
            || find_ticket_outcome_ordinal(v4, view_id.as_str(), request_ordinal),
        )?;
    }
    for boundary in &expectations.preamble_boundaries {
        control.check()?;
        compare(
            "preamble boundary",
            || has_preamble_boundary_proof(legacy, view_id, boundary),
            || has_preamble_boundary_proof(v4, view_id, boundary),
        )?;
    }
    let head = built.receipt.row_count + 1;
    for before in expectations
        .activity_markers
        .iter()
        .map(|ordinal| ordinal + 1)
        .chain([head])
    {
        control.check()?;
        compare(
            "last run outcome",
            || run_outcome_before(source, LedgerFormat::Legacy, view_id.as_str(), before),
            || run_outcome_before(target, LedgerFormat::V4, view_id.as_str(), before),
        )?;
    }
    Ok(())
}

fn compare<T: PartialEq + Debug>(
    name: &str,
    legacy: impl FnOnce() -> LedgerResult<T>,
    v4: impl FnOnce() -> LedgerResult<T>,
) -> Result<(), MigrationFailure> {
    let expected = legacy().map_err(|error| MigrationFailure::from_source(error.as_ref()))?;
    let actual = v4().map_err(parity_error)?;
    expect_equal(name, &actual, &expected)
}

fn expect_equal<T: PartialEq + Debug>(
    name: &str,
    actual: &T,
    expected: &T,
) -> Result<(), MigrationFailure> {
    if actual == expected {
        Ok(())
    } else {
        Err(MigrationFailure::parity(format!(
            "Migrated {name} differs from the legacy ledger: {actual:?} != {expected:?}"
        )))
    }
}
