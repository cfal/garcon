use super::*;
use crate::sse_events::unwrap_global_event;

fn send(feed: &SessionFeed, seq: u64, kind: &str, mut data: Value) -> Option<Value> {
    data["sessionID"] = json!("ses_test");
    let frame = json!({"id":format!("evt_{seq}"),"created":1234,"type":format!("session.{kind}"),"data":data,"durable":{"aggregateID":"ses_test","seq":seq}});
    feed.project(garcon_js::json::parse(&frame.to_string()).unwrap())
        .unwrap()
        .pop()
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
    let _steer = feed.steer("ses_test", "msg_steer", "prt_steer").unwrap();
    feed.check_dispatch("ses_test", "msg_steer").unwrap();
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
    send(&feed, 12, "inbox.delivered", json!({"inboxID":"msg_steer"}));
    send(
        &feed,
        13,
        "inbox.delivered",
        json!({"inboxID":"msg_report"}),
    );
    send(
        &feed,
        14,
        "step.started",
        json!({"assistantMessageID":"msg_followup"}),
    );
    send(&feed, 15, "execution.succeeded", json!({}));
    let result = turn.wait(&AbortSignal::new()).await.unwrap();
    assert_eq!(result["data"]["info"]["id"], "msg_followup");
    assert_eq!(result["data"]["info"]["parentID"], "msg_steer");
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
    let unsupported = decision("evt", "form.created", &json!({"form":form}), "ses_test").unwrap();
    let props = &unsupported["payload"]["properties"];
    assert_eq!(props["id"], "form");
    assert!(props["questions"].is_null());
    assert!(!unsupported.to_string().contains("Pick"));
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
            .background
            .jobs
            .insert(
                "ses_child".into(),
                Job {
                    id: "ses_child".into(),
                    parent: "ses_test".into(),
                    source: "subagent".into(),
                },
            );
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

#[tokio::test]
async fn cancelling_the_undelivered_prompt_releases_the_turn_and_pending_stop() {
    let feed = Rc::new(SessionFeed::default());
    let mut turn = feed
        .register("ses_test", "msg_in", "prt_in", false, None)
        .unwrap();
    send(
        &feed,
        1,
        "inbox.enqueued",
        json!({"inboxID":"msg_in","item":{"type":"user"}}),
    );
    let signal = AbortSignal::new();
    let mut stop = std::pin::pin!(feed.interrupt_target("ses_test", "prt_in", &signal));
    assert!(futures::poll!(&mut stop).is_pending());
    send(&feed, 2, "inbox.cancelled", json!({"inboxID":"msg_in"}));
    assert!(matches!(turn.terminal.try_recv(), Ok(Err(_))));
    assert!(stop.await.is_err());
}

#[test]
fn stored_part_ids_match_each_live_stream_across_mixed_content() {
    let feed = Rc::new(SessionFeed::default());
    let _turn = begin(&feed);
    let mut content =
        vec![json!({"type":"tool","id":"tool","name":"shell","state":{"status":"completed"}})];
    let mut ids = vec![json!("msg_answer/tool/tool")];
    for (kind, ordinal) in [("reasoning", 0), ("text", 0), ("text", 1), ("reasoning", 1)] {
        let event = send(
            &feed,
            6 + content.len() as u64,
            &format!("{kind}.ended"),
            json!({"assistantMessageID":"msg_answer","ordinal":ordinal,"text":"content"}),
        )
        .unwrap();
        ids.push(event["payload"]["properties"]["part"]["id"].clone());
        content.push(json!({"type":kind,"text":"content"}));
    }
    let message =
        stored_message(&json!({"type":"assistant","id":"msg_answer","content":content})).unwrap();
    assert_eq!(
        message["parts"]
            .as_array()
            .unwrap()
            .iter()
            .map(|part| &part["id"])
            .collect::<Vec<_>>(),
        ids.iter().collect::<Vec<_>>()
    );
}

#[test]
fn a_failed_subagent_call_with_progress_does_not_owe_a_report() {
    let feed = Rc::new(SessionFeed::default());
    let mut turn = begin(&feed);
    send(
        &feed,
        6,
        "tool.input.started",
        json!({"assistantMessageID":"msg_answer","id":"call","name":"subagent"}),
    );
    feed.project(json!({"id":"evt_child","type":"session.created","data":{"sessionID":"ses_child","parentID":"ses_test"}})).unwrap();
    send(
        &feed,
        7,
        "tool.failed",
        json!({"assistantMessageID":"msg_answer","id":"call","metadata":{"sessionID":"ses_child"},"error":{"message":"Failed to prompt subagent"}}),
    );
    send(&feed, 8, "execution.succeeded", json!({}));
    assert!(turn.terminal.try_recv().unwrap().is_ok());
}

#[test]
fn form_settlement_routes_only_identity_and_discards_external_answers() {
    let feed = Rc::new(SessionFeed::default());
    let _turn = begin(&feed);
    for kind in ["form.replied", "form.cancelled"] {
        let event=feed.project(json!({"id":"evt_settled","type":kind,"data":{"id":"form","sessionID":"ses_test","answer":{"q0":"private"}}})).unwrap().pop().unwrap();
        assert_eq!(
            event["payload"]["properties"],
            json!({"id":"form","sessionID":"ses_test"})
        );
    }
}

#[tokio::test]
async fn automatic_compaction_failure_waits_for_execution_to_settle() {
    let feed = Rc::new(SessionFeed::default());
    let mut turn = begin(&feed);
    send(&feed, 6, "compaction.started", json!({"reason":"auto"}));
    send(
        &feed,
        7,
        "compaction.failed",
        json!({"reason":"auto","error":{"type":"compaction.failed"}}),
    );
    assert!(matches!(
        turn.terminal.try_recv(),
        Err(oneshot::error::TryRecvError::Empty)
    ));
    send(
        &feed,
        8,
        "execution.failed",
        json!({"error":{"type":"compaction.failed"}}),
    );
    let result = turn.wait(&AbortSignal::new()).await.unwrap();
    assert_eq!(
        result["data"]["info"]["error"]["data"]["message"],
        "OpenCode compaction failed"
    );
}

#[tokio::test]
async fn a_woken_parent_requires_the_owned_child_report_before_interrupt() {
    for child in ["ses_child", "ses_foreign"] {
        let feed = Rc::new(SessionFeed::default());
        let _submission = begin(&feed);
        feed.0
            .borrow_mut()
            .get_mut("ses_test")
            .unwrap()
            .background
            .jobs
            .insert(
                "ses_child".into(),
                Job {
                    id: "ses_child".into(),
                    parent: "ses_test".into(),
                    source: "subagent".into(),
                },
            );
        send(&feed, 6, "execution.succeeded", json!({}));
        let signal = AbortSignal::new();
        let input = feed
            .interrupt_target("ses_test", "prt_in", &signal)
            .await
            .unwrap();
        let mut stop = feed.begin_interrupt("ses_test", input).unwrap();
        let wait = feed.await_parent_delivery("ses_test", &stop, &signal);
        let mut delivery = Box::pin(wait);
        assert!(futures::poll!(&mut delivery).is_pending());
        send(
            &feed,
            7,
            "inbox.enqueued",
            json!({"inboxID":"msg_report","item":{"type":"synthetic","payload":{"metadata":{"source":"subagent","childID":child}}}}),
        );
        send(&feed, 8, "execution.started", json!({}));
        if child == "ses_child" {
            assert!(futures::poll!(&mut delivery).is_pending());
        }
        send(&feed, 9, "inbox.delivered", json!({"inboxID":"msg_report"}));
        assert_eq!(delivery.await.is_ok(), child == "ses_child");
        assert_eq!(
            matches!(
                feed.stop_action("ses_test", &mut stop, Some(true)),
                Ok(StopAction::Interrupt(_))
            ),
            child == "ses_child"
        );
    }
}

#[tokio::test]
async fn stopping_fences_new_steers_and_drains_only_the_ones_that_entered_dispatch()
-> ExecutorResult<()> {
    let feed = Rc::new(SessionFeed::default());
    let _submission = begin(&feed);
    let sending = feed.steer("ses_test", "msg_steer", "prt_steer").unwrap();
    feed.check_dispatch("ses_test", "msg_steer").unwrap();
    let mut stop = feed.begin_interrupt("ses_test", "msg_in".into()).unwrap();
    assert!(feed.steer("ses_test", "msg_late", "prt_late").is_err());
    send(&feed, 6, "execution.interrupted", json!({}));
    let StopAction::CancelInput(input) = feed.stop_action("ses_test", &mut stop, None)? else {
        return Err(invalid());
    };
    assert_eq!(input.id, "msg_steer");
    let dispatch = input.dispatch.as_ref().ok_or_else(invalid)?;
    assert!(!dispatch.is_cancelled());
    drop(sending);
    dispatch.cancelled().await;
    Ok(())
}

fn background_tool(feed: &SessionFeed, seq: u64, name: &str, metadata: Value) {
    let id = format!("call_{name}");
    send(
        feed,
        seq,
        "tool.input.started",
        json!({"assistantMessageID":"msg_answer","name":name,"id":id}),
    );
    send(
        feed,
        seq + 1,
        "tool.called",
        json!({"assistantMessageID":"msg_answer","id":id,"input":{"sessionID":"ses_child"}}),
    );
    send(
        feed,
        seq + 2,
        "tool.success",
        json!({"assistantMessageID":"msg_answer","id":id,"metadata":metadata}),
    );
}

fn notification(metadata: Value) -> Value {
    json!({"inboxID":"msg_report","item":{"type":"synthetic","payload":{"metadata":metadata}}})
}

#[test]
fn shell_notifications_require_the_returned_job_and_shell_identity() {
    for (job, shell, accepted) in [
        ("sh_a", "sh_a", true),
        ("sh_a", "sh_b", false),
        ("sh_b", "sh_a", false),
    ] {
        let feed = Rc::new(SessionFeed::default());
        let mut submission = begin(&feed);
        background_tool(
            &feed,
            6,
            "shell",
            json!({"shellID":"sh_a","status":"running"}),
        );
        send(&feed, 9, "execution.succeeded", json!({}));
        assert!(matches!(
            submission.terminal.try_recv(),
            Err(oneshot::error::TryRecvError::Empty)
        ));
        send(
            &feed,
            10,
            "inbox.enqueued",
            notification(json!({"source":"shell","shellID":shell,"jobID":job})),
        );
        send(&feed, 11, "execution.started", json!({}));
        send(
            &feed,
            12,
            "inbox.delivered",
            json!({"inboxID":"msg_report"}),
        );
        send(&feed, 13, "execution.succeeded", json!({}));
        assert_eq!(submission.terminal.try_recv().unwrap().is_ok(), accepted);
    }
}

#[test]
fn only_an_active_wait_can_consume_a_queued_report_inline() {
    for name in ["wait", "read"] {
        let feed = Rc::new(SessionFeed::default());
        let mut submission = begin(&feed);
        background_tool(&feed, 6, "subagent", json!({"sessionID":"ses_child"}));
        send(
            &feed,
            9,
            "inbox.enqueued",
            notification(json!({"source":"subagent","childID":"ses_child"})),
        );
        send(
            &feed,
            10,
            "tool.input.started",
            json!({"assistantMessageID":"msg_answer","name":name,"id":"call"}),
        );
        send(
            &feed,
            11,
            "tool.called",
            json!({"assistantMessageID":"msg_answer","id":"call","input":{}}),
        );
        send(
            &feed,
            12,
            "inbox.cancelled",
            json!({"inboxID":"msg_report"}),
        );
        send(
            &feed,
            13,
            "tool.success",
            json!({"assistantMessageID":"msg_answer","id":"call","content":[{"type":"text","text":"Job ses_child (completed):\nDone"}]}),
        );
        send(&feed, 14, "execution.succeeded", json!({}));
        assert_eq!(
            submission.terminal.try_recv().unwrap().is_ok(),
            name == "wait"
        );
    }
}

#[test]
fn failed_or_cancelled_grandchildren_do_not_keep_the_parent_open() {
    for outcome in ["failed", "cancelled", "quiet"] {
        let feed = Rc::new(SessionFeed::default());
        let mut submission = begin(&feed);
        running_child(&feed);
        let child_event = |kind: &str, mut data: Value| {
            data["sessionID"] = json!("ses_child");
            data["assistantMessageID"] = json!("msg_answer");
            feed.project(
                json!({"id":format!("evt_{kind}"),"type":format!("session.{kind}"),"data":data}),
            )
            .unwrap();
        };
        feed.project(json!({"id":"evt_new","type":"session.created","data":{"parentID":"ses_child","sessionID":"ses_grandchild"}})).unwrap();
        if outcome != "quiet" {
            child_event("tool.input.started", json!({"id":"call","name":"subagent"}));
            child_event("tool.called", json!({"id":"call","input":{}}));
            child_event(
                if outcome == "failed" {
                    "tool.failed"
                } else {
                    "tool.success"
                },
                json!({"id":"call","metadata":{"sessionID":"ses_grandchild"}}),
            );
        }
        if outcome == "cancelled" {
            child_event("tool.input.started", json!({"id":"cancel","name":"cancel"}));
            child_event(
                "tool.called",
                json!({"id":"cancel","input":{"ids":["ses_grandchild"]}}),
            );
            child_event(
                "tool.success",
                json!({"id":"cancel","content":[{"type":"text","text":"Cancelled ses_grandchild."}]}),
            );
        }
        send(
            &feed,
            9,
            "inbox.enqueued",
            notification(json!({"source":"subagent","childID":"ses_child"})),
        );
        send(
            &feed,
            10,
            "inbox.delivered",
            json!({"inboxID":"msg_report"}),
        );
        send(&feed, 11, "execution.succeeded", json!({}));
        assert!(submission.terminal.try_recv().unwrap().is_ok());
    }
}

#[test]
fn stopping_an_active_parent_rechecks_jobs_and_undelivered_reports_after_interruption() {
    let feed = Rc::new(SessionFeed::default());
    let _submission = begin(&feed);
    background_tool(&feed, 6, "subagent", json!({"sessionID":"ses_child"}));
    let mut stop = feed.begin_interrupt("ses_test", "msg_in".into()).unwrap();
    let mut action = |active| feed.stop_action("ses_test", &mut stop, active).unwrap();
    let StopAction::Interrupt(ended) = action(None) else {
        panic!("active parent must stop before its children");
    };
    background_tool(&feed, 9, "shell", json!({"shellID":"sh_late"}));
    send(
        &feed,
        12,
        "inbox.enqueued",
        notification(json!({"source":"subagent","childID":"ses_child"})),
    );
    send(&feed, 13, "execution.interrupted", json!({}));
    assert!(ended.is_cancelled());
    assert!(
        matches!(action(None),StopAction::CancelInput(input) if input.session=="ses_test" && input.id=="msg_report")
    );
    send(
        &feed,
        14,
        "inbox.cancelled",
        json!({"inboxID":"msg_report"}),
    );
    assert!(matches!(action(None),StopAction::CancelJob(job) if job.id=="sh_late"));
    assert!(matches!(action(None), StopAction::CheckActivity));
    assert!(matches!(action(Some(false)), StopAction::Done));
    assert!(!feed.has_submission("ses_test"));
}

#[test]
fn foreign_execution_start_fences_initial_dispatch() {
    for manual in [false, true] {
        let feed = Rc::new(SessionFeed::default());
        let _submission = feed
            .register("ses_test", "msg_in", "prt_in", manual, None)
            .unwrap();
        send(&feed, 1, "execution.started", json!({}));
        assert!(feed.check_dispatch("ses_test", "msg_in").is_err());
    }
}

#[test]
fn stale_compaction_failures_before_delivery_do_not_belong_to_the_new_turn() {
    let feed = Rc::new(SessionFeed::default());
    let mut submission = feed
        .register("ses_test", "msg_in", "prt_in", false, None)
        .unwrap();
    send(&feed, 1, "execution.started", json!({}));
    assert!(
        send(
            &feed,
            2,
            "compaction.failed",
            json!({"inputID":"msg_old","reason":"manual","error":{"type":"compaction.interrupted"}})
        )
        .is_none()
    );
    assert!(send(&feed, 3, "inbox.delivered", json!({"inboxID":"msg_in"})).is_some());
    send(&feed, 4, "execution.succeeded", json!({}));
    assert!(submission.terminal.try_recv().unwrap().is_ok());
}

#[test]
fn a_stopping_empty_wake_cannot_authorize_interrupt_or_strand_the_waiter() {
    let feed = Rc::new(SessionFeed::default());
    let _submission = begin(&feed);
    background_tool(&feed, 6, "shell", json!({"shellID":"sh_a"}));
    send(&feed, 9, "execution.succeeded", json!({}));
    let mut stop = feed.begin_interrupt("ses_test", "msg_in".into()).unwrap();
    send(&feed, 10, "execution.started", json!({}));
    assert!(matches!(
        feed.stop_action("ses_test", &mut stop, None),
        Ok(StopAction::CancelJob(_))
    ));
    assert!(matches!(
        feed.stop_action("ses_test", &mut stop, Some(true)),
        Ok(StopAction::AwaitDelivery)
    ));
    send(&feed, 11, "execution.succeeded", json!({}));
    assert!(feed.has_submission("ses_test"));
    assert!(matches!(
        feed.stop_action("ses_test", &mut stop, Some(false)),
        Ok(StopAction::Done)
    ));
}

#[test]
fn interrupted_manual_compaction_is_an_abort_without_a_summary() {
    let feed = Rc::new(SessionFeed::default());
    let mut submission = feed
        .register("ses_test", "msg_in", "prt_in", true, None)
        .unwrap();
    send(&feed, 1, "execution.started", json!({}));
    send(&feed, 2, "inbox.delivered", json!({"inboxID":"msg_in"}));
    send(
        &feed,
        3,
        "compaction.started",
        json!({"reason":"manual","inputID":"msg_in"}),
    );
    let _stop = feed.begin_interrupt("ses_test", "msg_in".into()).unwrap();
    send(
        &feed,
        4,
        "compaction.failed",
        json!({"reason":"manual","error":{"type":"aborted"}}),
    );
    send(&feed, 5, "execution.interrupted", json!({}));
    let terminal = submission.terminal.try_recv().unwrap().unwrap();
    assert_eq!(terminal["info"]["error"]["name"], "MessageAbortedError");
    assert_eq!(terminal["info"]["time"]["completed"].as_f64(), Some(1234.0));
    let response = crate::prompt_response::parse_open_code_prompt_response(
        &json!({"data":terminal}),
        "ses_test",
    )
    .unwrap();
    assert!(matches!(
        crate::sse_events::open_code_assistant_terminal(&response.message_event),
        Some(crate::sse_events::OpenCodeAssistantTerminal::Aborted { .. })
    ));
}

#[test]
fn cancelling_a_subtree_retires_only_its_own_pending_reports() {
    for cancelled_event in [true, false] {
        let feed = Rc::new(SessionFeed::default());
        let mut submission = begin(&feed);
        running_child(&feed);
        let child = |kind: &str, mut data: Value| {
            data["sessionID"] = json!("ses_child");
            data["assistantMessageID"] = json!("msg_answer");
            feed.project(
                json!({"id":format!("evt_{kind}"),"type":format!("session.{kind}"),"data":data}),
            )
            .unwrap();
        };
        child("tool.input.started", json!({"id":"shell","name":"shell"}));
        child("tool.called", json!({"id":"shell","input":{}}));
        child(
            "tool.success",
            json!({"id":"shell","metadata":{"shellID":"sh_a"}}),
        );
        child(
            "inbox.enqueued",
            notification(json!({"source":"shell","shellID":"sh_a","jobID":"sh_a"})),
        );
        send(
            &feed,
            9,
            "tool.input.started",
            json!({"assistantMessageID":"msg_answer","name":"cancel","id":"cancel"}),
        );
        send(
            &feed,
            10,
            "tool.called",
            json!({"assistantMessageID":"msg_answer","id":"cancel","input":{"ids":["ses_child"]}}),
        );
        if cancelled_event {
            child("inbox.cancelled", json!({"inboxID":"msg_report"}));
        }
        send(
            &feed,
            11,
            "tool.success",
            json!({"assistantMessageID":"msg_answer","id":"cancel","content":[{"type":"text","text":"Cancelled ses_child."}]}),
        );
        send(&feed, 12, "execution.succeeded", json!({}));
        assert!(submission.terminal.try_recv().unwrap().is_ok());
    }
}

#[test]
fn idle_compaction_waits_for_a_proven_delivery_before_publishing_the_boundary() {
    for id in ["msg_in", "msg_foreign"] {
        let feed = Rc::new(SessionFeed::default());
        let mut submission = feed
            .register("ses_test", "msg_in", "prt_in", false, None)
            .unwrap();
        send(&feed, 1, "execution.started", json!({}));
        assert!(send(&feed, 2, "compaction.started", json!({"reason":"auto"})).is_none());
        assert!(
            send(
                &feed,
                3,
                "compaction.ended",
                json!({"reason":"auto","summary":"private"})
            )
            .is_none()
        );
        let events=feed.project(json!({"id":"evt_4","type":"session.inbox.delivered","data":{"sessionID":"ses_test","inboxID":id}})).unwrap();
        if id == "msg_in" {
            assert_eq!(events.len(), 3);
            assert_eq!(events[0]["payload"]["properties"]["part"]["id"], "prt_in");
            assert_eq!(events[1]["payload"]["properties"]["part"]["id"], "msg_2");
            assert_eq!(events[2]["payload"]["properties"]["info"]["id"], "msg_2");
            assert!(!json!(events).to_string().contains("private"));
        } else {
            assert!(events.is_empty());
            assert!(submission.terminal.try_recv().unwrap().is_err());
        }
    }
}

#[test]
fn stored_attachments_accept_empty_base64_but_require_a_string() {
    let mut message = json!({"type":"user","id":"msg_a","text":"file","files":[{"name":"empty","mime":"text/plain","data":""}]});
    let stored = stored_message(&message).unwrap();
    assert_eq!(stored["parts"][1]["url"], "data:text/plain;base64,");
    message["files"][0]["data"] = Value::Null;
    assert!(stored_message(&message).is_err());
}

fn tool_frame(feed: &SessionFeed, session: &str, kind: &str, mut data: Value) {
    data["sessionID"] = json!(session);
    data["assistantMessageID"] = json!("msg_answer");
    data["id"] = json!("call");
    feed.project(
        json!({"id":format!("evt_{kind}"),"type":format!("session.tool.{kind}"),"data":data}),
    )
    .unwrap();
}

fn start_tool(feed: &SessionFeed, session: &str, name: &str, input: Value) {
    tool_frame(feed, session, "input.started", json!({"name":name}));
    tool_frame(feed, session, "called", json!({"input":input}));
}

#[test]
fn early_background_reports_require_matching_success_before_delivery() {
    for (tool, source, metadata) in [
        ("shell", "shell", json!({"shellID":"job_a"})),
        ("subagent", "subagent", json!({"sessionID":"ses_child"})),
        ("execute", "codemode", json!({"jobID":"job_a"})),
        ("generate_image", "generate_image", json!({"jobID":"job_a"})),
        ("generate_video", "generate_video", json!({"jobID":"job_a"})),
    ] {
        for matches in [true, false] {
            let feed = Rc::new(SessionFeed::default());
            let mut submission = begin(&feed);
            start_tool(&feed, "ses_test", tool, json!({"sessionID":"ses_child"}));
            if matches!(tool, "shell" | "subagent") {
                tool_frame(&feed, "ses_test", "progress", json!({"metadata":metadata}));
            }
            let id = if matches { "job_a" } else { "job_b" };
            send(
                &feed,
                6,
                "inbox.enqueued",
                notification(
                    json!({"source":source,"childID":if matches {"ses_child"}else{"ses_other"},"jobID":id,"shellID":id}),
                ),
            );
            tool_frame(&feed, "ses_test", "success", json!({"metadata":metadata}));
            send(&feed, 7, "execution.succeeded", json!({}));
            if matches {
                assert!(feed.has_submission("ses_test"), "{tool}");
            }
            send(&feed, 8, "execution.started", json!({}));
            send(&feed, 9, "inbox.delivered", json!({"inboxID":"msg_report"}));
            send(&feed, 10, "execution.succeeded", json!({}));
            assert_eq!(
                submission.terminal.try_recv().unwrap().is_ok(),
                matches,
                "{tool}"
            );
        }
    }
}

#[test]
fn progress_alone_never_creates_a_report_obligation() {
    for (name, metadata, outcome) in [
        ("subagent", json!({"sessionID":"ses_child"}), "failed"),
        ("shell", json!({"shellID":"sh_a"}), "success"),
    ] {
        let feed = Rc::new(SessionFeed::default());
        let mut submission = begin(&feed);
        start_tool(&feed, "ses_test", name, json!({"sessionID":"ses_child"}));
        tool_frame(&feed, "ses_test", "progress", json!({"metadata":metadata}));
        tool_frame(
            &feed,
            "ses_test",
            outcome,
            json!({"metadata":{},"error":{"message":"failed"}}),
        );
        send(&feed, 6, "execution.succeeded", json!({}));
        assert!(submission.terminal.try_recv().unwrap().is_ok());
    }
}

#[test]
fn repeated_child_rounds_keep_later_reports_and_coalesce_concurrent_work() {
    for second_report in ["pending", "later", "coalesced"] {
        let feed = Rc::new(SessionFeed::default());
        let mut submission = begin(&feed);
        let report = |seq, id: &str| {
            let mut data = notification(json!({"source":"subagent","childID":"ses_child"}));
            data["inboxID"] = json!(id);
            send(&feed, seq, "inbox.enqueued", data);
        };
        background_tool(&feed, 6, "subagent", json!({"sessionID":"ses_child"}));
        if second_report != "coalesced" {
            report(9, "msg_first");
        }
        background_tool(&feed, 10, "subagent", json!({"sessionID":"ses_child"}));
        if second_report == "pending" {
            report(13, "msg_second");
        }
        if second_report == "coalesced" {
            report(13, "msg_first");
        }
        send(&feed, 14, "inbox.delivered", json!({"inboxID":"msg_first"}));
        send(&feed, 15, "execution.succeeded", json!({}));
        if second_report != "coalesced" {
            assert!(feed.has_submission("ses_test"), "{second_report}");
            assert!(feed.0.borrow()["ses_test"].owns_child("ses_child"));
            if second_report == "later" {
                report(16, "msg_second");
            }
            send(&feed, 17, "execution.started", json!({}));
            send(
                &feed,
                18,
                "inbox.delivered",
                json!({"inboxID":"msg_second"}),
            );
            send(&feed, 19, "execution.succeeded", json!({}));
        }
        assert!(submission.terminal.try_recv().unwrap().is_ok());
    }
}

#[test]
fn child_decisions_carry_the_captured_root_for_progress_and_resumed_descendants() {
    for evidence in ["progress", "success"] {
        let feed = Rc::new(SessionFeed::default());
        let _submission = begin(&feed);
        for (parent, child) in [("ses_test", "ses_child"), ("ses_child", "ses_grand")] {
            start_tool(
                &feed,
                parent,
                "subagent",
                json!({"sessionID":child,"prompt":"task"}),
            );
            tool_frame(
                &feed,
                parent,
                "progress",
                json!({"metadata":{"sessionID":child}}),
            );
            child_input(&feed, child, "msg_child");
            child_step(&feed, child);
            if evidence == "success" {
                tool_frame(
                    &feed,
                    parent,
                    "success",
                    json!({"metadata":{"sessionID":child}}),
                );
            }
            for event in [
                json!({"id":"evt_ask","type":"permission.asked","data":{"id":"req","sessionID":child,"action":"shell"}}),
                json!({"id":"evt_form","type":"form.created","data":{"form":{"sessionID":child,"id":"form","metadata":{"kind":"question"}}}}),
            ] {
                let events = feed.project(event).unwrap();
                assert_eq!(events.len(), 1);
                let decision = unwrap_global_event(&events[0]).unwrap();
                assert_eq!(decision.property("sessionID"), child);
                assert_eq!(
                    decision.property("taskOwner"),
                    &json!({"sessionID":"ses_test","partID":"prt_in"})
                );
            }
        }
    }
}

#[test]
fn only_a_marked_code_mode_worker_routes_decisions_and_it_owes_no_report() {
    let feed = Rc::new(SessionFeed::default());
    let mut submission = begin(&feed);
    start_tool(&feed, "ses_test", "execute", json!({}));
    for (child, expected) in [("ses_foreign", 0), ("ses_worker", 1)] {
        feed.project(json!({"id":"evt_new","type":"session.created","data":{"sessionID":child,"parentID":"ses_test","metadata":{"codemodeAgent":{"childID":"ses_worker","structured":false}}}})).unwrap();
        child_input(&feed, child, "msg_child");
        child_step(&feed, child);
        let decisions=feed.project(json!({"id":"evt_ask","type":"permission.asked","data":{"id":"req","sessionID":child,"action":"shell"}})).unwrap();
        assert_eq!(decisions.len(), expected);
    }
    tool_frame(&feed, "ses_test", "success", json!({"metadata":{}}));
    send(&feed, 6, "execution.succeeded", json!({}));
    assert!(submission.terminal.try_recv().unwrap().is_ok());
}

#[test]
fn a_nested_wake_before_parent_delivery_preserves_the_next_child_report() {
    let feed = Rc::new(SessionFeed::default());
    let mut submission = begin(&feed);
    running_child(&feed);
    start_tool(
        &feed,
        "ses_child",
        "subagent",
        json!({"sessionID":"ses_grand"}),
    );
    tool_frame(
        &feed,
        "ses_child",
        "success",
        json!({"metadata":{"sessionID":"ses_grand"}}),
    );
    send(
        &feed,
        9,
        "inbox.enqueued",
        notification(json!({"source":"subagent","childID":"ses_child"})),
    );
    feed.project(json!({"type":"session.inbox.enqueued","id":"evt_nested","data":{
        "sessionID":"ses_child","inboxID":"msg_nested","item":{"type":"synthetic","payload":{"metadata":{"source":"subagent","childID":"ses_grand"}}}
    }})).unwrap();
    feed.project(json!({"type":"session.inbox.delivered","id":"evt_nested_delivered","data":{"sessionID":"ses_child","inboxID":"msg_nested"}})).unwrap();
    send(
        &feed,
        10,
        "inbox.delivered",
        json!({"inboxID":"msg_report"}),
    );
    send(&feed, 11, "execution.succeeded", json!({}));
    assert!(feed.has_submission("ses_test"));
    let mut next = notification(json!({"source":"subagent","childID":"ses_child"}));
    next["inboxID"] = json!("msg_next");
    send(&feed, 12, "inbox.enqueued", next);
    send(&feed, 13, "execution.started", json!({}));
    send(&feed, 14, "inbox.delivered", json!({"inboxID":"msg_next"}));
    send(&feed, 15, "execution.succeeded", json!({}));
    assert!(submission.terminal.try_recv().unwrap().is_ok());
}

fn worker_created(feed: &SessionFeed) {
    feed.project(json!({"id":"evt_worker","type":"session.created","data":{"parentID":"ses_test","sessionID":"ses_worker","metadata":{"codemodeAgent":{"childID":"ses_worker","structured":false}}}})).unwrap();
}

fn worker_decision(feed: &SessionFeed, session: &str) {
    child_input(feed, session, "msg_worker_input");
    child_step(feed, session);
    let events=feed.project(json!({"type":"permission.asked","id":"evt_decision","data":{"id":"decision","sessionID":session,"action":"shell"}})).unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(
        unwrap_global_event(&events[0])
            .unwrap()
            .property("taskOwner"),
        &json!({"sessionID":"ses_test","partID":"prt_in"})
    );
}

#[test]
fn code_mode_worker_teardown_never_waits_for_a_quiet_job_or_publishes_its_reports() {
    for queued in [false, true] {
        let feed = Rc::new(SessionFeed::default());
        let mut submission = begin(&feed);
        start_tool(&feed, "ses_test", "execute", json!({}));
        worker_created(&feed);
        worker_decision(&feed, "ses_worker");
        start_tool(&feed, "ses_worker", "shell", json!({}));
        tool_frame(
            &feed,
            "ses_worker",
            "success",
            json!({"metadata":{"shellID":"sh_worker"}}),
        );
        if queued {
            feed.project(json!({"id":"evt_queue","type":"session.inbox.enqueued","data":{"sessionID":"ses_worker","inboxID":"msg_worker","item":{"type":"synthetic","payload":{"metadata":{"source":"shell","jobID":"sh_worker","shellID":"sh_worker"}}}}})).unwrap();
            feed.project(json!({"id":"evt_cancel","type":"session.inbox.cancelled","data":{"sessionID":"ses_worker","inboxID":"msg_worker"}})).unwrap();
        }
        tool_frame(&feed, "ses_test", "success", json!({"metadata":{}}));
        send(&feed, 6, "execution.succeeded", json!({}));
        assert!(submission.terminal.try_recv().unwrap().is_ok());
    }
}

#[test]
fn a_detached_script_can_request_decisions_from_workers_and_their_children_between_steps() {
    let feed = Rc::new(SessionFeed::default());
    let mut submission = begin(&feed);
    background_tool(&feed, 6, "execute", json!({"jobID":"cm_a"}));
    send(&feed, 9, "execution.succeeded", json!({}));
    worker_created(&feed);
    worker_decision(&feed, "ses_worker");
    feed.project(json!({"id":"evt_nested","type":"session.created","data":{"sessionID":"ses_nested","parentID":"ses_worker"}})).unwrap();
    worker_decision(&feed, "ses_nested");
    start_tool(&feed, "ses_nested", "shell", json!({}));
    tool_frame(
        &feed,
        "ses_nested",
        "success",
        json!({"metadata":{"shellID":"sh_nested"}}),
    );
    send(
        &feed,
        10,
        "inbox.enqueued",
        notification(json!({"source":"codemode","jobID":"cm_a"})),
    );
    send(&feed, 11, "execution.started", json!({}));
    send(
        &feed,
        12,
        "inbox.delivered",
        json!({"inboxID":"msg_report"}),
    );
    send(&feed, 13, "execution.succeeded", json!({}));
    assert!(submission.terminal.try_recv().unwrap().is_ok());
}

#[test]
fn wait_output_cannot_retire_another_job_listed_as_still_running() {
    let feed = Rc::new(SessionFeed::default());
    let mut submission = begin(&feed);
    background_tool(&feed, 6, "shell", json!({"shellID":"sh_a"}));
    background_tool(&feed, 9, "shell", json!({"shellID":"sh_b"}));
    start_tool(&feed, "ses_test", "wait", json!({}));
    tool_frame(
        &feed,
        "ses_test",
        "success",
        json!({"content":[{"type":"text","text":"Job sh_a (completed, took 3s):\nFrom stdout:\n\nJob sh_b (completed):\nDone\n\nStill running:\n- sh_b (shell: work, running for 4s)"}]}),
    );
    send(&feed, 12, "execution.succeeded", json!({}));
    assert!(feed.has_submission("ses_test"));
    send(
        &feed,
        13,
        "inbox.enqueued",
        notification(json!({"source":"shell","shellID":"sh_b","jobID":"sh_b"})),
    );
    send(&feed, 14, "execution.started", json!({}));
    send(
        &feed,
        15,
        "inbox.delivered",
        json!({"inboxID":"msg_report"}),
    );
    send(&feed, 16, "execution.succeeded", json!({}));
    assert!(submission.terminal.try_recv().unwrap().is_ok());
}

#[test]
fn background_worker_decisions_still_route_during_a_parent_wake_before_delivery() {
    let feed = Rc::new(SessionFeed::default());
    let mut submission = begin(&feed);
    background_tool(&feed, 6, "execute", json!({"jobID":"cm_a"}));
    background_tool(&feed, 9, "shell", json!({"shellID":"sh_other"}));
    send(&feed, 12, "execution.succeeded", json!({}));
    send(
        &feed,
        13,
        "inbox.enqueued",
        notification(json!({"source":"shell","shellID":"sh_other","jobID":"sh_other"})),
    );
    send(&feed, 14, "execution.started", json!({}));
    worker_created(&feed);
    worker_decision(&feed, "ses_worker");
    send(
        &feed,
        15,
        "inbox.delivered",
        json!({"inboxID":"msg_report"}),
    );
    let mut completed = notification(json!({"source":"codemode","jobID":"cm_a"}));
    completed["inboxID"] = json!("msg_code");
    send(&feed, 16, "inbox.enqueued", completed);
    send(&feed, 17, "inbox.delivered", json!({"inboxID":"msg_code"}));
    send(&feed, 18, "execution.succeeded", json!({}));
    assert!(submission.terminal.try_recv().unwrap().is_ok());
}

#[test]
fn a_heading_in_job_output_does_not_hide_another_completed_result() {
    let feed = Rc::new(SessionFeed::default());
    let mut submission = begin(&feed);
    background_tool(&feed, 6, "shell", json!({"shellID":"sh_a"}));
    background_tool(&feed, 9, "shell", json!({"shellID":"sh_b"}));
    start_tool(&feed, "ses_test", "wait", json!({}));
    let text =
        "Job sh_a (completed):\nOutput\n\nStill running:\nprocess\n\nJob sh_b (completed):\nDone";
    tool_frame(
        &feed,
        "ses_test",
        "success",
        json!({"content":[{"type":"text","text":text}]}),
    );
    send(&feed, 12, "execution.succeeded", json!({}));
    assert!(submission.terminal.try_recv().unwrap().is_ok());
}

#[test]
fn detached_jobs_can_ask_and_settle_root_decisions_between_executions_and_during_wake() {
    let feed = Rc::new(SessionFeed::default());
    let mut submission = begin(&feed);
    background_tool(&feed, 6, "execute", json!({"jobID":"cm_a"}));
    background_tool(&feed, 9, "shell", json!({"shellID":"sh_other"}));
    send(
        &feed,
        12,
        "step.started",
        json!({"assistantMessageID":"msg_next"}),
    );
    send(&feed, 13, "execution.succeeded", json!({}));
    for phase in ["idle", "waking"] {
        if phase == "waking" {
            send(
                &feed,
                14,
                "inbox.enqueued",
                notification(json!({"source":"shell","shellID":"sh_other","jobID":"sh_other"})),
            );
            send(&feed, 15, "execution.started", json!({}));
        }
        for (assistant, owned) in [("msg_foreign", false), ("msg_answer", true)] {
            let tool = json!({"messageID":assistant,"id":"call_execute"});
            let request =
                json!({"id":"req","sessionID":"ses_test","action":"subagent","source":tool});
            let form = json!({"id":"form","sessionID":"ses_test","metadata":{"kind":"question","tool":tool},"fields":[]});
            for (kind, data) in [
                ("permission.asked", request),
                ("form.created", json!({"form":form})),
            ] {
                let events = feed.project(json!({"type":kind,"id":format!("evt_{phase}_{kind}_{assistant}"),"data":data})).unwrap();
                assert_eq!(
                    events.len(),
                    usize::from(owned),
                    "{phase} {kind} {assistant}"
                );
                if owned {
                    assert_eq!(
                        events[0]["payload"]["properties"]["tool"]["messageID"],
                        assistant
                    );
                }
            }
        }
        for (kind, data, key) in [
            (
                "permission.replied",
                json!({"sessionID":"ses_test","requestID":"req","reply":"once"}),
                "requestID",
            ),
            (
                "form.replied",
                json!({"sessionID":"ses_test","id":"form","answer":{}}),
                "id",
            ),
            (
                "form.cancelled",
                json!({"sessionID":"ses_test","id":"form"}),
                "id",
            ),
        ] {
            let events = feed
                .project(json!({"type":kind,"id":format!("evt_{phase}_{kind}"),"data":data}))
                .unwrap();
            assert_eq!(events[0]["payload"]["properties"][key], data[key]);
        }
    }
    send(
        &feed,
        16,
        "inbox.delivered",
        json!({"inboxID":"msg_report"}),
    );
    let mut completed = notification(json!({"source":"codemode","jobID":"cm_a"}));
    completed["inboxID"] = json!("msg_code");
    send(&feed, 17, "inbox.enqueued", completed);
    send(&feed, 18, "inbox.delivered", json!({"inboxID":"msg_code"}));
    send(&feed, 19, "execution.succeeded", json!({}));
    assert!(submission.terminal.try_recv().unwrap().is_ok());
}

#[test]
fn a_provider_retry_can_restart_only_the_current_assistant() {
    let feed = Rc::new(SessionFeed::default());
    let mut submission = begin(&feed);
    let assistant = json!({"assistantMessageID":"msg_answer"});
    send(
        &feed,
        6,
        "retry.scheduled",
        json!({
            "assistantMessageID":"msg_answer","attempt":1,"at":1500,"error":{"message":"retry"}
        }),
    )
    .unwrap();
    send(&feed, 7, "step.started", assistant.clone()).unwrap();
    let event = send(
        &feed,
        8,
        "text.ended",
        json!({
            "assistantMessageID":"msg_answer","ordinal":0,"text":"retried answer"
        }),
    )
    .unwrap();
    assert_eq!(
        event["payload"]["properties"]["part"]["id"],
        "msg_answer/text/0"
    );
    send(
        &feed,
        9,
        "step.started",
        json!({"assistantMessageID":"msg_next"}),
    )
    .unwrap();
    assert!(send(&feed, 10, "step.started", assistant).is_none());
    assert!(submission.terminal.try_recv().unwrap().is_err());
}

#[test]
fn repeated_step_start_requires_a_retry_in_the_same_execution() {
    for boundary in ["duplicate", "compaction", "next-step", "retry"] {
        let feed = Rc::new(SessionFeed::default());
        let mut submission = begin(&feed);
        let assistant = json!({"assistantMessageID":"msg_answer"});
        if boundary != "duplicate" {
            send(&feed, 6, "retry.scheduled", assistant.clone()).unwrap();
        }
        match boundary {
            "compaction" => {
                send(&feed, 7, "compaction.started", json!({"reason":"auto"}));
                send(
                    &feed,
                    8,
                    "compaction.ended",
                    json!({"reason":"auto","text":"summary"}),
                );
            }
            "next-step" => {
                send(
                    &feed,
                    7,
                    "step.started",
                    json!({"assistantMessageID":"msg_next"}),
                )
                .unwrap();
            }
            "retry" => {
                send(&feed, 7, "step.started", assistant.clone()).unwrap();
                send(&feed, 8, "retry.scheduled", assistant.clone()).unwrap();
            }
            _ => {}
        }
        let restarted = send(&feed, 9, "step.started", assistant);
        assert_eq!(restarted.is_some(), boundary == "retry", "{boundary}");
        send(&feed, 10, "execution.succeeded", json!({}));
        assert_eq!(
            submission.terminal.try_recv().unwrap().is_ok(),
            boundary == "retry"
        );
    }
}

#[test]
fn code_mode_tracks_inner_jobs_across_repeated_progress_and_early_reports() {
    for order in ["early", "progress", "after"] {
        let feed = Rc::new(SessionFeed::default());
        let mut submission = begin(&feed);
        start_tool(&feed, "ses_test", "execute", json!({}));
        let metadata = json!({"toolCalls":[
            {"tool":"generate_image","status":"completed","metadata":{"jobID":"img_a"}},
            {"tool":"generate_video","status":"completed","metadata":{"jobID":"vid_b"}},
            {"tool":"generate_image","status":"error","metadata":{"jobID":"img_failed"}}
        ]});
        let image = notification(json!({"source":"generate_image","jobID":"img_a"}));
        if order == "early" {
            send(&feed, 6, "inbox.enqueued", image.clone());
        }
        if order != "after" {
            tool_frame(&feed, "ses_test", "progress", json!({"metadata":metadata}));
            if order == "progress" {
                send(&feed, 7, "inbox.enqueued", image.clone());
            }
            tool_frame(&feed, "ses_test", "progress", json!({"metadata":metadata}));
        }
        tool_frame(&feed, "ses_test", "success", json!({"metadata":metadata}));
        send(&feed, 8, "execution.succeeded", json!({}));
        assert!(feed.has_submission("ses_test"), "{order}");
        if order == "after" {
            send(&feed, 9, "inbox.enqueued", image);
        }
        send(&feed, 10, "execution.started", json!({}));
        send(
            &feed,
            11,
            "inbox.delivered",
            json!({"inboxID":"msg_report"}),
        );
        send(&feed, 12, "execution.succeeded", json!({}));
        assert!(feed.has_submission("ses_test"));
        let mut video = notification(json!({"source":"generate_video","jobID":"vid_b"}));
        video["inboxID"] = json!("msg_video");
        send(&feed, 13, "inbox.enqueued", video);
        send(&feed, 14, "execution.started", json!({}));
        send(&feed, 15, "inbox.delivered", json!({"inboxID":"msg_video"}));
        send(&feed, 16, "execution.succeeded", json!({}));
        assert!(submission.terminal.try_recv().unwrap().is_ok());
    }
}

#[test]
fn a_code_mode_call_cannot_claim_foreign_inner_job_notifications() {
    let feed = Rc::new(SessionFeed::default());
    let mut submission = begin(&feed);
    start_tool(&feed, "ses_test", "execute", json!({}));
    send(
        &feed,
        6,
        "inbox.enqueued",
        notification(json!({"source":"generate_image","jobID":"img_foreign"})),
    );
    tool_frame(
        &feed,
        "ses_test",
        "success",
        json!({"metadata":{"toolCalls":[
            {"tool":"generate_image","status":"completed","metadata":{"jobID":"img_owned"}}
        ]}}),
    );
    assert!(submission.terminal.try_recv().unwrap().is_err());
}

#[test]
fn source_less_search_form_requires_a_running_search_in_the_script() {
    let feed = Rc::new(SessionFeed::default());
    let _turn = begin(&feed);
    start_tool(&feed, "ses_test", "execute", json!({}));
    let form =
        json!({"id":"search","sessionID":"ses_test","metadata":{"kind":"websearch.provider"}});
    for status in ["running", "completed"] {
        let rows = json!([{"tool":"websearch","status":status}]);
        tool_frame(
            &feed,
            "ses_test",
            "progress",
            json!({"metadata":{"toolCalls":rows}}),
        );
        let projected = feed
            .project(
                json!({"id":format!("evt_{status}"),"type":"form.created","data":{"form":form}}),
            )
            .unwrap();
        assert_eq!(projected.len(), usize::from(status == "running"));
        if let Some(request) = projected.first() {
            let properties = &request["payload"]["properties"];
            assert_eq!(properties["tool"]["messageID"], "msg_answer");
            assert!(properties["questions"].is_null());
        }
    }
}

#[test]
fn a_reported_media_job_survives_script_detach_before_the_last_progress_frame() {
    let feed = Rc::new(SessionFeed::default());
    let mut submission = begin(&feed);
    start_tool(&feed, "ses_test", "execute", json!({}));
    let row = json!({"tool":"generate_image","status":"running","metadata":{"jobID":"img_a"}});
    tool_frame(
        &feed,
        "ses_test",
        "progress",
        json!({"metadata":{"toolCalls":[row]}}),
    );
    tool_frame(
        &feed,
        "ses_test",
        "success",
        json!({"metadata":{"jobID":"cm_a"}}),
    );
    send(&feed, 6, "execution.succeeded", json!({}));
    send(
        &feed,
        7,
        "inbox.enqueued",
        notification(json!({"source":"codemode","jobID":"cm_a"})),
    );
    send(&feed, 8, "execution.started", json!({}));
    send(&feed, 9, "inbox.delivered", json!({"inboxID":"msg_report"}));
    send(&feed, 10, "execution.succeeded", json!({}));
    assert!(feed.has_submission("ses_test"));
    let mut image = notification(json!({"source":"generate_image","jobID":"img_a"}));
    image["inboxID"] = json!("msg_image");
    send(&feed, 11, "inbox.enqueued", image);
    send(&feed, 12, "execution.started", json!({}));
    send(&feed, 13, "inbox.delivered", json!({"inboxID":"msg_image"}));
    send(&feed, 14, "execution.succeeded", json!({}));
    assert!(submission.terminal.try_recv().unwrap().is_ok());
}

#[test]
fn delayed_search_progress_only_rejects_a_still_pending_form_from_the_same_script() {
    for prior in ["form.cancelled", "form.replied", "finished", "pending"] {
        let feed = Rc::new(SessionFeed::default());
        let _turn = begin(&feed);
        start_tool(&feed, "ses_test", "execute", json!({}));
        let form =
            json!({"id":"search","sessionID":"ses_test","metadata":{"kind":"websearch.provider"}});
        let events = feed
            .project(json!({"id":"evt_search","type":"form.created","data":{"form":form}}))
            .unwrap();
        assert!(events.is_empty());
        match prior {
            "finished" => {
                tool_frame(
                    &feed,
                    "ses_test",
                    "success",
                    json!({"metadata":{"toolCalls":[]}}),
                );
                start_tool(&feed, "ses_test", "execute", json!({}));
            }
            "pending" => {}
            _ => {
                feed.project(json!({"id":"evt_settled","type":prior,"data":{"sessionID":"ses_test","id":"search"}})).unwrap();
            }
        }
        let progress = json!({"id":"call","assistantMessageID":"msg_answer","metadata":{
            "toolCalls":[{"tool":"websearch","status":"running"}]
        }});
        let request = send(&feed, 6, "tool.progress", progress.clone());
        assert_eq!(request.is_some(), prior == "pending", "{prior}");
        if let Some(request) = request {
            assert_eq!(request["payload"]["id"], "evt_search");
            assert_eq!(request["payload"]["properties"]["id"], "search");
            assert_eq!(
                request["payload"]["properties"]["tool"]["messageID"],
                "msg_answer"
            );
        }
        assert!(send(&feed, 7, "tool.progress", progress).is_none());
    }
}

#[test]
fn turn_boundary_held_request() {
    let feed = Rc::new(SessionFeed::default());
    let mut turn = begin(&feed);
    let _request = feed.steer("ses_test", "msg_next", "prt_next").unwrap();
    feed.check_dispatch("ses_test", "msg_next").unwrap();
    send(&feed, 6, "execution.succeeded", json!({}));
    assert!(feed.has_submission("ses_test"));
    send(
        &feed,
        7,
        "inbox.enqueued",
        json!({"inboxID":"msg_next","item":{"type":"user"}}),
    );
    send(&feed, 8, "execution.started", json!({}));
    send(&feed, 9, "inbox.delivered", json!({"inboxID":"msg_next"}));
    send(&feed, 10, "execution.succeeded", json!({}));
    assert_eq!(
        turn.terminal.try_recv().unwrap().unwrap()["info"]["parentID"],
        "msg_next"
    );
}

#[test]
fn turn_boundary_deleted() {
    let feed = Rc::new(SessionFeed::default());
    let mut turn = begin(&feed);
    background_tool(&feed, 6, "shell", json!({"shellID":"sh_a"}));
    send(&feed, 9, "execution.succeeded", json!({}));
    send(&feed, 10, "deleted", json!({}));
    assert!(matches!(turn.terminal.try_recv(), Ok(Err(_))));
}

#[test]
fn turn_boundary_foreign_child() {
    let feed = Rc::new(SessionFeed::default());
    let mut turn = begin(&feed);
    start_tool(
        &feed,
        "ses_test",
        "subagent",
        json!({"sessionID":"ses_child"}),
    );
    tool_frame(
        &feed,
        "ses_test",
        "success",
        json!({"metadata":{"sessionID":"ses_child"}}),
    );
    feed.project(json!({"id":"evt_input","type":"session.inbox.delivered","data":{"sessionID":"ses_child","inboxID":"msg_other"}})).unwrap();
    assert!(matches!(turn.terminal.try_recv(), Ok(Err(_))));
}

#[test]
fn turn_boundary_refusal_cancellation_and_uncertainty() {
    for outcome in ["refused", "cancelled", "unknown"] {
        let feed = Rc::new(SessionFeed::default());
        let mut turn = begin(&feed);
        let _request = feed.steer("ses_test", "msg_next", "prt_next").unwrap();
        send(&feed, 6, "execution.succeeded", json!({}));
        match outcome {
            "refused" => feed.reject_steer("ses_test", "msg_next", "prt_next"),
            "cancelled" => {
                send(&feed, 7, "inbox.cancelled", json!({"inboxID":"msg_next"}));
            }
            _ => {
                feed.uncertain_steer("ses_test", "msg_next", "prt_next");
                assert!(feed.has_submission("ses_test"));
                send(&feed, 7, "inbox.cancelled", json!({"inboxID":"msg_next"}));
            }
        }
        assert!(turn.terminal.try_recv().unwrap().is_ok());
    }
}

#[test]
fn turn_boundary_followups_require_a_parent_call_each_time() {
    let feed = Rc::new(SessionFeed::default());
    let mut turn = begin(&feed);
    for id in ["msg_first", "msg_second", "msg_foreign"] {
        if id != "msg_foreign" {
            start_tool(
                &feed,
                "ses_test",
                "subagent",
                json!({"sessionID":"ses_child","prompt":"task"}),
            );
            tool_frame(
                &feed,
                "ses_test",
                "progress",
                json!({"metadata":{"sessionID":"ses_child"}}),
            );
        }
        feed.project(json!({"type":"session.inbox.enqueued","id":format!("evt_enqueue_{id}"),"data":{"sessionID":"ses_child","inboxID":id,"item":{"type":"user","payload":{"text":"task"}}}})).unwrap();
        feed.project(json!({"type":"session.inbox.delivered","id":format!("evt_delivery_{id}"),"data":{"sessionID":"ses_child","inboxID":id}})).unwrap();
        if id != "msg_foreign" {
            tool_frame(
                &feed,
                "ses_test",
                "success",
                json!({"metadata":{"sessionID":"ses_child"}}),
            );
            assert!(feed.has_submission("ses_test"));
        }
    }
    assert!(matches!(turn.terminal.try_recv(), Ok(Err(_))));
    assert!(feed.begin_interrupt("ses_test", "msg_in".into()).is_err());
    assert!(feed.project(json!({"id":"evt_permission","type":"permission.asked","data":{"id":"req","sessionID":"ses_child","action":"shell"}})).unwrap().is_empty());
}

#[test]
fn turn_boundary_abandoned_stop_after_job_cancellation() {
    let feed = Rc::new(SessionFeed::default());
    let mut turn = begin(&feed);
    background_tool(&feed, 6, "shell", json!({"shellID":"sh_a"}));
    send(&feed, 9, "execution.succeeded", json!({}));
    let mut stop = feed.begin_interrupt("ses_test", "msg_in".into()).unwrap();
    assert!(matches!(
        feed.stop_action("ses_test", &mut stop, None),
        Ok(StopAction::CancelJob(_))
    ));
    drop(stop);
    assert!(matches!(turn.terminal.try_recv(), Ok(Err(_))));
}

#[test]
fn turn_boundary_empty_child_target() {
    let feed = Rc::new(SessionFeed::default());
    let _turn = begin(&feed);
    start_tool(&feed, "ses_test", "subagent", json!({"sessionID":""}));
    feed.project(json!({"id":"evt_child","type":"session.created","data":{"sessionID":"ses_child","parentID":"ses_test"}})).unwrap();
    tool_frame(
        &feed,
        "ses_test",
        "progress",
        json!({"metadata":{"sessionID":"ses_child"}}),
    );
    assert!(feed.has_submission("ses_test"));
}

#[test]
fn turn_boundary_repaired_shell_names() {
    for name in ["bash", "Bash"] {
        let feed = Rc::new(SessionFeed::default());
        let _turn = begin(&feed);
        background_tool(&feed, 6, name, json!({"shellID":"sh_a"}));
        send(&feed, 9, "execution.succeeded", json!({}));
        assert!(feed.has_submission("ses_test"));
    }
}

#[tokio::test]
async fn large_foreign_attachment_preserves_the_running_turn() -> ExecutorResult<()> {
    use futures::StreamExt;
    let feed = Rc::new(SessionFeed::default());
    let turn = begin(&feed);
    let file = format!(
        r#"{{"data":"{}","name":"photo","mime":"image/png","source":{{"type":"inline"}}}}"#,
        "A".repeat((17 * 1024 * 1024_usize).div_ceil(3) * 4)
    );
    let foreign = format!(
        r#"data: {{"id":"foreign","type":"session.inbox.enqueued","data":{{"item":{{"type":"user","payload":{{"files":[{file},{file},{file}],"text":"escaped \" quote"}}}},"sessionID":"other","inboxID":"input"}}}}"#
    );
    let finish = json!({"id":"evt_6","type":"session.step.ended","data":{
        "sessionID":"ses_test","assistantMessageID":"msg_answer","finish":"stop"
    },"durable":{"aggregateID":"ses_test","seq":6}});
    let terminal = json!({"id":"evt_7","type":"session.execution.succeeded","data":{
        "sessionID":"ses_test"
    },"durable":{"aggregateID":"ses_test","seq":7}});
    let wire = format!("{foreign}\n\ndata: {finish}\n\ndata: {terminal}\n\n");
    let chunks = wire
        .as_bytes()
        .chunks(65537)
        .map(|chunk| Ok::<_, std::io::Error>(chunk.to_vec()))
        .collect::<Vec<_>>();
    let mut events =
        crate::sse_events::read_sdk_events(futures::stream::iter(chunks), AbortSignal::new());
    let wire = events.next().await.ok_or("missing event")??;
    assert_eq!(wire["data"]["inboxID"], "input");
    assert_eq!(
        wire["data"]["item"]["payload"]["files"]
            .as_array()
            .map(Vec::len),
        Some(3)
    );
    let file = &wire["data"]["item"]["payload"]["files"][0];
    assert_eq!(file["name"], "photo");
    assert!(file.get("data").is_none());
    assert!(feed.project(wire)?.is_empty());
    feed.project(events.next().await.ok_or("missing step")??)?;
    feed.project(events.next().await.ok_or("missing terminal")??)?;
    turn.wait(&AbortSignal::new()).await?;
    Ok(())
}

fn running_child(feed: &SessionFeed) {
    start_tool(
        feed,
        "ses_test",
        "subagent",
        json!({"sessionID":"ses_child","prompt":"task"}),
    );
    tool_frame(
        feed,
        "ses_test",
        "progress",
        json!({"metadata":{"sessionID":"ses_child"}}),
    );
    child_input(feed, "ses_child", "msg_child_input");
    child_step(feed, "ses_child");
    tool_frame(
        feed,
        "ses_test",
        "success",
        json!({"metadata":{"sessionID":"ses_child"}}),
    );
}

fn child_event(feed: &SessionFeed, session: &str, kind: &str, mut data: Value) {
    data["sessionID"] = json!(session);
    feed.project(json!({"id":format!("evt_{kind}"),"type":format!("session.{kind}"),"data":data}))
        .unwrap();
}

fn child_ask(feed: &SessionFeed, session: &str) -> bool {
    !feed.project(json!({"id":"evt_ask","type":"permission.asked","data":{"id":"req","sessionID":session,"action":"shell"}})).unwrap().is_empty()
}

fn child_input(feed: &SessionFeed, session: &str, id: &str) {
    child_event(
        feed,
        session,
        "inbox.enqueued",
        json!({"inboxID":id,"item":{"type":"user","payload":{"text":"task"}}}),
    );
    child_event(feed, session, "inbox.delivered", json!({"inboxID":id}));
}

fn child_step(feed: &SessionFeed, session: &str) {
    child_event(
        feed,
        session,
        "step.started",
        json!({"assistantMessageID":"msg_answer"}),
    );
}

#[tokio::test]
async fn stop_drains_in_flight_steer_and_interrupts_its_successor() -> ExecutorResult<()> {
    let feed = Rc::new(SessionFeed::default());
    let mut turn = begin(&feed);
    let request = feed.steer("ses_test", "msg_next", "prt_next").unwrap();
    feed.check_dispatch("ses_test", "msg_next").unwrap();
    let mut stop = feed.begin_interrupt("ses_test", "msg_in".into()).unwrap();
    send(&feed, 6, "execution.succeeded", json!({}));
    let StopAction::CancelInput(input) = feed.stop_action("ses_test", &mut stop, None)? else {
        return Err(invalid());
    };
    let dispatch = input.dispatch.as_ref().ok_or_else(invalid)?;
    assert!(!dispatch.is_cancelled());
    drop(request);
    dispatch.cancelled().await;
    assert!(feed.has_submission("ses_test"));
    send(&feed, 7, "execution.started", json!({}));
    send(&feed, 8, "inbox.delivered", json!({"inboxID":"msg_next"}));
    assert!(matches!(
        feed.stop_action("ses_test", &mut stop, None),
        Ok(StopAction::Interrupt(_))
    ));
    send(&feed, 9, "execution.interrupted", json!({}));
    assert!(turn.terminal.try_recv().unwrap().is_ok());
    Ok(())
}

#[test]
fn resumed_child_requires_its_own_step_for_decisions() {
    let feed = Rc::new(SessionFeed::default());
    let _turn = begin(&feed);
    start_tool(
        &feed,
        "ses_test",
        "subagent",
        json!({"sessionID":"child","prompt":"task"}),
    );
    tool_frame(
        &feed,
        "ses_test",
        "progress",
        json!({"metadata":{"sessionID":"child"}}),
    );
    assert!(!child_ask(&feed, "child"));
    child_input(&feed, "child", "msg_own");
    assert!(!child_ask(&feed, "child"));
    child_step(&feed, "child");
    assert!(child_ask(&feed, "child"));
}

fn child_question(feed: &SessionFeed, session: &str, assistant: Option<&str>) -> bool {
    !feed.project(json!({"id":"evt_question","type":"form.created","data":{"form":{
        "id":"question","sessionID":session,"metadata":{"kind":"question","tool":{"messageID":assistant}}
    }}})).unwrap().is_empty()
}

fn code_mode_turn(kind: &str) -> (Rc<SessionFeed>, Submission) {
    let feed = Rc::new(SessionFeed::default());
    let turn = begin(&feed);
    start_tool(&feed, "ses_test", "execute", json!({}));
    child_event(
        &feed,
        "script",
        "created",
        json!({"parentID":"ses_test","metadata":{"codemodeAgent":{"childID":"script","kind":kind,"structured":true}}}),
    );
    child_input(&feed, "script", "msg_first");
    child_step(&feed, "script");
    assert!(child_question(&feed, "script", Some("msg_answer")));
    (feed, turn)
}

fn script_followup(feed: &SessionFeed, item: Value) {
    child_event(
        feed,
        "script",
        "inbox.enqueued",
        json!({"inboxID":"msg_next","item":item}),
    );
    child_event(
        feed,
        "script",
        "inbox.delivered",
        json!({"inboxID":"msg_next"}),
    );
    child_event(
        feed,
        "script",
        "step.started",
        json!({"assistantMessageID":"next_step"}),
    );
}

#[test]
fn code_mode_followups_keep_their_questions() {
    let report =
        json!({"type":"synthetic","payload":{"metadata":{"source":"shell","jobID":"job"}}});
    let prompt = |text: &str| json!({"type":"user","payload":{"text":text}});
    for (kind, item) in [
        ("agent", prompt("task")),
        (
            "agent",
            prompt(
                "You ended without calling structured_output. Call it now with your result, and do nothing else.",
            ),
        ),
        ("worker", prompt("another task")),
        ("worker", report.clone()),
        ("agent", report),
    ] {
        let (feed, _turn) = code_mode_turn(kind);
        script_followup(&feed, item.clone());
        assert!(
            child_question(&feed, "script", Some("next_step")),
            "{kind} {item}"
        );
    }
}

#[test]
fn code_mode_nested_child_keeps_questions_after_a_different_prompt() {
    let (feed, _turn) = code_mode_turn("agent");
    child_event(&feed, "nested", "created", json!({"parentID":"script"}));
    child_input(&feed, "nested", "first");
    child_step(&feed, "nested");
    assert!(child_question(&feed, "nested", Some("msg_answer")));
    child_event(
        &feed,
        "nested",
        "inbox.enqueued",
        json!({"inboxID":"second","item":{"type":"user","payload":{"text":"another task"}}}),
    );
    child_event(
        &feed,
        "nested",
        "inbox.delivered",
        json!({"inboxID":"second"}),
    );
    child_event(
        &feed,
        "nested",
        "step.started",
        json!({"assistantMessageID":"second_answer"}),
    );
    assert!(child_question(&feed, "nested", Some("second_answer")));
}

#[test]
fn code_mode_foreign_agent_input_keeps_only_prior_named_questions() {
    let (feed, _turn) = code_mode_turn("agent");
    script_followup(&feed, json!({"type":"user","payload":{"text":"other"}}));
    assert!(!child_question(&feed, "script", None));
    assert!(!child_question(&feed, "script", Some("next_step")));
    assert!(child_question(&feed, "script", Some("msg_answer")));
    assert!(feed.has_submission("ses_test"));
}

#[test]
fn code_mode_background_script_asks_from_an_earlier_subagent_step() {
    let feed = Rc::new(SessionFeed::default());
    let _turn = begin(&feed);
    running_child(&feed);
    start_tool(&feed, "ses_child", "execute", json!({}));
    child_event(
        &feed,
        "ses_child",
        "step.started",
        json!({"assistantMessageID":"next_step"}),
    );
    tool_frame(
        &feed,
        "ses_child",
        "success",
        json!({"metadata":{"jobID":"job"}}),
    );
    assert!(child_question(&feed, "ses_child", Some("msg_answer")));
    assert!(child_question(&feed, "ses_child", None));
    assert!(!child_question(&feed, "ses_child", Some("unknown")));
    assert!(
        feed.0.borrow()["ses_test"]
            .background
            .has_script("ses_child")
    );
}

#[test]
fn deleting_a_child_fails_the_outstanding_report() {
    let feed = Rc::new(SessionFeed::default());
    let mut turn = begin(&feed);
    background_tool(&feed, 6, "subagent", json!({"sessionID":"ses_child"}));
    send(&feed, 9, "execution.succeeded", json!({}));
    child_event(&feed, "ses_child", "deleted", json!({}));
    assert!(matches!(turn.terminal.try_recv(), Ok(Err(_))));
}

#[test]
fn naming_a_running_child_does_not_authorize_stop() {
    let feed = Rc::new(SessionFeed::default());
    let _turn = begin(&feed);
    background_tool(&feed, 6, "subagent", json!({"sessionID":"ses_child"}));
    send(&feed, 9, "execution.succeeded", json!({}));
    let stop = feed.begin_interrupt("ses_test", "msg_in".into()).unwrap();
    assert!(!stop.owns_child("ses_child"));
}

#[test]
fn stop_before_first_token_depends_on_child_execution_origin() {
    for origin in ["created", "idle", "running"] {
        let feed = Rc::new(SessionFeed::default());
        let _turn = begin(&feed);
        let input = if origin == "created" {
            json!({"prompt":"task"})
        } else {
            json!({"sessionID":"child","prompt":"task"})
        };
        start_tool(&feed, "ses_test", "subagent", input);
        if origin == "created" {
            child_event(&feed, "child", "created", json!({"parentID":"ses_test"}));
        }
        tool_frame(
            &feed,
            "ses_test",
            "progress",
            json!({"metadata":{"sessionID":"child"}}),
        );
        let mut stop = feed.begin_interrupt("ses_test", "msg_in".into()).unwrap();
        assert_eq!(stop.owns_child("child"), origin == "created");
        child_event(
            &feed,
            "child",
            "inbox.enqueued",
            json!({"inboxID":"msg_own","item":{"type":"user","payload":{"text":if origin=="created" {"You are a subagent spawned by another session.\ntask"}else{"task"}}}}),
        );
        if origin != "running" {
            child_event(&feed, "child", "execution.started", json!({}));
        }
        child_event(
            &feed,
            "child",
            "inbox.delivered",
            json!({"inboxID":"msg_own"}),
        );
        assert_eq!(stop.owns_child("child"), origin != "running");
        child_step(&feed, "child");
        assert!(stop.owns_child("child"));
        tool_frame(
            &feed,
            "ses_test",
            "success",
            json!({"metadata":{"sessionID":"child"}}),
        );
        send(&feed, 6, "execution.interrupted", json!({}));
        assert!(matches!(
            feed.stop_action("ses_test", &mut stop, None),
            Ok(StopAction::CancelJob(_))
        ));
        child_event(
            &feed,
            "child",
            "inbox.delivered",
            json!({"inboxID":"msg_external"}),
        );
        assert!(!stop.owns_child("child"));
    }
}

#[test]
fn detached_parent_cannot_adopt_new_children() {
    let (feed, _turn) = code_mode_turn("agent");
    script_followup(&feed, json!({"type":"user","payload":{"text":"foreign"}}));
    child_event(&feed, "nested", "created", json!({"parentID":"script"}));
    child_input(&feed, "nested", "msg_next");
    child_step(&feed, "nested");
    assert!(!child_ask(&feed, "nested"));
}

#[test]
fn creation_authority_ends_with_the_child_report() {
    let feed = Rc::new(SessionFeed::default());
    let _turn = begin(&feed);
    start_tool(&feed, "ses_test", "subagent", json!({}));
    child_event(&feed, "child", "created", json!({"parentID":"ses_test"}));
    tool_frame(
        &feed,
        "ses_test",
        "success",
        json!({"metadata":{"sessionID":"child"}}),
    );
    send(
        &feed,
        6,
        "inbox.enqueued",
        notification(json!({"source":"subagent","childID":"child"})),
    );
    send(&feed, 7, "inbox.delivered", json!({"inboxID":"msg_report"}));
    child_event(&feed, "child", "execution.started", json!({}));
    start_tool(&feed, "ses_test", "subagent", json!({"sessionID":"child"}));
    let stop = feed.begin_interrupt("ses_test", "msg_in".into()).unwrap();
    assert!(!stop.owns_child("child"));
}

#[test]
fn detached_children_still_forward_decision_settlement() {
    let (feed, _turn) = code_mode_turn("agent");
    script_followup(&feed, json!({"type":"user","payload":{"text":"foreign"}}));
    for kind in ["form.replied", "form.cancelled", "permission.replied"] {
        let events = feed
            .project(
                json!({"id":"evt_reply","type":kind,"data":{"sessionID":"script","id":"question"}}),
            )
            .unwrap();
        assert_eq!(events.len(), 1, "{kind}");
    }
}

#[tokio::test]
async fn stop_waits_for_started_steer_delivery() {
    let feed = Rc::new(SessionFeed::default());
    let _turn = begin(&feed);
    let _request = feed.steer("ses_test", "msg_next", "prt_next").unwrap();
    send(&feed, 6, "execution.succeeded", json!({}));
    send(&feed, 7, "execution.started", json!({}));
    let signal = AbortSignal::new();
    let mut stop = std::pin::pin!(feed.interrupt_target("ses_test", "prt_in", &signal));
    assert!(futures::poll!(&mut stop).is_pending());
    send(&feed, 8, "inbox.delivered", json!({"inboxID":"msg_next"}));
    assert_eq!(stop.await.unwrap(), "msg_in");
}

#[test]
fn lost_submission_never_confirms_stop() {
    for dropped in [true, false] {
        let feed = Rc::new(SessionFeed::default());
        let turn = begin(&feed);
        let mut stop = feed.begin_interrupt("ses_test", "msg_in".into()).unwrap();
        assert!(matches!(
            feed.stop_action("ses_test", &mut stop, None),
            Ok(StopAction::Interrupt(_))
        ));
        if dropped {
            drop(turn);
        } else {
            send(&feed, 6, "deleted", json!({}));
        }
        assert!(feed.stop_action("ses_test", &mut stop, None).is_err());
    }
}

#[test]
fn stop_cancels_pending_child_followup() -> ExecutorResult<()> {
    let feed = Rc::new(SessionFeed::default());
    let _turn = begin(&feed);
    running_child(&feed);
    start_tool(
        &feed,
        "ses_test",
        "subagent",
        json!({"sessionID":"ses_child","prompt":"again"}),
    );
    tool_frame(
        &feed,
        "ses_test",
        "progress",
        json!({"metadata":{"sessionID":"ses_child"}}),
    );
    child_event(
        &feed,
        "ses_child",
        "inbox.enqueued",
        json!({"inboxID":"msg_followup","item":{"type":"user","payload":{"text":"again"}}}),
    );
    let mut stop = feed.begin_interrupt("ses_test", "msg_in".into()).unwrap();
    send(&feed, 6, "execution.interrupted", json!({}));
    let StopAction::CancelInput(input) = feed.stop_action("ses_test", &mut stop, Some(false))?
    else {
        return Err(invalid());
    };
    assert_eq!(input.session, "ses_child");
    assert_eq!(input.id, "msg_followup");
    send(
        &feed,
        7,
        "inbox.cancelled",
        json!({"inboxID":"msg_followup"}),
    );
    assert!(!input.changed.is_cancelled());
    child_event(
        &feed,
        "ses_child",
        "inbox.cancelled",
        json!({"inboxID":"msg_followup"}),
    );
    assert!(input.changed.is_cancelled());
    assert!(matches!(
        feed.stop_action("ses_test", &mut stop, None)?,
        StopAction::CancelJob(_)
    ));
    child_event(&feed, "ses_child", "execution.interrupted", json!({}));
    assert!(matches!(
        feed.stop_action("ses_test", &mut stop, Some(false)),
        Ok(StopAction::Done)
    ));
    Ok(())
}

#[test]
fn failed_execution_waits_for_steer_outcome() {
    for outcome in ["refused", "delivered", "cancelled", "unknown"] {
        let feed = Rc::new(SessionFeed::default());
        let mut turn = begin(&feed);
        let _request = feed.steer("ses_test", "msg_next", "prt_next").unwrap();
        send(
            &feed,
            6,
            "execution.failed",
            json!({"error":{"type":"model.failed"}}),
        );
        assert!(feed.has_submission("ses_test"));
        if outcome == "delivered" {
            send(&feed, 7, "execution.started", json!({}));
            send(&feed, 8, "inbox.delivered", json!({"inboxID":"msg_next"}));
            send(&feed, 9, "execution.succeeded", json!({}));
        } else if outcome == "cancelled" {
            send(&feed, 7, "inbox.cancelled", json!({"inboxID":"msg_next"}));
        } else if outcome == "unknown" {
            feed.uncertain_steer("ses_test", "msg_next", "prt_next");
            assert!(feed.has_submission("ses_test"));
            send(&feed, 7, "inbox.cancelled", json!({"inboxID":"msg_next"}));
        } else {
            feed.reject_steer("ses_test", "msg_next", "prt_next");
        }
        assert_eq!(
            turn.terminal.try_recv().unwrap().unwrap()["info"]["error"].is_null(),
            outcome == "delivered"
        );
    }
}

fn child_delivery_during_stop(with_job: bool, report: bool, foreign: bool) -> ExecutorResult<()> {
    let feed = Rc::new(SessionFeed::default());
    let _turn = begin(&feed);
    let child = "ses_child";
    if with_job {
        running_child(&feed);
    } else {
        start_tool(
            &feed,
            "ses_test",
            "subagent",
            json!({"sessionID":child,"prompt":"task"}),
        );
        tool_frame(
            &feed,
            "ses_test",
            "progress",
            json!({"metadata":{"sessionID":child}}),
        );
        if report {
            child_input(&feed, child, "msg_initial");
            child_step(&feed, child);
        }
    }
    let item = if report {
        start_tool(&feed, child, "shell", json!({}));
        tool_frame(
            &feed,
            child,
            "success",
            json!({"metadata":{"shellID":"sh_child"}}),
        );
        json!({"type":"synthetic","payload":{"metadata":{"source":"shell","jobID":"sh_child","shellID":"sh_child"}}})
    } else {
        if with_job {
            start_tool(
                &feed,
                "ses_test",
                "subagent",
                json!({"sessionID":child,"prompt":"task"}),
            );
            tool_frame(
                &feed,
                "ses_test",
                "progress",
                json!({"metadata":{"sessionID":child}}),
            );
        }
        json!({"type":"user","payload":{"text":"task"}})
    };
    if !with_job {
        child_event(
            &feed,
            child,
            "inbox.enqueued",
            json!({"inboxID":"msg_pending","item":item.clone()}),
        );
    }
    let mut stop = feed.begin_interrupt("ses_test", "msg_in".into())?;
    send(&feed, 6, "execution.interrupted", json!({}));
    if with_job {
        if report {
            assert!(
                matches!(feed.stop_action("ses_test",&mut stop,None)?,StopAction::CancelJob(job) if job.id=="sh_child")
            );
        }
        assert!(
            matches!(feed.stop_action("ses_test",&mut stop,None)?,StopAction::CancelJob(job) if job.id==child)
        );
        child_event(
            &feed,
            child,
            "inbox.enqueued",
            json!({"inboxID":"msg_pending","item":item}),
        );
    }
    if with_job || report {
        child_event(&feed, child, "execution.interrupted", json!({}));
    }
    let StopAction::CancelInput(input) = feed.stop_action("ses_test", &mut stop, Some(false))?
    else {
        return Err(invalid());
    };
    assert_eq!(input.session, child);
    assert_eq!(input.id, "msg_pending");
    assert!(!input.changed.is_cancelled());
    if !foreign {
        child_event(&feed, child, "execution.started", json!({}));
    }
    child_event(&feed, child, "inbox.delivered", json!({"inboxID":input.id}));
    assert!(input.changed.is_cancelled());
    let action = feed.stop_action("ses_test", &mut stop, Some(false));
    if foreign {
        assert!(action.is_err());
    } else {
        let StopAction::InterruptChild(owner, ended) = action? else {
            return Err(invalid());
        };
        assert_eq!(owner, child);
        assert!(!ended.is_cancelled());
        assert!(feed.has_submission("ses_test"));
        child_event(&feed, child, "execution.succeeded", json!({}));
        assert!(ended.is_cancelled());
        assert!(matches!(
            feed.stop_action("ses_test", &mut stop, Some(false))?,
            StopAction::Done
        ));
    }
    Ok(())
}

#[test]
fn stop_delivery_after_child_job_cancel() -> ExecutorResult<()> {
    child_delivery_during_stop(true, false, false)
}

#[test]
fn stop_delivery_before_child_job_exists() -> ExecutorResult<()> {
    child_delivery_during_stop(false, false, false)
}

#[test]
fn stop_delivery_of_report_after_child_job_cancel() -> ExecutorResult<()> {
    child_delivery_during_stop(true, true, false)
}

#[test]
fn stop_delivery_of_report_before_child_job_exists() -> ExecutorResult<()> {
    child_delivery_during_stop(false, true, false)
}

#[test]
fn stop_delivery_into_foreign_execution() -> ExecutorResult<()> {
    child_delivery_during_stop(false, false, true)
}

#[tokio::test]
async fn stop_withdraws_unconsumed_child_input_before_foreign_job() -> ExecutorResult<()> {
    use crate::sdk_client::{
        OpenCodeClient, OpenCodeRequest, OpenCodeSdkClient,
        tests::{accept_request, serve_json},
    };
    use tokio::io::AsyncWriteExt;
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
    let client = OpenCodeSdkClient::new(&format!("http://{}", listener.local_addr()?));
    let feed = client.test_feed();
    let submission = begin(feed);
    start_tool(
        feed,
        "ses_test",
        "subagent",
        json!({"sessionID":"child","prompt":"task"}),
    );
    tool_frame(
        feed,
        "ses_test",
        "progress",
        json!({"metadata":{"sessionID":"child"}}),
    );
    child_event(
        feed,
        "child",
        "inbox.enqueued",
        json!({"inboxID":"msg_pending","item":{"type":"user","payload":{"text":"task"}}}),
    );
    tool_frame(
        feed,
        "ses_test",
        "success",
        json!({"metadata":{"sessionID":"child"}}),
    );
    send(feed, 6, "execution.succeeded", json!({}));
    let signal = AbortSignal::new();
    let stop = client.request(
        OpenCodeRequest::SessionAbort,
        serde_json::from_value(json!({"sessionID":"ses_test","promptPartID":"prt_in"}))?,
        &signal,
    );
    let native = async {
        let mut delete =
            accept_request(&listener, "DELETE /session/child/inbox/msg_pending ").await;
        assert!(feed.has_submission("ses_test"));
        child_event(
            feed,
            "child",
            "inbox.cancelled",
            json!({"inboxID":"msg_pending"}),
        );
        delete
            .write_all(b"HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n")
            .await?;
        serve_json(&listener, "GET /session/active ", r#"{"child":{}}"#).await;
        ExecutorResult::Ok(())
    };
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        tokio::try_join!(stop, submission.wait(&signal), native)
    })
    .await??;
    Ok(())
}

#[test]
fn skip_waits_for_steer_post_before_cancelling() -> ExecutorResult<()> {
    let feed = Rc::new(SessionFeed::default());
    let _turn = begin(&feed);
    let _request = feed.steer("ses_test", "msg_next", "prt_next")?;
    send(&feed, 6, "execution.interrupted", json!({}));
    assert!(feed.settlement_input("ses_test", "msg_in").is_none());
    send(
        &feed,
        7,
        "inbox.enqueued",
        json!({"inboxID":"msg_next","item":{"type":"user"}}),
    );
    assert!(feed.settlement_input("ses_test", "msg_in").is_some());
    Ok(())
}

#[tokio::test]
async fn stop_continues_after_unconfirmed_input_or_failed_job_or_child() -> ExecutorResult<()> {
    stop_failure_cases(&["job", "child", "input"]).await
}

#[tokio::test]
async fn stop_hung_parent_still_cleans_up() -> ExecutorResult<()> {
    stop_failure_cases(&["parent"]).await
}

async fn stop_failure_cases(cases: &[&str]) -> ExecutorResult<()> {
    use crate::sdk_client::{
        OpenCodeClient, OpenCodeRequest, OpenCodeSdkClient,
        tests::{accept_request, serve_json},
    };
    use tokio::io::AsyncWriteExt;
    for &failure in cases {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
        let client = OpenCodeSdkClient::new(&format!("http://{}", listener.local_addr()?));
        let feed = client.test_feed();
        let submission = begin(feed);
        running_child(feed);
        let held = feed.steer("ses_test", "msg_held", "prt_held")?;
        if failure == "input" {
            let request = feed.steer("ses_test", "msg_lost", "prt_lost")?;
            feed.uncertain_steer("ses_test", "msg_lost", "prt_lost");
            drop(request);
        } else if failure == "child" {
            start_tool(
                feed,
                "ses_child",
                "subagent",
                json!({"sessionID":"nested","prompt":"task"}),
            );
            let metadata = json!({"metadata":{"sessionID":"nested"}});
            tool_frame(feed, "ses_child", "progress", metadata.clone());
            child_input(feed, "nested", "msg_nested");
            child_step(feed, "nested");
            tool_frame(feed, "ses_child", "success", metadata);
        } else {
            background_tool(feed, 8, "shell", json!({"shellID":"sh_fail"}));
        }
        let signal = AbortSignal::new();
        let stop = client.request(
            OpenCodeRequest::SessionAbort,
            serde_json::from_value(json!({"sessionID":"ses_test","promptPartID":"prt_in"}))?,
            &signal,
        );
        let native = async {
            let _held_interrupt = if failure == "parent" {
                Some(accept_request(&listener, "POST /session/ses_test/interrupt ").await)
            } else {
                serve_json(&listener, "POST /session/ses_test/interrupt ", "{}").await;
                send(feed, 12, "execution.interrupted", json!({}));
                None
            };
            if failure == "input" {
                serve_json(&listener, "DELETE /session/ses_test/inbox/msg_lost ", "{}").await;
            } else if failure == "parent" {
                serve_json(
                    &listener,
                    "POST /experimental/job/sh_fail/cancel?quiet=true ",
                    "{}",
                )
                .await;
            } else {
                let path = if failure == "child" {
                    serve_json(
                        &listener,
                        "POST /experimental/job/nested/cancel?quiet=true ",
                        "{}",
                    )
                    .await;
                    "POST /session/nested/interrupt "
                } else {
                    "POST /experimental/job/sh_fail/cancel?quiet=true "
                };
                let mut request = accept_request(&listener, path).await;
                request
                    .write_all(
                        b"HTTP/1.1 500 Error\r\nConnection: close\r\nContent-Length: 0\r\n\r\n",
                    )
                    .await?;
            }
            serve_json(
                &listener,
                "POST /experimental/job/ses_child/cancel?quiet=true ",
                "{}",
            )
            .await;
            serve_json(&listener, "POST /session/ses_child/interrupt ", "{}").await;
            assert!(feed.has_submission("ses_test"));
            child_event(feed, "ses_child", "execution.interrupted", json!({}));
            serve_json(
                &listener,
                "POST /experimental/session/ses_child/wait ",
                "{}",
            )
            .await;
            feed.reject_steer("ses_test", "msg_held", "prt_held");
            drop(held);
            ExecutorResult::Ok(())
        };
        let started = tokio::time::Instant::now();
        let (result, turn, requests) =
            tokio::time::timeout(std::time::Duration::from_secs(14), async {
                tokio::join!(
                    stop,
                    submission.wait(&signal),
                    tokio::time::timeout(
                        std::time::Duration::from_secs(if failure == "parent" { 13 } else { 3 }),
                        native
                    )
                )
            })
            .await?;
        requests??;
        if matches!(failure, "input" | "parent") {
            assert!(started.elapsed() >= crate::runtime_options::DEFAULT_REQUEST_TIMEOUT);
        }
        assert!(
            result
                .unwrap_err()
                .to_string()
                .contains("Could not confirm that OpenCode stopped")
        );
        assert!(turn.is_err());
    }
    Ok(())
}

fn pending_child(feed: &SessionFeed, created: bool) {
    let mut input = json!({"prompt":"task"});
    if !created {
        input["sessionID"] = json!("child");
    }
    start_tool(feed, "ses_test", "subagent", input);
    if created {
        child_event(feed, "child", "created", json!({"parentID":"ses_test"}));
    }
    tool_frame(
        feed,
        "ses_test",
        "progress",
        json!({"metadata":{"sessionID":"child"}}),
    );
    let text = if created {
        "You are a subagent spawned by another session.\ntask"
    } else {
        "task"
    };
    child_event(
        feed,
        "child",
        "inbox.enqueued",
        json!({"inboxID":"msg_own","item":{"type":"user","payload":{"text":text}}}),
    );
}

#[test]
fn stop_started_child_after_input_cancellation() -> ExecutorResult<()> {
    for created in [false, true] {
        let feed = Rc::new(SessionFeed::default());
        let _turn = begin(&feed);
        pending_child(&feed, created);
        let mut stop = feed.begin_interrupt("ses_test", "msg_in".into())?;
        send(&feed, 6, "execution.interrupted", json!({}));
        let StopAction::CancelInput(input) = feed.stop_action("ses_test", &mut stop, None)? else {
            return Err(invalid());
        };
        child_event(&feed, "child", "execution.started", json!({}));
        child_event(
            &feed,
            "child",
            "inbox.cancelled",
            json!({"inboxID":input.id}),
        );
        let action = feed.stop_action("ses_test", &mut stop, Some(false));
        if created {
            assert!(matches!(action?, StopAction::InterruptChild(_, _)));
        } else {
            assert!(action.is_err());
        }
    }
    Ok(())
}

#[test]
fn stop_jobless_child_rejects_a_report_from_an_unmatched_child() -> ExecutorResult<()> {
    let feed = Rc::new(SessionFeed::default());
    let _turn = begin(&feed);
    background_tool(&feed, 6, "shell", json!({"shellID":"sh_held"}));
    let mut stop = feed.begin_interrupt("ses_test", "msg_in".into())?;
    assert!(matches!(
        feed.stop_action("ses_test", &mut stop, None)?,
        StopAction::Interrupt(_)
    ));
    child_event(&feed, "foreign", "created", json!({"parentID":"ses_test"}));
    child_event(&feed, "foreign", "execution.started", json!({}));
    send(&feed, 9, "execution.interrupted", json!({}));
    assert!(matches!(
        feed.stop_action("ses_test", &mut stop, None)?,
        StopAction::CancelJob(job) if job.id == "sh_held"
    ));
    child_event(&feed, "foreign", "execution.succeeded", json!({}));
    assert!(feed.has_submission("ses_test"));
    send(
        &feed,
        10,
        "inbox.enqueued",
        notification(json!({"source":"subagent","childID":"foreign"})),
    );
    assert!(feed.stop_action("ses_test", &mut stop, None).is_err());
    Ok(())
}

#[test]
fn stop_jobless_child_rejects_a_reused_child_report() -> ExecutorResult<()> {
    let feed = Rc::new(SessionFeed::default());
    let _turn = begin(&feed);
    pending_child(&feed, false);
    child_event(&feed, "child", "execution.started", json!({}));
    child_event(
        &feed,
        "child",
        "inbox.delivered",
        json!({"inboxID":"msg_own"}),
    );
    let mut stop = feed.begin_interrupt("ses_test", "msg_in".into())?;
    tool_frame(&feed, "ses_test", "failed", json!({"error":"interrupted"}));
    send(&feed, 6, "execution.interrupted", json!({}));
    child_event(&feed, "child", "execution.interrupted", json!({}));
    send(
        &feed,
        7,
        "inbox.enqueued",
        notification(json!({"source":"subagent","childID":"child"})),
    );
    assert!(feed.stop_action("ses_test", &mut stop, None).is_err());
    Ok(())
}

#[test]
fn stop_failed_interrupt_after_terminal_before_submission_drop() -> ExecutorResult<()> {
    let feed = Rc::new(SessionFeed::default());
    let _turn = begin(&feed);
    let mut stop = feed.begin_interrupt("ses_test", "msg_in".into())?;
    assert!(matches!(
        feed.stop_action("ses_test", &mut stop, None)?,
        StopAction::Interrupt(_)
    ));
    send(
        &feed,
        6,
        "execution.failed",
        json!({"error":{"type":"model.failed"}}),
    );
    stop.failed = true;
    assert!(feed.stop_action("ses_test", &mut stop, None).is_err());
    Ok(())
}

#[tokio::test]
async fn stop_jobless_child_quietly_before_interrupt() -> ExecutorResult<()> {
    stop_jobless_child(None).await
}

#[tokio::test]
async fn stop_jobless_child_cancels_interruption_report() -> ExecutorResult<()> {
    stop_jobless_child(Some("inbox.cancelled")).await
}

#[tokio::test]
async fn stop_jobless_child_interrupts_parent_woken_by_report() -> ExecutorResult<()> {
    stop_jobless_child(Some("inbox.delivered")).await
}

async fn stop_jobless_child(report: Option<&str>) -> ExecutorResult<()> {
    use crate::sdk_client::{
        OpenCodeClient, OpenCodeRequest, OpenCodeSdkClient, tests::serve_json,
    };
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
    let client = OpenCodeSdkClient::new(&format!("http://{}", listener.local_addr()?));
    let feed = client.test_feed();
    let turn = begin(feed);
    pending_child(feed, report.is_some());
    child_event(feed, "child", "execution.started", json!({}));
    child_event(
        feed,
        "child",
        "inbox.delivered",
        json!({"inboxID":"msg_own"}),
    );
    let signal = AbortSignal::new();
    let stop = client.request(
        OpenCodeRequest::SessionAbort,
        serde_json::from_value(json!({"sessionID":"ses_test","promptPartID":"prt_in"}))?,
        &signal,
    );
    let native = async {
        serve_json(&listener, "POST /session/ses_test/interrupt ", "{}").await;
        tool_frame(feed, "ses_test", "failed", json!({"error":"interrupted"}));
        send(feed, 6, "execution.interrupted", json!({}));
        serve_json(
            &listener,
            "POST /experimental/job/child/cancel?quiet=true ",
            "{}",
        )
        .await;
        serve_json(&listener, "POST /session/child/interrupt ", "{}").await;
        child_event(feed, "child", "execution.interrupted", json!({}));
        if report.is_some() {
            send(
                feed,
                7,
                "inbox.enqueued",
                notification(json!({"source":"subagent","childID":"child"})),
            );
            assert!(feed.has_submission("ses_test"));
        }
        serve_json(&listener, "POST /experimental/session/child/wait ", "{}").await;
        if let Some(event) = report {
            serve_json(
                &listener,
                "DELETE /session/ses_test/inbox/msg_report ",
                "{}",
            )
            .await;
            if event == "inbox.delivered" {
                send(feed, 8, "execution.started", json!({}));
            }
            send(feed, 9, event, json!({"inboxID":"msg_report"}));
            if event == "inbox.delivered" {
                serve_json(&listener, "POST /session/ses_test/interrupt ", "{}").await;
                send(feed, 10, "execution.interrupted", json!({}));
            }
        }
        if report != Some("inbox.delivered") {
            serve_json(&listener, "GET /session/active ", "{}").await;
        }
        serve_json(&listener, "POST /experimental/session/ses_test/wait ", "{}").await;
        ExecutorResult::Ok(())
    };
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        tokio::try_join!(stop, turn.wait(&signal), native)
    })
    .await??;
    Ok(())
}

#[test]
fn stop_cancelled_steer_after_successor_start_reports_uncertainty() -> ExecutorResult<()> {
    let feed = Rc::new(SessionFeed::default());
    let mut turn = begin(&feed);
    let post = feed.steer("ses_test", "msg_next", "prt_next")?;
    send(
        &feed,
        6,
        "execution.failed",
        json!({"error":{"type":"model.failed"}}),
    );
    feed.uncertain_steer("ses_test", "msg_next", "prt_next");
    drop(post);
    let delete = feed
        .settlement_input("ses_test", "msg_in")
        .ok_or_else(invalid)?;
    delete.sent.set(true);
    send(&feed, 7, "execution.started", json!({}));
    send(&feed, 8, "inbox.cancelled", json!({"inboxID":"msg_next"}));
    assert_eq!(
        turn.terminal.try_recv()?.unwrap_err().to_string(),
        "OpenCode steering delivery is unknown. Native work may continue."
    );
    Ok(())
}
