use std::rc::Rc;

use async_trait::async_trait;
use garcon_base::domain_error::DomainError;
use garcon_contract::{
    error_codes::ErrorCode,
    workflows::{
        WorkflowAbandonRequest, WorkflowActionKind, WorkflowAddOperationRequest,
        WorkflowBrowserActor, WorkflowBudget, WorkflowBudgetPreviewRequest, WorkflowBundle,
        WorkflowBundleResponse, WorkflowCause, WorkflowData, WorkflowDecideRequest,
        WorkflowDefinition, WorkflowDefinitionResponse, WorkflowDefinitionsResponse,
        WorkflowDiagnostic, WorkflowExtendBudgetRequest, WorkflowItemRequest, WorkflowLaunchSource,
        WorkflowOperationKind, WorkflowPreviewRequest, WorkflowPreviewResponse, WorkflowProgram,
        WorkflowPublishRequest, WorkflowRetryRequest, WorkflowRun, WorkflowRunCommand,
        WorkflowRunDetail, WorkflowRunOrigin, WorkflowRunsResponse, WorkflowSemanticsVersion,
        WorkflowSeverity, WorkflowStartRequest, WorkflowTarget, workflow_data_digest,
        workflow_json_digest, workflow_run_id,
    },
};
use garcon_http::routes::workflows::{
    WorkflowIntent, WorkflowPrincipal, WorkflowRequest, WorkflowRuns, WorkflowRunsQuery,
};
use garcon_interface::resources::ExecutorResult;
use garcon_js::{Clock, clock::to_iso_string};
use garcon_stores::workflows::{
    WorkflowJournal,
    identity::operation_id,
    limits::MAX_LAUNCH_BUDGET,
    records::{
        AbandonRequest, AddItemRequest, AddOperationRequest, ArchiveRequest, Cursor, DecideRequest,
        ExtendBudgetRequest, NewOperation, OperationAdded, PinnedBundle, PublishRequest,
        PublishedRevision, Receipt, RetryRequest, RunBudget, RunConsent, RunDetail, RunFilter,
        RunSnapshot, RunSource, SignalOutcome, StartRunRequest, StartedRun, StopRequest,
    },
};
use garcon_workflows::check_signal;
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use super::{
    driver::WorkflowDriver,
    errors::{conflict, consent_required, invalid, not_found, preview_changed, store_error},
    launch::{LaunchContext, LaunchPlan, LaunchRequest, plan_launch, verified_snapshot_plan},
    program::ProgramValidator,
    projection::{
        decode_cursor, definition_summary_view, definition_view, encode_cursor, run_page_view,
        run_view,
    },
};

pub(crate) struct WorkflowRunService {
    pub(crate) journal: Rc<WorkflowJournal>,
    pub(crate) driver: Rc<WorkflowDriver>,
    pub(crate) programs: Rc<ProgramValidator>,
    pub(crate) launch: Rc<dyn LaunchContext>,
    pub(crate) clock: Rc<dyn Clock>,
    pub(crate) manual_v2_live: bool,
    pub(crate) automatic_v2_live: bool,
    pub(crate) emit_enabled: Rc<dyn Fn() -> bool>,
    pub(crate) tickets: Rc<std::cell::OnceCell<Rc<garcon_stores::tickets::setup::TicketRuntime>>>,
}

const MANUAL_V2_DISABLED: &str = "Live workflow semantics v2 is not enabled on this controller.";
const AUTOMATIC_V2_DISABLED: &str =
    "Automatic workflow semantics v2 is not enabled on this controller.";
const EMIT_DISABLED: &str = "This workflow declares producer signals. Enable Garcon Script in the workspace before starting it.";

#[derive(Clone, Copy)]
enum LaunchMode {
    Manual,
    Automatic,
}

pub(crate) struct TriggeredWorkflowStart {
    pub(crate) definition_id: String,
    pub(crate) revision: u32,
    pub(crate) target: WorkflowTarget,
    pub(crate) inputs: WorkflowData,
    pub(crate) budget: WorkflowBudget,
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
        ticket_store_id: Option<String>,
    ) -> StartRunRequest {
        StartRunRequest {
            run_id: workflow_run_id(&receipt.actor, &receipt.operation_id),
            receipt,
            source: self.source,
            snapshot: RunSnapshot {
                snapshot_version: 1,
                ticket_store_id,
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
        }
    }
}

enum SourceKind {
    Published {
        definition_id: String,
        revision: u32,
    },
    Draft,
}

impl SourceKind {
    fn pin(self, bundle: WorkflowBundle, digest: &str) -> RunSource {
        match self {
            SourceKind::Published {
                definition_id,
                revision,
            } => RunSource::Published {
                definition_id,
                revision,
            },
            SourceKind::Draft => RunSource::Draft {
                bundle: PinnedBundle {
                    digest: digest.to_owned(),
                    bundle,
                },
            },
        }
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

fn run_only_segment(receipt: &Receipt) -> String {
    let digest = workflow_json_digest(Value::from(vec![
        "run-only".to_owned(),
        receipt.actor.clone(),
        receipt.operation_id.clone(),
    ]));
    let hex = digest.trim_start_matches("sha256:");
    format!("run-only-{}", &hex[..hex.len().min(24)])
}

fn check_budget(budget: &WorkflowBudget) -> Result<(), DomainError> {
    if budget.max_launches == 0 || budget.max_launches > MAX_LAUNCH_BUDGET {
        return Err(invalid(format!(
            "A launch budget must allow 1 to {MAX_LAUNCH_BUDGET} launches."
        )));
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
    fn rollout_refusal(
        &self,
        mode: LaunchMode,
        semantics: WorkflowSemanticsVersion,
        program: &WorkflowProgram,
    ) -> Option<(&'static str, &'static str)> {
        if semantics.is_v1() {
            return None;
        }
        let (enabled, disabled) = match mode {
            LaunchMode::Manual => (self.manual_v2_live, MANUAL_V2_DISABLED),
            LaunchMode::Automatic => (self.automatic_v2_live, AUTOMATIC_V2_DISABLED),
        };
        if !enabled {
            return Some(("workflow-live-v2-disabled", disabled));
        }
        if program
            .actions
            .iter()
            .any(|action| !action.signals.is_empty())
            && !(self.emit_enabled)()
        {
            return Some(("workflow-live-emit-disabled", EMIT_DISABLED));
        }
        None
    }

    fn check_automatic(
        &self,
        prepared: &PreparedStart,
        signal: &CancellationToken,
    ) -> Result<(), DomainError> {
        if signal.is_cancelled() {
            return Err(conflict("Workflow trigger admission was cancelled."));
        }
        if let Some((_, reason)) =
            self.rollout_refusal(LaunchMode::Automatic, prepared.semantics, &prepared.program)
        {
            return Err(conflict(reason));
        }
        if !prepared.plan.is_trigger_safe() {
            return Err(conflict(
                "An unattended workflow must use approved non-bypass settings and cannot widen agent permissions.",
            ));
        }
        Ok(())
    }

    fn ticket_store_id(&self, semantics: WorkflowSemanticsVersion) -> Option<String> {
        if semantics.is_v1() {
            return None;
        }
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
    ) -> ExecutorResult<(Program, WorkflowBundle)> {
        let (validated, bundle) = self.programs.validate(bundle, signal).await?;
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
        inputs: &WorkflowData,
        inputs_digest: &str,
        budget: &WorkflowBudget,
        signal: &CancellationToken,
    ) -> ExecutorResult<PreparedStart> {
        check_budget(budget)?;
        let (source, bundle) = self.source(source).await?;
        let (program, bundle) = self.program(signal, bundle).await?;
        let semantics = bundle.semantics_version;
        let source_program = program.program.ok_or_else(preview_changed)?;
        let generation = self.launch.generation();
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
        if generation != self.launch.generation() || !plan.is_launchable() {
            return Err(preview_changed().into());
        }
        Ok(PreparedStart {
            source: source.pin(bundle, &program.bundle_digest),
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
            || request.origin == WorkflowRunOrigin::Manual
        {
            return Err(invalid(
                "A triggered start requires the approved actor and an automatic origin.",
            )
            .into());
        }
        if let Some(started) = self
            .journal
            .recorded_triggered_start(
                request.receipt.clone(),
                request.definition_id.clone(),
                request.revision,
                request.origin.clone(),
            )
            .await
            .map_err(store_error)?
        {
            return self.run_view(&started.run_id).await;
        }
        if signal.is_cancelled() {
            return Err(conflict("Workflow trigger admission was cancelled.").into());
        }
        let prepared = self
            .prepare_start(
                WorkflowLaunchSource::Published {
                    definition_id: request.definition_id.clone(),
                    revision: request.revision,
                },
                &request.target,
                &request.inputs,
                &workflow_data_digest(&request.inputs),
                &request.budget,
                signal,
            )
            .await?;
        self.check_automatic(&prepared, signal)?;
        if prepared.plan.trigger_preview_digest(
            &request.definition_id,
            request.revision,
            &prepared.bundle_digest,
            &request.target,
            &request.budget,
        )? != request.preview_digest
        {
            return Err(preview_changed().into());
        }
        let ticket_store_id = self.ticket_store_id(prepared.semantics);
        let consent = RunConsent {
            preview_digest: prepared.plan.preview_digest(&request.budget),
            bypass_confirmed: false,
            confirmed_by: request.actor,
            confirmed_username: request.actor_username,
            confirmed_at: self.now()?,
        };
        let started = self
            .journal
            .start_triggered_run(
                prepared.request(
                    request.receipt,
                    request.target,
                    request.inputs,
                    request.budget,
                    consent,
                    ticket_store_id,
                ),
                request.origin,
                signal,
            )
            .await
            .map_err(store_error)?;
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

    pub(crate) async fn preview_triggered(
        &self,
        request: TriggeredWorkflowPreview,
        signal: &CancellationToken,
    ) -> ExecutorResult<WorkflowPreviewResponse> {
        let prepared = self
            .prepare_start(
                WorkflowLaunchSource::Published {
                    definition_id: request.definition_id.clone(),
                    revision: request.revision,
                },
                &request.target,
                &request.inputs,
                &workflow_data_digest(&request.inputs),
                &request.budget,
                signal,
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
        Ok(prepared
            .plan
            .response(digest, &prepared.bundle_digest, &request.budget))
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
    ) -> ExecutorResult<(SourceKind, WorkflowBundle)> {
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
                    SourceKind::Published {
                        definition_id,
                        revision,
                    },
                    stored.bundle,
                ))
            }
            WorkflowLaunchSource::Draft { bundle } => Ok((SourceKind::Draft, bundle)),
        }
    }

    async fn run_view(&self, run_id: &str) -> ExecutorResult<WorkflowRun> {
        let summary = self
            .journal
            .run_summary(run_id.to_owned())
            .await
            .map_err(store_error)?;
        Ok(run_view(&summary))
    }

    async fn run_detail_record(&self, run_id: &str) -> ExecutorResult<RunDetail> {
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
        let (program, bundle) = self.program(request.signal(), body.bundle).await?;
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
        let (_, bundle) = self.source(body.source).await?;
        let (program, bundle) = self.program(request.signal(), bundle).await?;
        let semantics = bundle.semantics_version;
        let Some(source_program) = &program.program else {
            return Ok(WorkflowPreviewResponse {
                preview_digest: String::new(),
                bundle_digest: program.bundle_digest,
                inputs_digest,
                semantics_version: semantics.as_str().to_owned(),
                actions: Vec::new(),
                fork_pairs: Vec::new(),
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
        let mut response = plan.response(
            plan.preview_digest(&body.budget),
            &program.bundle_digest,
            &body.budget,
        );
        if let Some((code, reason)) =
            self.rollout_refusal(LaunchMode::Manual, semantics, source_program)
        {
            response.preview_digest.clear();
            response.diagnostics.push(WorkflowDiagnostic {
                severity: WorkflowSeverity::Error,
                code: code.into(),
                message: reason.into(),
                source: None,
            });
        }
        Ok(response)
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
            return self.run_view(&started.run_id).await;
        }
        let inputs_digest = data_digest.ok_or_else(missing_inputs_digest)?;
        let prepared = self
            .prepare_start(
                body.source,
                &body.target,
                &body.inputs,
                &inputs_digest,
                &body.budget,
                request.signal(),
            )
            .await?;
        if let Some((_, reason)) =
            self.rollout_refusal(LaunchMode::Manual, prepared.semantics, &prepared.program)
        {
            return Err(conflict(reason).into());
        }
        if prepared.plan.preview_digest(&body.budget) != body.preview_digest {
            return Err(preview_changed().into());
        }
        if prepared.plan.preview.requires_bypass_confirmation && !body.confirm_bypass {
            return Err(consent_required().into());
        }
        let consent = self.consent(
            request,
            body.preview_digest.clone(),
            prepared.plan.preview.requires_bypass_confirmation,
        )?;
        let ticket_store_id = self.ticket_store_id(prepared.semantics);
        let started = self
            .journal
            .start_run(prepared.request(
                receipt,
                body.target,
                body.inputs,
                body.budget,
                consent,
                ticket_store_id,
            ))
            .await
            .map_err(store_error)?;
        self.driver.wake(&started.result.run_id);
        Ok(run_view(&started.run))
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
        Ok(run_page_view(&page))
    }

    async fn decide(
        &self,
        request: &WorkflowRequest,
        intent: WorkflowIntent<WorkflowDecideRequest>,
    ) -> ExecutorResult<WorkflowRun> {
        let WorkflowIntent { body, digest, .. } = intent;
        let receipt = receipt(request, &body.request_id, digest);
        let decided = self
            .journal
            .decide(DecideRequest {
                receipt,
                run_id: body.run_id.clone(),
                operation_id: body.operation_id,
                choice_id: body.choice,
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
        let kind = match action.kind {
            WorkflowActionKind::Agent => WorkflowOperationKind::Agent,
            WorkflowActionKind::Shell => WorkflowOperationKind::Shell,
            WorkflowActionKind::UserDecision => {
                return Err(
                    invalid("A run-only operation must be an agent or Shell action.").into(),
                );
            }
        };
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
        let fence = self.driver.fence(&body.run_id);
        let stopped = self
            .journal
            .stop(StopRequest {
                receipt,
                run_id: body.run_id.clone(),
            })
            .await
            .map_err(store_error)?;
        self.driver.cancel_workspace_call(&body.run_id);
        self.driver
            .cancel_claimed(
                stopped
                    .result
                    .claimed
                    .into_iter()
                    .chain(stopped.result.unknown)
                    .collect(),
            )
            .await;
        drop(fence);
        Ok(run_view(&stopped.run))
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
        self.driver.cancel_workspace_call(&body.run_id);
        self.driver.cancel_claimed(abandoned.result.claimed).await;
        drop(fence);
        Ok(run_view(&abandoned.run))
    }

    async fn archive(
        &self,
        request: &WorkflowRequest,
        intent: WorkflowIntent<WorkflowRunCommand>,
    ) -> ExecutorResult<WorkflowRun> {
        let WorkflowIntent { body, digest, .. } = intent;
        let receipt = receipt(request, &body.request_id, digest);
        let archived = self
            .journal
            .archive(ArchiveRequest {
                receipt,
                run_id: body.run_id.clone(),
            })
            .await
            .map_err(store_error)?;
        Ok(run_view(&archived.run))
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

pub(crate) struct UnavailableRuns;

fn storage_unavailable<T>() -> ExecutorResult<T> {
    Err(DomainError::new(
        ErrorCode::WORKFLOW_STORAGE_UNAVAILABLE,
        "Workflow storage is unavailable. Restart the server or restore a valid database.",
        503,
        true,
    )
    .into())
}

#[async_trait(?Send)]
impl WorkflowRuns for UnavailableRuns {
    async fn definitions(
        &self,
        _: &WorkflowRequest,
        _: Option<String>,
    ) -> ExecutorResult<WorkflowDefinitionsResponse> {
        storage_unavailable()
    }

    async fn definition(
        &self,
        _: &WorkflowRequest,
        _: String,
        _: Option<String>,
    ) -> ExecutorResult<WorkflowDefinitionResponse> {
        storage_unavailable()
    }

    async fn publish(
        &self,
        _: &WorkflowRequest,
        _: WorkflowIntent<WorkflowPublishRequest>,
    ) -> ExecutorResult<WorkflowDefinition> {
        storage_unavailable()
    }

    async fn bundle(
        &self,
        _: &WorkflowRequest,
        _: String,
    ) -> ExecutorResult<WorkflowBundleResponse> {
        storage_unavailable()
    }

    async fn preview(
        &self,
        _: &WorkflowRequest,
        _: WorkflowIntent<WorkflowPreviewRequest>,
    ) -> ExecutorResult<WorkflowPreviewResponse> {
        storage_unavailable()
    }

    async fn start(
        &self,
        _: &WorkflowRequest,
        _: WorkflowIntent<WorkflowStartRequest>,
    ) -> ExecutorResult<WorkflowRun> {
        storage_unavailable()
    }

    async fn runs(
        &self,
        _: &WorkflowRequest,
        _: WorkflowRunsQuery,
    ) -> ExecutorResult<WorkflowRunsResponse> {
        storage_unavailable()
    }

    async fn run_detail(
        &self,
        _: &WorkflowRequest,
        _: String,
        _: Option<String>,
    ) -> ExecutorResult<WorkflowRunDetail> {
        storage_unavailable()
    }

    async fn decide(
        &self,
        _: &WorkflowRequest,
        _: WorkflowIntent<WorkflowDecideRequest>,
    ) -> ExecutorResult<WorkflowRun> {
        storage_unavailable()
    }

    async fn add_item(
        &self,
        _: &WorkflowRequest,
        _: WorkflowIntent<WorkflowItemRequest>,
    ) -> ExecutorResult<WorkflowRun> {
        storage_unavailable()
    }

    async fn add_operation(
        &self,
        _: &WorkflowRequest,
        _: WorkflowIntent<WorkflowAddOperationRequest>,
    ) -> ExecutorResult<WorkflowRun> {
        storage_unavailable()
    }

    async fn stop(
        &self,
        _: &WorkflowRequest,
        _: WorkflowIntent<WorkflowRunCommand>,
    ) -> ExecutorResult<WorkflowRun> {
        storage_unavailable()
    }

    async fn retry(
        &self,
        _: &WorkflowRequest,
        _: WorkflowIntent<WorkflowRetryRequest>,
    ) -> ExecutorResult<WorkflowRun> {
        storage_unavailable()
    }

    async fn abandon(
        &self,
        _: &WorkflowRequest,
        _: WorkflowIntent<WorkflowAbandonRequest>,
    ) -> ExecutorResult<WorkflowRun> {
        storage_unavailable()
    }

    async fn archive(
        &self,
        _: &WorkflowRequest,
        _: WorkflowIntent<WorkflowRunCommand>,
    ) -> ExecutorResult<WorkflowRun> {
        storage_unavailable()
    }

    async fn budget_preview(
        &self,
        _: &WorkflowRequest,
        _: WorkflowBudgetPreviewRequest,
    ) -> ExecutorResult<WorkflowPreviewResponse> {
        storage_unavailable()
    }

    async fn extend_budget(
        &self,
        _: &WorkflowRequest,
        _: WorkflowIntent<WorkflowExtendBudgetRequest>,
    ) -> ExecutorResult<WorkflowRun> {
        storage_unavailable()
    }
}

#[cfg(test)]
mod tests;
