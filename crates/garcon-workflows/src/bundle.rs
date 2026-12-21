use std::collections::{BTreeMap, BTreeSet};

use garcon_contract::workflows::{
    WorkflowBundle, WorkflowData, WorkflowDiagnostic, WorkflowRunDefaults,
    WorkflowSemanticsVersion, WorkflowTarget, validate_workflow_relative_path,
};

use crate::diagnostics::{DiagnosticCode, error};
use crate::limits::Limits;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bundle {
    pub(crate) inputs: Option<WorkflowData>,
    pub(crate) target: Option<WorkflowTarget>,
    pub(crate) run_defaults: WorkflowRunDefaults,
    entry: String,
    files: BTreeMap<String, String>,
    digest: String,
    semantics_version: WorkflowSemanticsVersion,
}

#[derive(Debug, Clone, PartialEq)]
pub struct BundleRejected {
    pub digest: String,
    pub diagnostics: Vec<WorkflowDiagnostic>,
}

impl Bundle {
    pub fn capture(source: &WorkflowBundle, limits: &Limits) -> Result<Bundle, BundleRejected> {
        let limits = limits.clamped();
        let digest = source.digest();
        let mut diagnostics = Vec::new();
        if let Some(defaults) = &source.run_defaults
            && [
                &defaults.agent_id,
                &defaults.model,
                &defaults.api_provider_id,
                &defaults.model_endpoint_id,
            ]
            .into_iter()
            .flatten()
            .any(|value| value.trim().is_empty())
        {
            diagnostics.push(error(
                DiagnosticCode::InvalidDeclaration,
                "Run defaults must omit unset agent, model, provider and endpoint selections.",
                None,
            ));
        }
        if let Some(defaults) = &source.run_defaults
            && !crate::declarations::valid_field_names(&defaults.input_defaults)
        {
            diagnostics.push(error(
                DiagnosticCode::InvalidDeclaration,
                "Input defaults contain an invalid field name or too many entries.",
                None,
            ));
        }
        if source.files.len() > limits.max_source_files {
            diagnostics.push(error(
                DiagnosticCode::BundleTooLarge,
                format!(
                    "The bundle has {} files; at most {} are allowed.",
                    source.files.len(),
                    limits.max_source_files
                ),
                None,
            ));
        }
        let total = source.byte_len();
        if total > limits.max_source_bytes {
            diagnostics.push(error(
                DiagnosticCode::BundleTooLarge,
                format!(
                    "The bundle has {total} bytes; at most {} are allowed.",
                    limits.max_source_bytes
                ),
                None,
            ));
        }
        let mut folded = BTreeSet::new();
        for path in source.files.keys() {
            if let Err(reason) = validate_workflow_relative_path(path) {
                diagnostics.push(error(
                    DiagnosticCode::BundleInvalidPath,
                    format!("Bundle path {path:?} {reason}."),
                    None,
                ));
            }
            if !folded.insert(path.to_lowercase()) {
                diagnostics.push(error(
                    DiagnosticCode::BundleDuplicatePath,
                    format!("Bundle path {path:?} differs from another path only by case."),
                    None,
                ));
            }
        }
        if !source.files.contains_key(&source.entry) {
            diagnostics.push(error(
                DiagnosticCode::BundleMissingEntry,
                format!("The entry file {:?} is not in the bundle.", source.entry),
                None,
            ));
        } else if !source.entry.ends_with(".py") {
            diagnostics.push(error(
                DiagnosticCode::BundleEntryNotPython,
                format!("The entry file {:?} must be a .py file.", source.entry),
                None,
            ));
        }
        if !diagnostics.is_empty() {
            return Err(BundleRejected {
                digest,
                diagnostics,
            });
        }
        Ok(Bundle {
            inputs: None,
            target: None,
            run_defaults: source.run_defaults.clone().unwrap_or_default(),
            entry: source.entry.clone(),
            files: source.files.clone(),
            digest,
            semantics_version: source.semantics_version,
        })
    }

    pub fn with_inputs(mut self, inputs: &WorkflowData) -> Self {
        self.inputs = Some(inputs.clone());
        self
    }

    pub fn with_target(mut self, target: Option<WorkflowTarget>) -> Self {
        self.target = target;
        self
    }

    pub fn digest(&self) -> &str {
        &self.digest
    }

    pub fn semantics_version(&self) -> WorkflowSemanticsVersion {
        self.semantics_version
    }

    pub fn entry(&self) -> &str {
        &self.entry
    }

    pub fn files(&self) -> &BTreeMap<String, String> {
        &self.files
    }

    pub fn file(&self, path: &str) -> Option<&str> {
        self.files.get(path).map(String::as_str)
    }
}
