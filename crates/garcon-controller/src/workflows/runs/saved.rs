use super::script;
use super::*;
use garcon_contract::{
    script::{SavedWorkflow, ScriptCall, WorkflowSource, script_fits_encoded},
    script_permissions::{ScriptApprovalPresentation, WorkflowApproval},
};
use garcon_stores::workflows::service::DefinitionRetirement;

const UNAVAILABLE: &str = "The saved workflow is unavailable.";
const BROWSER: &str =
    "This workflow has helper files or is too large for a script. Change it in the browser.";
const STALE: &str = "The saved workflow changed. Call get_workflow() for the current revision.";

pub(crate) struct SavedChange {
    pub summary: SavedWorkflow,
    pub presentation: ScriptApprovalPresentation,
    pub bundle: Option<PinnedBundle>,
    pub head: Option<u32>,
    pub paused: Option<usize>,
}

impl WorkflowRunService {
    pub(crate) async fn read_saved(
        &self,
        id: &str,
        signal: &CancellationToken,
    ) -> Result<(WorkflowSource, WorkflowBundle), String> {
        let def = self
            .saved(signal)
            .await
            .map_err(|_| UNAVAILABLE)?
            .into_iter()
            .find(|d| d.id == id)
            .ok_or("No saved workflow with this ID. Call list_workflows() for the IDs.")?;
        let stored = self
            .journal
            .bundle(def.bundle_digest)
            .await
            .map_err(|_| UNAVAILABLE)?
            .ok_or(UNAVAILABLE)?;
        let bundle = stored.bundle;
        if bundle.files.len() != 1 {
            return Err(BROWSER.into());
        }
        let source = bundle.files.get(&bundle.entry).ok_or(UNAVAILABLE)?.clone();
        let (program, bundle) = self
            .program(signal, bundle, None)
            .await
            .map_err(|_| UNAVAILABLE)?;
        let workflow = SavedWorkflow {
            workflow_id: def.id,
            name: def.name,
            revision: def.head_revision,
            inputs: script::input_types(program.program.ok_or(UNAVAILABLE)?.inputs),
            error: None,
        };
        let result = WorkflowSource { workflow, source };
        if !script_fits_encoded(&result, script::PAGE_BYTES) {
            return Err(BROWSER.into());
        }
        Ok((result, bundle))
    }

    pub(crate) async fn plan_saved_change(
        &self,
        call: &ScriptCall,
        signal: &CancellationToken,
    ) -> Result<SavedChange, String> {
        let (source, mut bundle, previous, id) = match call {
            ScriptCall::DeleteWorkflow(r) => {
                let def = self
                    .saved(signal)
                    .await
                    .map_err(|_| UNAVAILABLE)?
                    .into_iter()
                    .find(|d| d.id == r.workflow_id)
                    .ok_or("No saved workflow with this ID. Call list_workflows() for the IDs.")?;
                if r.expected_revision.is_some_and(|v| v != def.head_revision) {
                    return Err(STALE.into());
                }
                let paused = self
                    .lifecycle
                    .check_retirement(&def.id, signal)
                    .await
                    .map_err(|e| e.to_string())?;
                let schema = self
                    .saved_inputs(&def.bundle_digest, signal)
                    .await
                    .unwrap_or_default();
                return Ok(SavedChange {
                    presentation: ScriptApprovalPresentation {
                        summary: format!("Delete workflow '{}'?", def.name),
                        details: vec![
                            format!("Paused schedules: {paused}."),
                            "Its runs stay. This can't be undone.".into(),
                        ],
                        workflow: None,
                    },
                    head: Some(def.head_revision),
                    paused: Some(paused),
                    bundle: None,
                    summary: SavedWorkflow {
                        workflow_id: def.id,
                        name: def.name,
                        revision: def.head_revision,
                        inputs: script::input_types(schema),
                        error: None,
                    },
                });
            }
            ScriptCall::UpdateWorkflow(r) => {
                let (old, bundle) = self.read_saved(&r.workflow_id, signal).await?;
                if r.expected_revision
                    .is_some_and(|v| v != old.workflow.revision)
                {
                    return Err(STALE.into());
                }
                (&r.source, bundle, Some(old), r.workflow_id.clone())
            }
            ScriptCall::CreateWorkflow(r) => (
                &r.source,
                WorkflowBundle {
                    run_defaults: None,
                    entry: "main.py".into(),
                    files: Default::default(),
                    semantics_version: WorkflowSemanticsVersion::Monty,
                },
                None,
                uuid::Uuid::new_v4().to_string(),
            ),
            _ => return Err(UNAVAILABLE.into()),
        };
        let head = previous.as_ref().map(|old| old.workflow.revision);
        bundle.files.insert(bundle.entry.clone(), source.clone());
        let (checked, bundle) = self
            .program(signal, bundle, None)
            .await
            .map_err(|e| e.to_string())?;
        if let Some(d) = first_error(&checked.diagnostics) {
            return Err(format!(
                "source:{}: {}",
                d.source.as_ref().map_or(1, |s| s.line),
                d.message
            ));
        }
        let program = checked.program.ok_or("The workflow source is invalid.")?;
        if head.is_none()
            && let Some(existing) = self
                .saved(signal)
                .await
                .map_err(|_| UNAVAILABLE)?
                .into_iter()
                .find(|d| d.name == program.name)
        {
            return Err(format!(
                "A workflow with this name already exists. Use update_workflow with ID {}.",
                existing.id
            ));
        }
        let summary = SavedWorkflow {
            workflow_id: id,
            name: program.name,
            revision: head.unwrap_or(0) + 1,
            inputs: script::input_types(program.inputs),
            error: None,
        };
        if !script_fits_encoded(
            &WorkflowSource {
                workflow: summary.clone(),
                source: source.clone(),
            },
            script::PAGE_BYTES,
        ) {
            return Err(BROWSER.into());
        }
        let presentation = ScriptApprovalPresentation {
            summary: match &previous {
                Some(old) => format!("Update workflow '{}'?", old.workflow.name),
                None => format!("Create workflow '{}'?", summary.name),
            },
            details: head
                .map(|v| format!("Version {v} → {}.", summary.revision))
                .into_iter()
                .chain([
                    "Written by this chat. People can run it later with their own permissions."
                        .into(),
                ])
                .collect(),
            workflow: Some(WorkflowApproval {
                inputs: "{}".into(),
                steps: vec![],
                source: Some(source.clone()),
                previous_source: previous.map(|old| old.source),
            }),
        };
        Ok(SavedChange {
            summary,
            presentation,
            bundle: Some(PinnedBundle {
                bundle,
                digest: checked.bundle_digest,
            }),
            head,
            paused: None,
        })
    }

    pub(crate) async fn prepare_saved_deletion(
        &self,
        id: &str,
        paused: usize,
        signal: &CancellationToken,
    ) -> Result<DefinitionRetirement<'_>, String> {
        let retirement = self
            .journal
            .begin_definition_retirement(id.to_owned())
            .map_err(|e| e.to_string())?;
        if self
            .lifecycle
            .check_retirement(id, signal)
            .await
            .map_err(|e| e.to_string())?
            != paused
        {
            return Err("The workflow's schedules changed. Check them before deleting it.".into());
        }
        Ok(retirement)
    }
}
