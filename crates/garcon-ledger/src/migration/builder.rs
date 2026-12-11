use std::{collections::HashSet, path::PathBuf, time::Instant};

use rusqlite::{Connection, OptionalExtension, params};

use crate::{
    connection_entry::ViewRecord,
    connection_setup::{LedgerSynchronous, load_views, validated_current_view},
    contracts::TranscriptView,
    errors::LedgerError,
    ledger_v4::LedgerV4BulkWriter,
    legacy_reader::LegacyLedgerReader,
    sqlite_operations::{LedgerResult, as_error, bind_ordinal},
};

use super::{
    control::BuildControl,
    digest::{LookupFacts, RowDigest},
    failure::MigrationFailure,
    files::{ChatFiles, SourceGeneration, create_exclusive, non_empty_size, sync_file},
    verifier::open_read_only,
};

#[derive(Debug, Clone)]
pub struct BuildRequest {
    pub chat_id: String,
    pub files: ChatFiles,
    pub temporary: PathBuf,
    pub source: SourceGeneration,
    pub migrated_at: String,
    pub synchronous: LedgerSynchronous,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MigrationReceipt {
    pub view: Option<TranscriptView>,
    pub row_count: u64,
    pub rows_sha256: String,
    pub migrated_at: String,
}

impl MigrationReceipt {
    pub(crate) fn record(&self) -> ReceiptRecord {
        ReceiptRecord {
            view_id: self
                .view
                .as_ref()
                .map_or_else(String::new, |view| view.view_id.to_string()),
            content_start_ordinal: self
                .view
                .as_ref()
                .map_or(0, |view| view.content_start_ordinal),
            row_count: self.row_count,
            rows_sha256: self.rows_sha256.clone(),
            migrated_at: self.migrated_at.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReceiptRecord {
    pub view_id: String,
    pub content_start_ordinal: u64,
    pub row_count: u64,
    pub rows_sha256: String,
    pub migrated_at: String,
}

#[derive(Debug, Clone)]
pub struct BuiltLedger {
    pub receipt: MigrationReceipt,
    pub facts: LookupFacts,
    pub target_bytes: u64,
    pub temporary_sha256: String,
}

pub trait MigrationBuilder: Send + Sync {
    fn build(
        &self,
        request: &BuildRequest,
        control: &BuildControl,
    ) -> Result<BuiltLedger, MigrationFailure>;
}

pub struct LegacyLedgerBuilder;

impl MigrationBuilder for LegacyLedgerBuilder {
    fn build(
        &self,
        request: &BuildRequest,
        control: &BuildControl,
    ) -> Result<BuiltLedger, MigrationFailure> {
        control.check()?;
        create_exclusive(&request.temporary)
            .map_err(|error| MigrationFailure::temporary_not_created(&error))?;
        let expected = inspect_source(request, control)?;
        let reader = LegacyLedgerReader::open(&request.files.legacy())
            .map_err(|error| MigrationFailure::from_source(error.as_ref()))?;
        let built = match (reader, expected) {
            (Some(mut reader), Some((view, rows)))
                if reader.view() == &view && reader.last_ordinal() == rows =>
            {
                let built = copy_rows(&mut reader, request, control, rows);
                let closed = reader
                    .close()
                    .map_err(|error| MigrationFailure::from_source(error.as_ref()));
                let built = built?;
                closed?;
                built
            }
            (None, None) => write_without_view(request, control)?,
            _ => {
                return Err(MigrationFailure::source_changed(
                    "Legacy ledger extent changed",
                ));
            }
        };
        let target_bytes = non_empty_size(&request.temporary)
            .map_err(|error| MigrationFailure::from_io(&error))?;
        Ok(BuiltLedger {
            target_bytes,
            ..built
        })
    }
}

fn inspect_source(
    request: &BuildRequest,
    control: &BuildControl,
) -> Result<Option<(TranscriptView, u64)>, MigrationFailure> {
    let source = |error: Box<dyn std::error::Error>| {
        control.interrupted(MigrationFailure::from_source(error.as_ref()))
    };
    let db = open_read_only(&request.files.legacy()).map_err(source)?;
    let checked = control.watch(&db).and_then(|()| {
        let views = load_views(&db).map_err(source)?;
        let current = validated_current_view(&views).map_err(source)?;
        let rows = check_legacy_rows(&db, &views, current.as_ref(), control).map_err(source)?;
        Ok(current.map(|view| (view, rows)))
    });
    let closed = db.close().map_err(|(_, error)| source(as_error(error)));
    let expected = checked?;
    closed?;
    Ok(expected)
}

pub(super) fn check_legacy_rows(
    db: &Connection,
    views: &[ViewRecord],
    current: Option<&TranscriptView>,
    control: &BuildControl,
) -> LedgerResult<u64> {
    let known_views: HashSet<_> = views
        .iter()
        .filter(|view| matches!(view.status.as_str(), "current" | "staging"))
        .map(|view| view.view_id.as_str())
        .collect();
    let mut next = db
        .prepare("SELECT view_id FROM transcript_rows WHERE view_id > ? ORDER BY view_id LIMIT 1")
        .map_err(as_error)?;
    let mut view_id: Option<String> = db
        .query_row(
            "SELECT view_id FROM transcript_rows ORDER BY view_id LIMIT 1",
            [],
            |row| row.get(0),
        )
        .optional()
        .map_err(as_error)?;
    while let Some(id) = view_id {
        control.check()?;
        if !known_views.contains(id.as_str()) {
            return Err(
                LedgerError::Schema("Legacy rows belong to no recorded view".into()).into(),
            );
        }
        view_id = next
            .query_row([id], |row| row.get(0))
            .optional()
            .map_err(as_error)?;
    }
    let Some(view) = current else {
        return Ok(0);
    };
    control.check()?;
    let id = [view.view_id.as_str()];
    let first: Option<i64> = db
        .query_row(
            "SELECT ordinal FROM transcript_rows WHERE view_id = ? ORDER BY ordinal LIMIT 1",
            id,
            |row| row.get(0),
        )
        .optional()
        .map_err(as_error)?;
    let head = match first {
        None => 0,
        Some(1) => {
            let last = db
                .query_row(
                    "SELECT ordinal FROM transcript_rows WHERE view_id = ? ORDER BY ordinal DESC LIMIT 1",
                    id,
                    |row| row.get::<_, i64>(0),
                )
                .map_err(as_error)?;
            u64::try_from(last).map_err(|_| {
                LedgerError::Schema("Legacy current view has an invalid last ordinal".into())
            })?
        }
        Some(_) => {
            return Err(LedgerError::Schema(
                "Legacy current view has an invalid first ordinal".into(),
            )
            .into());
        }
    };
    if !(1..=head + 1).contains(&view.content_start_ordinal) {
        return Err(LedgerError::Schema(
            "Legacy current view has an invalid content boundary".into(),
        )
        .into());
    }
    Ok(head)
}

fn copy_rows(
    reader: &mut LegacyLedgerReader,
    request: &BuildRequest,
    control: &BuildControl,
    expected_rows: u64,
) -> Result<BuiltLedger, MigrationFailure> {
    let view = reader.view().clone();
    let target = |error: Box<dyn std::error::Error>| {
        control.interrupted(MigrationFailure::from_target(error.as_ref()))
    };
    let source = |error: Box<dyn std::error::Error>| {
        control.interrupted(MigrationFailure::from_source(error.as_ref()))
    };
    let mut writer =
        LedgerV4BulkWriter::create(&request.temporary, request.synchronous).map_err(target)?;
    control.watch(writer.connection())?;
    writer.begin_view(&view).map_err(target)?;
    let mut digest = RowDigest::new();
    let mut facts = LookupFacts::default();
    loop {
        control.check()?;
        let started = Instant::now();
        let Some(rows) = reader.next_page().map_err(source)? else {
            break;
        };
        for row in &rows {
            digest.add(row, Some(&mut facts)).map_err(source)?;
        }
        writer.append(&rows).map_err(target)?;
        control.pace(started.elapsed());
    }
    if writer.last_ordinal() != expected_rows || digest.rows() != expected_rows {
        return Err(MigrationFailure::source_changed(
            "Legacy ledger rows ended before their captured head",
        ));
    }
    let receipt = MigrationReceipt {
        view: Some(view),
        row_count: digest.rows(),
        rows_sha256: digest.finish(),
        migrated_at: request.migrated_at.clone(),
    };
    finish(writer, request, &receipt, control)?;
    Ok(BuiltLedger {
        receipt,
        facts,
        target_bytes: 0,
        temporary_sha256: String::new(),
    })
}

fn write_without_view(
    request: &BuildRequest,
    control: &BuildControl,
) -> Result<BuiltLedger, MigrationFailure> {
    let writer = LedgerV4BulkWriter::create(&request.temporary, request.synchronous)
        .map_err(|error| control.interrupted(MigrationFailure::from_target(error.as_ref())))?;
    control.watch(writer.connection())?;
    let receipt = MigrationReceipt {
        view: None,
        row_count: 0,
        rows_sha256: RowDigest::new().finish(),
        migrated_at: request.migrated_at.clone(),
    };
    finish(writer, request, &receipt, control)?;
    Ok(BuiltLedger {
        receipt,
        facts: LookupFacts::default(),
        target_bytes: 0,
        temporary_sha256: String::new(),
    })
}

fn finish(
    writer: LedgerV4BulkWriter,
    request: &BuildRequest,
    receipt: &MigrationReceipt,
    control: &BuildControl,
) -> Result<(), MigrationFailure> {
    let target = |error: Box<dyn std::error::Error>| {
        control.interrupted(MigrationFailure::from_target(error.as_ref()))
    };
    control.check()?;
    write_receipt(writer.connection(), &receipt.record()).map_err(target)?;
    writer.finish().map_err(target)?;
    sync_file(&request.temporary).map_err(|error| MigrationFailure::from_io(&error))
}

fn write_receipt(db: &rusqlite::Connection, receipt: &ReceiptRecord) -> LedgerResult<()> {
    db.execute(
        "INSERT INTO ledger_migration_receipt(
           singleton, view_id, content_start_ordinal, row_count, rows_sha256, migrated_at
         ) VALUES (1, ?, ?, ?, ?, ?)",
        params![
            receipt.view_id,
            bind_ordinal(receipt.content_start_ordinal),
            bind_ordinal(receipt.row_count),
            receipt.rows_sha256,
            receipt.migrated_at,
        ],
    )
    .map_err(as_error)?;
    Ok(())
}
