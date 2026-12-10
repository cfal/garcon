use std::{io, path::PathBuf};

use garcon_base::{json_file_store::sync_directory, log::Logger};

use super::{
    LOGGER,
    files::{ChatFiles, FileIdentity, SourceFingerprint, fingerprint, remove_database},
    recovery::{RecoveryPlan, RecoveryVerdict},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CutoverOutcome {
    Migrated { legacy_retired: bool },
    ChatGone,
    SourceChanged,
}

pub(crate) struct CutoverInput {
    pub files: ChatFiles,
    pub temporary: PathBuf,
    pub temporary_identity: FileIdentity,
    pub source: SourceFingerprint,
}

pub(crate) async fn cut_over(input: CutoverInput, chat_exists: bool) -> io::Result<CutoverOutcome> {
    let CutoverInput {
        files,
        temporary,
        temporary_identity,
        source,
    } = input;
    let verified = if chat_exists {
        let (files, temporary) = (files.clone(), temporary.clone());
        blocking(move || {
            Ok(files.source_unchanged(&source)?
                && fingerprint(&temporary)?
                    .is_some_and(|found| found.identity == temporary_identity))
        })
        .await?
    } else {
        false
    };
    if !verified {
        let discard = temporary.clone();
        blocking(move || remove_database(&discard)).await?;
        return Ok(if chat_exists {
            CutoverOutcome::SourceChanged
        } else {
            CutoverOutcome::ChatGone
        });
    }
    let target = files.v4();
    if let Err(error) = tokio::fs::rename(&temporary, &target).await {
        let discard = temporary.clone();
        let _ = blocking(move || remove_database(&discard)).await;
        return Err(error);
    }
    if let Err(error) = sync_directory(&files.directory).await {
        LOGGER.warn(&format!(
            "Ledger migration kept {} until its directory is durable: {error}",
            files.legacy().display()
        ));
        return Ok(CutoverOutcome::Migrated {
            legacy_retired: false,
        });
    }
    let promoted = {
        let target = target.clone();
        blocking(move || fingerprint(&target)).await
    };
    match promoted {
        Ok(Some(found)) if found.identity == temporary_identity && found.size > 0 => {}
        other => {
            LOGGER.error(&format!(
                "Ledger migration kept {} because the promoted ledger could not be confirmed: {other:?}",
                files.legacy().display()
            ));
            return Ok(CutoverOutcome::Migrated {
                legacy_retired: false,
            });
        }
    }
    Ok(CutoverOutcome::Migrated {
        legacy_retired: retire_file(&files, files.legacy()).await,
    })
}

pub(crate) async fn remove_empty_legacy(
    files: ChatFiles,
    source: SourceFingerprint,
    chat_exists: bool,
) -> io::Result<bool> {
    if !chat_exists {
        return Ok(false);
    }
    let unchanged = {
        let files = files.clone();
        blocking(move || files.source_unchanged(&source)).await?
    };
    if !unchanged {
        return Ok(false);
    }
    Ok(retire_file(&files, files.legacy()).await)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecoveryAction {
    Resolved,
    RemovedLegacy,
    RemovedBrokenTarget,
    Kept,
}

pub(crate) async fn apply_recovery(
    files: ChatFiles,
    plan: RecoveryPlan,
    chat_exists: bool,
) -> io::Result<RecoveryAction> {
    let (path, expected, action) = match &plan.verdict {
        RecoveryVerdict::Resolved => return Ok(RecoveryAction::Resolved),
        RecoveryVerdict::Conflict(_) => return Ok(RecoveryAction::Kept),
        RecoveryVerdict::LegacyRedundant { legacy } => {
            (files.legacy(), *legacy, RecoveryAction::RemovedLegacy)
        }
        RecoveryVerdict::TargetBroken { target } => {
            (files.v4(), *target, RecoveryAction::RemovedBrokenTarget)
        }
    };
    if !chat_exists {
        return Ok(RecoveryAction::Kept);
    }
    let unchanged = {
        let (files, path) = (files.clone(), path.clone());
        let directory = plan.directory;
        blocking(move || {
            Ok(files.directory_identity()? == directory
                && directory.is_some()
                && fingerprint(&path)?.as_ref() == Some(&expected))
        })
        .await?
    };
    if !unchanged {
        return Ok(RecoveryAction::Kept);
    }
    sync_directory(&files.directory).await?;
    if retire_file(&files, path).await {
        Ok(action)
    } else {
        Ok(RecoveryAction::Kept)
    }
}

async fn retire_file(files: &ChatFiles, path: PathBuf) -> bool {
    let removed = {
        let path = path.clone();
        blocking(move || remove_database(&path)).await
    };
    if let Err(error) = removed {
        LOGGER.warn(&format!(
            "Ledger migration could not remove {}; recovery retries it later: {error}",
            path.display()
        ));
        return false;
    }
    if let Err(error) = sync_directory(&files.directory).await {
        LOGGER.warn(&format!(
            "Ledger migration removed {} but could not sync its directory: {error}",
            path.display()
        ));
    }
    true
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> io::Result<T> + Send + 'static,
) -> io::Result<T> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(io::Error::other)?
}
