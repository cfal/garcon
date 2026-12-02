use std::path::Path;

use garcon_contract::git::FileOptions;
use tokio::{fs, task::LocalSet};

use crate::git::{discard::discard, git_fixture::GitFixture, pathspecs::literal_git_pathspec};

async fn write(repo: &GitFixture, file: &str, text: &str) {
    fs::write(repo.path().join(file), text).await.unwrap();
}

async fn read(repo: &GitFixture, file: &str) -> String {
    fs::read_to_string(repo.path().join(file)).await.unwrap()
}

async fn apply(project: &Path, file: &str) {
    let response = LocalSet::new()
        .run_until(discard(&FileOptions {
            project_path: project.to_str().unwrap().into(),
            file: file.into(),
        }))
        .await
        .unwrap();
    assert!(response.success);
}

async fn status(repo: &GitFixture) -> String {
    repo.run(&["status", "--porcelain"]).await
}

async fn commit_path(repo: &GitFixture, file: &str, subject: &str) {
    repo.run(&["add", "--", &literal_git_pathspec(file)]).await;
    repo.run(&["commit", "-m", subject]).await;
}

async fn staged_addition() -> GitFixture {
    let repo = GitFixture::with_commit().await;
    write(&repo, "added.txt", "staged\n").await;
    repo.run(&["add", "added.txt"]).await;
    repo
}

async fn assert_restored_staged_addition(repo: &GitFixture, previous: &str) {
    assert_eq!(status(repo).await, previous);
    apply(repo.path(), "added.txt").await;
    assert_eq!(status(repo).await, "A  added.txt\n");
    assert_eq!(read(repo, "added.txt").await, "staged\n");
}

#[tokio::test]
async fn restores_worktree_deleted_staged_added_files_instead_of_dropping_the_addition() {
    let repo = staged_addition().await;
    fs::remove_file(repo.path().join("added.txt"))
        .await
        .unwrap();
    assert_restored_staged_addition(&repo, "AD added.txt\n").await;
}

#[cfg(unix)]
#[tokio::test]
async fn restores_typechanged_staged_added_files_instead_of_silently_no_opping() {
    let repo = staged_addition().await;
    let path = repo.path().join("added.txt");
    fs::remove_file(&path).await.unwrap();
    fs::symlink("elsewhere.txt", &path).await.unwrap();
    assert_restored_staged_addition(&repo, "AT added.txt\n").await;
    assert!(!fs::symlink_metadata(path).await.unwrap().is_symlink());
}

#[cfg(unix)]
#[tokio::test]
async fn restores_unstaged_typechanges_on_tracked_files() {
    let repo = GitFixture::with_commit().await;
    let path = repo.path().join("a.txt");
    fs::remove_file(&path).await.unwrap();
    fs::symlink("elsewhere.txt", &path).await.unwrap();
    assert_eq!(status(&repo).await, " T a.txt\n");
    apply(repo.path(), "a.txt").await;
    assert_eq!(status(&repo).await, "");
    assert!(!fs::symlink_metadata(path).await.unwrap().is_symlink());
    assert_eq!(read(&repo, "a.txt").await, "one\n");
}

#[tokio::test]
async fn unstages_index_only_staged_additions_which_have_no_worktree_changes_to_restore() {
    let repo = staged_addition().await;
    assert_eq!(status(&repo).await, "A  added.txt\n");
    apply(repo.path(), "added.txt").await;
    assert_eq!(status(&repo).await, "?? added.txt\n");
    assert_eq!(read(&repo, "added.txt").await, "staged\n");
}

async fn unmerged(repo: &GitFixture, file: &str, stages: &[(u8, &str)]) {
    let mut records = format!("0 {}\t{file}\0", "0".repeat(40));
    for (stage, text) in stages {
        let hash = repo
            .git(&["hash-object", "-w", "--stdin"], Some(text.as_bytes()))
            .await;
        records.push_str(&format!("100644 {} {stage}\t{file}\0", hash.trim()));
    }
    repo.git(
        &["update-index", "-z", "--index-info"],
        Some(records.as_bytes()),
    )
    .await;
}

async fn preserves_worktree_copy(stages: &[(u8, &str)], status_before: &str, text: &str) {
    let repo = GitFixture::with_commit().await;
    unmerged(&repo, "u.txt", stages).await;
    write(&repo, "u.txt", text).await;
    assert_eq!(status(&repo).await, format!("{status_before} u.txt\n"));
    apply(repo.path(), "u.txt").await;
    assert_eq!(status(&repo).await, "?? u.txt\n");
    assert_eq!(read(&repo, "u.txt").await, text);
}

#[tokio::test]
async fn resolves_unmerged_added_by_them_files_instead_of_silently_no_opping() {
    preserves_worktree_copy(&[(3, "theirs\n")], "UA", "theirs\n").await;
}

#[tokio::test]
async fn resolves_unmerged_added_by_us_files_instead_of_silently_no_opping() {
    preserves_worktree_copy(&[(2, "ours\n")], "AU", "ours\n").await;
}

async fn restores_head(stages: &[(u8, &str)], status_before: &str) {
    let repo = GitFixture::with_commit().await;
    unmerged(&repo, "a.txt", stages).await;
    write(&repo, "a.txt", "<<<<<<< ours\n").await;
    assert_eq!(status(&repo).await, format!("{status_before} a.txt\n"));
    apply(repo.path(), "a.txt").await;
    assert_eq!(status(&repo).await, "");
    assert_eq!(read(&repo, "a.txt").await, "one\n");
}

#[tokio::test]
async fn reverts_both_modified_conflicts_to_the_head_version() {
    restores_head(&[(1, "base\n"), (2, "ours\n"), (3, "theirs\n")], "UU").await;
}

#[tokio::test]
async fn reverts_modified_by_us_deleted_by_them_conflicts_to_the_head_version() {
    restores_head(&[(1, "base\n"), (2, "ours\n")], "UD").await;
}

#[tokio::test]
async fn resolves_deleted_by_us_conflicts_leaving_the_worktree_copy_untracked() {
    preserves_worktree_copy(&[(1, "base\n"), (3, "theirs\n")], "DU", "theirs\n").await;
}

#[tokio::test]
async fn resolves_both_deleted_conflicts_cleanly() {
    let repo = GitFixture::with_commit().await;
    unmerged(&repo, "u.txt", &[(1, "base\n")]).await;
    assert_eq!(status(&repo).await, "DD u.txt\n");
    apply(repo.path(), "u.txt").await;
    assert_eq!(status(&repo).await, "");
    assert!(!fs::try_exists(repo.path().join("u.txt")).await.unwrap());
}

#[tokio::test]
async fn reverts_both_added_conflicts_to_the_head_version_without_leaving_markers() {
    let repo = GitFixture::with_commit().await;
    repo.run(&["checkout", "-b", "other"]).await;
    write(&repo, "f.txt", "theirs\n").await;
    commit_path(&repo, "f.txt", "theirs adds").await;
    repo.run(&["checkout", "main"]).await;
    write(&repo, "f.txt", "ours\n").await;
    commit_path(&repo, "f.txt", "ours adds").await;
    let merge = tokio::process::Command::new("git")
        .current_dir(repo.path())
        .args(["merge", "other"])
        .env("GIT_EDITOR", "true")
        .output()
        .await
        .unwrap();
    assert_eq!(merge.status.code(), Some(1));
    assert_eq!(status(&repo).await, "AA f.txt\n");
    assert!(read(&repo, "f.txt").await.contains("<<<<<<<"));
    apply(repo.path(), "f.txt").await;
    assert_eq!(status(&repo).await, "");
    assert_eq!(read(&repo, "f.txt").await, "ours\n");
}

const LONG: &str = "one\ntwo\nthree\nfour\n";
const EDITED: &str = "one\ntwo\nthree\nfour\nfive\n";

async fn rename_repo(source_content: &str) -> GitFixture {
    let repo = GitFixture::with_commit().await;
    repo.run(&["config", "status.renames", "true"]).await;
    if source_content != "one\n" {
        write(&repo, "a.txt", source_content).await;
        repo.run(&["commit", "-am", "longer source"]).await;
    }
    repo
}

async fn tracked_destination_rename(source_content: &str, dest_content: &str) -> GitFixture {
    let repo = rename_repo(source_content).await;
    write(&repo, "dst.txt", source_content).await;
    commit_path(&repo, "dst.txt", "add dst").await;
    repo.run(&["rm", "--cached", "dst.txt"]).await;
    repo.run(&["add", "-N", "dst.txt"]).await;
    write(&repo, "dst.txt", dest_content).await;
    fs::remove_file(repo.path().join("a.txt")).await.unwrap();
    assert_eq!(status(&repo).await, "DR a.txt -> dst.txt\n");
    repo
}

#[tokio::test]
async fn reverts_unstaged_renames_by_restoring_both_source_and_destination() {
    let repo = tracked_destination_rename("one\n", "one\n").await;
    apply(repo.path(), "dst.txt").await;
    assert_eq!(status(&repo).await, "");
    assert_eq!(read(&repo, "a.txt").await, "one\n");
    assert_eq!(read(&repo, "dst.txt").await, "one\n");
}

async fn new_destination_rename(source_content: &str, dest_content: &str) -> GitFixture {
    let repo = rename_repo(source_content).await;
    write(&repo, "renamed.txt", dest_content).await;
    repo.run(&["add", "-N", "renamed.txt"]).await;
    fs::remove_file(repo.path().join("a.txt")).await.unwrap();
    assert_eq!(status(&repo).await, " R a.txt -> renamed.txt\n");
    repo
}

#[tokio::test]
async fn preserves_worktree_content_when_discarding_a_rename_onto_a_new_path() {
    let repo = new_destination_rename(LONG, EDITED).await;
    apply(repo.path(), "renamed.txt").await;
    assert_eq!(status(&repo).await, "?? renamed.txt\n");
    assert_eq!(read(&repo, "a.txt").await, LONG);
    assert_eq!(read(&repo, "renamed.txt").await, EDITED);
}

#[tokio::test]
async fn discards_worktree_renames_from_their_source_path() {
    let repo = new_destination_rename("one\n", "one\n").await;
    apply(repo.path(), "a.txt").await;
    assert_eq!(status(&repo).await, "?? renamed.txt\n");
    assert_eq!(read(&repo, "a.txt").await, "one\n");
}

#[tokio::test]
async fn preserves_worktree_content_when_discarding_intent_to_add_entries() {
    let repo = GitFixture::with_commit().await;
    write(&repo, "new.txt", "content\n").await;
    repo.run(&["add", "-N", "new.txt"]).await;
    assert_eq!(status(&repo).await, " A new.txt\n");
    apply(repo.path(), "new.txt").await;
    assert_eq!(status(&repo).await, "?? new.txt\n");
    assert_eq!(read(&repo, "new.txt").await, "content\n");
}

async fn discards_from_subdirectory(directory: &str) {
    let repo = GitFixture::with_commit().await;
    let project = repo.path().join(directory);
    let file = format!("{directory}/x.txt");
    fs::create_dir(&project).await.unwrap();
    write(&repo, &file, "sub content\n").await;
    commit_path(&repo, &file, "add nested").await;
    write(&repo, &file, "edited\n").await;
    apply(&project, "x.txt").await;
    assert_eq!(status(&repo).await, "");
    assert_eq!(read(&repo, &file).await, "sub content\n");
}

#[tokio::test]
async fn discards_through_a_project_path_below_the_repository_root() {
    discards_from_subdirectory("sub").await;
}

#[tokio::test]
async fn keeps_a_tracked_rename_destination_as_a_modification_when_its_content_differs() {
    let edited = "one\ntwo\nthree\nfour\nedited\n";
    let repo = tracked_destination_rename(LONG, edited).await;
    apply(repo.path(), "dst.txt").await;
    assert_eq!(status(&repo).await, " M dst.txt\n");
    assert_eq!(read(&repo, "a.txt").await, LONG);
    assert_eq!(read(&repo, "dst.txt").await, edited);
}

#[cfg(unix)]
#[tokio::test]
async fn treats_a_conflicted_file_named_like_a_pathspec_glob_literally() {
    let repo = GitFixture::with_commit().await;
    write(&repo, "*", "head-star\n").await;
    commit_path(&repo, "*", "add star").await;
    unmerged(&repo, "*", &[(1, "base\n"), (2, "ours\n"), (3, "theirs\n")]).await;
    write(&repo, "a.txt", "edited\n").await;
    assert_eq!(status(&repo).await, "UU *\n M a.txt\n");
    apply(repo.path(), "*").await;
    assert_eq!(status(&repo).await, " M a.txt\n");
    assert_eq!(read(&repo, "*").await, "head-star\n");
    assert_eq!(read(&repo, "a.txt").await, "edited\n");
}

async fn worktree_copy() -> GitFixture {
    let repo = GitFixture::with_commit().await;
    repo.run(&["config", "status.renames", "copies"]).await;
    write(&repo, "z.txt", "one\n").await;
    repo.run(&["rm", "a.txt"]).await;
    commit_path(&repo, "z.txt", "add z").await;
    write(&repo, "a2.txt", "one\n").await;
    repo.run(&["add", "-N", "a2.txt"]).await;
    write(&repo, "z.txt", "one\nedit\n").await;
    assert_eq!(status(&repo).await, " C z.txt -> a2.txt\n M z.txt\n");
    repo
}

#[tokio::test]
async fn prefers_the_requested_paths_own_entry_over_a_rename_original() {
    let repo = worktree_copy().await;
    apply(repo.path(), "z.txt").await;
    assert_eq!(read(&repo, "z.txt").await, "one\n");
    assert_eq!(
        repo.run(&["ls-files", "--cached", "a2.txt"]).await,
        "a2.txt\n"
    );
    assert_eq!(read(&repo, "a2.txt").await, "one\n");
}

#[tokio::test]
async fn resets_only_the_destination_when_discarding_a_worktree_copy() {
    let repo = worktree_copy().await;
    apply(repo.path(), "a2.txt").await;
    assert_eq!(status(&repo).await, " M z.txt\n?? a2.txt\n");
    assert_eq!(read(&repo, "z.txt").await, "one\nedit\n");
    assert_eq!(read(&repo, "a2.txt").await, "one\n");
}

#[cfg(unix)]
#[tokio::test]
async fn discards_through_a_project_path_containing_a_newline() {
    discards_from_subdirectory("sub\nline").await;
}

async fn restore_source_with_staged_change(added: bool) {
    let repo = rename_repo("one\n").await;
    let (source, dest, text, flag) = if added {
        ("b.txt", "c.txt", "staged content\n", "A")
    } else {
        write(&repo, "s.txt", "base\n").await;
        commit_path(&repo, "s.txt", "add s").await;
        ("s.txt", "t.txt", "staged edit\n", "M")
    };
    write(&repo, source, text).await;
    repo.run(&["add", source]).await;
    fs::rename(repo.path().join(source), repo.path().join(dest))
        .await
        .unwrap();
    repo.run(&["add", "-N", dest]).await;
    assert_eq!(
        status(&repo).await,
        format!("{flag}  {source}\n R {source} -> {dest}\n")
    );
    apply(repo.path(), source).await;
    assert_eq!(
        status(&repo).await,
        format!("{flag}  {source}\n?? {dest}\n")
    );
    assert_eq!(read(&repo, source).await, text);
}

#[tokio::test]
async fn restores_a_staged_addition_consumed_by_a_worktree_rename() {
    restore_source_with_staged_change(true).await;
}

#[tokio::test]
async fn restores_a_staged_modification_consumed_by_a_worktree_rename() {
    restore_source_with_staged_change(false).await;
}

#[tokio::test]
async fn leaves_index_only_deletions_untouched_instead_of_failing_restore() {
    let repo = GitFixture::with_commit().await;
    fs::remove_file(repo.path().join("a.txt")).await.unwrap();
    repo.run(&["rm", "--cached", "a.txt"]).await;
    assert_eq!(status(&repo).await, "D  a.txt\n");
    let index = fs::read(repo.path().join(".git/index")).await.unwrap();
    apply(repo.path(), "a.txt").await;
    assert_eq!(status(&repo).await, "D  a.txt\n");
    assert_eq!(
        fs::read(repo.path().join(".git/index")).await.unwrap(),
        index
    );
    assert!(!fs::try_exists(repo.path().join("a.txt")).await.unwrap());
}
