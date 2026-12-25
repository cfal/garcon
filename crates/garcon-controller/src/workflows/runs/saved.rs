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
    async fn saved_version(&self, id: &str, head: u32) -> Result<String, String> {
        let revision = self
            .published_revision(id, head)
            .await
            .map_err(|_| UNAVAILABLE)?;
        let author = revision
            .published_by
            .strip_prefix("chat:")
            .map(|chat| format!("chat {chat}"))
            .unwrap_or(revision.published_by);
        Ok(format!(
            "ID {id} · Version {head} · Saved {} by {author}",
            revision.published_at
        ))
    }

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
            inputs: program
                .program
                .map(|p| script::input_types(p.inputs))
                .unwrap_or_default(),
            error: first_error(&program.diagnostics).map(|d| {
                format!(
                    "source:{}: {}",
                    d.source.as_ref().map_or(1, |s| s.line),
                    d.message
                )
            }),
            dropped_defaults: Vec::new(),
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
                            self.saved_version(&def.id, def.head_revision).await?,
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
                        dropped_defaults: Vec::new(),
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
        let (checked, mut bundle) = self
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
        let inputs = script::input_types(program.inputs);
        let mut dropped_defaults = Vec::new();
        let mut details = Vec::new();
        let name = if let Some(old) = &previous {
            details.push(self.saved_version(&id, old.workflow.revision).await?);
            if let Some(defaults) = &mut bundle.run_defaults {
                defaults.input_defaults.retain(|key, _| {
                    let keep = inputs
                        .get(key)
                        .is_some_and(|kind| Some(kind) == old.workflow.inputs.get(key));
                    if !keep {
                        dropped_defaults.push(key.clone());
                    }
                    keep
                });
            }
            if !dropped_defaults.is_empty() {
                details.push(format!(
                    "Removes saved defaults for {}.",
                    dropped_defaults.join(", ")
                ));
            }
            old.workflow.name.clone()
        } else {
            let ids = self
                .saved(signal)
                .await
                .map_err(|_| UNAVAILABLE)?
                .into_iter()
                .filter(|d| d.name == program.name)
                .map(|d| d.id)
                .collect::<Vec<_>>();
            match ids.as_slice() {
                [] => program.name,
                [id] => {
                    return Err(format!(
                        "A workflow with this name already exists. Use update_workflow with ID {id}."
                    ));
                }
                _ => {
                    return Err(format!(
                        "Several workflows have this name. Use update_workflow with one of these IDs: {}.",
                        ids.join(", ")
                    ));
                }
            }
        };
        details.push(
            "Written by this chat. People can run it later with their own permissions.".into(),
        );
        let summary = SavedWorkflow {
            workflow_id: id,
            name,
            revision: head.unwrap_or(0) + 1,
            inputs,
            dropped_defaults,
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
            details,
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
                digest: bundle.digest(),
                bundle,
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
