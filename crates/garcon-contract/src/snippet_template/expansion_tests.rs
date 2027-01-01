use crate::{
    scheduled_prompts::render_scheduled_prompt,
    template_tokens::{
        RUNTIME_TEMPLATE_VARIABLES, RuntimeTemplateValues, TEMPLATE_VALIDATION_VALUES,
    },
};

use super::*;

fn expand(
    template: &str,
    arguments: &str,
    path: &str,
    context: &RuntimeTemplateValues<&str>,
) -> core::result::Result<String, SnippetTemplateError> {
    expand_snippet_template(
        template,
        &SnippetTemplateValues {
            arguments,
            project_path: path,
            context,
        },
    )
}

#[test]
fn defers_both_dates_including_escapes_until_each_occurrence() {
    let template = r"{{current_date}} {{current_date_local}} \{{current_date}} \{{current_date_local}} {{current_time}}";
    let scheduled = expand_scheduled_snippet_template(template, "", "/repo").unwrap();
    assert_eq!(scheduled, template);
    for date in ["2030-01-01", "2030-01-02"] {
        let context = RuntimeTemplateValues {
            current_date: date,
            current_date_local: "2029-12-31",
            ..TEMPLATE_VALIDATION_VALUES
        };
        let rendered = render_scheduled_prompt(&scheduled, &context).unwrap();
        assert_eq!(
            rendered,
            format!(
                "{date} 2029-12-31 {{{{current_date}}}} {{{{current_date_local}}}} {{{{current_time}}}}"
            )
        );
        assert_eq!(expand(template, "", "/repo", &context).unwrap(), rendered);
    }
}

#[test]
fn preserves_all_runtime_shaped_replacements_with_i_backslashes() {
    for count in 0..=3 {
        let literal = RUNTIME_TEMPLATE_VARIABLES
            .iter()
            .map(|variable| format!("{}{{{{{variable}}}}}", "\\".repeat(count)))
            .collect::<Vec<_>>()
            .join(" / ");
        let path = format!("/repo/{literal}");
        let template = "{{arguments}} in {{project_path}}";
        let scheduled = expand_scheduled_snippet_template(template, &literal, &path).unwrap();
        let rendered = render_scheduled_prompt(&scheduled, &TEMPLATE_VALIDATION_VALUES).unwrap();
        assert_eq!(rendered, format!("{literal} in {path}"));
        assert_eq!(
            expand(template, &literal, &path, &TEMPLATE_VALIDATION_VALUES).unwrap(),
            rendered
        );
    }
}
