use std::{cell::RefCell, ffi::OsString, path::Path, rc::Rc};

use futures::poll;
use garcon_contract::{
    gh::{
        GetPullRequestRequest, GhAvailabilityReason, GhRepositoryIdentity, ListPullRequestsRequest,
    },
    git_error::GitServiceErrorCode as Code,
    git_execution::{GH_DETAIL_TIMEOUT_MS, GIT_OPERATION_TIMEOUT_MS, GitExecutorScope},
};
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
            "/../garcon-runtime/tests/fixtures/fake-gh.js"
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
async fn paginated_github_lists_retain_their_detail_budget_on_local_and_remote() {
    let limits = FixtureLimits {
        configure_child_environment: Some(child_environment),
        ..Default::default()
    };
    in_both_directions_with_limits(limits, |_, _| (), async |fixture, ()| {
        configure(fixture).await;
        let project = &fixture.project;
        let local_budgets = Rc::new(RefCell::new(Vec::new()));
        let local = GitRuntime::new(GitRuntimeOptions {
            protected_roots: Default::default(),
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
        set_config(project, json!({"label":"synthetic","pulls":pulls})).await;
        let gh = fixture.client.get_gh_service(None).await.unwrap();
        let mut list_requests = fixture.from_controller.observe("request", "gh.listPullRequests");
        for service in [&local as &dyn ExecutionGhService, gh.as_ref()] {
            let all = service.list_pull_requests(list(project), None).await.unwrap().result.pulls;
            assert_eq!(all.len(), 101);
            assert_eq!(all[100].labels, labels);
        }
        let assert_budget = |ms| {
            assert!(ms > GIT_OPERATION_TIMEOUT_MS as f64 && ms <= GH_DETAIL_TIMEOUT_MS as f64, "{ms}");
        };
        let local = local_budgets.borrow();
        assert!(!local.is_empty());
        for &ms in local.iter() {
            assert_budget(ms);
        }
        let frame = list_requests.try_recv().unwrap();
        assert_budget(frame.body["request"]["budgetMs"].as_f64().unwrap());
        assert!(list_requests.try_recv().is_err());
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
