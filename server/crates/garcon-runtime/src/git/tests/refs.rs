use std::{
    cell::RefCell,
    future::{Future, poll_fn},
    rc::Rc,
    task::Poll,
};

use garcon_contract::{
    git::{
        BlameOptions, BranchOptions, CheckoutOptions, CreateWorktreeOptions,
        GitComparisonEndpointSide, GitComparisonMode, GitComparisonRevisionEndpoint,
        GitComparisonRevisionKind, GitComparisonSnapshotOptions, GitComparisonSnapshotResponse,
        GitComparisonToEndpoint, GitRefKind, GitRefOption, GitRefSort, GitRefsOptions, PushOptions,
    },
    git_refs::{GitRefSortDirection as Direction, GitRefSortKey as Key},
};
use garcon_interface::resources::ExecutorResult;
use tokio::{fs, task::LocalSet};
use tokio_util::sync::CancellationToken;

use crate::git::{
    comparison::ComparisonOperations,
    file_history::get_blame,
    git_domain_error::GitDomainError,
    git_fixture::GitFixture,
    operation_context::is_git_cancellation,
    review_diff_batch::GitReviewDiffBatchContext,
    review_document_registry::GitReviewDocumentRegistry,
    status::{checkout, create_branch, get_refs, push},
    temporary_index::TemporaryGitIndexEnvironment,
    worktrees::create_worktree,
};

fn options(
    project: &str,
    query: Option<&str>,
    limit: Option<u32>,
    sort: Option<GitRefSort>,
) -> GitRefsOptions {
    GitRefsOptions {
        project_path: project.into(),
        query: query.map(str::to_owned),
        limit,
        sort,
    }
}

fn project(repo: &GitFixture) -> &str {
    repo.path().to_str().unwrap()
}

async fn refs(
    repo: &GitFixture,
    query: Option<&str>,
    limit: Option<u32>,
    sort: Option<(Key, Direction)>,
) -> Vec<GitRefOption> {
    get_refs(
        &options(
            project(repo),
            query,
            limit,
            sort.map(|(key, direction)| GitRefSort { key, direction }),
        ),
        None,
    )
    .await
    .unwrap()
    .refs
}

fn names(refs: &[GitRefOption]) -> Vec<&str> {
    refs.iter().map(|entry| entry.name.as_str()).collect()
}

fn assert_invalid<T>(result: ExecutorResult<T>, message: &str) {
    let error = result.err().expect("expected an invalid-input error");
    let error = error.downcast_ref::<GitDomainError>().unwrap();
    assert_eq!(error.code, "INVALID_INPUT");
    assert_eq!(error.message, message);
}

async fn checkout_ref(
    repo: &GitFixture,
    reference: &str,
    ref_kind: Option<GitRefKind>,
) -> ExecutorResult<()> {
    checkout(
        &CheckoutOptions {
            project_path: project(repo).into(),
            reference: reference.into(),
            ref_kind,
        },
        None,
    )
    .await
    .map(|_| ())
}

async fn branch(repo: &GitFixture, branch: &str, base_ref: Option<&str>) -> ExecutorResult<()> {
    create_branch(
        &BranchOptions {
            project_path: project(repo).into(),
            branch: branch.into(),
            base_ref: base_ref.map(str::to_owned),
        },
        None,
    )
    .await
    .map(|_| ())
}

#[tokio::test]
async fn lists_local_branches_by_default_and_finds_remote_branches_and_tags_by_search() {
    LocalSet::new()
        .run_until(async {
            let repo = GitFixture::with_commit().await;
            repo.run(&["tag", "v1.0.0"]).await;
            repo.run(&["update-ref", "refs/remotes/origin/main", "HEAD"])
                .await;
            repo.run(&[
                "symbolic-ref",
                "refs/remotes/origin/HEAD",
                "refs/remotes/origin/main",
            ])
            .await;
            for (query, name, reference, kind, current) in [
                (
                    None,
                    "main",
                    "refs/heads/main",
                    GitRefKind::LocalBranch,
                    Some(true),
                ),
                (
                    Some("origin/main"),
                    "origin/main",
                    "refs/remotes/origin/main",
                    GitRefKind::RemoteBranch,
                    None,
                ),
                (
                    Some("v1.0.0"),
                    "v1.0.0",
                    "refs/tags/v1.0.0",
                    GitRefKind::Tag,
                    None,
                ),
            ] {
                let entries = refs(&repo, query, None, None).await;
                assert_eq!(entries.len(), 1, "{entries:?}");
                assert_eq!(entries[0].name, name);
                assert_eq!(entries[0].reference, reference);
                assert_eq!(entries[0].kind, kind);
                assert!(entries[0].updated_at.is_some());
                assert_eq!(entries[0].is_current, current);
            }
        })
        .await;
}

#[tokio::test]
async fn returns_bounded_ref_search_results() {
    LocalSet::new()
        .run_until(async {
            let repo = GitFixture::with_commit().await;
            for remote in ["origin", "upstream"] {
                repo.run(&["update-ref", &format!("refs/remotes/{remote}/main"), "HEAD"])
                    .await;
            }
            let entries = refs(&repo, Some("main"), Some(1), None).await;
            assert_eq!(entries.len(), 1);
            assert!(entries[0].name.contains("main"));
        })
        .await;
}

async fn dated_git(repo: &GitFixture, date: &str, args: &[&str]) {
    let output = tokio::process::Command::new("git")
        .current_dir(repo.path())
        .args(args)
        .env("GIT_AUTHOR_DATE", date)
        .env("GIT_COMMITTER_DATE", date)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", repo.path().join("fixture.gitconfig"))
        .output()
        .await
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[tokio::test]
async fn sorts_before_limiting_and_reports_branch_and_tag_creator_timestamps() {
    LocalSet::new()
        .run_until(async {
            let repo = GitFixture::with_commit().await;
            for (text, date, branch) in [
                ("old", "2024-01-01T00:00:00Z", "candidate-old"),
                ("new", "2024-03-01T00:00:00Z", "candidate-new"),
            ] {
                fs::write(repo.path().join("a.txt"), text).await.unwrap();
                dated_git(&repo, date, &["commit", "-am", text]).await;
                repo.run(&["branch", branch]).await;
            }
            for branch in ["tie-b", "tie-a"] {
                repo.run(&["branch", branch]).await;
            }
            repo.run(&["update-ref", "refs/remotes/origin/candidate-new", "HEAD"])
                .await;
            repo.run(&["tag", "release-light", "candidate-old"]).await;
            dated_git(
                &repo,
                "2024-04-01T00:00:00Z",
                &[
                    "tag",
                    "-a",
                    "release-annotated",
                    "candidate-old",
                    "-m",
                    "release",
                ],
            )
            .await;
            let blob = repo
                .git(&["hash-object", "-w", "--stdin"], Some(b"artifact\n"))
                .await;
            repo.run(&["update-ref", "refs/tags/artifact-blob", blob.trim()])
                .await;
            repo.run(&["update-ref", "refs/tags/artifact-commit", "candidate-old"])
                .await;

            for (sort, expected) in [
                (None, ["candidate-new", "candidate-old"]),
                (
                    Some((Key::Name, Direction::Desc)),
                    ["candidate-old", "candidate-new"],
                ),
            ] {
                let local: Vec<_> = refs(&repo, Some("candidate"), None, sort)
                    .await
                    .into_iter()
                    .filter(|entry| entry.kind == GitRefKind::LocalBranch)
                    .collect();
                assert_eq!(names(&local), expected);
            }

            let old = "2024-01-01T00:00:00.000Z";
            let new = "2024-03-01T00:00:00.000Z";
            let tag = "2024-04-01T00:00:00.000Z";
            for (query, limit, direction, expected) in [
                (
                    "candidate",
                    Some(1),
                    Direction::Desc,
                    vec![("candidate-new", Some(new))],
                ),
                (
                    "candidate",
                    None,
                    Direction::Asc,
                    vec![("candidate-old", Some(old)), ("candidate-new", Some(new))],
                ),
                (
                    "tie",
                    None,
                    Direction::Desc,
                    vec![("tie-a", Some(new)), ("tie-b", Some(new))],
                ),
                (
                    "origin/candidate-new",
                    None,
                    Direction::Desc,
                    vec![("origin/candidate-new", Some(new))],
                ),
                (
                    "release",
                    None,
                    Direction::Desc,
                    vec![
                        ("release-annotated", Some(tag)),
                        ("release-light", Some(old)),
                    ],
                ),
                (
                    "artifact",
                    None,
                    Direction::Asc,
                    vec![("artifact-blob", None), ("artifact-commit", Some(old))],
                ),
                (
                    "artifact",
                    None,
                    Direction::Desc,
                    vec![("artifact-commit", Some(old)), ("artifact-blob", None)],
                ),
            ] {
                let entries =
                    refs(&repo, Some(query), limit, Some((Key::Updated, direction))).await;
                let actual: Vec<_> = entries
                    .iter()
                    .filter(|entry| query != "candidate" || entry.kind == GitRefKind::LocalBranch)
                    .map(|entry| (entry.name.as_str(), entry.updated_at.as_deref()))
                    .collect();
                assert_eq!(actual, expected, "{query} {direction:?}");
                if query == "origin/candidate-new" {
                    assert_eq!(entries[0].kind, GitRefKind::RemoteBranch);
                }
            }
        })
        .await;
}

#[tokio::test]
async fn returns_refs_without_a_head_identity_in_an_unborn_repository() {
    LocalSet::new()
        .run_until(async {
            let repo = GitFixture::empty();
            repo.run(&["init", "-b", "main"]).await;
            let blob = repo
                .git(&["hash-object", "-w", "--stdin"], Some(b"artifact\n"))
                .await;
            repo.run(&["update-ref", "refs/tags/artifact", blob.trim()])
                .await;
            let entries = refs(&repo, Some("artifact"), None, None).await;
            assert_eq!(entries.len(), 1);
            assert_eq!(entries[0].name, "artifact");
            assert_eq!(entries[0].reference, "refs/tags/artifact");
            assert_eq!(entries[0].kind, GitRefKind::Tag);
            assert!(entries[0].updated_at.is_none());
            assert!(entries[0].is_current.is_none());
        })
        .await;
}

#[tokio::test]
async fn marks_matching_refs_as_current_while_head_is_detached() {
    LocalSet::new()
        .run_until(async {
            let repo = GitFixture::with_commit().await;
            repo.run(&["branch", "shared"]).await;
            repo.run(&["tag", "shared"]).await;
            repo.run(&["update-ref", "refs/remotes/origin/shared", "HEAD"])
                .await;
            repo.run(&["checkout", "--detach", "HEAD"]).await;
            let entries = refs(&repo, Some("shared"), None, None).await;
            assert_eq!(entries.len(), 3);
            for (kind, current) in [
                (GitRefKind::LocalBranch, None),
                (GitRefKind::RemoteBranch, Some(true)),
                (GitRefKind::Tag, Some(true)),
            ] {
                assert_eq!(
                    entries
                        .iter()
                        .find(|entry| entry.kind == kind)
                        .unwrap()
                        .is_current,
                    current
                );
            }
        })
        .await;
}

#[tokio::test]
async fn preserves_repository_validation_errors_while_ref_operations_run_concurrently() {
    LocalSet::new().run_until(async {
        let repo = GitFixture::with_commit().await;
        let non_repo = GitFixture::empty();
        let missing = non_repo.path().join("missing");
        let git_dir = repo.path().join(".git");
        for (path, query, message) in [
            (project(&non_repo), None, "Git is not initialized in this directory.".into()),
            (project(&non_repo), Some("invalid query"), "Git is not initialized in this directory.".into()),
            (missing.to_str().unwrap(), None, format!("Unable to access project directory: {}", missing.display())),
            (git_dir.to_str().unwrap(), None, "The target path exists but is not inside a Git working tree.".into()),
        ] {
            let error = get_refs(&options(path, query, None, None), None).await.unwrap_err();
            assert!(error.to_string().starts_with(&message), "{error}");
            if path == project(&non_repo) {
                assert_eq!(error.to_string(), "Git is not initialized in this directory. Initialize a repository with \"git init\" before using source control actions.");
            }
        }
    }).await;
}

#[tokio::test]
async fn rejects_cleanly_when_concurrent_ref_operations_are_aborted() {
    LocalSet::new()
        .run_until(async {
            let repo = GitFixture::with_commit().await;
            let signal = CancellationToken::new();
            let request = options(project(&repo), None, None, None);
            let read = get_refs(&request, Some(&signal));
            tokio::pin!(read);
            poll_fn(|cx| {
                assert!(read.as_mut().poll(cx).is_pending());
                signal.cancel();
                Poll::Ready(())
            })
            .await;
            let error = read.await.unwrap_err();
            assert!(is_git_cancellation(error.as_ref()), "{error}");
        })
        .await;
}

#[cfg(unix)]
#[tokio::test]
async fn streams_default_branch_order_and_retains_explicit_sort_paths() {
    use crate::{ChildEnvironment, git::operation_context::with_git_operation_with_environment};
    use garcon_cases::fixtures::write_executable;

    LocalSet::new()
        .run_until(async {
            let repo = GitFixture::with_commit().await;
            for branch in ["zeta", "alpha/x-y", "alpha/x", "alpha.x", "alpha-x"] {
                repo.run(&["branch", branch]).await;
            }
            repo.run(&["pack-refs", "--all"]).await;
            for branch in ["alpha-w", "alpha/x-w"] {
                repo.run(&["branch", branch]).await;
            }
            let tools = tempfile::tempdir().unwrap();
            let record = tools.path().join("commands");
            let path = std::env::var_os("PATH").unwrap_or_default();
            let git = std::env::split_paths(&path)
                .map(|dir| dir.join("git"))
                .find(|path| path.is_file())
                .unwrap()
                .canonicalize()
                .unwrap();
            write_executable(
                &tools.path().join("git"),
                r#"#!/bin/sh
printf '%s\n' "$*" >> "$REF_COMMANDS"
exec "$REAL_GIT" "$@"
"#,
                0o755,
            )
            .unwrap();
            let env: ChildEnvironment = std::env::vars_os()
                .filter(|(key, _)| key != "PATH")
                .chain([
                    ("PATH".into(), tools.path().as_os_str().into()),
                    ("REAL_GIT".into(), git.into_os_string()),
                    ("REF_COMMANDS".into(), record.as_os_str().into()),
                ])
                .collect::<Vec<_>>()
                .into();
            for (query, limit, sort, flags, expected) in [
                (
                    None,
                    Some(4),
                    None,
                    vec![],
                    vec!["alpha-w", "alpha-x", "alpha.x", "alpha/x"],
                ),
                (
                    Some("alpha/"),
                    None,
                    None,
                    vec!["--sort=refname", "--sort=refname:lstrip=2"],
                    vec!["alpha/x", "alpha/x-w", "alpha/x-y"],
                ),
                (
                    None,
                    Some(4),
                    Some(GitRefSort {
                        key: Key::Name,
                        direction: Direction::Desc,
                    }),
                    vec!["--sort=refname", "--sort=-refname:lstrip=2"],
                    vec!["zeta", "main", "alpha/x-y", "alpha/x-w"],
                ),
                (
                    None,
                    None,
                    Some(GitRefSort {
                        key: Key::Updated,
                        direction: Direction::Desc,
                    }),
                    vec!["--sort=refname", "--sort=-creatordate"],
                    vec![],
                ),
            ] {
                fs::write(&record, "").await.unwrap();
                let request = options(project(&repo), query, limit, sort);
                let entries = with_git_operation_with_environment(
                    project(&repo),
                    None,
                    None,
                    false,
                    Some(env.clone()),
                    |signal| {
                        let request = &request;
                        async move { get_refs(request, Some(&signal)).await }
                    },
                )
                .await
                .unwrap()
                .refs;
                let recorded = fs::read_to_string(&record).await.unwrap();
                let commands: Vec<_> = recorded.lines().collect();
                assert_eq!(commands.len(), 3, "{recorded}");
                assert!(commands.contains(&"rev-parse --is-inside-work-tree"));
                assert!(commands.contains(&"symbolic-ref --quiet HEAD"));
                let command = commands
                    .iter()
                    .find(|command| command.starts_with("for-each-ref "))
                    .unwrap();
                let actual: Vec<_> = command
                    .split_whitespace()
                    .filter(|flag| flag.starts_with("--sort="))
                    .collect();
                assert_eq!(actual, flags);
                if !expected.is_empty() {
                    assert_eq!(names(&entries), expected);
                }
            }
        })
        .await;
}

#[tokio::test]
async fn keeps_local_branch_checkout_attached() {
    LocalSet::new()
        .run_until(async {
            let repo = GitFixture::with_commit().await;
            repo.run(&["branch", "feature"]).await;
            checkout_ref(&repo, "refs/heads/feature", None)
                .await
                .unwrap();
            assert_eq!(
                repo.run(&["branch", "--show-current"]).await.trim(),
                "feature"
            );
        })
        .await;
}

#[tokio::test]
async fn checks_out_remote_refs_without_creating_a_local_branch() {
    LocalSet::new()
        .run_until(async {
            let repo = GitFixture::with_commit().await;
            let head = repo.run(&["rev-parse", "HEAD"]).await;
            repo.run(&["update-ref", "refs/remotes/origin/main", head.trim()])
                .await;
            checkout_ref(&repo, "refs/remotes/origin/main", None)
                .await
                .unwrap();
            assert_eq!(repo.run(&["branch", "--show-current"]).await, "");
            assert_eq!(
                repo.run(&["rev-parse", "--verify", "refs/heads/main"])
                    .await,
                head
            );
            assert_eq!(
                repo.run(&["for-each-ref", "--format=%(refname:short)", "refs/heads"])
                    .await,
                "main\n"
            );
        })
        .await;
}

#[tokio::test]
async fn uses_the_selected_ref_kind_when_a_tag_collides_with_a_local_branch_name() {
    LocalSet::new()
        .run_until(async {
            let repo = GitFixture::with_commit().await;
            repo.run(&["branch", "release"]).await;
            let branch_commit = repo.run(&["rev-parse", "refs/heads/release"]).await;
            fs::write(repo.path().join("a.txt"), "one\ntwo\n")
                .await
                .unwrap();
            repo.run(&["commit", "-am", "tag target"]).await;
            repo.run(&["tag", "release"]).await;
            let tag = repo.run(&["rev-parse", "refs/tags/release"]).await;
            checkout_ref(&repo, "refs/tags/release", Some(GitRefKind::Tag))
                .await
                .unwrap();
            assert_eq!(repo.run(&["branch", "--show-current"]).await, "");
            let head = repo.run(&["rev-parse", "HEAD"]).await;
            assert_eq!(head, tag);
            assert_ne!(head, branch_commit);
        })
        .await;
}

#[tokio::test]
async fn creates_a_branch_from_a_selected_base_ref() {
    LocalSet::new()
        .run_until(async {
            let repo = GitFixture::with_commit().await;
            repo.run(&["checkout", "-b", "remote-source"]).await;
            fs::write(repo.path().join("a.txt"), "one\ntwo\n")
                .await
                .unwrap();
            repo.run(&["commit", "-am", "remote edit"]).await;
            let head = repo.run(&["rev-parse", "HEAD"]).await;
            repo.run(&["update-ref", "refs/remotes/origin/main", head.trim()])
                .await;
            repo.run(&["checkout", "main"]).await;
            branch(
                &repo,
                "feature/from-origin",
                Some("refs/remotes/origin/main"),
            )
            .await
            .unwrap();
            assert_eq!(
                repo.run(&["branch", "--show-current"]).await.trim(),
                "feature/from-origin"
            );
            assert_eq!(repo.run(&["rev-parse", "HEAD"]).await, head);
        })
        .await;
}

#[tokio::test]
async fn rejects_option_like_checkout_refs() {
    LocalSet::new()
        .run_until(async {
            let repo = GitFixture::with_commit().await;
            for reference in ["-HEAD", "."] {
                assert_invalid(
                    checkout_ref(&repo, reference, None).await,
                    "Invalid checkout ref.",
                );
            }
        })
        .await;
}

#[tokio::test]
async fn rejects_invalid_branch_creation_names_and_base_refs() {
    LocalSet::new()
        .run_until(async {
            let repo = GitFixture::with_commit().await;
            for name in ["-bad", "."] {
                assert_invalid(branch(&repo, name, None).await, "Invalid branch name.");
            }
            assert_invalid(
                branch(&repo, "feature/good", Some("missing-ref")).await,
                "Invalid base ref.",
            );
        })
        .await;
}

#[tokio::test]
async fn rejects_invalid_worktree_branch_names_and_base_refs() {
    LocalSet::new()
        .run_until(async {
            let repo = GitFixture::with_commit().await;
            for (branch, base_ref, message) in [
                ("--bad", None, "Invalid branch name."),
                ("feature/good", Some("-x"), "Invalid base ref."),
            ] {
                assert_invalid(
                    create_worktree(&CreateWorktreeOptions {
                        project_path: project(&repo).into(),
                        worktree_path: repo.path().join("new").to_str().unwrap().into(),
                        base_ref: base_ref.map(str::to_owned),
                        branch: Some(branch.into()),
                        new_branch: None,
                        detach: None,
                    })
                    .await,
                    message,
                );
            }
        })
        .await;
}

#[tokio::test]
async fn rejects_invalid_push_remotes_and_remote_branches() {
    LocalSet::new()
        .run_until(async {
            let repo = GitFixture::with_commit().await;
            for (remote, remote_branch, message) in [
                (Some("--force"), None, "Invalid remote."),
                (
                    None,
                    Some("-x"),
                    "Remote branch must match the current local branch.",
                ),
                (
                    None,
                    Some("main"),
                    "Remote branch must match the current local branch.",
                ),
            ] {
                if remote_branch == Some("main") {
                    repo.run(&["branch", "-M", "feature"]).await;
                }
                assert_invalid(
                    push(&PushOptions {
                        project_path: project(&repo).into(),
                        remote: remote.map(str::to_owned),
                        remote_branch: remote_branch.map(str::to_owned),
                    })
                    .await,
                    message,
                );
            }
        })
        .await;
}

#[tokio::test]
async fn rejects_option_like_blame_refs() {
    LocalSet::new()
        .run_until(async {
            let repo = GitFixture::with_commit().await;
            assert_invalid(
                get_blame(
                    &BlameOptions {
                        project_path: project(&repo).into(),
                        file: "a.txt".into(),
                        reference: Some("-HEAD".into()),
                        limit: None,
                    },
                    None,
                )
                .await,
                "Invalid blame ref.",
            );
        })
        .await;
}

#[tokio::test]
async fn reports_a_missing_comparison_endpoint_without_running_a_diff() {
    LocalSet::new().run_until(async {
        let repo = GitFixture::with_commit().await;
        let operations = ComparisonOperations::new(Rc::new(GitReviewDocumentRegistry::default()), None);
        let trace = RefCell::new(Vec::new());
        let snapshot = operations.get_comparison_snapshot(
            &GitComparisonSnapshotOptions {
                project_path: project(&repo).into(),
                from: GitComparisonRevisionEndpoint { kind: GitComparisonRevisionKind::Revision, revision: "missing-ref".into() },
                to: GitComparisonToEndpoint::Revision { revision: "HEAD".into() },
                mode: GitComparisonMode::Direct, context: None, body_candidate_count: None,
            },
            &GitReviewDiffBatchContext {
                trace: Some(&trace), signal: None, metrics: None,
                temporary_index: &TemporaryGitIndexEnvironment::default(),
            },
        ).await.unwrap();
        assert!(matches!(snapshot, GitComparisonSnapshotResponse::NotFound { endpoint: GitComparisonEndpointSide::From, revision, .. } if revision == "missing-ref"));
        assert!(!trace.borrow().iter().any(|entry| entry.args[0] == "diff"));
    }).await;
}
