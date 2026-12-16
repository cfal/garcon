use super::{Result, errors::PreambleDomainError};
use garcon_contract::{
    preambles::{
        PREAMBLE_CONTENT_MAX_LENGTH, PREAMBLE_FILE_CONTEXT_SEPARATOR, PreambleDefinition,
        PreambleErrorCode, render_preamble_content,
    },
    script_library::{Library, LibraryGroup, parse_library},
    template_tokens::TEMPLATE_VALIDATION_VALUES,
};
use garcon_js::utf16;

fn invalid(message: impl Into<String>) -> PreambleDomainError {
    PreambleDomainError::new(PreambleErrorCode::VALIDATION_FAILED, message, 400)
}

pub(super) fn guidance(group: &LibraryGroup) -> String {
    if group.signatures.is_empty() {
        return group.guidance.clone();
    }
    let functions = format!(
        "Call these Python functions in one <garcon-script> block per message, with <garcon-script> and </garcon-script> on separate lines:\n{}",
        group.signatures.join("\n")
    );
    if group.guidance.is_empty() {
        functions
    } else {
        format!("{}\n\n{functions}", group.guidance)
    }
}

pub fn preview_library(source: &str) -> Result<Library> {
    let parsed = parse_library(source).map_err(invalid)?;
    validate_guidance(&parsed)?;
    Ok(parsed)
}

fn validate_guidance(parsed: &Library) -> Result<()> {
    for group in parsed.groups.values() {
        let content = guidance(group);
        if utf16::len(&content) > PREAMBLE_CONTENT_MAX_LENGTH
            || content.contains(PREAMBLE_FILE_CONTEXT_SEPARATOR)
        {
            return Err(invalid("Invalid script preamble guidance").into());
        }
        render_preamble_content(&content, &TEMPLATE_VALIDATION_VALUES)
            .map_err(|e| invalid(e.to_string()))?;
    }
    Ok(())
}

pub(super) fn validate_definition(definition: &PreambleDefinition) -> Result<()> {
    if let Some(source) = &definition.script {
        if !definition.content.is_empty() || definition.snippet_short_name.is_some() {
            return Err(invalid(
                "Script preambles cannot have text content or snippet short names",
            )
            .into());
        }
        validate_guidance(source.library())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn previews_are_independent_and_validate_all_guidance() {
        let source = "preamble(name='Preview', groups={'default': {'guidance': 'Hello'}})";
        let mut preview = preview_library(source).unwrap();
        let next = preview_library(source).unwrap();
        assert_eq!(preview, next);
        preview.groups.clear();
        assert_eq!(next.groups["default"].guidance, "Hello");
        let oversized = source.replace("Hello", &"x".repeat(PREAMBLE_CONTENT_MAX_LENGTH + 1));
        assert!(preview_library(&oversized).is_err());
    }
}
