use garcon_cases::{CaseError, text, unknown};
use garcon_contract::snippets::*;
use serde_json::json;

use crate::helpers::recorded_cases;

#[test]
fn snippets_cases_match() {
    recorded_cases(
        concat!(env!("CARGO_MANIFEST_DIR"), "/tests/cases/common/snippets"),
        "contract/snippets.ts",
        |function, args| {
            let string_arg = |index| {
                text(function, args.get(index))?.ok_or_else(|| CaseError::unhandled(function))
            };
            let value = unknown(function, args.first())?;
            match function {
                "hasSameSnippetTemplateTokenSignature" => Ok(json!(
                    has_same_snippet_template_token_signature(string_arg(0)?, string_arg(1)?)
                )),
                "isSnippetShortName" => Ok(json!(is_snippet_short_name(&value))),
                "snippetTemplateTokenSignature" => {
                    Ok(json!(snippet_template_token_signature(string_arg(0)?)))
                }
                "snippetTemplateUsesArguments" => {
                    Ok(json!(snippet_template_uses_arguments(string_arg(0)?)))
                }
                _ => Err(CaseError::unhandled(function)),
            }
        },
    );
}
