use std::path::Path;

use garcon_contract::git::{GitWorkbenchSource, WorktreeInfo};
use tokio::{fs, task::LocalSet};

use crate::git::{
    git_fixture::GitFixture,
    worktrees::{WorktreeOperations, WorktreeSource},
};

async fn porcelain(project: &Path) -> Vec<WorktreeInfo> {
    let mut trace = Vec::new();
    let result = WorktreeOperations {
        source: WorktreeSource::Auto,
        assert_project_path_allowed: None,
    }
    .get_worktrees(project.to_str().unwrap(), Some(&mut trace))
    .await
    .unwrap();
    assert!(
        trace
            .iter()
            .any(|entry| entry.args.starts_with(&["worktree".into(), "list".into()]))
    );
    result.worktrees
}

#[tokio::test]
async fn reports_the_current_branch_on_the_chat_project_candidate() {
    LocalSet::new()
        .run_until(async {
            let repo = GitFixture::with_commit().await;
            repo.run(&["branch", "-M", "work"]).await;
            let result = WorktreeOperations::default()
                .get_target_candidates(repo.path().to_str().unwrap(), None)
                .await
                .unwrap();
            let target = result
                .targets
                .iter()
                .find(|candidate| candidate.target.source == GitWorkbenchSource::ChatProject)
                .unwrap();
            assert!(target.is_current);
            assert_eq!(target.target.branch, "work");
        })
        .await;
}

#[tokio::test]
async fn uses_porcelain_for_a_separate_git_directory() {
    LocalSet::new()
        .run_until(async {
            let repo = GitFixture::empty();
            let root = tempfile::tempdir().unwrap();
            let git_dir = root.path().join("repository.git");
            repo.run(&["init", "--separate-git-dir", git_dir.to_str().unwrap()])
                .await;
            assert_eq!(porcelain(repo.path()).await.len(), 1);
        })
        .await;
}

#[tokio::test]
async fn uses_porcelain_when_worktree_admin_metadata_is_unreadable() {
    LocalSet::new()
        .run_until(async {
            let repo = GitFixture::with_commit().await;
            fs::write(repo.path().join(".git/worktrees"), "invalid")
                .await
                .unwrap();
            assert_eq!(porcelain(repo.path()).await.len(), 1);
        })
        .await;
}

async fn linked(repo: &GitFixture) -> std::path::PathBuf {
    let path = repo.path().canonicalize().unwrap().join("linked");
    repo.run(&["worktree", "add", "-b", "feature", path.to_str().unwrap()])
        .await;
    path
}

#[tokio::test]
async fn treats_a_registered_worktree_replaced_by_a_file_as_missing() {
    LocalSet::new()
        .run_until(async {
            let repo = GitFixture::with_commit().await;
            let linked = linked(&repo).await;
            fs::remove_dir_all(&linked).await.unwrap();
            fs::write(&linked, "not a directory").await.unwrap();
            let result = WorktreeOperations::default()
                .get_worktrees(repo.path().to_str().unwrap(), None)
                .await
                .unwrap();
            let linked = result
                .worktrees
                .iter()
                .find(|entry| Path::new(&entry.path) == linked)
                .unwrap();
            assert!(linked.is_path_missing);
            assert_eq!(linked.last_modified_at, None);
        })
        .await;
}

#[cfg(unix)]
#[tokio::test]
async fn uses_porcelain_for_linked_symlink_based_head_refs() {
    LocalSet::new()
        .run_until(async {
            let repo = GitFixture::with_commit().await;
            let linked = linked(&repo).await;
            let head = repo.path().join(".git/worktrees/linked/HEAD");
            fs::remove_file(&head).await.unwrap();
            std::os::unix::fs::symlink("refs/heads/feature", &head).unwrap();
            let worktrees = porcelain(&linked).await;
            let selected = worktrees
                .iter()
                .find(|entry| Path::new(&entry.path) == linked.as_path())
                .unwrap();
            assert_eq!(selected.branch, "feature");
            assert_eq!(selected.name, "feature");
        })
        .await;
}

#[tokio::test]
async fn uses_porcelain_when_the_main_repository_is_configured_as_bare() {
    LocalSet::new()
        .run_until(async {
            let repo = GitFixture::with_commit().await;
            let linked = linked(&repo).await;
            repo.run(&["config", "core.bare", "true"]).await;
            let worktrees = porcelain(&linked).await;
            let main = &worktrees[0];
            let root = repo.path().canonicalize().unwrap();
            assert_eq!(Path::new(&main.path), root.as_path());
            assert!(main.branch.is_empty());
            assert_eq!(main.name, root.file_name().unwrap().to_str().unwrap());
        })
        .await;
}

#[cfg(unix)]
#[tokio::test]
async fn uses_porcelain_when_git_reports_a_non_files_ref_backend() {
    LocalSet::new()
        .run_until(async {
            use crate::git::operation_context::with_git_operation_with_environment;
            use garcon_cases::fixtures::write_executable;

            let repo = GitFixture::empty();
            let initialized = tokio::process::Command::new("git")
                .args(["init", "--ref-format=reftable", "-b", "main"])
                .current_dir(repo.path())
                .env("LC_ALL", "C")
                .output()
                .await
                .unwrap();
            if !initialized.status.success() {
                let stderr = String::from_utf8_lossy(&initialized.stderr);
                assert!(
                    stderr.contains("unknown option")
                        || stderr.contains("unknown ref storage format")
                        || stderr.contains("unsupported"),
                    "{stderr}"
                );
                let repo = GitFixture::with_commit().await;
                let tools = tempfile::tempdir().unwrap();
                let git = std::env::split_paths(&std::env::var_os("PATH").unwrap())
                    .map(|directory| directory.join("git"))
                    .find(|path| path.is_file())
                    .unwrap();
                write_executable(
                    &tools.path().join("git"),
                    r#"#!/bin/sh
case " $* " in
  *" --show-ref-format "*) printf 'true\n%s\n%s/.git\nreftable\n' "$PWD" "$PWD" ;;
  *) exec "$GARCON_TEST_GIT" "$@" ;;
esac
"#,
                    0o700,
                )
                .unwrap();
                let env = std::env::vars_os()
                    .filter(|(key, _)| key != "PATH")
                    .chain([
                        ("PATH".into(), tools.path().as_os_str().into()),
                        ("GARCON_TEST_GIT".into(), git.into_os_string()),
                    ])
                    .collect::<Vec<_>>()
                    .into();
                let found = with_git_operation_with_environment(
                    repo.path().to_str().unwrap(),
                    None,
                    None,
                    false,
                    Some(env),
                    |_| async { Ok(porcelain(repo.path()).await) },
                )
                .await
                .unwrap();
                assert_eq!(found[0].branch, "main");
                return;
            }
            repo.run(&["config", "user.email", "test@example.invalid"])
                .await;
            repo.run(&["config", "user.name", "Test User"]).await;
            fs::write(repo.path().join("a.txt"), "one\n").await.unwrap();
            repo.run(&["add", "a.txt"]).await;
            repo.run(&["commit", "-m", "initial"]).await;
            assert_eq!(porcelain(repo.path()).await[0].branch, "main");
        })
        .await;
}
