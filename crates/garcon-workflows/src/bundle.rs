use std::collections::{BTreeMap, BTreeSet};

use garcon_contract::workflows::{
    WORKFLOW_MAX_BUNDLE_PATH_BYTES, WorkflowBundle, WorkflowDiagnostic,
};
use serde_json::{Map, Value};

use crate::canonical::{digest_of, sha256};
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
        let digest = bundle_digest(source);
        let mut diagnostics = Vec::new();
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
        let total: usize = source
            .files
            .iter()
            .map(|(path, text)| path.len() + text.len())
            .sum();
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
            if let Err(reason) = check_path(path) {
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
    let files: Map<String, Value> = source
        .files
        .iter()
        .map(|(path, text)| (path.clone(), Value::String(sha256(text.as_bytes()))))
        .collect();
    let mut manifest = Map::new();
    manifest.insert("entry".to_owned(), Value::String(source.entry.clone()));
    manifest.insert("files".to_owned(), Value::Object(files));
    digest_of(&Value::Object(manifest))
}

fn check_path(path: &str) -> Result<(), &'static str> {
    if path.is_empty() {
        return Err("is empty");
    }
    if path.len() > WORKFLOW_MAX_BUNDLE_PATH_BYTES {
        return Err("is too long");
    }
    if path
        .chars()
        .any(|character| character.is_control() || matches!(character, '\\' | ':'))
    {
        return Err("contains a backslash, colon or control character");
    }
    for segment in path.split('/') {
        if segment.is_empty() {
            return Err("must be relative, with no empty segments");
        }
        if segment == "." || segment == ".." {
            return Err("must not contain . or .. segments");
        }
    }
    Ok(())
}
