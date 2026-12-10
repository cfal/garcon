use std::{
    collections::BTreeSet,
    ops::ControlFlow,
    path::Path,
    time::{Duration, Instant},
};

use rusqlite::{Connection, OpenFlags, OptionalExtension, config::DbConfig};

use crate::{
    codec::StoredLedgerRow,
    connection_entry::LedgerDatabase,
    connection_setup::{load_views, validated_current_view},
    contracts::TranscriptView,
    directories::LedgerFormat,
    ledger_v4::{ViewRows, schema::check_schema, view_seq},
    native_activity_query::read_provider_activity_watermark,
    session_query::find_current_session,
    sqlite_operations::{LedgerResult, as_error, non_negative_integer},
    store::run_outcome_before,
};

use super::{
    builder::{BuildRequest, BuiltLedger, ReceiptRecord},
    control::BuildControl,
    digest::{LookupFacts, RowDigest},
    failure::MigrationFailure,
};

const VERIFY_BUSY_TIMEOUT: Duration = Duration::from_millis(5_000);
const PACE_EVERY_ROWS: u64 = 1_000;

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
        control.gate();
        let failed = checked(control);
        let target = open_read_only(&request.temporary).map_err(&failed)?;
        let verified = control
            .watch(&target)
            .and_then(|()| verify_target(&target, built, control));
        let closed = target.close().map_err(|(_, error)| failed(as_error(error)));
        verified.map_err(|failure| control.interrupted(failure))?;
        closed?;
        let Some(view) = &built.receipt.view else {
            return Ok(());
        };
        control.gate();
        let target = open_read_only(&request.temporary).map_err(&failed)?;
        let source = match open_read_only(&request.files.legacy()) {
            Ok(source) => source,
            Err(error) => {
                let _ = target.close();
                return Err(control.interrupted(MigrationFailure::from_source(error.as_ref())));
            }
        };
        let compared = control
            .watch(&target)
            .and_then(|()| control.watch(&source))
            .and_then(|()| compare_lookups(&source, &target, view, built, control));
        let closed_source = source.close();
        let closed_target = target.close();
        compared.map_err(|failure| control.interrupted(failure))?;
        closed_source.map_err(|(_, error)| {
            control.interrupted(MigrationFailure::from_source(as_error(error).as_ref()))
        })?;
        closed_target.map_err(|(_, error)| failed(as_error(error)))
    }
}

pub(crate) fn open_read_only(path: &Path) -> LedgerResult<Connection> {
    let db = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(as_error)?;
    let configured = db.busy_timeout(VERIFY_BUSY_TIMEOUT).and_then(|()| {
        db.set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, true)
            .map(drop)
    });
    if let Err(error) = configured {
        let _ = db.close();
        return Err(as_error(error));
    }
    Ok(db)
}

fn checked(control: &BuildControl) -> impl Fn(Box<dyn std::error::Error>) -> MigrationFailure + '_ {
    move |error| control.interrupted(MigrationFailure::from_verification(error.as_ref()))
}

fn verify_target(
    target: &Connection,
    built: &BuiltLedger,
    control: &BuildControl,
) -> Result<(), MigrationFailure> {
    let failed = checked(control);
    let started = Instant::now();
    let integrity: Vec<String> = target
        .prepare("PRAGMA integrity_check")
        .and_then(|mut statement| {
            statement
                .query_map([], |row| row.get::<_, String>(0))?
                .collect::<rusqlite::Result<_>>()
        })
        .map_err(|error| failed(as_error(error)))?;
    if integrity != ["ok"] {
        return Err(MigrationFailure::target_integrity(integrity.len()));
    }
    control.check()?;
    control.pace(started.elapsed());
    check_schema(target).map_err(&failed)?;
    let views = load_views(target).map_err(&failed)?;
    let current = validated_current_view(&views).map_err(&failed)?;
    expect(
        "view count",
        views.len() == usize::from(built.receipt.view.is_some()),
    )?;
    expect("current view", current == built.receipt.view)?;
    expect(
        "migration receipt",
        read_receipt(target).map_err(&failed)? == Some(built.receipt.record()),
    )?;
    let Some(view) = &built.receipt.view else {
        expect(
            "row storage",
            count_rows(target, "transcript_rows").map_err(&failed)? == 0
                && count_rows(target, "transcript_blocks").map_err(&failed)? == 0,
        )?;
        let (facts, seqs) = read_target_facts(target).map_err(&failed)?;
        return expect(
            "lookup tables",
            seqs.is_empty() && facts == LookupFacts::default(),
        );
    };
    let rows = ViewRows::open(target, view.view_id.as_str())
        .map_err(&failed)?
        .ok_or_else(|| MigrationFailure::parity("Migrated ledger has no rows for its view"))?;
    let mut digest = RowDigest::new();
    let mut expected_ordinal: u64 = 1;
    let mut gap = None;
    let mut started = Instant::now();
    rows.ascending(0, u64::MAX, &mut |row: StoredLedgerRow| {
        if control.is_cancelled() {
            return Ok(ControlFlow::Break(()));
        }
        if row.ordinal.0 != expected_ordinal as f64 {
            gap = Some(expected_ordinal);
            return Ok(ControlFlow::Break(()));
        }
        digest.add(&row, None)?;
        expected_ordinal += 1;
        if expected_ordinal.is_multiple_of(PACE_EVERY_ROWS) {
            control.pace(started.elapsed());
            started = Instant::now();
        }
        Ok(ControlFlow::Continue(()))
    })
    .map_err(&failed)?;
    control.check()?;
    control.pace(started.elapsed());
    if let Some(ordinal) = gap {
        return Err(MigrationFailure::parity(format!(
            "Migrated rows are not contiguous at ordinal {ordinal}"
        )));
    }
    expect(
        "last ordinal",
        rows.last_ordinal().map_err(&failed)? == built.receipt.row_count,
    )?;
    expect("row count", digest.rows() == built.receipt.row_count)?;
    expect("row digest", digest.finish() == built.receipt.rows_sha256)?;
    let seq = view_seq(target, view.view_id.as_str())
        .map_err(&failed)?
        .ok_or_else(|| MigrationFailure::parity("Migrated ledger lost its view sequence"))?;
    let started = Instant::now();
    let (facts, seqs) = read_target_facts(target).map_err(&failed)?;
    expect(
        "lookup view",
        seqs.iter().all(|&found| found == seq.value()),
    )?;
    let compared = compare_facts(&facts, &built.facts);
    control.check()?;
    control.pace(started.elapsed());
    compared
}

fn compare_facts(actual: &LookupFacts, expected: &LookupFacts) -> Result<(), MigrationFailure> {
    differing(
        "submissions",
        &actual.submissions,
        &expected.submissions,
        |entry| entry.0,
    )?;
    differing("sessions", &actual.sessions, &expected.sessions, |entry| {
        *entry
    })?;
    differing(
        "ticket outcomes",
        &actual.ticket_outcomes,
        &expected.ticket_outcomes,
        |entry| entry.2,
    )?;
    differing(
        "preamble boundaries",
        &actual.preamble_boundaries,
        &expected.preamble_boundaries,
        |entry| entry.2,
    )?;
    differing(
        "activity markers",
        &actual.activity_markers,
        &expected.activity_markers,
        |entry| entry.0,
    )
}

fn differing<T: Ord>(
    name: &str,
    actual: &BTreeSet<T>,
    expected: &BTreeSet<T>,
    ordinal: impl Fn(&T) -> u64,
) -> Result<(), MigrationFailure> {
    let missing = expected.difference(actual).map(&ordinal).min();
    let extra = actual.difference(expected).map(&ordinal).min();
    if missing.is_none() && extra.is_none() {
        return Ok(());
    }
    Err(MigrationFailure::parity(format!(
        "Migrated {name} differ from the legacy ledger (first missing ordinal {}, first unexpected ordinal {})",
        describe(missing),
        describe(extra)
    )))
}

fn describe(ordinal: Option<u64>) -> String {
    ordinal.map_or_else(|| "none".into(), |ordinal| ordinal.to_string())
}

fn expect(name: &str, equal: bool) -> Result<(), MigrationFailure> {
    if equal {
        Ok(())
    } else {
        Err(MigrationFailure::parity(format!(
            "Migrated {name} differs from the legacy ledger"
        )))
    }
}

fn count_rows(db: &Connection, table: &str) -> LedgerResult<i64> {
    db.query_row(&format!("SELECT count(*) FROM {table}"), [], |row| {
        row.get(0)
    })
    .map_err(as_error)
}

fn read_target_facts(db: &Connection) -> LedgerResult<(LookupFacts, BTreeSet<i64>)> {
    let mut facts = LookupFacts::default();
    let mut seqs = BTreeSet::new();
    let mut statement = db
        .prepare("SELECT view_seq, ordinal, client_message_id FROM transcript_submissions")
        .map_err(as_error)?;
    let mut rows = statement.query([]).map_err(as_error)?;
    while let Some(row) = rows.next().map_err(as_error)? {
        seqs.insert(row.get::<_, i64>(0).map_err(as_error)?);
        facts.submissions.insert((
            non_negative_integer(row.get(1).map_err(as_error)?, 1).map_err(as_error)?,
            row.get(2).map_err(as_error)?,
        ));
    }
    let mut statement = db
        .prepare("SELECT view_seq, ordinal FROM transcript_sessions")
        .map_err(as_error)?;
    let mut rows = statement.query([]).map_err(as_error)?;
    while let Some(row) = rows.next().map_err(as_error)? {
        seqs.insert(row.get::<_, i64>(0).map_err(as_error)?);
        facts
            .sessions
            .insert(non_negative_integer(row.get(1).map_err(as_error)?, 1).map_err(as_error)?);
    }
    let mut statement = db
        .prepare(
            "SELECT view_seq, request_view_id, request_ordinal, ordinal
             FROM transcript_ticket_outcomes",
        )
        .map_err(as_error)?;
    let mut rows = statement.query([]).map_err(as_error)?;
    while let Some(row) = rows.next().map_err(as_error)? {
        seqs.insert(row.get::<_, i64>(0).map_err(as_error)?);
        facts.ticket_outcomes.insert((
            row.get(1).map_err(as_error)?,
            row.get(2).map_err(as_error)?,
            non_negative_integer(row.get(3).map_err(as_error)?, 3).map_err(as_error)?,
        ));
    }
    let mut statement = db
        .prepare(
            "SELECT view_seq, boundary_kind, ownership_epoch, ordinal, selection_revision
             FROM transcript_preamble_boundaries",
        )
        .map_err(as_error)?;
    let mut rows = statement.query([]).map_err(as_error)?;
    while let Some(row) = rows.next().map_err(as_error)? {
        seqs.insert(row.get::<_, i64>(0).map_err(as_error)?);
        facts.preamble_boundaries.insert((
            row.get(1).map_err(as_error)?,
            row.get(2).map_err(as_error)?,
            non_negative_integer(row.get(3).map_err(as_error)?, 3).map_err(as_error)?,
            row.get(4).map_err(as_error)?,
        ));
    }
    let mut statement = db
        .prepare("SELECT view_seq, ordinal, outcome FROM transcript_activity_markers")
        .map_err(as_error)?;
    let mut rows = statement.query([]).map_err(as_error)?;
    while let Some(row) = rows.next().map_err(as_error)? {
        seqs.insert(row.get::<_, i64>(0).map_err(as_error)?);
        facts.activity_markers.insert((
            non_negative_integer(row.get(1).map_err(as_error)?, 1).map_err(as_error)?,
            row.get(2).map_err(as_error)?,
        ));
    }
    Ok((facts, seqs))
}

pub(crate) fn read_receipt(db: &Connection) -> LedgerResult<Option<ReceiptRecord>> {
    db.query_row(
        "SELECT view_id, content_start_ordinal, row_count, rows_sha256, migrated_at
         FROM ledger_migration_receipt WHERE singleton = 1",
        [],
        |row| {
            Ok(ReceiptRecord {
                view_id: row.get(0)?,
                content_start_ordinal: non_negative_integer(row.get(1)?, 1)?,
                row_count: non_negative_integer(row.get(2)?, 2)?,
                rows_sha256: row.get(3)?,
                migrated_at: row.get(4)?,
            })
        },
    )
    .optional()
    .map_err(as_error)
}

fn compare_lookups(
    source: &Connection,
    target: &Connection,
    view: &TranscriptView,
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
    let view_id = &view.view_id;
    let mut started = Instant::now();
    compare(
        control,
        "current session",
        || find_current_session(legacy, view).map(|row| row.map(|row| row.ordinal)),
        || find_current_session(v4, view).map(|row| row.map(|row| row.ordinal)),
    )?;
    compare(
        control,
        "provider activity watermark",
        || {
            read_provider_activity_watermark(legacy, view_id, view.content_start_ordinal)
                .map(|mark| mark.map(|mark| (mark.ordinal, mark.at)))
        },
        || {
            read_provider_activity_watermark(v4, view_id, view.content_start_ordinal)
                .map(|mark| mark.map(|mark| (mark.ordinal, mark.at)))
        },
    )?;
    control.check()?;
    control.pace(started.elapsed());
    let head = built.receipt.row_count + 1;
    for before in built
        .facts
        .activity_markers
        .iter()
        .map(|(ordinal, _)| ordinal + 1)
        .chain([head])
    {
        started = Instant::now();
        control.check()?;
        compare(
            control,
            "last run outcome",
            || run_outcome_before(source, LedgerFormat::Legacy, view_id.as_str(), before),
            || run_outcome_before(target, LedgerFormat::V4, view_id.as_str(), before),
        )?;
        control.pace(started.elapsed());
    }
    Ok(())
}

fn compare<T: PartialEq>(
    control: &BuildControl,
    name: &str,
    legacy: impl FnOnce() -> LedgerResult<T>,
    v4: impl FnOnce() -> LedgerResult<T>,
) -> Result<(), MigrationFailure> {
    let expected = legacy()
        .map_err(|error| control.interrupted(MigrationFailure::from_source(error.as_ref())))?;
    let actual = v4().map_err(checked(control))?;
    expect(name, actual == expected)
}
