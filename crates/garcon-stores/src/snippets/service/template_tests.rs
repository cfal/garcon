use garcon_contract::{
    scheduled_prompts::render_scheduled_prompt,
    snippets::SNIPPET_EXPANDED_MAX_LENGTH,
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
fn expands_all_exact_markers_and_preserves_multiline_arguments() {
    let context = RuntimeTemplateValues {
        chat_id: "chat-a",
        ..TEMPLATE_VALIDATION_VALUES
    };
    assert_eq!(
        expand(
            "Chat {{chat_id}}: review {{arguments}} in {{project_path}}",
            "API\ncontracts",
            "/repo",
            &context
        )
        .unwrap(),
        "Chat chat-a: review API\ncontracts in /repo"
    );
}

#[test]
fn keeps_escaped_spaced_and_unknown_markers_literal() {
    assert_eq!(
        expand(
            r"\{{arguments}} \{{chat_id}} {{ arguments }} {{unknown}}",
            "ignored",
            "/repo",
            &TEMPLATE_VALIDATION_VALUES
        )
        .unwrap(),
        "{{arguments}} {{chat_id}} {{ arguments }} {{unknown}}"
    );
}

#[test]
fn is_single_pass_for_marker_shaped_replacement_values() {
    assert_eq!(
        expand(
            "{{arguments}}",
            "{{project_path}}",
            "/repo",
            &TEMPLATE_VALIDATION_VALUES
        )
        .unwrap(),
        "{{project_path}}"
    );
}

#[test]
fn rejects_output_beyond_the_configured_bound_before_joining_it() {
    let arguments = "x".repeat(SNIPPET_EXPANDED_MAX_LENGTH / 2);
    let error = expand(
        "{{arguments}}{{arguments}}{{arguments}}",
        &arguments,
        "/repo",
        &TEMPLATE_VALIDATION_VALUES,
    )
    .unwrap_err();
    assert!(error.to_string().contains("Expanded snippet exceeds"));
    assert!(matches!(error, SnippetTemplateError::ExpansionTooLong(_)));
}

#[test]
fn rejects_joins_that_create_or_escape_s() {
    for variable in RUNTIME_TEMPLATE_VARIABLES {
        let token = format!("{{{{{variable}}}}}");
        for (template, arguments, path) in [
            (
                ["{{arguments}}", &token].concat(),
                "report\\",
                "/repo".to_owned(),
            ),
            (["{{project_path}}", &token].concat(), "", "C:\\".into()),
            (
                "{{arguments}}{{project_path}}".into(),
                "{{",
                [*variable, "}}"].concat(),
            ),
            ("{{{{arguments}}}}".into(), *variable, "/repo".into()),
            (
                ["{{", variable, "{{arguments}}", "}}"].concat(),
                "",
                "/repo".into(),
            ),
            (
                ["{{arguments}}", variable, "}}"].concat(),
                "{{",
                "/repo".into(),
            ),
        ] {
            let error = expand_scheduled_snippet_template(&template, arguments, &path).unwrap_err();
            assert!(
                error.to_string().contains("Add a separator"),
                "{template}: {error}"
            );
        }
        for separator in [" ", "\\"] {
            let template = ["{{arguments}}", separator, &token].concat();
            let scheduled =
                expand_scheduled_snippet_template(&template, "report\\", "/repo").unwrap();
            assert_eq!(
                render_scheduled_prompt(&scheduled, &TEMPLATE_VALIDATION_VALUES).unwrap(),
                expand(&template, "report\\", "/repo", &TEMPLATE_VALIDATION_VALUES).unwrap()
            );
        }
    }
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

#[test]
fn expands_arguments_and_paths_now_and_defers_active_and_escaped_chat_tokens_until_each_run() {
    let scheduled = expand_scheduled_snippet_template(
        r"Review {{arguments}} in {{project_path}} for {{chat_id}}; literal \{{chat_id}}",
        "API\ncontracts",
        "/repo",
    )
    .unwrap();
    assert_eq!(
        scheduled,
        "Review API\ncontracts in /repo for {{chat_id}}; literal \\{{chat_id}}"
    );
    for chat_id in ["1787471053739199", "1787471053739200"] {
        let context = RuntimeTemplateValues {
            chat_id,
            ..TEMPLATE_VALIDATION_VALUES
        };
        assert_eq!(
            render_scheduled_prompt(&scheduled, &context).unwrap(),
            format!("Review API\ncontracts in /repo for {chat_id}; literal {{{{chat_id}}}}")
        );
    }
}

#[test]
fn keeps_chat_shaped_replacement_values_literal_across_both_expansion_phases() {
    let scheduled = expand_scheduled_snippet_template(
        "{{arguments}} / {{project_path}} / {{chat_id}}",
        r"{{chat_id}} and \{{chat_id}}",
        "/repo/{{chat_id}}",
    )
    .unwrap();
    let context = RuntimeTemplateValues {
        chat_id: "1787471053739199",
        ..TEMPLATE_VALIDATION_VALUES
    };
    assert_eq!(
        render_scheduled_prompt(&scheduled, &context).unwrap(),
        r"{{chat_id}} and \{{chat_id}} / /repo/{{chat_id}} / 1787471053739199"
    );
}

#[test]
fn preserves_i_argument_and_path_backslashes_across_both_phases() {
    let chat_id = "1787471053739199";
    let context = RuntimeTemplateValues {
        chat_id,
        ..TEMPLATE_VALIDATION_VALUES
    };
    for count in 0..=3 {
        let literal = format!("{}{{{{chat_id}}}}", "\\".repeat(count));
        let path = format!("/repo/{literal}");
        let scheduled = expand_scheduled_snippet_template(
            "{{arguments}} / {{project_path}} / {{chat_id}}",
            &literal,
            &path,
        )
        .unwrap();
        assert_eq!(
            render_scheduled_prompt(&scheduled, &context).unwrap(),
            format!("{literal} / {path} / {chat_id}")
        );
    }
}

fn assert_domain(error: SnippetTemplateError, code: SnippetErrorCode) {
    let error: Box<dyn std::error::Error> = template_error(error).into();
    let error = error.downcast_ref::<SnippetDomainError>().unwrap();
    assert_eq!((error.code, error.status), (code, 422));
}

#[test]
fn maps_expansion_length_bounds_to_snippet_domain_error_422() {
    let arguments = "x".repeat(SNIPPET_EXPANDED_MAX_LENGTH);
    let template = "{{arguments}}{{arguments}}";
    for result in [
        expand(template, &arguments, "/repo", &TEMPLATE_VALIDATION_VALUES),
        expand_scheduled_snippet_template(template, &arguments, "/repo"),
    ] {
        assert_domain(result.unwrap_err(), SnippetErrorCode::EXPANSION_TOO_LONG);
    }
}

#[test]
fn maps_scheduled_boundary_violations_to_snippet_domain_error_422() {
    let error = expand_scheduled_snippet_template("{{arguments}}{{chat_id}}", "report\\", "/repo")
        .unwrap_err();
    assert_domain(error, SnippetErrorCode::VALIDATION_FAILED);
}
