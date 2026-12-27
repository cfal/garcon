use std::time::{Duration, Instant};

use garcon_contract::script::{
    ScriptAnswer, ScriptCall, ScriptCallResult, ScriptOutcome, ScriptReturn, ScriptStepReply,
    ScriptValue,
};
use garcon_link::rpc_lane::RpcLane;

use crate::{
    remote_fault_test,
    support::remote_faults::{Fixture, Frames, in_both_directions},
};

use super::request;

const CHAT: &str = "1700000000000001";
const SAMPLES: usize = 10;

struct Sample {
    elapsed: Duration,
    primary: Duration,
    request_bytes: usize,
    reply_bytes: usize,
    largest_request_bytes: usize,
}

struct Observed {
    requests: Frames,
    replies: Frames,
    primary: Frames,
}

remote_fault_test! {
#[ignore = "opt-in paired transport benchmark with synthetic delay"]
async fn script_step_paired_latency_matrix() {
    in_both_directions(async |fixture| {
        let direction = if fixture.controller.is_dialer() { "controller-dials" } else { "executor-dials" };
        let worker = fixture.client.get_info(None).await.unwrap().instance_id;
        let mut observed = Observed {
            requests: fixture.from_controller.hold("request", "script.step"),
            replies: fixture.from_worker.hold("result", "script.step"),
            primary: fixture.from_controller.observe("request", "execution.runningSessions"),
        };
        sample(fixture, &mut observed, &worker, 0, Duration::ZERO).await;
        for count in [0, 1, 4, 16] {
            for millis in [0, 50] {
                let one_way = Duration::from_millis(millis);
                let mut samples = Vec::with_capacity(SAMPLES);
                for _ in 0..SAMPLES {
                    samples.push(sample(fixture, &mut observed, &worker, count, one_way).await);
                }
                report(direction, count, one_way, &samples);
            }
        }
    }).await;
}
}

async fn sample(
    fixture: &Fixture,
    observed: &mut Observed,
    worker: &str,
    calls: u32,
    one_way: Duration,
) -> Sample {
    let primary_id = fixture.controller.current().unwrap().id.clone();
    let bulk_id = fixture.controller.bulk().unwrap().id.clone();
    let mut step = request(&format!(
        "n = 0\nfor i in range({calls}):\n    if chat_id() == '{CHAT}':\n        n += 1\nreturn n"
    ));
    let evaluate = async {
        for index in 0..=calls {
            let reply = fixture
                .client
                .step_script(worker, step.clone(), None)
                .await
                .unwrap();
            if index == calls {
                assert_eq!(
                    reply,
                    ScriptStepReply::Done {
                        result: ScriptReturn::Value(ScriptValue::Number(i64::from(calls).into())),
                        chat_data: None,
                    }
                );
            } else {
                assert_eq!(
                    reply,
                    ScriptStepReply::Need {
                        chat_data: None,
                        index,
                        call: ScriptCall::ChatId
                    }
                );
                step.answers.push(ScriptAnswer {
                    index,
                    call_digest: ScriptCall::ChatId.digest().unwrap(),
                    outcome: ScriptOutcome::Success(ScriptCallResult::ChatId {
                        chat_id: CHAT.into(),
                    }),
                });
            }
        }
    };
    let transport = async {
        let mut primary = Duration::ZERO;
        let mut request_bytes = 0;
        let mut reply_bytes = 0;
        let mut largest_request_bytes = 0;
        for index in 0..=calls {
            let sent = observed.requests.recv().await.unwrap();
            assert_eq!(sent.session.lane, RpcLane::Bulk);
            assert_eq!(sent.session.id, bulk_id);
            assert_eq!(sent.session.primary_session_id, primary_id);
            request_bytes += sent.encoded_len();
            largest_request_bytes = largest_request_bytes.max(sent.encoded_len());
            if index == 0 {
                let measure_primary = async {
                    let started = Instant::now();
                    fixture.round_trip().await;
                    started.elapsed()
                };
                (primary, ()) = tokio::join!(measure_primary, delay(one_way));
                let primary_call = observed.primary.recv().await.unwrap();
                assert_eq!(primary_call.session.lane, RpcLane::Primary);
                assert_eq!(primary_call.session.id, primary_id);
            } else {
                delay(one_way).await;
            }
            sent.release();

            let received = observed.replies.recv().await.unwrap();
            assert_eq!(received.session.lane, RpcLane::Bulk);
            assert_eq!(received.session.id, bulk_id);
            assert_eq!(received.session.primary_session_id, primary_id);
            reply_bytes += received.encoded_len();
            delay(one_way).await;
            received.release();
        }
        (primary, request_bytes, reply_bytes, largest_request_bytes)
    };
    let started = Instant::now();
    let ((), (primary, request_bytes, reply_bytes, largest_request_bytes)) =
        tokio::join!(evaluate, transport);
    let elapsed = started.elapsed();
    assert!(observed.requests.try_recv().is_err());
    assert!(observed.replies.try_recv().is_err());
    assert!(observed.primary.try_recv().is_err());
    Sample {
        elapsed,
        primary,
        request_bytes,
        reply_bytes,
        largest_request_bytes,
    }
}

async fn delay(duration: Duration) {
    if !duration.is_zero() {
        tokio::time::sleep(duration).await;
    }
}

fn report(direction: &str, calls: u32, one_way: Duration, samples: &[Sample]) {
    fn quantiles(mut values: Vec<f64>) -> (f64, f64) {
        values.sort_by(f64::total_cmp);
        let middle = values.len() / 2;
        let median = if values.len().is_multiple_of(2) {
            (values[middle - 1] + values[middle]) / 2.0
        } else {
            values[middle]
        };
        (median, values[(95 * values.len()).div_ceil(100) - 1])
    }
    let ms = |value: Duration| value.as_secs_f64() * 1000.0;
    let (elapsed_median, elapsed_p95) =
        quantiles(samples.iter().map(|sample| ms(sample.elapsed)).collect());
    let (primary_median, primary_p95) =
        quantiles(samples.iter().map(|sample| ms(sample.primary)).collect());
    let bytes = |get: fn(&Sample) -> usize| {
        let values = samples.iter().map(get);
        (values.clone().min().unwrap(), values.max().unwrap())
    };
    let (request_min, request_max) = bytes(|sample| sample.request_bytes);
    let (reply_min, reply_max) = bytes(|sample| sample.reply_bytes);
    let (_, largest_request) = bytes(|sample| sample.largest_request_bytes);
    println!(
        "script_step {direction} calls={calls} rpc={} samples={} added_rtt_ms={} elapsed_ms_p50={elapsed_median:.2} elapsed_ms_p95={elapsed_p95:.2} primary_ms_p50={primary_median:.2} primary_ms_p95={primary_p95:.2} request_bytes={request_min}..{request_max} reply_bytes={reply_min}..{reply_max} largest_request_bytes={largest_request}",
        calls + 1,
        samples.len(),
        2 * one_way.as_millis(),
    );
}
