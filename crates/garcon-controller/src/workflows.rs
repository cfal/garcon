mod authoring;
mod driver;
mod errors;
mod evaluation_worker;
mod evaluator;
mod invalidation;
mod launch;
mod lifecycle;
mod preview;
mod program;
pub(crate) mod projection;
mod replay;
mod runs;
mod settlement;
#[cfg(test)]
pub(crate) mod test_support;

use std::{
    cell::{OnceCell, RefCell},
    path::Path,
    rc::Rc,
    sync::Arc,
};

use garcon_base::{
    log::{Logger, create_logger},
    reference_retention::RetainReferences,
};
use garcon_chats::chat_id_allocator::ChatIdAllocator;
use garcon_contract::error_codes::ErrorCode;
use garcon_execution::{
    agent_start_selection_service::AgentStartSelectionService,
    managed_operation::{dispatch::ManagedOperations, observer::ManagedTurnObserver},
    session_commands::ChatDeletionGuard,
};
use garcon_http::{
    compose_routes::{DuplicateRoute, RouteMap, compose_routes},
    http_route_types::Route,
    json_codec::JsonCodec,
    routes::{
        chats::WorkflowSidebarSummaries,
        workflows::{
            WorkflowRuns, capture::create_workflow_capture_routes,
            create_workflow_authoring_routes, create_workflow_run_routes_with_error,
        },
    },
};
use garcon_interface::domain_error::DomainError;
use garcon_js::Clock;
use garcon_stores::{
    api_providers::{access::ApiProviderAccess, service::ApiProviderService},
    tickets::setup::TicketRuntime,
    workflows::{WorkflowJournal, WorkflowJournalOptions, records::OpenedJournal},
};
use tokio_util::task::TaskTracker;

use crate::chat_surface::StartedChatSurface;
use crate::scheduled_prompts::ScheduledPrompts;
use authoring::{AUTHORING_BUDGET, WorkflowAuthoringService};
use driver::{
    DriverDeps, WorkflowDriver, WorkspaceWorkflowAdapter, dispatch::ManagedExecutionAdapter,
    ports::LaunchAdmission,
};
use evaluator::{MontyWorkflowEvaluator, WorkflowEvaluator};
use invalidation::WorkflowInvalidation;
use launch::{AdmissionChanges, LaunchContext, WorkspaceLaunchAdmission, WorkspaceLaunchContext};
use program::ProgramValidator;
pub(crate) use runs::help::WorkflowHelp;
pub(crate) use runs::saved::SavedChange;
pub(crate) use runs::script::{child_details, child_summary, run_diagnostic};
pub(crate) use runs::{TriggeredWorkflowPreview, TriggeredWorkflowStart, WorkflowRunService};

pub(crate) struct OpenedWorkflowJournal {
    unavailable: ErrorCode,
    opened: Option<(Rc<WorkflowJournal>, OpenedJournal)>,
    executor_references: Rc<OnceCell<RetainReferences>>,
}

impl OpenedWorkflowJournal {
    pub(crate) fn sidebar_reader(
        &self,
        chats: &StartedChatSurface,
    ) -> Rc<dyn WorkflowSidebarSummaries> {
        Rc::new(projection::WorkflowSidebarReader {
            journal: self.opened.as_ref().map(|(journal, _)| journal.clone()),
            unavailable: self.unavailable,
            registry: chats.registry(),
            settings: chats.settings.clone(),
        })
    }

    pub(crate) fn chat_deletion_guard(&self) -> Rc<ChatDeletionGuard> {
        let unavailable = self.unavailable;
        let journal = self.opened.as_ref().map(|(journal, _)| journal.clone());
        Rc::new(move |chat_id| match &journal {
            Some(journal) if !journal.is_available() => Err(storage_unavailable(unavailable)),
            Some(journal) if !journal.references_chat(chat_id) => Ok(()),
            Some(_) => Err(DomainError::new(
                ErrorCode::WORKFLOW_CHAT_IN_USE,
                "A workflow run references this chat. Finish and archive the run before deleting the chat.",
                409,
                false,
            )),
            None if unavailable == ErrorCode::WORKFLOW_SCHEMA_INCOMPATIBLE => {
                Err(errors::incompatible_schema())
            }
            None => Err(storage_unavailable(unavailable)),
        })
    }
}

fn storage_unavailable(code: ErrorCode) -> DomainError {
    DomainError::new(
        code,
        "Workflow storage is unavailable, so chats it may reference cannot be deleted.",
        503,
        true,
    )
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
    let mut unavailable = ErrorCode::WORKFLOW_STORAGE_UNAVAILABLE;
    let opened = match opened {
        Ok((journal, opened)) => Some((Rc::new(journal), opened)),
        Err(error) => {
            let error = errors::store_error(error);
            if error.code == ErrorCode::WORKFLOW_SCHEMA_INCOMPATIBLE {
                unavailable = error.code;
            }
            create_logger("workflows").warn(&format!(
                "Workflow storage is unavailable; workflow runs are fenced: {}",
                error.message
            ));
            None
        }
    };
    OpenedWorkflowJournal {
        opened,
        unavailable,
        executor_references,
    }
}

pub(crate) struct WorkflowDeps<'a> {
    pub(crate) journal: OpenedWorkflowJournal,
    pub(crate) chats: &'a StartedChatSurface,
    pub(crate) chat_ids: Rc<ChatIdAllocator>,
    pub(crate) providers: Rc<ApiProviderAccess>,
    pub(crate) scheduled: Rc<ScheduledPrompts>,
    pub(crate) clock: Rc<dyn Clock>,
}

struct LiveWorkflows {
    _policy_changes: [garcon_base::subscription::Subscription; 2],
    _metadata_subscription: garcon_stores::workflows::service::RevisionSubscription,
    journal: Rc<WorkflowJournal>,
    driver: Rc<WorkflowDriver>,
    opened: RefCell<Option<OpenedJournal>>,
    observer: Rc<ManagedTurnObserver>,
    invalidations: Rc<WorkflowInvalidation>,
}

pub(crate) struct WorkflowFeatures {
    authoring: Rc<WorkflowAuthoringService>,
    programs: Rc<ProgramValidator>,
    codec: Rc<JsonCodec>,
    live: Option<Rc<LiveWorkflows>>,
    run_service: Option<Rc<WorkflowRunService>>,
    tickets: Rc<OnceCell<Rc<TicketRuntime>>>,
    recovery: TaskTracker,
    reports_stop: tokio_util::sync::CancellationToken,
    routes: RouteMap<Route>,
}

impl WorkflowFeatures {
    pub(crate) fn compose(deps: WorkflowDeps<'_>) -> Result<Self, DuplicateRoute> {
        let WorkflowDeps {
            journal,
            chats,
            chat_ids,
            providers,
            scheduled,
            clock,
        } = deps;
        let evaluator: Arc<dyn WorkflowEvaluator> = Arc::new(MontyWorkflowEvaluator);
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
            changes: AdmissionChanges::attach(&chats.settings, &providers, chats.executors()),
        });
        let _ = journal
            .executor_references
            .set(chats.retain_executor_references().clone());
        let tickets = Rc::new(OnceCell::new());
        let live = journal.opened.map(|opened| {
            let workspace = Rc::new(WorkspaceWorkflowAdapter {
                settings: chats.settings.clone(),
                executors: chats.executors().clone(),
                directory: chats.agent_directory().clone(),
                registry: chats.registry(),
                projector: chats.execution.start_commands.projector.projector.clone(),
                forks: chats.fork_handoff.fork.clone(),
                pages: chats.transcript_reader(),
                search: chats.workflow_search_index(),
                tickets: tickets.clone(),
                scheduled: scheduled.clone(),
                controls: garcon_execution::workflow_control::WorkflowChatControls::new(
                    chats.execution.session_commands.clone(),
                    chats.execution.runtime.coordinator.clone(),
                    chats.executors().clone(),
                    chats.ownership.clone(),
                ),
            });
            compose_live(
                chats,
                opened,
                chat_ids,
                launch.clone(),
                clock.clone(),
                workspace,
            )
        });
        let run_service = live.as_ref().map(|live| {
            Rc::new(WorkflowRunService {
                metadata: Some(chats.chat_metadata().clone()),
                lifecycle: lifecycle::Lifecycle::new(chats, scheduled, live.invalidations.clone()),
                registry: chats.registry(),
                settings: chats.settings.clone(),
                journal: live.journal.clone(),
                driver: live.driver.clone(),
                programs: programs.clone(),
                launch,
                clock,
                tickets: tickets.clone(),
            })
        });
        let runs = create_workflow_run_routes_with_error(
            run_service
                .clone()
                .map(|service| service as Rc<dyn WorkflowRuns>),
            codec.clone(),
            journal.unavailable,
        );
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
            tickets,
            recovery: TaskTracker::new(),
            reports_stop: Default::default(),
            routes,
        })
    }

    pub(crate) fn routes(&self) -> &RouteMap<Route> {
        &self.routes
    }

    pub(crate) fn bind_tickets(&self, tickets: Rc<TicketRuntime>) -> Result<(), &'static str> {
        self.tickets
            .set(tickets)
            .map_err(|_| "Workflow ticket runtime was already bound")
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

    pub(crate) fn executor_references(&self) -> Rc<dyn Fn(&str) -> bool> {
        let live = self.live.as_ref().map(Rc::downgrade);
        Rc::new(move |id| {
            live.as_ref()
                .and_then(std::rc::Weak::upgrade)
                .is_none_or(|live| live.journal.references_executor(id))
        })
    }

    pub(crate) async fn recover_registry(&self) {
        if let Some(service) = &self.run_service
            && let Err(error) = service.recover_registry().await
        {
            self.reports_stop.cancel();
            create_logger("workflows").warn(&format!("Workflow registry recovery failed: {error}"));
        }
    }

    pub(crate) fn start(&self, chats: &StartedChatSurface) {
        let (Some(live), Some(runs)) = (&self.live, &self.run_service) else {
            return;
        };
        let Some(opened) = live.opened.borrow_mut().take() else {
            return;
        };
        self.recovery
            .spawn_local(chats.workflow_reports(runs, self.reports_stop.clone()));
        let live = live.clone();
        self.recovery.spawn_local(async move {
            live.driver.recover(&opened).await;
        });
    }

    pub(crate) fn seal(&self) {
        self.reports_stop.cancel();
        if let Some(live) = &self.live {
            live.invalidations.seal();
            live.driver.seal();
        }
    }

    pub(crate) async fn close(&self) {
        self.reports_stop.cancel();
        self.recovery.close();
        if let Some(live) = &self.live {
            live.invalidations.seal();
            live.driver.seal();
            self.recovery.wait().await;
            live.driver.drain().await;
            live.observer.close();
            live.journal.close().await;
            live.invalidations.close().await;
        }
        self.codec.close_and_join().await;
        self.programs.close().await;
        self.authoring.close().await;
    }
}

fn compose_live(
    chats: &StartedChatSurface,
    (journal, opened): (Rc<WorkflowJournal>, OpenedJournal),
    chat_ids: Rc<ChatIdAllocator>,
    launch: Rc<dyn LaunchContext>,
    clock: Rc<dyn Clock>,
    workspace: Rc<WorkspaceWorkflowAdapter>,
) -> Rc<LiveWorkflows> {
    chat_ids.observe_committed_run(opened.highest_run_id);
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
        chats.script_activities.clone(),
    ));
    let registry = chats.registry();
    let runtime = &chats.execution.runtime;
    let ledger = chats.transcript_ledger().clone();
    let driver = WorkflowDriver::new(DriverDeps {
        sessions: driver::SessionSlots::new(runtime.turn_runner.session_limit(), move || {
            ledger.active_chat_ids()
        })
        .observe(chats.transcript_ledger()),
        journal: journal.clone(),
        clock,
        workspace: workspace.clone(),
        managed,
        admission: Rc::new(WorkspaceLaunchAdmission { launch }) as Rc<dyn LaunchAdmission>,
        registry: registry.clone(),
        allocate_chat_id: Rc::new(move || chat_ids.allocate(|id| registry.has_chat(id))),
        new_id: Rc::new(|| uuid::Uuid::new_v4().to_string()),
    });
    let invalidations = Rc::new(WorkflowInvalidation::attach(&journal, &chats.sockets));
    let changed = {
        let driver = Rc::downgrade(&driver);
        move || {
            if let Some(driver) = driver.upgrade() {
                driver.rights_changed()
            }
        }
    };
    let local = changed.clone();
    Rc::new(LiveWorkflows {
        _policy_changes: [
            workspace.settings.on_change(Rc::new(move |_| {
                local();
                Ok(())
            })),
            workspace.executors.on_changed(Rc::new(changed)),
        ],
        _metadata_subscription: runs::publish_metadata(&journal, chats.chat_metadata().clone()),
        journal,
        driver,
        opened: RefCell::new(Some(opened)),
        observer,
        invalidations,
    })
}
