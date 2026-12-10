use std::{path::PathBuf, time::Instant};

use rusqlite::params;

use crate::{
    connection_setup::LedgerSynchronous,
    contracts::TranscriptView,
    ledger_v4::LedgerV4BulkWriter,
    legacy_reader::LegacyLedgerReader,
    sqlite_operations::{LedgerResult, as_error, bind_ordinal},
};

use super::{
    control::BuildControl,
    digest::{LookupFacts, RowDigest},
    failure::MigrationFailure,
    files::{ChatFiles, SourceGeneration, create_exclusive, non_empty_size, sync_file},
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
        create_exclusive(&request.temporary).map_err(|error| MigrationFailure::from_io(&error))?;
        let reader = LegacyLedgerReader::open(&request.files.legacy())
            .map_err(|error| MigrationFailure::from_source(error.as_ref()))?;
        let built = match reader {
            Some(mut reader) => {
                let built = copy_rows(&mut reader, request, control);
                let closed = reader
                    .close()
                    .map_err(|error| MigrationFailure::from_source(error.as_ref()));
                let built = built?;
                closed?;
                built
            }
            None => write_without_view(request, control)?,
        };
        let target_bytes = non_empty_size(&request.temporary)
            .map_err(|error| MigrationFailure::from_io(&error))?;
        Ok(BuiltLedger {
            target_bytes,
            ..built
        })
    }
}

fn copy_rows(
    reader: &mut LegacyLedgerReader,
    request: &BuildRequest,
    control: &BuildControl,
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
    if writer.last_ordinal() != reader.last_ordinal() || digest.rows() != reader.last_ordinal() {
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
