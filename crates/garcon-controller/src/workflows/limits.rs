use garcon_base::domain_error::DomainError;
use garcon_contract::{
    error_codes::ErrorCode,
    workflows::{
        WORKFLOW_MAX_BUNDLE_BYTES as MAX_BUNDLE_BYTES,
        WORKFLOW_MAX_BUNDLE_FILES as MAX_BUNDLE_FILES,
        WORKFLOW_MAX_BUNDLE_PATH_BYTES as MAX_BUNDLE_PATH_BYTES, WorkflowBundle,
    },
};

pub(crate) const MAX_SCENARIO_FIXTURES: usize = 1024;
pub(crate) const MAX_SIMULATED_OPERATIONS: u32 = 1000;

pub(crate) fn check_bundle(bundle: &WorkflowBundle) -> Result<(), DomainError> {
    if bundle.files.len() > MAX_BUNDLE_FILES {
        return Err(too_large(format!(
            "A workflow bundle can contain at most {MAX_BUNDLE_FILES} files."
        )));
    }
    if bundle
        .files
        .keys()
        .chain([&bundle.entry])
        .any(|path| path.len() > MAX_BUNDLE_PATH_BYTES)
    {
        return Err(too_large(format!(
            "A workflow file path can be at most {MAX_BUNDLE_PATH_BYTES} bytes."
        )));
    }
    let bytes = bundle
        .files
        .iter()
        .map(|(path, text)| path.len() + text.len())
        .sum::<usize>();
    if bytes > MAX_BUNDLE_BYTES {
        return Err(too_large(format!(
            "A workflow bundle can be at most {MAX_BUNDLE_BYTES} bytes."
        )));
    }
    Ok(())
}

pub(crate) fn check_scenario_length(fixtures: usize) -> Result<(), DomainError> {
    if fixtures > MAX_SCENARIO_FIXTURES {
        return Err(too_large(format!(
            "A simulation scenario can contain at most {MAX_SCENARIO_FIXTURES} fixtures."
        )));
    }
    Ok(())
}

fn too_large(message: String) -> DomainError {
    DomainError::new(ErrorCode::WORKFLOW_VALIDATION_FAILED, message, 400, false)
}
