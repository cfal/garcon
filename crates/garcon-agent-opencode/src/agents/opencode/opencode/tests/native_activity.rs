//! Tests the bounded native activity read.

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

#[tokio::test(start_paused = true)]
async fn tlv5_l09_01_l09_02_opencode_qualifies_the_bounded_tail_by_visible_creation_time() {
    LocalSet::new()
        .run_until(async {
            let mut endpoint = ScriptedEndpoint::new();
            let runtime = runtime(&[&endpoint.instance]);
            let codec = Rc::new(PathNativeSessionCodec::new("opencode"));
            let reference = encode_session(&codec, "session-1").unwrap();
            let probe = Rc::new(OpenCodeNativeActivity {
                runtime: runtime.clone(),
                native_sessions: codec,
                logger: runtime.logger.clone(),
            });
            const VISIBLE: &str = "synthetic reply";
            const CREATED: u64 = 1720000000000;
            const UTC: &str = "2024-07-03T09:46:40.000Z";
            for (created, text, expected) in [
                (Some(json!(CREATED)), VISIBLE, Some(UTC)),
                // TLV5-A10: a body rewrite at the same native identity/time is invisible to the probe.
                (Some(json!(CREATED)), "synthetic same-time rewrite", Some(UTC)),
                (Some(json!("2024-07-03T11:46:40+02:00")), VISIBLE, Some(UTC)),
                (Some(json!("not an ISO date")), VISIBLE, None),
                (None, VISIBLE, None),
            ] {
                let work = spawn_local({
                    let probe = probe.clone();
                    let reference = reference.clone();
                    async move { probe.last_activity(reference, CancellationToken::new()).await }
                });
                let request = endpoint.request(OpenCodeRequest::SessionMessages).await;
                assert_eq!(request.parameters, Map::from_iter([
                    ("sessionID".into(), json!("session-1")),
                    ("limit".into(), json!(20)),
                ]));
                let mut latest = json!({
                    "info": {"id": "visible", "role": "assistant", "time": {"completed": 1720000100000_u64}},
                    "parts": [{"type": "text", "text": text}],
                });
                if let Some(created) = created {
                    latest["info"]["time"]["created"] = created;
                }
                request.success(json!([
                    {
                        "info": {"id": "earlier", "role": "user", "time": {"created": 1700000000000_u64}},
                        "parts": [{"type": "text", "text": "synthetic prompt"}],
                    },
                    latest,
                    {
                        "info": {"id": "control", "role": "user", "time": {"created": 1720000200000_u64}},
                        "parts": [{"type": "compaction", "auto": true}],
                    },
                    {
                        "info": {"id": "summary", "role": "assistant", "time": {"created": 1720000300000_u64}, "summary": true, "finish": "stop"},
                        "parts": [{"type": "text", "text": "synthetic background summary"}],
                    },
                    {
                        "info": {"id": "continuation", "role": "user", "time": {"created": 1720000400000_u64}},
                        "parts": [{"type": "text", "text": "synthetic continuation", "synthetic": true}],
                    },
                ]));
                let expected = expected.map_or(AgentNativeActivityResult::Unavailable, |stamp| {
                    AgentNativeActivityResult::Ready {
                        value: AgentNativeActivity { last_entry_at: Some(stamp.into()) },
                    }
                });
                assert_eq!(work.await.unwrap().unwrap(), expected);
                assert!(endpoint.requests.try_recv().is_err());
            }
            runtime.shutdown().await;
        })
        .await;
}
