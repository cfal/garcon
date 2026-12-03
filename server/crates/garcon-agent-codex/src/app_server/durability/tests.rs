use super::*;

#[tokio::test(start_paused = true)]
async fn observes_a_rollout_at_seven_ms_when_the_file_appears_at_three() {
    let started = Instant::now();
    let appears_after = Duration::from_millis(3);
    let result = wait_for_materialized_thread_with(
        "thread-1",
        Some("rollout.jsonl"),
        MaterializedThreadOptions::default(),
        async |path| {
            assert_eq!(path, "rollout.jsonl");
            started.elapsed() >= appears_after
        },
    )
    .await;

    assert_eq!(result.unwrap(), "rollout.jsonl");
    assert_eq!(started.elapsed(), Duration::from_millis(7));
}

#[tokio::test(start_paused = true)]
async fn falls_back_to_the_normal_interval_but_stops_at_the_materialization_deadline() {
    let options = MaterializedThreadOptions::default();
    let timeout = options.timeout;
    let interval = options.poll_interval;
    let started = Instant::now();
    let mut probes = Vec::new();
    let result =
        wait_for_materialized_thread_with("thread-1", Some("missing.jsonl"), options, async |_| {
            probes.push(started.elapsed());
            false
        })
        .await;

    assert_eq!(
        result.unwrap_err().to_string(),
        "Codex thread thread-1 did not materialize transcript at missing.jsonl"
    );
    assert_eq!(started.elapsed(), timeout);
    assert_eq!(probes[7] - probes[6], interval);
}

#[tokio::test(start_paused = true)]
async fn probes_after_a_late_final_wake() {
    let timeout = Duration::from_millis(1);
    let appeared_at = timeout - Duration::from_micros(100);
    let late_wake = timeout + Duration::from_micros(300);
    let started = Instant::now();
    let wait = wait_for_materialized_thread_with(
        "thread-1",
        Some("rollout.jsonl"),
        MaterializedThreadOptions {
            timeout,
            ..Default::default()
        },
        async |_| started.elapsed() >= appeared_at,
    );
    tokio::pin!(wait);
    assert!(futures::poll!(wait.as_mut()).is_pending());

    tokio::time::advance(late_wake).await;

    assert_eq!(wait.await.unwrap(), "rollout.jsonl");
    assert_eq!(started.elapsed(), late_wake);
}
