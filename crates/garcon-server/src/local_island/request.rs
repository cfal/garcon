use std::{future::Future, pin::Pin, rc::Rc};

use garcon_interface::{
    errors::AgentDeliveryOutcome, execution_runtime::ExecutionRuntimeApi, resources::ExecutorResult,
};
use tokio::sync::oneshot;

use super::OwnedExecutorError;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Lane {
    // Short control operations never wait on Work or hold its reservations.
    Control,
    Work,
}

pub(super) trait Operation: Send + 'static {
    const LANE: Lane;
    type Output: Send + 'static;

    fn run(
        self,
        api: Rc<dyn ExecutionRuntimeApi>,
    ) -> impl Future<Output = ExecutorResult<Self::Output>>;
}

type Response<T> = Result<T, OwnedExecutorError>;
type Dispatch =
    Box<dyn FnOnce(Rc<dyn ExecutionRuntimeApi>) -> Pin<Box<dyn Future<Output = ()>>> + Send>;

pub(super) struct Request {
    pub(super) lane: Lane,
    dispatch: Dispatch,
}

impl Request {
    pub(super) fn new<O: Operation>(
        operation: O,
    ) -> (Self, oneshot::Receiver<Response<O::Output>>) {
        let (reply, result) = oneshot::channel();
        let mut response = PendingReply {
            reply: Some(reply),
            dispatched: false,
        };
        let dispatch = Box::new(move |api| {
            Box::pin(async move {
                response.dispatched = true;
                let outcome = operation
                    .run(api)
                    .await
                    .map_err(OwnedExecutorError::from_local);
                if let Some(reply) = response.reply.take() {
                    let _ = reply.send(outcome);
                }
            }) as Pin<Box<dyn Future<Output = ()>>>
        });
        (
            Self {
                lane: O::LANE,
                dispatch,
            },
            result,
        )
    }

    pub(super) async fn dispatch(self, api: Rc<dyn ExecutionRuntimeApi>) {
        (self.dispatch)(api).await;
    }
}

struct PendingReply<T> {
    reply: Option<oneshot::Sender<Response<T>>>,
    dispatched: bool,
}

impl<T> Drop for PendingReply<T> {
    fn drop(&mut self) {
        if let Some(reply) = self.reply.take() {
            let (outcome, message) = if self.dispatched {
                (
                    AgentDeliveryOutcome::Unknown,
                    "Local executor stopped after dispatch.",
                )
            } else {
                (
                    AgentDeliveryOutcome::NotDispatched,
                    "Local executor did not dispatch the request.",
                )
            };
            let _ = reply.send(Err(OwnedExecutorError::delivery(outcome, message)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use garcon_base::executor_disconnect::as_agent_call_error;

    #[tokio::test]
    async fn drops_report_the_last_known_dispatch_boundary() {
        fn send<T: Send>() {}
        send::<Request>();
        for dispatched in [false, true] {
            let (reply, result) = oneshot::channel();
            drop(PendingReply::<()> {
                reply: Some(reply),
                dispatched,
            });
            let error = result.await.unwrap().unwrap_err().into_local();
            assert_eq!(
                as_agent_call_error(error.as_ref()).unwrap().outcome,
                if dispatched {
                    AgentDeliveryOutcome::Unknown
                } else {
                    AgentDeliveryOutcome::NotDispatched
                },
            );
        }
    }
}
