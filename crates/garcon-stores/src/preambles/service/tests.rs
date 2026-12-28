use std::cell::RefCell;

use garcon_contract::{
    preambles::PREAMBLE_COMBINED_MAX_LENGTH,
    project_resolution::{ProjectResolution, ProjectUnavailableReason},
};
use garcon_js::OptionalNullable;
use serde_json::json;

use super::*;
use crate::preambles::{
    catalog_budget::{Violation, composition_violation},
    matching::preamble_scope_matches,
    project_path_service::ProjectInspectOptions,
};

mod mutation_validation;

const REMOTE: &str = "11111111-1111-4111-8111-111111111111";

#[derive(Default)]
struct Inspector(RefCell<Vec<(String, Option<String>)>>);

#[async_trait::async_trait(?Send)]
impl ProjectInspector for Inspector {
    async fn inspect(
        &self,
        path: String,
        executor: OptionalNullable<String>,
        options: Option<ProjectInspectOptions>,
    ) -> Result<ProjectResolution, Box<dyn std::error::Error>> {
        assert!(options.is_none());
        self.0
            .borrow_mut()
            .push((path.clone(), executor.as_option().cloned()));
        let reason = match path.as_str() {
            "/absent" => ProjectUnavailableReason::NotFound,
            "/outside" => ProjectUnavailableReason::OutsideBase,
            "/file" => ProjectUnavailableReason::NotADirectory,
            "/private" => ProjectUnavailableReason::PermissionDenied,
            _ => {
                return Ok(ProjectResolution::Available {
                    effective_project_key: "/canonical".into(),
                });
            }
        };
        Ok(ProjectResolution::Unavailable { reason })
    }
}

fn definition(rules: Value) -> Value {
    json!({"enabled":true,"title":"Scoped","content":"Fixture", "scope":{"type":"project-paths","rules":rules}})
}

fn scoped_preamble(id: u64, executor: Option<&str>) -> Preamble {
    let mut rule = json!({"projectPath":"/project","includeNested":true});
    if let Some(executor) = executor {
        rule["executorId"] = json!(executor);
    }
    let definition = normalize_preamble_definition_input(&definition(json!([rule]))).unwrap();
    Preamble {
        id: format!("00000000-0000-4000-8000-{id:012}"),
        kind: garcon_contract::preambles::PreambleKind::Text,
        definition,
        created_at: "2026-01-01T00:00:00.000Z".into(),
        updated_at: "2026-01-01T00:00:00.000Z".into(),
    }
}

#[test]
fn project_scopes_and_duplicate_path_validation_include_the_executor() {
    let local = scoped_preamble(1, None);
    let remote = scoped_preamble(2, Some(REMOTE));
    assert!(preamble_scope_matches(&local, "/project/child", None));
    assert!(!preamble_scope_matches(&local, "/project", Some(REMOTE)));
    assert!(!preamble_scope_matches(&remote, "/project", None));
    assert!(preamble_scope_matches(
        &remote,
        "/project/child",
        Some(REMOTE)
    ));

    let plain = json!({"projectPath":"/project","includeNested":true});
    let remote = json!({"projectPath":"/project","includeNested":true,"executorId":REMOTE});
    let input = definition(json!([plain, remote]));
    let normalized = normalize_preamble_definition_input(&input).unwrap();
    assert_eq!(
        serde_json::to_value(&normalized.scope).unwrap(),
        input["scope"]
    );
    assert!(normalize_preamble_definition_input(&definition(json!([plain, plain]))).is_none());
}

#[test]
fn catalog_budgets_do_not_combine_project_specific_text_from_different_executors() {
    let mut local = scoped_preamble(1, None);
    local.definition.content = "A".repeat(PREAMBLE_COMBINED_MAX_LENGTH / 2);
    let mut remote = scoped_preamble(2, Some(REMOTE));
    remote.definition.content = "B".repeat(PREAMBLE_COMBINED_MAX_LENGTH / 2);
    assert_eq!(
        composition_violation(&[local.clone(), remote.clone()]).unwrap(),
        None
    );
    remote.definition.scope = local.definition.scope.clone();
    assert!(matches!(
        composition_violation(&[local, remote]).unwrap(),
        Some(Violation::CombinedLimit { .. })
    ));
}

#[derive(Default)]
struct ExactScopeProbe(RefCell<Vec<(String, OptionalNullable<String>)>>);

#[async_trait::async_trait(?Send)]
impl ProjectInspector for ExactScopeProbe {
    async fn inspect(
        &self,
        path: String,
        executor: OptionalNullable<String>,
        options: Option<ProjectInspectOptions>,
    ) -> Result<ProjectResolution, Box<dyn std::error::Error>> {
        assert!(options.is_none());
        let selected = executor.as_deref() == Some(REMOTE);
        self.0.borrow_mut().push((path.clone(), executor));
        if !selected {
            return Err("Unavailable executor".into());
        }
        Ok(ProjectResolution::Available {
            effective_project_key: if path == "/project " {
                path
            } else {
                "/canonical".into()
            },
        })
    }
}

#[tokio::test]
async fn scope_normalization_and_inspection_preserve_distinct_spaced_project_paths() {
    let input = definition(json!([
        {"projectPath":"/project","includeNested":false},
        {"projectPath":"/project ","includeNested":false},
    ]));
    let normalized = normalize_preamble_definition_input(&input).unwrap();
    assert_eq!(
        serde_json::to_value(&normalized.scope).unwrap(),
        input["scope"]
    );
    let probe = ExactScopeProbe::default();
    let target = OptionalNullable::some(REMOTE.into());
    assert_eq!(
        resolve_project_path(&probe, "/project ".into(), target.clone())
            .await
            .unwrap(),
        "/project "
    );
    assert_eq!(probe.0.borrow().as_slice(), [("/project ".into(), target)]);
}

#[tokio::test]
async fn scope_mutation_inspection_reaches_the_selected_executor_and_does_not_fall_back() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let probe = Rc::new(ExactScopeProbe::default());
            let remote = definition(
                json!([{"projectPath":"/project","includeNested":false,"executorId":REMOTE}]),
            );
            let normalized = validate_definition(&remote, None, probe.clone())
                .await
                .unwrap();
            assert_eq!(
                serde_json::to_value(&normalized.scope).unwrap()["rules"][0]["projectPath"],
                "/canonical"
            );
            let local = definition(json!([{"projectPath":"/project","includeNested":false}]));
            assert_eq!(
                validate_definition(&local, None, probe.clone())
                    .await
                    .unwrap_err()
                    .to_string(),
                "Unavailable executor"
            );
            assert_eq!(
                probe.0.borrow().as_slice(),
                [
                    ("/project".into(), OptionalNullable::some(REMOTE.into())),
                    ("/project".into(), OptionalNullable::ABSENT),
                ]
            );
        })
        .await;
}

#[tokio::test]
async fn unchanged_scope_uses_effective_executor_identity_without_inspection() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let inspector = Rc::new(Inspector::default());
            let previous = definition(json!([
                {"projectPath":"/absent","includeNested":false},
                {"projectPath":"/private","includeNested":true,"executorId":REMOTE},
            ]));
            let current = normalize_preamble_definition_input(&previous).unwrap();
            let updated = definition(json!([
                {"projectPath":"/absent","includeNested":false,"executorId":null},
                {"projectPath":"/private","includeNested":true,"executorId":REMOTE},
                {"projectPath":"/alias","includeNested":true,"executorId":REMOTE},
            ]));
            let next = validate_definition(&updated, Some(&current), inspector.clone())
                .await
                .unwrap();
            assert_eq!(
                inspector.0.borrow().as_slice(),
                [("/alias".into(), Some(REMOTE.into()))]
            );
            let PreambleScope::ProjectPaths { rules } = next.scope else {
                panic!("expected rules")
            };
            assert_eq!(
                rules
                    .iter()
                    .map(|rule| rule.project_path.as_str())
                    .collect::<Vec<_>>(),
                ["/absent", "/private", "/canonical"]
            );
            let changed_nested =
                definition(json!([{"projectPath":"/absent","includeNested":true}]));
            let error: Box<dyn std::error::Error> =
                validate_definition(&changed_nested, Some(&current), inspector.clone())
                    .await
                    .unwrap_err()
                    .into();
            assert_eq!(
                error.downcast_ref::<PreambleDomainError>().unwrap().code,
                PreambleErrorCode::PROJECT_PATH_NOT_FOUND
            );
        })
        .await;
}

#[tokio::test]
async fn canonical_aliases_conflict_only_when_the_executor_is_the_same() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let inspector = Rc::new(Inspector::default());
            let different = definition(json!([
                {"projectPath":"/a","includeNested":true},
                {"projectPath":"/b","includeNested":false,"executorId":REMOTE},
            ]));
            assert!(
                validate_definition(&different, None, inspector.clone())
                    .await
                    .is_ok()
            );
            let same = definition(json!([
                {"projectPath":"/a","includeNested":true},
                {"projectPath":"/b","includeNested":false,"executorId":null},
            ]));
            assert_eq!(
                validate_definition(&same, None, inspector)
                    .await
                    .unwrap_err()
                    .to_string(),
                "Project paths must be unique"
            );
        })
        .await;
}

#[tokio::test]
async fn preserves_project_error_codes_statuses_and_text() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let inspector = Rc::new(Inspector::default());
            for (path, code, status, message) in [
                (
                    "/absent",
                    PreambleErrorCode::PROJECT_PATH_NOT_FOUND,
                    404,
                    "Project path not found: /absent",
                ),
                (
                    "/outside",
                    PreambleErrorCode::PROJECT_PATH_OUTSIDE_BASE,
                    403,
                    "Project path is outside the allowed base directory",
                ),
                (
                    "/file",
                    PreambleErrorCode::PROJECT_PATH_NOT_DIRECTORY,
                    400,
                    "Project path is not a directory: /file",
                ),
                (
                    "/private",
                    PreambleErrorCode::PROJECT_PATH_INACCESSIBLE,
                    403,
                    "Project path is not accessible: /private",
                ),
            ] {
                let request = definition(json!([{"projectPath":path,"includeNested":false}]));
                let error: Box<dyn std::error::Error> =
                    validate_definition(&request, None, inspector.clone())
                        .await
                        .unwrap_err()
                        .into();
                let error = error.downcast_ref::<PreambleDomainError>().unwrap();
                assert_eq!(
                    (error.code, error.status, error.message.as_str()),
                    (code, status, message)
                );
            }
        })
        .await;
}
