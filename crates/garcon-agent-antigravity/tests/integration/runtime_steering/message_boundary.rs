use super::{WireTurn, bare, natural, rpc_error, tool_call};
use crate::{
    acp_runtime_harness::{
        joined, launch, pick, published_messages, run_ended, steer_json, wait_ended, wait_for,
    },
    fake_antigravity_agent::{AGY_STEER_REFUSAL, CancelReply, Deferred},
    support,
};
use garcon_agents_common::execution::runtime_events::AgentRuntimeEvent;
use garcon_interface::services::AgentSteerResult;
use serde_json::{Value, json};

const OPENING: &str = "**First half";
const CLOSING: &str = " second half**";
const FULL: &str = "**First half second half**";

fn assistant_pair(text: &str) -> Value {
    json!(["assistant-message", text])
}

fn thinking_pair(text: &str) -> Value {
    json!(["thinking", text])
}

fn nulls(count: usize) -> Vec<Value> {
    vec![Value::Null; count]
}

fn assert_finished(turn: &WireTurn, final_text: Option<&str>) {
    let ended = run_ended(&turn.h.events);
    assert_eq!(ended.len(), 1, "{ended:?}");
    assert_eq!(ended[0]["outcome"], json!("finished"));
    match final_text {
        Some(text) => assert_eq!(ended[0]["finalResponse"]["text"], json!(text)),
        None => assert_eq!(ended[0]["finalResponse"], Value::Null),
    }
}

impl WireTurn {
    async fn submits_steer_after(&self, steer_index: usize, predecessor_reply: Value) {
        let steering = launch(self.steer());
        self.wait_for_prompts(steer_index + 1).await;
        self.h
            .agent
            .reply_to_prompt(steer_index - 1, predecessor_reply);
        assert_eq!(
            joined(steering).await.expect("steer settles"),
            AgentSteerResult::Submitted
        );
    }

    fn text_id(&self, text: &str, message_id: Option<&str>) {
        self.chunk_id("agent_message_chunk", text, message_id);
    }

    fn thought_id(&self, text: &str, message_id: Option<&str>) {
        self.chunk_id("agent_thought_chunk", text, message_id);
    }

    fn chunk_id(&self, kind: &str, text: &str, message_id: Option<&str>) {
        let mut update = json!({
            "sessionUpdate": kind,
            "content": { "type": "text", "text": text },
        });
        if let Some(id) = message_id {
            update["messageId"] = json!(id);
        }
        self.h.agent.update(&self.id, update);
    }

    fn reply(&self, index: usize, value: Value) {
        self.h.agent.reply_to_prompt(index, value);
    }

    async fn check_updates(&self) {
        self.h.agent.probe_update_delivery();
        wait_for(|| self.h.agent.updates_acknowledged()).await;
    }

    fn entry_ids(&self) -> Vec<Value> {
        let mut ids = Vec::new();
        for event in &*self.h.events.borrow() {
            if let AgentRuntimeEvent::Rows { rows } = event {
                ids.extend(rows.iter().map(|row| {
                    row.provider_meta
                        .as_ref()
                        .and_then(|meta| meta.as_value().get("entryId"))
                        .cloned()
                        .unwrap_or(Value::Null)
                }));
            }
        }
        ids
    }

    fn row_keys(&self) -> Vec<Value> {
        published_messages(&self.h.events)
            .into_iter()
            .map(|message| match message.get("toolId") {
                Some(tool_id) => tool_id.clone(),
                None => message["content"].clone(),
            })
            .collect()
    }
}

#[tokio::test]
async fn continues_provisional_answer_intact_under_same_id() {
    support::bounded(async {
        let turn = WireTurn::open().await;
        turn.text_id(OPENING, Some("step-3"));
        turn.submits_steer_after(1, natural()).await;
        assert!(turn.rows().is_empty());
        turn.text_id("", Some("step-9"));
        turn.text_id(CLOSING, Some("step-3"));
        turn.reply(1, natural());
        wait_ended(&turn.h.events, 1).await;

        assert_eq!(turn.rows(), vec![assistant_pair(FULL)]);
        assert_eq!(turn.entry_ids(), vec![json!("step-3")]);
        assert_finished(&turn, Some(FULL));
        turn.shutdown().await;
    })
    .await;
}

#[tokio::test]
async fn only_new_message_supplies_final_and_fork_after_new_id() {
    support::bounded(async {
        for continued in [true, false] {
            let turn = WireTurn::open().await;
            turn.text_id(OPENING, Some("step-3"));
            turn.submits_steer_after(1, natural()).await;
            assert!(turn.rows().is_empty());
            if continued {
                turn.text_id(CLOSING, Some("step-3"));
            }

            let a_text = if continued { FULL } else { OPENING };
            turn.text_id("\n\nDistinct reply.", Some("step-5"));
            turn.check_updates().await;
            assert_eq!(turn.rows(), vec![assistant_pair(a_text)]);
            assert_eq!(turn.entry_ids(), vec![Value::Null]);
            assert!(turn.h.runtime.is_running(&turn.id));

            turn.reply(1, natural());
            wait_ended(&turn.h.events, 1).await;
            assert_eq!(
                turn.rows(),
                vec![
                    assistant_pair(a_text),
                    assistant_pair("\n\nDistinct reply.")
                ]
            );
            assert_eq!(turn.entry_ids(), vec![Value::Null, json!("step-5")]);
            assert_finished(&turn, Some("\n\nDistinct reply."));
            turn.shutdown().await;
        }
    })
    .await;
}

#[tokio::test]
async fn new_id_thought_closes_provisional_answer_before_text_or_tool() {
    support::bounded(async {
        for with_text_after in [true, false] {
            let turn = WireTurn::open().await;
            turn.text_id("Original.", Some("step-3"));
            turn.submits_steer_after(1, natural()).await;
            turn.thought_id("Reconsidering.", Some("step-5"));
            turn.check_updates().await;
            assert_eq!(turn.rows(), vec![assistant_pair("Original.")]);
            assert_eq!(turn.entry_ids(), vec![Value::Null]);

            if with_text_after {
                turn.text_id("\n\nAdjusted.", Some("step-5"));
                turn.reply(1, natural());
                wait_ended(&turn.h.events, 1).await;
                assert_eq!(
                    turn.rows(),
                    vec![
                        assistant_pair("Original."),
                        thinking_pair("Reconsidering."),
                        assistant_pair("\n\nAdjusted."),
                    ]
                );
                assert_eq!(
                    turn.entry_ids(),
                    vec![Value::Null, Value::Null, json!("step-5")]
                );
                assert_finished(&turn, Some("\n\nAdjusted."));
            } else {
                turn.h.agent.update(
                    &turn.id,
                    json!({
                        "sessionUpdate": "tool_call",
                        "toolCallId": "read-1",
                        "name": "read_file",
                        "rawInput": { "Path": "notes.txt" },
                    }),
                );
                turn.reply(1, natural());
                wait_ended(&turn.h.events, 1).await;
                assert_eq!(
                    turn.row_keys(),
                    vec![json!("Original."), json!("Reconsidering."), json!("read-1"),]
                );
                assert_eq!(turn.entry_ids(), nulls(3));
                assert_finished(&turn, None);
            }
            turn.shutdown().await;
        }
    })
    .await;
}

#[tokio::test]
async fn post_steer_thought_only_has_no_final_answer_unlike_unsteered() {
    support::bounded(async {
        let steered = WireTurn::open().await;
        steered.text_id("A text.", Some("step-3"));
        steered.submits_steer_after(1, natural()).await;
        steered.thought_id("New-id thought.", Some("step-5"));
        steered.reply(1, natural());
        wait_ended(&steered.h.events, 1).await;
        assert_eq!(
            steered.rows(),
            vec![assistant_pair("A text."), thinking_pair("New-id thought.")]
        );
        assert_eq!(steered.entry_ids(), nulls(2));
        assert_finished(&steered, None);
        steered.shutdown().await;

        let unsteered = WireTurn::open().await;
        unsteered.text_id("A text.", Some("step-3"));
        unsteered.thought_id("New-id thought.", Some("step-5"));
        unsteered.reply(0, natural());
        wait_ended(&unsteered.h.events, 1).await;
        assert_eq!(
            unsteered.rows(),
            vec![thinking_pair("New-id thought."), assistant_pair("A text.")]
        );
        assert_eq!(unsteered.entry_ids(), vec![Value::Null, json!("step-3")]);
        assert_finished(&unsteered, Some("A text."));
        unsteered.shutdown().await;
    })
    .await;
}

#[tokio::test]
async fn publishes_held_answer_without_fork_when_no_successor_answer() {
    support::bounded(async {
        let turn = WireTurn::open().await;
        turn.text_id("Held progress.", Some("step-3"));
        turn.submits_steer_after(1, natural()).await;
        assert!(turn.rows().is_empty());
        turn.reply(1, natural());
        wait_ended(&turn.h.events, 1).await;
        assert_eq!(turn.rows(), vec![assistant_pair("Held progress.")]);
        assert_eq!(turn.entry_ids(), vec![Value::Null]);
        assert_finished(&turn, None);
        turn.shutdown().await;

        let reversed = WireTurn::open().await;
        reversed.text_id("Held progress.", Some("step-3"));
        reversed.submits_steer_after(1, natural()).await;
        assert!(reversed.rows().is_empty());
        let steering2 = launch(reversed.steer());
        reversed.wait_for_prompts(3).await;
        reversed.reply(2, natural());
        reversed.reply(1, bare());
        assert_eq!(
            joined(steering2).await.expect("steer settles"),
            AgentSteerResult::Accepted
        );
        reversed.wait_for_drain().await;
        assert_eq!(reversed.rows(), vec![assistant_pair("Held progress.")]);
        assert_eq!(reversed.entry_ids(), vec![Value::Null]);
        assert_finished(&reversed, None);
        reversed.shutdown().await;
    })
    .await;
}

#[tokio::test]
async fn resolves_held_answer_as_original_on_refusal_after_predecessor_before_write() {
    support::bounded(async {
        let turn = WireTurn::open().await;
        turn.text_id("Original answer.", Some("step-3"));
        let flush = Deferred::<usize>::new();
        turn.h.agent.prompt_flush.replace(Some(flush.clone()));
        let steering = launch(turn.steer());
        turn.wait_for_prompts(2).await;
        let agent = turn.h.agent.clone();
        agent.batch_output(|| {
            agent.reply_to_prompt(0, natural());
            agent.reply_to_prompt(1, rpc_error(AGY_STEER_REFUSAL));
            turn.thought_id("Late thought.", None);
        });
        let refused = joined(steering).await.expect("steer settles");
        assert_eq!(
            pick(&steer_json(&refused), &["kind", "reason"]),
            json!({ "kind": "rejected", "reason": "turn-not-steerable" })
        );
        flush.resolve(0);
        turn.wait_for_drain().await;

        assert_eq!(
            turn.rows(),
            vec![
                assistant_pair("Original answer."),
                thinking_pair("Late thought.")
            ]
        );
        assert_eq!(turn.entry_ids(), nulls(2));
        assert_finished(&turn, Some("Original answer."));
        turn.shutdown().await;
    })
    .await;
}

#[tokio::test]
async fn preserves_full_provisional_answer_on_same_id_suffix_before_refusal() {
    support::bounded(async {
        for thought_suffix in [false, true] {
            let turn = WireTurn::open().await;
            turn.text_id(OPENING, Some("step-3"));
            let flush = Deferred::<usize>::new();
            turn.h.agent.prompt_flush.replace(Some(flush.clone()));
            let steering = launch(turn.steer());
            turn.wait_for_prompts(2).await;
            let agent = turn.h.agent.clone();
            agent.batch_output(|| {
                agent.reply_to_prompt(0, natural());
                if thought_suffix {
                    turn.thought_id("Same-ID thought.", Some("step-3"));
                } else {
                    turn.text_id(CLOSING, Some("step-3"));
                }
                agent.reply_to_prompt(1, rpc_error(AGY_STEER_REFUSAL));
            });
            let refused = joined(steering).await.expect("steer settles");
            assert_eq!(
                pick(&steer_json(&refused), &["kind", "reason"]),
                json!({ "kind": "rejected", "reason": "turn-not-steerable" })
            );
            flush.resolve(0);
            turn.wait_for_drain().await;

            if thought_suffix {
                assert_eq!(
                    turn.rows(),
                    vec![thinking_pair("Same-ID thought."), assistant_pair(OPENING)]
                );
                assert_eq!(turn.entry_ids(), nulls(2));
                assert_finished(&turn, Some(OPENING));
            } else {
                assert_eq!(turn.rows(), vec![assistant_pair(FULL)]);
                assert_eq!(turn.entry_ids(), vec![Value::Null]);
                assert_finished(&turn, Some(FULL));
            }
            turn.shutdown().await;
        }
    })
    .await;
}

#[tokio::test]
async fn publishes_held_answer_once_without_fork_after_second_steer_refused() {
    support::bounded(async {
        for (refusal_first, second_answer) in
            [(false, None), (true, None), (false, Some("Second."))]
        {
            let turn = WireTurn::open().await;
            turn.text_id("Held progress.", Some("step-3"));
            turn.submits_steer_after(1, natural()).await;
            assert!(turn.rows().is_empty());
            let mut expected_rows = vec![assistant_pair("Held progress.")];
            let mut expected_entries = vec![Value::Null];
            if let Some(second_answer) = second_answer {
                turn.text_id(second_answer, Some("step-5"));
                expected_rows.push(assistant_pair(second_answer));
                expected_entries.push(Value::Null);
            }
            let flush = Deferred::<usize>::new();
            turn.h.agent.prompt_flush.replace(Some(flush.clone()));
            let steering2 = launch(turn.steer());
            turn.wait_for_prompts(3).await;
            let agent = turn.h.agent.clone();
            agent.batch_output(|| {
                if refusal_first {
                    agent.reply_to_prompt(2, rpc_error(AGY_STEER_REFUSAL));
                    agent.reply_to_prompt(1, natural());
                } else {
                    agent.reply_to_prompt(1, natural());
                    agent.reply_to_prompt(2, rpc_error(AGY_STEER_REFUSAL));
                }
            });
            let refused2 = joined(steering2).await.expect("steer 2 settles");
            assert!(matches!(refused2, AgentSteerResult::Rejected { .. }));
            flush.resolve(0);
            turn.wait_for_drain().await;

            assert_eq!(turn.rows(), expected_rows);
            assert_eq!(turn.entry_ids(), expected_entries);
            assert_finished(&turn, second_answer);
            turn.shutdown().await;
        }
    })
    .await;
}

#[tokio::test]
async fn keeps_original_prompt_in_charge_on_refusal_before_predecessor() {
    support::bounded(async {
        let turn = WireTurn::open().await;
        turn.text_id("Original answer.", Some("step-3"));
        let flush = Deferred::<usize>::new();
        turn.h.agent.prompt_flush.replace(Some(flush.clone()));
        let steering = launch(turn.steer());
        turn.wait_for_prompts(2).await;
        turn.reply(1, rpc_error(AGY_STEER_REFUSAL));
        let refused = joined(steering).await.expect("steer settles");
        assert_eq!(
            pick(&steer_json(&refused), &["kind", "reason"]),
            json!({ "kind": "rejected", "reason": "turn-not-steerable" })
        );
        flush.resolve(0);
        assert!(turn.h.runtime.is_running(&turn.id));
        assert!(run_ended(&turn.h.events).is_empty());
        assert!(turn.rows().is_empty());

        turn.reply(0, natural());
        wait_ended(&turn.h.events, 1).await;
        assert_eq!(turn.rows(), vec![assistant_pair("Original answer.")]);
        assert_eq!(turn.entry_ids(), vec![Value::Null]);
        assert_finished(&turn, Some("Original answer."));
        turn.shutdown().await;
    })
    .await;
}

#[tokio::test]
async fn deferred_tools_keep_native_order_with_provisional_answer() {
    support::bounded(async {
        let after_text = WireTurn::open().await;
        after_text.text_id("Before tools.", Some("step-3"));
        after_text.submits_steer_after(1, natural()).await;
        assert!(after_text.rows().is_empty());
        after_text
            .h
            .agent
            .update(&after_text.id, tool_call("defer-1", "send_message"));
        after_text.h.agent.update(
            &after_text.id,
            json!({
                "sessionUpdate": "tool_call",
                "toolCallId": "read-1",
                "name": "read_file",
                "rawInput": { "Path": "notes.txt" },
            }),
        );
        after_text.reply(1, natural());
        wait_ended(&after_text.h.events, 1).await;
        assert_eq!(
            after_text.row_keys(),
            vec![json!("Before tools."), json!("defer-1"), json!("read-1")]
        );
        assert_eq!(after_text.entry_ids(), nulls(3));
        assert_finished(&after_text, None);
        after_text.shutdown().await;

        let before_text = WireTurn::open().await;
        before_text
            .h
            .agent
            .update(&before_text.id, tool_call("defer-1", "send_message"));
        before_text.text_id("First answer.", Some("step-3"));
        before_text.submits_steer_after(1, natural()).await;
        assert!(before_text.rows().is_empty());
        before_text.text_id("\n\nNext message.", Some("step-5"));
        before_text.reply(1, natural());
        wait_ended(&before_text.h.events, 1).await;
        assert_eq!(
            before_text.row_keys(),
            vec![
                json!("defer-1"),
                json!("First answer."),
                json!("\n\nNext message.")
            ]
        );
        assert_eq!(
            before_text.entry_ids(),
            vec![Value::Null, Value::Null, json!("step-5")]
        );
        assert_finished(&before_text, Some("\n\nNext message."));
        before_text.shutdown().await;
    })
    .await;
}

#[tokio::test]
async fn repeated_overlaps_share_one_provisional_decision() {
    support::bounded(async {
        let turn = WireTurn::open().await;
        turn.text_id(OPENING, Some("step-3"));
        turn.submits_steer_after(1, natural()).await;
        assert!(turn.rows().is_empty());
        turn.submits_steer_after(2, natural()).await;
        assert!(turn.rows().is_empty());

        turn.text_id(CLOSING, Some("step-3"));
        turn.reply(2, natural());
        wait_ended(&turn.h.events, 1).await;

        assert_eq!(turn.rows(), vec![assistant_pair(FULL)]);
        assert_eq!(turn.entry_ids(), vec![json!("step-3")]);
        assert_finished(&turn, Some(FULL));
        turn.shutdown().await;

        let bare_end = WireTurn::open().await;
        bare_end.text_id("Held progress.", Some("step-3"));
        bare_end.submits_steer_after(1, natural()).await;
        assert!(bare_end.rows().is_empty());
        bare_end.submits_steer_after(2, bare()).await;
        assert!(bare_end.rows().is_empty());
        bare_end.reply(2, natural());
        wait_ended(&bare_end.h.events, 1).await;

        assert_eq!(bare_end.rows(), vec![assistant_pair("Held progress.")]);
        assert_eq!(bare_end.entry_ids(), vec![Value::Null]);
        assert_finished(&bare_end, None);
        bare_end.shutdown().await;
    })
    .await;
}

#[tokio::test]
async fn preserves_idless_hard_separation_and_bare_fallback() {
    support::bounded(async {
        for (predecessor, first_id, second_id, immediate, joins) in [
            (natural(), None, Some("step-5"), true, false),
            (natural(), Some("step-3"), None, false, false),
            (bare(), Some("step-1"), Some("step-3"), false, false),
            (bare(), Some("step-1"), Some("step-1"), false, true),
            (bare(), Some("step-1"), None, false, true),
        ] {
            let turn = WireTurn::open().await;
            turn.text_id("First.", first_id);
            turn.submits_steer_after(1, predecessor).await;
            if immediate {
                assert_eq!(turn.rows(), vec![assistant_pair("First.")]);
            } else {
                assert!(turn.rows().is_empty());
            }
            turn.text_id("Second.", second_id);
            turn.reply(1, natural());
            wait_ended(&turn.h.events, 1).await;
            if joins {
                assert_eq!(turn.rows(), vec![assistant_pair("First.Second.")]);
                assert_eq!(turn.entry_ids(), vec![json!(second_id)]);
                assert_finished(&turn, Some("First.Second."));
            } else {
                assert_eq!(
                    turn.rows(),
                    vec![assistant_pair("First."), assistant_pair("Second.")]
                );
                assert_eq!(turn.entry_ids(), vec![Value::Null, json!(second_id)]);
                assert_finished(&turn, Some("Second."));
            }
            turn.shutdown().await;
        }
    })
    .await;
}

#[tokio::test]
async fn preserves_held_answer_once_on_stop_and_failure() {
    support::bounded(async {
        let failed = WireTurn::open().await;
        failed.text_id("Before failure.", Some("step-3"));
        failed.submits_steer_after(1, natural()).await;
        assert!(failed.rows().is_empty());
        failed.reply(1, rpc_error("Successor failed."));
        failed.wait_for_drain().await;
        assert_eq!(
            failed.rows(),
            vec![
                assistant_pair("Before failure."),
                json!(["error", "Successor failed."]),
            ]
        );
        assert_eq!(failed.entry_ids(), nulls(2));
        let ended = run_ended(&failed.h.events);
        assert_eq!(ended.len(), 1);
        assert_eq!(ended[0]["outcome"], json!("failed"));
        assert!(ended[0].get("finalResponse").is_none());
        failed.shutdown().await;

        let stopped = WireTurn::open().await;
        stopped.text_id("Before stop.", Some("step-3"));
        stopped.submits_steer_after(1, natural()).await;
        assert!(stopped.rows().is_empty());
        stopped.h.agent.cancel_reply.set(CancelReply::Ignored);
        assert!(stopped.h.runtime.abort(&stopped.id));
        stopped.reply(1, json!({ "result": { "stopReason": "cancelled" } }));
        stopped.wait_for_drain().await;
        assert_eq!(stopped.rows(), vec![assistant_pair("Before stop.")]);
        assert_eq!(stopped.entry_ids(), vec![Value::Null]);
        assert!(run_ended(&stopped.h.events).is_empty());
        stopped.shutdown().await;
    })
    .await;
}

#[tokio::test]
async fn keeps_provisional_answer_intact_on_stop_before_predecessor() {
    support::bounded(async {
        let turn = WireTurn::open().await;
        turn.text_id(OPENING, Some("step-3"));
        let steering = launch(turn.steer());
        turn.wait_for_prompts(2).await;
        turn.h.agent.cancel_reply.set(CancelReply::Ignored);
        assert!(turn.h.runtime.abort(&turn.id));
        let agent = turn.h.agent.clone();
        agent.batch_output(|| {
            agent.reply_to_prompt(0, natural());
            turn.text_id(CLOSING, Some("step-3"));
            agent.reply_to_prompt(1, json!({ "result": { "stopReason": "cancelled" } }));
        });
        let _ = joined(steering).await;
        turn.wait_for_drain().await;

        assert_eq!(turn.rows(), vec![assistant_pair(FULL)]);
        assert_eq!(turn.entry_ids(), vec![Value::Null]);
        assert!(run_ended(&turn.h.events).is_empty());
        turn.shutdown().await;
    })
    .await;
}
