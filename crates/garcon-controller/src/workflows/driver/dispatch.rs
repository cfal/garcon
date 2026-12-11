use std::rc::Rc;

use async_trait::async_trait;
use garcon_base::operation_result::ExecutionOperationResult;
use garcon_execution::managed_operation::{
    ManagedChatStart, ManagedDispatch, ManagedDispatchError, ManagedPointFork, ManagedStopOutcome,
    ManagedTurnEvent, ManagedTurnKey,
    dispatch::ManagedOperations,
    observer::{ManagedTurnAlreadyWatched, ManagedTurnObserver, ManagedTurnWatch},
};

use super::ports::{ManagedExecution, TurnEvents};

pub(crate) struct ManagedExecutionAdapter {
    operations: Rc<ManagedOperations>,
    observer: Rc<ManagedTurnObserver>,
}

impl ManagedExecutionAdapter {
    pub(crate) fn new(
        operations: Rc<ManagedOperations>,
        observer: Rc<ManagedTurnObserver>,
    ) -> Self {
        Self {
            operations,
            observer,
        }
    }
}

#[async_trait(?Send)]
impl TurnEvents for ManagedTurnWatch {
    async fn next(&mut self) -> Option<ManagedTurnEvent> {
        ManagedTurnWatch::next(self).await
    }
}

#[async_trait(?Send)]
impl ManagedExecution for ManagedExecutionAdapter {
    fn watch(
        &self,
        turn: ManagedTurnKey,
    ) -> Result<Box<dyn TurnEvents>, ManagedTurnAlreadyWatched> {
        Ok(Box::new(self.observer.watch(turn)?))
    }

    async fn start(
        &self,
        request: ManagedChatStart,
    ) -> Result<ManagedDispatch, ManagedDispatchError> {
        self.operations.start_fresh(request).await
    }

    async fn fork(
        &self,
        request: ManagedPointFork,
    ) -> Result<ManagedDispatch, ManagedDispatchError> {
        self.operations.start_point_fork(request).await
    }

    async fn stop(&self, turn: &ManagedTurnKey) -> ExecutionOperationResult<ManagedStopOutcome> {
        self.operations.stop(turn).await
    }
}
