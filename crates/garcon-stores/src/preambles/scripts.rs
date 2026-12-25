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
        "To call these Python functions, end your response with one unfenced <garcon-script> block (tags on own lines, no tool call after):\n{}",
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
        if let Ok(library) = source.library() {
            validate_guidance(library)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::{
        catalog_budget::composition_violation,
        matching::NewChatPreambleContext,
        selection::{
            default_ordered_preamble_ids, resolve_preamble_selection, validate_script_selection,
        },
        store::PreambleStore,
    };
    use super::*;
    use garcon_contract::{
        preamble_prefix::render_preamble_prefix,
        preambles::{ChatPreambleSelection, PREAMBLE_COMBINED_MAX_LENGTH},
    };
    use serde_json::json;
    use tokio::{fs, task::LocalSet};

    const OLD_HEADER: &str = "Call these Python functions in one <garcon-script> block per message, with <garcon-script> and </garcon-script> on separate lines:";

    fn library_source(title: &str, guidance_body: &str) -> String {
        format!(
            "preamble(name='{title}', groups={{'default': {{'guidance': '{guidance_body}', 'exports': [report]}}}})\ndef report(body):\n    return reply_parent(body=body)\n"
        )
    }

    fn old_group_rendering(group: &LibraryGroup) -> String {
        format!(
            "{}\n\n{OLD_HEADER}\n{}",
            group.guidance,
            group.signatures.join("\n")
        )
    }

    fn catalog_entry(id: &str, title: &str, enabled: bool, source: &str) -> serde_json::Value {
        json!({
            "id": id,
            "enabled": enabled,
            "title": title,
            "content": "",
            "script": source,
            "scope": {"type": "global"},
            "agentIds": [],
            "tagFilter": {"mode": "any", "tags": []},
            "createdAt": "2026-09-15T00:00:00.000Z",
            "updatedAt": "2026-09-15T00:00:00.000Z",
        })
    }

    async fn write_catalog(root: &std::path::Path, preambles: Vec<serde_json::Value>) {
        let bytes = serde_json::to_vec_pretty(&json!({
            "version": 2,
            "revision": 1,
            "preambles": preambles,
            "retiredPreambleIds": [],
        }))
        .unwrap();
        fs::write(root.join("preambles.json"), bytes).await.unwrap();
    }

    #[test]
    fn group_guidance_uses_the_compact_trailing_block_header() {
        let source = "preamble(name='Team', groups={'default': {'guidance': 'Review.', 'exports': [report]}, 'text_only': {'guidance': 'Text only.'}})\ndef report(body):\n    return reply_parent(body=body)\n";
        let library = parse_library(source).unwrap();
        assert_eq!(
            guidance(&library.groups["default"]),
            "Review.\n\nTo call these Python functions, end your response with one unfenced <garcon-script> block (tags on own lines, no tool call after):\nreport(body)"
        );
        assert!(
            utf16::len(&old_group_rendering(&library.groups["default"]))
                >= utf16::len(&guidance(&library.groups["default"]))
        );
        assert_eq!(guidance(&library.groups["text_only"]), "Text only.");
    }

    #[tokio::test]
    async fn a_catalog_with_a_group_at_the_limit_under_the_old_header_still_opens() {
        LocalSet::new()
            .run_until(async {
                let suffix = format!("\n\n{OLD_HEADER}\nreport(body)");
                let padding = PREAMBLE_CONTENT_MAX_LENGTH - utf16::len(&suffix);
                let source = library_source("Boundary", &"x".repeat(padding));
                let library = parse_library(&source).unwrap();
                let group = &library.groups["default"];
                assert_eq!(
                    utf16::len(&old_group_rendering(group)),
                    PREAMBLE_CONTENT_MAX_LENGTH
                );
                let root = tempfile::tempdir().unwrap();
                write_catalog(
                    root.path(),
                    vec![catalog_entry(
                        "11111111-1111-4111-8111-111111111111",
                        "Boundary",
                        false,
                        &source,
                    )],
                )
                .await;
                let opened = PreambleStore::open(root.path().to_str().unwrap()).await;
                assert!(opened.is_ok());
                assert!(utf16::len(&guidance(group)) <= PREAMBLE_CONTENT_MAX_LENGTH);
            })
            .await;
    }

    #[tokio::test]
    async fn a_catalog_with_an_enabled_set_at_the_limit_under_the_old_header_still_opens() {
        LocalSet::new()
            .run_until(async {
                let suffix = format!("\n\n{OLD_HEADER}\nreport(body)");
                let suffix_len = utf16::len(&suffix);
                let wrapper = utf16::len(&render_preamble_prefix(&["", ""]));
                let first_rendered = (PREAMBLE_COMBINED_MAX_LENGTH - wrapper) / 2;
                let second_rendered = PREAMBLE_COMBINED_MAX_LENGTH - wrapper - first_rendered;
                assert!(first_rendered <= PREAMBLE_CONTENT_MAX_LENGTH);
                assert!(second_rendered <= PREAMBLE_CONTENT_MAX_LENGTH);
                let first_source =
                    library_source("Team one", &"x".repeat(first_rendered - suffix_len));
                let second_source =
                    library_source("Team two", &"y".repeat(second_rendered - suffix_len));
                let first_lib = parse_library(&first_source).unwrap();
                let second_lib = parse_library(&second_source).unwrap();
                let first_old = old_group_rendering(&first_lib.groups["default"]);
                let second_old = old_group_rendering(&second_lib.groups["default"]);
                assert_eq!(
                    utf16::len(&render_preamble_prefix(&[
                        first_old.as_str(),
                        second_old.as_str()
                    ])),
                    PREAMBLE_COMBINED_MAX_LENGTH
                );
                let entries = vec![
                    catalog_entry(
                        "11111111-1111-4111-8111-111111111111",
                        "Team one",
                        true,
                        &first_source,
                    ),
                    catalog_entry(
                        "22222222-2222-4222-8222-222222222222",
                        "Team two",
                        true,
                        &second_source,
                    ),
                ];
                let root = tempfile::tempdir().unwrap();
                write_catalog(root.path(), entries).await;
                let opened = PreambleStore::open(root.path().to_str().unwrap()).await;
                assert!(opened.is_ok());
                let snapshot = opened.unwrap().snapshot();
                assert!(
                    composition_violation(&snapshot.preambles)
                        .unwrap()
                        .is_none()
                );
            })
            .await;
    }

    #[tokio::test]
    async fn a_script_that_no_longer_parses_is_off_without_closing_the_catalog() {
        LocalSet::new()
            .run_until(async {
                const OLD: &str = "11111111-1111-4111-8111-111111111111";
                const TEAM: &str = "22222222-2222-4222-8222-222222222222";
                let team = library_source("Team", "Review.");
                for name in [
                    "removed_call",
                    "start_child_workflow",
                    "list_workflows",
                    "get_child_workflow",
                    "list_child_workflows",
                    "stop_child_workflow",
                ] {
                    let old = if name == "removed_call" {
                        team.replace("reply_parent(body=body)", "removed_call(body)")
                    } else {
                        team.replace("report", name)
                    };
                    let root = tempfile::tempdir().unwrap();
                    write_catalog(
                        root.path(),
                        vec![
                            catalog_entry(OLD, "Old team", true, &old),
                            catalog_entry(TEAM, "Team", true, &team),
                        ],
                    )
                    .await;
                    let file = root.path().join("preambles.json");
                    let saved = fs::read(&file).await.unwrap();

                    let store = PreambleStore::open(root.path()).await.unwrap();

                    assert_eq!(fs::read(&file).await.unwrap(), saved);
                    let catalog = store.snapshot();
                    let definition = &catalog.preambles[0].definition;
                    assert_eq!(definition.script.as_deref(), Some(old.as_str()));
                    assert!(definition.script_error().unwrap().contains(name));
                    assert!(composition_violation(&catalog.preambles).unwrap().is_none());
                    assert_eq!(
                        default_ordered_preamble_ids(
                            &catalog,
                            &NewChatPreambleContext {
                                executor_id: None,
                                canonical_project_path: "/project",
                                agent_id: "codex",
                                tags: &[],
                            },
                        ),
                        [TEAM]
                    );
                    let selection = ChatPreambleSelection {
                        revision: 0,
                        ordered_preamble_ids: vec![OLD.into(), TEAM.into()],
                    };
                    let resolved =
                        resolve_preamble_selection(&selection, &catalog, "/project", None);
                    assert_eq!(resolved.eligible.len(), 1);
                    assert_eq!(resolved.unavailable[0].id, OLD);
                    let refused = validate_script_selection(&selection, &catalog, "/project", None)
                        .unwrap_err()
                        .to_string();
                    assert!(refused.contains("Old team"), "{refused}");
                    assert!(refused.contains(name), "{refused}");
                }
            })
            .await;
    }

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
