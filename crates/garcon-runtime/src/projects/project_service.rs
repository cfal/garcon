use std::rc::Rc;

use async_trait::async_trait;
use garcon_base::path_boundary::assert_real_within_base;
use garcon_contract::executor_path::{to_executor_path, to_native_path};
use garcon_contract::project_resolution::ProjectResolution;
use garcon_contract::ticket_validation::{ticket_record, ticket_string};
use garcon_contract::tickets::TicketProjectDefault;
use garcon_interface::abort_signal::AbortSignal;
use garcon_interface::errors::{AgentCallError, AgentDeliveryOutcome};
use garcon_interface::execution_runtime::{
    ExecutionProjectInspectRequest, ExecutionProjectInspectResponse, ExecutionProjectService,
    ResolveFileMentionsRequest, TicketProjectDefaultRequest,
};
use garcon_interface::resources::{ExecutorCallOptions, ExecutorResult};
use garcon_js::{path::native, trim};
use serde_json::{Value, json};

use crate::git::run::{read_only_git_options, run_git};
use crate::git::types::GitCommandOptions;
use crate::{ChildEnvironment, cancellation::check_cancelled};

use super::file_mentions::resolve_file_mentions_in_command;
use super::project_directory_service::inspect_project_directory;
use super::ticket_project_default::resolve_ticket_project_default_with_environment;

type AssertAvailable = dyn Fn(Option<&ExecutorCallOptions>) -> ExecutorResult<()>;

type InspectionObserver = dyn Fn(
    &str,
    Option<tokio_util::sync::CancellationToken>,
) -> futures::future::LocalBoxFuture<'static, ExecutorResult<()>>;

#[cfg(feature = "test-support")]
pub mod testing {
    use super::{InspectionObserver, ProjectService, Rc};
    use garcon_base::subscription::Subscription;

    pub fn observe_inspection(
        service: &Rc<ProjectService>,
        observer: Rc<InspectionObserver>,
    ) -> Subscription {
        let previous = service.inspection.replace(Some(observer));
        let service = Rc::downgrade(service);
        Subscription::new(move || {
            if let Some(service) = service.upgrade() {
                service.inspection.replace(previous);
            }
        })
    }

    #[tokio::test]
    async fn inspection_is_scoped_to_one_service_and_restores_the_outer_observer() {
        use garcon_interface::execution_runtime::{
            ExecutionProjectInspectRequest, ExecutionProjectService,
        };
        let root = tempfile::tempdir().unwrap();
        let path = root.path().to_str().unwrap();
        let new_service = || Rc::new(ProjectService::new(path, Rc::new(|_| Ok(()))).unwrap());
        let a = new_service();
        let b = new_service();
        let request = ExecutionProjectInspectRequest {
            project_path: path.to_owned(),
            include_git_repository: None,
        };
        let _outer = observe_inspection(
            &a,
            Rc::new(|_, _| Box::pin(async { Err("outer inspection".into()) })),
        );
        let inner = observe_inspection(
            &a,
            Rc::new(|_, _| Box::pin(async { Err("inner inspection".into()) })),
        );
        b.inspect(request.clone(), None).await.unwrap();
        assert_eq!(
            a.inspect(request.clone(), None)
                .await
                .err()
                .unwrap()
                .to_string(),
            "inner inspection"
        );
        drop(inner);
        assert_eq!(
            a.inspect(request, None).await.err().unwrap().to_string(),
            "outer inspection"
        );
    }
}

pub struct ProjectService {
    pub project_base_path: String,
    inspection: std::cell::RefCell<Option<Rc<InspectionObserver>>>,
    assert_available: Rc<AssertAvailable>,
    child_environment: Option<ChildEnvironment>,
    protected_roots: garcon_base::path_boundary::ProtectedRoots,
}

impl ProjectService {
    pub fn new(
        project_base_path: &str,
        assert_available: Rc<AssertAvailable>,
    ) -> std::io::Result<Self> {
        let cwd = if cfg!(unix) && native::is_absolute(project_base_path) {
            native::SEP.to_owned()
        } else {
            std::env::current_dir()?.to_string_lossy().into_owned()
        };
        Ok(Self {
            project_base_path: to_executor_path(&native::resolve(&cwd, &[project_base_path]), None),
            inspection: Default::default(),
            assert_available,
            child_environment: None,
            protected_roots: Default::default(),
        })
    }

    pub fn with_protected_roots(
        mut self,
        protected_roots: garcon_base::path_boundary::ProtectedRoots,
    ) -> Self {
        self.protected_roots = protected_roots;
        self
    }

    pub fn with_child_environment(mut self, environment: ChildEnvironment) -> Self {
        self.child_environment = Some(environment);
        self
    }

    pub async fn ticket_project_default_raw(
        &self,
        request: &Value,
        options: Option<ExecutorCallOptions<AbortSignal>>,
    ) -> ExecutorResult<TicketProjectDefault> {
        let token_options = options.as_ref().map(ExecutorCallOptions::token_options);
        let signal = options.as_ref().and_then(|options| options.signal.as_ref());
        let assert_available = || {
            if let Some(signal) = signal {
                signal.throw_if_aborted()?;
            }
            (self.assert_available)(token_options.as_ref())
        };
        assert_available()?;
        let input = ticket_record(request, &["projectPath"])?;
        let path = ticket_string(
            input.get("projectPath").unwrap_or(&Value::Null),
            "projectPath",
        )?;
        let base = to_native_path(&self.project_base_path, None);
        let directory = to_native_path(path, None);
        let result = resolve_ticket_project_default_with_environment(
            &directory,
            signal,
            self.child_environment.clone(),
            async |path: &str| {
                inspect_project_directory(path, |input| assert_real_within_base(&base, input)).await
            },
        )
        .await?;
        assert_available()?;
        Ok(result)
    }

    async fn is_git_repository(
        &self,
        project_path: &str,
        options: Option<&ExecutorCallOptions>,
    ) -> ExecutorResult<bool> {
        let signal = options.and_then(|options| options.signal.clone());
        let timeout = options
            .and_then(|options| options.timeout_ms)
            .unwrap_or(5_000.0)
            .min(5_000.0);
        match run_git(
            project_path,
            vec!["rev-parse".into(), "--is-inside-work-tree".into()],
            read_only_git_options(GitCommandOptions {
                timeout_ms: Some(timeout),
                signal: signal.clone(),
                max_stdout_bytes: Some(1024),
                max_stderr_bytes: Some(4096),
                base_environment: self.child_environment.clone(),
                ..Default::default()
            }),
        )
        .await
        {
            Ok(result) => Ok(trim(&result.stdout) == "true"),
            Err(_) => {
                check_cancelled(signal.as_ref())?;
                Ok(false)
            }
        }
    }
}

#[async_trait(?Send)]
impl ExecutionProjectService for ProjectService {
    async fn ticket_project_default(
        &self,
        request: TicketProjectDefaultRequest,
        options: Option<ExecutorCallOptions<AbortSignal>>,
    ) -> ExecutorResult<TicketProjectDefault> {
        self.ticket_project_default_raw(&json!({"projectPath": request.project_path}), options)
            .await
    }

    async fn inspect(
        &self,
        request: ExecutionProjectInspectRequest,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<ExecutionProjectInspectResponse> {
        let options = options.as_ref();
        (self.assert_available)(options)?;
        let observer = self.inspection.borrow().clone();
        if let Some(observer) = observer {
            observer(
                &request.project_path,
                options.and_then(|options| options.signal.clone()),
            )
            .await?;
        }
        let base = to_native_path(&self.project_base_path, None);
        let input = to_native_path(&request.project_path, None);
        let resolution =
            inspect_project_directory(&input, |input| assert_real_within_base(&base, input))
                .await?;
        (self.assert_available)(options)?;
        let ProjectResolution::Available {
            effective_project_key,
        } = resolution
        else {
            return Ok(ExecutionProjectInspectResponse {
                resolution,
                is_git_repository: None,
            });
        };
        let is_git_repository = if request.include_git_repository == Some(true) {
            Some(
                self.is_git_repository(&effective_project_key, options)
                    .await?,
            )
        } else {
            None
        };
        (self.assert_available)(options)?;
        Ok(ExecutionProjectInspectResponse {
            resolution: ProjectResolution::Available {
                effective_project_key: to_executor_path(&effective_project_key, None),
            },
            is_git_repository,
        })
    }

    async fn resolve_file_mentions(
        &self,
        request: ResolveFileMentionsRequest,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<String> {
        let inspected = self
            .inspect(
                ExecutionProjectInspectRequest {
                    project_path: request.project_path,
                    include_git_repository: None,
                },
                options.clone(),
            )
            .await?;
        let path = match inspected.resolution {
            ProjectResolution::Available {
                effective_project_key,
            } => effective_project_key,
            ProjectResolution::Unavailable { reason } => {
                return Err(AgentCallError::new(
                    AgentDeliveryOutcome::NotDispatched,
                    format!("Project folder is unavailable: {reason}"),
                )
                .into());
            }
        };
        let command = resolve_file_mentions_in_command(
            &request.command,
            &to_native_path(&path, None),
            &self.protected_roots,
        )
        .await;
        (self.assert_available)(options.as_ref())?;
        Ok(command)
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use garcon_contract::project_resolution::ProjectUnavailableReason;
    use garcon_interface::errors::executor_disconnect::as_agent_call_error;
    use tokio::fs;

    use super::*;

    #[cfg(unix)]
    #[tokio::test]
    async fn a_symlinked_configured_base_accepts_its_own_canonical_project_paths() {
        let root = tempfile::tempdir().unwrap();
        let base = root.path().join("base");
        let project = base.join("project");
        fs::create_dir_all(&project).await.unwrap();
        let alias = root.path().join("alias");
        std::os::unix::fs::symlink(&base, &alias).unwrap();
        let expected = fs::canonicalize(project).await.unwrap();
        let expected = expected.to_str().unwrap();
        let result = ProjectService::new(alias.to_str().unwrap(), Rc::new(|_| Ok(())))
            .unwrap()
            .inspect(
                ExecutionProjectInspectRequest {
                    project_path: expected.into(),
                    include_git_repository: None,
                },
                None,
            )
            .await
            .unwrap();
        assert_eq!(
            result.resolution,
            ProjectResolution::Available {
                effective_project_key: expected.into()
            }
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn disables_optional_git_locks_for_the_repository_probe() {
        use garcon_cases::fixtures::write_executable;
        use tokio::task::LocalSet;

        LocalSet::new()
            .run_until(async {
                let root = tempfile::tempdir().unwrap();
                let bin = root.path().join("bin");
                let project = root.path().join("project");
                fs::create_dir(&bin).await.unwrap();
                fs::create_dir(&project).await.unwrap();
                write_executable(
                    &bin.join("git"),
                    br#"#!/bin/sh
printf '%s:%s:%s' "$1" "$2" "$GIT_OPTIONAL_LOCKS" > repo-probe
printf 'true\n'
"#,
                    0o700,
                )
                .unwrap();
                let service =
                    ProjectService::new(root.path().to_str().unwrap(), Rc::new(|_| Ok(())))
                        .unwrap()
                        .with_child_environment(
                            vec![
                                ("PATH".into(), bin.into_os_string()),
                                ("GIT_OPTIONAL_LOCKS".into(), "1".into()),
                            ]
                            .into(),
                        );
                let result = service
                    .inspect(
                        ExecutionProjectInspectRequest {
                            project_path: project.to_str().unwrap().into(),
                            include_git_repository: Some(true),
                        },
                        None,
                    )
                    .await
                    .unwrap();
                assert_eq!(result.is_git_repository, Some(true));
                assert_eq!(
                    fs::read_to_string(project.join("repo-probe"))
                        .await
                        .unwrap(),
                    "rev-parse:--is-inside-work-tree:0"
                );
            })
            .await;
    }

    #[tokio::test]
    async fn project_inspection_and_mentions_observe_the_executor_boundary_and_availability() {
        let root = tempfile::tempdir().unwrap();
        let base = root.path().join("base");
        fs::create_dir(&base).await.unwrap();
        fs::write(root.path().join("outside"), "private")
            .await
            .unwrap();
        let available = Rc::new(Cell::new(true));
        let service = ProjectService::new(
            base.to_str().unwrap(),
            Rc::new({
                let available = available.clone();
                move |_| {
                    if available.get() {
                        Ok(())
                    } else {
                        Err(
                            AgentCallError::new(AgentDeliveryOutcome::NotDispatched, "Disposed")
                                .into(),
                        )
                    }
                }
            }),
        )
        .unwrap();
        let request = ExecutionProjectInspectRequest {
            project_path: root.path().to_str().unwrap().to_owned(),
            include_git_repository: None,
        };
        let inspection = service.inspect(request.clone(), None).await.unwrap();
        assert_eq!(
            inspection.resolution,
            ProjectResolution::Unavailable {
                reason: ProjectUnavailableReason::OutsideBase
            }
        );
        let error = service
            .resolve_file_mentions(
                ResolveFileMentionsRequest {
                    project_path: request.project_path.clone(),
                    command: "Read @outside".to_owned(),
                },
                None,
            )
            .await
            .unwrap_err();
        assert_eq!(
            as_agent_call_error(error.as_ref()).unwrap().code.as_str(),
            "UNAVAILABLE"
        );
        assert_eq!(
            error.to_string(),
            "Project folder is unavailable: outside-base"
        );

        available.set(false);
        let error = service
            .ticket_project_default_raw(&json!({"extra": true}), None)
            .await
            .unwrap_err();
        assert_eq!(
            as_agent_call_error(error.as_ref()).unwrap().outcome,
            AgentDeliveryOutcome::NotDispatched
        );
        assert_eq!(error.to_string(), "Disposed");
        let error = service.inspect(request, None).await.unwrap_err();
        assert_eq!(
            as_agent_call_error(error.as_ref()).unwrap().outcome,
            AgentDeliveryOutcome::NotDispatched
        );
        assert_eq!(error.to_string(), "Disposed");
    }
}
