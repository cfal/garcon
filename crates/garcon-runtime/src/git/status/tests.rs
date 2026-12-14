use tokio::{fs, task::LocalSet};

use super::get_status;
use crate::git::git_fixture::GitFixture;

#[test]
fn network_commands_default_to_thirty_seconds() {
    assert_eq!(super::network_git_options().timeout_ms, Some(30_000.0));
}

#[cfg(unix)]
#[tokio::test]
async fn preserves_literal_filenames_rather_than_porcelain_quoting_or_trimming() {
    LocalSet::new()
        .run_until(async {
            let repo = GitFixture::with_commit().await;
            let names = [" line\nbreak ", "-literal [file].txt", "quote\".txt"];
            for name in names {
                fs::write(repo.path().join(name), "synthetic")
                    .await
                    .unwrap();
            }
            let mut status = get_status(repo.path().to_str().unwrap()).await.unwrap();
            status.untracked.sort();
            assert_eq!(status.untracked, names);
        })
        .await;
}

#[cfg(unix)]
#[tokio::test]
async fn classifies_typechanged_unmerged_and_mixed_status_paths_instead_of_dropping_them() {
    use std::fmt::Write;

    LocalSet::new()
        .run_until(async {
            let repo = GitFixture::with_commit().await;
            let root = repo.path();
            fs::write(root.join("t.txt"), "one\n").await.unwrap();
            repo.run(&["add", "t.txt"]).await;
            repo.run(&["commit", "-m", "add t"]).await;
            for path in [root.join("a.txt"), root.join("t.txt")] {
                fs::remove_file(&path).await.unwrap();
                fs::symlink("nowhere", path).await.unwrap();
            }
            repo.run(&["add", "t.txt"]).await;
            fs::write(root.join("ad.txt"), "staged\n").await.unwrap();
            repo.run(&["add", "ad.txt"]).await;
            fs::remove_file(root.join("ad.txt")).await.unwrap();
            let mut entries = String::new();
            for (stage, text) in [(1, "base\n"), (2, "ours\n"), (3, "theirs\n")] {
                let oid = repo
                    .git(&["hash-object", "-w", "--stdin"], Some(text.as_bytes()))
                    .await;
                writeln!(entries, "100644 {} {stage}\tuu.txt", oid.trim()).unwrap();
            }
            repo.git(&["update-index", "--index-info"], Some(entries.as_bytes()))
                .await;
            fs::write(root.join("untracked.txt"), "new\n")
                .await
                .unwrap();

            let status = get_status(root.to_str().unwrap()).await.unwrap();
            assert_eq!(status.modified, ["a.txt", "t.txt", "uu.txt"]);
            assert_eq!(status.added, ["ad.txt"]);
            assert!(status.deleted.is_empty());
            assert_eq!(status.untracked, ["untracked.txt"]);
        })
        .await;
}

async fn assert_rename_is_excluded(repo: &GitFixture, expected: &str) {
    assert_eq!(repo.run(&["status", "--porcelain"]).await.trim(), expected);
    let status = get_status(repo.path().to_str().unwrap()).await.unwrap();
    assert!(status.modified.is_empty(), "{status:?}");
    assert!(status.added.is_empty(), "{status:?}");
    assert!(status.deleted.is_empty(), "{status:?}");
    assert!(status.untracked.is_empty(), "{status:?}");
}

#[tokio::test]
async fn drops_rename_entries_instead_of_leaking_the_arrow_string_as_a_path() {
    LocalSet::new()
        .run_until(async {
            let repo = GitFixture::with_commit().await;
            repo.run(&["config", "status.renames", "true"]).await;
            repo.run(&["mv", "a.txt", "moved.txt"]).await;
            fs::write(repo.path().join("moved.txt"), "two\n")
                .await
                .unwrap();
            assert_rename_is_excluded(&repo, "RM a.txt -> moved.txt").await;
        })
        .await;
}

#[tokio::test]
async fn drops_unstaged_rename_entries_reported_through_an_intent_to_add_destination() {
    LocalSet::new()
        .run_until(async {
            let repo = GitFixture::with_commit().await;
            let root = repo.path();
            repo.run(&["config", "status.renames", "true"]).await;
            fs::copy(root.join("a.txt"), root.join("dst.txt"))
                .await
                .unwrap();
            repo.run(&["add", "dst.txt"]).await;
            repo.run(&["commit", "-m", "add dst"]).await;
            repo.run(&["rm", "--cached", "dst.txt"]).await;
            repo.run(&["add", "-N", "dst.txt"]).await;
            fs::remove_file(root.join("a.txt")).await.unwrap();
            assert_rename_is_excluded(&repo, "DR a.txt -> dst.txt").await;
        })
        .await;
}

#[test]
fn reads_tracking_counts_from_ascii_digits_only() {
    let counts = super::TRACKING_COUNTS
        .captures("ahead 3, behind 12")
        .unwrap();
    assert_eq!((&counts[1], &counts[2]), ("3", "12"));
    assert!(!super::TRACKING_COUNTS.is_match("ahead \u{663}"));
}
