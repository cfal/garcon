use std::sync::LazyLock;

use garcon_js::OptionalNullable;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::chat_id::ChatId;
use crate::executors::ExecutorId;
use crate::template_tokens::{
    RUNTIME_TEMPLATE_VARIABLES, TemplateTokenMatch, match_template_tokens,
};

pub const SNIPPET_TEMPLATE_MAX_LENGTH: usize = 32_000;
pub const SNIPPET_ARGUMENTS_MAX_LENGTH: usize = 32_000;
pub const SNIPPET_EXPANDED_MAX_LENGTH: usize = 64_000;

pub(crate) static SNIPPET_SHORT_NAME_PATTERN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[a-z0-9][a-z0-9_-]{0,63}$").expect("snippet alias pattern"));

pub(crate) const SNIPPET_TEMPLATE_VARIABLES: &[&str] = &[
    "arguments",
    "project_path",
    RUNTIME_TEMPLATE_VARIABLES[0],
    RUNTIME_TEMPLATE_VARIABLES[1],
    RUNTIME_TEMPLATE_VARIABLES[2],
];

pub(crate) type SnippetTemplateTokenMatch<'a> = TemplateTokenMatch<'a>;

pub fn match_snippet_template_tokens(
    template: &str,
) -> impl Iterator<Item = SnippetTemplateTokenMatch<'_>> {
    match_template_tokens(template, SNIPPET_TEMPLATE_VARIABLES)
}

pub fn snippet_template_token_signature(template: &str) -> Vec<String> {
    match_snippet_template_tokens(template)
        .map(|token| {
            format!(
                "{}:{}",
                if token.escaped { "escaped" } else { "active" },
                token.variable
            )
        })
        .collect()
}

pub fn has_same_snippet_template_token_signature(first: &str, second: &str) -> bool {
    snippet_template_token_signature(first) == snippet_template_token_signature(second)
}

fn snippet_template_uses_variable(template: &str, variable: &str) -> bool {
    match_snippet_template_tokens(template)
        .any(|token| !token.escaped && token.variable == variable)
}

pub fn snippet_template_uses_arguments(template: &str) -> bool {
    snippet_template_uses_variable(template, "arguments")
}

pub fn snippet_template_uses_project_path(template: &str) -> bool {
    snippet_template_uses_variable(template, "project_path")
}

pub fn snippet_template_uses_chat_id(template: &str) -> bool {
    snippet_template_uses_variable(template, "chat_id")
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
pub enum ScheduledSnippetExpansionTarget {
    Chat {
        chat_id: ChatId,
    },
    NewChat {
        project_path: String,
        #[serde(default, skip_serializing_if = "OptionalNullable::is_absent")]
        executor_id: OptionalNullable<ExecutorId>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum SnippetArgumentsInput {
    Default,
    Value { value: String },
}

pub(crate) fn valid_alias(name: &str) -> bool {
    SNIPPET_SHORT_NAME_PATTERN.is_match(name)
        && !crate::garcon_command_results::is_command_uuid(name)
}

pub fn is_snippet_short_name(value: &Value) -> bool {
    value.as_str().is_some_and(valid_alias)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn detects_an_unescaped_project_path_token() {
        assert!(snippet_template_uses_project_path(
            "Review in {{project_path}}"
        ));
        assert!(snippet_template_uses_project_path("{{project_path}}"));
    }

    #[test]
    fn ignores_templates_without_the_token() {
        for template in ["Review {{arguments}}", "No tokens here", ""] {
            assert!(!snippet_template_uses_project_path(template));
        }
    }

    #[test]
    fn ignores_escaped_tokens() {
        assert!(!snippet_template_uses_project_path(
            r"Keep \{{project_path}} literal"
        ));
        assert!(snippet_template_uses_project_path(
            r"\{{project_path}} and {{project_path}}"
        ));
    }

    #[test]
    fn detects_only_unescaped_chat_id_tokens() {
        assert!(snippet_template_uses_chat_id("Send from {{chat_id}}"));
        assert!(!snippet_template_uses_chat_id(r"Keep \{{chat_id}} literal"));
        assert!(!snippet_template_uses_chat_id("Review {{arguments}}"));
    }

    #[test]
    fn captures_ordered_active_and_escaped_template_token_signatures() {
        assert_eq!(
            snippet_template_token_signature("{{chat_id}} \\{{arguments}} {{current_date_local}}"),
            [
                "active:chat_id",
                "escaped:arguments",
                "active:current_date_local"
            ]
        );
        assert!(has_same_snippet_template_token_signature(
            "{{current_date}}",
            "date: {{current_date}}"
        ));
        assert!(!has_same_snippet_template_token_signature(
            "{{current_date}}",
            "\\{{current_date}}"
        ));
    }
}
