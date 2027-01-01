use std::{rc::Rc, time::Duration};

use garcon_agents_common::execution::runtime_events::AgentRuntimeEvent;
use garcon_contract::chat_types::ChatMessage;
use garcon_contract::script::{
    SCRIPT_MAX_STEP_BYTES, SCRIPT_VERSION, ScriptAnswer, ScriptCall, ScriptCallResult,
    ScriptErrorCode, ScriptObject, ScriptOutcome, ScriptProfile, ScriptReturn, ScriptStepReply,
    ScriptStepRequest, ScriptValue,
};
use garcon_interface::errors::executor_disconnect::{
    as_agent_call_error, as_agent_integration_error,
};
use garcon_interface::{
    errors::AgentDeliveryOutcome,
    execution_runtime::ExecutorAvailability,
    producer::{AgentProducerEvent, AgentProducerNotificationEvent},
    resources::ExecutorCallOptions,
};
use garcon_link::rpc_lane::RpcLane;
use serde_json::json;
use tokio_util::sync::CancellationToken;

use crate::{
    remote_fault_test,
    support::remote_faults::{
        NativeProvider, assistant_row, context, in_both_directions,
        in_both_directions_with_provider, in_both_directions_with_restarts, start,
    },
};

mod latency;

fn request(source: &str) -> ScriptStepRequest {
    ScriptStepRequest {
        libraries: vec![],
        version: SCRIPT_VERSION,
        source: source.into(),
        profile: ScriptProfile::Interactive {
            chat_data: None,
            args: None,
        },
        answers: Vec::new(),
    }
}

remote_fault_test! {
async fn step_round_trips_use_bulk_while_primary_keeps_serving() {
    in_both_directions_with_provider(NativeProvider::install, async |fixture, native| {
        let info = fixture.client.get_info(None).await.unwrap();
        assert!(info.services.script_evaluation);
        let instance_id = info.instance_id;
        let integration = fixture.integration().await;
        let context = context(&integration, &fixture.project, "script-stream").await;
        integration.execution.start(start(context), None).await.unwrap();
        let stream_received = Rc::new(tokio::sync::Notify::new());
        let published = stream_received.clone();
        let _subscription = integration.producers.subscribe(Rc::new(move |event| {
            if let AgentProducerNotificationEvent::Provider(AgentProducerEvent::Rows { rows }) = event.event
                && rows.iter().any(|row| matches!(&row.message, ChatMessage::Assistant(message) if message.content == "streamed while waiting for Bulk"))
            {
                published.notify_one();
            }
            Ok(())
        }));
        let mut requests = fixture.from_controller.observe("request", "script.step");
        let mut replies = fixture.from_worker.hold_bulk("result", "script.step");
        let mut first = request("return {'id': chat_id(), 'number': args['integer']}");
        first.profile = ScriptProfile::Interactive {
            chat_data: None,
            args: Some(ScriptObject::from([
                ("integer".into(), ScriptValue::Number(i64::MAX.into())),
            ])),
        };
        let call = async {
            let reply = fixture.client.step_script(&instance_id, first.clone(), None).await.unwrap();
            assert_eq!(reply, ScriptStepReply::Need { chat_data: None, index: 0, call: ScriptCall::ChatId });
        };
        let interleave = async {
            let request = requests.recv().await.unwrap();
            assert_eq!(request.session.lane, RpcLane::Bulk);
            assert_eq!(request.body["integrationId"].as_str(), Some(""));
            let reply = replies.recv().await.unwrap();
            native.publish(0, AgentRuntimeEvent::Rows {
                rows: vec![assistant_row("streamed while waiting for Bulk")],
            });
            tokio::time::timeout(Duration::from_secs(2), stream_received.notified()).await.unwrap();
            tokio::time::timeout(Duration::from_secs(2), fixture.round_trip()).await.unwrap();
            reply.release();
        };
        tokio::join!(call, interleave);

        first.answers.push(ScriptAnswer {
            index: 0,
            call_digest: ScriptCall::ChatId.digest().unwrap(),
            outcome: ScriptOutcome::Success(ScriptCallResult::ChatId { chat_id: "123".into() }),
        });
        drop(replies);
        let completed = fixture.client.step_script(&instance_id, first, None).await.unwrap();
        assert_eq!(completed, ScriptStepReply::Done {
            result: ScriptReturn::Value(ScriptValue::Object(ScriptObject::from([
                ("id".into(), ScriptValue::String("123".into())),
                ("number".into(), ScriptValue::Number(i64::MAX.into())),
            ]))),
            chat_data: None,
        });
        assert_eq!(requests.recv().await.unwrap().session.lane, RpcLane::Bulk);
        assert!(requests.try_recv().is_err());
    }).await;
}
}

remote_fault_test! {
async fn nullable_snippet_fields_survive_replay_before_an_update() {
    in_both_directions(async |fixture| {
        let instance = fixture.client.get_info(None).await.unwrap().instance_id;
        let mut script = request("return update_snippet('review', 'new', expected_revision=get_snippet('review')['revision'])");
        let reply = fixture.client.step_script(&instance, script.clone(), None).await.unwrap();
        let ScriptStepReply::Need { index: 0, call, .. } = reply else { panic!("{reply:?}") };
        assert_eq!(call, ScriptCall::GetSnippet { reference: "review".into() });
        script.answers.push(ScriptAnswer {
            index: 0,
            call_digest: call.digest().unwrap(),
            outcome: ScriptOutcome::Success(serde_json::from_value(json!({
                "kind":"get_snippet","entry":{
                    "kind":"script","id":"id","title":"Review","revision":"before","alias":"review",
                    "content":"source","groups":{},"default_arguments":null,"error":null,
                    "automatic":true,"built_in":false
                }
            })).unwrap()),
        });
        let reply = fixture.client.step_script(&instance, script, None).await.unwrap();
        let ScriptStepReply::Need { index: 1, call, .. } = reply else { panic!("{reply:?}") };
        assert_eq!(call, ScriptCall::UpdateSnippet {
            reference: "review".into(),
            content: "new".into(),
            expected_revision: "before".into(),
        });
    }).await;
}
}

remote_fault_test! {
async fn library_runtime_failure_beyond_the_snippet_survives_the_bulk_round_trip() {
    in_both_directions(async |fixture| {
        let instance_id = fixture.client.get_info(None).await.unwrap().instance_id;
        let id = "11111111-1111-4111-8111-111111111111";
        let source = include_str!("../../../garcon-stores/src/preambles/garcon-manager.py");
        let library = garcon_contract::script_library::parse_library(source).unwrap();
        let line = source.lines().position(|line| line.contains("options = read_profile(")).unwrap() as u32 + 1;
        let mut script = request("return add_member('review', 'check', profile=5)");
        script.profile = ScriptProfile::Interactive {
            chat_data: Some(ScriptObject::new()),
            args: None,
        };
        script.libraries.push(library.select(id, "default").unwrap());
        let reply = fixture.client.step_script(&instance_id, script, None).await.unwrap();
        let ScriptStepReply::Failed {
            code: ScriptErrorCode::Runtime,
            line: Some(reported),
            library_id: Some(library_id),
            message,
            ..
        } = reply else {
            panic!("{reply:?}");
        };
        assert_eq!(library_id, id);
        assert_eq!(reported, line);
        assert!(message.contains(&format!("{id}.py:{line}:")), "{message}");
    }).await;
}
}

remote_fault_test! {
async fn selection_above_128_kib_crosses_bulk_over_several_host_calls() {
    use garcon_contract::script_library::ScriptLibrary;

    in_both_directions(async |fixture| {
        let instance_id = fixture.client.get_info(None).await.unwrap().instance_id;
        let make_library = |id: &str, name: &str, label: &str| {
            let header = format!(
                "def {name}(n):\n    cid = chat_id()\n    return '{label}-' + str(n) + '-' + cid\nTEXT = \"\"\"\n"
            );
            let filler = format!("{}\n", "\"a\" ".repeat(400)).repeat(155);
            ScriptLibrary {
                data_unavailable: false,
            data: None,
                id: id.into(),
                group: "default".into(),
                source: format!("{header}{filler}\"\"\"\n"),
                exports: vec![name.into()],
            }
        };
        let mut script = request("return [probe_a(1), probe_b(2)]");
        script.libraries = vec![
            make_library("role_a", "probe_a", "a"),
            make_library("role_b", "probe_b", "b"),
        ];
        let selected_bytes: usize = script.libraries.iter().map(|lib| lib.source.len()).sum();
        assert!(selected_bytes > 128 << 10);
        let inner_json_bytes = serde_json::to_vec(&script).unwrap().len();
        assert!(inner_json_bytes > 512 << 10, "{inner_json_bytes}");

        let mut requests = fixture.from_controller.observe("request", "script.step");
        for round in 0..2u32 {
            let reply = fixture
                .client
                .step_script(&instance_id, script.clone(), None)
                .await
                .unwrap();
            assert_eq!(
                reply,
                ScriptStepReply::Need { chat_data: None,
                    index: round,
                    call: ScriptCall::ChatId,
                }
            );
            let sent = requests.recv().await.unwrap();
            assert_eq!(sent.session.lane, RpcLane::Bulk);
            assert!(sent.encoded_len() > 1 << 20, "{}", sent.encoded_len());
            script.answers.push(ScriptAnswer {
                index: round,
                call_digest: ScriptCall::ChatId.digest().unwrap(),
                outcome: ScriptOutcome::Success(ScriptCallResult::ChatId {
                    chat_id: format!("chat-{round}"),
                }),
            });
        }
        let reply = fixture.client.step_script(&instance_id, script, None).await.unwrap();
        assert_eq!(
            reply,
            ScriptStepReply::Done {
                result: ScriptReturn::Value(ScriptValue::Array(vec![
                    ScriptValue::String("a-1-chat-0".into()),
                    ScriptValue::String("b-2-chat-1".into()),
                ])),
                chat_data: None,
            }
        );
        let sent = requests.recv().await.unwrap();
        assert_eq!(sent.session.lane, RpcLane::Bulk);
        assert!(sent.encoded_len() > 1 << 20);
        assert!(requests.try_recv().is_err());
    })
    .await;
}
}

remote_fault_test! {
async fn script_bulk_loss_does_not_replay_or_interrupt_primary() {
    in_both_directions(async |fixture| {
        let info = fixture.client.get_info(None).await.unwrap();
        assert!(info.services.script_evaluation);
        let instance_id = info.instance_id;
        let primary = fixture.controller.current().unwrap();
        let mut requests = fixture.from_controller.observe("request", "script.step");
        let mut replies = fixture.from_worker.hold_bulk("result", "script.step");
        let call = fixture.client.step_script(&instance_id, request("return 7"), None);
        let loss = async {
            let sent = requests.recv().await.unwrap();
            assert_eq!(sent.session.lane, RpcLane::Bulk);
            let _old_reply = replies.recv().await.unwrap();
            fixture.controller.bulk().unwrap().close(None);
            assert_eq!(fixture.client.availability(), ExecutorAvailability::Ready);
            fixture.round_trip().await;
        };
        let (failed, ()) = tokio::join!(call, loss);
        let error = failed.unwrap_err();
        assert_eq!(as_agent_call_error(error.as_ref()).unwrap().outcome, AgentDeliveryOutcome::Unknown);
        assert_eq!(as_agent_integration_error(error.as_ref()).unwrap().code.as_str(), "OUTCOME_UNKNOWN");
        drop(replies);
        fixture.ready_after(None).await;
        fixture.round_trip().await;
        assert_eq!(fixture.controller.current().unwrap().id, primary.id);
        assert!(requests.try_recv().is_err(), "a sent step was replayed");
        let next = fixture.client.step_script(&instance_id, request("return False"), None).await.unwrap();
        assert_eq!(next, ScriptStepReply::Done {
            result: ScriptReturn::Value(ScriptValue::Bool(false)), chat_data: None,
        });
    }).await;
}
}

remote_fault_test! {
async fn script_rejects_forged_replies_without_disturbing_other_calls() {
    in_both_directions(async |fixture| {
        let info = fixture.client.get_info(None).await.unwrap();
        assert!(info.services.script_evaluation);
        let instance_id = info.instance_id;
        let mut replies = fixture.from_worker.hold_bulk("result", "script.step");
        for value in [
            json!(r#"{"kind":"need","index":1,"call":{"kind":"chat_id"}}"#),
            json!(r#"{"kind":"emitted","items":[]}"#),
            json!(r#"{"kind":"need","index":0,"call":{"kind":"chat_id","origin":"forged"}}"#),
            json!(" ".repeat(SCRIPT_MAX_STEP_BYTES + 1)),
        ] {
            let call = fixture.client.step_script(&instance_id, request("return 1"), None);
            let corrupt = async {
                replies.recv().await.unwrap().release_edited(|frame| frame["value"] = value);
            };
            let (failed, ()) = tokio::join!(call, corrupt);
            let error = failed.unwrap_err();
            assert_eq!(error.to_string(), "Invalid script step reply");
            assert_eq!(as_agent_call_error(error.as_ref()).unwrap().outcome, AgentDeliveryOutcome::Unknown);
        }
        drop(replies);
        fixture.round_trip().await;
        assert!(matches!(
            fixture.client.step_script(&instance_id, request("return 1"), None).await.unwrap(),
            ScriptStepReply::Done { .. }
        ));
    }).await;
}
}

remote_fault_test! {
async fn cancellation_drops_the_step_even_when_a_reply_is_in_flight() {
    in_both_directions(async |fixture| {
        let info = fixture.client.get_info(None).await.unwrap();
        assert!(info.services.script_evaluation);
        let instance_id = info.instance_id;
        let signal = CancellationToken::new();
        let mut replies = fixture.from_worker.hold_bulk("result", "script.step");
        let call = fixture.client.step_script(&instance_id, request("return 1"), Some(ExecutorCallOptions {
            signal: Some(signal.clone()),
            ..Default::default()
        }));
        let cancel = async {
            let reply = replies.recv().await.unwrap();
            signal.cancel();
            reply.release();
        };
        assert!(tokio::join!(call, cancel).0.is_err());
        fixture.round_trip().await;
    }).await;
}
}

remote_fault_test! {
async fn a_held_script_step_reports_the_transport_timeout() {
    in_both_directions(async |fixture| {
        let instance_id = fixture.client.get_info(None).await.unwrap().instance_id;
        let primary = fixture.controller.current().unwrap();
        let replies = fixture.from_worker.hold_bulk("result", "script.step");
        let error = fixture.client.step_script(&instance_id, request("return 1"), Some(ExecutorCallOptions {
            timeout_ms: Some(1_000.0),
            ..Default::default()
        })).await.unwrap_err();
        assert_eq!(as_agent_integration_error(error.as_ref()).unwrap().code.as_str(), "TIMEOUT");
        assert_eq!(fixture.controller.current().unwrap().id, primary.id);
        drop(replies);
        fixture.round_trip().await;
    }).await;
}
}

remote_fault_test! {
async fn waiting_for_bulk_cannot_move_a_step_to_a_replacement_parent() {
    in_both_directions(async |fixture| {
        let info = fixture.client.get_info(None).await.unwrap();
        assert!(info.services.script_evaluation);
        let instance_id = info.instance_id;
        let old = fixture.controller.current().unwrap();
        let mut negotiation = fixture.from_controller.hold_bulk("request", "calls.reconcile");
        fixture.controller.bulk().unwrap().close(None);
        let held = negotiation.recv().await.unwrap();
        let mut requests = fixture.from_controller.observe("request", "script.step");
        let mut step = Box::pin(fixture.client.step_script(&instance_id, request("return 3"), None));
        assert!(futures::poll!(&mut step).is_pending());
        old.close(None);
        drop(held);
        let replacement = negotiation.recv().await.unwrap();
        assert_ne!(replacement.session.primary_session_id, old.id);
        replacement.release();
        fixture.ready_after(Some(&old.id)).await;
        let error = step.await.unwrap_err();
        assert_eq!(as_agent_call_error(error.as_ref()).unwrap().outcome, AgentDeliveryOutcome::NotDispatched);
        assert!(requests.try_recv().is_err(), "a step crossed the captured primary generation");
    }).await;
}
}

remote_fault_test! {
async fn script_step_pinned_before_worker_restart_never_reaches_replacement() {
    in_both_directions_with_restarts(|_, _| (), async |fixture, ()| {
        let old = fixture.controller.current().unwrap();
        let pinned = fixture.client.get_info(None).await.unwrap().instance_id;
        let mut requests = fixture.from_controller.observe("request", "script.step");
        fixture.stop_worker_for_restart().await;
        let replacement = fixture.start_replacement_worker(|_, _| {}).await;
        fixture.ready_after(Some(&old.id)).await;
        let current = fixture.client.get_info(None).await.unwrap().instance_id;
        assert_ne!(pinned, current);

        let error = fixture.client.step_script(&pinned, request("return 17"), None).await.unwrap_err();
        assert_eq!(as_agent_call_error(error.as_ref()).unwrap().outcome, AgentDeliveryOutcome::NotDispatched);
        assert!(requests.try_recv().is_err(), "the replacement received the stale step");
        assert_eq!(
            fixture.client.step_script(&current, request("return 23"), None).await.unwrap(),
            ScriptStepReply::Done {
                result: ScriptReturn::Value(ScriptValue::Number(23.into())),
                chat_data: None,
            },
        );
        assert_eq!(requests.recv().await.unwrap().session.lane, RpcLane::Bulk);
        assert!(requests.try_recv().is_err());
        replacement.dispose().await;
    }).await;
}
}
