use std::{cell::RefCell, ffi::OsString, path::Path, rc::Rc};

use futures::poll;
use garcon_contract::{
    gh::{
        CreatePullRequestCommentRequest, GetPullRequestRequest, GetPullRequestReviewTargetRequest,
        GhActorIdentity, GhAvailabilityReason, GhRepositoryIdentity, ListPullRequestsRequest,
        MinimizePullRequestCommentRequest, PullRequestCommentExpectation, PullRequestReviewState,
        PullRequestState,
    },
    git_error::GitServiceErrorCode as Code,
    git_execution::{GH_DETAIL_TIMEOUT_MS, GIT_OPERATION_TIMEOUT_MS, GitExecutorScope},
};
use garcon_executor::{Executor, ExecutorOptions};
use garcon_interface::{execution_runtime::ExecutorAvailability, git::ExecutionGhService};
use garcon_runtime::git::runtime::{GitRuntime, GitRuntimeOptions};
use serde_json::{Value, json};
use tokio::{fs, process::Command};
use tokio_util::sync::CancellationToken;

use crate::{
    remote_fault_test,
    support::remote_faults::{Fixture, FixtureLimits, cancelled, in_both_directions_with_limits},
};

use super::{git, git_error, initialize_repository};

const MARKER: &str = "garcon-review synthetic/repository#1 ";
const URL: &str = "https://git.example.invalid/synthetic/repository.git";

fn child_environment(project: &str, environment: &mut Vec<(OsString, OsString)>) {
    let bin = Path::new(project).join("bin");
    let path = environment
        .iter_mut()
        .find(|(key, _)| key == "PATH")
        .unwrap();
    path.1 = bin.into_os_string();
    environment.push(("HOME".into(), project.into()));
    environment.push(("GIT_CONFIG_GLOBAL".into(), "/dev/null".into()));
    environment.push(("GIT_CONFIG_NOSYSTEM".into(), "1".into()));
}

async fn configure(fixture: &Fixture) {
    initialize_repository(&fixture.project).await;
    git(&fixture.project, &["remote", "add", "origin", URL]).await;
    let bin = Path::new(&fixture.project).join("bin");
    fs::create_dir(&bin).await.unwrap();
    for name in ["bun", "git", "bash"] {
        let source = std::env::split_paths(&std::env::var_os("PATH").unwrap())
            .map(|path| path.join(name))
            .find(|path| path.is_file())
            .unwrap();
        fs::symlink(source, bin.join(name)).await.unwrap();
    }
    let installed = Command::new("install")
        .args(["-m", "755"])
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../legacy/server/remote/__tests__/fixtures/fake-gh.js"
        ))
        .arg(bin.join("gh"))
        .output()
        .await
        .unwrap();
    assert!(
        installed.status.success(),
        "{}",
        String::from_utf8_lossy(&installed.stderr)
    );
}

async fn set_config(project: &str, config: Value) {
    fs::write(
        Path::new(project).join("gh-fixture.json"),
        config.to_string(),
    )
    .await
    .unwrap();
}

async fn local(project: &str) -> Executor {
    Executor::start(ExecutorOptions {
        executor_id: "local".into(),
        project_base_path: project.into(),
        terminal_runtime_id: None,
        user_shell: None,
        child_environment: Some(project_environment(project)),
        integrations: None,
    })
    .await
    .unwrap()
}

fn project_environment(project: &str) -> garcon_runtime::ChildEnvironment {
    let mut environment = vec![("PATH".into(), std::env::var_os("PATH").unwrap())];
    child_environment(project, &mut environment);
    environment.into()
}

async fn wait_for_entry(project: &str, name: &str) {
    let output = Command::new("bun")
        .args([
            "-e",
            r#"
          import { watch } from 'node:fs';
          const name = Bun.argv.at(-1);
          const entry = Promise.withResolvers();
          const watcher = watch('.', (_event, file) => { if (file === name) entry.resolve(); });
          try { if (!await Bun.file(name).exists()) await entry.promise; }
          finally { watcher.close(); }
        "#,
            name,
        ])
        .current_dir(project)
        .kill_on_drop(true)
        .output()
        .await
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn repository() -> GhRepositoryIdentity {
    GhRepositoryIdentity {
        host: "git.example.invalid".into(),
        name_with_owner: "synthetic/repository".into(),
    }
}

fn list(project: &str) -> ListPullRequestsRequest {
    ListPullRequestsRequest {
        project_path: project.into(),
        repository: Some(repository()),
    }
}

fn target(project: &str) -> GetPullRequestReviewTargetRequest {
    GetPullRequestReviewTargetRequest {
        project_path: project.into(),
        repository: repository(),
        number: 1,
        marker: MARKER.into(),
    }
}

remote_fault_test! {
async fn github_queries_enforce_the_inline_result_limit() {
    let limits = FixtureLimits {
        configure_child_environment: Some(child_environment),
        ..Default::default()
    };
    in_both_directions_with_limits(limits, |_, _| (), async |fixture, ()| {
        configure(fixture).await;
        let project = &fixture.project;
        let gh = fixture.client.get_gh_service(None).await.unwrap();
        let initial = fixture.controller.bulk().unwrap();
        set_config(project, json!({"label":"synthetic","bodyBytes":1024*1024,"commentsFail":true})).await;
        let status = gh.get_status(None).await.unwrap();
        assert_eq!(status.scope.executor_id, fixture.client.id());
        assert_eq!(status.result.login.as_deref(), Some("synthetic"));
        assert_eq!(gh.list_pull_requests(list(project), None).await.unwrap().result.pulls.len(), 1);

        let actor = GhActorIdentity { id: "actor:synthetic".into(), login: "synthetic".into() };
        let head = "a".repeat(40);
        let post = CreatePullRequestCommentRequest {
            project_path: project.clone(), repository: repository(), actor: actor.clone(),
            number: 1, body: format!("Synthetic review\n<!-- {MARKER}{head} -->"),
            expected: PullRequestCommentExpectation { state: PullRequestReviewState::Open, head_ref_oid: head.clone() },
        };
        let comment = gh.create_pull_request_comment(post.clone(), None).await.unwrap();
        assert_eq!(comment.scope, status.scope);
        let state = gh.get_pull_request_review_target(target(project), None).await.unwrap().result;
        assert_eq!(state.state, PullRequestState::Open);
        assert_eq!(state.head_ref_oid, head);
        assert_eq!(state.marked_comments[0].comment.id, comment.result.id);
        let minimized = MinimizePullRequestCommentRequest {
            project_path: project.clone(), repository: repository(), actor, comment_id: comment.result.id,
        };
        assert!(gh.minimize_pull_request_comment(minimized, None).await.unwrap().result.minimized);
        let err = gh.create_pull_request_comment(CreatePullRequestCommentRequest { body: "x".repeat(65_537), ..post.clone() }, None).await.unwrap_err();
        git_error(err.as_ref(), Code::GIT_INVALID_INPUT);
        let err = gh.create_pull_request_comment(CreatePullRequestCommentRequest { number: 9, ..post }, None).await.unwrap_err();
        git_error(err.as_ref(), Code::GH_MUTATION_REJECTED);

        let pull = GetPullRequestRequest { project_path: project.clone(), repository: repository(), number: 1 };
        let detail = gh.get_pull_request(pull.clone(), None).await.unwrap();
        assert_eq!(detail.scope, status.scope);
        assert_eq!(detail.result.body.len(), 1024 * 1024);
        assert!(detail.result.threads.is_empty());
        let path = "a\tb.txt";
        set_config(project, json!({
            "label":"synthetic",
            "diff":"diff --git \"a/a\\tb.txt\" \"b/a\\tb.txt\"\n--- \"a/a\\tb.txt\"\n+++ \"b/a\\tb.txt\"\n@@ -1 +1 @@\n--- i;\n+++ i;\n",
            "files":[{"path":path,"additions":1,"deletions":1}],
        })).await;
        let detail = gh.get_pull_request(pull.clone(), None).await.unwrap();
        assert_eq!(detail.result.files[0].path, path);
        assert!(detail.result.file_bodies[path].patch.as_deref().unwrap().contains("+++ i;"));
        set_config(project, json!({
            "label":"synthetic","commentPages":[
                [{"id":1,"path":"example.txt","line":1,"side":"RIGHT","body":"first page"}],
                [{"id":2,"path":"example.txt","line":2,"side":"RIGHT","body":"second page"}],
            ],
        })).await;
        let detail = gh.get_pull_request(pull.clone(), None).await.unwrap().result;
        let comments: Vec<_> = detail.threads.iter().flat_map(|thread| &thread.comments)
            .map(|comment| comment.body.as_str()).collect();
        assert_eq!(comments, ["first page", "second page"]);
        set_config(project, json!({"label":"synthetic","bodyBytes":4*1024*1024})).await;
        let err = gh.get_pull_request(pull, None).await.unwrap_err();
        git_error(err.as_ref(), Code::GIT_RESULT_TOO_LARGE);
        assert_eq!(fixture.client.availability(), ExecutorAvailability::Ready);
        assert_eq!(fixture.controller.bulk().unwrap().id, initial.id);

        fs::remove_file(Path::new(project).join("bin/gh")).await.unwrap();
        let status = gh.get_status(None).await.unwrap().result;
        assert_eq!(status.reason, GhAvailabilityReason::GhMissing);
    }).await;
}
}

remote_fault_test! {
async fn paginated_github_policy_reads_retain_their_detail_budget_on_local_and_remote() {
    let limits = FixtureLimits {
        configure_child_environment: Some(child_environment),
        ..Default::default()
    };
    in_both_directions_with_limits(limits, |_, _| (), async |fixture, ()| {
        configure(fixture).await;
        let project = &fixture.project;
        let local_budgets = Rc::new(RefCell::new(Vec::new()));
        let local = GitRuntime::new(GitRuntimeOptions {
            scope: GitExecutorScope { executor_id: "local".into(), instance_id: "synthetic".into() },
            project_base_path: project.clone(),
            child_environment: Some(project_environment(project)),
            review_registry: None,
            assert_available: Some(Rc::new({
                let local_budgets = local_budgets.clone();
                move |options| {
                    if let Some(timeout) = options.and_then(|options| options.timeout_ms) {
                        local_budgets.borrow_mut().push(timeout);
                    }
                    Ok(())
                }
            })),
        });
        let labels: Vec<_> = (0..101).map(|i| format!("label-{i}")).collect();
        let pulls: Vec<_> = (1..=101).map(|number| json!({
            "number":number, "labels":if number == 101 { labels.as_slice() } else { &[] },
        })).collect();
        let body = format!("<!-- {MARKER}{} -->", "a".repeat(40));
        let comments: Vec<_> = (0..101).map(|i| json!({
            "id":format!("comment-{i}"), "number":1, "body":body,
        })).collect();
        set_config(project, json!({"label":"synthetic","pulls":pulls,"comments":comments})).await;
        let gh = fixture.client.get_gh_service(None).await.unwrap();
        let mut list_requests = fixture.from_controller.observe("request", "gh.listPullRequests");
        let mut target_requests = fixture.from_controller.observe("request", "gh.getPullRequestReviewTarget");
        for service in [&local as &dyn ExecutionGhService, gh.as_ref()] {
            let all = service.list_pull_requests(list(project), None).await.unwrap().result.pulls;
            assert_eq!(all.len(), 101);
            assert_eq!(all[100].labels, labels);
            let state = service.get_pull_request_review_target(target(project), None).await.unwrap().result;
            assert_eq!(state.marked_comments.len(), 101);
        }
        let assert_budget = |ms| {
            assert!(ms > GIT_OPERATION_TIMEOUT_MS as f64 && ms <= GH_DETAIL_TIMEOUT_MS as f64, "{ms}");
        };
        let local = local_budgets.borrow();
        assert!(local.len() >= 2);
        for &ms in local.iter() {
            assert_budget(ms);
        }
        for frames in [&mut list_requests, &mut target_requests] {
            let frame = frames.try_recv().unwrap();
            assert_budget(frame.body["request"]["budgetMs"].as_f64().unwrap());
            assert!(frames.try_recv().is_err());
        }
    }).await;
}
}

remote_fault_test! {
async fn github_posting_rechecks_preflight_state_and_preserves_delivered_failures() {
    let limits = FixtureLimits {
        configure_child_environment: Some(child_environment),
        ..Default::default()
    };
    in_both_directions_with_limits(limits, |_, _| (), async |fixture, ()| {
        configure(fixture).await;
        let project = &fixture.project;
        let root = Path::new(project);
        let local_executor = local(project).await;
        let local = local_executor.api();
        let actor = GhActorIdentity { id: "actor:synthetic".into(), login: "synthetic".into() };
        let head = "a".repeat(40);
        let post = CreatePullRequestCommentRequest {
            project_path: project.clone(), repository: repository(), actor: actor.clone(),
            number: 1, body: format!("Synthetic review\n<!-- {MARKER}{head} -->"),
            expected: PullRequestCommentExpectation { state: PullRequestReviewState::Open, head_ref_oid: head.clone() },
        };
        for runtime in [local.clone(), fixture.client.clone()] {
            let gh = runtime.get_gh_service(None).await.unwrap();
            for changed in [json!({"number":1,"state":"CLOSED"}), json!({"number":1,"headRefOid":"b".repeat(40)})] {
                for file in ["gh-actor-started", "gh-actor-release"] {
                    match fs::remove_file(root.join(file)).await {
                        Ok(()) => {},
                        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {},
                        Err(error) => panic!("{file}: {error}"),
                    }
                }
                set_config(project, json!({"label":"synthetic","holdPostingActor":true})).await;
                let mut pending = Box::pin(gh.create_pull_request_comment(post.clone(), None));
                assert!(poll!(&mut pending).is_pending());
                wait_for_entry(project, "gh-actor-started").await;
                set_config(project, json!({"label":"synthetic","pulls":[changed]})).await;
                fs::write(root.join("gh-actor-release"), "released").await.unwrap();
                git_error(pending.await.unwrap_err().as_ref(), Code::GH_STALE_PULL_REQUEST);
                assert!(!root.join("gh-comments.json").exists());
            }
            set_config(project, json!({
                "label":"synthetic", "commentRejection":"gh: Resource not accessible by integration (HTTP 403)",
            })).await;
            let error = gh.create_pull_request_comment(post.clone(), None).await.unwrap_err();
            git_error(error.as_ref(), Code::GH_MUTATION_REJECTED);
            assert!(!root.join("gh-comments.json").exists());

            set_config(project, json!({
                "label":"synthetic", "commentFailureAfterWrite":"Post: connection reset by peer",
            })).await;
            let error = gh.create_pull_request_comment(post.clone(), None).await.unwrap_err();
            git_error(error.as_ref(), Code::GIT_MUTATION_OUTCOME_UNKNOWN);
            set_config(project, json!({
                "label":"synthetic","pulls":[{"number":1,"state":"CLOSED","headRefOid":"b".repeat(40)}],
            })).await;
            let state = gh.get_pull_request_review_target(target(project), None).await.unwrap().result;
            let [comment] = state.marked_comments.as_slice() else { panic!("expected one posted comment"); };
            assert_eq!(comment.author.as_ref(), Some(&actor));
            assert!(comment.marker.contains(&head));
            fs::remove_file(root.join("gh-comments.json")).await.unwrap();
        }
        local.dispose().await.unwrap();
    }).await;
}
}

remote_fault_test! {
async fn cancelled_github_status_is_not_published_as_unauthenticated() {
    let limits = FixtureLimits {
        configure_child_environment: Some(child_environment),
        ..Default::default()
    };
    in_both_directions_with_limits(limits, |_, _| (), async |fixture, ()| {
        configure(fixture).await;
        let project = &fixture.project;
        set_config(project, json!({"label":"synthetic","wait":true})).await;
        let gh = fixture.client.get_gh_service(None).await.unwrap();
        let cancellation = CancellationToken::new();
        let mut status = Box::pin(gh.get_status(cancelled(&cancellation)));
        assert!(poll!(&mut status).is_pending());
        wait_for_entry(project, "gh-started").await;
        cancellation.cancel();
        assert!(status.await.is_err());
        set_config(project, json!({"label":"synthetic"})).await;
        assert!(gh.get_status(None).await.unwrap().result.authenticated);
    }).await;
}
}
