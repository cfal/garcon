use std::cell::Cell;
use std::path::Path;

use garcon_base::{
    json_file_store::{AtomicBytesWriter, AtomicWriteFailure, JsonFileStore},
    reference_retention::ReferenceLease,
};
use garcon_contract::preambles::{PREAMBLE_MAX_COUNT, PREAMBLE_PATH_RULE_MAX_COUNT};
use garcon_js::ManualClock;
use tokio::task::LocalSet;

use super::*;
use crate::preambles::matching::{NewChatPreambleContext, preamble_matches_new_chat_defaults};

fn applicable_preambles<'a>(entries: &'a [Preamble], path: &str) -> Vec<&'a Preamble> {
    let context = NewChatPreambleContext {
        executor_id: None,
        canonical_project_path: path,
        agent_id: "agent",
        tags: &[],
    };
    entries
        .iter()
        .filter(|entry| preamble_matches_new_chat_defaults(entry, &context))
        .collect()
}

fn id(index: u64) -> String {
    format!("00000000-0000-4000-8000-{index:012}")
}

fn uuid(index: u64) -> PreambleUuid {
    serde_json::from_value(json!(id(index))).unwrap()
}

fn global(title: &str, content: &str) -> Value {
    json!({"enabled":true,"title":title,"content":content,"scope":{"type":"global"}})
}

#[tokio::test]
async fn preamble_update_validates_the_clock_before_revision_and_name() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::unique_ids().await;
            let original = global("Original", "Original body");
            let mut other = global("Other", "Other body");
            other["snippetShortName"] = json!("taken");
            f.service.create(0, &original).await.unwrap();
            let before = f.service.create(1, &other).await.unwrap();
            let mut conflict = original;
            conflict["snippetShortName"] = json!("taken");
            f.events.borrow_mut().clear();
            f.clock.set(i64::MIN);
            for revision in [before.revision - 1, before.revision] {
                let error: Box<dyn std::error::Error> = f
                    .service
                    .update(revision, uuid(1), &conflict)
                    .await
                    .unwrap_err()
                    .into();
                assert!(error.is::<garcon_js::clock::InvalidTimeValue>(), "{error}");
            }
            f.clock.set(0);
            for (revision, code) in [
                (before.revision - 1, PreambleErrorCode::REVISION_CONFLICT),
                (before.revision, PreambleErrorCode::SNIPPET_NAME_CONFLICT),
            ] {
                Fixture::error(
                    f.service.update(revision, uuid(1), &conflict).await,
                    code,
                    409,
                );
            }
            assert_eq!(f.service.store.snapshot(), before);
            assert!(f.events.borrow().is_empty());
        })
        .await;
}

fn scoped(title: &str, content: &str, rules: Value) -> Value {
    let mut input = global(title, content);
    input["scope"] = json!({"type":"project-paths","rules":rules});
    input
}

fn rule(path: &str, nested: bool) -> Value {
    json!({"projectPath":path,"includeNested":nested})
}

fn entry(index: u64, input: &Value) -> Preamble {
    let definition = normalize_preamble_definition_input(input).unwrap();
    let built_in = false;
    Preamble {
        id: id(index),
        built_in,
        definition,
        created_at: "2026-09-03T10:00:00.000Z".into(),
        updated_at: "2026-09-03T10:00:00.000Z".into(),
    }
}

#[derive(Default)]
struct Writer {
    refuse: Cell<bool>,
    uncertain: Cell<bool>,
    hold: Cell<bool>,
    started: tokio::sync::Notify,
    release: tokio::sync::Notify,
    disk: JsonFileStore,
}

#[async_trait::async_trait(?Send)]
impl AtomicBytesWriter for Writer {
    async fn write_bytes(
        &self,
        path: &Path,
        bytes: &[u8],
    ) -> std::result::Result<(), AtomicWriteFailure> {
        if self.refuse.get() {
            return Err(AtomicWriteFailure::new(
                false,
                "Synthetic pre-rename refusal".into(),
            ));
        }
        if self.hold.replace(false) {
            self.started.notify_one();
            self.release.notified().await;
        }
        self.disk.write_bytes(path, bytes).await?;
        if self.uncertain.get() && path.ends_with("preambles.json") {
            return Err(AtomicWriteFailure::new(
                true,
                "Synthetic flush failure".into(),
            ));
        }
        Ok(())
    }
}

struct Fixture {
    root: tempfile::TempDir,
    service: Rc<PreambleService>,
    clock: Rc<ManualClock>,
    writer: Rc<Writer>,
    events: Rc<RefCell<Vec<(PreamblesInvalidationReason, u64)>>>,
}

impl Fixture {
    async fn new(new_id: Rc<dyn Fn() -> String>) -> Self {
        Self::with_inspector(new_id, Rc::new(Inspector::default())).await
    }

    async fn with_inspector(
        new_id: Rc<dyn Fn() -> String>,
        inspect_project: Rc<dyn ProjectInspector>,
    ) -> Self {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().to_str().unwrap();
        let writer = Rc::new(Writer::default());
        let store = PreambleStore::open_with_writer(dir, writer.clone())
            .await
            .unwrap();
        let events = Rc::new(RefCell::new(Vec::new()));
        let clock = Rc::new(ManualClock::new(1_735_776_000_000));
        let service = Rc::new(PreambleService {
            store: store.clone(),
            inspect_project,
            retain: Rc::new(|_, _| Ok(ReferenceLease::new(|| {}))),
            clock: clock.clone(),
            new_id,
            on_invalidated: {
                let events = events.clone();
                let path = root.path().join("preambles.json");
                Rc::new(move |reason| {
                    let bytes =
                        std::fs::read(&path).expect("the catalog was written before invalidation");
                    let disk: Value = garcon_js::json::from_slice(&bytes).unwrap();
                    events
                        .borrow_mut()
                        .push((reason, disk["revision"].as_u64().unwrap()));
                })
            },
        });
        Self {
            root,
            service,
            clock,
            writer,
            events,
        }
    }

    async fn unique_ids() -> Self {
        Self::new(id_generator()).await
    }

    async fn disk(&self) -> Vec<u8> {
        tokio::fs::read(self.root.path().join("preambles.json"))
            .await
            .unwrap()
    }

    fn error(result: Result<PreamblesSnapshot>, code: PreambleErrorCode, status: u16) {
        let error: Box<dyn std::error::Error> = result.unwrap_err().into();
        let domain = error
            .downcast_ref::<PreambleDomainError>()
            .unwrap_or_else(|| panic!("{error}"));
        assert_eq!(domain.code, code);
        assert_eq!(domain.status, status);
    }
}

fn id_generator() -> Rc<dyn Fn() -> String> {
    let next = Cell::new(1_u64);
    Rc::new(move || id(next.replace(next.get() + 1)))
}

#[derive(Default)]
struct ProjectProbe {
    offline: Cell<bool>,
    canonicalize: bool,
    calls: RefCell<Vec<(String, Option<String>)>>,
}

#[async_trait::async_trait(?Send)]
impl ProjectInspector for ProjectProbe {
    async fn inspect(
        &self,
        path: String,
        executor: OptionalNullable<String>,
        _: Option<ProjectInspectOptions>,
    ) -> Result<ProjectResolution, Box<dyn std::error::Error>> {
        self.calls
            .borrow_mut()
            .push((path.clone(), executor.as_option().cloned()));
        if self.offline.get() {
            return Err("Executor unavailable".into());
        }
        let path = if self.canonicalize {
            format!("/canonical/{}", path.rsplit('/').next().unwrap())
        } else {
            path
        };
        Ok(ProjectResolution::Available {
            effective_project_key: path,
        })
    }
}

#[test]
fn counts_inherited_scope_budgets_under_portable_root_s() {
    for root in ["/", "C:/", "//host/share/"] {
        let child = format!("{root}project");
        let catalog = [(1, root), (2, child.as_str())].map(|(id, path)| {
            entry(
                id,
                &scoped("Synthetic", &"x".repeat(32_000), json!([rule(path, true)])),
            )
        });
        assert!(project_matches(&catalog[0], &child, None));
        assert!(matches!(
            composition_violation(&catalog).unwrap(),
            Some(Violation::CombinedLimit { project_path: Some(path), .. }) if path == child
        ));
    }
}

#[test]
fn matches_exact_and_nested_paths_without_confusing_sibling_prefixes() {
    let root = "/workspace/project";
    let exact = entry(1, &scoped("Exact", "x", json!([rule(root, false)])));
    let nested = entry(2, &scoped("Nested", "x", json!([rule(root, true)])));
    assert!(project_matches(&exact, root, None));
    assert!(!project_matches(&exact, "/workspace/project/nested", None));
    assert!(project_matches(&nested, "/workspace/project/nested", None));
    assert!(!project_matches(&nested, "/workspace/project-other", None));
    assert!(project_matches(&nested, "/workspace/project/..cache", None));
}

#[tokio::test]
async fn keeps_unchanged_executor_rules_editable_while_their_paths_are_unavailable() {
    LocalSet::new()
        .run_until(async {
            let probe = Rc::new(ProjectProbe::default());
            let f = Fixture::with_inspector(id_generator(), probe.clone()).await;
            let remote = json!({"projectPath":"/remote","includeNested":false,"executorId":REMOTE});
            let input = scoped("Scoped", "Original", json!([rule("/local", true), remote]));
            f.service.create(0, &input).await.unwrap();
            probe.offline.set(true);
            let mut changed = scoped(
                "Scoped",
                "Edited while unavailable",
                json!([
                    remote, {"projectPath":"/local","includeNested":true,"executorId":"local"}
                ]),
            );
            changed["enabled"] = json!(false);
            let updated = f.service.update(1, uuid(1), &changed).await.unwrap();
            assert!(!updated.preambles[0].definition.enabled);
            assert_eq!(
                updated.preambles[0].definition.content,
                "Edited while unavailable"
            );
            assert_eq!(probe.calls.borrow().len(), 2);
            Fixture::error(
                f.service.update(1, uuid(1), &input).await,
                PreambleErrorCode::REVISION_CONFLICT,
                409,
            );
            assert_eq!(f.service.store.snapshot(), updated);
        })
        .await;
}

#[tokio::test]
async fn still_validates_changed_scope_rules_j() {
    LocalSet::new()
        .run_until(async {
            let probe = Rc::new(ProjectProbe::default());
            let f = Fixture::with_inspector(id_generator(), probe.clone()).await;
            let base_rule =
                json!({"projectPath":"/remote","includeNested":false,"executorId":REMOTE});
            let input = scoped("Scoped", "Original", json!([base_rule]));
            f.service.create(0, &input).await.unwrap();
            let before = f.disk().await;
            probe.offline.set(true);
            for (key, value) in [
                ("projectPath", json!("/changed")),
                ("executorId", json!(id(98))),
                ("includeNested", json!(true)),
            ] {
                let mut changed = input.clone();
                changed["scope"]["rules"][0][key] = value;
                assert_eq!(
                    f.service
                        .update(1, uuid(1), &changed)
                        .await
                        .unwrap_err()
                        .to_string(),
                    "Executor unavailable",
                );
            }
            assert_eq!(
                f.service.create(1, &input).await.unwrap_err().to_string(),
                "Executor unavailable"
            );
            assert_eq!(probe.calls.borrow().len(), 5);
            assert_eq!(f.service.store.snapshot().revision, 1);
            assert_eq!(f.disk().await, before);
        })
        .await;
}

#[tokio::test]
async fn canonicalizes_every_path_rule_and_resolves_each_matching_preamble_once_in_catalog_order() {
    LocalSet::new()
        .run_until(async {
            let probe = Rc::new(ProjectProbe {
                canonicalize: true,
                ..ProjectProbe::default()
            });
            let f = Fixture::with_inspector(id_generator(), probe.clone()).await;
            f.service
                .create(0, &global("Global first", "First"))
                .await
                .unwrap();
            f.service
                .create(
                    1,
                    &scoped(
                        "Project",
                        "Project body",
                        json!([rule("/input/project", true), rule("/input/nested", false),]),
                    ),
                )
                .await
                .unwrap();
            f.service
                .create(2, &global("Global last", "Last"))
                .await
                .unwrap();
            {
                let calls = probe.calls.borrow();
                assert_eq!(calls.len(), 2);
                for path in ["/input/project", "/input/nested"] {
                    assert!(calls.contains(&(path.to_owned(), None)));
                }
            }
            let snapshot = f.service.store.snapshot();
            for path in ["/canonical/project/child", "/canonical/nested"] {
                assert_eq!(
                    applicable_preambles(&snapshot.preambles, path)
                        .into_iter()
                        .map(|p| p.definition.title.as_str())
                        .collect::<Vec<_>>(),
                    ["Global first", "Project", "Global last"],
                );
            }
        })
        .await;
}

#[tokio::test]
async fn rejects_canonical_path_aliases_within_one_preamble() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::unique_ids().await;
            Fixture::error(
                f.service
                    .create(
                        0,
                        &scoped(
                            "Aliased",
                            "Body",
                            json!([rule("/first", true), rule("/second", false),]),
                        ),
                    )
                    .await,
                PreambleErrorCode::VALIDATION_FAILED,
                400,
            );
            let snapshot = f.service.store.snapshot();
            assert_eq!(snapshot.revision, 0);
            assert!(snapshot.preambles.is_empty());
        })
        .await;
}

#[tokio::test]
async fn validates_the_combined_budget_after_chat_id_expansion() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::unique_ids().await;
            let content = "{{chat_id}}".repeat(2_700);
            f.service
                .create(0, &global("First", &content))
                .await
                .unwrap();
            Fixture::error(
                f.service.create(1, &global("Second", &content)).await,
                PreambleErrorCode::COMBINED_LIMIT_EXCEEDED,
                422,
            );
            assert_eq!(f.service.store.snapshot().revision, 1);
        })
        .await;
}

#[tokio::test]
async fn combines_nested_ancestor_rules_when_validating_a_descendant_candidate() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::with_inspector(id_generator(), Rc::new(ProjectProbe::default())).await;
            f.service
                .create(
                    0,
                    &scoped(
                        "Ancestor",
                        &"a".repeat(32_000),
                        json!([rule("/workspace", true),]),
                    ),
                )
                .await
                .unwrap();
            Fixture::error(
                f.service
                    .create(
                        1,
                        &scoped(
                            "Descendant",
                            &"b".repeat(32_000),
                            json!([rule("/workspace/child", false),]),
                        ),
                    )
                    .await,
                PreambleErrorCode::COMBINED_LIMIT_EXCEEDED,
                422,
            );
        })
        .await;
}

#[tokio::test]
async fn rejects_a_reserved_file_context_separator_reconstructed_across_bodies() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::unique_ids().await;
            let fragment = "Referenced file contents from @file mentions:\n\nSynthetic content";
            f.service
                .create(0, &global("First", "First body"))
                .await
                .unwrap();
            Fixture::error(
                f.service.create(1, &global("Second", fragment)).await,
                PreambleErrorCode::VALIDATION_FAILED,
                400,
            );
            assert_eq!(f.service.store.snapshot().revision, 1);
            let fresh = Fixture::unique_ids().await;
            Fixture::error(
                fresh
                    .service
                    .create(0, &global("Leading separator", &format!("\n{fragment}")))
                    .await,
                PreambleErrorCode::VALIDATION_FAILED,
                400,
            );
            let snapshot = fresh.service.store.snapshot();
            assert_eq!(snapshot.revision, 0);
            assert!(snapshot.preambles.is_empty());
        })
        .await;
}

#[tokio::test]
async fn excludes_disabled_preambles_from_matching_and_the_combined_budget() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::unique_ids().await;
            let first = global("First", &"a".repeat(32_000));
            let mut disabled = first.clone();
            disabled["enabled"] = json!(false);
            f.service.create(0, &disabled).await.unwrap();
            f.service
                .create(1, &global("Second", &"b".repeat(32_000)))
                .await
                .unwrap();
            let snapshot = f.service.store.snapshot();
            let matched = applicable_preambles(&snapshot.preambles, "/workspace");
            assert_eq!(matched.len(), 1);
            assert_eq!(matched[0].definition.title, "Second");
            Fixture::error(
                f.service.update(2, uuid(1), &first).await,
                PreambleErrorCode::COMBINED_LIMIT_EXCEEDED,
                422,
            );
            assert!(!f.service.store.snapshot().preambles[0].definition.enabled);
        })
        .await;
}

#[test]
fn validates_the_maximum_rule_shape_without_quadratic_path_matching() {
    let catalog: Vec<_> = (0..PREAMBLE_MAX_COUNT)
        .map(|i| {
            let rules: Vec<_> = (0..PREAMBLE_PATH_RULE_MAX_COUNT)
                .map(|j| rule(&format!("/workspace/{i}/{j}"), false))
                .collect();
            entry(
                i as u64,
                &scoped(&format!("Preamble {i}"), "x", json!(rules)),
            )
        })
        .collect();
    let start = std::time::Instant::now();
    assert_eq!(composition_violation(&catalog).unwrap(), None);
    assert!(start.elapsed() < std::time::Duration::from_millis(500));
}

#[tokio::test]
async fn rejects_a_candidate_whose_matching_composition_exceeds_the_fixed_budget() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::unique_ids().await;
            f.service
                .create(0, &global("First", &"a".repeat(32_000)))
                .await
                .unwrap();
            let before = f.disk().await;
            Fixture::error(
                f.service
                    .create(1, &global("Second", &"b".repeat(32_000)))
                    .await,
                PreambleErrorCode::COMBINED_LIMIT_EXCEEDED,
                422,
            );
            assert_eq!(f.service.store.snapshot().revision, 1);
            assert_eq!(f.disk().await, before);
            assert_eq!(f.events.borrow().len(), 1);
        })
        .await;
}

#[tokio::test]
async fn revalidates_a_future_revision_mutation_after_serialized_catalog_changes() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::unique_ids().await;
            let first = global("First", &"a".repeat(32_000));
            let second = global("Second", &"b".repeat(32_000));
            let (first, second) =
                tokio::join!(biased; f.service.create(0, &first), f.service.create(1, &second));
            assert_eq!(first.unwrap().revision, 1);
            Fixture::error(second, PreambleErrorCode::COMBINED_LIMIT_EXCEEDED, 422);
            assert_eq!(f.service.store.snapshot().revision, 1);
        })
        .await;
}

#[tokio::test]
async fn reports_duplicate_generated_ids_before_composition_violations() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::new(Rc::new(|| id(1))).await;
            f.service
                .create(0, &global("First", &"a".repeat(32_000)))
                .await
                .unwrap();
            Fixture::error(
                f.service
                    .create(1, &global("Second", &"b".repeat(32_000)))
                    .await,
                PreambleErrorCode::ID_COLLISION,
                409,
            );
            assert_eq!(f.service.store.snapshot().revision, 1);
        })
        .await;
}

#[tokio::test]
async fn reports_revision_conflicts_before_state_dependent_create_and_update_validation() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::unique_ids().await;
            let first = global("First", &"a".repeat(32_000));
            let second = global("Second", &"b".repeat(32_000));
            let mut disabled = second.clone();
            disabled["enabled"] = json!(false);
            f.service.create(0, &first).await.unwrap();
            f.service.create(1, &disabled).await.unwrap();
            Fixture::error(
                f.service.create(1, &second).await,
                PreambleErrorCode::REVISION_CONFLICT,
                409,
            );
            Fixture::error(
                f.service.update(1, uuid(2), &second).await,
                PreambleErrorCode::REVISION_CONFLICT,
                409,
            );
            assert_eq!(f.service.store.snapshot().revision, 2);
        })
        .await;
}

#[tokio::test]
async fn accepts_future_revision_create_and_update_after_serialized_removals_make_them_valid() {
    LocalSet::new().run_until(async {
        let f = Fixture::unique_ids().await;
        let first = global("First", &"a".repeat(32_000));
        let second = global("Second", &"b".repeat(32_000));
        let third = global("Third", &"c".repeat(32_000));
        let mut disabled = third.clone();
        disabled["enabled"] = json!(false);
        f.service.create(0, &first).await.unwrap();
        let (remove, create) = tokio::join!(biased; f.service.remove(1, uuid(1)), f.service.create(2, &second));
        assert_eq!(remove.unwrap().revision, 2);
        assert_eq!(create.unwrap().revision, 3);
        f.service.create(3, &disabled).await.unwrap();
        let (remove, update) = tokio::join!(biased; f.service.remove(4, uuid(2)), f.service.update(5, uuid(3), &third));
        assert_eq!(remove.unwrap().revision, 5);
        let snapshot = update.unwrap();
        assert_eq!(snapshot.revision, 6);
        assert_eq!(snapshot.preambles.len(), 1);
        assert_eq!(snapshot.preambles[0].id, id(3));
        assert!(snapshot.preambles[0].definition.enabled);
    }).await;
}

#[tokio::test]
async fn emits_invalidation_only_after_a_successful_persisted_mutation() {
    use PreamblesInvalidationReason::{Created, Removed, Updated};
    LocalSet::new()
        .run_until(async {
            let f = Fixture::unique_ids().await;
            f.service.create(0, &global("First", "body")).await.unwrap();
            Fixture::error(
                f.service.remove(0, uuid(1)).await,
                PreambleErrorCode::REVISION_CONFLICT,
                409,
            );
            let before = f.disk().await;
            f.writer.refuse.set(true);
            let error = f
                .service
                .update(1, uuid(1), &global("Refused", "body"))
                .await
                .unwrap_err();
            assert_eq!(error.to_string(), "Synthetic pre-rename refusal");
            assert_eq!(f.disk().await, before);
            assert_eq!(f.events.borrow().as_slice(), [(Created, 1)]);
            f.writer.refuse.set(false);
            f.service
                .update(1, uuid(1), &global("Updated", "body"))
                .await
                .unwrap();
            f.service.remove(2, uuid(1)).await.unwrap();
            assert_eq!(
                f.events.borrow().as_slice(),
                [(Created, 1), (Updated, 2), (Removed, 3)]
            );
        })
        .await;
}

#[tokio::test]
async fn rejects_malformed_reorder_ids_before_validating_their_composition() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::unique_ids().await;
            f.service
                .create(0, &global("Large", &"a".repeat(32_000)))
                .await
                .unwrap();
            f.service.create(1, &global("Small", "body")).await.unwrap();
            Fixture::error(
                f.service.reorder(2, vec![uuid(1), uuid(1)]).await,
                PreambleErrorCode::VALIDATION_FAILED,
                400,
            );
            assert_eq!(f.service.store.snapshot().revision, 2);
        })
        .await;
}

#[tokio::test]
async fn reports_a_revision_conflict_before_comparing_a_stale_reorder_with_the_current_catalog() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::unique_ids().await;
            f.service.create(0, &global("First", "body")).await.unwrap();
            f.service
                .create(1, &global("Second", "body"))
                .await
                .unwrap();
            f.service.remove(2, uuid(2)).await.unwrap();
            Fixture::error(
                f.service.reorder(2, vec![uuid(2), uuid(1)]).await,
                PreambleErrorCode::REVISION_CONFLICT,
                409,
            );
            assert_eq!(f.service.store.snapshot().revision, 3);
        })
        .await;
}

#[tokio::test]
async fn snippet_updates_are_bound_to_one_entry_and_rechecked_at_commit() {
    LocalSet::new()
        .run_until(async {
            use garcon_contract::script::ScriptCall;
            let f = Fixture::unique_ids().await;
            let service = f.service;
            let mut input = global("First", "original");
            input["snippetShortName"] = json!("first");
            service.create(0, &input).await.unwrap();
            let entry = service.store.get_snippet("first").unwrap();
            let call = ScriptCall::UpdateSnippet {
                reference: "first".into(),
                content: "changed".into(),
                expected_revision: entry.receipt.revision,
            };
            f.writer.hold.set(true);
            let other = global("Other", "another");
            let (_, plan) = tokio::join!(service.create(1, &other), async {
                f.writer.started.notified().await;
                f.writer.release.notify_one();
                service.plan_snippet(&call).unwrap()
            });
            assert!(service.save_snippet(plan.clone(), || false).await.is_err());
            assert_eq!(service.store.revision(), 2);
            service.save_snippet(plan.clone(), || true).await.unwrap();
            let changed = service.store.get_snippet("first").unwrap();
            assert!(changed.automatic);
            assert_eq!(changed.content, "changed");
            assert!(service.save_snippet(plan, || true).await.is_err());
            assert!(service.plan_snippet(&call).is_err());
            let before = service.store.entry("first").unwrap();
            input["content"] = json!("changed");
            input["enabled"] = json!(false);
            service.update(3, uuid(1), &input).await.unwrap();
            let after = service.store.entry("first").unwrap();
            assert_eq!(before.updated_at, after.updated_at);
            assert_ne!(
                changed.receipt.revision,
                service.store.get_snippet("first").unwrap().receipt.revision
            );
        })
        .await;
}

#[tokio::test]
async fn snippet_creation_checks_aliases_and_keeps_the_kind_and_defaults() {
    LocalSet::new()
        .run_until(async {
            use garcon_contract::script::ScriptCall;
            use garcon_contract::script_permissions::SnippetKind;
            let f = Fixture::unique_ids().await;
            let service = f.service;
            let text = ScriptCall::CreateTextSnippet {
                title: "Notes".into(),
                text: "Review {{arguments}}".into(),
                default_arguments: Some("edits".into()),
                alias: Some("notes".into()),
            };
            let script = ScriptCall::CreateScriptSnippet {
                source: "preamble(name='Test', groups={'default': {'guidance': 'Read'}})".into(),
                title: None,
                alias: Some("test".into()),
            };
            for (text, args, reason) in [
                ("Read", "x".repeat(32_001), "Default arguments"),
                ("界".repeat(12_000).as_str(), "x".repeat(32_000), "browser"),
            ] {
                let error = service
                    .plan_snippet(&ScriptCall::CreateTextSnippet {
                        title: "Notes".into(),
                        text: text.into(),
                        default_arguments: Some(args),
                        alias: None,
                    })
                    .err()
                    .unwrap();
                assert!(error.to_string().contains(reason), "{error}");
            }
            let first = service.plan_snippet(&text).unwrap();
            let competing = service.plan_snippet(&text).unwrap();
            f.clock.set(1_735_862_400_000);
            let saved = service.save_snippet(first, || true).await.unwrap();
            let created = &service.store.snapshot().preambles[0];
            assert_eq!(created.created_at, "2025-01-03T00:00:00.000Z");
            assert_eq!(created.updated_at, created.created_at);
            assert_eq!(saved, service.store.get_snippet("notes").unwrap().receipt);
            assert!(service.plan_snippet(&text).is_err());
            assert!(service.save_snippet(competing, || true).await.is_err());
            let change = service.plan_snippet(&script).unwrap();
            service.save_snippet(change, || true).await.unwrap();
            let entry = service.store.get_snippet("test").unwrap();
            assert_eq!(entry.receipt.title, "Test");
            assert_eq!(entry.kind, SnippetKind::Script);
            assert!(!entry.automatic);
            assert!(entry.groups.contains_key("default"));
            use crate::preambles::store::data::DataChange;
            use garcon_contract::script::ScriptValue;
            let key = entry.receipt.id;
            service
                .store
                .preamble_data(
                    key.clone(),
                    DataChange::Write {
                        key: "saved".into(),
                        expected: None,
                        value: Some(ScriptValue::Bool(true)),
                        chat_id: None,
                    },
                )
                .await
                .unwrap();
            let change = service
                .plan_snippet(&ScriptCall::UpdateSnippet {
                    reference: key.clone(),
                    content: entry.content.replace("Read", "Review"),
                    expected_revision: entry.receipt.revision,
                })
                .unwrap();
            service.save_snippet(change, || true).await.unwrap();
            assert_eq!(
                service.store.preamble_values(&key).await.unwrap()["saved"],
                ScriptValue::Bool(true)
            );
            let update = ScriptCall::UpdateSnippet {
                reference: "notes".into(),
                content: "New".into(),
                expected_revision: saved.revision,
            };
            let change = service.plan_snippet(&update).unwrap();
            f.clock.set(1_735_948_800_000);
            let receipt = service.save_snippet(change, || true).await.unwrap();
            assert_eq!(
                service.store.snapshot().preambles[0].updated_at,
                "2025-01-04T00:00:00.000Z"
            );
            assert_eq!(
                receipt,
                service.store.get_snippet(&saved.id).unwrap().receipt
            );
            let entry = service.store.get_snippet(&saved.id).unwrap();
            assert_eq!(entry.default_arguments.as_deref(), Some("edits"));
            assert_eq!(entry.kind, SnippetKind::Text);
            assert_eq!(entry.receipt.alias.as_deref(), Some("notes"));
            assert!(!entry.automatic);
            assert_eq!(service.store.snapshot().preambles[0].id, saved.id);
        })
        .await;
}

#[tokio::test]
async fn refused_snippet_update_keeps_the_original_and_can_be_retried() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::unique_ids().await;
            f.service
                .create(0, &global("First", "before"))
                .await
                .unwrap();
            let before = f.service.store.get_snippet(&id(1)).unwrap();
            let call = garcon_contract::script::ScriptCall::UpdateSnippet {
                reference: id(1),
                content: "after".into(),
                expected_revision: before.receipt.revision.clone(),
            };
            let change = f.service.plan_snippet(&call).unwrap();
            f.writer.refuse.set(true);
            let error = f.service.save_snippet(change, || true).await.unwrap_err();
            assert!(!error.snippet_save_unknown());
            assert_eq!(f.service.store.revision(), 1);
            assert_eq!(f.events.borrow().len(), 1);
            let reopened = PreambleStore::open(f.root.path()).await.unwrap();
            for store in [&f.service.store, &reopened] {
                let entry = store.get_snippet(&id(1)).unwrap();
                assert_eq!(entry.content, "before");
                assert_eq!(entry.receipt, before.receipt);
            }
            f.writer.refuse.set(false);
            let retry = f.service.plan_snippet(&call).unwrap();
            f.service.save_snippet(retry, || true).await.unwrap();
            let reopened = PreambleStore::open(f.root.path()).await.unwrap();
            assert_eq!(reopened.get_snippet(&id(1)).unwrap().content, "after");
        })
        .await;
}

#[tokio::test]
async fn snippet_save_reports_uncertainty_after_the_catalog_rename() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::unique_ids().await;
            let call = garcon_contract::script::ScriptCall::CreateTextSnippet {
                title: "Notes".into(),
                text: "Read".into(),
                default_arguments: None,
                alias: Some("notes".into()),
            };
            let change = f.service.plan_snippet(&call).unwrap();
            let earlier = f.service.plan_snippet(&call).unwrap();
            f.writer.uncertain.set(true);
            let error = f.service.save_snippet(change, || true).await.unwrap_err();
            assert!(error.snippet_save_unknown(), "{error}");
            let refused = f.service.save_snippet(earlier, || true).await.unwrap_err();
            assert!(!refused.snippet_save_unknown(), "{refused}");
            assert!(refused.to_string().contains("Restart Garcon"), "{refused}");
            assert!(f.service.store.get_snippet("notes").is_ok());
        })
        .await;
}

#[tokio::test]
async fn script_cannot_replace_a_body_that_only_exists_on_disk() {
    LocalSet::new()
        .run_until(async {
            let mut f = Fixture::unique_ids().await;
            f.service
                .create(0, &global("Note", "original"))
                .await
                .unwrap();
            let path = f
                .root
                .path()
                .join("preambles")
                .join(id(1))
                .join("content.txt");
            let original = "x".repeat(300_000);
            tokio::fs::write(&path, &original).await.unwrap();
            Rc::get_mut(&mut f.service).unwrap().store =
                PreambleStore::open(f.root.path()).await.unwrap();
            let entry = f.service.store.get_snippet(&id(1)).unwrap();
            assert!(entry.error.is_some());
            let call = garcon_contract::script::ScriptCall::UpdateSnippet {
                reference: id(1),
                content: "replacement".into(),
                expected_revision: entry.receipt.revision,
            };
            let error = f.service.plan_snippet(&call).err().unwrap();
            assert!(
                error.to_string().contains("Repair it in the editor"),
                "{error}"
            );
            assert_eq!(tokio::fs::read_to_string(path).await.unwrap(), original);
        })
        .await;
}

#[tokio::test]
async fn snippet_preflight_checks_the_catalog_and_never_turns_text_into_all_calls() {
    use garcon_contract::preambles::{SCRIPT_PREAMBLE_ID, SCRIPT_PREAMBLE_MARKER};
    use garcon_contract::script::ScriptCall;
    LocalSet::new()
        .run_until(async {
            let mut f = Fixture::unique_ids().await;
            let mut rows = (1..=200)
                .map(|i| {
                    let mut row = entry(i, &global("Test", "Before"));
                    row.definition.enabled = false;
                    row
                })
                .collect::<Vec<_>>();
            rows[0].id = SCRIPT_PREAMBLE_ID.into();
            let path = f.root.path().join("preambles.json");
            tokio::fs::write(
                &path,
                json!({"version":1,"revision":1,"preambles":rows}).to_string(),
            )
            .await
            .unwrap();
            let service = Rc::get_mut(&mut f.service).unwrap();
            service.store = PreambleStore::open(f.root.path()).await.unwrap();
            let call = ScriptCall::CreateTextSnippet {
                title: "New".into(),
                text: "New".into(),
                alias: None,
                default_arguments: None,
            };
            let error = service.plan_snippet(&call).err().unwrap();
            assert!(error.to_string().contains("200"), "{error}");
            let entry = service.store.get_snippet(SCRIPT_PREAMBLE_ID).unwrap();
            let change = ScriptCall::UpdateSnippet {
                reference: SCRIPT_PREAMBLE_ID.into(),
                expected_revision: entry.receipt.revision,
                content: SCRIPT_PREAMBLE_MARKER.into(),
            };
            assert!(service.plan_snippet(&change).is_err());
            let other = tempfile::tempdir().unwrap();
            tokio::fs::write(other.path().join("snippets.json"), "broken")
                .await
                .unwrap();
            service.store = PreambleStore::open(other.path()).await.unwrap();
            let reason = service.store.snapshot().read_only_reason.unwrap();
            assert_eq!(
                service.plan_snippet(&call).err().unwrap().to_string(),
                reason
            );
        })
        .await;
}
