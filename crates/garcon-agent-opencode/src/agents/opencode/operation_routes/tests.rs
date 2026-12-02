use garcon_agents_common::execution::runtime_events::{
    AgentRuntimeOperation, AgentRuntimePublisher,
};
use garcon_js::json::Opaque;
use serde_json::json;

use super::*;
use crate::agents::opencode::turn_events::create_open_code_turn_context;

struct RejectWarnings;

impl AgentLogger for RejectWarnings {
    fn debug(&self, _: &str, _: Option<&IndexMap<String, Opaque>>) {}
    fn info(&self, _: &str, _: Option<&IndexMap<String, Opaque>>) {}
    fn warn(&self, message: &str, _: Option<&IndexMap<String, Opaque>>) {
        panic!("unexpected route warning: {message}");
    }
    fn error(&self, message: &str, _: Option<&IndexMap<String, Opaque>>) {
        panic!("unexpected route error: {message}");
    }
}

fn event(kind: &str, properties: Value) -> SseEvent {
    SseEvent {
        id: None,
        kind: kind.to_owned(),
        properties: properties.as_object().cloned(),
    }
}

fn register(
    routes: &OpenCodeOperationRoutes,
    session: &str,
    chat: &str,
    run: &str,
    publish: AgentRuntimePublisher,
    supersedes: bool,
) -> Route {
    let turn = create_open_code_turn_context(
        AgentRuntimeOperation {
            run_id: run.to_owned(),
            publish,
        },
        false,
        &|| format!("prt_{run}"),
    );
    routes
        .register(
            session,
            chat,
            turn,
            supersedes,
            PermissionMode::Default,
            None,
        )
        .unwrap()
}

#[test]
fn tlv5_l07_10_test_07_repeated_retirement_returns_every_opencode_route_index_to_baseline() {
    let routes = OpenCodeOperationRoutes::new(Rc::new(RejectWarnings));
    let peer_publisher: AgentRuntimePublisher = Rc::new(|_| {});
    let peer_callback = Rc::downgrade(&peer_publisher);
    let peer = register(
        &routes,
        "peer-session",
        "peer-chat",
        "peer",
        peer_publisher,
        false,
    );
    assert!(routes.activate_from_response(&peer, "peer-message"));
    let peer_output = event("message.part.updated", json!({"messageID": "peer-message"}));
    let index_sizes = || {
        [
            routes.by_part.borrow().len(),
            routes.by_message.borrow().len(),
            routes.by_turn.borrow().len(),
            routes.by_task_child_session.borrow().len(),
            routes.latest_bound_ordinal_by_session.borrow().len(),
        ]
    };
    let baseline = [1, 1, 1, 0, 1];
    assert_eq!(index_sizes(), baseline);

    for cycle in 0..24 {
        let session = format!("released-session-{cycle}");
        let child = format!("child-{cycle}");
        let descendant = format!("descendant-{cycle}");
        let publish: AgentRuntimePublisher = Rc::new(|_| {});
        let callback = Rc::downgrade(&publish);
        let route = register(&routes, &session, "released-chat", "turn", publish, false);
        assert!(routes.activate_from_response(&route, "user-message"));
        assert!(routes.bind_part(&route.turn, "steering-part"));
        assert!(matches!(
            routes.adopt_compaction_part(&route.turn, &event("message.part.updated", json!({
                "part": {"id": "compaction-part", "messageID": "compaction-message", "type": "compaction", "auto": true},
            }))),
            OpenCodeCompactionPartAdoption::Adopted { .. }
        ));
        assert!(routes.bind_task_child_session(&route, &event("message.part.updated", json!({
            "part": {"type": "tool", "tool": "task", "state": {"metadata": {"sessionId": child}}},
        }))));
        assert!(Rc::ptr_eq(
            &routes
                .bind_task_descendant_session(&event(
                    "session.created",
                    json!({
                        "sessionID": descendant, "info": {"id": descendant, "parentID": child},
                    })
                ))
                .unwrap(),
            &route
        ));
        assert_eq!(index_sizes(), [4, 3, 2, 2, 2]);

        match cycle % 3 {
            0 => routes.retire_turn(&route.turn),
            1 => routes.retire_session("released-chat", &session),
            _ => {
                let replacement = register(
                    &routes,
                    &session,
                    "released-chat",
                    "replacement",
                    Rc::new(|_| {}),
                    true,
                );
                assert!(routes.activate_from_response(&replacement, "replacement-message"));
                assert!(routes.is_registered(&replacement));
                assert!(route.request_abort_controller.aborted());
                routes.retire_session("released-chat", &session);
                assert!(replacement.request_abort_controller.aborted());
            }
        }
        assert!(!routes.is_registered(&route));
        assert!(route.request_abort_controller.aborted());
        drop(route);
        assert_eq!(
            index_sizes(),
            baseline,
            "route indices retained after cycle {cycle}"
        );
        assert!(
            callback.upgrade().is_none(),
            "publisher retained after cycle {cycle}"
        );
        assert!(Rc::ptr_eq(
            &routes.resolve_named("peer-session", &peer_output).unwrap(),
            &peer
        ));
        assert!(!peer.request_abort_controller.aborted());
        assert!(peer_callback.upgrade().is_some());
    }

    routes.clear();
    assert!(peer.request_abort_controller.aborted());
    drop(peer);
    assert!(peer_callback.upgrade().is_none());
    assert_eq!(index_sizes(), [0; 5]);
}
