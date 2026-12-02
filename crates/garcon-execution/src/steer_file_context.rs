//! Ports the bounded file context lookup used by direct and queued steering.

use std::{cell::RefCell, collections::HashSet, rc::Rc, time::Duration};

use garcon_base::log::Logger;
use garcon_chats::store::ChatRegistry;
use garcon_interface::resources::ExecutorCallOptions;
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

use crate::{
    file_mentions_port::ResolveFileMentions, queued_steer_delivery::QueuedSteerContent,
    types::ExecutionOperationResult,
};

const FILE_CONTEXT_TIMEOUT: Duration = Duration::from_secs(2);
const IN_FLIGHT_LIMIT: usize = 8;

pub struct SteerFileContext {
    file_mentions: Rc<dyn ResolveFileMentions>,
    logger: Rc<dyn Logger>,
    in_flight: Rc<RefCell<HashSet<String>>>,
}

pub struct SteerFileContextInput<'a> {
    pub chat_id: &'a str,
    pub client_request_id: &'a str,
    pub content: &'a str,
    pub project_path: Option<&'a str>,
    pub executor_id: Option<&'a str>,
}

struct InFlight {
    owner: Rc<RefCell<HashSet<String>>>,
    chat_id: String,
}

impl Drop for InFlight {
    fn drop(&mut self) {
        self.owner.borrow_mut().remove(&self.chat_id);
    }
}

impl SteerFileContext {
    pub fn new(file_mentions: Rc<dyn ResolveFileMentions>, logger: Rc<dyn Logger>) -> Self {
        Self {
            file_mentions,
            logger,
            in_flight: Rc::default(),
        }
    }

    pub async fn resolve(
        &self,
        input: SteerFileContextInput<'_>,
    ) -> ExecutionOperationResult<String> {
        let Some(path) = input.project_path.filter(|path| !path.is_empty()) else {
            return Ok(input.content.into());
        };
        let guard = {
            let mut in_flight = self.in_flight.borrow_mut();
            if in_flight.len() >= IN_FLIGHT_LIMIT || in_flight.contains(input.chat_id) {
                return Ok(input.content.into());
            }
            in_flight.insert(input.chat_id.into());
            InFlight {
                owner: self.in_flight.clone(),
                chat_id: input.chat_id.into(),
            }
        };

        let (publish, wait) = oneshot::channel();
        let file_mentions = self.file_mentions.clone();
        let logger = self.logger.clone();
        let request_id = input.client_request_id.to_owned();
        let content = input.content.to_owned();
        let path = path.to_owned();
        let executor = input.executor_id.map(str::to_owned);
        // Timeout stops the waiter, not accounting for the still-unsettled read.
        tokio::task::spawn_local(async move {
            let signal = CancellationToken::new();
            let read = file_mentions.resolve(
                &content,
                &path,
                executor.as_deref(),
                ExecutorCallOptions {
                    signal: Some(signal.clone()),
                    ..Default::default()
                },
            );
            tokio::pin!(read);
            tokio::select! {
                biased;
                result = &mut read => {
                    drop(guard);
                    let _ = publish.send(result);
                }
                () = tokio::time::sleep(FILE_CONTEXT_TIMEOUT) => {
                    signal.cancel();
                    logger.warn(&format!("steer file context timed out ({}, {request_id})", guard.chat_id));
                    let _ = publish.send(Ok(content.clone()));
                    let _ = read.await;
                    drop(guard);
                }
            }
        });
        wait.await?
    }

    pub async fn resolve_or_typed(&self, input: SteerFileContextInput<'_>) -> String {
        let SteerFileContextInput {
            chat_id,
            client_request_id,
            content,
            ..
        } = input;
        match self.resolve(input).await {
            Ok(resolved) => resolved,
            Err(error) => {
                self.logger.warn(&format!(
                    "steer file context failed ({chat_id}, {client_request_id}): {error}"
                ));
                content.into()
            }
        }
    }
}

pub struct QueuedSteerContentResolver {
    pub chats: Rc<ChatRegistry>,
    pub context: SteerFileContext,
}

impl QueuedSteerContentResolver {
    pub async fn resolve(&self, input: QueuedSteerContent<'_>) -> ExecutionOperationResult<String> {
        let chat = self.chats.get_chat(input.chat_id);
        self.context
            .resolve(SteerFileContextInput {
                chat_id: input.chat_id,
                client_request_id: input.client_request_id,
                content: input.content,
                project_path: chat.as_ref().map(|chat| chat.project_path.as_str()),
                executor_id: chat.as_ref().and_then(|chat| chat.executor_id.as_deref()),
            })
            .await
    }
}

#[cfg(test)]
mod tests;
