#[cfg(target_os = "linux")]
#[tokio::test(start_paused = true)]
async fn timeout_escalates_to_sigkill_and_reaps_the_whole_process_group() {
    use std::rc::Rc;

    use garcon_cases::fixtures::write_executable;
    use garcon_test_doubles::TestEnvironment;
    use tokio::task::LocalSet;

    use super::*;

    LocalSet::new()
        .run_until(async {
            let directory = tempfile::tempdir().unwrap();
            let binary = directory.path().join("cursor-agent");
            write_executable(
                &binary,
                br#"#!/bin/sh
trap '' TERM
(trap '' TERM; : > "$0.ready"; exec sleep 30) &
printf '%s\n' "$!" > "$0.child"
printf '%s\n' "$$" > "$0.leader"
wait
"#,
                0o700,
            )
            .unwrap();
            let config = CursorConfig::new(Rc::new(TestEnvironment::new([(
                "GARCON_CURSOR_BINARY",
                binary.to_str().unwrap(),
            )])));
            let pending = output(&config, &["models"], Duration::from_secs(5));
            tokio::pin!(pending);
            assert!(futures::poll!(pending.as_mut()).is_pending());
            let mut pids = (None, None);
            let mut polls = 0;
            while pids.0.is_none() || pids.1.is_none() || !binary.with_extension("ready").exists() {
                pids = (
                    std::fs::read_to_string(binary.with_extension("leader"))
                        .ok()
                        .and_then(|pid| pid.trim().parse::<i32>().ok()),
                    std::fs::read_to_string(binary.with_extension("child"))
                        .ok()
                        .and_then(|pid| pid.trim().parse::<i32>().ok()),
                );
                if pids.0.is_none() || pids.1.is_none() || !binary.with_extension("ready").exists()
                {
                    polls += 1;
                    assert!(polls < 10_000, "Cursor fixture did not start");
                    tokio::task::yield_now().await;
                }
            }
            tokio::time::advance(Duration::from_secs(5)).await;
            assert!(futures::poll!(pending.as_mut()).is_pending());
            tokio::time::advance(TERMINATION_GRACE).await;
            let output = {
                let mut reaps = 0;
                loop {
                    if let std::task::Poll::Ready(result) = futures::poll!(pending.as_mut()) {
                        break result.unwrap();
                    }
                    reaps += 1;
                    assert!(reaps < 10_000, "Cursor process group was not reaped");
                    tokio::task::yield_now().await;
                }
            };
            assert_eq!(output.exit.unwrap(), 137);
            for pid in [pids.0.unwrap(), pids.1.unwrap()] {
                let gone = match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
                    Ok(stat) => stat
                        .rsplit_once(") ")
                        .is_some_and(|(_, fields)| fields.starts_with('Z')),
                    Err(_) => true,
                };
                assert!(gone, "Cursor process {pid} survived discovery cleanup");
            }
        })
        .await;
}
