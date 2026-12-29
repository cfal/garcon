#[cfg(target_os = "linux")]
fn cursor_pid(path: &std::path::Path) -> Option<i32> {
    std::fs::read_to_string(path)
        .ok()?
        .strip_suffix('\n')?
        .parse()
        .ok()
}

#[cfg(target_os = "linux")]
async fn wait_for_cursor_leader(binary: &std::path::Path) -> i32 {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        if let Some(pid) = cursor_pid(&binary.with_extension("leader"))
            && binary.with_extension("ready").exists()
        {
            return pid;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "Cursor fixture did not start"
        );
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
}

#[cfg(target_os = "linux")]
async fn wait_for_cursor_exit(pid: i32) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(2500);
    loop {
        match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return,
            Err(error) => panic!("could not inspect Cursor process {pid}: {error}"),
            Ok(_) => {}
        }
        assert!(
            std::time::Instant::now() < deadline,
            "Cursor process {pid} was not reaped"
        );
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn timeout_escalates_to_sigkill_and_reaps_the_whole_process_group() {
    use std::rc::Rc;

    use garcon_agents_acp::shutdown::AcpShutdown;
    use garcon_agents_common::test_support::{GrandchildTerm, OwnedGrandchild};
    use garcon_cases::fixtures::write_executable;
    use garcon_test_doubles::TestEnvironment;
    use tokio::task::LocalSet;

    use super::{CursorConfig, Duration, output};

    LocalSet::new()
        .run_until(async {
            let directory = tempfile::tempdir().unwrap();
            let binary = directory.path().join("cursor-agent");
            let grandchild = OwnedGrandchild::default();
            let script = format!(
                "#!/bin/sh\ntrap '' TERM\n{}\n",
                grandchild.script(
                    GrandchildTerm::Ignore,
                    "printf '%s\\n' \"$$\" > \"$0.leader\"\n: > \"$0.ready\"\nwait"
                )
            );
            write_executable(&binary, script.as_bytes(), 0o700).unwrap();
            let shutdown = AcpShutdown::default();
            let config = CursorConfig::new(Rc::new(TestEnvironment::new([(
                "GARCON_CURSOR_BINARY",
                binary.to_str().unwrap(),
            )])))
            .with_shutdown(shutdown.clone());
            let pending = tokio::task::spawn_local({
                let config = config.clone();
                async move { output(&config, &["models"], Duration::from_millis(300)).await }
            });
            let leader = wait_for_cursor_leader(&binary).await;
            let error = tokio::time::timeout(Duration::from_secs(5), pending)
                .await
                .expect("Cursor discovery cleanup exceeded its real-time bound")
                .unwrap()
                .unwrap_err();
            assert_eq!(
                error.downcast_ref::<std::io::Error>().unwrap().kind(),
                std::io::ErrorKind::TimedOut
            );
            wait_for_cursor_exit(leader).await;
            tokio::time::timeout(Duration::from_millis(2500), grandchild.assert_gone())
                .await
                .expect("Cursor descendant survived explicit SIGKILL escalation");
            shutdown.stop().await.unwrap();
        })
        .await;
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn sigterm_trapping_exit_zero_still_returns_timed_out() {
    use std::rc::Rc;

    use garcon_agents_acp::shutdown::AcpShutdown;
    use garcon_agents_common::test_support::{GrandchildTerm, OwnedGrandchild};
    use garcon_cases::fixtures::write_executable;
    use garcon_test_doubles::TestEnvironment;
    use tokio::task::LocalSet;

    use super::{CursorConfig, Duration, output};

    LocalSet::new()
        .run_until(async {
            let directory = tempfile::tempdir().unwrap();
            let binary = directory.path().join("cursor-agent");
            let grandchild = OwnedGrandchild::default();
            let script = format!(
                "#!/bin/sh\ntrap 'printf trapped > \"$0.trapped\"; exit 0' TERM\n{}\n",
                grandchild.script(
                    GrandchildTerm::Default,
                    "printf '%s\\n' \"$$\" > \"$0.leader\"\n: > \"$0.ready\"\nwait"
                )
            );
            write_executable(&binary, script.as_bytes(), 0o700).unwrap();
            let shutdown = AcpShutdown::default();
            let config = CursorConfig::new(Rc::new(TestEnvironment::new([(
                "GARCON_CURSOR_BINARY",
                binary.to_str().unwrap(),
            )])))
            .with_shutdown(shutdown.clone());
            let pending = tokio::task::spawn_local({
                let config = config.clone();
                async move { output(&config, &["models"], Duration::from_millis(300)).await }
            });
            let leader = wait_for_cursor_leader(&binary).await;
            let error = tokio::time::timeout(Duration::from_secs(5), pending)
                .await
                .expect("Cursor exit-zero wrapper was not bounded")
                .unwrap()
                .unwrap_err();
            assert_eq!(
                error.downcast_ref::<std::io::Error>().unwrap().kind(),
                std::io::ErrorKind::TimedOut
            );
            assert!(binary.with_extension("trapped").exists());
            wait_for_cursor_exit(leader).await;
            tokio::time::timeout(Duration::from_millis(2500), grandchild.assert_gone())
                .await
                .expect("Cursor exit-zero descendant survived cleanup");
            shutdown.stop().await.unwrap();
        })
        .await;
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn shutdown_cancels_execution_without_admitting_a_reopened_process() {
    use std::rc::Rc;

    use garcon_agents_acp::shutdown::AcpShutdown;
    use garcon_cases::fixtures::write_executable;
    use garcon_test_doubles::TestEnvironment;
    use tokio::task::LocalSet;

    use super::{CursorConfig, Duration, output};

    LocalSet::new()
        .run_until(async {
            let directory = tempfile::tempdir().unwrap();
            let binary = directory.path().join("cursor-agent");
            write_executable(
                &binary,
                br#"#!/bin/sh
printf '%s\n' "$$" > "$0.leader"
: > "$0.ready"
sleep 30 &
wait
"#,
                0o700,
            )
            .unwrap();
            let shutdown = AcpShutdown::default();
            let config = CursorConfig::new(Rc::new(TestEnvironment::new([(
                "GARCON_CURSOR_BINARY",
                binary.to_str().unwrap(),
            )])))
            .with_shutdown(shutdown.clone());
            let pending = tokio::task::spawn_local({
                let config = config.clone();
                async move { output(&config, &["models"], Duration::from_secs(30)).await }
            });
            let _leader = wait_for_cursor_leader(&binary).await;
            let stopping = tokio::task::spawn_local({
                let shutdown = shutdown.clone();
                async move { shutdown.stop().await }
            });
            assert!(pending.await.unwrap().is_err());
            stopping.await.unwrap().unwrap();
        })
        .await;
}
