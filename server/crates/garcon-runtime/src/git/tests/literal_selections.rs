use garcon_contract::git::{
    ConflictAcceptOptions, FileHistoryOptions, FileOptions, GitConflictSide,
};
use tokio::{fs, task::LocalSet};

use crate::git::{
    conflicts::{accept_conflict_side, mark_conflict_resolved},
    file_history::get_file_history,
    git_fixture::GitFixture,
    pathspecs::literal_git_pathspec,
    status::delete_untracked,
};

const NAMES: [(&str, &str); 3] = [
    ("*.txt", "other.txt"),
    ("[ab].txt", "b.txt"),
    (":(glob)*.txt", "other.txt"),
];

fn select(repo: &GitFixture, file: &str) -> FileOptions {
    FileOptions {
        project_path: repo.path().to_str().unwrap().into(),
        file: file.into(),
    }
}

async fn put(repo: &GitFixture, file: &str, text: &str) {
    fs::write(repo.path().join(file), text).await.unwrap();
}

async fn read(repo: &GitFixture, file: &str) -> String {
    fs::read_to_string(repo.path().join(file)).await.unwrap()
}

async fn track(repo: &GitFixture, file: &str, subject: &str) {
    repo.run(&["add", "--", &literal_git_pathspec(file)]).await;
    repo.run(&["commit", "-m", subject]).await;
}

async fn unmerged(repo: &GitFixture, file: &str) -> String {
    repo.run(&["ls-files", "-u", "-z", "--", &literal_git_pathspec(file)])
        .await
}

async fn plant_stages(repo: &GitFixture, file: &str) {
    let mut records = String::new();
    for (i, bytes) in [b"base\n".as_slice(), b"ours\n", b"theirs\n"]
        .into_iter()
        .enumerate()
    {
        let hash = repo
            .git(&["hash-object", "-w", "--stdin"], Some(bytes))
            .await;
        records.push_str(&format!("100644 {} {}\t{file}\0", hash.trim_end(), i + 1));
    }
    repo.git(
        &["update-index", "-z", "--index-info"],
        Some(records.as_bytes()),
    )
    .await;
    put(repo, file, "<<<<<<< ours\n=======\n>>>>>>> theirs\n").await;
}

#[tokio::test]
async fn rejects_recursive_deletion_of_a_directory_with_clean_tracked_descendants() {
    LocalSet::new()
        .run_until(async {
            let repo = GitFixture::with_commit().await;
            fs::create_dir(repo.path().join("dir")).await.unwrap();
            put(&repo, "dir/kept.txt", "tracked\n").await;
            track(&repo, "dir/kept.txt", "track descendant").await;
            put(&repo, "dir/new.txt", "untracked\n").await;
            let error = delete_untracked(&select(&repo, "dir")).await.unwrap_err();
            assert!(error.to_string().contains("tracked by Git"));
            assert_eq!(read(&repo, "dir/kept.txt").await, "tracked\n");
            assert_eq!(read(&repo, "dir/new.txt").await, "untracked\n");
            assert_eq!(read(&repo, "a.txt").await, "one\n");
        })
        .await;
}

#[tokio::test]
async fn does_not_delete_the_root_of_an_empty_repository() {
    LocalSet::new()
        .run_until(async {
            let repo = GitFixture::with_commit().await;
            repo.run(&["rm", "a.txt"]).await;
            put(&repo, "new.txt", "untracked\n").await;
            for file in [".", "", "./"] {
                let error = delete_untracked(&select(&repo, file)).await.unwrap_err();
                assert!(
                    error.to_string().contains("project directory"),
                    "{file:?}: {error}"
                );
            }
            assert_eq!(
                repo.run(&["rev-parse", "--is-inside-work-tree"])
                    .await
                    .trim(),
                "true"
            );
            assert_eq!(read(&repo, "new.txt").await, "untracked\n");
        })
        .await;
}

#[tokio::test]
async fn refuses_deleting_a_tracked_literal() {
    LocalSet::new()
        .run_until(async {
            for (file, sibling) in NAMES {
                let repo = GitFixture::with_commit().await;
                put(&repo, file, "tracked\n").await;
                track(&repo, file, "track literal").await;
                put(&repo, sibling, "untracked\n").await;
                let error = delete_untracked(&select(&repo, file)).await.unwrap_err();
                assert!(
                    error.to_string().contains("tracked by Git"),
                    "{file}: {error}"
                );
                assert_eq!(read(&repo, file).await, "tracked\n");
                assert_eq!(read(&repo, sibling).await, "untracked\n");
            }
        })
        .await;
}

#[tokio::test]
async fn accepts_only_the_requested_conflict_side_for_a_literal() {
    LocalSet::new()
        .run_until(async {
            for (file, sibling) in NAMES {
                for (side, contents) in [
                    (GitConflictSide::Ours, "ours\n"),
                    (GitConflictSide::Theirs, "theirs\n"),
                ] {
                    let repo = GitFixture::with_commit().await;
                    plant_stages(&repo, file).await;
                    plant_stages(&repo, sibling).await;
                    let before = unmerged(&repo, sibling).await;
                    accept_conflict_side(
                        &ConflictAcceptOptions {
                            project_path: repo.path().to_str().unwrap().into(),
                            file: file.into(),
                            side,
                        },
                        None,
                    )
                    .await
                    .unwrap();
                    assert_eq!(read(&repo, file).await, contents);
                    assert!(unmerged(&repo, file).await.is_empty());
                    assert_eq!(unmerged(&repo, sibling).await, before);
                    assert!(read(&repo, sibling).await.contains("<<<<<<<"));
                }
            }
        })
        .await;
}

#[tokio::test]
async fn marks_only_the_literal_resolved_without_staging_sibling_conflict_markers() {
    LocalSet::new()
        .run_until(async {
            for (file, sibling) in NAMES {
                let repo = GitFixture::with_commit().await;
                plant_stages(&repo, file).await;
                plant_stages(&repo, sibling).await;
                put(&repo, file, "resolved\n").await;
                let before = unmerged(&repo, sibling).await;
                mark_conflict_resolved(&select(&repo, file), None)
                    .await
                    .unwrap();
                assert_eq!(repo.run(&["show", &format!(":{file}")]).await, "resolved\n");
                assert_eq!(unmerged(&repo, sibling).await, before);
            }
        })
        .await;
}

#[tokio::test]
async fn limits_history_to_the_literal() {
    LocalSet::new()
        .run_until(async {
            for (file, sibling) in NAMES {
                let repo = GitFixture::with_commit().await;
                put(&repo, file, "literal\n").await;
                track(&repo, file, "literal change").await;
                put(&repo, sibling, "sibling\n").await;
                track(&repo, sibling, "sibling change").await;
                let history = get_file_history(
                    &FileHistoryOptions {
                        project_path: repo.path().to_str().unwrap().into(),
                        file: file.into(),
                        limit: None,
                    },
                    None,
                )
                .await
                .unwrap();
                let subjects: Vec<_> = history
                    .commits
                    .iter()
                    .map(|commit| commit.subject.as_str())
                    .collect();
                assert_eq!(subjects, ["literal change"]);
            }
        })
        .await;
}

#[tokio::test]
async fn deletes_only_the_requested_untracked_file_or_directory() {
    LocalSet::new()
        .run_until(async {
            let repo = GitFixture::with_commit().await;
            put(&repo, "*.txt", "literal\n").await;
            put(&repo, "other.txt", "sibling\n").await;
            delete_untracked(&select(&repo, "*.txt")).await.unwrap();
            assert!(!repo.path().join("*.txt").exists());
            assert_eq!(read(&repo, "other.txt").await, "sibling\n");
            fs::create_dir(repo.path().join("dir")).await.unwrap();
            put(&repo, "dir/new.txt", "new\n").await;
            delete_untracked(&select(&repo, "dir")).await.unwrap();
            assert!(!repo.path().join("dir").exists());
            assert_eq!(read(&repo, "a.txt").await, "one\n");
        })
        .await;
}
