use garcon_contract::agents::AgentId;

use super::*;

async fn open(root: &Path) -> Result<Rc<PreambleStore>> {
    PreambleStore::open(root.to_str().unwrap()).await
}

fn catalog_path(root: &Path) -> std::path::PathBuf {
    root.join("preambles.json")
}

fn legacy(rows: &[Preamble]) -> Value {
    json!({"version":1,"revision":1,"preambles":rows})
}

async fn seed(root: &Path, catalog: &Value) -> Vec<u8> {
    let bytes = serde_json::to_vec(catalog).unwrap();
    fs::write(catalog_path(root), &bytes).await.unwrap();
    bytes
}

#[tokio::test]
async fn treats_an_absent_file_as_revision_zero_and_persists_ordered_private_mutations() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let store = open(root.path()).await.unwrap();
            assert_eq!(
                store.snapshot(),
                PreamblesSnapshot {
                    text_errors: Default::default(),
                    restorable_preambles: Default::default(),
                    revision: 0,
                    preambles: vec![]
                }
            );
            let mut first = preamble(LOCAL);
            first.definition.agent_ids = vec![AgentId::new("codex")];
            first.definition.tag_filter = PreambleTagFilter {
                mode: PreambleTagMatchMode::All,
                tags: vec!["backend".into(), "review-needed".into()],
            };
            let second = preamble(REMOTE);
            store
                .create(first.clone(), 0, no_references())
                .await
                .unwrap();
            store
                .create(second.clone(), 1, no_references())
                .await
                .unwrap();
            store
                .reorder(vec![REMOTE.into(), LOCAL.into()], 2, no_references())
                .await
                .unwrap();
            assert_eq!(
                store.snapshot(),
                PreamblesSnapshot {
                    text_errors: Default::default(),
                    restorable_preambles: Default::default(),
                    revision: 3,
                    preambles: vec![second, first]
                }
            );
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                assert_eq!(
                    fs::metadata(catalog_path(root.path()))
                        .await
                        .unwrap()
                        .permissions()
                        .mode()
                        & 0o777,
                    0o600
                );
            }
            assert_eq!(
                open(root.path()).await.unwrap().snapshot(),
                store.snapshot()
            );
        })
        .await;
}

#[tokio::test]
async fn enforces_revisions_and_exact_full_order_mutations_without_changing_the_snapshot() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let store = open(root.path()).await.unwrap();
            store
                .create(preamble(LOCAL), 0, no_references())
                .await
                .unwrap();
            store
                .create(preamble(REMOTE), 1, no_references())
                .await
                .unwrap();
            let before = store.snapshot();
            let bytes = fs::read(catalog_path(root.path())).await.unwrap();
            let error: Box<dyn std::error::Error> = store
                .remove("a".into(), 1, no_references())
                .await
                .unwrap_err()
                .into();
            let error = error.downcast_ref::<PreambleDomainError>().unwrap();
            assert_eq!(error.code, PreambleErrorCode::REVISION_CONFLICT);
            assert!(error.retryable);
            for ids in [vec!["a"], vec!["a", "a"], vec![LOCAL], vec![LOCAL, LOCAL]] {
                let error = store
                    .reorder(
                        ids.into_iter().map(str::to_owned).collect(),
                        2,
                        no_references(),
                    )
                    .await
                    .unwrap_err();
                assert_eq!(code(error), PreambleErrorCode::VALIDATION_FAILED);
            }
            assert_eq!(store.snapshot(), before);
            assert_eq!(fs::read(catalog_path(root.path())).await.unwrap(), bytes);
        })
        .await;
}

#[tokio::test]
async fn reports_a_duplicate_generated_id_as_a_collision() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let store = open(root.path()).await.unwrap();
            store
                .create(preamble(LOCAL), 0, no_references())
                .await
                .unwrap();
            let error: Box<dyn std::error::Error> = store
                .create(preamble(LOCAL), 1, no_references())
                .await
                .unwrap_err()
                .into();
            let error = error.downcast_ref::<PreambleDomainError>().unwrap();
            assert_eq!(
                (error.code, error.status),
                (PreambleErrorCode::ID_COLLISION, 409)
            );
            assert_eq!(store.snapshot().revision, 1);
        })
        .await;
}

#[tokio::test]
async fn returns_defensive_snapshots_and_preserves_creation_identity_on_update() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let store = open(root.path()).await.unwrap();
            let original = preamble(LOCAL);
            store
                .create(original.clone(), 0, no_references())
                .await
                .unwrap();
            let mut snapshot = store.snapshot();
            snapshot.preambles[0].definition.title = "mutated".into();
            assert_eq!(store.snapshot().preambles, std::slice::from_ref(&original));
            let mut definition = original.definition;
            definition.enabled = false;
            definition.title = "Updated".into();
            definition.content = "Updated body".into();
            store
                .update(
                    LOCAL.into(),
                    definition.clone(),
                    CatalogTimestamp::fixture(EPOCH),
                    1,
                    || Ok(()),
                    no_references(),
                )
                .await
                .unwrap();
            let updated = store.snapshot().preambles.remove(0);
            assert_eq!(updated.definition, definition);
            assert_eq!(updated.id, LOCAL);
            assert_eq!(updated.created_at, EPOCH);
            assert_eq!(updated.updated_at, "2026-11-28T09:10:11.124Z");
        })
        .await;
}

#[tokio::test]
async fn fails_initialization_for_malformed_relative_path_or_over_budget_persisted_catalogs() {
    let root = tempfile::tempdir().unwrap();
    let mut oversized = [preamble(LOCAL), preamble(REMOTE)];
    oversized[0].definition.content = "a".repeat(32_000);
    oversized[1].definition.content = "b".repeat(32_000);
    let mut separator = preamble(REMOTE);
    separator.definition.content =
        "Referenced file contents from @file mentions:\n\nSynthetic content".into();
    let mut leading = separator.clone();
    leading.definition.content.insert(0, '\n');
    let mut relative = preamble(LOCAL);
    relative.definition = scoped("relative/project", None, true, "Content");
    let mut noncanonical = preamble(LOCAL);
    noncanonical.definition = scoped("/workspace/project/../project", None, true, "Content");
    for file in [
        json!({"version":2,"revision":0,"preambles":[]}),
        legacy(&[preamble(LOCAL), preamble(LOCAL)]),
        legacy(&[relative]),
        legacy(&[noncanonical]),
        legacy(&oversized),
        legacy(&[preamble(LOCAL), separator]),
        legacy(&[leading]),
    ] {
        let bytes = seed(root.path(), &file).await;
        assert!(open(root.path()).await.is_err(), "accepted invalid file");
        assert_eq!(fs::read(catalog_path(root.path())).await.unwrap(), bytes);
    }
}

#[cfg(unix)]
#[tokio::test]
async fn loads_persisted_node_paths_without_interpreting_them_on_the_controller_filesystem() {
    let root = tempfile::tempdir().unwrap();
    let project_base = fs::canonicalize(root.path()).await.unwrap();
    let project = project_base.join("project");
    let alias = project_base.join("alias");
    let dangling = project_base.join("dangling");
    let ancestor = project_base.join("dangling-ancestor");
    fs::create_dir(&project).await.unwrap();
    fs::symlink(&project, &alias).await.unwrap();
    fs::symlink(project_base.join("missing"), &dangling)
        .await
        .unwrap();
    fs::symlink(project_base.join("missing-ancestor"), &ancestor)
        .await
        .unwrap();
    for path in [
        alias,
        project_base.parent().unwrap().into(),
        dangling,
        ancestor.join("project"),
        "C:/worker/project".into(),
        "//worker/share/project".into(),
    ] {
        let workspace = tempfile::tempdir().unwrap();
        let path = path.to_str().unwrap();
        let mut row = preamble(LOCAL);
        row.definition = scoped(path, None, true, "Content");
        seed(workspace.path(), &legacy(&[row])).await;
        let store = open(workspace.path()).await.unwrap();
        let stored = serde_json::to_value(store.snapshot()).unwrap();
        assert_eq!(
            stored["preambles"][0]["scope"]["rules"][0]["projectPath"],
            path
        );
    }
}

#[tokio::test]
async fn retains_a_canonical_persisted_rule_after_its_directory_is_deleted() {
    let root = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let path = root.path().join("project");
    fs::create_dir(&path).await.unwrap();
    let canonical = fs::canonicalize(&path).await.unwrap();
    fs::remove_dir(path).await.unwrap();
    let mut row = preamble(LOCAL);
    row.definition = scoped(canonical.to_str().unwrap(), None, true, "Content");
    seed(workspace.path(), &legacy(&[row.clone()])).await;
    let store = open(workspace.path()).await.unwrap();
    assert_eq!(store.snapshot().preambles, [row]);
}

#[tokio::test]
async fn stores_exact_text_outside_the_catalog() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let store = open(root.path()).await.unwrap();
            let mut entry = preamble(LOCAL);
            entry.definition.content = "  café\r\nExample\n".into();
            store
                .create(entry.clone(), 0, no_references())
                .await
                .unwrap();
            let catalog: Value =
                garcon_js::json::from_slice(&fs::read(catalog_path(root.path())).await.unwrap())
                    .unwrap();
            assert_eq!(catalog["version"], 3);
            assert_eq!(catalog["preambles"][0]["kind"], "text");
            assert!(catalog["preambles"][0].get("content").is_none());
            let path = root
                .path()
                .join("preambles")
                .join(LOCAL)
                .join("content.txt");
            assert_eq!(
                fs::read_to_string(path).await.unwrap(),
                entry.definition.content
            );
            assert_eq!(
                open(root.path()).await.unwrap().snapshot().preambles,
                [entry]
            );
        })
        .await;
}
