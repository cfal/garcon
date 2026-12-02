use std::time::Duration;

use tokio::{io::AsyncReadExt, net::UnixListener, time::timeout};
use tokio_util::sync::CancellationToken;

use super::*;

#[tokio::test]
async fn does_not_update_or_confirm_a_git_expanded_destination_at_a_global_push_url() {
    LocalSet::new()
        .run_until(async {
            for (alias, other, joined_logs) in [
                ("refs/refs/heads/main", false, false),
                ("refs/heads/refs/heads/main", true, true),
                ("refs/remotes/refs/heads/main/HEAD", true, false),
            ] {
                let fixture = Fixture::new("exact.git").await;
                let exact = &fixture.origin;
                let ambiguous = fixture.bare("ambiguous.git").await;
                let last = if joined_logs {
                    Some(fixture.bare("last.git").await)
                } else {
                    None
                };
                fixture.run(&["remote", "remove", "origin"]).await;
                fixture
                    .run(&[
                        "config",
                        "--global",
                        "remote.origin.url",
                        exact.to_str().unwrap(),
                    ])
                    .await;
                for remote in [
                    Some(exact.as_path()),
                    Some(ambiguous.as_path()),
                    last.as_deref(),
                ]
                .into_iter()
                .flatten()
                {
                    fixture
                        .run(&[
                            "config",
                            "--global",
                            "--add",
                            "remote.origin.pushurl",
                            remote.to_str().unwrap(),
                        ])
                        .await;
                }
                let alias_spec = format!("HEAD:{alias}");
                let mut push = vec!["push", ambiguous.to_str().unwrap(), &alias_spec];
                if other {
                    push.push("HEAD:refs/heads/other");
                }
                fixture.run(&push).await;
                let before = fixture.list_refs(&ambiguous).await;
                fixture
                    .run(&["commit", "--allow-empty", "-m", "Advance main"])
                    .await;
                let published = format!("refs/heads/main {}\n", fixture.tip().await);
                if joined_logs {
                    fixture
                        .hook(&fixture.project, "pre-push", "printf 'checking refs: '")
                        .await;
                }
                require_error(
                    fixture.publish(None, Some("main")).await,
                    Code::GIT_MUTATION_OUTCOME_UNKNOWN,
                );
                assert_eq!(fixture.list_refs(exact).await, published);
                assert_eq!(fixture.list_refs(&ambiguous).await, before);
                if let Some(last) = last {
                    assert_eq!(fixture.list_refs(&last).await, published);
                }
            }
        })
        .await;
}

#[tokio::test]
async fn does_not_confirm_a_malformed_prefix_even_when_the_next_report_succeeds() {
    LocalSet::new()
        .run_until(async {
            for prefix in [
                "Done",
                "Build Done",
                "To unfinished\n=\trefs/heads/main:refs/heads/main\t[up to date]",
            ] {
                let fixture = Fixture::new("remote.git").await;
                fixture
                    .hook(
                        &fixture.project,
                        "pre-push",
                        &format!("printf '%s\\n' '{prefix}'\necho 'Hook completed' >&2"),
                    )
                    .await;
                unconfirmed(fixture.publish(None, None).await, &[]);
                assert_eq!(
                    fixture.list_refs(&fixture.origin).await,
                    format!("refs/heads/main {}\n", fixture.tip().await)
                );
            }
        })
        .await;
}

#[tokio::test]
async fn does_not_pair_a_hook_preview_row_with_a_skipped_destination() {
    LocalSet::new().run_until(async {
        let fixture = Fixture::new("remote.git").await;
        fixture.run(&["push", "origin", "HEAD:refs/heads/refs/heads/main", "HEAD:refs/heads/other"]).await;
        let before = fixture.list_refs(&fixture.origin).await;
        let preview = fixture.bare("preview.git").await;
        fixture.run(&["remote", "add", "preview", preview.to_str().unwrap()]).await;
        fixture.hook(&fixture.project, "pre-push", r"git push --no-verify --dry-run --porcelain preview refs/heads/main:refs/heads/main | awk -F '\t' 'NF == 3'").await;
        require_error(fixture.publish(None, None).await, Code::GIT_MUTATION_OUTCOME_UNKNOWN);
        assert_eq!(fixture.list_refs(&fixture.origin).await, before);
        assert_eq!(fixture.list_refs(&preview).await, "");
    }).await;
}

#[tokio::test]
async fn an_interrupted_push_reports_its_cancellation_and_only_complete_rejection_reasons() {
    LocalSet::new().run_until(async {
        for truncated in [false, true] {
            let fixture = Fixture::new("remote.git").await;
            let row = "!\trefs/heads/main:refs/heads/main\t[rejected]";
            let report = [
                "private-hook-output",
                "To incomplete", &format!("{row} (needs force)"),
                "To first", &format!("{row} (fetch first)"),
                "!\trefs/tags/v1:refs/tags/v1\t[remote rejected] (custom receiver detail)",
                "!\trefs/tags/v2:refs/tags/v2\t[remote rejected] (hook declined)\textra field", "Done",
                "To second", &format!("{row} (non-fast-forward)"), "Done",
            ].join("\n");
            let socket_path = fixture.root.path().join("push.sock");
            let listener = UnixListener::bind(&socket_path).unwrap();
            fs::write(fixture.project.join(".git/push-wait.js"), format!(r#"
import {{ createConnection }} from 'node:net';
const socket = createConnection({}, () => socket.write('ready'));
socket.on('end', () => process.exit(0));
"#, serde_json::to_string(&socket_path).unwrap())).await.unwrap();
            let overflow = if truncated { "printf '%02000000d' 0" } else { "" };
            fixture.hook(&fixture.project, "pre-push", &format!("printf '%s' '{report}'\n{overflow}\nexec bun .git/push-wait.js")).await;
            let signal = CancellationToken::new();
            let publish = fixture.publish_at(&fixture.project, None, None, Some(ExecutorCallOptions { signal: Some(signal.clone()), timeout_ms: Some(5_000.0), ..Default::default() }));
            tokio::pin!(publish);
            let mut peer = timeout(Duration::from_secs(5), async {
                tokio::select! {
                    conn = listener.accept() => conn.unwrap().0,
                    result = &mut publish => panic!("push returned before the hook finished its report: {result:?}"),
                }
            }).await.unwrap();
            let mut ready = [0; 5];
            timeout(Duration::from_secs(2), peer.read_exact(&mut ready)).await.unwrap().unwrap();
            assert_eq!(&ready, b"ready");
            signal.cancel();
            let mut reasons = vec!["Git push was cancelled or timed out."];
            if truncated { reasons.push("Git push output was truncated."); }
            reasons.push("[rejected] (fetch first)");
            unconfirmed(timeout(Duration::from_secs(5), publish).await.unwrap(), &reasons);
            assert_eq!(fixture.list_refs(&fixture.origin).await, "");
        }
    }).await;
}

#[tokio::test]
async fn does_not_disclose_a_status_shaped_line_in_a_multiline_destination() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new(
                "published\n!\trefs/heads/main:refs/heads/main\tprivate-path-segment\nend.git",
            )
            .await;
            fixture
                .run(&[
                    "remote",
                    "set-url",
                    "origin",
                    &format!("file://{}", fixture.origin.display()),
                ])
                .await;
            unconfirmed(fixture.publish(None, None).await, &[]);
            assert_eq!(
                fixture.list_refs(&fixture.origin).await,
                format!("refs/heads/main {}\n", fixture.tip().await)
            );
        })
        .await;
}

#[tokio::test]
async fn allows_ordinary_hook_logs_but_does_not_confirm_a_truncated_push_report() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new("remoteDone").await;
            fixture
                .hook(
                    &fixture.project,
                    "pre-push",
                    r#"printf "To address all issues, run:\n%040000d\n" 0
printf "%02200000d\n" 0 >&2"#,
                )
                .await;
            assert!(fixture.publish(None, None).await.unwrap().success);
            let published = format!("refs/heads/main {}\n", fixture.tip().await);
            assert_eq!(fixture.list_refs(&fixture.origin).await, published);
            fixture
                .run(&["commit", "--allow-empty", "-m", "Not published"])
                .await;
            fixture
                .hook(
                    &fixture.project,
                    "pre-push",
                    r#"printf "!\tUnit tests failed\n"
echo "Checks failed: merge conflict markers found" >&2
exit 1"#,
                )
                .await;
            unconfirmed(fixture.publish(None, None).await, &[]);
            assert_eq!(fixture.list_refs(&fixture.origin).await, published);
            fixture
                .hook(
                    &fixture.project,
                    "pre-push",
                    r#"printf "\357\273\277%02000000d\n" 0
exit 1"#,
                )
                .await;
            unconfirmed(
                fixture.publish(None, None).await,
                &["Git push output was truncated."],
            );
            assert_eq!(fixture.list_refs(&fixture.origin).await, published);
        })
        .await;
}

#[tokio::test]
async fn does_not_confirm_a_multi_url_push_when_only_the_first_complete_report_fits() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new("remote.git").await;
            assert!(fixture.publish(None, None).await.unwrap().success);
            let report = fixture
                .run(&[
                    "push",
                    "--porcelain",
                    "origin",
                    "refs/heads/main:refs/heads/main",
                ])
                .await;
            let padding = 1024 * 1024 - report.len() - 1;
            fixture
                .hook(
                    &fixture.project,
                    "pre-push",
                    &format!("case \"$2\" in *remote.git) printf '%0{padding}d\\n' 0;; esac"),
                )
                .await;
            assert!(fixture.publish(None, None).await.unwrap().success);
            let second = fixture.bare("second.git").await;
            fixture
                .push_urls(&[fixture.origin.to_str().unwrap(), second.to_str().unwrap()])
                .await;
            unconfirmed(
                fixture.publish(None, None).await,
                &["Git push output was truncated."],
            );
            let expected = format!("refs/heads/main {}\n", fixture.tip().await);
            for dest in [&fixture.origin, &second] {
                assert_eq!(fixture.list_refs(dest).await, expected);
            }
        })
        .await;
}

#[tokio::test]
async fn does_not_confirm_an_up_to_date_tag_in_place_of_the_requested_branch() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new("remote.git").await;
            fixture
                .run(&["push", "origin", "HEAD:refs/tags/refs/heads/main"])
                .await;
            let before = fixture.list_refs(&fixture.origin).await;
            require_error(
                fixture.publish(None, Some("main")).await,
                Code::GIT_MUTATION_OUTCOME_UNKNOWN,
            );
            assert_eq!(fixture.list_refs(&fixture.origin).await, before);
        })
        .await;
}

#[tokio::test]
async fn leaves_the_alias_unchanged_when_the_exact_remote_branch_also_exists() {
    LocalSet::new()
        .run_until(async {
            for (alias, ambiguous) in [
                ("refs/refs/heads/main", true),
                ("refs/remotes/refs/heads/main/HEAD", false),
            ] {
                let fixture = Fixture::new("remote.git").await;
                let original = fixture.tip().await;
                fixture
                    .run(&[
                        "push",
                        "origin",
                        "HEAD:refs/heads/main",
                        &format!("HEAD:{alias}"),
                    ])
                    .await;
                fixture
                    .run(&["commit", "--allow-empty", "-m", "Advance main"])
                    .await;
                let result = fixture.publish(None, None).await;
                let published = if ambiguous {
                    unconfirmed(result, &[]);
                    original.clone()
                } else {
                    assert!(result.unwrap().success);
                    fixture.tip().await
                };
                assert_eq!(
                    fixture.list_refs(&fixture.origin).await,
                    format!("refs/heads/main {published}\n{alias} {original}\n")
                );
            }
        })
        .await;
}

#[tokio::test]
async fn confirms_both_push_urls_and_does_not_hide_a_rejected_followed_tag_behind_positive_branch_rows()
 {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new("remote.git").await;
            let second = fixture.bare("second.git").await;
            fixture
                .push_urls(&[fixture.origin.to_str().unwrap(), second.to_str().unwrap()])
                .await;
            fixture.run(&["config", "push.followTags", "true"]).await;
            fixture
                .run(&["tag", "-a", "refs/heads/main-v1", "-m", "Follow this tag"])
                .await;
            let followed = format!(
                "refs/tags/refs/heads/main-v1 {}\n",
                fixture
                    .oid(&fixture.project, "refs/tags/refs/heads/main-v1")
                    .await
            );
            assert!(fixture.publish(None, None).await.unwrap().success);
            for dest in [&fixture.origin, &second] {
                assert_eq!(
                    fixture.list_refs(dest).await,
                    format!("refs/heads/main {}\n{followed}", fixture.tip().await)
                );
            }
            fixture
                .run(&["commit", "--allow-empty", "-m", "Advance both branches"])
                .await;
            fixture.run(&["tag", "-a", "v2", "-m", "Second tag"]).await;
            fixture
                .hook(
                    &second,
                    "update",
                    "echo 'Repository policy detail' >&2\ntest \"$1\" != refs/tags/v2",
                )
                .await;
            unconfirmed(
                fixture.publish(None, None).await,
                &["[remote rejected] (hook declined)"],
            );
            let accepted = format!("refs/heads/main {}\n{followed}", fixture.tip().await);
            assert_eq!(fixture.list_refs(&second).await, accepted);
            assert_eq!(
                fixture.list_refs(&fixture.origin).await,
                format!(
                    "{accepted}refs/tags/v2 {}\n",
                    fixture.oid(&fixture.project, "refs/tags/v2").await
                )
            );
        })
        .await;
}
