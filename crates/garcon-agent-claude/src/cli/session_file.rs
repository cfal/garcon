use garcon_agents_common::{
    execution::runtime_events::AgentRuntimeEvent,
    native_session::path_native_session::PathNativeSessionValue,
};
use garcon_interface::producer::AgentEstablishedSession;

use super::*;
use crate::native_path::reported_transcript_path;

pub(super) const TRANSCRIPT_HOOK_CALLBACK_ID: &str = "garcon-transcript-path";
pub(super) type TranscriptLocationCheck =
    Rc<dyn Fn(String) -> futures::future::LocalBoxFuture<'static, bool>>;

impl ClaudeCli {
    pub(super) fn handle_hook_callback(
        self: &Rc<Self>,
        session: &Rc<ClaudeRunningSession>,
        message: &Value,
    ) {
        self.try_send_control_response(
            session,
            message["request_id"].as_str(),
            json!({"subtype":"success","response":{}}),
        );
        let request = &message["request"];
        if request["callback_id"] != TRANSCRIPT_HOOK_CALLBACK_ID {
            return;
        }
        let Some(path) =
            reported_transcript_path(&session.id, &request["input"]).map(str::to_owned)
        else {
            return;
        };
        if !self.transcript_path_changed(session, &path) {
            return;
        }
        let (Some(turn), Some(process)) = (session.active_turn(), session.process()) else {
            return;
        };
        let (runtime, session, identity) = (self.clone(), session.clone(), process.identity);
        let check_location = self.transcript_location_check.borrow().clone();
        tokio::task::spawn_local(async move {
            if !check_location(path.clone()).await
                || runtime.shutting_down.get()
                || !runtime.is_current_session(&session)
                || !session.is_current_process(&identity)
                || !runtime.transcript_path_changed(&session, &path)
            {
                return;
            }
            runtime.store_transcript_path(&session, &turn, path);
        });
    }

    fn transcript_path_changed(&self, session: &ClaudeRunningSession, path: &str) -> bool {
        self.stored_native_session(session).path.as_deref() != Some(path)
    }

    fn stored_native_session(&self, session: &ClaudeRunningSession) -> PathNativeSessionValue {
        self.native_sessions
            .decode(session.native_session().as_ref())
            .unwrap_or_default()
    }

    fn store_transcript_path(
        self: &Rc<Self>,
        session: &Rc<ClaudeRunningSession>,
        turn: &Rc<ClaudeActiveTurn>,
        path: String,
    ) {
        let stored = self.stored_native_session(session);
        let Some(native_session) = self.native_sessions.encode(PathNativeSessionValue {
            path: Some(path.clone()),
            agent_session_id: Some(session.id.clone()),
            model_endpoint_id: stored.model_endpoint_id,
        }) else {
            return;
        };
        session.replace_native_session(Some(native_session.clone()));
        self.logger.info(
            "Claude CLI reported its session file",
            Some(&cli_log_fields([
                ("chatId", json!(session.chat_id)),
                ("runId", json!(turn.operation.run_id)),
                ("sessionId", json!(session_log_id(&session.id))),
                ("nativePath", json!(path)),
            ])),
        );
        self.publisher.event(
            &session.id,
            turn,
            AgentRuntimeEvent::Session {
                session: AgentEstablishedSession {
                    agent_session_id: session.id.clone(),
                    native_session: Some(native_session),
                    native_seed_receipt: None,
                },
            },
        );
    }
}
