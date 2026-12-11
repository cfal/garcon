use garcon_contract::workflows::WorkflowBundle;
use garcon_stores::workflows::{
    WorkflowJournal,
    errors::{WorkflowResult, WorkflowStoreError, WorkflowStoreErrorKind},
    records::{AttemptRecord, JournalEvent, OperationRecord, RunDetail, RunStatus},
};

pub(super) struct LoadedRun {
    pub(super) detail: RunDetail,
    pub(super) bundle: WorkflowBundle,
    pub(super) operations: Vec<OperationRecord>,
    pub(super) events: Vec<JournalEvent>,
    pub(super) attempts: Vec<AttemptRecord>,
}

impl LoadedRun {
    pub(super) fn version(&self) -> u64 {
        self.detail.summary.journal_version
    }
}

pub(super) enum Loaded {
    Ready(Box<LoadedRun>),
    Inactive,
    Moved,
}

pub(super) async fn load(journal: &WorkflowJournal, run_id: &str) -> WorkflowResult<Loaded> {
    let Some(detail) = journal.run(run_id.to_owned()).await? else {
        return Ok(Loaded::Inactive);
    };
    if detail.summary.status != RunStatus::Active || detail.archived.is_some() {
        return Ok(Loaded::Inactive);
    }
    let version = detail.summary.journal_version;
    let bundle = journal
        .bundle(detail.summary.bundle_digest.clone())
        .await?
        .ok_or_else(|| {
            WorkflowStoreError::new(
                WorkflowStoreErrorKind::NotFound,
                "The pinned workflow bundle is missing.",
            )
        })?
        .bundle;
    let mut events = Vec::new();
    let mut cursor = None;
    loop {
        let page = journal.events(run_id.to_owned(), cursor).await?;
        if page.version != version {
            return Ok(Loaded::Moved);
        }
        events.extend(page.events);
        match page.next_cursor {
            Some(next) => cursor = Some(next),
            None => break,
        }
    }
    let mut operations = Vec::new();
    let mut cursor = None;
    loop {
        let page = journal.operations(run_id.to_owned(), cursor).await?;
        operations.extend(page.items);
        match page.next_cursor {
            Some(next) => cursor = Some(next),
            None => break,
        }
    }
    let mut attempts = Vec::new();
    let mut cursor = None;
    loop {
        let page = journal.attempts(run_id.to_owned(), cursor).await?;
        attempts.extend(page.items);
        match page.next_cursor {
            Some(next) => cursor = Some(next),
            None => break,
        }
    }
    let tail = journal
        .events(
            run_id.to_owned(),
            events.last().map(|event| event.sequence),
        )
        .await?;
    if tail.version != version
        || !tail.events.is_empty()
        || operations
            .iter()
            .any(|operation| operation.created_version > version)
    {
        return Ok(Loaded::Moved);
    }
    Ok(Loaded::Ready(Box::new(LoadedRun {
        detail,
        bundle,
        operations,
        events,
        attempts,
    })))
}
