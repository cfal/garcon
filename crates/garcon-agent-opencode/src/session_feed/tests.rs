use super::*;
use crate::sse_events::unwrap_global_event;

fn send(feed: &SessionFeed, seq: u64, kind: &str, mut data: Value) -> Option<Value> {
    data["sessionID"] = json!("ses_test");
    let frame = json!({"id":format!("evt_{seq}"),"created":1234,"type":format!("session.{kind}"),"data":data,"durable":{"aggregateID":"ses_test","seq":seq}});
    feed.project(garcon_js::json::parse(&frame.to_string()).unwrap())
        .unwrap()
}

fn begin(feed: &Rc<SessionFeed>) -> Submission {
    let submission = feed
        .register("ses_test", "msg_in", "prt_in", false, None)
        .unwrap();
    send(
        feed,
        1,
        "inbox.enqueued",
        json!({"inboxID":"msg_in","item":{"type":"user"}}),
    );
    send(feed, 2, "execution.started", json!({}));
    let delivery = send(feed, 4, "inbox.delivered", json!({"inboxID":"msg_in"})).unwrap();
    assert_eq!(delivery["payload"]["properties"]["part"]["id"], "prt_in");
    send(
        feed,
        5,
        "step.started",
        json!({"assistantMessageID":"msg_answer"}),
    );
    submission
}

#[tokio::test]
async fn correlates_delivery_before_http_ack_and_only_finishes_at_execution_terminal() {
    let feed = Rc::new(SessionFeed::default());
    let mut turn = begin(&feed);
    let data = json!({"assistantMessageID":"msg_answer","ordinal":0,"text":"answer"});
    let event = send(&feed, 6, "text.ended", data.clone()).unwrap();
    assert_eq!(
        event["payload"]["properties"]["part"]["id"],
        "msg_answer/text/0"
    );
    assert!(send(&feed, 6, "text.ended", data).is_none());
    send(
        &feed,
        7,
        "step.ended",
        json!({"assistantMessageID":"msg_answer","finish":"stop"}),
    );
    assert!(matches!(
        turn.terminal.try_recv(),
        Err(oneshot::error::TryRecvError::Empty)
    ));
    send(&feed, 8, "execution.succeeded", json!({}));
    let result = turn.wait(&AbortSignal::new()).await.unwrap();
    assert_eq!(result["data"]["parts"][0]["text"], "answer");
    assert!(feed.0.borrow().is_empty());
}

#[tokio::test]
async fn fails_closed_on_foreign_input_or_assistant_without_disclosing_content() {
    for (kind, data) in [
        (
            "inbox.enqueued",
            json!({"inboxID":"msg_other","item":{"type":"user","payload":{"text":"private"}}}),
        ),
        ("inbox.delivered", json!({"inboxID":"msg_other"})),
        (
            "text.ended",
            json!({"assistantMessageID":"msg_other","text":"private","ordinal":0}),
        ),
        (
            "compaction.started",
            json!({"reason":"manual","inputID":"msg_unknown"}),
        ),
    ] {
        let feed = Rc::new(SessionFeed::default());
        let turn = begin(&feed);
        assert!(send(&feed, 6, kind, data).is_none());
        assert!(send(&feed, 7, "execution.succeeded", json!({})).is_none());
        assert_eq!(
            turn.wait(&AbortSignal::new())
                .await
                .unwrap_err()
                .to_string(),
            invalid().to_string()
        );
    }
}

#[tokio::test]
async fn a_child_report_keeps_the_captured_parent_open_until_its_next_execution() {
    let feed = Rc::new(SessionFeed::default());
    let mut turn = begin(&feed);
    let assistant = "msg_answer";
    send(
        &feed,
        6,
        "tool.input.started",
        json!({"assistantMessageID":assistant,"id":"call","name":"subagent"}),
    );
    send(
        &feed,
        7,
        "tool.called",
        json!({"assistantMessageID":assistant,"id":"call","input":{"agent":"general"}}),
    );
    feed.project(json!({"id":"evt_child","type":"session.created","data":{"sessionID":"ses_child","parentID":"ses_test"}})).unwrap();
    send(
        &feed,
        8,
        "tool.success",
        json!({"assistantMessageID":assistant,"id":"call","metadata":{"sessionID":"ses_child"}}),
    );
    send(&feed, 9, "execution.succeeded", json!({}));
    assert!(matches!(
        turn.terminal.try_recv(),
        Err(oneshot::error::TryRecvError::Empty)
    ));
    send(
        &feed,
        10,
        "inbox.enqueued",
        json!({"inboxID":"msg_report","item":{"type":"synthetic","payload":{"metadata":{"source":"subagent","childID":"ses_child"}}}}),
    );
    send(&feed, 11, "execution.started", json!({}));
    send(
        &feed,
        12,
        "inbox.delivered",
        json!({"inboxID":"msg_report"}),
    );
    send(
        &feed,
        13,
        "step.started",
        json!({"assistantMessageID":"msg_followup"}),
    );
    send(&feed, 14, "execution.succeeded", json!({}));
    let result = turn.wait(&AbortSignal::new()).await.unwrap();
    assert_eq!(result["data"]["info"]["id"], "msg_followup");
}

#[tokio::test]
async fn failed_manual_compaction_cannot_be_overridden_by_execution_success() {
    let feed = Rc::new(SessionFeed::default());
    let turn = feed
        .register("ses_test", "msg_ctrl", "prt_ctrl", true, None)
        .unwrap();
    send(&feed, 1, "execution.started", json!({}));
    send(&feed, 2, "inbox.delivered", json!({"inboxID":"msg_ctrl"}));
    send(
        &feed,
        3,
        "compaction.started",
        json!({"reason":"manual","inputID":"msg_ctrl"}),
    );
    send(&feed, 4, "compaction.failed", json!({}));
    send(&feed, 5, "execution.succeeded", json!({}));
    assert_eq!(
        turn.wait(&AbortSignal::new())
            .await
            .unwrap_err()
            .to_string(),
        "OpenCode compaction failed"
    );
}

#[test]
fn auto_compaction_uses_the_start_event_as_boundary_without_summary_text() {
    let feed = Rc::new(SessionFeed::default());
    let _turn = begin(&feed);
    send(&feed, 6, "compaction.started", json!({"reason":"auto"}));
    assert!(send(&feed, 7, "compaction.delta", json!({"text":"private"})).is_none());
    let end = send(
        &feed,
        9,
        "compaction.ended",
        json!({"reason":"auto","text":"private"}),
    )
    .unwrap();
    assert_eq!(end["payload"]["properties"]["info"]["id"], "msg_6");
    assert!(!end.to_string().contains("private"));
}

#[test]
fn converts_only_questions_with_matching_positional_field_keys() {
    let mut form = json!({"id":"form","sessionID":"ses_test","metadata":{"kind":"question","tool":{"id":"call","messageID":"msg_answer"}},
        "fields":[{"key":"q0","type":"string","description":"Pick","options":[{"label":"one","value":"one"}]}]});
    for (key, valid) in [("q0", true), ("q1", false)] {
        form["fields"][0]["key"] = json!(key);
        let event = decision(
            "evt_form",
            "form.created",
            &json!({"form":form}),
            "ses_test",
        )
        .unwrap();
        let event = unwrap_global_event(&event).unwrap();
        assert_eq!(event.kind, "question.asked");
        assert_eq!(event.property("questions").is_array(), valid);
        assert_eq!(event.property("id"), "form");
    }
    form["metadata"]["kind"] = json!("secret");
    assert!(decision("evt", "form.created", &json!({"form":form}), "ses_test").is_none());
}

#[test]
fn rejects_dispatch_after_foreign_delivery_during_preparation() {
    let feed = Rc::new(SessionFeed::default());
    let _turn = feed
        .register("ses_test", "msg_in", "prt_in", false, None)
        .unwrap();
    feed.check_dispatch("ses_test", "msg_in").unwrap();
    send(&feed, 1, "execution.started", json!({}));
    send(
        &feed,
        2,
        "inbox.delivered",
        json!({"inboxID":"msg_fork_notice_ses_test"}),
    );
    assert!(feed.check_dispatch("ses_test", "msg_in").is_err());
}

#[test]
fn only_confirmed_child_cancellation_ends_the_wait_for_a_report() {
    for (output, cancelled) in [
        ("Cancelled ses_child.", true),
        ("ses_child had already finished.", false),
        ("Cancelled ses_other.", false),
    ] {
        let feed = Rc::new(SessionFeed::default());
        let mut turn = begin(&feed);
        let assistant = "msg_answer";
        feed.0
            .borrow_mut()
            .get_mut("ses_test")
            .unwrap()
            .reports
            .insert("ses_child".into());
        send(
            &feed,
            6,
            "tool.input.started",
            json!({"assistantMessageID":assistant,"id":"call","name":"cancel"}),
        );
        send(
            &feed,
            7,
            "tool.called",
            json!({"assistantMessageID":assistant,"id":"call","input":{"ids":["ses_child"]}}),
        );
        send(
            &feed,
            8,
            "tool.success",
            json!({"assistantMessageID":assistant,"id":"call","content":[{"type":"text","text":output}]}),
        );
        send(&feed, 9, "execution.succeeded", json!({}));
        assert_eq!(matches!(turn.terminal.try_recv(), Ok(Ok(_))), cancelled);
    }
}

#[test]
fn an_assistant_step_consumes_only_delivered_steers_regardless_of_uuid_order() {
    use crate::turn_events::{create_open_code_turn_context, open_code_event_belongs_to_turn};
    use garcon_agents_common::execution::runtime_events::AgentRuntimeOperation;
    let feed = Rc::new(SessionFeed::default());
    let _submission = begin(&feed);
    let turn = create_open_code_turn_context(
        AgentRuntimeOperation {
            run_id: "run".into(),
            publish: Rc::new(|_| {}),
        },
        false,
        &|| "part".into(),
    );
    turn.borrow_mut().provider_message_id = Some("msg_in".into());
    for (index, id) in ["msg_z", "msg_b", "msg_a"].into_iter().enumerate() {
        feed.steer("ses_test", id, &format!("prt_{index}")).unwrap();
        send(
            &feed,
            6 + index as u64,
            "inbox.enqueued",
            json!({"inboxID":id,"item":{"type":"user"}}),
        );
        turn.borrow_mut()
            .provider_continuation_message_ids
            .insert(id.into());
        turn.borrow_mut()
            .pending_steering_message_ids
            .insert(id.into());
    }
    send(&feed, 9, "inbox.delivered", json!({"inboxID":"msg_z"}));
    send(&feed, 10, "inbox.delivered", json!({"inboxID":"msg_b"}));
    let step = send(
        &feed,
        11,
        "step.started",
        json!({"assistantMessageID":"msg_next"}),
    )
    .unwrap();
    let event = unwrap_global_event(&step).unwrap();
    assert!(open_code_event_belongs_to_turn(&turn, &event, &|_, _| {}));
    assert!(
        turn.borrow()
            .pending_steering_message_ids
            .iter()
            .eq(["msg_a"])
    );
}
