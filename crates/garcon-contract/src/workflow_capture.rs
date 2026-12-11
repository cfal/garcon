use std::collections::BTreeSet;
use std::fmt;

use serde::{Deserialize, Deserializer, Serialize, de};
use serde_json::Value;

use crate::executors::{ExecutorId, is_executor_id};
use crate::file_contracts::{CanonicalFileIdentity, FileRevision, is_file_revision};
use crate::workflows::{
    WORKFLOW_MAX_BUNDLE_BYTES, WORKFLOW_MAX_BUNDLE_FILES, WORKFLOW_MAX_BUNDLE_PATH_BYTES,
    WorkflowBundle,
};
use garcon_js::utf16;

const MAX_PROJECT_PATH_UNITS: usize = 4096;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkflowCaptureRequest {
    pub executor_id: ExecutorId,
    pub project_path: String,
    pub entry: String,
    #[serde(deserialize_with = "bounded_files")]
    pub files: Vec<WorkflowCaptureFile>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkflowCaptureFile {
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_revision: Option<FileRevision>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub buffer: Option<WorkflowCaptureBuffer>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkflowCaptureBuffer {
    pub identity: CanonicalFileIdentity,
    pub content: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum WorkflowCaptureOrigin {
    File,
    Buffer,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkflowCapturedFile {
    pub path: String,
    pub revision: FileRevision,
    pub origin: WorkflowCaptureOrigin,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkflowCaptureResponse {
    pub executor_id: ExecutorId,
    pub root_path: String,
    pub bundle: WorkflowBundle,
    pub files: Vec<WorkflowCapturedFile>,
}

fn bounded_files<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<WorkflowCaptureFile>, D::Error> {
    struct Files;

    impl<'de> de::Visitor<'de> for Files {
        type Value = Vec<WorkflowCaptureFile>;

        fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
            write!(
                f,
                "at most {WORKFLOW_MAX_BUNDLE_FILES} workflow source files"
            )
        }

        fn visit_seq<A: de::SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
            let mut files = Vec::new();
            while let Some(file) = seq.next_element()? {
                if files.len() == WORKFLOW_MAX_BUNDLE_FILES {
                    return Err(de::Error::custom(format!(
                        "a workflow bundle may contain at most {WORKFLOW_MAX_BUNDLE_FILES} files"
                    )));
                }
                files.push(file);
            }
            Ok(files)
        }
    }

    d.deserialize_seq(Files)
}

pub fn is_workflow_capture_path(path: &str) -> bool {
    !path.is_empty()
        && path.len() <= WORKFLOW_MAX_BUNDLE_PATH_BYTES
        && path.split('/').all(|segment| {
            !segment.is_empty()
                && segment != "."
                && segment != ".."
                && !segment
                    .chars()
                    .any(|c| c == '\\' || c == ':' || c.is_control())
        })
}

fn is_path_input(path: &str) -> bool {
    !path.is_empty() && !path.contains('\0') && utf16::len(path) <= MAX_PROJECT_PATH_UNITS
}

impl WorkflowCaptureRequest {
    pub fn problem(&self) -> Option<String> {
        if !is_executor_id(&Value::String(self.executor_id.clone())) {
            return Some("executorId must name a configured executor".into());
        }
        if !is_path_input(&self.project_path) {
            return Some("projectPath is invalid".into());
        }
        if self.files.is_empty() {
            return Some("At least one workflow source file is required".into());
        }
        let mut paths = BTreeSet::new();
        let mut buffered = 0usize;
        for file in &self.files {
            if !is_workflow_capture_path(&file.path) {
                return Some(format!(
                    "{:?} is not a normalized relative path of at most {WORKFLOW_MAX_BUNDLE_PATH_BYTES} bytes",
                    file.path
                ));
            }
            if !paths.insert(file.path.as_str()) {
                return Some(format!("{:?} is listed more than once", file.path));
            }
            if let Some(revision) = &file.expected_revision
                && !is_file_revision(&Value::String(revision.clone()))
            {
                return Some(format!("{:?} has an invalid expectedRevision", file.path));
            }
            if let Some(buffer) = &file.buffer {
                if file.expected_revision.is_none() {
                    return Some(format!(
                        "{:?} supplies unsaved content without the revision it was edited from",
                        file.path
                    ));
                }
                let identity = &buffer.identity;
                if identity.executor_id != self.executor_id
                    || !is_path_input(&identity.canonical_file_root_path)
                    || !is_path_input(&identity.normalized_relative_path)
                {
                    return Some(format!(
                        "{:?} supplies unsaved content for another document",
                        file.path
                    ));
                }
                buffered = buffered.saturating_add(buffer.content.len());
                if buffered > WORKFLOW_MAX_BUNDLE_BYTES {
                    return Some(format!(
                        "Unsaved workflow sources exceed {WORKFLOW_MAX_BUNDLE_BYTES} bytes"
                    ));
                }
            }
        }
        if !paths.contains(self.entry.as_str()) {
            return Some("The entry file must be listed in files".into());
        }
        None
    }
}

#[cfg(test)]
mod tests;
