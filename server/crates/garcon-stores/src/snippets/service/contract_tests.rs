use garcon_contract::snippets::*;
use serde_json::{Value, json};

use super::{validate_definition, validate_expansion_request};

const AT: &str = "2026-01-01T00:00:00.000Z";
const CHAT: &str = "1787471053739199";
const DRAFT: &str = "1787471053739200";

fn snippet(id: &str, short_name: &str) -> Value {
    json!({"id":id,"shortName":short_name,"template":"\nReview {{arguments}}\n",
        "defaultArguments":"","createdAt":AT,"updatedAt":AT})
}

fn request(arguments: Value, context: Value) -> Value {
    json!({"shortName":"review_api","arguments":arguments,"context":context})
}

#[test]
fn compares_names_case_insensitively_with_numeric_segments() {
    let mut names = ["Zulu", "alpha-10", "Alpha-2", "beta"];
    names.sort_by(|a, b| compare_snippet_short_names(a, b));
    assert_eq!(names, ["Alpha-2", "alpha-10", "beta", "Zulu"]);
}

#[test]
fn preserves_template_and_default_argument_whitespace_without_normalization() {
    let definition = json!({"shortName":"review_api-2","template":"\nReview {{arguments}}\n",
        "defaultArguments":"\n staged changes \n"});
    assert_eq!(
        serde_json::to_value(validate_definition(&definition).unwrap()).unwrap(),
        definition
    );
    for short_name in ["Review", " review", "review me", "_review", "review.", ""] {
        let value = json!({"shortName":short_name,"template":"text","defaultArguments":""});
        assert!(normalize_snippet_definition_input(&value).is_none());
    }
    // Only own JSON fields cross the boundary.
    assert!(
        normalize_snippet_definition_input(&json!({"template":"text","defaultArguments":""}))
            .is_none()
    );
}

#[test]
fn requires_a_bounded_default_and_an_active_arguments_token_for_nonempty_values() {
    for count in [0, SNIPPET_ARGUMENTS_MAX_LENGTH] {
        let value = json!({"shortName":"review","template":"Review {{arguments}}","defaultArguments":"x".repeat(count)});
        assert_eq!(
            validate_definition(&value).unwrap().default_arguments.len(),
            count
        );
    }
    let valid = json!({"shortName":"review","template":"Review {{arguments}}","defaultArguments":"changes"});
    let mut missing = valid.clone();
    missing.as_object_mut().unwrap().remove("defaultArguments");
    let mut invalid = vec![missing];
    for default in [
        Value::Null,
        json!(1),
        json!([]),
        json!({}),
        json!("x".repeat(SNIPPET_ARGUMENTS_MAX_LENGTH + 1)),
    ] {
        let mut definition = valid.clone();
        definition["defaultArguments"] = default;
        invalid.push(definition);
    }
    for template in [
        "Review",
        "Review \\{{arguments}}",
        "Review {{ arguments }}",
        "Review {{Arguments}}",
    ] {
        let mut definition = valid.clone();
        definition["template"] = json!(template);
        invalid.push(definition);
    }
    for value in invalid {
        assert!(normalize_snippet_definition_input(&value).is_none());
        let error = validate_definition(&value).unwrap_err();
        assert_eq!(
            (error.code, error.status),
            (SnippetErrorCode::VALIDATION_FAILED, 400)
        );
    }
}

#[test]
fn rejects_duplicate_ids_duplicate_names_and_malformed_revisions() {
    let original = snippet("snippet-a", "review_api");
    let mut no_default = original.clone();
    no_default
        .as_object_mut()
        .unwrap()
        .remove("defaultArguments");
    for snapshot in [
        json!({"revision":-1,"snippets":[]}),
        json!({"revision":1,"snippets":[original,snippet("snippet-b","review_api")]}),
        json!({"revision":1,"snippets":[no_default]}),
        json!({"revision":1,"snippets":[original,snippet("snippet-a","other")]}),
    ] {
        assert!(normalize_snippets_snapshot(&snapshot).is_none());
    }
}

#[test]
fn normalizes_snapshots_into_canonical_name_order() {
    let parsed = normalize_snippets_snapshot(&json!({"revision":1,"snippets":[
        snippet("snippet-10","item-10"),snippet("snippet-2","item-2"),snippet("snippet-a","alpha")
    ]}))
    .unwrap();
    let names: Vec<_> = parsed
        .snippets
        .iter()
        .map(|s| s.definition.short_name.as_str())
        .collect();
    assert_eq!(names, ["alpha", "item-2", "item-10"]);
}

#[test]
fn normalizes_default_and_explicit_argument_variants() {
    for value in [
        json!({"type":"default"}),
        json!({"type":"default","value":"ignored"}),
    ] {
        assert_eq!(
            normalize_snippet_arguments_input(&value),
            Some(SnippetArgumentsInput::Default)
        );
    }
    assert_eq!(
        normalize_snippet_arguments_input(&json!({"type":"value","value":" first\nsecond "})),
        Some(SnippetArgumentsInput::Value {
            value: " first\nsecond ".into()
        })
    );
    for value in [
        json!(""),
        Value::Null,
        json!({"type":"value"}),
        json!({"type":"value","value":1}),
        json!({"type":"unknown","value":""}),
        json!({"type":"value","value":"x".repeat(SNIPPET_ARGUMENTS_MAX_LENGTH + 1)}),
    ] {
        assert!(normalize_snippet_arguments_input(&value).is_none());
    }
}

#[test]
fn preserves_raw_explicit_arguments_and_accepts_only_explicit_expansion_contexts() {
    let registered = json!({"type":"chat","chatId":CHAT});
    let prospective = json!({"type":"new-chat","chatId":DRAFT,"projectPath":" /repo "});
    let explicit = json!({"type":"value","value":"first  line\nsecond"});
    let accepted = validate_expansion_request(&request(
        explicit.clone(),
        json!({"type":"chat","chatId":CHAT,"projectPath":"/ignored"}),
    ))
    .unwrap();
    assert_eq!(
        serde_json::to_value(accepted).unwrap(),
        request(explicit, registered)
    );
    let default = json!({"type":"default"});
    let accepted =
        validate_expansion_request(&request(default.clone(), prospective.clone())).unwrap();
    assert_eq!(
        serde_json::to_value(accepted).unwrap(),
        request(default, prospective.clone())
    );

    let mut invalid = [
        json!({"type":"project","projectPath":"/repo"}),
        json!({"type":"unknown","chatId":DRAFT,"projectPath":"/repo"}),
        json!({"type":"chat","chatId":"123"}),
        json!({"type":"chat"}),
        json!({"type":"new-chat","chatId":"123","projectPath":"/repo"}),
        json!({"type":"new-chat","chatId":DRAFT,"projectPath":" "}),
        json!({"type":"new-chat","chatId":DRAFT}),
    ]
    .into_iter()
    .map(|context| request(json!({"type":"value","value":""}), context))
    .collect::<Vec<_>>();
    for arguments in [
        json!(""),
        json!({"type":"value","value":"x".repeat(SNIPPET_ARGUMENTS_MAX_LENGTH + 1)}),
    ] {
        invalid.push(request(arguments, prospective.clone()));
    }
    for input in invalid {
        assert!(normalize_expand_snippet_request(&input).is_none());
        let error = validate_expansion_request(&input).unwrap_err();
        assert_eq!(
            (error.code, error.status),
            (SnippetErrorCode::VALIDATION_FAILED, 400)
        );
    }
}

#[test]
fn detects_only_active_exact_argument_markers() {
    assert!(snippet_template_uses_arguments("Review {{arguments}}"));
    assert!(snippet_template_uses_arguments(
        "{{project_path}}/{{arguments}}"
    ));
    assert!(!snippet_template_uses_arguments("Review \\{{arguments}}"));
    assert!(!snippet_template_uses_arguments(
        "{{ arguments }} {{Arguments}}"
    ));
}

#[test]
fn captures_ordered_active_and_escaped_template_token_signatures() {
    let template = "{{arguments}} \\{{project_path}} {{arguments}} {{chat_id}}";
    assert_eq!(
        snippet_template_token_signature(template),
        [
            "active:arguments",
            "escaped:project_path",
            "active:arguments",
            "active:chat_id"
        ]
    );
    assert!(has_same_snippet_template_token_signature(
        template,
        &format!("Prefix {template} suffix")
    ));
    assert!(!has_same_snippet_template_token_signature(
        template,
        "{{arguments}} {{project_path}} {{arguments}} {{chat_id}}"
    ));
    assert!(!has_same_snippet_template_token_signature(
        template,
        "{{arguments}} \\{{project_path}} {{chat_id}} {{arguments}}"
    ));
}

#[test]
fn validates_expansion_response_identity_and_output_shape() {
    let value = json!({"success":true,"source":"snippet","sourceId":"snippet-a","sourceUpdatedAt":AT,
        "shortName":"review_api","contextProjectPath":" /repo ","contextExecutorId":"local","expandedText":"Review the API"});
    for source in ["snippet", "preamble"] {
        let mut candidate = value.clone();
        candidate["source"] = json!(source);
        assert_eq!(
            serde_json::to_value(normalize_expand_snippet_response(&candidate).unwrap()).unwrap(),
            candidate
        );
    }
    for field in ["source", "sourceUpdatedAt", "contextProjectPath"] {
        let mut candidate = value.clone();
        candidate.as_object_mut().unwrap().remove(field);
        assert!(normalize_expand_snippet_response(&candidate).is_none());
    }
    for (field, invalid) in [
        ("source", json!("other")),
        ("sourceUpdatedAt", json!("not-a-date")),
        ("sourceId", json!("")),
        (
            "expandedText",
            json!("x".repeat(SNIPPET_EXPANDED_MAX_LENGTH + 1)),
        ),
    ] {
        let mut candidate = value.clone();
        candidate[field] = invalid;
        assert!(normalize_expand_snippet_response(&candidate).is_none());
    }
}
