use std::collections::{BTreeMap, BTreeSet};

use garcon_contract::workflows::{
    WorkflowBundle, WorkflowDiagnostic, validate_workflow_relative_path,
};

use crate::diagnostics::{DiagnosticCode, error};
use crate::limits::Limits;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bundle {
    entry: String,
    files: BTreeMap<String, String>,
    digest: String,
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
        if !source.semantics_version.is_v1() {
            diagnostics.push(error(
                DiagnosticCode::UnsupportedSemantics,
                "This controller does not support the bundle's workflow semantics.",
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
        } else if !source.entry.ends_with(".lua") {
            diagnostics.push(error(
                DiagnosticCode::BundleEntryNotLua,
                format!("The entry file {:?} must be a .lua file.", source.entry),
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
            entry: source.entry.clone(),
            files: source.files.clone(),
            digest,
        })
    }

    pub fn capture_pinned(
        source: &WorkflowBundle,
        limits: &Limits,
        pinned_digest: &str,
    ) -> Result<Bundle, BundleRejected> {
        let bundle = Bundle::capture(source, limits)?;
        if bundle.digest != pinned_digest {
            return Err(BundleRejected {
                digest: bundle.digest,
                diagnostics: vec![error(
                    DiagnosticCode::BundleDigestMismatch,
                    "The bundle bytes do not match the digest pinned by the run.",
                    None,
                )],
            });
        }
        Ok(bundle)
    }

    pub fn digest(&self) -> &str {
        &self.digest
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

pub fn bundle_digest(source: &WorkflowBundle) -> String {
    source.digest()
}
