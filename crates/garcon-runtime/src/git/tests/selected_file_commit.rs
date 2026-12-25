use std::{
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

use garcon_base::keyed_lock::KeyedLock;
use garcon_cases::fixtures::write_executable;
use garcon_contract::git::{CommitIndexOptions, CommitOptions, GitCommitResult, GitCommitScope};
use garcon_interface::resources::ExecutorResult;
use tokio::{
    fs,
    io::{AsyncReadExt, AsyncWriteExt},
    net::UnixListener,
    task::LocalSet,
    time::timeout,
};

use super::repository_lock_probe::probe_next_lock;
use crate::git::{
    git_fixture::GitFixture,
    status::{commit, commit_index},
    temporary_index::TemporaryGitIndexEnvironment,
};

fn project(repo: &GitFixture) -> &str {
    repo.path().to_str().unwrap()
}

async fn write(repo: &GitFixture, file: &str, text: &str) {
    fs::write(repo.path().join(file), text).await.unwrap();
}

async fn select(
    repo: &GitFixture,
    fields: &[&str],
    subject: &str,
) -> ExecutorResult<GitCommitResult> {
    select_locked(&KeyedLock::default(), repo, fields, subject).await
}

async fn select_locked(
    lock: &KeyedLock,
    repo: &GitFixture,
    fields: &[&str],
    subject: &str,
) -> ExecutorResult<GitCommitResult> {
    commit(
        lock,
        &CommitOptions {
            project_path: project(repo).into(),
            message: subject.into(),
            files: fields.iter().map(|file| (*file).into()).collect(),
        },
        &TemporaryGitIndexEnvironment::default(),
    )
    .await
}

fn hook(repo: &GitFixture, name: &str, script: &str) {
    let hooks = repo.path().join(".git/hooks");
    std::fs::create_dir_all(&hooks).unwrap();
    write_executable(&hooks.join(name), script, 0o755).unwrap();
}

async fn add_and_commit(repo: &GitFixture, files: &[&str], subject: &str) {
    let mut args = vec!["add", "--"];
    args.extend(files);
    repo.run(&args).await;
    repo.run(&["commit", "-m", subject]).await;
}

async fn assert_committed(repo: &GitFixture, files: &[&str]) {
    let output = repo
        .run(&["show", "--format=", "--name-only", "HEAD", "--"])
        .await;
    assert_eq!(output.lines().collect::<Vec<_>>(), files);
}

async fn assert_clean(repo: &GitFixture) {
    assert_eq!(repo.run(&["status", "--porcelain"]).await, "");
}

#[tokio::test]
async fn excludes_unrelated_staged_changes() {
    LocalSet::new()
        .run_until(async {
            let repo = GitFixture::with_commit().await;
            for (file, contents) in [
                ("a.txt", "selected\n"),
                ("new.txt", "new\n"),
                ("HEAD", "untracked\n"),
                ("unrelated.txt", "staged\n"),
            ] {
                write(&repo, file, contents).await;
            }
            repo.run(&["add", "unrelated.txt"]).await;
            let result = select(&repo, &["a.txt", "new.txt"], "selected change")
                .await
                .unwrap();
            assert_eq!(result.commit_scope, GitCommitScope::SelectedFiles);
            assert!(result.success && result.index_synchronized);
            assert_committed(&repo, &["a.txt", "new.txt"]).await;
            assert_eq!(
                repo.run(&["diff", "--cached", "--name-only"]).await,
                "unrelated.txt\n"
            );
        })
        .await;
}

fn release_hook(repo: &GitFixture, socket_path: &Path) {
    let helper = format!(
        r#"
import {{ createConnection }} from 'node:net';
const socket = createConnection({}, () => socket.write('ready'));
socket.on('data', () => process.exit(0));
socket.on('end', () => process.exit(0));
"#,
        serde_json::to_string(socket_path).unwrap()
    );
    std::fs::write(repo.path().join(".git/wait-post-commit.js"), helper).unwrap();
    hook(
        repo,
        "post-commit",
        r#"#!/bin/sh
if [ -e .git/selected-first-reached ]; then
  exit 0
fi
case "$GIT_INDEX_FILE" in
  *.garcon-index-*) ;;
  *) exit 1 ;;
esac
: > .git/selected-first-reached
exec bun .git/wait-post-commit.js
"#,
    );
}

async fn held_selected_commit(
    lock: &KeyedLock,
    repo: &GitFixture,
    other: impl Future<Output = ExecutorResult<()>>,
) -> ExecutorResult<()> {
    let tools = tempfile::tempdir().unwrap();
    let socket_path = tools.path().join("ready.sock");
    let listener = UnixListener::bind(&socket_path).unwrap();
    release_hook(repo, &socket_path);
    let deadline = Duration::from_secs(5);
    let handshake_deadline = Duration::from_secs(30);
    let settlement_deadline = Duration::from_secs(30);
    let selected = select_locked(lock, repo, &["a.txt"], "first change");
    tokio::pin!(selected);
    let mut peer = timeout(handshake_deadline, async {
        tokio::select! {
            peer = listener.accept() => peer.unwrap().0,
            result = &mut selected => panic!("selected commit finished before its post-commit barrier: {result:?}"),
        }
    }).await.unwrap();
    let mut ready = [0; 5];
    timeout(deadline, peer.read_exact(&mut ready))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(&ready, b"ready");
    let (requested, entered) = probe_next_lock();
    tokio::pin!(other);
    timeout(deadline, async {
        tokio::select! {
            event = requested => event.unwrap(),
            result = &mut other => panic!("second commit did not wait for selected-file synchronization: {result:?}"),
        }
    }).await.unwrap();
    assert!(
        !entered.get(),
        "second commit entered while first commit awaited synchronization"
    );
    peer.write_all(b"release").await.unwrap();
    let (selected, other) = timeout(settlement_deadline, async { tokio::join!(selected, other) })
        .await
        .unwrap();
    assert!(selected.unwrap().index_synchronized);
    assert!(entered.get());
    other
}

#[tokio::test]
async fn serializes_concurrent_selected_file_commits() {
    LocalSet::new()
        .run_until(async {
            let repo = GitFixture::with_commit().await;
            write(&repo, "a.txt", "first\n").await;
            write(&repo, "b.txt", "second\n").await;
            let lock = KeyedLock::default();
            held_selected_commit(&lock, &repo, async {
                assert!(
                    select_locked(&lock, &repo, &["b.txt"], "second change")
                        .await?
                        .index_synchronized
                );
                Ok(())
            })
            .await
            .unwrap();
            assert_eq!(
                repo.run(&["show", "--format=%s", "--name-only", "HEAD"])
                    .await,
                "second change\n\nb.txt\n"
            );
            assert_eq!(
                repo.run(&["show", "--format=%s", "--name-only", "HEAD~1"])
                    .await,
                "first change\n\na.txt\n"
            );
            assert_clean(&repo).await;
        })
        .await;
}

#[tokio::test]
async fn reports_a_durable_commit_with_failed_index_synchronization() {
    LocalSet::new()
        .run_until(async {
            let repo = GitFixture::with_commit().await;
            write(&repo, "a.txt", "selected\n").await;
            write(&repo, ".git/index.lock", "locked\n").await;
            let result = select(&repo, &["a.txt"], "selected change").await.unwrap();
            assert!(result.success);
            assert_eq!(result.commit_scope, GitCommitScope::SelectedFiles);
            assert!(!result.index_synchronized);
            assert_eq!(repo.run(&["show", "HEAD:a.txt"]).await, "selected\n");
            assert_eq!(repo.run(&["show", ":a.txt"]).await, "one\n");
            assert_eq!(
                fs::read_to_string(repo.path().join(".git/index.lock"))
                    .await
                    .unwrap(),
                "locked\n"
            );
        })
        .await;
}

#[tokio::test]
async fn removes_stale_temporary_index_files_before_committing() {
    LocalSet::new()
        .run_until(async {
            let repo = GitFixture::with_commit().await;
            write(&repo, "a.txt", "selected\n").await;
            let stale = SystemTime::now() - Duration::from_secs(25 * 3600);
            let files = [".git/.garcon-index-stale", ".git/.garcon-index-stale.lock"];
            for file in files {
                write(&repo, file, "stale\n").await;
                std::fs::File::open(repo.path().join(file))
                    .unwrap()
                    .set_modified(stale)
                    .unwrap();
            }
            let result = select(&repo, &["a.txt"], "selected change").await.unwrap();
            assert!(result.success && result.index_synchronized);
            for file in files {
                assert!(!fs::try_exists(repo.path().join(file)).await.unwrap());
            }
        })
        .await;
}

#[tokio::test]
async fn preserves_the_real_index_when_a_selected_file_commit_fails() {
    LocalSet::new()
        .run_until(async {
            let repo = GitFixture::with_commit().await;
            write(&repo, "a.txt", "selected\n").await;
            write(&repo, "unrelated.txt", "staged\n").await;
            repo.run(&["add", "unrelated.txt"]).await;
            let git_index = repo.path().join(".git/index");
            let index = fs::read(&git_index).await.unwrap();
            let head = repo.run(&["rev-parse", "HEAD"]).await;
            hook(&repo, "pre-commit", "#!/bin/sh\nexit 1\n");
            assert!(select(&repo, &["a.txt"], "selected change").await.is_err());
            assert_eq!(fs::read(git_index).await.unwrap(), index);
            assert_eq!(repo.run(&["rev-parse", "HEAD"]).await, head);
            assert_eq!(
                repo.run(&["diff", "--cached", "--name-only"]).await,
                "unrelated.txt\n"
            );
        })
        .await;
}

#[tokio::test]
async fn synchronizes_hook_restaged_files_after_a_selected_file_commit() {
    LocalSet::new()
        .run_until(async {
            let repo = GitFixture::with_commit().await;
            write(&repo, "a.txt", "selected\n").await;
            write(&repo, "unrelated.txt", "staged\n").await;
            repo.run(&["add", "unrelated.txt"]).await;
            hook(
                &repo,
                "pre-commit",
                "#!/bin/sh\nprintf 'formatted\\n' > a.txt\ngit add -- a.txt\n",
            );
            let result = select(&repo, &["a.txt"], "selected change").await.unwrap();
            assert!(result.index_synchronized);
            assert_eq!(repo.run(&["show", "HEAD:a.txt"]).await, "formatted\n");
            assert_eq!(
                fs::read_to_string(repo.path().join("a.txt")).await.unwrap(),
                "formatted\n"
            );
            assert_eq!(
                repo.run(&["diff", "--cached", "--name-only"]).await,
                "unrelated.txt\n"
            );
        })
        .await;
}

#[tokio::test]
async fn synchronizes_unselected_paths_added_by_a_pre_commit_hook() {
    LocalSet::new()
        .run_until(async {
            let repo = GitFixture::with_commit().await;
            write(&repo, "a.txt", "selected\n").await;
            write(&repo, "extra.txt", "hooked\n").await;
            hook(&repo, "pre-commit", "#!/bin/sh\ngit add -- extra.txt\n");
            let result = select(&repo, &["a.txt"], "selected change").await.unwrap();
            assert!(result.index_synchronized);
            assert_committed(&repo, &["a.txt", "extra.txt"]).await;
            assert_clean(&repo).await;
        })
        .await;
}

#[tokio::test]
async fn serializes_whole_index_commits_behind_selected_file_synchronization() {
    LocalSet::new()
        .run_until(async {
            let repo = GitFixture::with_commit().await;
            write(&repo, "a.txt", "selected\n").await;
            let lock = KeyedLock::default();
            let error = held_selected_commit(&lock, &repo, async {
                commit_index(
                    &lock,
                    &CommitIndexOptions {
                        project_path: project(&repo).into(),
                        message: "stale index".into(),
                    },
                )
                .await
                .map(|_| ())
            })
            .await
            .unwrap_err()
            .to_string();
            assert!(
                error.contains("nothing to commit") || error.contains("nothing added to commit"),
                "{error}"
            );
            assert_eq!(
                repo.run(&["log", "--format=%s"]).await,
                "first change\ninitial\n"
            );
        })
        .await;
}

async fn git_output(
    repo: &GitFixture,
    args: &[&str],
    sequence_editor: Option<&Path>,
) -> std::process::Output {
    let mut command = tokio::process::Command::new("git");
    command
        .current_dir(repo.path())
        .args(args)
        .env("LC_ALL", "C")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", repo.path().join("fixture.gitconfig"))
        .env("GIT_EDITOR", "true");
    if let Some(editor) = sequence_editor {
        command.env("GIT_SEQUENCE_EDITOR", editor);
    }
    command.output().await.unwrap()
}

async fn expect_git_conflict(repo: &GitFixture, args: &[&str]) -> String {
    let output = git_output(repo, args, None).await;
    assert_eq!(
        output.status.code(),
        Some(1),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        repo.run(&["diff", "--name-only", "--diff-filter=U"]).await,
        "a.txt\n"
    );
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

async fn diverged_fixture(two_files: bool) -> (GitFixture, String) {
    let repo = GitFixture::with_commit().await;
    repo.run(&["checkout", "-b", "feature"]).await;
    write(&repo, "a.txt", "feature\n").await;
    if two_files {
        write(&repo, "b.txt", "feature\n").await;
        add_and_commit(&repo, &["a.txt", "b.txt"], "feature change").await;
    } else {
        repo.run(&["commit", "-am", "feature change"]).await;
    }
    let feature = repo.run(&["rev-parse", "HEAD"]).await;
    repo.run(&["checkout", "main"]).await;
    write(&repo, "a.txt", "main\n").await;
    repo.run(&["commit", "-am", "main change"]).await;
    (repo, feature.trim().into())
}

#[tokio::test]
async fn completes_a_conflicted_merge_with_the_resolved_index() {
    LocalSet::new()
        .run_until(async {
            let (repo, _) = diverged_fixture(false).await;
            assert!(
                expect_git_conflict(&repo, &["merge", "feature"])
                    .await
                    .contains("CONFLICT")
            );
            write(&repo, "a.txt", "resolved\n").await;
            let result = select(&repo, &["a.txt"], "merge feature").await.unwrap();
            assert_eq!(result.commit_scope, GitCommitScope::WholeIndex);
            assert_eq!(
                repo.run(&["show", "-s", "--format=%P", "HEAD"])
                    .await
                    .split_whitespace()
                    .count(),
                2
            );
            assert_clean(&repo).await;
        })
        .await;
}

#[tokio::test]
async fn completes_a_conflicted_cherry_pick_with_the_resolved_index() {
    LocalSet::new()
        .run_until(async {
            let (repo, feature) = diverged_fixture(true).await;
            expect_git_conflict(&repo, &["cherry-pick", &feature]).await;
            write(&repo, "a.txt", "resolved\n").await;
            assert_eq!(
                select(&repo, &["a.txt"], "feature change")
                    .await
                    .unwrap()
                    .commit_scope,
                GitCommitScope::WholeIndex
            );
            assert_committed(&repo, &["a.txt", "b.txt"]).await;
            assert_clean(&repo).await;
        })
        .await;
}

#[tokio::test]
async fn completes_a_conflicted_revert_with_the_resolved_index() {
    LocalSet::new()
        .run_until(async {
            let repo = GitFixture::with_commit().await;
            write(&repo, "a.txt", "target\n").await;
            write(&repo, "b.txt", "target\n").await;
            add_and_commit(&repo, &["a.txt", "b.txt"], "two-file change").await;
            let target = repo.run(&["rev-parse", "HEAD"]).await;
            write(&repo, "a.txt", "later\n").await;
            repo.run(&["commit", "-am", "later change"]).await;
            assert!(
                expect_git_conflict(&repo, &["revert", target.trim()])
                    .await
                    .contains("could not revert")
            );
            write(&repo, "a.txt", "one\n").await;
            assert_eq!(
                select(&repo, &["a.txt"], "revert two-file change")
                    .await
                    .unwrap()
                    .commit_scope,
                GitCommitScope::WholeIndex
            );
            assert_committed(&repo, &["a.txt", "b.txt"]).await;
            assert_clean(&repo).await;
        })
        .await;
}

async fn conflict_rebase(apply: bool) -> GitFixture {
    let (repo, _) = diverged_fixture(true).await;
    repo.run(&["checkout", "feature"]).await;
    let mut args = vec!["rebase"];
    if apply {
        args.push("--apply");
    }
    args.push("main");
    let failure = expect_git_conflict(&repo, &args).await;
    if apply {
        assert!(
            fs::try_exists(repo.path().join(".git/rebase-apply"))
                .await
                .unwrap()
        );
    } else {
        assert!(failure.contains("could not apply"), "{failure}");
    }
    write(&repo, "a.txt", "resolved\n").await;
    let result = select(&repo, &["a.txt"], "feature change").await.unwrap();
    assert_eq!(result.commit_scope, GitCommitScope::WholeIndex);
    assert_committed(&repo, &["a.txt", "b.txt"]).await;
    repo
}

#[tokio::test]
async fn completes_a_conflicted_rebase_with_the_resolved_index() {
    LocalSet::new()
        .run_until(async {
            let repo = conflict_rebase(false).await;
            let output = git_output(&repo, &["rebase", "--continue"], None).await;
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            assert_eq!(repo.run(&["rev-list", "--count", "HEAD"]).await, "3\n");
        })
        .await;
}

#[tokio::test]
async fn completes_an_apply_backend_rebase_conflict_with_the_resolved_index() {
    LocalSet::new()
        .run_until(async {
            let repo = conflict_rebase(true).await;
            assert_clean(&repo).await;
        })
        .await;
}

fn sequence_editor(repo: &GitFixture) -> PathBuf {
    let path = repo.path().join(".git/sequence-editor");
    write_executable(
        &path,
        r#"#!/usr/bin/env bun
import { readFileSync, writeFileSync } from 'node:fs';
const todo = process.argv.at(-1);
writeFileSync(todo, readFileSync(todo, 'utf8').replace(/^pick /m, 'edit '));
"#,
        0o755,
    )
    .unwrap();
    path
}

#[tokio::test]
async fn keeps_selected_file_isolation_at_an_interactive_rebase_edit_stop() {
    LocalSet::new()
        .run_until(async {
            let repo = GitFixture::with_commit().await;
            repo.run(&["checkout", "-b", "feature"]).await;
            write(&repo, "feature.txt", "feature\n").await;
            add_and_commit(&repo, &["feature.txt"], "feature change").await;
            repo.run(&["checkout", "main"]).await;
            write(&repo, "main.txt", "main\n").await;
            add_and_commit(&repo, &["main.txt"], "main change").await;
            repo.run(&["checkout", "feature"]).await;
            let output = git_output(
                &repo,
                &["rebase", "-i", "main"],
                Some(&sequence_editor(&repo)),
            )
            .await;
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            assert!(
                fs::try_exists(repo.path().join(".git/rebase-merge/amend"))
                    .await
                    .unwrap()
            );
            write(&repo, "a.txt", "selected\n").await;
            write(&repo, "unrelated.txt", "unrelated\n").await;
            repo.run(&["add", "unrelated.txt"]).await;
            let result = select(&repo, &["a.txt"], "selected change").await.unwrap();
            assert_eq!(result.commit_scope, GitCommitScope::SelectedFiles);
            assert_committed(&repo, &["a.txt"]).await;
            assert_eq!(
                repo.run(&["status", "--porcelain"]).await,
                "A  unrelated.txt\n"
            );
        })
        .await;
}
