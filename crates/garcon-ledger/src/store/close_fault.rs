use std::ptr::{self, NonNull};

use rusqlite::ffi;

use crate::sqlite_operations::{LedgerResult, as_error};

use super::TranscriptLedgerStore;

/// Keeps a real SQLite statement outstanding without retaining a writer pin.
#[must_use = "dropping the guard finalizes the statement"]
pub struct HeldWriterStatement(NonNull<ffi::sqlite3_stmt>);

impl Drop for HeldWriterStatement {
    fn drop(&mut self) {
        // SAFETY: The raw statement was prepared outside the statement cache
        // and is owned only here. SQLite cannot close while it is live.
        unsafe { ffi::sqlite3_finalize(self.0.as_ptr()) };
    }
}

impl TranscriptLedgerStore {
    /// Installs a close fault on this writer. In managed mode the caller
    /// acquires a pin for setup and drops that pin before attempting close.
    pub fn hold_writer_statement_for_test(
        &self,
        chat_id: &str,
    ) -> LedgerResult<HeldWriterStatement> {
        self.read(chat_id, |entry| {
            let mut statement = ptr::null_mut();
            // SAFETY: The store lends a live connection during preparation.
            // The returned guard owns the uncached statement.
            let code = unsafe {
                ffi::sqlite3_prepare_v2(
                    entry.db.handle(),
                    c"SELECT 1".as_ptr(),
                    -1,
                    &mut statement,
                    ptr::null_mut(),
                )
            };
            if code != ffi::SQLITE_OK {
                return Err(as_error(rusqlite::Error::SqliteFailure(
                    ffi::Error::new(code),
                    None,
                )));
            }
            let statement = NonNull::new(statement).ok_or("SQLite returned no statement")?;
            Ok(HeldWriterStatement(statement))
        })
    }
}
