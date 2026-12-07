//! Retains both sides of a reference write until persistence and publication finish.

use std::rc::Rc;

use garcon_base::{
    domain_error::DomainError,
    operation_result::ExecutionOperationResult,
    reference_retention::{ReferenceLease, ReferenceWrites, RetainReferences},
};
use garcon_contract::{error_codes::ErrorCode, executors::LOCAL_EXECUTOR_ID};
use indexmap::IndexSet;

type AssertWritable = dyn Fn(&str) -> ExecutionOperationResult<()>;

pub struct ExecutorReferenceWrites {
    writers: ReferenceWrites,
    assert_writable: Rc<AssertWritable>,
}

impl ExecutorReferenceWrites {
    pub fn new(assert_writable: impl Fn(&str) -> ExecutionOperationResult<()> + 'static) -> Self {
        Self {
            writers: ReferenceWrites::default(),
            assert_writable: Rc::new(assert_writable),
        }
    }

    /// Checks new references before retaining any of them. Existing references
    /// must remain retained even when their executor is no longer writable.
    pub fn retain(
        &self,
        next: &[String],
        current: &[String],
    ) -> ExecutionOperationResult<ReferenceLease> {
        let previous = remote_ids(current);
        let mut executors = remote_ids(next);
        for id in &executors {
            if !previous.contains(id) {
                (self.assert_writable)(id)?;
            }
        }
        executors.extend(previous);
        Ok(self.writers.retain(executors))
    }

    /// Moves the release handle into the write task, not its cancellable waiter.
    pub fn retention_callback(self: &Rc<Self>) -> RetainReferences {
        let writes = self.clone();
        Rc::new(move |next, current| writes.retain(next, current))
    }

    pub fn assert_no_writes(&self, executor_id: &str) -> Result<(), DomainError> {
        if self.writers.contains(executor_id) {
            Err(DomainError::new(
                ErrorCode::EXECUTOR_IN_USE,
                "A reference to this executor is being saved. Try deleting it after the save finishes.",
                409,
                true,
            ))
        } else {
            Ok(())
        }
    }
}

fn remote_ids(values: &[String]) -> IndexSet<String> {
    values
        .iter()
        .filter(|id| id.as_str() != LOCAL_EXECUTOR_ID)
        .cloned()
        .collect()
}
