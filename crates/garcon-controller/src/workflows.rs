mod authoring;
mod driver;
mod errors;
mod evaluation_worker;
mod evaluator;
mod launch;
mod preview;
mod program;
mod projection;
mod replay;
mod runs;
mod settlement;
#[cfg(test)]
mod test_support;

use std::{
    cell::{OnceCell, RefCell},
    path::Path,
    rc::Rc,
    sync::Arc,
};

use garcon_base::{
    domain_error::DomainError,
    log::{Logger, create_logger},
    reference_retention::RetainReferences,
};
use garcon_chats::chat_id_allocator::ChatIdAllocator;
use garcon_contract::error_codes::ErrorCode;
use garcon_execution::{
    agent_start_selection_service::AgentStartSelectionService,
    executor_config_guards::executor_config_guards,
    managed_operation::{dispatch::ManagedOperations, observer::ManagedTurnObserver},
    session_commands::ChatDeletionGuard,
};
use garcon_http::{
    compose_routes::{DuplicateRoute, RouteMap, compose_routes},
    http_route_types::Route,
    json_codec::JsonCodec,
    routes::workflows::{
        capture::create_workflow_capture_routes, create_workflow_authoring_routes,
        create_workflow_run_routes,
    },
};
use garcon_js::Clock;
use garcon_remote_client::executor_manager::ExecutorConfigGuards;
use garcon_stores::{
    api_providers::{access::ApiProviderAccess, service::ApiProviderService},
    workflows::{WorkflowJournal, WorkflowJournalOptions, records::OpenedJournal},
};
use tokio_util::task::TaskTracker;

use crate::chat_surface::StartedChatSurface;
use authoring::{AUTHORING_BUDGET, WorkflowAuthoringService};
use driver::{
    DriverDeps, WorkflowDriver, WorkspaceWorkflowAdapter, dispatch::ManagedExecutionAdapter,
    ports::LaunchAdmission,
};
use evaluator::{LuaWorkflowEvaluator, WorkflowEvaluator};
use launch::{
    AdmissionGenerations, LaunchContext, WorkspaceLaunchAdmission, WorkspaceLaunchContext,
};
use program::ProgramValidator;
pub(crate) use runs::{TriggeredWorkflowPreview, TriggeredWorkflowStart};
use runs::{UnavailableRuns, WorkflowRunService};

pub(crate) struct OpenedWorkflowJournal {
    opened: Option<(Rc<WorkflowJournal>, OpenedJournal)>,
    executor_references: Rc<OnceCell<RetainReferences>>,
}

impl OpenedWorkflowJournal {
    pub(crate) fn chat_deletion_guard(&self) -> Rc<ChatDeletionGuard> {
        let journal = self.opened.as_ref().map(|(journal, _)| journal.clone());
        Rc::new(move |chat_id| match &journal {
            Some(journal) if !journal.references_chat(chat_id) => Ok(()),
            Some(_) => Err(DomainError::new(
                ErrorCode::WORKFLOW_CHAT_IN_USE,
                "A workflow run references this chat. Finish and archive the run before deleting the chat.",
                409,
                false,
            )),
            None => Err(DomainError::new(
                ErrorCode::WORKFLOW_STORAGE_UNAVAILABLE,
                "Workflow storage is unavailable, so chats it may reference cannot be deleted.",
                503,
                true,
            )),
        })
    }
}

pub(crate) async fn open_workflow_journal(
    workspace: &Path,
    clock: Rc<dyn Clock>,
    retain_provider_references: Option<RetainReferences>,
) -> OpenedWorkflowJournal {
    let executor_references = Rc::new(OnceCell::<RetainReferences>::new());
    let opened = WorkflowJournal::open(
        workspace,
        WorkflowJournalOptions {
            clock,
            retain_executor_references: Some(Rc::new({
                let bound = executor_references.clone();
                move |next, current| match bound.get() {
                    Some(retain) => retain(next, current),
                    None => Err(Box::new(DomainError::new(
                        ErrorCode::EXECUTOR_UNAVAILABLE,
                        "Executor references are not available yet.",
                        503,
                        true,
                    ))),
                }
            })),
            retain_provider_references,
            store: Default::default(),
        },
    )
    .await;
    let opened = match opened {
        Ok((journal, opened)) => Some((Rc::new(journal), opened)),
        Err(error) => {
            create_logger("workflows").warn(&format!(
                "Workflow storage is unavailable; workflow runs are fenced: {}",
                error.message
            ));
            None
        }
    };
    OpenedWorkflowJournal {
        opened,
        executor_references,
    }
}

pub(crate) struct WorkflowDeps<'a> {
    pub(crate) journal: OpenedWorkflowJournal,
    pub(crate) chats: &'a StartedChatSurface,
    pub(crate) chat_ids: Rc<ChatIdAllocator>,
    pub(crate) providers: Rc<ApiProviderAccess>,
    pub(crate) clock: Rc<dyn Clock>,
}

struct LiveWorkflows {
    journal: Rc<WorkflowJournal>,
    driver: Rc<WorkflowDriver>,
    opened: RefCell<Option<OpenedJournal>>,
    observer: Rc<ManagedTurnObserver>,
}

pub(crate) struct WorkflowFeatures {
    authoring: Rc<WorkflowAuthoringService>,
    programs: Rc<ProgramValidator>,
    codec: Rc<JsonCodec>,
    live: Option<Rc<LiveWorkflows>>,
    run_service: Option<Rc<WorkflowRunService>>,
    recovery: TaskTracker,
    routes: RouteMap<Route>,
}

impl WorkflowFeatures {
    pub(crate) fn compose(deps: WorkflowDeps<'_>) -> Result<Self, DuplicateRoute> {
        let WorkflowDeps {
            journal,
            chats,
            chat_ids,
            providers,
            clock,
        } = deps;
        let evaluator: Arc<dyn WorkflowEvaluator> = Arc::new(LuaWorkflowEvaluator);
        let authoring = Rc::new(WorkflowAuthoringService::new(
            evaluator.clone(),
            AUTHORING_BUDGET,
        ));
        let programs = Rc::new(ProgramValidator::new(evaluator));
        let codec = Rc::new(JsonCodec::new());
        let launch: Rc<dyn LaunchContext> = Rc::new(WorkspaceLaunchContext {
            settings: chats.settings.clone(),
            selection: Rc::new(AgentStartSelectionService {
                agents: chats.agent_catalog().clone(),
                api_providers: ApiProviderService::new(providers.clone()),
            }),
            executors: chats.executors().clone(),
            directory: chats.agent_directory().clone(),
            generations: AdmissionGenerations::attach(
                &chats.settings,
                &providers,
                chats.executors(),
            ),
        });
        let _ = journal
            .executor_references
            .set(chats.retain_executor_references().clone());
        let live = journal.opened.map(|(journal, opened)| {
            compose_live(
                chats,
                journal,
                opened,
                chat_ids,
                launch.clone(),
                clock.clone(),
            )
        });
        guard_executor_removal(chats, live.clone());
        let run_service = live.as_ref().map(|live| {
            Rc::new(WorkflowRunService {
                journal: live.journal.clone(),
                driver: live.driver.clone(),
                programs: programs.clone(),
                launch,
                clock,
            })
        });
        let runs = match &run_service {
            Some(service) => create_workflow_run_routes(service.clone(), codec.clone()),
            None => create_workflow_run_routes(Rc::new(UnavailableRuns), codec.clone()),
        };
        let routes = compose_routes([
            &create_workflow_authoring_routes(authoring.clone()),
            &create_workflow_capture_routes(chats.executors().clone(), codec.clone()),
            &runs,
        ])?;
        Ok(Self {
            authoring,
            programs,
            codec,
            live,
            run_service,
            recovery: TaskTracker::new(),
            routes,
        })
    }

    pub(crate) fn routes(&self) -> &RouteMap<Route> {
        &self.routes
    }

    pub(crate) fn run_service(&self) -> Option<Rc<WorkflowRunService>> {
        self.run_service.clone()
    }

    pub(crate) fn provider_references(&self) -> Rc<dyn Fn(&str) -> bool> {
        let live = self.live.clone();
        Rc::new(move |id| {
            live.as_ref()
                .is_none_or(|live| live.journal.references_api_provider(id))
        })
    }

    pub(crate) fn start(&self) {
        let Some(live) = self.live.clone() else {
            return;
        };
        let Some(opened) = live.opened.borrow_mut().take() else {
            return;
        };
        self.recovery.spawn_local(async move {
            live.driver.recover(&opened).await;
        });
    }

    pub(crate) fn seal(&self) {
        if let Some(live) = &self.live {
            live.driver.seal();
        }
    }

    pub(crate) async fn close(&self) {
        self.recovery.close();
        if let Some(live) = &self.live {
            live.driver.seal();
            self.recovery.wait().await;
            live.driver.drain().await;
            live.observer.close();
            live.journal.close().await;
        }
        self.codec.close_and_join().await;
        self.programs.close().await;
        self.authoring.close().await;
    }
}

fn compose_live(
    chats: &StartedChatSurface,
    journal: Rc<WorkflowJournal>,
    opened: OpenedJournal,
    chat_ids: Rc<ChatIdAllocator>,
    launch: Rc<dyn LaunchContext>,
    clock: Rc<dyn Clock>,
) -> Rc<LiveWorkflows> {
    let observer = ManagedTurnObserver::new(
        chats.registry(),
        chats.transcript_ledger().clone(),
        chats.execution.runtime.coordinator.as_ref(),
    );
    let managed = Rc::new(ManagedExecutionAdapter::new(
        Rc::new(ManagedOperations {
            start: chats.execution.start_commands.clone(),
            fork: chats.fork_handoff.fork.clone(),
            ledger: chats.execution.runtime.command_ledger.clone(),
            execution: chats.execution.runtime.coordinator.clone(),
        }),
        observer.clone(),
        Rc::new({
            let settings = chats.settings.clone();
            move || {
                let commands = settings.feature_settings().agent_commands;
                commands.enabled && commands.scripts_enabled
            }
        }),
    ));
    let registry = chats.registry();
    let driver = WorkflowDriver::new(DriverDeps {
        journal: journal.clone(),
        clock,
        workspace: Rc::new(WorkspaceWorkflowAdapter {
            registry: registry.clone(),
            projector: chats.execution.start_commands.projector.projector.clone(),
            forks: chats.fork_handoff.fork.clone(),
        }),
        managed,
        admission: Rc::new(WorkspaceLaunchAdmission { launch }) as Rc<dyn LaunchAdmission>,
        allocate_chat_id: Rc::new(move || chat_ids.allocate(|id| registry.has_chat(id))),
        new_id: Rc::new(|| uuid::Uuid::new_v4().to_string()),
    });
    Rc::new(LiveWorkflows {
        journal,
        driver,
        opened: RefCell::new(Some(opened)),
        observer,
    })
}

fn guard_executor_removal(chats: &StartedChatSurface, live: Option<Rc<LiveWorkflows>>) {
    let base = executor_config_guards(
        chats.registry(),
        chats.execution.runtime.queries.clone(),
        chats.ownership.clone(),
    );
    let assert_removable = base.assert_removable.clone();
    chats.executors().set_guards(ExecutorConfigGuards {
        assert_idle: base.assert_idle,
        assert_removable: Rc::new(move |executor_id| {
            assert_removable(executor_id)?;
            if live
                .as_ref()
                .is_none_or(|live| live.journal.references_executor(executor_id))
            {
                return Err(DomainError::new(
                    ErrorCode::EXECUTOR_IN_USE,
                    "A workflow run references this executor. Archive or finish it before deleting the executor.",
                    409,
                    false,
                )
                .into());
            }
            Ok(())
        }),
    });
}
