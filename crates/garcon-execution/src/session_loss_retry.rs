//! Retries replay-safe setup work on a replacement executor session.

use std::{error::Error, future::Future};

use garcon_base::executor_disconnect::ExecutorSessionLostError;
use tokio_util::sync::CancellationToken;

use crate::types::ExecutionOperationResult;

const SESSION_LOSS_ATTEMPTS: usize = 3;

#[derive(Clone, Copy)]
pub struct SessionLossRetrySignal<'a> {
    pub token: &'a CancellationToken,
    pub reason: &'a dyn Fn() -> Box<dyn Error>,
}

pub async fn retry_after_session_loss<T, F, Fut>(
    mut step: F,
    signal: Option<SessionLossRetrySignal<'_>>,
) -> ExecutionOperationResult<T>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = ExecutionOperationResult<T>>,
{
    let mut attempt = 1;
    loop {
        match step().await {
            Err(error)
                if attempt < SESSION_LOSS_ATTEMPTS && error.is::<ExecutorSessionLostError>() =>
            {
                if let Some(signal) = signal
                    && signal.token.is_cancelled()
                {
                    return Err((signal.reason)());
                }
                attempt += 1;
            }
            outcome => return outcome,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::future::ready;

    use garcon_interface::errors::{AgentCallError, AgentDeliveryOutcome};

    use super::*;

    #[tokio::test]
    async fn repeats_a_step_only_after_its_executor_session_was_lost_at_most_three_times() {
        let mut calls = 0;
        let result = retry_after_session_loss(
            || {
                calls += 1;
                ready(match calls {
                    1 => Err(ExecutorSessionLostError::new(
                        AgentDeliveryOutcome::Unknown,
                        "Synthetic loss before the reply",
                    )
                    .into()),
                    2 => Err(ExecutorSessionLostError::new(
                        AgentDeliveryOutcome::NotDispatched,
                        "Synthetic loss before sending",
                    )
                    .into()),
                    _ => Ok("resolved"),
                })
            },
            None,
        )
        .await;
        assert_eq!(result.unwrap(), "resolved");
        assert_eq!(calls, 3);

        calls = 0;
        let error = retry_after_session_loss::<(), _, _>(
            || {
                calls += 1;
                ready(Err(ExecutorSessionLostError::new(
                    AgentDeliveryOutcome::Unknown,
                    format!("loss {calls}"),
                )
                .into()))
            },
            None,
        )
        .await
        .unwrap_err();
        assert!(error.is::<ExecutorSessionLostError>());
        assert_eq!(error.to_string(), "loss 3");
        assert_eq!(calls, 3);
    }

    #[tokio::test]
    async fn does_not_repeat_other_failures_or_a_cancelled_step() {
        let mut calls = 0;
        let error = retry_after_session_loss::<(), _, _>(
            || {
                calls += 1;
                ready(Err(AgentCallError::new(
                    AgentDeliveryOutcome::Unknown,
                    "Synthetic unknown outcome on a live session",
                )
                .into()))
            },
            None,
        )
        .await
        .unwrap_err();
        assert!(error.is::<AgentCallError>());
        assert_eq!(
            error.to_string(),
            "Synthetic unknown outcome on a live session"
        );
        assert_eq!(calls, 1);

        calls = 0;
        let token = CancellationToken::new();
        let signal = SessionLossRetrySignal {
            token: &token,
            reason: &|| "Synthetic stop".into(),
        };
        let error = retry_after_session_loss::<(), _, _>(
            || {
                calls += 1;
                token.cancel();
                ready(Err(ExecutorSessionLostError::new(
                    AgentDeliveryOutcome::Unknown,
                    "Synthetic loss after Stop",
                )
                .into()))
            },
            Some(signal),
        )
        .await
        .unwrap_err();
        assert_eq!(error.to_string(), "Synthetic stop");
        assert_eq!(calls, 1);
    }
}
