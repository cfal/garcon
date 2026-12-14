use std::cell::RefCell;

use garcon_contract::git::CommitMessageContextOptions;
use garcon_interface::resources::ExecutorResult;
use tokio::task::LocalSet;

use super::super::git_fixture::GitFixture;
use super::super::status::{collect_commit_message_context, collect_commit_message_diff_context};
use super::super::types::{GitCommandOptions, GitCommandResult};

async fn context(repo: &GitFixture, files: &[&str]) -> String {
    collect_commit_message_context(
        &CommitMessageContextOptions {
            project_path: repo.path().to_str().unwrap().into(),
            files: files.iter().map(|file| (*file).into()).collect(),
        },
        None,
    )
    .await
    .unwrap()
    .diff
}

#[tokio::test]
async fn builds_the_staged_diff_with_one_batched_pathspec_command_for_normal_selections() {
    let calls = RefCell::new(Vec::new());
    let diff = collect_commit_message_diff_context(
        "/repo",
        &["src/a.ts".into(), "src/b.ts".into()],
        None,
        &async |cwd: &str,
                args: Vec<String>,
                options: GitCommandOptions|
               -> ExecutorResult<GitCommandResult> {
            calls.borrow_mut().push((cwd.to_owned(), args, options));
            Ok(GitCommandResult {
                stdout: "patch text".into(),
                stderr: String::new(),
            })
        },
    )
    .await
    .unwrap();
    assert_eq!(diff, "patch text");
    let calls = calls.into_inner();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].0, "/repo");
    assert_eq!(
        calls[0].1,
        [
            "diff",
            "--cached",
            "--no-ext-diff",
            "--no-color",
            "-U10",
            "--",
            "src/a.ts",
            "src/b.ts",
        ]
    );
    assert!(calls[0].2.disable_optional_locks);
    assert_eq!(calls[0].2.max_stdout_bytes, Some(320_000));
    assert_eq!(calls[0].2.truncate_stdout, Some(true));
}

#[tokio::test]
async fn captures_selected_multi_file_staged_diffs_from_a_real_repository() {
    LocalSet::new()
        .run_until(async {
            let repo = GitFixture::with_commit().await;
            tokio::fs::create_dir(repo.path().join("feature"))
                .await
                .unwrap();
            for (path, content) in [
                ("feature/a.txt", "alpha\n"),
                ("feature/name with space.txt", "space\n"),
                ("unselected.txt", "skip\n"),
            ] {
                tokio::fs::write(repo.path().join(path), content)
                    .await
                    .unwrap();
            }
            repo.run(&[
                "add",
                "feature/a.txt",
                "feature/name with space.txt",
                "unselected.txt",
            ])
            .await;

            let diff = context(&repo, &["feature/a.txt", "feature/name with space.txt"]).await;

            assert!(diff.contains("diff --git a/feature/a.txt b/feature/a.txt"));
            assert!(diff.contains("+alpha"));
            assert!(diff.contains(
                "diff --git a/feature/name with space.txt b/feature/name with space.txt"
            ));
            assert!(diff.contains("+space"));
            assert!(!diff.contains("unselected.txt"));
            assert!(!diff.contains("+skip"));
        })
        .await;
}

#[tokio::test]
async fn uses_ten_lines_of_hunk_context_for_generated_commit_message_prompts() {
    LocalSet::new()
        .run_until(async {
            let repo = GitFixture::with_commit().await;
            let file = repo.path().join("a.txt");
            let mut lines: Vec<String> = (1..=25).map(|index| format!("line {index}")).collect();
            let text = |lines: &[String]| format!("{}\n", lines.join("\n"));
            tokio::fs::write(&file, text(&lines)).await.unwrap();
            repo.run(&["add", "a.txt"]).await;
            repo.run(&["commit", "-m", "expand fixture"]).await;
            lines[12] = "line 13 changed".into();
            tokio::fs::write(&file, text(&lines)).await.unwrap();
            repo.run(&["add", "a.txt"]).await;

            let diff = context(&repo, &["a.txt"]).await;

            assert!(diff.contains("@@ -3,21 +3,21 @@"), "{diff}");
            assert!(diff.contains("\n line 3\n"));
            assert!(diff.contains("-line 13\n"));
            assert!(diff.contains("+line 13 changed\n"));
            assert!(diff.contains("\n line 23\n"));
            assert!(!diff.contains("\n line 2\n"));
            assert!(!diff.contains("\n line 24\n"));
        })
        .await;
}
