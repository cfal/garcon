use garcon_contract::git::{
    CommitOptions, ConflictAcceptOptions, FileOptions, GitConflictSide, GitRefsOptions,
    GitStageMode, PushOptions, StagePathsOptions, StashRefOptions,
};
use garcon_contract::git_error::{GitServiceError, GitServiceErrorCode};
use garcon_interface::resources::ExecutorResult;
use serde::Serialize;
use serde_json::{Value, json};
use tokio::fs;
use tokio::task::LocalSet;

use super::super::conflicts::{
    accept_conflict_side, get_conflict_details, get_conflicts, mark_conflict_resolved,
};
use super::super::discard::discard;
use super::super::git_domain_error::GitDomainError;
use super::super::stashes::{apply_stash, drop_stash, get_stashes};
use super::super::status::{commit, get_refs, get_remote_status, get_status, push, stage_paths};
use super::super::temporary_index::TemporaryGitIndexEnvironment;
use super::super::working_tree_comparison::{UntrackedSummaryBudget, summarize_untracked_file};

use super::super::git_fixture::GitFixture;
use super::super::service_errors::git_service_error;

fn serialized(value: impl Serialize) -> Value {
    garcon_js::json::from_slice(&serde_json::to_vec(&value).unwrap()).unwrap()
}

fn expected(case: &str) -> Vec<Value> {
    let row: Value = include_str!("../../../tests/fixtures/git-mutations.jsonl")
        .lines()
        .map(|line| garcon_js::json::from_str(line).unwrap())
        .find(|row: &Value| row["case"] == case)
        .unwrap();
    let mut response = row["response"].as_array().unwrap().clone();
    if case == "conflict" {
        response[1]["ok"]["working"]["content"] = json!(
            response[1]["ok"]["working"]["content"]
                .as_str()
                .unwrap()
                .replace("<x:65531>", &"x".repeat(65_531))
        );
    }
    response
}

async fn stash_fixture() -> GitFixture {
    let repo = GitFixture::with_commit().await;
    for (content, label) in [
        ("one\nfirst change\n", "first\u{1e}subject"),
        ("one\nsecond change\n", "second"),
    ] {
        tokio::fs::write(repo.path().join("a.txt"), content)
            .await
            .unwrap();
        repo.run(&["stash", "push", "-m", label]).await;
    }
    repo
}

#[tokio::test]
async fn stashes_in_the_same_second_act_through_their_own_selectors_and_reject_stale_choices() {
    LocalSet::new()
        .run_until(async {
            let rust = stash_fixture().await;
            let rust_path = rust.path().to_str().unwrap();
            let initial = get_stashes(rust_path, None).await.unwrap();
            let top = &initial.stashes[0];
            let first = &initial.stashes[1];
            assert_eq!(top.reference, "stash@{0}");
            assert_eq!(first.reference, "stash@{1}");
            assert_eq!(top.date, first.date);
            assert!(first.message.contains("first\u{1e}subject"));
            let operation = |path: &str, reference: &str, hash: &str| StashRefOptions {
                project_path: path.into(),
                stash_ref: reference.into(),
                expected_hash: hash.into(),
            };
            let expected = expected("stash");
            assert_eq!(serialized(&initial), expected[0]["ok"]);
            assert_eq!(
                serde_json::to_string(&initial).unwrap(),
                serde_json::to_string(&expected[0]["ok"]).unwrap(),
                "serialized stash key order",
            );
            let applied = apply_stash(&operation(rust_path, &first.reference, &first.hash), None)
                .await
                .unwrap();
            assert_eq!(serialized(applied), expected[1]["ok"]);
            let dropped = drop_stash(&operation(rust_path, &top.reference, &top.hash), None)
                .await
                .unwrap();
            assert_eq!(serialized(dropped), expected[2]["ok"]);
            let stale = drop_stash(&operation(rust_path, &top.reference, &top.hash), None)
                .await
                .unwrap_err();
            let stale = stale.downcast_ref::<GitDomainError>().unwrap();
            assert_eq!(format!("GIT_{}", stale.code), expected[3]["error"]["code"]);
            assert_eq!(stale.message, expected[3]["error"]["message"]);
            let after = get_stashes(rust_path, None).await.unwrap();
            assert_eq!(serialized(&after), expected[4]["ok"]);
            assert_eq!(after.stashes.len(), 1);
            assert_eq!(after.stashes[0].hash, first.hash);
            let bytes = tokio::fs::read(rust.path().join("a.txt")).await.unwrap();
            assert_eq!(bytes, b"one\nfirst change\n");
        })
        .await;
}

async fn staged_addition_with_unstaged_edits() -> GitFixture {
    let repo = GitFixture::with_commit().await;
    tokio::fs::write(repo.path().join("added.txt"), "staged\n")
        .await
        .unwrap();
    repo.run(&["add", "added.txt"]).await;
    tokio::fs::write(repo.path().join("added.txt"), "staged\nmodified\n")
        .await
        .unwrap();
    repo
}

#[tokio::test]
async fn discards_only_worktree_edits_for_staged_added_files_keeping_the_addition() {
    LocalSet::new()
        .run_until(async {
            let rust = staged_addition_with_unstaged_edits().await;
            assert_eq!(rust.run(&["status", "--porcelain"]).await, "AM added.txt\n");
            let path = |repo: &GitFixture| FileOptions {
                project_path: repo.path().to_str().unwrap().into(),
                file: "added.txt".into(),
            };
            let expected = expected("discard");
            assert_eq!(
                serialized(discard(&path(&rust)).await.unwrap()),
                expected[0]["ok"]
            );
            assert_eq!(rust.run(&["status", "--porcelain"]).await, "A  added.txt\n");
            let staged = rust.run(&["ls-files", "-s", "-z", "--", "added.txt"]).await;
            let blob = rust
                .git(&["hash-object", "--stdin"], Some(b"staged\n"))
                .await;
            assert_eq!(staged, format!("100644 {} 0\tadded.txt\0", blob.trim()));
            assert_eq!(
                tokio::fs::read(rust.path().join("added.txt"))
                    .await
                    .unwrap(),
                b"staged\n"
            );
        })
        .await;
}

async fn conflicted_repo() -> GitFixture {
    let repo = GitFixture::with_commit().await;
    let objects = [b"base\n".as_slice(), b"ours\n", b"theirs\n"];
    let mut records = String::from("0 0000000000000000000000000000000000000000\ta.txt\0");
    for (index, bytes) in objects.into_iter().enumerate() {
        let oid = repo
            .git(&["hash-object", "-w", "--stdin"], Some(bytes))
            .await;
        records.push_str(&format!("100644 {} {}\ta.txt\0", oid.trim_end(), index + 1));
    }
    repo.git(
        &["update-index", "-z", "--index-info"],
        Some(records.as_bytes()),
    )
    .await;
    let text = format!("{}\u{2028}<<<<<<< unresolved\n", "x".repeat(65_531));
    tokio::fs::write(repo.path().join("a.txt"), text)
        .await
        .unwrap();
    repo
}

#[tokio::test]
async fn compares_real_conflict_stages_and_resolution_with_the_original() {
    LocalSet::new()
        .run_until(async {
            let rust = conflicted_repo().await;
            let rust_path = rust.path().to_str().unwrap();
            let file = |project: &str| FileOptions {
                project_path: project.into(),
                file: "a.txt".into(),
            };
            let accept = |project: &str| ConflictAcceptOptions {
                project_path: project.into(),
                file: "a.txt".into(),
                side: GitConflictSide::Theirs,
            };
            let expected = expected("conflict");

            let listing = serialized(get_conflicts(rust_path, None).await.unwrap());
            assert_eq!(listing, expected[0]["ok"]);
            assert_eq!(listing["conflicts"][0]["status"], "UU");
            let details = serialized(get_conflict_details(&file(rust_path), None).await.unwrap());
            assert_eq!(details, expected[1]["ok"]);
            assert_eq!(details["theirs"]["content"], "theirs\n");
            let index_before = rust.run(&["ls-files", "-u", "-z"]).await;
            let unresolved = mark_conflict_resolved(&file(rust_path), None)
                .await
                .unwrap_err();
            let unresolved = unresolved.downcast_ref::<GitDomainError>().unwrap();
            assert_eq!(
                format!("GIT_{}", unresolved.code),
                expected[2]["error"]["code"]
            );
            assert_eq!(unresolved.message, expected[2]["error"]["message"]);
            assert_eq!(rust.run(&["ls-files", "-u", "-z"]).await, index_before);
            assert_eq!(
                serialized(
                    accept_conflict_side(&accept(rust_path), None)
                        .await
                        .unwrap()
                ),
                expected[3]["ok"]
            );
            assert_eq!(
                serialized(get_conflicts(rust_path, None).await.unwrap()),
                expected[4]["ok"]
            );
            assert_eq!(rust.run(&["show", ":a.txt"]).await, "theirs\n");
            let staged = rust.run(&["ls-files", "-s", "-z"]).await;
            let blob = rust
                .git(&["hash-object", "--stdin"], Some(b"theirs\n"))
                .await;
            assert_eq!(staged, format!("100644 {} 0\ta.txt\0", blob.trim()));
        })
        .await;
}

#[tokio::test]
async fn counts_unterminated_untracked_lines_and_honors_the_remaining_budget() {
    let fixture = GitFixture::with_commit().await;
    let project = fixture.path().to_str().unwrap();
    tokio::fs::write(fixture.path().join("plain"), b"first\nlast")
        .await
        .unwrap();
    tokio::fs::write(fixture.path().join("binary"), b"\0")
        .await
        .unwrap();
    let mut budget = UntrackedSummaryBudget {
        remaining_bytes: 10,
    };
    let plain = summarize_untracked_file(project, "plain", &mut budget, None)
        .await
        .unwrap();
    assert_eq!(plain.additions, 2);
    assert!(plain.stats_known);
    assert_eq!(budget.remaining_bytes, 0);
    let uncounted = summarize_untracked_file(project, "plain", &mut budget, None)
        .await
        .unwrap();
    assert!(!uncounted.stats_known);
    let binary = summarize_untracked_file(project, "binary", &mut budget, None)
        .await
        .unwrap();
    assert!(binary.is_binary);
}

async fn selected_commit_fixture() -> GitFixture {
    let repo = GitFixture::with_commit().await;
    for (path, bytes) in [
        ("a.txt", "selected\n"),
        ("new[1].txt", "new\n"),
        ("new1.txt", "do not match the glob\n"),
        ("unrelated.txt", "staged\n"),
    ] {
        tokio::fs::write(repo.path().join(path), bytes)
            .await
            .unwrap();
    }
    repo.run(&["add", "unrelated.txt"]).await;
    repo.run(&["branch", "topic"]).await;
    repo
}

#[tokio::test]
async fn stages_and_unstages_multiple_pathspecs_in_one_service_call() {
    LocalSet::new()
        .run_until(async {
            let repo = GitFixture::with_commit().await;
            let root = repo.path();
            tokio::fs::write(root.join("remove.txt"), "delete me\n")
                .await
                .unwrap();
            repo.run(&["add", "remove.txt"]).await;
            repo.run(&["commit", "-m", "add removable file"]).await;
            tokio::fs::write(root.join("a.txt"), "changed\n")
                .await
                .unwrap();
            tokio::fs::remove_file(root.join("remove.txt"))
                .await
                .unwrap();
            tokio::fs::write(root.join("new.txt"), "new file\n")
                .await
                .unwrap();
            let mut request = StagePathsOptions {
                project_path: root.to_str().unwrap().into(),
                paths: ["a.txt", "remove.txt", "new.txt"].map(str::to_owned).into(),
                mode: GitStageMode::Stage,
            };
            assert!(stage_paths(&request).await.unwrap().success);
            let staged = repo.run(&["diff", "--cached", "--name-status"]).await;
            let mut entries: Vec<_> = staged.lines().collect();
            entries.sort();
            assert_eq!(entries, ["A\tnew.txt", "D\tremove.txt", "M\ta.txt"]);

            request.mode = GitStageMode::Unstage;
            assert!(stage_paths(&request).await.unwrap().success);
            assert!(
                repo.run(&["diff", "--cached", "--name-only"])
                    .await
                    .is_empty()
            );
            assert_eq!(
                tokio::fs::read_to_string(root.join("a.txt")).await.unwrap(),
                "changed\n"
            );
            assert!(root.join("new.txt").is_file());
            assert!(!root.join("remove.txt").exists());
        })
        .await;
}

async fn unstage(repo: &GitFixture, paths: &[&str]) -> ExecutorResult<()> {
    unstage_in(repo.path(), paths).await
}

async fn unstage_in(project: &std::path::Path, paths: &[&str]) -> ExecutorResult<()> {
    let request = StagePathsOptions {
        project_path: project.to_str().unwrap().into(),
        paths: paths.iter().map(|p| (*p).into()).collect(),
        mode: GitStageMode::Unstage,
    };
    LocalSet::new().run_until(stage_paths(&request)).await?;
    Ok(())
}

#[tokio::test]
#[cfg(unix)]
async fn unstaging_rejects_a_non_utf8_rename_source_before_reset() {
    let repo = GitFixture::with_commit().await;
    let blob = repo.run(&["rev-parse", "HEAD:a.txt"]).await;
    let mut entry = format!("100644 {}\told-", blob.trim()).into_bytes();
    entry.extend_from_slice(b"\xff\0");
    repo.run(&["rm", "--cached", "a.txt"]).await;
    repo.git(&["update-index", "-z", "--index-info"], Some(&entry))
        .await;
    repo.run(&["commit", "-m", "raw name"]).await;
    repo.run(&["read-tree", "HEAD^"]).await;
    let status = repo.run(&["status", "--porcelain", "-z"]).await;
    assert_eq!(status, "R  a.txt\0old-\u{fffd}\0");
    let before = repo.run(&["write-tree"]).await;
    let error = unstage(&repo, &["a.txt"]).await.unwrap_err();
    assert!(error.to_string().contains("UTF-8"));
    assert_eq!(repo.run(&["write-tree"]).await, before);
}

#[tokio::test]
#[cfg(unix)]
async fn unstaging_ignores_unrelated_non_utf8_changes_without_renames() {
    use std::os::unix::ffi::OsStrExt;

    let repo = GitFixture::with_commit().await;
    let raw = repo.path().join(std::ffi::OsStr::from_bytes(b"raw-\xff"));
    fs::write(&raw, "before").await.unwrap();
    repo.run(&["add", "-A"]).await;
    repo.run(&["commit", "-m", "raw name"]).await;
    fs::write(raw, "after").await.unwrap();
    fs::write(repo.path().join("a.txt"), "changed")
        .await
        .unwrap();
    repo.run(&["add", "-A"]).await;
    unstage(&repo, &["a.txt"]).await.unwrap();
    assert_eq!(
        repo.run(&["status", "--porcelain", "-z"]).await,
        " M a.txt\0M  raw-\u{fffd}\0"
    );
}

#[tokio::test]
async fn unstaging_a_rename_matches_git_path_spellings() {
    let repo = GitFixture::with_commit().await;
    repo.run(&["mv", "a.txt", "new"]).await;
    let renamed = repo.run(&["write-tree"]).await;
    for paths in [&[][..], &[""], &["new", "bad\0path"]] {
        assert!(unstage(&repo, paths).await.is_err(), "{paths:?}");
        assert_eq!(repo.run(&["write-tree"]).await, renamed);
    }
    for path in ["new/", "new/."] {
        unstage(&repo, &[path]).await.unwrap();
        assert_eq!(repo.run(&["write-tree"]).await, renamed, "{path}");
    }
    let absolute = repo.path().join("new");
    for path in [".", "./new", "d/../new", absolute.to_str().unwrap()] {
        repo.run(&["add", "-A"]).await;
        unstage(&repo, &[path]).await.unwrap();
        let staged = repo.run(&["diff", "--cached", "--name-status"]).await;
        assert_eq!(staged, "", "{path}");
    }
}

#[tokio::test]
async fn unstaging_a_directory_does_not_split_an_outgoing_rename() {
    let repo = staged_addition_with_unstaged_edits().await;
    fs::create_dir(repo.path().join("d")).await.unwrap();
    repo.run(&["mv", "added.txt", "d/out"]).await;
    repo.run(&["commit", "-am", "outgoing"]).await;
    for (from, to) in [("d/out", "other"), ("a.txt", "d/in")] {
        repo.run(&["mv", from, to]).await;
        let before = repo.run(&["write-tree"]).await;
        assert!(unstage(&repo, &["d"]).await.is_err(), "{from} -> {to}");
        assert_eq!(repo.run(&["write-tree"]).await, before);
    }
}

#[tokio::test]
async fn unstaging_from_a_subdirectory_keeps_both_rename_paths_inside_the_project() {
    let repo = GitFixture::with_commit().await;
    let project = repo.path().join("sub");
    fs::create_dir_all(project.join("new")).await.unwrap();
    fs::write(project.join("new/child"), "child").await.unwrap();
    fs::write(project.join("old"), "moved").await.unwrap();
    repo.run(&["add", "sub"]).await;
    repo.run(&["commit", "-m", "subproject"]).await;

    for (from, to, selection) in [("a.txt", "sub/in", "in"), ("sub/old", "out", ".")] {
        repo.run(&["mv", from, to]).await;
        let before = repo.run(&["write-tree"]).await;
        assert!(unstage_in(&project, &[selection]).await.is_err());
        assert_eq!(repo.run(&["write-tree"]).await, before);
        repo.run(&["mv", to, from]).await;
    }

    repo.run(&["rm", "-r", "sub/new"]).await;
    repo.run(&["mv", "sub/old", "sub/new"]).await;
    unstage_in(&project, &["new"]).await.unwrap();
    assert_eq!(
        repo.run(&["diff", "--cached", "--name-status"]).await,
        "D\tsub/new/child\n"
    );
}

#[tokio::test]
async fn unstaging_a_rename_into_a_replaced_file_preserves_the_old_file_change() {
    let repo = GitFixture::with_commit().await;
    fs::write(repo.path().join("dir"), "original")
        .await
        .unwrap();
    repo.run(&["add", "dir"]).await;
    repo.run(&["commit", "-m", "regular file"]).await;
    repo.run(&["mv", "dir", "backup"]).await;
    fs::create_dir(repo.path().join("dir")).await.unwrap();
    repo.run(&["mv", "a.txt", "dir/new"]).await;
    unstage(&repo, &["dir/new"]).await.unwrap();
    assert_eq!(
        repo.run(&["diff", "--cached", "--name-status"]).await,
        "R100\tdir\tbackup\n"
    );

    fs::remove_file(repo.path().join("backup")).await.unwrap();
    repo.run(&["add", "-A"]).await;
    unstage(&repo, &["dir/new"]).await.unwrap();
    assert_eq!(
        repo.run(&["diff", "--cached", "--name-status"]).await,
        "D\tdir\n"
    );
}

#[tokio::test]
async fn unstaging_a_rename_over_a_directory_preserves_unselected_deletions() {
    let repo = GitFixture::with_commit().await;
    let target = repo.path().join("dir/new[1]");
    fs::create_dir_all(&target).await.unwrap();
    fs::write(target.join("first"), "first").await.unwrap();
    fs::write(target.join("second"), "second").await.unwrap();
    repo.run(&["add", "dir"]).await;
    repo.run(&["commit", "-m", "directory"]).await;
    repo.run(&["rm", "-r", "dir"]).await;
    fs::create_dir(repo.path().join("dir")).await.unwrap();
    repo.run(&["mv", "a.txt", "dir/new[1]"]).await;

    let renamed = repo.run(&["write-tree"]).await;
    for selection in ["dir/new[1]/first", "dir/new[1]/", "dir/new[1]/."] {
        assert!(unstage(&repo, &[selection]).await.is_err(), "{selection}");
        assert_eq!(repo.run(&["write-tree"]).await, renamed);
    }
    for (paths, expected) in [
        (
            &["dir/new[1]"][..],
            "D\tdir/new[1]/first\nD\tdir/new[1]/second\n",
        ),
        (
            &["dir/new[1]", "dir/new[1]/first"],
            "D\tdir/new[1]/second\n",
        ),
        (&["dir"], ""),
    ] {
        repo.run(&["read-tree", renamed.trim()]).await;
        unstage(&repo, paths).await.unwrap();
        let staged = repo.run(&["diff", "--cached", "--name-status"]).await;
        assert_eq!(staged, expected, "{paths:?}");
        assert_eq!(fs::read(&target).await.unwrap(), b"one\n");
    }
}

#[tokio::test]
async fn unstaging_a_rename_and_copy_preserves_other_staged_paths_and_worktree_edits() {
    let repo = staged_addition_with_unstaged_edits().await;
    let root = repo.path();
    repo.run(&["config", "status.renames", "copies"]).await;
    repo.run(&["commit", "-m", "copy source"]).await;
    repo.run(&["mv", "a.txt", "moved"]).await;
    fs::write(root.join("moved"), "edited\n").await.unwrap();
    fs::write(root.join("copy"), "staged\n").await.unwrap();
    fs::create_dir(root.join("a.txt")).await.unwrap();
    let child = root.join("a.txt/child");
    fs::write(&child, "keep").await.unwrap();
    repo.run(&["add", "added.txt", "copy"]).await;
    repo.run(&["add", "-N", "a.txt/child"]).await;

    let paths = ["moved", "copy"];
    let status = ["status", "--porcelain", "-z"];
    let reject = async |expected: &str| {
        let intent = repo.run(&status).await;
        assert!(intent.contains(expected), "{intent:?}");
        assert!(unstage(&repo, &paths).await.is_err());
        assert_eq!(repo.run(&status).await, intent);
    };
    reject(" A a.txt/child\0").await;
    fs::copy(root.join("added.txt"), &child).await.unwrap();
    fs::write(root.join("added.txt"), "changed").await.unwrap();
    reject(" C a.txt/child\0").await;
    fs::remove_file(root.join("added.txt")).await.unwrap();
    reject(" R a.txt/child\0").await;
    repo.run(&["restore", "added.txt"]).await;

    repo.run(&["add", "a.txt/child"]).await;
    let before = repo.run(&["write-tree"]).await;
    assert!(unstage(&repo, &paths).await.is_err());
    assert_eq!(repo.run(&["write-tree"]).await, before);

    repo.run(&["rm", "-f", "a.txt/child"]).await;
    assert_eq!(
        repo.run(&status).await,
        "M  added.txt\0C  copy\0added.txt\0RM moved\0a.txt\0"
    );
    unstage(&repo, &paths).await.unwrap();
    let staged = repo.run(&["diff", "--cached", "--name-status"]).await;
    assert_eq!(staged, "M\tadded.txt\n");
    assert!(!root.join("a.txt").exists());
    assert_eq!(fs::read(root.join("moved")).await.unwrap(), b"edited\n");
}

#[tokio::test]
async fn staging_and_unstaging_a_literal_path_matches_the_original() {
    LocalSet::new()
        .run_until(async {
            let rust = selected_commit_fixture().await;
            let rust_path = rust.path().to_str().unwrap();
            let selection = |project: &str, mode| StagePathsOptions {
                project_path: project.into(),
                paths: vec!["new[1].txt".into()],
                mode,
            };
            let expected = expected("stage");
            for (index, mode) in [GitStageMode::Stage, GitStageMode::Unstage]
                .into_iter()
                .enumerate()
            {
                assert_eq!(
                    serialized(stage_paths(&selection(rust_path, mode)).await.unwrap()),
                    expected[2 * index]["ok"]
                );
                assert_eq!(
                    serialized(get_status(rust_path).await.unwrap()),
                    expected[2 * index + 1]["ok"]
                );
            }
            assert_eq!(
                rust.run(&["diff", "--cached", "--name-only"]).await,
                "unrelated.txt\n"
            );
            assert_eq!(
                rust.run(&["status", "--porcelain", "-z"]).await,
                " M a.txt\0A  unrelated.txt\0?? new1.txt\0?? new[1].txt\0"
            );
        })
        .await;
}

async fn replace_committed_oid(repo: &GitFixture, result: &mut Value) {
    let oid = repo.run(&["rev-parse", "--short", "HEAD"]).await;
    let output = result["output"].as_str().unwrap();
    assert!(
        output.starts_with(&format!("[main {}]", oid.trim_end())),
        "{output}"
    );
    result["output"] = json!(output.replacen(oid.trim_end(), "<commit>", 1));
}

#[tokio::test]
async fn compares_status_refs_and_literal_selected_commits_without_losing_unrelated_changes() {
    LocalSet::new()
        .run_until(async {
            let rust = selected_commit_fixture().await;
            let rust_path = rust.path().to_str().unwrap();
            let refs = |project: &str| GitRefsOptions {
                project_path: project.into(),
                query: Some("top".into()),
                limit: Some(4),
                sort: None,
            };
            let commit_options = |project: &str| CommitOptions {
                project_path: project.into(),
                message: "selected change".into(),
                files: ["a.txt", "new[1].txt"].map(str::to_owned).into(),
            };
            let expected = expected("selected-commit");
            assert_eq!(
                serialized(get_status(rust_path).await.unwrap()),
                expected[0]["ok"]
            );
            assert_eq!(
                serialized(get_refs(&refs(rust_path), None).await.unwrap()),
                expected[1]["ok"]
            );
            assert_eq!(expected[1]["ok"]["refs"][0]["name"], "topic");
            let index_env = TemporaryGitIndexEnvironment::default();
            let mut committed = serialized(
                commit(&Default::default(), &commit_options(rust_path), &index_env)
                    .await
                    .unwrap(),
            );
            replace_committed_oid(&rust, &mut committed).await;
            assert_eq!(
                committed.to_string(),
                expected[2]["ok"].to_string(),
                "selected-file commit wire order"
            );
            assert_eq!(committed["commitScope"], "selected-files");
            assert_eq!(committed["indexSynchronized"], true);
            assert_eq!(
                serialized(get_status(rust_path).await.unwrap()),
                expected[3]["ok"]
            );
            assert_eq!(
                rust.run(&["show", "--format=", "--name-only", "HEAD", "--"])
                    .await,
                "a.txt\nnew[1].txt\n"
            );
            assert_eq!(
                rust.run(&["diff", "--cached", "--name-only"]).await,
                "unrelated.txt\n"
            );
        })
        .await;
}

async fn whole_index_commit_fixture() -> GitFixture {
    let repo = GitFixture::with_commit().await;
    repo.run(&["checkout", "-b", "side"]).await;
    tokio::fs::write(repo.path().join("side.txt"), "from side\n")
        .await
        .unwrap();
    repo.run(&["add", "side.txt"]).await;
    repo.run(&["commit", "-m", "side change"]).await;
    repo.run(&["checkout", "main"]).await;
    repo.run(&["merge", "--no-ff", "--no-commit", "side"]).await;
    tokio::fs::write(repo.path().join("a.txt"), "selected\n")
        .await
        .unwrap();
    repo
}

#[tokio::test]
async fn compares_the_whole_index_commit_wire_order_with_the_original() {
    LocalSet::new()
        .run_until(async {
            let rust = whole_index_commit_fixture().await;
            let options = |repo: &GitFixture| CommitOptions {
                project_path: repo.path().to_str().unwrap().into(),
                message: "finish merge".into(),
                files: vec!["a.txt".into()],
            };
            let expected = expected("whole-commit");
            let expected = &expected[0]["ok"];
            let mut actual = serialized(
                commit(
                    &Default::default(),
                    &options(&rust),
                    &TemporaryGitIndexEnvironment::default(),
                )
                .await
                .unwrap(),
            );
            replace_committed_oid(&rust, &mut actual).await;
            assert_eq!(
                actual.to_string(),
                expected.to_string(),
                "whole-index commit wire order"
            );
            assert_eq!(actual["commitScope"], "whole-index");
            assert_eq!(rust.run(&["show", "HEAD:side.txt"]).await, "from side\n");
            assert_eq!(
                rust.run(&["show", "-s", "--format=%P", "HEAD"])
                    .await
                    .trim_end()
                    .split(' ')
                    .count(),
                2
            );
        })
        .await;
}

async fn push_fixture() -> (GitFixture, GitFixture) {
    let repo = GitFixture::with_commit().await;
    let remote = GitFixture::empty();
    remote.run(&["init", "--bare", "-b", "main"]).await;
    repo.run(&["remote", "add", "origin", remote.path().to_str().unwrap()])
        .await;
    (repo, remote)
}

#[tokio::test]
async fn compares_a_push_to_a_real_bare_remote_after_checking_the_current_branch() {
    LocalSet::new()
        .run_until(async {
            let (rust, rust_remote) = push_fixture().await;
            let rust_path = rust.path().to_str().unwrap();
            let target = |project: &str, branch: &str| PushOptions {
                project_path: project.into(),
                remote: Some("origin".into()),
                remote_branch: Some(branch.into()),
            };
            let expected = expected("push");
            assert_eq!(
                serialized(get_remote_status(rust_path).await.unwrap()),
                expected[0]["ok"]
            );
            let error = push(&target(rust_path, "other")).await.unwrap_err();
            let error = super::super::service_errors::git_service_error(error)
                .downcast::<garcon_contract::git_error::GitServiceError>()
                .unwrap();
            assert_eq!(error.code.as_str(), expected[1]["error"]["code"]);
            assert_eq!(error.message, expected[1]["error"]["message"]);
            assert_eq!(rust_remote.run(&["for-each-ref"]).await, "");
            assert_eq!(
                serialized(push(&target(rust_path, "main")).await.unwrap()),
                expected[2]["ok"]
            );
            assert_eq!(
                rust_remote.run(&["show-ref"]).await,
                format!(
                    "{} refs/heads/main\n",
                    rust.run(&["rev-parse", "HEAD"]).await.trim()
                )
            );
            assert_eq!(rust_remote.run(&["show", "main:a.txt"]).await, "one\n");
        })
        .await;
}

#[tokio::test]
async fn rejects_paths_outside_the_project_root_as_invalid_input() {
    LocalSet::new()
        .run_until(async {
            let repo = GitFixture::with_commit().await;
            let request = CommitOptions {
                project_path: repo.path().to_str().unwrap().into(),
                message: "outside change".into(),
                files: vec!["../outside.txt".into()],
            };
            let error = commit(
                &Default::default(),
                &request,
                &TemporaryGitIndexEnvironment::default(),
            )
            .await
            .unwrap_err();
            let refusal = error.downcast_ref::<GitDomainError>().unwrap();
            assert_eq!(refusal.code, "INVALID_INPUT");
            assert_eq!(
                refusal.message,
                "Pathspecs must resolve inside the project root."
            );
            let service = git_service_error(error)
                .downcast::<GitServiceError>()
                .unwrap();
            assert_eq!(service.status, 400);
            assert_eq!(service.code, GitServiceErrorCode::GIT_INVALID_INPUT);
            assert_eq!(
                service.message,
                "Pathspecs must resolve inside the project root."
            );
        })
        .await;
}
