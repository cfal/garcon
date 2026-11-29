//! Ports `native-activity.test.js`.

use garcon_agents_common::native_session::path_native_session::PathNativeSessionCodec;
use garcon_interface::native_history::{
    AgentNativeActivity, AgentNativeActivityProbe, AgentNativeActivityResult,
};
use tokio_util::sync::CancellationToken;

use super::*;
use crate::agents::opencode::{execution::encode_session, native_activity::OpenCodeNativeActivity};

#[tokio::test(start_paused = true)]
async fn uses_a_bounded_opencode_message_read_and_reports_its_newest_visible_creation_time() {
    LocalSet::new().run_until(async {
        let mut endpoint = ScriptedEndpoint::new();
        let runtime = runtime(&[&endpoint.instance]);
        let codec = Rc::new(PathNativeSessionCodec::new("opencode"));
        let reference = encode_session(&codec, "session-1").unwrap();
        let probe = OpenCodeNativeActivity {
            runtime: runtime.clone(),
            native_sessions: codec,
            logger: runtime.logger.clone(),
        };
        let signal = CancellationToken::new();
        let reading = spawn_local({
            let signal = signal.clone();
            async move { probe.last_activity(reference, signal).await }
        });
        let request = endpoint.request(OpenCodeRequest::SessionMessages).await;
        assert_eq!(request.parameters, Map::from_iter([
            ("sessionID".into(), json!("session-1")),
            ("limit".into(), json!(20)),
        ]));
        assert!(!request.signal.aborted());
        request.success(json!([{
            "info": {"id": "assistant-1", "role": "assistant", "time": {"created": "2026-08-12T00:00:01.000Z"}},
            "parts": [{"type": "text", "text": "answer"}],
        }]));
        assert_eq!(reading.await.unwrap().unwrap(), AgentNativeActivityResult::Ready {
            value: AgentNativeActivity { last_entry_at: Some("2026-08-12T00:00:01.000Z".into()) }
        });
        assert!(endpoint.requests.try_recv().is_err());
        runtime.shutdown().await;
    }).await;
}
