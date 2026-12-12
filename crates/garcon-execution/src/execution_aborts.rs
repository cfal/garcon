use std::{
    cell::RefCell,
    rc::Rc,
    task::{Context, Poll, Waker},
};

use garcon_base::log::{Logger, ScopedLogger, create_logger};
use garcon_interface::{execution_v5::AgentExecutionHandle, resources::ExecutorCallOptions};
use indexmap::IndexMap;
use tokio_util::sync::CancellationToken;

use crate::types::{ExecutionOperationResult, LocalExecutionFuture};
use garcon_remote_client::directory::AgentDirectory;

pub trait ExecutionAbortDirectory {
    fn is_ready(&self, executor_id: &str) -> bool;
    fn abort(
        &self,
        agent_id: &str,
        handle: &AgentExecutionHandle,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutionOperationResult<LocalExecutionFuture<'static, bool>>;
}

impl ExecutionAbortDirectory for AgentDirectory {
    fn is_ready(&self, executor_id: &str) -> bool {
        AgentDirectory::is_ready(self, Some(executor_id))
    }

    fn abort(
        &self,
        agent_id: &str,
        handle: &AgentExecutionHandle,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutionOperationResult<LocalExecutionFuture<'static, bool>> {
        let integration = self.require(agent_id, Some(&handle.scope.executor_id))?;
        let handle = handle.clone();
        Ok(Box::pin(async move {
            integration.execution.abort(handle, options).await
        }))
    }
}

struct DeferredAbort {
    agent_id: String,
    handle: AgentExecutionHandle,
}

pub struct ExecutionAborts {
    directory: Rc<dyn ExecutionAbortDirectory>,
    deferred: RefCell<IndexMap<String, DeferredAbort>>,
    logger: ScopedLogger,
}

impl ExecutionAborts {
    pub fn new(directory: Rc<dyn ExecutionAbortDirectory>) -> Self {
        Self {
            directory,
            deferred: RefCell::default(),
            logger: create_logger("agents:execution-aborts"),
        }
    }

    pub fn session_resumed(self: &Rc<Self>, executor_id: &str) {
        let chats: Vec<String> = self
            .deferred
            .borrow()
            .iter()
            .filter(|(_, deferred)| deferred.handle.scope.executor_id == executor_id)
            .map(|(chat, _)| chat.clone())
            .collect();
        for chat in chats {
            let deferred = self.deferred.borrow_mut().shift_remove(&chat);
            if let Some(deferred) = deferred {
                self.request(
                    &chat,
                    &deferred.agent_id,
                    &deferred.handle,
                    "executor reconnect",
                );
            }
        }
    }

    pub(crate) async fn interrupt_exact(
        &self,
        agent_id: &str,
        handle: &AgentExecutionHandle,
    ) -> ExecutionOperationResult<bool> {
        let signal = CancellationToken::new();
        let _cancel = signal.clone().drop_guard();
        self.directory
            .abort(
                agent_id,
                handle,
                Some(ExecutorCallOptions {
                    signal: Some(signal),
                    ..Default::default()
                }),
            )?
            .await
    }

    pub fn request(
        self: &Rc<Self>,
        chat_id: &str,
        agent_id: &str,
        handle: &AgentExecutionHandle,
        context: &str,
    ) {
        let mut work = match self.directory.abort(agent_id, handle, None) {
            Ok(work) => work,
            Err(error) => {
                self.failed(chat_id, agent_id, handle, context, error.as_ref());
                return;
            }
        };
        let first = work.as_mut().poll(&mut Context::from_waker(Waker::noop()));
        if matches!(first, Poll::Ready(Ok(_))) {
            return;
        }
        let owner = self.clone();
        let (chat_id, agent_id, handle, context) = (
            chat_id.to_owned(),
            agent_id.to_owned(),
            handle.clone(),
            context.to_owned(),
        );
        tokio::task::spawn_local(async move {
            let result = match first {
                Poll::Ready(result) => result,
                Poll::Pending => work.await,
            };
            if let Err(error) = result {
                owner.failed(&chat_id, &agent_id, &handle, &context, error.as_ref());
            }
        });
    }

    fn failed(
        &self,
        chat_id: &str,
        agent_id: &str,
        handle: &AgentExecutionHandle,
        context: &str,
        error: &dyn std::error::Error,
    ) {
        if !self.directory.is_ready(&handle.scope.executor_id) {
            self.deferred.borrow_mut().insert(
                chat_id.into(),
                DeferredAbort {
                    agent_id: agent_id.into(),
                    handle: handle.clone(),
                },
            );
            return;
        }
        self.logger.warn(&format!(
            "Provider abort after {context} failed ({chat_id}): {error}"
        ));
    }
}
