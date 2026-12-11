use std::rc::Rc;

use async_trait::async_trait;
use garcon_agents_acp::agent_runtime::AcpAgentRuntime;
use garcon_agents_common::execution::admission::check_signal;
use garcon_interface::{
    native_history::{
        AgentHistoryImport, AgentHistoryImportRequest, AgentNativeSessionAccess,
        AgentNativeSessionReleaseRequest,
    },
    resources::ExecutorResult,
    transcript::{AgentChatReference, AgentNativeSessionRef, AgentTranscriptSourceLocation},
};

use crate::FxNativeContext;

use self::binding::{FxNativeBinding, FxNativeSessionCodec, binding_failure, source_location};
use self::import::FxHistoryImport;

mod binding;
mod history;
mod import;
mod reader;
mod spool;

pub fn create_history_import(context: FxNativeContext) -> Rc<dyn AgentHistoryImport> {
    Rc::new(FxHistoryImport::new(context))
}

pub fn create_native_sessions(context: FxNativeContext) -> Rc<dyn AgentNativeSessionAccess> {
    Rc::new(FxNativeSessions {
        runtime: context.runtime,
    })
}

struct FxNativeSessions {
    runtime: AcpAgentRuntime,
}

impl FxNativeSessions {
    fn binding(chat: &AgentChatReference) -> ExecutorResult<Option<FxNativeBinding>> {
        FxNativeSessionCodec::resolve(chat).map_err(binding_failure)
    }
}

#[async_trait(?Send)]
impl AgentNativeSessionAccess for FxNativeSessions {
    async fn resolve_native_session(
        &self,
        request: AgentHistoryImportRequest,
    ) -> ExecutorResult<Option<AgentNativeSessionRef>> {
        check_signal(Some(&request.signal))?;
        Self::binding(&request.chat)?
            .map(|binding| FxNativeSessionCodec::reference(&binding).map_err(binding_failure))
            .transpose()
    }

    async fn describe_source(
        &self,
        request: AgentHistoryImportRequest,
    ) -> ExecutorResult<Option<AgentTranscriptSourceLocation>> {
        check_signal(Some(&request.signal))?;
        Ok(Self::binding(&request.chat)?.map(|binding| source_location(&binding)))
    }

    async fn release(&self, request: AgentNativeSessionReleaseRequest) -> ExecutorResult<()> {
        let request = request.request;
        check_signal(Some(&request.signal))?;
        let binding = Self::binding(&request.chat)?;
        self.runtime.release_session(
            &request.chat.chat_id,
            binding.as_ref().map(|binding| binding.session_id.as_str()),
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use garcon_agents_acp::{agent_runtime::AcpAgentRuntimeOptions, policy::AcpAgentPolicy};
    use garcon_agents_common::native_session::path_native_session::{
        PathNativeSessionCodec, PathNativeSessionValue,
    };
    use garcon_contract::agent_integration::AgentSettingsEnvelope;
    use garcon_interface::native_history::AgentNativeSessionReleaseReason;
    use garcon_js::json::Opaque;
    use serde_json::json;
    use tokio_util::sync::CancellationToken;

    use super::*;
    use crate::{
        config::FX_AGENT_ID, converter::FxAcpEventConverter,
        native::history::tests::history_reason_of, policy::create_fx_native_path,
    };

    const SESSION: &str = "ZD7QdNFMq8P7";

    fn sessions() -> FxNativeSessions {
        FxNativeSessions {
            runtime: AcpAgentRuntime::new(
                AcpAgentPolicy::new(FX_AGENT_ID, FX_AGENT_ID),
                AcpAgentRuntimeOptions {
                    converter: Rc::new(FxAcpEventConverter::default()),
                    logger: None,
                    create_transport: None,
                    cancel_settle_timeout_ms: None,
                    steer_decision_timeout_ms: None,
                    clock: None,
                    new_permission_id: None,
                },
            ),
        }
    }

    fn live(id: &str) -> AgentNativeSessionRef {
        PathNativeSessionCodec::new(FX_AGENT_ID)
            .encode(PathNativeSessionValue {
                path: create_fx_native_path(id),
                agent_session_id: Some(id.to_owned()),
                model_endpoint_id: None,
            })
            .unwrap()
    }

    fn chat(native_session: Option<AgentNativeSessionRef>) -> AgentChatReference {
        AgentChatReference {
            chat_id: "synthetic-chat".to_owned(),
            agent_id: FX_AGENT_ID.to_owned(),
            agent_session_id: Some(SESSION.to_owned()),
            project_path: "/synthetic/project".to_owned(),
            model: "synthetic/model".to_owned(),
            native_session,
            carry_over_revision: "revision".to_owned(),
            native_seed_receipt: None,
            settings: AgentSettingsEnvelope {
                owner_id: FX_AGENT_ID.to_owned(),
                schema_version: 1,
                values: Opaque::from_value(json!({})),
            },
        }
    }

    fn request(chat: AgentChatReference) -> AgentHistoryImportRequest {
        AgentHistoryImportRequest {
            chat,
            signal: CancellationToken::new(),
        }
    }

    #[tokio::test]
    async fn resolves_the_actual_root_id_to_an_opaque_restart_safe_reference() {
        let sessions = sessions();
        for native in [None, Some(live(SESSION))] {
            let resolved = sessions
                .resolve_native_session(request(chat(native)))
                .await
                .unwrap()
                .unwrap();
            assert_eq!(resolved.owner_id, FX_AGENT_ID);
            assert_eq!(resolved.schema_version, 1);
            assert_eq!(resolved.value.as_value(), &json!({"sessionId": SESSION}));
            assert_eq!(
                FxNativeSessionCodec::decode(Some(&resolved))
                    .unwrap()
                    .session_id,
                SESSION
            );
        }
    }

    #[tokio::test]
    async fn describes_only_a_provider_reference_and_returns_none_for_an_unbound_chat() {
        let sessions = sessions();
        let location = sessions
            .describe_source(request(chat(Some(live(SESSION)))))
            .await
            .unwrap();
        assert_eq!(
            location,
            Some(AgentTranscriptSourceLocation::ProviderReference {
                value: SESSION.to_owned()
            })
        );
        let mut unbound = chat(None);
        unbound.agent_session_id = None;
        assert_eq!(
            sessions
                .resolve_native_session(request(unbound.clone()))
                .await
                .unwrap(),
            None
        );
        assert_eq!(
            sessions.describe_source(request(unbound)).await.unwrap(),
            None
        );
    }

    #[tokio::test]
    async fn release_detaches_runtime_ownership_without_deleting_native_history() {
        let sessions = sessions();
        for reason in [
            AgentNativeSessionReleaseReason::Deleted,
            AgentNativeSessionReleaseReason::Transferred,
        ] {
            sessions
                .release(AgentNativeSessionReleaseRequest {
                    request: request(chat(Some(live(SESSION)))),
                    reason,
                })
                .await
                .unwrap();
        }
        let mut mismatched = chat(None);
        mismatched.native_session = Some(live("different-session"));
        let error = sessions
            .release(AgentNativeSessionReleaseRequest {
                request: request(mismatched),
                reason: AgentNativeSessionReleaseReason::Transferred,
            })
            .await
            .unwrap_err();
        assert_eq!(history_reason_of(error.as_ref()), Some("binding-mismatch"));
    }
}
