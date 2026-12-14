use std::collections::HashSet;

use garcon_contract::{
    garcon_workflow_signal::WORKFLOW_SIGNAL_KEY_MAX_BYTES,
    workflows::{
        WORKFLOW_BRANCH_MEMBER_MAX_BYTES, WORKFLOW_MAX_BUNDLE_BYTES, WORKFLOW_MAX_BUNDLE_FILES,
        WorkflowData, validate_workflow_relative_path,
    },
};
use serde::Serialize;

use super::{
    errors::{FaultResult, invalid, limit_reached},
    limits::{
        MAX_ID_BYTES, MAX_NAME_BYTES, MAX_PAYLOAD_BYTES, MAX_REASON_BYTES, MAX_RUN_JOURNAL_BYTES,
    },
    records::{PinnedBundle, Receipt},
};

pub(crate) fn id(field: &str, value: &str) -> FaultResult<()> {
    if value.is_empty() || value.len() > MAX_ID_BYTES || value.chars().any(char::is_control) {
        return Err(invalid(format!(
            "{field} must be 1 to {MAX_ID_BYTES} bytes without control characters."
        )));
    }
    Ok(())
}

pub(crate) fn branch_segment(value: &str) -> FaultResult<()> {
    const SEQUENCE_DIGITS: usize = u32::MAX.ilog10() as usize + 1;
    const SEGMENT_SEPARATORS: usize = 2;
    const ESCAPED_BYTES_PER_BYTE: usize = "%00".len();
    const MAX_BRANCH_SEGMENT_BYTES: usize = SEQUENCE_DIGITS
        + SEGMENT_SEPARATORS
        + ESCAPED_BYTES_PER_BYTE
            * (WORKFLOW_BRANCH_MEMBER_MAX_BYTES + WORKFLOW_SIGNAL_KEY_MAX_BYTES);

    if value.is_empty()
        || value.len() > MAX_BRANCH_SEGMENT_BYTES
        || value.chars().any(char::is_control)
    {
        return Err(invalid(format!(
            "branchPath must be 1 to {MAX_BRANCH_SEGMENT_BYTES} bytes without control characters."
        )));
    }
    if value.contains('/') {
        return Err(invalid("A branch path segment cannot contain '/'."));
    }
    Ok(())
}

pub(crate) fn name(field: &str, value: &str) -> FaultResult<()> {
    if value.trim().is_empty() || value.len() > MAX_NAME_BYTES {
        return Err(invalid(format!(
            "{field} must be 1 to {MAX_NAME_BYTES} bytes."
        )));
    }
    Ok(())
}

pub(crate) fn reason(value: &str) -> FaultResult<()> {
    if value.len() > MAX_REASON_BYTES {
        return Err(limit_reached(format!(
            "A reason is limited to {MAX_REASON_BYTES} bytes."
        )));
    }
    Ok(())
}

pub(crate) fn receipt(receipt: &Receipt) -> FaultResult<()> {
    id("actor", &receipt.actor)?;
    id("operationId", &receipt.operation_id)?;
    id("intentDigest", &receipt.intent_digest)
}

pub(crate) fn payload(field: &str, value: &impl Serialize) -> FaultResult<String> {
    let text = serde_json::to_string(value)?;
    if text.len() > MAX_PAYLOAD_BYTES {
        return Err(limit_reached(format!(
            "{field} is limited to {MAX_PAYLOAD_BYTES} bytes."
        )));
    }
    Ok(text)
}

pub(crate) fn data(field: &str, value: &WorkflowData) -> FaultResult<String> {
    payload(field, value)
}

pub(crate) fn journal_bytes(total: u64) -> FaultResult<()> {
    if total > MAX_RUN_JOURNAL_BYTES {
        return Err(limit_reached(format!(
            "A run journal is limited to {MAX_RUN_JOURNAL_BYTES} bytes."
        )));
    }
    Ok(())
}

pub(crate) fn bundle(pinned: &PinnedBundle) -> FaultResult<u64> {
    id("bundleDigest", &pinned.digest)?;
    let bundle = &pinned.bundle;
    if bundle.files.is_empty() || bundle.files.len() > WORKFLOW_MAX_BUNDLE_FILES {
        return Err(limit_reached(format!(
            "A bundle holds 1 to {WORKFLOW_MAX_BUNDLE_FILES} files."
        )));
    }
    if !bundle.entry.ends_with(".py") {
        return Err(invalid("The workflow entry must be a .py file."));
    }
    if !bundle.files.contains_key(&bundle.entry) {
        return Err(invalid("The bundle entry file is missing."));
    }
    let mut folded = HashSet::new();
    for path in bundle.files.keys() {
        validate_workflow_relative_path(path)
            .map_err(|reason| invalid(format!("A bundle path {reason}.")))?;
        if !folded.insert(path.to_lowercase()) {
            return Err(invalid(
                "Bundle paths must stay distinct when letter case is ignored.",
            ));
        }
    }
    let size = bundle.byte_len();
    if size > WORKFLOW_MAX_BUNDLE_BYTES {
        return Err(limit_reached(format!(
            "A bundle is limited to {WORKFLOW_MAX_BUNDLE_BYTES} bytes."
        )));
    }
    if bundle.digest() != pinned.digest {
        return Err(invalid("The bundle digest does not match its content."));
    }
    Ok(size as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encoded_branch_segments_have_their_own_bound() {
        let member = "%C3%A9".repeat(WORKFLOW_BRANCH_MEMBER_MAX_BYTES / 2);
        let key = "%C3%A9".repeat(WORKFLOW_SIGNAL_KEY_MAX_BYTES / 2);
        let segment = format!("{}:{member}:{key}", u32::MAX);
        assert!(branch_segment(&segment).is_ok());
        assert!(branch_segment(&format!("{segment}x")).is_err());
        assert!(id("operationId", &segment).is_err());
        for invalid in ["", "1:literal/slash", "1:control\n"] {
            assert!(branch_segment(invalid).is_err());
        }
    }
}
