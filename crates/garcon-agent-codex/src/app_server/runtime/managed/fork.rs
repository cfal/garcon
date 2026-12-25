use std::error::Error;

use garcon_agents_common::execution::provider_proxy::launch_proxy;
use garcon_agents_common::forking::jsonl_forking::missing_native_point;
use garcon_base::event_loop::spawn_started;
use garcon_contract::provider_proxy::ProviderProxyPolicy;
use garcon_interface::errors::{AgentIntegrationError, AgentIntegrationErrorCode};
use garcon_js::json::Opaque;
use indexmap::IndexMap;
use serde_json::json;

use crate::{
    app_server::{
        client::CodexAppServerRpcError,
        request_builders::{ThreadForkSource, build_thread_fork_params},
    },
    service_tier::{assert_effective_tier, codex_service_tier},
};

use super::{
    CodexAppServerRuntime, CodexStartedSession, ExecutorResult, MaterializedThreadOptions,
    wait_for_materialized_thread,
};

impl CodexAppServerRuntime {
    pub async fn fork_session(
        &self,
        source: ThreadForkSource,
        env: Option<IndexMap<String, String>>,
        profile_proxy: Option<ProviderProxyPolicy>,
        signal: tokio_util::sync::CancellationToken,
    ) -> ExecutorResult<Option<CodexStartedSession>> {
        if source.agent_session_id.is_empty() {
            return Ok(None);
        }
        let runtime = self.clone();
        spawn_started(async move {
            runtime
                .wait_for_closing_thread(&source.agent_session_id, None)
                .await?;
            let proxy =
                launch_proxy(profile_proxy.as_ref(), runtime.0.proxy.as_ref(), &signal).await?;
            crate::history_profile::check_aborted(&signal)?;
            runtime.assert_thread_exited(&source.agent_session_id)?;
            let (client, events) = runtime.new_client(
                env.as_ref(),
                source.codex_config.as_ref(),
                Some(&source.agent_session_id),
                proxy,
            )?;
            let forked = async {
                events.release()?;
                client.connect().await?;
                runtime.assert_thread_exited(&source.agent_session_id)?;
                let result = client
                    .request(
                        "thread/fork",
                        Some(&build_thread_fork_params(&source)),
                        None,
                    )
                    .await
                    .map_err(|error| {
                        classify_fork_rpc_error(
                            error,
                            &source.agent_session_id,
                            source
                                .last_turn_id
                                .as_ref()
                                .is_some_and(|id| !id.is_empty()),
                        )
                    })?;
                let thread_id = result["thread"]["id"]
                    .as_str()
                    .ok_or("Invalid Codex thread response id")?;
                runtime.bind_thread(&client, thread_id)?;
                let params = json!({"threadId":thread_id});
                if let Err(error) = client
                    .request("thread/unsubscribe", Some(&params), None)
                    .await
                {
                    runtime.log_fork_error(
                        "Codex thread unsubscribe failed",
                        thread_id,
                        &error.to_string(),
                    );
                }
                if let Err(error) = super::assert_effective_sandbox(source.permission_mode, &result)
                    .and_then(|()| {
                        assert_effective_tier(
                            codex_service_tier(source.speed),
                            result["serviceTier"].as_str(),
                            result["model"].as_str().unwrap_or("undefined"),
                        )
                    })
                {
                    if let Err(cause) = client
                        .request(
                            "thread/archive",
                            Some(&params),
                            Some(runtime.0.settings_timeout),
                        )
                        .await
                    {
                        runtime.log_fork_error(
                            "Codex could not archive rejected fork",
                            thread_id,
                            &cause.to_string(),
                        );
                    }
                    return Err(error.into());
                }
                let native_path = wait_for_materialized_thread(
                    thread_id,
                    result["thread"]["path"].as_str(),
                    MaterializedThreadOptions {
                        timeout: runtime.0.materialization_timeout,
                        ..Default::default()
                    },
                )
                .await?;
                runtime.0.utility.clear_thread_list_caches();
                Ok(Some(CodexStartedSession {
                    agent_session_id: thread_id.into(),
                    native_path: Some(native_path),
                }))
            }
            .await;
            runtime.shutdown_client(&client).await;
            forked
        })
        .await?
    }

    fn log_fork_error(&self, message: &str, thread_id: &str, error: &str) {
        self.0.logger.warn(
            message,
            Some(&IndexMap::from([
                ("threadId".into(), Opaque::from_value(json!(thread_id))),
                ("error".into(), Opaque::from_value(json!(error))),
            ])),
        );
    }
}

fn classify_fork_rpc_error(
    error: Box<dyn Error>,
    source_thread_id: &str,
    at_point: bool,
) -> Box<dyn Error> {
    if !error.downcast_ref::<CodexAppServerRpcError>().is_some_and(|rpc| {
        rpc.code.0 == -32603.0 && rpc.message == format!(
            "failed to prepare paginated fork: thread-store internal error: thread history projection for {source_thread_id} is behind durable rollout"
        )
    }) {
        return error;
    }
    if at_point {
        missing_native_point().into()
    } else {
        AgentIntegrationError::new(
            AgentIntegrationErrorCode::SOURCE_REVISION_CHANGED,
            "Source transcript changed while the fork was being created",
            true,
            None,
        )
        .into()
    }
}

#[cfg(test)]
mod tests {
    use garcon_js::Number;

    use super::*;

    #[test]
    fn classifies_only_the_pinned_pre_child_projection_error_for_the_requested_source() {
        let source = "00000000-0000-4000-8000-000000000001";
        let message = format!(
            "failed to prepare paginated fork: thread-store internal error: thread history projection for {source} is behind durable rollout"
        );
        let rpc = |message, code| CodexAppServerRpcError {
            message,
            code: Number(code),
            data: None,
        };
        for at_point in [true, false] {
            let classify = |error| classify_fork_rpc_error(error, source, at_point);
            let refusal = classify(Box::new(rpc(message.clone(), -32603.0)))
                .downcast::<AgentIntegrationError>()
                .unwrap();
            assert!(refusal.retryable);
            if at_point {
                assert_eq!(
                    refusal.code,
                    AgentIntegrationErrorCode::TRANSCRIPT_UNAVAILABLE
                );
                assert_eq!(
                    refusal.details.as_ref().unwrap()["nativeForkReason"],
                    "not-settled"
                );
            } else {
                assert_eq!(
                    refusal.code,
                    AgentIntegrationErrorCode::SOURCE_REVISION_CHANGED
                );
            }
            for error in [
                rpc(message.clone(), -32600.0),
                rpc(
                    message.replace(source, "00000000-0000-4000-8000-000000000002"),
                    -32603.0,
                ),
                rpc(format!("{message}: unknown cause"), -32603.0),
                rpc(
                    "failed to prepare paginated fork: thread-store internal error: disk error"
                        .into(),
                    -32603.0,
                ),
            ] {
                let (message, code) = (error.message.clone(), error.code.0);
                let unclassified = classify(Box::new(error))
                    .downcast::<CodexAppServerRpcError>()
                    .unwrap();
                assert_eq!(unclassified.message, message);
                assert_eq!(unclassified.code.0, code);
            }
            assert!(classify(std::io::Error::other(message.clone()).into()).is::<std::io::Error>());
        }
    }
}
