use std::{
    cell::Cell,
    os::unix::fs::symlink,
    path::{Path, PathBuf},
    rc::Rc,
};

use garcon_base::{
    errors::{ErrorMetadata, SharedDiagnosticError},
    path_boundary::assert_real_within_base,
};
use garcon_interface::{
    diagnostics::error_metadata,
    execution_runtime::{ExecutionProjectService, TicketProjectDefaultRequest},
};
use tokio::{fs, process::Command};

use super::*;
use crate::projects::{
    project_directory_service::inspect_project_directory, project_service::ProjectService,
};

struct Repositories {
    _temp: tempfile::TempDir,
    root: PathBuf,
    service: ProjectService,
}

impl Repositories {
    async fn open() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(temp.path()).await.unwrap();
        let service = ProjectService::new(root.to_str().unwrap(), Rc::new(|_| Ok(()))).unwrap();
        Self {
            _temp: temp,
            root,
            service,
        }
    }

    async fn repo(&self, name: &str, init: &[&str]) -> PathBuf {
        let path = self.root.join(name);
        fs::create_dir(&path).await.unwrap();
        let mut args = vec!["init", "--quiet", "--template="];
        args.extend_from_slice(init);
        git(&path, &args).await;
        git(
            &path,
            &["commit", "--quiet", "--allow-empty", "-m", "Synthetic seed"],
        )
        .await;
        path
    }

    async fn linked(&self, base: &Path) -> PathBuf {
        let worktree = self.root.join("linked");
        git(
            base,
            &[
                "worktree",
                "add",
                "--quiet",
                "-b",
                "synthetic-linked",
                worktree.to_str().unwrap(),
            ],
        )
        .await;
        worktree
    }

    async fn resolve(&self, path: &Path) -> ExecutorResult<TicketProjectDefault> {
        tokio::task::LocalSet::new()
            .run_until(self.service.ticket_project_default(
                TicketProjectDefaultRequest {
                    project_path: path.to_str().unwrap().into(),
                },
                None,
            ))
            .await
    }

    async fn inspect(&self, path: &str) -> ExecutorResult<ProjectResolution> {
        let base = self.root.to_str().unwrap();
        inspect_project_directory(path, |input| assert_real_within_base(base, input)).await
    }
}

async fn git(cwd: &Path, args: &[&str]) {
    let result = Command::new("git")
        .args([
            "-c",
            "user.name=Synthetic Author",
            "-c",
            "user.email=author@example.invalid",
        ])
        .args(args)
        .current_dir(cwd)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .kill_on_drop(true)
        .output()
        .await
        .unwrap();
    assert!(
        result.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&result.stderr)
    );
}

fn expected(project: &str, kind: TicketProjectKind) -> TicketProjectDefault {
    TicketProjectDefault {
        project: project.into(),
        kind,
    }
}

fn assert_unavailable(error: &(dyn std::error::Error + 'static), path: &Path) {
    let error = error.downcast_ref::<TicketDomainError>().unwrap();
    assert_eq!(
        ErrorCode::from(error.code),
        ErrorCode::TICKET_PROJECT_UNAVAILABLE
    );
    assert!(!error.message.contains(path.to_str().unwrap()));
}

#[tokio::test]
async fn groups_base_linked_worktree_subdirectory_and_symlink_at_the_primary_checkout() {
    let repos = Repositories::open().await;
    let base = repos.repo("base", &[]).await;
    let linked = repos.linked(&base).await;
    let nested = linked.join("nested");
    fs::create_dir(&nested).await.unwrap();
    let alias = repos.root.join("alias");
    symlink(&nested, &alias).unwrap();
    for directory in [base, linked, nested, alias] {
        assert_eq!(
            repos.resolve(&directory).await.unwrap(),
            expected("base", TicketProjectKind::Repository),
            "{directory:?}"
        );
    }
}

#[tokio::test]
async fn uses_a_configured_primary_checkout_with_separate_git_storage_and_distinguishes_clones() {
    let repos = Repositories::open().await;
    let metadata = format!(
        "--separate-git-dir={}",
        repos.root.join("metadata").display()
    );
    let base = repos.repo("separate", &[&metadata]).await;
    git(&base, &["config", "core.worktree", "../separate"]).await;
    let clone = repos.root.join("clone");
    git(
        &repos.root,
        &[
            "clone",
            "--quiet",
            base.to_str().unwrap(),
            clone.to_str().unwrap(),
        ],
    )
    .await;
    assert_eq!(
        repos.resolve(&base).await.unwrap(),
        expected("separate", TicketProjectKind::Repository)
    );
    assert_eq!(
        repos.resolve(&clone).await.unwrap(),
        expected("clone", TicketProjectKind::Repository)
    );
}

#[tokio::test]
async fn falls_back_to_each_captured_context_when_separate_git_storage_cannot_identify_its_primary_checkout()
 {
    let repos = Repositories::open().await;
    let metadata = format!(
        "--separate-git-dir={}",
        repos.root.join("metadata").display()
    );
    let base = repos.repo("separate", &[&metadata]).await;
    let linked = repos.linked(&base).await;
    let nested = linked.join("nested");
    fs::create_dir(&nested).await.unwrap();
    for (directory, label) in [(base, "separate"), (linked, "linked"), (nested, "nested")] {
        assert_eq!(
            repos.resolve(&directory).await.unwrap(),
            expected(label, TicketProjectKind::Folder)
        );
    }
}

#[tokio::test]
async fn uses_the_shared_bare_directory_and_treats_submodules_independently() {
    let repos = Repositories::open().await;
    let bare = repos.root.join("bare");
    git(
        &repos.root,
        &[
            "init",
            "--quiet",
            "--template=",
            "--bare",
            bare.to_str().unwrap(),
        ],
    )
    .await;
    assert_eq!(
        repos.resolve(&bare).await.unwrap(),
        expected("bare", TicketProjectKind::Repository)
    );
    let source = repos.repo("module-source", &[]).await;
    let base = repos.repo("parent", &[]).await;
    git(
        &base,
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            source.to_str().unwrap(),
            "module",
        ],
    )
    .await;
    assert_eq!(
        repos.resolve(&base.join("module")).await.unwrap(),
        expected("module", TicketProjectKind::Repository)
    );
}

#[tokio::test]
async fn reads_the_main_worktree_configuration_rather_than_a_linked_worktree_override() {
    let repos = Repositories::open().await;
    let metadata = format!(
        "--separate-git-dir={}",
        repos.root.join("metadata").display()
    );
    let base = repos.repo("configured", &[&metadata]).await;
    git(&base, &["config", "core.worktree", "../configured"]).await;
    let linked = repos.linked(&base).await;
    git(&base, &["config", "extensions.worktreeConfig", "true"]).await;
    git(
        &base,
        &[
            "config",
            "--worktree",
            "core.worktree",
            base.to_str().unwrap(),
        ],
    )
    .await;
    git(&base, &["config", "--local", "--unset", "core.worktree"]).await;
    git(
        &linked,
        &[
            "config",
            "--worktree",
            "core.worktree",
            linked.to_str().unwrap(),
        ],
    )
    .await;
    for directory in [base, linked] {
        assert_eq!(
            repos.resolve(&directory).await.unwrap(),
            expected("configured", TicketProjectKind::Repository)
        );
    }
}

#[tokio::test]
async fn uses_the_canonical_context_for_non_git_folders_and_broken_git_metadata() {
    let repos = Repositories::open().await;
    let folder = repos.root.join("plain folder");
    fs::create_dir(&folder).await.unwrap();
    let alias = repos.root.join("alias");
    symlink(&folder, &alias).unwrap();
    let folder_default = expected("plain folder", TicketProjectKind::Folder);
    assert_eq!(repos.resolve(&alias).await.unwrap(), folder_default);
    fs::write(folder.join(".git"), "gitdir: missing\n")
        .await
        .unwrap();
    assert_eq!(repos.resolve(&alias).await.unwrap(), folder_default);
}

#[tokio::test]
async fn rejects_unavailable_outside_base_and_control_containing_contexts_without_leaking_paths() {
    let repos = Repositories::open().await;
    let controlled = repos.root.join("line\nbreak");
    fs::create_dir(&controlled).await.unwrap();
    let alias = repos.root.join("control-alias");
    symlink(&controlled, &alias).unwrap();
    for path in [
        repos.root.join("absent"),
        repos.root.parent().unwrap().into(),
        controlled,
        alias,
    ] {
        assert_unavailable(repos.resolve(&path).await.unwrap_err().as_ref(), &path);
    }
}

#[tokio::test]
async fn rejects_canonical_contexts_with_trailing_whitespace_without_probing_a_trimmed_sibling() {
    for suffix in [" ", "\u{a0}"] {
        let repos = Repositories::open().await;
        repos.repo("context", &[]).await;
        let path = repos.root.join(format!("context{suffix}"));
        fs::create_dir(&path).await.unwrap();
        let alias = repos.root.join("context-alias");
        symlink(&path, &alias).unwrap();
        let probes = Cell::new(0);
        for path in [path, alias] {
            let error = resolve_with_git(
                path.to_str().unwrap(),
                None,
                async |path: &str| repos.inspect(path).await,
                async |_: &str, _, _| {
                    probes.set(probes.get() + 1);
                    Err("Unexpected Git probe".into())
                },
            )
            .await
            .unwrap_err();
            assert_unavailable(error.as_ref(), &path);
        }
        assert_eq!(probes.get(), 0);
    }
}

#[tokio::test]
async fn falls_back_when_the_primary_checkout_has_trailing_whitespace_without_substituting_its_sibling()
 {
    for suffix in [" ", "\u{a0}"] {
        let repos = Repositories::open().await;
        repos.repo("primary", &[]).await;
        let base = repos.repo(&format!("primary{suffix}"), &[]).await;
        let linked = repos.linked(&base).await;
        assert_eq!(
            repos.resolve(&linked).await.unwrap(),
            expected("linked", TicketProjectKind::Folder)
        );
    }
}

async fn context(path: &str) -> ExecutorResult<ProjectResolution> {
    Ok(ProjectResolution::Available {
        effective_project_key: path.into(),
    })
}

fn git_failure(
    code: i32,
    stderr: &str,
    aborted: bool,
    timed_out: bool,
) -> Box<dyn std::error::Error> {
    GitProcessError {
        message: "Synthetic Git failure".into(),
        code: Some(code),
        stdout: String::new(),
        stderr: stderr.into(),
        aborted: Some(aborted),
        timed_out: Some(timed_out),
    }
    .into()
}

#[tokio::test]
async fn falls_back_regardless_of_git_diagnostic_wording_or_exit_status() {
    let boundary = concat!(
        "fatal: not a git repository (or any parent up to mount point /)\n",
        "Stopping at filesystem boundary (GIT_DISCOVERY_ACROSS_FILESYSTEM not set).\n"
    );
    let extra = format!("{boundary}fatal: additional failure\n");
    for (code, stderr, aborted, timed_out) in [
        (128, boundary, false, false),
        (128, boundary, false, true),
        (128, boundary, true, false),
        (1, boundary, false, false),
        (128, extra.as_str(), false, false),
    ] {
        let resolved = resolve_with_git("/context", None, context, async |_: &str, _, _| {
            Err(git_failure(code, stderr, aborted, timed_out))
        })
        .await
        .unwrap();
        assert_eq!(resolved, expected("context", TicketProjectKind::Folder));
    }
}

#[tokio::test(start_paused = true)]
async fn falls_back_on_missing_git_permission_errors_timeout_or_unsafe_repository() {
    for kind in [
        std::io::ErrorKind::NotFound,
        std::io::ErrorKind::PermissionDenied,
    ] {
        let resolved = resolve_with_git("/context", None, context, async |_: &str, _, _| {
            Err(std::io::Error::from(kind).into())
        })
        .await
        .unwrap();
        assert_eq!(resolved, expected("context", TicketProjectKind::Folder));
    }
    let resolved = resolve_with_git("/context", None, context, async |_: &str, _, _| {
        Err(git_failure(
            128,
            "fatal: detected dubious ownership",
            false,
            false,
        ))
    })
    .await
    .unwrap();
    assert_eq!(resolved, expected("context", TicketProjectKind::Folder));

    let start = Instant::now();
    let resolved = resolve_with_git(
        "/context",
        None,
        context,
        async |_: &str, _, options: GitCommandOptions| {
            assert_eq!(options.max_stdout_bytes, Some(PROBE_LIMIT));
            assert_eq!(options.max_stderr_bytes, Some(PROBE_LIMIT));
            assert!(options.disable_optional_locks);
            options.signal.unwrap().cancelled().await;
            Err(git_failure(128, "Synthetic timed-out probe", false, true))
        },
    )
    .await
    .unwrap();
    assert_eq!(Instant::now() - start, PROBE_TIMEOUT);
    assert_eq!(resolved, expected("context", TicketProjectKind::Folder));
}

#[tokio::test]
async fn falls_back_when_the_discovered_primary_checkout_is_inaccessible() {
    let repos = Repositories::open().await;
    let directory = repos.root.join("context");
    fs::create_dir(&directory).await.unwrap();
    let inaccessible = repos.root.join("absent");
    let checked_absent = Cell::new(false);
    let resolved = resolve_with_git(
        directory.to_str().unwrap(),
        None,
        async |path: &str| {
            if Path::new(path) == inaccessible {
                checked_absent.set(true);
            }
            repos.inspect(path).await
        },
        async |_: &str, args: Vec<String>, _| {
            let stdout = if args.iter().any(|arg| arg == "--git-common-dir") {
                format!("{}\n", directory.display())
            } else if args.iter().any(|arg| arg == "--is-bare-repository") {
                "false\n".into()
            } else if args.iter().any(|arg| arg == "config") {
                return Err(git_failure(1, "", false, false));
            } else {
                assert_eq!(args, ["worktree", "list", "--porcelain", "-z"]);
                format!("worktree {}\0HEAD abc\0\0", inaccessible.display())
            };
            Ok(GitCommandResult {
                stdout,
                stderr: String::new(),
            })
        },
    )
    .await
    .unwrap();
    assert!(checked_absent.get());
    assert_eq!(resolved, expected("context", TicketProjectKind::Folder));
}

#[tokio::test]
async fn honors_cancellation_before_and_during_a_probe() {
    for (before, message) in [
        (true, "Synthetic abort"),
        (false, "Synthetic mid-probe abort"),
    ] {
        let signal = AbortSignal::new();
        let cause = Rc::new(std::io::Error::other(message));
        let reason = SharedDiagnosticError::new(cause.clone(), ErrorMetadata::named("Error"));
        if before {
            signal.abort(reason.clone());
        }
        let inspections = Cell::new(0);
        let probes = Cell::new(0);
        let error = resolve_with_git(
            "/context",
            Some(&signal),
            async |path: &str| {
                inspections.set(inspections.get() + 1);
                context(path).await
            },
            async |_: &str, _, options: GitCommandOptions| {
                probes.set(probes.get() + 1);
                let probe = options.signal.unwrap();
                assert!(!probe.is_cancelled());
                signal.abort(reason.clone());
                assert!(probe.is_cancelled());
                Ok(GitCommandResult {
                    stdout: "/context\n".into(),
                    stderr: String::new(),
                })
            },
        )
        .await
        .unwrap_err();
        assert_eq!(error.to_string(), message);
        assert_eq!(error_metadata(error.as_ref()).name, "Error");
        let returned = error
            .source()
            .unwrap()
            .downcast_ref::<std::io::Error>()
            .unwrap();
        assert!(std::ptr::eq(returned, cause.as_ref()));
        assert_eq!(inspections.get(), usize::from(!before));
        assert_eq!(probes.get(), usize::from(!before));
    }
}

#[tokio::test]
async fn project_service_keeps_the_caller_reason_before_checking_availability() {
    use garcon_interface::resources::ExecutorCallOptions;

    let service = ProjectService::new(
        "/context",
        Rc::new(|options| check_cancelled(options.and_then(|options| options.signal.as_ref()))),
    )
    .unwrap();
    let signal = AbortSignal::new();
    let cause = Rc::new(std::io::Error::other("Synthetic service abort"));
    signal.abort(SharedDiagnosticError::new(
        cause.clone(),
        ErrorMetadata::named("Error"),
    ));
    let error = service
        .ticket_project_default(
            TicketProjectDefaultRequest {
                project_path: "/context".into(),
            },
            Some(ExecutorCallOptions {
                signal: Some(signal),
                ..Default::default()
            }),
        )
        .await
        .unwrap_err();
    let returned = error
        .source()
        .unwrap()
        .downcast_ref::<std::io::Error>()
        .unwrap();
    assert!(std::ptr::eq(returned, cause.as_ref()));
}
