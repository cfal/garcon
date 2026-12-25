mod saved;
pub(crate) mod script;
use std::rc::Rc;

use async_trait::async_trait;
use garcon_base::{
    log::{Logger, create_logger},
    reference_retention::ReferenceLease,
};
use garcon_contract::{
    error_codes::ErrorCode,
    workflows::{
        WorkflowAbandonRequest, WorkflowAction, WorkflowActionKind, WorkflowAddOperationRequest,
        WorkflowBrowserActor, WorkflowBudget, WorkflowBudgetPreviewRequest, WorkflowBundle,
        WorkflowBundleResponse, WorkflowCause, WorkflowData, WorkflowDecideRequest,
        WorkflowDefinition, WorkflowDefinitionResponse, WorkflowDefinitionsResponse,
        WorkflowDiagnostic, WorkflowExtendBudgetRequest, WorkflowFieldType, WorkflowItemRequest,
        WorkflowLaunchSource, WorkflowOperationKind, WorkflowPreviewRequest,
        WorkflowPreviewResponse, WorkflowProgram, WorkflowProjectSpec, WorkflowPublishRequest,
        WorkflowRenameRunRequest, WorkflowRetryRequest, WorkflowRun, WorkflowRunCommand,
        WorkflowRunDetail, WorkflowRunOrigin, WorkflowRunsResponse, WorkflowSemanticsVersion,
        WorkflowSeverity, WorkflowStartRequest, WorkflowTarget, validate_workflow_run_name,
        workflow_data_digest, workflow_decision_choice, workflow_json_digest,
    },
};
use garcon_http::routes::workflows::{
    WorkflowIntent, WorkflowPrincipal, WorkflowRequest, WorkflowRuns, WorkflowRunsQuery,
};
use garcon_interface::domain_error::DomainError;
use garcon_interface::resources::ExecutorResult;
use garcon_js::{Clock, clock::to_iso_string};
use garcon_stores::workflows::{
    WorkflowJournal,
    identity::operation_id,
    records::{
        AbandonRequest, AddItemRequest, AddOperationRequest, ArchiveRequest, Cursor, DecideRequest,
        Decided, DeletedDefinition, ExtendBudgetRequest, NewOperation, OperationAdded,
        PinnedBundle, PublishRequest, PublishedRevision, Receipt, RetryRequest, RunBudget,
        RunConsent, RunDetail, RunFilter, RunSnapshot, RunSource, SignalOutcome, StartRunRequest,
        StartedRun, StopRequest,
    },
};
use garcon_workflows::check_signal;
use serde::Deserialize;
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use super::{
    driver::WorkflowDriver,
    errors::{conflict, consent_required, invalid, not_found, preview_changed, store_error},
    launch::{LaunchContext, LaunchPlan, LaunchRequest, plan_launch, verified_snapshot_plan},
    program::{Inspection, ProgramValidator},
    projection::{
        decode_cursor, definition_summary_view, definition_view, encode_cursor, run_page_view,
        run_view,
    },
};

pub(super) fn publish_metadata(
    journal: &WorkflowJournal,
    metadata: Rc<garcon_chats::metadata_store::MetadataIndex>,
) -> garcon_stores::workflows::service::RevisionSubscription {
    journal.subscribe_run_summary(Rc::new(move |summary| cache_summary(&metadata, summary)))
}

fn cache_summary(
    metadata: &Rc<garcon_chats::metadata_store::MetadataIndex>,
    summary: &garcon_stores::workflows::records::RunSummary,
) {
    metadata.record_workflow(
        &summary.id,
        garcon_chats::metadata_store::WorkflowMetadata {
            updated_at: summary.updated_at.clone(),
            journal_version: garcon_contract::js_safe_u64::JsSafeU64::saturating_from_u64(
                summary.journal_version,
            ),
            status: run_view(summary).status,
        },
    );
}

pub(crate) struct WorkflowRunService {
    pub(crate) metadata: Option<Rc<garcon_chats::metadata_store::MetadataIndex>>,
    pub(crate) lifecycle: super::lifecycle::Lifecycle,
    pub(crate) registry: Rc<garcon_chats::store::ChatRegistry>,
    pub(crate) settings: Rc<garcon_stores::settings::SettingsStore>,
    pub(crate) journal: Rc<WorkflowJournal>,
    pub(crate) driver: Rc<WorkflowDriver>,
    pub(crate) programs: Rc<ProgramValidator>,
    pub(crate) launch: Rc<dyn LaunchContext>,
    pub(crate) clock: Rc<dyn Clock>,
    pub(crate) tickets: Rc<std::cell::OnceCell<Rc<garcon_stores::tickets::setup::TicketRuntime>>>,
}

pub(crate) struct TriggeredWorkflowStart {
    pub(crate) launch: TriggeredWorkflowPreview,
    pub(crate) preview_digest: String,
    pub(crate) actor: String,
    pub(crate) actor_username: Option<String>,
    pub(crate) origin: WorkflowRunOrigin,
    pub(crate) receipt: Receipt,
}

pub(crate) struct TriggeredWorkflowPreview {
    pub(crate) definition_id: String,
    pub(crate) revision: u32,
    pub(crate) target: WorkflowTarget,
    pub(crate) inputs: WorkflowData,
    pub(crate) budget: WorkflowBudget,
}

#[derive(Default, Debug, PartialEq, Eq)]
struct SidebarGroup {
    executor_id: String,
    project_path: String,
}

impl SidebarGroup {
    fn from_launch(snapshot: &RunSnapshot) -> Self {
        Self::resolve(&snapshot.target, &snapshot.program, &snapshot.inputs)
    }

    fn resolve(target: &WorkflowTarget, program: &WorkflowProgram, inputs: &WorkflowData) -> Self {
        let mut projects = program.inputs.iter().filter_map(|(name, kind)| {
            if !matches!(
                kind,
                WorkflowFieldType::Project | WorkflowFieldType::ProjectAllowNew
            ) {
                return None;
            }
            WorkflowProjectSpec::deserialize(inputs.get(name)?).ok()
        });
        if let Some(project) = projects.next() {
            if projects.any(|other| other != project) {
                return Self::default();
            }
            return Self {
                executor_id: project.executor_id,
                project_path: project.project_path,
            };
        }
        if let Some(project) = &target.project_spec {
            return Self {
                executor_id: project.executor_id.clone(),
                project_path: project.project_path.clone(),
            };
        }
        for action in &program.actions {
            let settings = &action.settings;
            if settings.inherits_project
                && let (Some(executor_id), Some(project_path)) =
                    (&settings.executor_id, &settings.project_path)
            {
                return Self {
                    executor_id: executor_id.clone(),
                    project_path: project_path.clone(),
                };
            }
        }
        if target.project_path.trim().is_empty() || target.executor_id.trim().is_empty() {
            return Self::default();
        }
        Self {
            executor_id: target.executor_id.clone(),
            project_path: target.project_path.clone(),
        }
    }
}

struct PreparedStart {
    source: RunSource,
    program: WorkflowProgram,
    semantics: WorkflowSemanticsVersion,
    bundle_digest: String,
    plan: LaunchPlan,
}

impl PreparedStart {
    fn request(
        self,
        receipt: Receipt,
        target: WorkflowTarget,
        inputs: WorkflowData,
        budget: WorkflowBudget,
        consent: RunConsent,
        service: &WorkflowRunService,
    ) -> ExecutorResult<(StartRunRequest, impl Drop + use<>)> {
        let snapshot_version = super::preview::WORKFLOW_SNAPSHOT_VERSION;
        if super::preview::approved_controller_actions(snapshot_version).as_ref()
            != Some(&self.plan.preview.controller_actions)
        {
            return Err(preview_changed().into());
        }
        let id = service.driver.allocate_run_id()?;
        let reservation = service.registry.reserve_workflow_run(id.clone())?;
        Ok((
            StartRunRequest {
                run_id: id.to_string(),
                receipt,
                source: self.source,
                snapshot: RunSnapshot {
                    snapshot_version,
                    chat_rights: None,
                    ticket_store_id: service.ticket_store_id(),
                    evaluator_version: self.semantics.as_str().to_owned(),
                    bundle_digest: self.bundle_digest,
                    target,
                    name: self.program.name.clone(),
                    inputs,
                    inputs_digest: self.plan.inputs_digest.clone(),
                    program: self.program,
                    consent,
                    targets: self.plan.targets(),
                    budget: RunBudget {
                        launches: budget.max_launches,
                        per_action: Default::default(),
                    },
                },
            },
            reservation,
        ))
    }
}

struct Program {
    program: Option<WorkflowProgram>,
    bundle_digest: String,
    diagnostics: Vec<WorkflowDiagnostic>,
}

fn actor(principal: &WorkflowPrincipal) -> String {
    match principal {
        WorkflowPrincipal::LocalBrowser => WorkflowBrowserActor::Local,
        WorkflowPrincipal::Account { owner_key, .. } => WorkflowBrowserActor::Account(owner_key),
    }
    .to_string()
}

fn browser_approver(actor: &str, username: Option<&str>) -> bool {
    match WorkflowBrowserActor::parse(actor) {
        Some(WorkflowBrowserActor::Local) => username.is_none(),
        Some(WorkflowBrowserActor::Account(owner)) => {
            !owner.is_empty() && !owner.chars().any(char::is_control)
        }
        None => false,
    }
}

fn receipt(request: &WorkflowRequest, request_id: &str, intent_digest: String) -> Receipt {
    Receipt {
        actor: actor(request.principal()),
        operation_id: request_id.to_owned(),
        intent_digest,
    }
}

pub(super) fn run_only_kind(action: &WorkflowAction) -> Option<WorkflowOperationKind> {
    if action.settings.dynamic_model
        || action.settings.dynamic_project
        || !action.signals.is_empty()
    {
        return None;
    }
    match action.kind {
        WorkflowActionKind::Agent if action.prompt.is_some() => Some(WorkflowOperationKind::Agent),
        WorkflowActionKind::Shell if action.script.is_some() => Some(WorkflowOperationKind::Shell),
        _ => None,
    }
}

fn run_only_segment(receipt: &Receipt) -> String {
    let digest = workflow_json_digest(Value::from(vec![
        "run-only".to_owned(),
        receipt.actor.clone(),
        receipt.operation_id.clone(),
    ]));
    let hex = digest.trim_start_matches("sha256:");
    format!("run-only-{}", &hex[..hex.len().min(24)])
}

fn with_operations(
    mut response: WorkflowPreviewResponse,
    inspection: Inspection,
) -> WorkflowPreviewResponse {
    for (_, calls) in inspection {
        for call in calls.unwrap_or_default() {
            if let Some(capability) = call.capability()
                && !response.controller_actions.used.contains(&capability)
            {
                response.controller_actions.used.push(capability);
            }
        }
    }
    response
}

fn manual_preview_digest(source: &RunSource, launch: &str) -> String {
    workflow_json_digest(serde_json::json!({"source": source, "launch": launch}))
}

fn check_budget(budget: &WorkflowBudget) -> Result<(), DomainError> {
    if budget.max_launches == 0 {
        return Err(invalid("A launch limit must be positive."));
    }
    Ok(())
}

fn first_error(diagnostics: &[WorkflowDiagnostic]) -> Option<&WorkflowDiagnostic> {
    diagnostics
        .iter()
        .find(|diagnostic| diagnostic.severity == WorkflowSeverity::Error)
}

fn missing_inputs_digest() -> DomainError {
    DomainError::new(
        ErrorCode::INTERNAL_ERROR,
        "The workflow request was decoded without its data digest.",
        500,
        false,
    )
}

fn decode(cursor: Option<String>) -> Result<Option<Cursor>, DomainError> {
    cursor.as_deref().map(decode_cursor).transpose()
}

impl WorkflowRunService {
    fn check_automatic(
        &self,
        prepared: &PreparedStart,
        signal: &CancellationToken,
    ) -> Result<(), DomainError> {
        if signal.is_cancelled() {
            return Err(conflict("Workflow trigger admission was cancelled."));
        }
        if !prepared.plan.is_trigger_safe() {
            return Err(conflict(
                "An unattended workflow must use approved non-bypass settings and cannot widen agent permissions.",
            ));
        }
        Ok(())
    }

    fn ticket_store_id(&self) -> Option<String> {
        let service = self.tickets.get()?.service().ok()?;
        Some(service.store_id().to_owned())
    }

    fn now(&self) -> ExecutorResult<String> {
        Ok(to_iso_string(self.clock.now_ms())?)
    }

    async fn program(
        &self,
        signal: &CancellationToken,
        bundle: WorkflowBundle,
        launch: Option<(&WorkflowTarget, &WorkflowData)>,
    ) -> ExecutorResult<(Program, WorkflowBundle)> {
        let (validated, bundle, _) = self
            .programs
            .validate(bundle, launch, signal, false)
            .await?;
        let valid = first_error(&validated.diagnostics).is_none();
        Ok((
            Program {
                program: validated.program.filter(|_| valid),
                bundle_digest: validated.bundle_digest,
                diagnostics: validated.diagnostics,
            },
            bundle,
        ))
    }

    async fn prepare_start(
        &self,
        source: WorkflowLaunchSource,
        target: &WorkflowTarget,
        (inputs, inputs_digest): (&WorkflowData, &str),
        budget: &WorkflowBudget,
        signal: &CancellationToken,
        inspection: Option<&mut Inspection>,
    ) -> ExecutorResult<PreparedStart> {
        check_budget(budget)?;
        let (source, bundle) = self.source(source).await?;
        let (program, bundle, calls) = self
            .programs
            .validate(bundle, Some((target, inputs)), signal, inspection.is_some())
            .await?;
        if let Some(out) = inspection {
            *out = calls;
        }
        let semantics = bundle.semantics_version;
        let source_program = program
            .program
            .filter(|_| first_error(&program.diagnostics).is_none())
            .ok_or_else(preview_changed)?;
        let plan = plan_launch(
            self.launch.as_ref(),
            &LaunchRequest {
                program: &source_program,
                semantics,
                bundle_digest: &program.bundle_digest,
                inputs_digest,
                target,
                inputs,
                budget,
            },
        )
        .await?;
        if !plan.is_launchable() {
            return Err(preview_changed().into());
        }
        Ok(PreparedStart {
            source,
            program: source_program,
            semantics,
            bundle_digest: program.bundle_digest,
            plan,
        })
    }

    pub(crate) async fn start_triggered(
        &self,
        request: TriggeredWorkflowStart,
        signal: &CancellationToken,
    ) -> ExecutorResult<WorkflowRun> {
        if request.actor != request.receipt.actor
            || !browser_approver(&request.actor, request.actor_username.as_deref())
            || !matches!(request.origin, WorkflowRunOrigin::Schedule { .. })
        {
            return Err(invalid(
                "A triggered start requires the approved actor and a schedule origin.",
            )
            .into());
        }
        if let Some(started) = self
            .journal
            .recorded_triggered_start(
                request.receipt.clone(),
                request.launch.definition_id.clone(),
                request.launch.revision,
                request.origin.clone(),
            )
            .await
            .map_err(store_error)?
        {
            return self.resume_start(&started.run_id).await;
        }
        if signal.is_cancelled() {
            return Err(conflict("Workflow trigger admission was cancelled.").into());
        }
        let (prepared, digest) = self
            .prepare_automatic(&request.launch, signal, None)
            .await?;
        if digest != request.preview_digest {
            return Err(preview_changed().into());
        }
        let TriggeredWorkflowPreview {
            target,
            inputs,
            budget,
            ..
        } = request.launch;
        let consent = RunConsent {
            preview_digest: prepared.plan.preview_digest(&budget),
            bypass_confirmed: false,
            confirmed_by: request.actor,
            confirmed_username: request.actor_username,
            confirmed_at: self.now()?,
        };
        let (start, _reservation) =
            prepared.request(request.receipt, target, inputs, budget, consent, self)?;
        let group = SidebarGroup::from_launch(&start.snapshot);
        let started = self
            .journal
            .start_triggered_run(start, request.origin, signal)
            .await
            .map_err(store_error)?;
        self.ensure_registered(&started.run, Some(group)).await?;
        self.driver.wake(&started.result.run_id);
        Ok(run_view(&started.run))
    }

    pub(crate) async fn close_triggered_start(
        &self,
        receipt: Receipt,
        definition_id: String,
        revision: u32,
        origin: WorkflowRunOrigin,
    ) -> ExecutorResult<Option<String>> {
        Ok(self
            .journal
            .close_triggered_start(receipt, definition_id, revision, origin)
            .await
            .map_err(store_error)?
            .map(|started| started.run_id))
    }

    pub(crate) async fn missing_workflows(
        &self,
        definition_ids: Vec<String>,
    ) -> ExecutorResult<Vec<String>> {
        Ok(self
            .journal
            .missing_definitions(definition_ids)
            .await
            .map_err(store_error)?)
    }

    pub(crate) async fn retain_pinned_revision(
        &self,
        definition_id: String,
        revision: u32,
        signal: &CancellationToken,
    ) -> ExecutorResult<ReferenceLease> {
        Self::retain_for_automation(
            signal,
            self.journal.retain_pinned_revision(definition_id, revision),
        )
        .await
    }

    pub(crate) async fn retain_definition_head(
        &self,
        definition_id: String,
        revision: u32,
        signal: &CancellationToken,
    ) -> ExecutorResult<ReferenceLease> {
        Self::retain_for_automation(
            signal,
            self.journal.retain_definition_head(definition_id, revision),
        )
        .await
    }

    async fn retain_for_automation(
        signal: &CancellationToken,
        retain: impl Future<Output = garcon_stores::workflows::errors::WorkflowResult<ReferenceLease>>,
    ) -> ExecutorResult<ReferenceLease> {
        if signal.is_cancelled() {
            return Err(conflict("Workflow trigger admission was cancelled.").into());
        }
        let lease = retain.await.map_err(store_error)?;
        if signal.is_cancelled() {
            return Err(conflict("Workflow trigger admission was cancelled.").into());
        }
        Ok(lease)
    }

    pub(crate) async fn preview_triggered(
        &self,
        request: TriggeredWorkflowPreview,
        signal: &CancellationToken,
    ) -> ExecutorResult<WorkflowPreviewResponse> {
        let mut inspection = Vec::new();
        let (prepared, digest) = self
            .prepare_automatic(&request, signal, Some(&mut inspection))
            .await?;
        let response = prepared
            .plan
            .response(digest, &prepared.bundle_digest, &request.budget);
        Ok(with_operations(response, inspection))
    }

    async fn prepare_automatic(
        &self,
        request: &TriggeredWorkflowPreview,
        signal: &CancellationToken,
        inspection: Option<&mut Inspection>,
    ) -> ExecutorResult<(PreparedStart, String)> {
        let prepared = self
            .prepare_start(
                WorkflowLaunchSource::Published {
                    definition_id: request.definition_id.clone(),
                    revision: request.revision,
                },
                &request.target,
                (&request.inputs, &workflow_data_digest(&request.inputs)),
                &request.budget,
                signal,
                inspection,
            )
            .await?;
        self.check_automatic(&prepared, signal)?;
        let digest = prepared.plan.trigger_preview_digest(
            &request.definition_id,
            request.revision,
            &prepared.bundle_digest,
            &request.target,
            &request.budget,
        )?;
        Ok((prepared, digest))
    }

    async fn published_revision(
        &self,
        definition_id: &str,
        revision: u32,
    ) -> ExecutorResult<PublishedRevision> {
        Ok(self
            .journal
            .published_revision(definition_id.to_owned(), revision)
            .await
            .map_err(store_error)?
            .ok_or_else(|| not_found("The published revision does not exist."))?)
    }

    async fn source(
        &self,
        source: WorkflowLaunchSource,
    ) -> ExecutorResult<(RunSource, WorkflowBundle)> {
        match source {
            WorkflowLaunchSource::Published {
                definition_id,
                revision,
            } => {
                let published = self.published_revision(&definition_id, revision).await?;
                let stored = self
                    .journal
                    .bundle(published.bundle_digest)
                    .await
                    .map_err(store_error)?
                    .ok_or_else(|| not_found("The published bundle is missing."))?;
                Ok((
                    RunSource::Published {
                        definition_id,
                        revision,
                    },
                    stored.bundle,
                ))
            }
        }
    }

    pub(crate) async fn start_registered(
        &self,
        mut start: StartRunRequest,
        parent: Option<garcon_contract::chat_id::ChatId>,
    ) -> ExecutorResult<WorkflowRun> {
        let origin = match parent {
            Some(chat_id) => {
                if !self.registry.snapshot().can_start_workflow(&chat_id) {
                    return Err(invalid(
                        "A workflow requires an existing chat outside a workflow run.",
                    )
                    .into());
                }
                if let Some(rights) = &start.snapshot.chat_rights {
                    let mut current = self.driver.workflow_ceiling(&chat_id).map_err(invalid)?;
                    current.approved = rights.approved.clone();
                    current.approved_launches = rights.approved_launches.clone();
                    current.reference = rights.reference.clone();
                    if current != *rights {
                        return Err(preview_changed().into());
                    }
                    self.driver.rights(rights).map_err(invalid)?;
                } else {
                    start.snapshot.chat_rights =
                        Some(self.driver.capture_rights(&chat_id).map_err(invalid)?);
                }
                WorkflowRunOrigin::Chat { chat_id }
            }
            None => WorkflowRunOrigin::Manual,
        };
        let group = (origin == WorkflowRunOrigin::Manual)
            .then(|| SidebarGroup::from_launch(&start.snapshot));
        let started = self
            .journal
            .start_run(origin, start)
            .await
            .map_err(store_error)?;
        self.ensure_registered(&started.run, group).await?;
        self.driver.wake(&started.result.run_id);
        Ok(run_view(&started.run))
    }

    async fn resume_start(&self, id: &str) -> ExecutorResult<WorkflowRun> {
        let summary = self
            .journal
            .run_summary(id.to_owned())
            .await
            .map_err(store_error)?;
        self.ensure_registered(&summary, None).await?;
        self.driver.wake(id);
        Ok(run_view(&summary))
    }

    async fn ensure_registered(
        &self,
        summary: &garcon_stores::workflows::records::RunSummary,
        group: Option<SidebarGroup>,
    ) -> ExecutorResult<()> {
        let id = garcon_contract::chat_id::ChatId::parse_str(&summary.id)?;
        if !self.registry.snapshot().workflow_runs.contains_key(&id) {
            let (group, epoch) = match group {
                Some(group) => (group, None),
                None => {
                    let snapshot = self.run_detail_record(&summary.id).await?.snapshot;
                    (
                        SidebarGroup::from_launch(&snapshot),
                        snapshot.chat_rights.map(|rights| rights.epoch),
                    )
                }
            };
            self.registry
                .register_workflow_run(
                    id.clone(),
                    garcon_chats::registry_contracts::WorkflowRunEntry {
                        definition_id: summary.definition_id.clone(),
                        parent_chat_id: match &summary.origin {
                            WorkflowRunOrigin::Chat { chat_id }
                                if self.registry.snapshot().lookup(chat_id).is_some_and(
                                    |(_, chat)| Some(&chat.agent_ownership_epoch) == epoch.as_ref(),
                                ) =>
                            {
                                Some(chat_id.clone())
                            }
                            _ => None,
                        },
                        title: summary.name.clone(),
                        executor_id: group.executor_id,
                        project_path: group.project_path,
                    },
                )
                .await?;
        } else {
            self.registry.flush().await?;
        }
        if let Some(metadata) = &self.metadata {
            cache_summary(metadata, summary);
        }
        self.settings
            .ensure_workflow_order(&id, summary.archived_at.is_some())
            .await?;
        Ok(())
    }

    pub(super) async fn recover_registry(&self) -> ExecutorResult<()> {
        for (run, children) in self.journal.pending_archives().await.map_err(store_error)? {
            let repaired = self.complete_archive(run.clone(), children).await;
            self.keep_repairing(&run, repaired)?;
        }
        let settings = self.settings.snapshot();
        let archived = settings
            .archived_chat_ids
            .iter()
            .map(String::as_str)
            .collect::<std::collections::HashSet<_>>();
        let active = settings
            .pinned_chat_ids
            .iter()
            .chain(&settings.normal_chat_ids)
            .map(String::as_str)
            .collect::<std::collections::HashSet<_>>();
        let mut unmatched = self
            .registry
            .snapshot()
            .workflow_runs
            .keys()
            .cloned()
            .collect::<std::collections::HashSet<_>>();
        for filter in [RunFilter::Unarchived, RunFilter::Archived] {
            let mut cursor = None;
            loop {
                let page = self
                    .journal
                    .runs_by_origin(filter, None, cursor)
                    .await
                    .map_err(store_error)?;
                for run in page.items {
                    let repaired = if unmatched.remove(run.id.as_str()) {
                        let listed = if run.archived_at.is_some() {
                            &archived
                        } else {
                            &active
                        };
                        self.repair_order(&run, listed.contains(run.id.as_str()))
                            .await
                    } else {
                        self.ensure_registered(&run, None).await
                    };
                    self.keep_repairing(&run.id, repaired)?;
                }
                cursor = page.next_cursor;
                if cursor.is_none() {
                    break;
                }
            }
        }
        for id in unmatched {
            let repaired = self.remove_unsaved_run(&id).await;
            self.keep_repairing(id.as_str(), repaired)?;
        }
        Ok(())
    }

    fn keep_repairing(&self, run: &str, repaired: ExecutorResult<()>) -> ExecutorResult<()> {
        match repaired {
            Err(error) if self.journal.is_available() => {
                create_logger("workflows")
                    .warn(&format!("Failed to repair workflow run {run}: {error}"));
                Ok(())
            }
            repaired => repaired,
        }
    }

    async fn repair_order(
        &self,
        run: &garcon_stores::workflows::records::RunSummary,
        listed: bool,
    ) -> ExecutorResult<()> {
        if let Some(metadata) = &self.metadata {
            cache_summary(metadata, run);
        }
        if listed {
            return Ok(());
        }
        if run.archived_at.is_some() {
            let registry = self.registry.clone();
            self.settings
                .set_archived(run.id.clone(), true, move |id| registry.has_entry(id))
                .await?;
        } else {
            let id = garcon_contract::chat_id::ChatId::parse_str(&run.id)?;
            self.settings.ensure_in_normal(&id).await?;
        }
        Ok(())
    }

    async fn remove_unsaved_run(
        &self,
        id: &garcon_contract::chat_id::ChatId,
    ) -> ExecutorResult<()> {
        let saved = self
            .journal
            .run(id.to_string())
            .await
            .map_err(store_error)?;
        if saved.is_none() {
            self.registry.remove_workflow_run(id).await?;
            if let Some(metadata) = &self.metadata {
                metadata.remove_workflow(id);
            }
            self.settings.remove_from_all_order_lists(id).await?;
        }
        Ok(())
    }

    async fn run_view(&self, run_id: &str) -> ExecutorResult<WorkflowRun> {
        let summary = self
            .journal
            .run_summary(run_id.to_owned())
            .await
            .map_err(store_error)?;
        Ok(run_view(&summary))
    }

    pub(super) async fn run_detail_record(&self, run_id: &str) -> ExecutorResult<RunDetail> {
        Ok(self
            .journal
            .run(run_id.to_owned())
            .await
            .map_err(store_error)?
            .ok_or_else(|| not_found("The workflow run does not exist."))?)
    }

    fn consent(
        &self,
        request: &WorkflowRequest,
        preview_digest: String,
        bypass: bool,
    ) -> ExecutorResult<RunConsent> {
        Ok(RunConsent {
            preview_digest,
            bypass_confirmed: bypass,
            confirmed_by: actor(request.principal()),
            confirmed_username: match request.principal() {
                WorkflowPrincipal::LocalBrowser => None,
                WorkflowPrincipal::Account { username, .. } => Some(username.clone()),
            },
            confirmed_at: self.now()?,
        })
    }
}

#[async_trait(?Send)]
impl WorkflowRuns for WorkflowRunService {
    async fn definitions(
        &self,
        _request: &WorkflowRequest,
        cursor: Option<String>,
    ) -> ExecutorResult<WorkflowDefinitionsResponse> {
        let page = self
            .journal
            .definitions(decode(cursor)?)
            .await
            .map_err(store_error)?;
        Ok(WorkflowDefinitionsResponse {
            definitions: page.items.iter().map(definition_summary_view).collect(),
            next_cursor: page.next_cursor.map(encode_cursor),
        })
    }

    async fn definition(
        &self,
        _request: &WorkflowRequest,
        definition_id: String,
        cursor: Option<String>,
    ) -> ExecutorResult<WorkflowDefinitionResponse> {
        let cursor = decode(cursor)?;
        let head = self
            .journal
            .revisions(definition_id.clone(), None)
            .await
            .map_err(store_error)?;
        let definition = head
            .items
            .first()
            .map(definition_view)
            .ok_or_else(|| not_found("The workflow definition does not exist."))?;
        let page = match cursor {
            None => head,
            Some(cursor) => self
                .journal
                .revisions(definition_id, Some(cursor))
                .await
                .map_err(store_error)?,
        };
        Ok(WorkflowDefinitionResponse {
            definition,
            revisions: page.items.iter().map(definition_view).collect(),
            next_cursor: page.next_cursor.map(encode_cursor),
        })
    }

    async fn publish(
        &self,
        request: &WorkflowRequest,
        intent: WorkflowIntent<WorkflowPublishRequest>,
    ) -> ExecutorResult<WorkflowDefinition> {
        let WorkflowIntent { body, digest, .. } = intent;
        let receipt = receipt(request, &body.request_id, digest);
        if let Some(recorded) = self
            .journal
            .recorded::<PublishedRevision>(receipt.clone())
            .await
            .map_err(store_error)?
        {
            return Ok(definition_view(&recorded));
        }
        let (program, bundle) = self.program(request.signal(), body.bundle, None).await?;
        if program.program.is_none() {
            let message = first_error(&program.diagnostics)
                .map_or("The workflow source is invalid.", |diagnostic| {
                    diagnostic.message.as_str()
                });
            return Err(invalid(message).into());
        }
        let published = self
            .journal
            .publish(PublishRequest {
                receipt,
                definition_id: body.definition_id,
                name: body.name,
                expected_head: body.expected_revision,
                bundle: PinnedBundle {
                    digest: program.bundle_digest,
                    bundle,
                },
            })
            .await
            .map_err(store_error)?;
        Ok(definition_view(&published))
    }

    async fn bundle(
        &self,
        _request: &WorkflowRequest,
        digest: String,
    ) -> ExecutorResult<WorkflowBundleResponse> {
        let stored = self
            .journal
            .bundle(digest)
            .await
            .map_err(store_error)?
            .ok_or_else(|| not_found("The workflow bundle does not exist."))?;
        Ok(WorkflowBundleResponse {
            bundle_digest: stored.digest,
            bundle: stored.bundle,
        })
    }

    async fn preview(
        &self,
        request: &WorkflowRequest,
        intent: WorkflowIntent<WorkflowPreviewRequest>,
    ) -> ExecutorResult<WorkflowPreviewResponse> {
        let WorkflowIntent {
            body, data_digest, ..
        } = intent;
        let inputs_digest = data_digest.ok_or_else(missing_inputs_digest)?;
        check_budget(&body.budget)?;
        let (source, bundle) = self.source(body.source).await?;
        let (program, bundle, inspection) = self
            .programs
            .validate(
                bundle,
                Some((&body.target, &body.inputs)),
                request.signal(),
                true,
            )
            .await?;
        let semantics = bundle.semantics_version;
        let Some(source_program) = program
            .program
            .as_ref()
            .filter(|_| first_error(&program.diagnostics).is_none())
        else {
            return Ok(WorkflowPreviewResponse {
                preview_digest: String::new(),
                bundle_digest: program.bundle_digest,
                inputs_digest,
                semantics_version: semantics.as_str().to_owned(),
                controller_actions:
                    garcon_contract::workflows::WorkflowControllerActions::workspace(),
                actions: Vec::new(),
                requires_bypass_confirmation: false,
                budget: body.budget,
                diagnostics: program.diagnostics,
            });
        };
        let plan = plan_launch(
            self.launch.as_ref(),
            &LaunchRequest {
                program: source_program,
                semantics,
                bundle_digest: &program.bundle_digest,
                inputs_digest: &inputs_digest,
                target: &body.target,
                inputs: &body.inputs,
                budget: &body.budget,
            },
        )
        .await?;
        let response = plan.response(
            manual_preview_digest(&source, &plan.preview_digest(&body.budget)),
            &program.bundle_digest,
            &body.budget,
        );
        Ok(with_operations(response, inspection))
    }

    async fn start(
        &self,
        request: &WorkflowRequest,
        intent: WorkflowIntent<WorkflowStartRequest>,
    ) -> ExecutorResult<WorkflowRun> {
        let WorkflowIntent {
            body,
            digest,
            data_digest,
        } = intent;
        let receipt = receipt(request, &body.request_id, digest);
        if let Some(started) = self
            .journal
            .recorded::<StartedRun>(receipt.clone())
            .await
            .map_err(store_error)?
        {
            return self.resume_start(&started.run_id).await;
        }
        let inputs_digest = data_digest.ok_or_else(missing_inputs_digest)?;
        let prepared = self
            .prepare_start(
                body.source,
                &body.target,
                (&body.inputs, &inputs_digest),
                &body.budget,
                request.signal(),
                None,
            )
            .await?;
        if request.signal().is_cancelled() {
            return Err(conflict("Workflow admission was cancelled.").into());
        }
        let launch = prepared.plan.preview_digest(&body.budget);
        if manual_preview_digest(&prepared.source, &launch) != body.preview_digest {
            return Err(preview_changed().into());
        }
        if prepared.plan.preview.requires_bypass_confirmation && !body.confirm_bypass {
            return Err(consent_required().into());
        }
        let consent = self.consent(
            request,
            launch,
            prepared.plan.preview.requires_bypass_confirmation,
        )?;
        let (start, _reservation) = prepared.request(
            receipt,
            body.target,
            body.inputs,
            body.budget,
            consent,
            self,
        )?;
        self.start_registered(start, None).await
    }

    async fn runs(
        &self,
        _request: &WorkflowRequest,
        query: WorkflowRunsQuery,
    ) -> ExecutorResult<WorkflowRunsResponse> {
        let filter = if query.archived {
            RunFilter::Archived
        } else {
            RunFilter::Unarchived
        };
        let page = self
            .journal
            .runs_by_origin(filter, query.origin, decode(query.cursor)?)
            .await
            .map_err(store_error)?;
        Ok(WorkflowRunsResponse {
            runs: page.items.iter().map(run_view).collect(),
            next_cursor: page.next_cursor.map(encode_cursor),
        })
    }

    async fn run_detail(
        &self,
        _request: &WorkflowRequest,
        run_id: String,
        cursor: Option<String>,
    ) -> ExecutorResult<WorkflowRunDetail> {
        let page = self
            .journal
            .run_page(run_id, decode(cursor)?)
            .await
            .map_err(store_error)?
            .ok_or_else(|| not_found("The workflow run does not exist."))?;
        let pending = self
            .driver
            .deferred_diagnostic(&page.detail.summary.id, page.detail.summary.journal_version);
        let mut view = run_page_view(page);
        if pending
            .as_ref()
            .is_some_and(|d| d.code == "workflow-permission-required")
        {
            view.run.status = garcon_contract::workflows::WorkflowRunStatus::NeedsAttention;
        }
        view.diagnostic = view.diagnostic.or(pending);
        Ok(view)
    }

    async fn decide(
        &self,
        request: &WorkflowRequest,
        intent: WorkflowIntent<WorkflowDecideRequest>,
    ) -> ExecutorResult<WorkflowRun> {
        let WorkflowIntent { body, digest, .. } = intent;
        let receipt = receipt(request, &body.request_id, digest);
        if self
            .journal
            .recorded::<Decided>(receipt.clone())
            .await
            .map_err(store_error)?
            .is_some()
        {
            return self.run_view(&body.run_id).await;
        }
        if body.approve_bypass != body.bypass_settings.is_some() {
            return Err(invalid("A bypass approval requires the exact pending settings.").into());
        }
        let selections = if body.approve_bypass {
            Vec::new()
        } else {
            let operation = self
                .journal
                .operation(body.run_id.clone(), body.operation_id.clone())
                .await
                .map_err(store_error)?
                .ok_or_else(|| not_found("The workflow operation does not exist."))?;
            let detail = self.run_detail_record(&body.run_id).await?;
            let choice = detail
                .snapshot
                .program
                .actions
                .iter()
                .find(|action| {
                    action.id == operation.record.action_id
                        && action.kind == WorkflowActionKind::UserDecision
                })
                .and_then(|action| workflow_decision_choice(action, &body.choice))
                .ok_or_else(|| invalid("The choice is not available for this question."))?;
            super::launch::validate_selections(self.launch.as_ref(), &choice.fields, &body.fields)
                .await?
        };
        let decided = self
            .journal
            .decide(DecideRequest {
                selections,
                receipt,
                run_id: body.run_id.clone(),
                operation_id: body.operation_id,
                choice_id: body.choice,
                approve_bypass: body.approve_bypass,
                bypass_settings: body.bypass_settings,
                fields: body.fields,
            })
            .await
            .map_err(store_error)?;
        self.driver.wake(&body.run_id);
        Ok(run_view(&decided.run))
    }

    async fn add_item(
        &self,
        request: &WorkflowRequest,
        intent: WorkflowIntent<WorkflowItemRequest>,
    ) -> ExecutorResult<WorkflowRun> {
        let WorkflowIntent {
            body,
            digest: intent_digest,
            data_digest,
        } = intent;
        let receipt = receipt(request, &body.request_id, intent_digest);
        if self
            .journal
            .recorded::<SignalOutcome>(receipt.clone())
            .await
            .map_err(store_error)?
            .is_some()
        {
            return self.run_view(&body.run_id).await;
        }
        let detail = self.run_detail_record(&body.run_id).await?;
        let producer = self
            .journal
            .operation(body.run_id.clone(), body.producer_operation_id.clone())
            .await
            .map_err(store_error)?
            .ok_or_else(|| not_found("The producer operation does not exist."))?;
        check_signal(
            &detail.snapshot.program,
            &producer.record.action_id,
            &body.signal_id,
            &body.key,
            &body.data,
        )
        .map_err(invalid)?;
        let digest = data_digest.ok_or_else(missing_inputs_digest)?;
        let added = self
            .journal
            .add_item(AddItemRequest {
                receipt,
                run_id: body.run_id.clone(),
                producer_operation_id: body.producer_operation_id,
                signal_id: body.signal_id,
                item_key: body.key,
                data: body.data,
                digest,
            })
            .await
            .map_err(store_error)?;
        self.driver.wake(&body.run_id);
        Ok(run_view(&added.run))
    }

    async fn add_operation(
        &self,
        request: &WorkflowRequest,
        intent: WorkflowIntent<WorkflowAddOperationRequest>,
    ) -> ExecutorResult<WorkflowRun> {
        let WorkflowIntent {
            body,
            digest,
            data_digest,
        } = intent;
        let receipt = receipt(request, &body.request_id, digest);
        if self
            .journal
            .recorded::<OperationAdded>(receipt.clone())
            .await
            .map_err(store_error)?
            .is_some()
        {
            return self.run_view(&body.run_id).await;
        }
        let detail = self.run_detail_record(&body.run_id).await?;
        let action = detail
            .snapshot
            .program
            .actions
            .iter()
            .find(|action| action.id == body.action_id)
            .ok_or_else(|| invalid("The action is not declared by this run."))?;
        let kind = run_only_kind(action).ok_or_else(|| {
            invalid(
                "A run-only operation needs a fixed target and a literal prompt or Shell command, and cannot be a signal producer.",
            )
        })?;
        verified_snapshot_plan(self.launch.as_ref(), &detail.snapshot).await?;
        let branch_path = vec![run_only_segment(&receipt)];
        let causes = vec![WorkflowCause::Completion {
            operation_id: body.cause_operation_id.clone(),
        }];
        let intent_digest = workflow_json_digest(serde_json::json!({
            "kind": "run-only",
            "actionId": body.action_id,
            "cause": body.cause_operation_id,
            "dataDigest": data_digest.ok_or_else(missing_inputs_digest)?,
        }));
        let added = self
            .journal
            .add_operation(AddOperationRequest {
                receipt,
                run_id: body.run_id.clone(),
                cause_operation_id: body.cause_operation_id,
                operation: NewOperation {
                    id: operation_id(&body.run_id, &branch_path, 1),
                    branch_path,
                    sequence: 1,
                    action_id: body.action_id,
                    occurrence: 1,
                    kind,
                    intent_digest,
                    data: body.data,
                    fork_source: None,
                    causes,
                    source: None,
                },
            })
            .await
            .map_err(store_error)?;
        self.driver.wake(&body.run_id);
        Ok(run_view(&added.run))
    }

    async fn stop(
        &self,
        request: &WorkflowRequest,
        intent: WorkflowIntent<WorkflowRunCommand>,
    ) -> ExecutorResult<WorkflowRun> {
        let WorkflowIntent { body, digest, .. } = intent;
        let receipt = receipt(request, &body.request_id, digest);
        self.stop_run(body.run_id, receipt).await
    }

    async fn retry(
        &self,
        request: &WorkflowRequest,
        intent: WorkflowIntent<WorkflowRetryRequest>,
    ) -> ExecutorResult<WorkflowRun> {
        let WorkflowIntent { body, digest, .. } = intent;
        let receipt = receipt(request, &body.request_id, digest);
        let retried = self
            .journal
            .retry(RetryRequest {
                receipt,
                run_id: body.run_id.clone(),
                operation_id: body.operation_id,
                attempt: body.attempt,
            })
            .await
            .map_err(store_error)?;
        self.driver.wake(&body.run_id);
        Ok(run_view(&retried.run))
    }

    async fn abandon(
        &self,
        request: &WorkflowRequest,
        intent: WorkflowIntent<WorkflowAbandonRequest>,
    ) -> ExecutorResult<WorkflowRun> {
        let WorkflowIntent { body, digest, .. } = intent;
        let receipt = receipt(request, &body.request_id, digest);
        let fence = self.driver.fence(&body.run_id);
        let abandoned = self
            .journal
            .abandon(AbandonRequest {
                receipt,
                run_id: body.run_id.clone(),
                operation_id: body.operation_id,
                attempt: body.attempt,
                expected_version: body.journal_version.get(),
            })
            .await
            .map_err(store_error)?;
        self.driver.retire_evaluation(&body.run_id);
        self.driver.cancel_workspace_call(&body.run_id);
        self.driver
            .abandon_run(&body.run_id, abandoned.result.claimed)
            .await;
        drop(fence);
        Ok(run_view(&abandoned.run))
    }

    async fn delete_run(
        &self,
        request: &WorkflowRequest,
        intent: WorkflowIntent<garcon_contract::workflows::WorkflowDeleteRunRequest>,
    ) -> ExecutorResult<()> {
        let body = intent.body;
        self.delete_history(
            &body.run_id,
            body.expected_child_chat_ids,
            receipt(request, &body.request_id, intent.digest),
        )
        .await
    }

    async fn delete_definition(
        &self,
        request: &WorkflowRequest,
        intent: WorkflowIntent<garcon_contract::workflows::WorkflowDeleteDefinitionRequest>,
    ) -> ExecutorResult<()> {
        let receipt = receipt(request, &intent.body.request_id, intent.digest);
        if self
            .journal
            .recorded::<DeletedDefinition>(receipt.clone())
            .await
            .map_err(store_error)?
            .is_some()
        {
            return Ok(());
        }
        let id = intent.body.definition_id;
        let retirement = self
            .journal
            .begin_definition_retirement(id.clone())
            .map_err(store_error)?;
        self.lifecycle
            .check_retirement(&id, request.signal())
            .await?;
        retirement
            .commit(receipt, intent.body.expected_head)
            .await
            .map_err(store_error)?;
        Ok(())
    }

    async fn archive(
        &self,
        request: &WorkflowRequest,
        intent: WorkflowIntent<WorkflowRunCommand>,
    ) -> ExecutorResult<WorkflowRun> {
        let WorkflowIntent { body, digest, .. } = intent;
        let receipt = receipt(request, &body.request_id, digest);
        if self
            .journal
            .recorded::<garcon_stores::workflows::records::ArchivedRun>(receipt.clone())
            .await
            .map_err(store_error)?
            .is_some_and(|saved| saved.pending_archive.is_none())
        {
            return self.run_view(&body.run_id).await;
        }
        self.with_archive_branch(&body.run_id, async |branch| {
            let archived = self
                .journal
                .archive_branch(
                    ArchiveRequest {
                        receipt,
                        run_id: body.run_id.clone(),
                    },
                    Some(branch.into_iter().map(|id| id.to_string()).collect()),
                )
                .await
                .map_err(store_error)?;
            self.driver.retire_evaluation(&archived.run.id);
            if let Some((run, children)) = archived.result.pending_archive {
                self.complete_archive(run, children).await?;
            }
            Ok(run_view(&archived.run))
        })
        .await
    }

    async fn rename_run(
        &self,
        request: &WorkflowRequest,
        intent: WorkflowIntent<WorkflowRenameRunRequest>,
    ) -> ExecutorResult<WorkflowRun> {
        let WorkflowIntent { body, digest, .. } = intent;
        validate_workflow_run_name(&body.name).map_err(invalid)?;
        let renamed = self
            .journal
            .rename_run(
                receipt(request, &body.request_id, digest),
                body.run_id,
                body.name,
            )
            .await
            .map_err(store_error)?;
        Ok(run_view(&renamed))
    }

    async fn budget_preview(
        &self,
        _request: &WorkflowRequest,
        body: WorkflowBudgetPreviewRequest,
    ) -> ExecutorResult<WorkflowPreviewResponse> {
        check_budget(&body.budget)?;
        let detail = self.run_detail_record(&body.run_id).await?;
        if detail.summary.journal_version != body.journal_version.get() {
            return Err(conflict("The run changed since it was viewed. Reload it.").into());
        }
        if body.budget.max_launches <= detail.summary.budget.launch_limit {
            return Err(invalid("A budget extension must raise the launch limit.").into());
        }
        let plan = verified_snapshot_plan(self.launch.as_ref(), &detail.snapshot).await?;
        Ok(plan.response(
            plan.extension_digest(&body.run_id, body.journal_version.get(), &body.budget),
            &detail.snapshot.bundle_digest,
            &body.budget,
        ))
    }

    async fn extend_budget(
        &self,
        request: &WorkflowRequest,
        intent: WorkflowIntent<WorkflowExtendBudgetRequest>,
    ) -> ExecutorResult<WorkflowRun> {
        let WorkflowIntent { body, digest, .. } = intent;
        let receipt = receipt(request, &body.request_id, digest);
        if self
            .journal
            .recorded::<garcon_stores::workflows::records::BudgetExtended>(receipt.clone())
            .await
            .map_err(store_error)?
            .is_some()
        {
            return self.run_view(&body.run_id).await;
        }
        check_budget(&body.budget)?;
        let detail = self.run_detail_record(&body.run_id).await?;
        let plan = verified_snapshot_plan(self.launch.as_ref(), &detail.snapshot).await?;
        let digest = plan.extension_digest(&body.run_id, body.journal_version.get(), &body.budget);
        if digest != body.preview_digest {
            return Err(preview_changed().into());
        }
        if plan.preview.requires_bypass_confirmation && !body.confirm_bypass {
            return Err(consent_required().into());
        }
        let consent = self.consent(request, digest, plan.preview.requires_bypass_confirmation)?;
        let extended = self
            .journal
            .extend_budget(ExtendBudgetRequest {
                receipt,
                run_id: body.run_id.clone(),
                expected_version: body.journal_version.get(),
                budget: RunBudget {
                    launches: body.budget.max_launches,
                    per_action: Default::default(),
                },
                consent,
            })
            .await
            .map_err(store_error)?;
        self.driver.wake(&body.run_id);
        Ok(run_view(&extended.run))
    }
}

#[cfg(test)]
mod tests;
