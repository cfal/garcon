use std::rc::Rc;

use async_trait::async_trait;
use garcon_agents_common::native_session::path_native_session::PathNativeSessionCodec;
use garcon_base::{event_loop::EventLoopSteps, log::AgentLogger};
use garcon_contract::transcript_seed::retarget_native_seed_receipt_if_preserved;
use garcon_interface::abort_signal::AbortSignal;
use garcon_interface::{
    errors::{AgentIntegrationError, AgentIntegrationErrorCode as Code},
    native_fork::{AgentNativeFork, AgentNativeForkOutcome, AgentNativeForkRequest},
    producer::AgentEstablishedSession,
    resources::{AgentInstanceCallOptions, ExecutorResult},
};
use garcon_js::SystemClock;
use serde_json::{Map, Value, json};
use tokio_util::sync::CancellationToken;

use super::{
    endpoint_coordinator::{ForkBoundary, OpenCodeForkOptions},
    execution::{encode_session, resolve_session_id},
    history_loader::{
        HistoryLoadOptions, fetch_open_code_stored_messages, load_required_open_code_chat_messages,
    },
    runtime::OpenCodeRuntime,
};
use crate::errors::error_of;

#[derive(Clone)]
pub struct OpenCodeNativeForking {
    pub runtime: Rc<OpenCodeRuntime>,
    pub native_sessions: Rc<PathNativeSessionCodec>,
    pub logger: Rc<dyn AgentLogger>,
}

#[async_trait(?Send)]
impl AgentNativeFork for OpenCodeNativeForking {
    async fn fork(
        &self,
        request: AgentNativeForkRequest,
        _: Option<AgentInstanceCallOptions>,
    ) -> ExecutorResult<AgentNativeForkOutcome> {
        let owner = self.clone();
        self.runtime
            .run_protected_native_fork(move || async move { owner.fork_session(request).await })
            .await
    }

    async fn discard(
        &self,
        session: AgentEstablishedSession,
        signal: CancellationToken,
        _: Option<AgentInstanceCallOptions>,
    ) -> ExecutorResult<()> {
        AbortSignal::from_token(signal).throw_if_aborted()?;
        self.runtime
            .discard_session(&session.agent_session_id, None)
            .await;
        Ok(())
    }
}

impl OpenCodeNativeForking {
    async fn fork_session(
        &self,
        request: AgentNativeForkRequest,
    ) -> ExecutorResult<AgentNativeForkOutcome> {
        let signal = AbortSignal::from_token(request.signal.clone());
        signal.throw_if_aborted()?;
        let Some(source_id) =
            resolve_session_id(&self.native_sessions, &request.source)?.filter(|id| !id.is_empty())
        else {
            if request.provider_meta.is_some() {
                return Err(not_settled().into());
            }
            return Ok(AgentNativeForkOutcome::Unmaterialized);
        };
        let boundary = if request.provider_meta.is_some() {
            Some(self.resolve_boundary(&request, &source_id, &signal).await?)
        } else {
            None
        };
        let fork = self
            .runtime
            .fork_session(
                &source_id,
                OpenCodeForkOptions {
                    project_path: Some(request.project_path.clone()),
                    boundary,
                    signal: Some(signal.clone()),
                },
                Some(request.permission_mode),
            )
            .await?;
        let id = &fork.id;
        let materialize = async {
            let receipt = request.source.native_seed_receipt.as_ref();
            let native_seed_receipt = if receipt.is_some() {
                let rows = load_required_open_code_chat_messages(
                    Some(id),
                    fork.instance().client.as_ref(),
                    &HistoryLoadOptions {
                        directory: Some(&request.project_path),
                        signal: &signal,
                        throw_on_error: true,
                        logger: self.logger.as_ref(),
                        limit: None,
                    },
                    &SystemClock,
                )
                .await?;
                let mut steps = EventLoopSteps::new("opencode-fork-seed");
                let mut messages = Vec::with_capacity(rows.len());
                steps.for_each(rows, |row| messages.push(row.value)).await;
                retarget_native_seed_receipt_if_preserved(receipt, id, &messages)?
            } else {
                None
            };
            Ok(AgentEstablishedSession {
                native_session: encode_session(&self.native_sessions, id),
                agent_session_id: id.clone(),
                native_seed_receipt,
            })
        };
        let mut materialize = std::pin::pin!(materialize);
        let result: ExecutorResult<AgentEstablishedSession> = std::future::poll_fn(|cx| {
            signal.throw_if_aborted()?;
            self.runtime.assert_instance_current(fork.instance())?;
            materialize.as_mut().poll(cx)
        })
        .await;
        match result {
            Ok(session) => Ok(AgentNativeForkOutcome::Materialized { session }),
            Err(failure) => {
                self.runtime
                    .discard_session(id, Some(&request.project_path))
                    .await;
                signal.throw_if_aborted()?;
                Err(failure)
            }
        }
    }

    async fn resolve_boundary(
        &self,
        request: &AgentNativeForkRequest,
        id: &str,
        signal: &AbortSignal,
    ) -> ExecutorResult<ForkBoundary> {
        let entry_id = request
            .provider_meta
            .as_ref()
            .and_then(|meta| meta.get("entryId"))
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
            .ok_or_else(not_settled)?;
        let messages = self
            .runtime
            .with_client_lease(
                |client| async move {
                    fetch_open_code_stored_messages(
                        Some(id),
                        client.as_ref(),
                        &HistoryLoadOptions {
                            directory: Some(&request.project_path),
                            signal,
                            throw_on_error: true,
                            logger: self.logger.as_ref(),
                            limit: None,
                        },
                    )
                    .await
                },
                Some(signal.clone()),
            )
            .await;
        signal.throw_if_aborted()?;
        let messages = messages.map_err(|failure| {
            if error_of::<AgentIntegrationError>(failure.as_ref()).is_some() {
                failure
            } else {
                AgentIntegrationError::new(
                    Code::TRANSCRIPT_UNAVAILABLE,
                    "OpenCode fork boundary resolution failed",
                    true,
                    None,
                )
                .into()
            }
        })?;
        fork_boundary(&messages, entry_id).await
    }
}

pub(super) fn check_directory(
    data: &Value,
    scope: &crate::sdk_result::OpenCodeRequestScope,
) -> ExecutorResult<()> {
    if let Some(directory) = &scope.directory
        && !crate::project_path::same_directory(
            data["directory"].as_str().unwrap_or_default(),
            directory,
        )?
    {
        return Err(AgentIntegrationError::new(
            Code::TRANSCRIPT_UNAVAILABLE,
            "OpenCode session belongs to a different project directory",
            true,
            None,
        )
        .into());
    }
    Ok(())
}

async fn fork_boundary(messages: &[Value], entry_id: &str) -> ExecutorResult<ForkBoundary> {
    if messages.is_empty() {
        return Err(fork_failure(
            "The OpenCode source session is unavailable",
            "source-missing",
        )
        .into());
    }
    let mut steps = EventLoopSteps::new("opencode-fork-boundary");
    for (index, message) in messages.iter().enumerate() {
        steps.next().await;
        let owns_entry = message["info"]["id"].as_str() == Some(entry_id)
            || message["parts"].as_array().is_some_and(|parts| {
                parts
                    .iter()
                    .any(|part| part["id"].as_str() == Some(entry_id))
            });
        if owns_entry {
            let info = &message["info"];
            if info["role"] == "assistant" && !info["time"]["completed"].is_number() {
                return Err(not_settled().into());
            }
            let Some(boundary) = messages.get(index + 1) else {
                let id = info["id"]
                    .as_str()
                    .filter(|id| !id.is_empty())
                    .ok_or_else(not_settled)?;
                return Ok(ForkBoundary::Through(id.to_owned()));
            };
            let id = boundary["info"]["id"]
                .as_str()
                .filter(|id| !id.is_empty())
                .ok_or_else(not_settled)?;
            return Ok(ForkBoundary::Before(id.to_owned()));
        }
    }
    Err(not_settled().into())
}

pub(super) fn not_settled() -> AgentIntegrationError {
    fork_failure(
        "The selected ledger row has no provider-native fork position",
        "not-settled",
    )
}

fn fork_failure(message: &str, reason: &str) -> AgentIntegrationError {
    AgentIntegrationError::new(
        Code::TRANSCRIPT_UNAVAILABLE,
        message,
        true,
        Some(Map::from_iter([(
            "nativeForkReason".to_owned(),
            json!(reason),
        )])),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn bounds_a_part_anchor_just_past_its_owning_message() {
        let messages = [
            json!({"info": {"id": "a"}, "parts": [{"id": "part"}]}),
            json!({"info": {"id": "b"}}),
        ];
        assert_eq!(
            fork_boundary(&messages, "part").await.unwrap(),
            ForkBoundary::Before("b".into())
        );
    }

    #[tokio::test]
    async fn bounds_message_anchors_chronologically_and_checks_the_tip() {
        let messages = [json!({"info":{"id":"z"}}), json!({"info":{"id":"a"}})];
        assert_eq!(
            fork_boundary(&messages, "z").await.unwrap(),
            ForkBoundary::Before("a".into())
        );
        assert_eq!(
            fork_boundary(&messages, "a").await.unwrap(),
            ForkBoundary::Through("a".into())
        );
    }

    #[tokio::test]
    async fn refuses_a_point_fork_of_a_session_with_no_stored_messages_as_source_missing() {
        assert_boundary_failure(&[], "missing", "source-missing").await;
    }

    #[tokio::test]
    async fn refuses_an_anchor_the_provider_has_not_persisted_as_not_settled() {
        let messages = [json!({"info": {"id": "before"}}), json!({"info": {}})];
        assert_boundary_failure(&messages, "missing", "not-settled").await;
        assert_boundary_failure(&messages, "before", "not-settled").await;
    }

    #[tokio::test]
    async fn fork_refuses_selected_text_while_its_neighbouring_tool_runs() {
        let messages = [
            json!({"info":{"id":"step","role":"assistant","time":{"created":1}},
            "parts":[{"id":"answer","type":"text","text":"answer"},
                     {"id":"tool","type":"tool","state":{"status":"running"}}]}),
        ];
        assert_boundary_failure(&messages, "answer", "not-settled").await;
    }

    async fn assert_boundary_failure(messages: &[Value], anchor: &str, reason: &str) {
        let failure = fork_boundary(messages, anchor).await.unwrap_err();
        let failure = failure.downcast::<AgentIntegrationError>().unwrap();
        assert_eq!(failure.code, Code::TRANSCRIPT_UNAVAILABLE);
        assert!(failure.retryable);
        assert_eq!(
            failure
                .details
                .as_ref()
                .and_then(|map| map.get("nativeForkReason")),
            Some(&json!(reason))
        );
    }
}
