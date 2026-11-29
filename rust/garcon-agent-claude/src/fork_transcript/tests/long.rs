use std::{cell::RefCell, future::Future, time::Duration};

use garcon_base::{
    event_loop::report_slow_steps,
    event_loop_stalls::{ActivityTracker, EventLoopStall, EventLoopStallOptions},
};
use tokio::task::LocalSet;

use super::*;

const PAIRS: usize = 20_000;
const MAX_GAP_MS: f64 = 50.0;
const SAMPLE_MS: f64 = 1.0;
const SOURCE: &str = "synthetic-source";
const TARGET: &str = "synthetic-target";
const START: &str = "2026-01-01T00:00:00.000Z";

fn transcript() -> ForkTranscriptTransformInput {
    let start = date_parse(START).unwrap();
    let mut entries = Vec::with_capacity(PAIRS * 2);
    let mut parent = Value::Null;
    for index in 0..PAIRS {
        let timestamp = to_iso_string(start + index as i64 * 1_000).unwrap();
        let user_id = format!("00000000-0000-4000-8000-{:012}", index * 2);
        let assistant_id = format!("00000000-0000-4000-8000-{:012}", index * 2 + 1);
        entries.push(json!({
            "sessionId": SOURCE, "type": "user", "uuid": user_id, "parentUuid": parent, "timestamp": timestamp,
            "message": {"role": "user", "content": format!("Synthetic request {index} {}", "generic words ".repeat(40))},
        }).into());
        entries.push(json!({
            "sessionId": SOURCE, "type": "assistant", "uuid": assistant_id, "parentUuid": user_id, "timestamp": timestamp,
            "message": {"role": "assistant", "content": [{"type": "text", "text": format!("Synthetic response {index}")}]},
        }).into());
        parent = json!(assistant_id);
    }
    ForkTranscriptTransformInput {
        selected_entries: entries.clone(),
        source_entries: entries,
        source_agent_session_id: SOURCE.into(),
        target_agent_session_id: TARGET.into(),
    }
}

async fn track<F: Future>(label: &str, work: F) -> (F::Output, f64) {
    let tracker = Rc::new(ActivityTracker::default());
    let max = Rc::new(RefCell::new(None::<EventLoopStall>));
    let record = max.clone();
    let stop = tracker.monitor_event_loop_stalls(
        move |sample| {
            if record
                .borrow()
                .as_ref()
                .is_none_or(|max| max.stall_ms < sample.stall_ms)
            {
                *record.borrow_mut() = Some(sample);
            }
        },
        EventLoopStallOptions {
            interval_ms: Some(SAMPLE_MS),
            threshold_ms: Some(0.0),
        },
    );
    let slow_steps = Rc::new(RefCell::new(Vec::new()));
    let record_steps = slow_steps.clone();
    let stop_steps = report_slow_steps(Rc::new(move |operation, elapsed| {
        record_steps
            .borrow_mut()
            .push((operation.to_owned(), elapsed));
    }));
    tokio::time::sleep(Duration::from_millis(5)).await;
    let result = tracker.with_activity(label, work).await;
    tokio::time::sleep(Duration::from_millis(5)).await;
    stop();
    stop_steps();
    let max = max.borrow();
    eprintln!(
        "{label}: longest tracker sample {max:?}; slow steps {:?}",
        slow_steps.borrow()
    );
    (
        result,
        max.as_ref().map_or(0.0, |sample| sample.stall_ms) + SAMPLE_MS,
    )
}

#[tokio::test]
async fn transforms_and_digests_the_transcript_without_holding_the_event_loop_for_the_whole_of_it()
{
    LocalSet::new()
        .run_until(async {
            let sequence = Cell::new(0_u64);
            let fresh_id = move || {
                let next = sequence.get() + 1;
                sequence.set(next);
                format!("10000000-0000-4000-8000-{next:012}")
            };
            let clock = ManualClock::new(date_parse("2026-02-01T00:00:00.000Z").unwrap());
            let (forked, transform_gap) = track(
                "claude-fork-transform",
                transform_entries(transcript(), fresh_id, &clock),
            )
            .await;
            let forked = forked.unwrap();
            assert_eq!(forked.entries.len(), PAIRS * 2);
            assert!(
                forked
                    .entries
                    .iter()
                    .all(|entry| entry["sessionId"] == TARGET)
            );
            let sourced = forked.entries.into_iter().map(NativeSourced::new).collect();
            let rendered = convert_claude_entries(&sort_claude_entries(sourced)).unwrap();
            let messages: Vec<_> = rendered.into_iter().map(|row| row.value).collect();
            assert_eq!(messages.len(), PAIRS * 2);
            let (digest, digest_gap) =
                track("claude-fork-digest", claude_fork_semantic_digest(&messages)).await;
            assert_eq!(forked.expected_semantic_digest.unwrap(), digest.unwrap());
            assert!(
                transform_gap < MAX_GAP_MS,
                "fork transform gap: {transform_gap} ms"
            );
            assert!(digest_gap < MAX_GAP_MS, "fork digest gap: {digest_gap} ms");
        })
        .await;
}
