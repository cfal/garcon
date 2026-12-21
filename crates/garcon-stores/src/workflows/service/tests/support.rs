use std::{
    future::{Future, poll_fn},
    path::Path,
    pin::Pin,
    rc::Rc,
    task::Poll,
};

use garcon_js::clock::ManualClock;
use tokio::{runtime::Runtime, task::LocalSet};

use crate::workflows::{
    WorkflowJournal, WorkflowJournalOptions, errors::WorkflowResult, store::WorkflowStoreOptions,
};

pub(super) struct Harness {
    pub(super) highest_run_id: u64,
    pub(super) journal: WorkflowJournal,
    pub(super) local: LocalSet,
    pub(super) runtime: Runtime,
}

impl Harness {
    pub(super) fn open(workspace: &Path) -> Self {
        Self::try_open(workspace, WorkflowStoreOptions::default()).unwrap()
    }

    pub(super) fn try_open(workspace: &Path, store: WorkflowStoreOptions) -> WorkflowResult<Self> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        let local = LocalSet::new();
        let (journal, opened) = local.block_on(
            &runtime,
            WorkflowJournal::open(
                workspace,
                WorkflowJournalOptions {
                    clock: Rc::new(ManualClock::new(1_735_776_000_000)),
                    retain_executor_references: None,
                    retain_provider_references: None,
                    store,
                },
            ),
        )?;
        Ok(Self {
            highest_run_id: opened.highest_run_id,
            journal,
            local,
            runtime,
        })
    }

    pub(super) fn block<F: Future>(&self, future: F) -> F::Output {
        self.local.block_on(&self.runtime, future)
    }
}

pub(super) async fn pending<F: Future>(mut operation: Pin<&mut F>) {
    poll_fn(move |context| {
        assert!(operation.as_mut().poll(context).is_pending());
        Poll::Ready(())
    })
    .await;
}
