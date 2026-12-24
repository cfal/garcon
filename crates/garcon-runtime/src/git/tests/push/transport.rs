use std::{process::Stdio, time::Duration};

use tokio::{
    io::{AsyncBufReadExt, BufReader},
    time::timeout,
};

use super::*;

#[tokio::test]
async fn does_not_replay_a_push_after_acknowledgment_loss() {
    LocalSet::new().run_until(async {
        let fixture = Fixture::new("remote.git").await;
        unconfirmed(fixture.publish(Some("missing"), None).await, &[]);
        assert_eq!(fixture.list_refs(&fixture.origin).await, "");
        fixture.hook(&fixture.project, "pre-push", "echo run >> .git/push-attempts\necho 'skipping index.lock check' >&2").await;
        fixture.run(&[
            "config", "remote.origin.receivepack",
            r#"sh -c 'git receive-pack --stateless-rpc --advertise-refs "$1" && exec git receive-pack --stateless-rpc "$1" >/dev/null' --"#,
        ]).await;
        unconfirmed(fixture.publish(None, None).await, &[]);
        assert_eq!(fixture.list_refs(&fixture.origin).await, format!("refs/heads/main {}\n", fixture.tip().await));
        assert_eq!(fs::read_to_string(fixture.project.join(".git/push-attempts")).await.unwrap(), "run\n");
    }).await;
}

#[tokio::test]
async fn does_not_infer_whether_a_smart_http_receiver_applied_a_failed_push() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new("remote.git").await;
            let http_repo = fixture.bare("http.git").await;
            let mut server = Command::new("bun")
                .arg(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/tests/fixtures/git-receive-http.ts"
                ))
                .arg(&http_repo)
                .env_clear()
                .envs(fixture.environment.iter().cloned())
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::inherit())
                .kill_on_drop(true)
                .spawn()
                .unwrap();
            let mut url = String::new();
            let stdout = server.stdout.take().unwrap();
            assert!(
                timeout(
                    Duration::from_secs(5),
                    BufReader::new(stdout).read_line(&mut url)
                )
                .await
                .unwrap()
                .unwrap()
                    > 0
            );
            let url = url.trim();
            assert!(url.starts_with("http://127.0.0.1:"));

            fixture
                .run(&["remote", "add", "http", &format!("{url}/unavailable")])
                .await;
            unconfirmed(fixture.publish(Some("http"), None).await, &[]);
            assert_eq!(fixture.list_refs(&http_repo).await, "");
            fixture.run(&["remote", "set-url", "http", url]).await;
            unconfirmed(fixture.publish(Some("http"), None).await, &[]);
            assert_eq!(
                fixture.list_refs(&http_repo).await,
                format!("refs/heads/main {}\n", fixture.tip().await)
            );

            fixture
                .run(&["commit", "--allow-empty", "-m", "Advance HTTP receiver"])
                .await;
            fixture.hook(&fixture.origin, "update", "exit 1").await;
            fixture
                .push_urls(&[fixture.origin.to_str().unwrap(), url])
                .await;
            unconfirmed(
                fixture.publish(None, None).await,
                &["[remote rejected] (hook declined)"],
            );
            assert_eq!(fixture.list_refs(&fixture.origin).await, "");
            assert_eq!(
                fixture.list_refs(&http_repo).await,
                format!("refs/heads/main {}\n", fixture.tip().await)
            );
            drop(server.stdin.take());
            assert!(
                timeout(Duration::from_secs(5), server.wait())
                    .await
                    .unwrap()
                    .unwrap()
                    .success()
            );
        })
        .await;
}

#[tokio::test]
async fn pushes_the_branch_attached_to_the_selected_linked_worktree() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new("remote.git").await;
            let linked = fixture.root.path().join("linked");
            fixture
                .run(&["worktree", "add", "-b", "side", linked.to_str().unwrap()])
                .await;
            fixture
                .at(&linked, &["commit", "--allow-empty", "-m", "Linked tip"])
                .await;
            require_error(
                fixture.publish_at(&linked, None, Some("main"), None).await,
                Code::GIT_INVALID_INPUT,
            );
            assert_eq!(fixture.list_refs(&fixture.origin).await, "");
            assert!(
                fixture
                    .publish_at(&linked, None, Some("side"), None)
                    .await
                    .unwrap()
                    .success
            );
            assert_eq!(
                fixture.list_refs(&fixture.origin).await,
                format!("refs/heads/side {}\n", fixture.oid(&linked, "HEAD").await)
            );
        })
        .await;
}

#[tokio::test]
async fn publishes_the_named_submodule_branch_when_on_demand_recursion_is_configured() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new("remote.git").await;
            let child_remote = fixture.bare("child.git").await;
            let remote = child_remote.to_str().unwrap();
            fixture.run(&["push", remote, "refs/heads/main"]).await;
            fixture.run(&["submodule", "add", remote, "module"]).await;
            fixture.run(&["commit", "-m", "Add submodule"]).await;
            let child = fixture.project.join("module");
            fixture
                .at(
                    &child,
                    &[
                        "-c",
                        "user.name=Test",
                        "-c",
                        "user.email=test@example.invalid",
                        "commit",
                        "--allow-empty",
                        "-m",
                        "Advance child",
                    ],
                )
                .await;
            fixture.run(&["add", "module"]).await;
            fixture.run(&["commit", "-m", "Update submodule"]).await;
            fixture
                .run(&["config", "push.recurseSubmodules", "on-demand"])
                .await;
            assert!(fixture.publish(None, None).await.unwrap().success);
            assert_eq!(
                fixture.list_refs(&fixture.origin).await,
                format!("refs/heads/main {}\n", fixture.tip().await)
            );
            assert_eq!(
                fixture.list_refs(&child_remote).await,
                format!("refs/heads/main {}\n", fixture.oid(&child, "HEAD").await)
            );
        })
        .await;
}
