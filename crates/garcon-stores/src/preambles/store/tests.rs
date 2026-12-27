use garcon_base::{json_file_store::AtomicWriteFailure, reference_retention::ReferenceLease};

use std::{cell::Cell, path::Path};

use garcon_contract::preambles::{
    PreambleTagFilter, PreambleTagMatchMode, normalize_preamble_definition_input,
};
use garcon_js::{ManualClock, date_parse::date_parse};
use serde_json::json;
use tokio::{sync::Notify, task::LocalSet};

use super::*;
use crate::preambles::{bundled, setup::initialize_preamble_store};

mod persistence;
mod v2;

const EPOCH: &str = "2026-11-28T09:10:11.123Z";
const LOCAL: &str = "d36d22a1-49e9-4de3-b7ab-80668e845559";
const REMOTE: &str = "11111111-1111-4111-8111-111111111111";

fn preamble(id: &str) -> Preamble {
    Preamble {
        id: id.into(),
        kind: garcon_contract::preambles::PreambleKind::Text,
        definition: PreambleDefinition {
            enabled: true,
            title: "Fixture".into(),
            snippet_short_name: None,
            script: None,
            content: "Content".into(),
            scope: PreambleScope::Global,
            agent_ids: Vec::new(),
            tag_filter: PreambleTagFilter {
                mode: PreambleTagMatchMode::Any,
                tags: Vec::new(),
            },
        },
        created_at: EPOCH.into(),
        updated_at: EPOCH.into(),
    }
}

fn scoped(path: &str, executor: Option<&str>, nested: bool, body: &str) -> PreambleDefinition {
    normalize_preamble_definition_input(&json!({
        "enabled":true, "title":"Scoped", "content":body,
        "scope":{"type":"project-paths", "rules":[{
            "projectPath":path,"executorId":executor,"includeNested":nested
        }]}
    }))
    .unwrap()
}

fn no_references() -> RetainReferences {
    Rc::new(|next, current| {
        assert!(next.is_empty());
        assert!(current.is_empty());
        Ok(ReferenceLease::new(|| {}))
    })
}

fn code(error: impl Into<Box<dyn Error>>) -> PreambleErrorCode {
    let error: Box<dyn Error> = error.into();
    error.downcast_ref::<PreambleDomainError>().unwrap().code
}

#[test]
fn reads_the_expected_bundled_definitions() {
    use sha2::{Digest, Sha256};
    assert_eq!(
        format!("{:x}", Sha256::digest(include_bytes!("../bundled.json"))),
        "f99979a7d8dab67c6453028e9307b983d6d1510dc53d894414f3d4d1ba562369"
    );
}

#[tokio::test]
async fn installs_bundled_preambles_into_a_fresh_workspace_and_leaves_them_unchanged_on_restart() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let directory = root.path().to_str().unwrap();
            let path = root.path().join("preambles.json");
            let clock = ManualClock::new(0);
            let store = initialize_preamble_store(directory, &clock, None)
                .await
                .unwrap();
            let first = store.snapshot();
            let bundles = bundled::definitions().unwrap();
            assert_eq!(first.revision, 1);
            assert_eq!(first.preambles.len(), bundles.len());
            for (entry, bundle) in first.preambles.iter().zip(bundles) {
                assert_eq!(entry.id, bundle.id);
                assert_eq!(entry.definition.title, bundle.definition.title);
                assert!(!entry.definition.enabled);
                assert_eq!(entry.created_at, entry.updated_at);
            }
            let bytes = fs::read(&path).await.unwrap();
            let later = ManualClock::new(20_000);
            let reopened = initialize_preamble_store(directory, &later, None)
                .await
                .unwrap();
            assert_eq!(reopened.snapshot(), first);
            assert_eq!(fs::read(&path).await.unwrap(), bytes);
        })
        .await;
}

#[tokio::test]
async fn shipped_entries_store_only_markers_and_resolve_the_installed_source() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let workspace = root.path().to_str().unwrap();
            let clock = ManualClock::new(0);
            let store = initialize_preamble_store(workspace, &clock, None)
                .await
                .unwrap();
            let snapshot = serde_json::to_value(store.snapshot()).unwrap();
            let bundles = bundled::definitions().unwrap();
            assert_eq!(snapshot["preambles"].as_array().unwrap().len(), bundles.len());
            for (entry, bundle) in snapshot["preambles"]
                .as_array()
                .unwrap()
                .iter()
                .zip(&bundles)
            {
                assert_eq!(entry["kind"], "built-in");
                assert_eq!(entry["title"], bundle.definition.title.as_str());
                assert_eq!(entry["content"], bundle.definition.content.as_str());
                assert_eq!(entry["script"].as_str(), bundle.definition.script.as_deref());
            }
            let disk = json::from_slice::<Value>(&fs::read(root.path().join("preambles.json")).await.unwrap()).unwrap();
            for entry in disk["preambles"].as_array().unwrap() {
                assert_eq!(entry["kind"], "built-in");
                assert!(entry.get("content").is_none());
                assert!(entry.get("script").is_none());
            }
            assert!(!root.path().join("preambles").exists());

            let bundle = bundles
                .iter()
                .find(|entry| entry.definition.script.is_some())
                .unwrap();
            let mut edited = bundle.definition.clone();
            edited.title = "Custom script".into();
            store
                .update(
                    bundle.id.clone(),
                    edited,
                    CatalogTimestamp::fixture(EPOCH),
                    1,
                    || Ok(()),
                    no_references(),
                )
                .await
                .unwrap();
            let edited = serde_json::to_value(store.snapshot()).unwrap();
            let edited = edited["preambles"]
                .as_array()
                .unwrap()
                .iter()
                .find(|entry| entry["id"] == bundle.id)
                .unwrap();
            assert!(edited.get("kind").is_none());
            assert_eq!(edited["title"], "Custom script");
            assert!(root.path().join("preambles").join(&bundle.id).join("script.py").exists());

            store
                .update(
                    bundle.id.clone(),
                    bundle.definition.clone(),
                    CatalogTimestamp::fixture(EPOCH),
                    2,
                    || Ok(()),
                    no_references(),
                )
                .await
                .unwrap();
            let restored = serde_json::to_value(store.snapshot()).unwrap();
            let restored = restored["preambles"]
                .as_array()
                .unwrap()
                .iter()
                .find(|entry| entry["id"] == bundle.id)
                .unwrap();
            assert_eq!(restored["kind"], "built-in");
            assert_eq!(restored["title"], bundle.definition.title.as_str());
            assert!(!root.path().join("preambles").join(&bundle.id).join("script.py").exists());
        })
        .await;
}

#[tokio::test]
async fn deleted_and_edited_shipped_entries_are_restore_candidates() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let clock = ManualClock::new(0);
            let store = initialize_preamble_store(root.path(), &clock, None)
                .await
                .unwrap();
            let bundles = bundled::definitions().unwrap();
            let deleted = &bundles[6];
            let edited = &bundles[7];
            store
                .remove(deleted.id.clone(), 1, no_references())
                .await
                .unwrap();
            let mut custom = edited.definition.clone();
            custom.title = "Custom agent".into();
            store
                .update(
                    edited.id.clone(),
                    custom,
                    CatalogTimestamp::fixture(EPOCH),
                    2,
                    || Ok(()),
                    no_references(),
                )
                .await
                .unwrap();
            let snapshot = serde_json::to_value(store.snapshot()).unwrap();
            assert_eq!(
                snapshot["restorablePreambles"],
                json!([
                    {"id":deleted.id,"title":deleted.definition.title,"deleted":true},
                    {"id":edited.id,"title":edited.definition.title,"deleted":false},
                ])
            );
        })
        .await;
}

#[tokio::test]
async fn restores_deleted_and_edited_shipped_entries_atomically() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let clock = ManualClock::new(0);
            let store = initialize_preamble_store(root.path(), &clock, None)
                .await
                .unwrap();
            let bundles = bundled::definitions().unwrap();
            let deleted = &bundles[6];
            let edited = &bundles[7];
            let deleted_folder = root.path().join("preambles").join(&deleted.id);
            fs::create_dir_all(&deleted_folder).await.unwrap();
            fs::write(deleted_folder.join("data.json"), "synthetic-deleted-data")
                .await
                .unwrap();
            store
                .remove(deleted.id.clone(), 1, no_references())
                .await
                .unwrap();
            assert!(!deleted_folder.join("data.json").exists());
            let mut custom = edited.definition.clone();
            custom.title = "Custom agent".into();
            custom.enabled = true;
            store
                .update(
                    edited.id.clone(),
                    custom,
                    CatalogTimestamp::fixture(EPOCH),
                    2,
                    || Ok(()),
                    no_references(),
                )
                .await
                .unwrap();
            let edited_data = root.path().join("preambles").join(&edited.id).join("data.json");
            fs::write(&edited_data, "synthetic-edited-data")
                .await
                .unwrap();
            let before = store.snapshot();
            let error = store
                .restore_bundled(
                    vec![deleted.id.clone(), edited.id.clone()],
                    EPOCH.into(),
                    CatalogTimestamp::fixture(EPOCH),
                    2,
                    no_references(),
                )
                .await
                .unwrap_err();
            assert_eq!(code(error), PreambleErrorCode::REVISION_CONFLICT);
            assert_eq!(store.snapshot(), before);

            store
                .restore_bundled(
                    vec![deleted.id.clone(), edited.id.clone()],
                    EPOCH.into(),
                    CatalogTimestamp::fixture(EPOCH),
                    3,
                    no_references(),
                )
                .await
                .unwrap();
            let restored = store.snapshot();
            assert_eq!(restored.revision, 4);
            assert!(restored.restorable_preambles.is_empty());
            let deleted_entry = restored
                .preambles
                .iter()
                .find(|entry| entry.id == deleted.id)
                .unwrap();
            assert_eq!(deleted_entry.kind, garcon_contract::preambles::PreambleKind::BuiltIn);
            assert!(!deleted_entry.definition.enabled);
            assert_eq!(deleted_entry.definition.scope, PreambleScope::Global);
            assert_eq!(deleted_entry.definition.title, deleted.definition.title);
            let edited_entry = restored
                .preambles
                .iter()
                .find(|entry| entry.id == edited.id)
                .unwrap();
            assert_eq!(edited_entry.kind, garcon_contract::preambles::PreambleKind::BuiltIn);
            assert!(edited_entry.definition.enabled);
            assert_eq!(edited_entry.definition.title, edited.definition.title);
            assert_eq!(edited_entry.definition.script, edited.definition.script);
            assert!(!root.path().join("preambles").join(&deleted.id).exists());
            assert!(!root.path().join("preambles").join(&edited.id).join("script.py").exists());
            assert_eq!(fs::read(&edited_data).await.unwrap(), b"synthetic-edited-data");
        })
        .await;
}

#[tokio::test]
async fn script_backfill_preserves_existing_entries_and_respects_marker_deletion() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let workspace = root.path().to_str().unwrap();
            let clock = ManualClock::new(0);
            let store = PreambleStore::open(workspace).await.unwrap();
            let mut previous = bundled::definitions().unwrap();
            previous.retain(|entry| entry.id != bundled::SCRIPT_PREAMBLE_ID);
            store.install_bundled(&previous, 0, None).await.unwrap();
            let before = store.snapshot();
            let installed = initialize_preamble_store(workspace, &clock, None)
                .await
                .unwrap()
                .snapshot();
            assert_eq!(installed.revision, before.revision + 1);
            assert_eq!(installed.preambles.len(), before.preambles.len() + 1);
            assert_eq!(
                &installed.preambles[..before.preambles.len()],
                before.preambles.as_slice()
            );
            let entry = installed.preambles.last().unwrap();
            assert!(bundled::is_script_marker(entry));
            assert!(!entry.definition.enabled);
            let restarted = initialize_preamble_store(workspace, &clock, None)
                .await
                .unwrap();
            assert_eq!(restarted.snapshot(), installed);
            restarted
                .remove(entry.id.clone(), installed.revision, no_references())
                .await
                .unwrap();
            let retired = restarted.snapshot();
            let reopened = initialize_preamble_store(workspace, &clock, None)
                .await
                .unwrap();
            assert_eq!(reopened.snapshot(), retired);
        })
        .await;
}

const V1_SURROGATE_PATH: &str = r#"{"version":1,"revision":7,"preambles":[{"id":"d36d22a1-49e9-4de3-b7ab-80668e845559","enabled":true,"title":"Fixture","content":"Synthetic body","scope":{"type":"project-paths","rules":[{"projectPath":"/work/\ud800","includeNested":false}]},"createdAt":"2026-11-28T09:10:11.123Z","updatedAt":"2026-11-28T09:10:11.123Z"}]}"#;

#[tokio::test]
async fn migrates_an_ill_formed_v1_project_path_as_the_replacement_character() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("preambles.json");
    fs::write(&path, V1_SURROGATE_PATH).await.unwrap();
    let store = PreambleStore::open(root.path().to_str().unwrap())
        .await
        .unwrap();
    let snapshot = serde_json::to_value(store.snapshot()).unwrap();
    assert_eq!(
        snapshot["preambles"][0]["scope"]["rules"][0]["projectPath"],
        "/work/\u{fffd}"
    );
    assert!(!fs::read_to_string(&path).await.unwrap().contains(r"\ud800"));
}

#[tokio::test]
async fn v1_migration_keeps_genuine_project_path_replacement_characters_and_last_duplicates() {
    let rust = tempfile::tempdir().unwrap();
    let source = V1_SURROGATE_PATH.replace(
        r#""projectPath":"/work/\ud800""#,
        r#""projectPath":"/work/\ud800","projectPath":"/work/\ufffd""#,
    );
    let rust_path = rust.path().join("preambles.json");
    fs::write(&rust_path, &source).await.unwrap();
    let store = PreambleStore::open(rust.path().to_str().unwrap())
        .await
        .unwrap();
    assert_eq!(
        fs::read_to_string(&rust_path).await.unwrap(),
        include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/preambles-v1-migrated.json"
        ))
    );
    let snapshot = serde_json::to_value(store.snapshot()).unwrap();
    assert_eq!(
        snapshot["preambles"][0]["scope"]["rules"][0]["projectPath"],
        "/work/\u{fffd}"
    );
}

#[tokio::test]
async fn rejects_invalid_disk_state_without_rewriting_it() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("preambles.json");
    let mut relative = preamble(LOCAL);
    relative.definition = scoped("relative", None, false, "Content");
    for (file, message) in [
        (
            json!({"version":1,"revision":5,"preambles":[relative]}),
            "preambles.json contains a non-canonical project path",
        ),
        (
            json!({"version":2,"revision":5,"preambles":[preamble(LOCAL)],"retiredPreambleIds":[LOCAL]}),
            "preambles.json contains an ID that is both active and retired",
        ),
        (
            json!({"version":2,"revision":5,"preambles":[],"retiredPreambleIds":[LOCAL,LOCAL]}),
            "preambles.json contains an invalid retired preamble ID",
        ),
    ] {
        let original = serde_json::to_vec(&file).unwrap();
        fs::write(&path, &original).await.unwrap();
        let error = PreambleStore::open(root.path().to_str().unwrap())
            .await
            .err()
            .unwrap();
        assert_eq!(error.to_string(), message);
        assert_eq!(fs::read(&path).await.unwrap(), original);
    }
}

#[tokio::test]
async fn defers_bundled_entries_in_source_order_when_the_active_catalog_is_full() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let path = root.path().join("preambles.json");
            let entries: Vec<_> = (0..PREAMBLE_MAX_COUNT - 1)
                .map(|index| preamble(&format!("00000000-0000-4000-8000-{index:012}")))
                .collect();
            fs::write(
                &path,
                serde_json::to_vec(
                    &json!({"version":2,"revision":9,"preambles":entries,"retiredPreambleIds":[]}),
                )
                .unwrap(),
            )
            .await
            .unwrap();
            let store = PreambleStore::open(root.path().to_str().unwrap())
                .await
                .unwrap();
            let bundles = bundled::definitions().unwrap();
            let now = date_parse(EPOCH).unwrap();
            let install = store.install_bundled(&bundles, now, None).await.unwrap();
            assert_eq!(
                (install.installed, install.deferred),
                (1, bundles.len() - 1)
            );
            assert_eq!(store.snapshot().revision, 10);
            assert_eq!(store.snapshot().preambles.last().unwrap().id, bundles[0].id);
            assert_eq!(
                &store.snapshot().preambles[..entries.len()],
                entries.as_slice()
            );
            let full = store.install_bundled(&bundles, now, None).await.unwrap();
            assert_eq!((full.installed, full.deferred), (0, bundles.len() - 1));
            assert_eq!(
                code(
                    store
                        .create(preamble(LOCAL), 10, no_references())
                        .await
                        .unwrap_err()
                ),
                PreambleErrorCode::LIMIT_REACHED
            );
            assert_eq!(store.snapshot().revision, 10);
        })
        .await;
}

#[tokio::test]
async fn composition_rejection_leaves_the_snapshot_and_disk_unchanged() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let path = root.path().join("preambles.json");
            let store = PreambleStore::open(root.path().to_str().unwrap())
                .await
                .unwrap();
            let mut first = preamble(LOCAL);
            first.definition.content = "x".repeat(32_000);
            store.create(first, 0, no_references()).await.unwrap();
            let snapshot = store.snapshot();
            let bytes = fs::read(&path).await.unwrap();
            for (content, expected) in [
                (
                    "x".repeat(32_000),
                    PreambleErrorCode::COMBINED_LIMIT_EXCEEDED,
                ),
                (
                    "Referenced file contents from @file mentions:\n\nSynthetic".into(),
                    PreambleErrorCode::VALIDATION_FAILED,
                ),
            ] {
                let mut second = preamble(REMOTE);
                second.definition.content = content;
                let error = store.create(second, 1, no_references()).await.unwrap_err();
                assert_eq!(code(error), expected);
                assert_eq!(store.snapshot(), snapshot);
                assert_eq!(fs::read(&path).await.unwrap(), bytes);
            }
        })
        .await;
}

#[tokio::test]
async fn bun_and_rust_read_each_others_catalog_writes() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            use sha2::{Digest, Sha256};
            let path = root.path().join("preambles.json");
            fs::write(
                &path,
                include_str!(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/tests/fixtures/preamble-catalog-v2.json"
                )),
            )
            .await
            .unwrap();
            let store = PreambleStore::open(root.path().to_str().unwrap())
                .await
                .unwrap();
            let before = store.snapshot();
            assert_eq!(
                format!("{:x}", Sha256::digest(serde_json::to_vec(&before).unwrap())),
                "81bb5417a09c570c3b1f27f0433ec318938f19250c24248e1bda49e06f09d96d"
            );
            assert_eq!(store.lifetime_id_count(), 7);
            assert_eq!(
                store.get_by_snippet_short_name("interop").unwrap().id,
                LOCAL
            );
            let retain: RetainReferences = Rc::new(|next, current| {
                assert!(next.is_empty());
                assert_eq!(current, ["local", REMOTE]);
                Ok(ReferenceLease::new(|| {}))
            });
            store
                .remove(LOCAL.into(), before.revision, retain)
                .await
                .unwrap();
            store
                .create(preamble(REMOTE), before.revision + 1, no_references())
                .await
                .unwrap();
            let reopened = PreambleStore::open(root.path().to_str().unwrap())
                .await
                .unwrap();
            assert_eq!(
                format!(
                    "{:x}",
                    Sha256::digest(serde_json::to_vec(&reopened.snapshot()).unwrap())
                ),
                "93bbcb650386fc8be65aac962232a670bd808d199ff41dd39e0e852a970989b7"
            );
            assert_eq!(reopened.lifetime_id_count(), 8);
            let disk = fs::read_to_string(&path).await.unwrap();
            assert!(disk.ends_with("}\n"));
            assert_eq!(
                json::parse(&disk).unwrap()["retiredPreambleIds"],
                json!([LOCAL])
            );
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let mode = fs::metadata(root.path().join("preambles.json"))
                    .await
                    .unwrap()
                    .permissions()
                    .mode();
                assert_eq!(mode & 0o777, 0o600);
            }
        })
        .await;
}

#[tokio::test]
async fn migrates_version_one_and_never_reinstalls_a_retired_bundle() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let path = root.path().join("preambles.json");
            let bundle = bundled::definitions().unwrap().remove(0);
            let mut original = preamble(&bundle.id);
            original.definition.title = "User-edited title".into();
            fs::write(
                &path,
                serde_json::to_vec(&json!({"version":1,"revision":42,"preambles":[original]}))
                    .unwrap(),
            )
            .await
            .unwrap();
            let workspace = root.path().to_str().unwrap();
            let store = PreambleStore::open(workspace).await.unwrap();
            let migrated = json::parse(&fs::read_to_string(&path).await.unwrap()).unwrap();
            assert_eq!(json::as_number(&migrated["version"]), Some(3.0));
            assert_eq!(migrated["retiredPreambleIds"], json!([]));
            assert_eq!(store.snapshot().revision, 42);
            assert_eq!(store.snapshot().preambles[0], original);
            let timestamp = date_parse(EPOCH).unwrap();
            assert_eq!(
                store
                    .install_bundled(std::slice::from_ref(&bundle), timestamp, None)
                    .await
                    .unwrap()
                    .installed,
                0
            );
            store
                .remove(bundle.id.clone(), 42, no_references())
                .await
                .unwrap();
            assert_eq!(store.snapshot().revision, 43);
            assert_eq!(store.lifetime_id_count(), 1);
            let restart = initialize_preamble_store(workspace, &ManualClock::new(timestamp), None)
                .await
                .unwrap();
            assert_eq!(restart.snapshot().revision, 44);
            assert_eq!(
                restart.lifetime_id_count(),
                bundled::definitions().unwrap().len()
            );
            assert!(
                !restart
                    .snapshot()
                    .preambles
                    .iter()
                    .any(|entry| entry.id == bundle.id)
            );
            assert_eq!(
                code(
                    restart
                        .create(original, 44, no_references())
                        .await
                        .unwrap_err()
                ),
                PreambleErrorCode::ID_COLLISION
            );
        })
        .await;
}

#[tokio::test]
async fn stale_create_checks_revision_before_generating_and_rejects_reused_ids() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let store = PreambleStore::open(root.path().to_str().unwrap())
                .await
                .unwrap();
            let error: Box<dyn std::error::Error> = store
                .create_with_generated_id(
                    9,
                    || panic!("must not generate"),
                    |_| panic!("must not build"),
                    || Ok(()),
                    no_references(),
                )
                .await
                .unwrap_err()
                .into();
            let error = error.downcast_ref::<PreambleDomainError>().unwrap();
            assert_eq!(error.code, PreambleErrorCode::REVISION_CONFLICT);
            assert!(error.retryable);
            store
                .create_with_generated_id(0, || LOCAL.into(), preamble, || Ok(()), no_references())
                .await
                .unwrap();
            store
                .remove(LOCAL.into(), 1, no_references())
                .await
                .unwrap();
            assert_eq!(
                code(
                    store
                        .create_with_generated_id(
                            2,
                            || LOCAL.into(),
                            |_| panic!("must not build"),
                            || Ok(()),
                            no_references()
                        )
                        .await
                        .unwrap_err()
                ),
                PreambleErrorCode::ID_COLLISION
            );
            assert_eq!(store.snapshot().revision, 2);
        })
        .await;
}

#[tokio::test]
async fn updates_a_preamble_monotonically_and_checks_short_name_after_revision() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let store = PreambleStore::open(root.path().to_str().unwrap())
                .await
                .unwrap();
            store
                .create(preamble(LOCAL), 0, no_references())
                .await
                .unwrap();
            let mut new = preamble(LOCAL).definition;
            new.snippet_short_name = Some("short".into());
            assert_eq!(
                code(
                    store
                        .update(
                            LOCAL.into(),
                            new.clone(),
                            CatalogTimestamp::fixture(EPOCH),
                            0,
                            || panic!("must not validate"),
                            no_references()
                        )
                        .await
                        .unwrap_err()
                ),
                PreambleErrorCode::REVISION_CONFLICT
            );
            store
                .update(
                    LOCAL.into(),
                    new,
                    CatalogTimestamp::fixture(EPOCH),
                    1,
                    || Ok(()),
                    no_references(),
                )
                .await
                .unwrap();
            let p = store.get_by_snippet_short_name("short").unwrap();
            assert_eq!(p.created_at, EPOCH);
            assert_eq!(p.updated_at, "2026-11-28T09:10:11.124Z");
            let mut duplicate = preamble(REMOTE);
            duplicate.definition.snippet_short_name = Some("short".into());
            assert_eq!(
                code(
                    store
                        .create(duplicate, 2, no_references())
                        .await
                        .unwrap_err()
                ),
                PreambleErrorCode::SNIPPET_NAME_CONFLICT
            );
            assert_eq!(store.snapshot().revision, 2);
        })
        .await;
}

struct FaultWriter {
    rename: bool,
    write_started: Notify,
    release_write: Notify,
}

#[async_trait::async_trait(?Send)]
impl AtomicBytesWriter for FaultWriter {
    async fn write_bytes(
        &self,
        path: &Path,
        payload: &[u8],
    ) -> std::result::Result<(), AtomicWriteFailure> {
        self.write_started.notify_one();
        self.release_write.notified().await;
        if self.rename {
            JsonFileStore::default().write_bytes(path, payload).await?;
            Err(AtomicWriteFailure::new(
                true,
                "simulated sync failure".into(),
            ))
        } else {
            Err(AtomicWriteFailure::new(
                false,
                "simulated rename failure".into(),
            ))
        }
    }
}

#[tokio::test]
async fn cancelled_waiter_keeps_reference_guard_until_publication_and_unknown_commit_fences_new_writes()
 {
    LocalSet::new()
        .run_until(async {
            for rename in [false, true] {
                let root = tempfile::tempdir().unwrap();
                let writer = Rc::new(FaultWriter {
                    rename,
                    write_started: Notify::new(),
                    release_write: Notify::new(),
                });
                let store =
                    PreambleStore::open_with_writer(root.path().to_str().unwrap(), writer.clone())
                        .await
                        .unwrap();
                let active = Rc::new(Cell::new(false));
                let published = Rc::new(Cell::new(None));
                let _subscription = store.on_changed(Rc::new({
                    let published = published.clone();
                    let active = active.clone();
                    let store = Rc::downgrade(&store);
                    move |revision| {
                        assert!(active.get());
                        assert_eq!(store.upgrade().unwrap().revision(), revision);
                        assert_eq!(published.replace(Some(revision)), None);
                    }
                }));
                let retain: RetainReferences = Rc::new({
                    let active = active.clone();
                    let store = store.clone();
                    move |next, current| {
                        assert_eq!(next, [REMOTE]);
                        assert!(current.is_empty());
                        assert!(!active.replace(true));
                        let active = active.clone();
                        let store = store.clone();
                        Ok(ReferenceLease::new(move || {
                            assert_eq!(store.snapshot().revision, u64::from(rename));
                            assert!(active.replace(false));
                        }))
                    }
                });
                let mut created = preamble(LOCAL);
                created.definition = scoped("/srv/fixture", Some(REMOTE), false, "Hello");
                let waiting = tokio::task::spawn_local({
                    let store = store.clone();
                    async move { store.create(created, 0, retain).await }
                });
                writer.write_started.notified().await;
                assert!(active.get());
                waiting.abort();
                assert!(waiting.await.unwrap_err().is_cancelled());
                assert!(active.get());
                assert_eq!(store.snapshot().revision, 0);
                assert_eq!(published.get(), None);
                writer.release_write.notify_one();
                store.drain().await;
                assert_eq!(published.get(), rename.then_some(1));
                assert!(!active.get());
                let restarted = PreambleStore::open(root.path().to_str().unwrap())
                    .await
                    .unwrap();
                assert_eq!(store.snapshot(), restarted.snapshot());
                assert_eq!(store.snapshot().revision, u64::from(rename));
                if rename {
                    assert_eq!(
                        code(
                            store
                                .remove(LOCAL.into(), 0, no_references())
                                .await
                                .unwrap_err()
                        ),
                        PreambleErrorCode::CATALOG_SAVE_UNKNOWN
                    );
                }
            }
        })
        .await;
}

#[test]
fn script_source_round_trips_without_storing_guidance_or_accepting_mixed_content() {
    let mut entry = preamble(LOCAL);
    entry.definition.content.clear();
    entry.kind = garcon_contract::preambles::PreambleKind::Script;
    entry.definition.script = Some(
        r#"preamble(name="Role", groups={"default": {"guidance": "Hello {{chat_id}}"}})"#
            .parse()
            .unwrap(),
    );
    let normalized = normalize_created(entry.clone()).unwrap();
    assert_eq!(parse_active(&json!([normalized])).unwrap(), [entry.clone()]);
    entry.definition.content = "Mixed".into();
    assert!(normalize_created(entry.clone()).is_err());
    entry.definition.content.clear();
    entry.definition.snippet_short_name = Some("role".into());
    assert!(normalize_created(entry.clone()).is_err());
    entry.definition.snippet_short_name = None;
    let mut invalid = json!(entry);
    invalid["script"] = json!("run_action()");
    let kept = parse_active(&json!([invalid])).unwrap().remove(0);
    assert_eq!(kept.definition.script.as_deref(), Some("run_action()"));
    assert!(kept.definition.script_error().is_some());
    assert!(normalize_created(kept).is_err());
    entry.definition.script = Some(format!(
        "preamble(name='Role', groups={{'default': {{'guidance': 'Hello'}}, 'member': {{'guidance': '{}'}}}})",
        "x".repeat(32001)
    ).parse().unwrap());
    assert!(normalize_created(entry).is_err());
}

#[tokio::test]
async fn editing_another_entry_preserves_the_parsed_library_until_reopen() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let store = PreambleStore::open(root.path()).await.unwrap();
            let mut entry = preamble(LOCAL);
            entry.definition.content.clear();
            entry.definition.script = Some(
                "preamble(name='Fixture', groups={'default': {'guidance': 'Hello'}})"
                    .parse()
                    .unwrap(),
            );
            store.create(entry, 0, no_references()).await.unwrap();
            store
                .create(preamble(REMOTE), 1, no_references())
                .await
                .unwrap();
            let before = store.snapshot();
            let original = before.preambles[0].definition.script.as_ref().unwrap();
            let mut edit = preamble(REMOTE).definition;
            edit.content = "Edited".into();
            store
                .update(
                    REMOTE.into(),
                    edit,
                    CatalogTimestamp::fixture(EPOCH),
                    2,
                    || Ok(()),
                    no_references(),
                )
                .await
                .unwrap();
            let after = store.snapshot();
            let retained = after.preambles[0].definition.script.as_ref().unwrap();
            assert!(std::ptr::eq(
                original.library().unwrap(),
                retained.library().unwrap()
            ));
            let reopened = PreambleStore::open(root.path()).await.unwrap().snapshot();
            assert_eq!(after, reopened);
            let restored = reopened.preambles[0].definition.script.as_ref().unwrap();
            assert!(!std::ptr::eq(
                original.library().unwrap(),
                restored.library().unwrap()
            ));
        })
        .await;
}

#[tokio::test]
async fn pinned_scripts_survive_source_edits_but_require_live_scope_group_and_identity() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let store = PreambleStore::open(root.path()).await.unwrap();
            let retain = || -> RetainReferences { Rc::new(|_, _| Ok(ReferenceLease::new(|| {}))) };
            let mut entry = preamble(LOCAL);
            entry.definition = scoped("/repo", Some(REMOTE), true, "Fixture");
            entry.definition.content.clear();
            let source = r#"def note():
    return "original"
preamble(name="Role", groups={
    "default": {"guidance": "Owner"},
    "member": {"exports": [note]},
})"#;
            entry.definition.script = Some(source.parse().unwrap());
            let mut edit = entry.definition.clone();
            assert_eq!(store.revision(), 0);
            store.create(entry, 0, retain()).await.unwrap();
            let selection = ChatPreambleSelection {
                revision: 1,
                ordered_preamble_ids: vec![format!("{LOCAL}:member")],
            };
            let path = "/repo/sub";
            let executor = Some(REMOTE);
            assert!(store.script_libraries(&selection, path, None).is_err());
            let pinned = store.script_libraries(&selection, path, executor).unwrap();
            assert_eq!(pinned.len(), 1);
            assert!(store.scripts_still_selected(&pinned, path, executor));
            assert!(!store.scripts_still_selected(&pinned, "/other", executor));
            assert!(!store.scripts_still_selected(&pinned, path, None));
            edit.script = Some(source.replace("original", "edited").parse().unwrap());
            store
                .update(
                    LOCAL.into(),
                    edit.clone(),
                    CatalogTimestamp::fixture(EPOCH),
                    1,
                    || Ok(()),
                    retain(),
                )
                .await
                .unwrap();
            assert_eq!(store.revision(), 2);
            assert!(store.scripts_still_selected(&pinned, path, executor));
            assert!(pinned[0].source.contains("original"));
            let refreshed = store.script_libraries(&selection, path, executor).unwrap();
            assert!(refreshed[0].source.contains("edited"));
            edit.script = Some(source.replace("member", "renamed").parse().unwrap());
            store
                .update(
                    LOCAL.into(),
                    edit,
                    CatalogTimestamp::fixture(EPOCH),
                    2,
                    || Ok(()),
                    retain(),
                )
                .await
                .unwrap();
            assert!(!store.scripts_still_selected(&pinned, path, executor));
            assert!(store.script_libraries(&selection, path, executor).is_err());
            let renamed = ChatPreambleSelection {
                revision: 2,
                ordered_preamble_ids: vec![format!("{LOCAL}:renamed")],
            };
            let current = store.script_libraries(&renamed, path, executor).unwrap();
            assert!(store.scripts_still_selected(&current, path, executor));
            let mut mixed = current.clone();
            mixed.extend(pinned);
            assert!(!store.scripts_still_selected(&mixed, path, executor));
            store.remove(LOCAL.into(), 3, retain()).await.unwrap();
            assert!(!store.scripts_still_selected(&current, path, executor));
            assert!(store.scripts_still_selected(&[], path, executor));
            assert_eq!(store.revision(), 4);
        })
        .await;
}

#[tokio::test]
async fn change_listeners_can_revalidate_pinned_roles_against_the_published_catalog() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let store = PreambleStore::open(root.path()).await.unwrap();
            let mut entry = preamble(LOCAL);
            entry.definition.content.clear();
            let source = "preamble(name='Guide', groups={'default': {'guidance': 'Hello'}})";
            entry.definition.script = Some(source.parse().unwrap());
            let mut edit = entry.definition.clone();
            store.create(entry, 0, no_references()).await.unwrap();
            let selection = ChatPreambleSelection {
                revision: 1,
                ordered_preamble_ids: vec![LOCAL.into()],
            };
            let pinned = store.script_libraries(&selection, "/repo", None).unwrap();
            let events = Rc::new(std::cell::RefCell::new(Vec::new()));
            let subscription = store.on_changed(Rc::new({
                let events = events.clone();
                let store = Rc::downgrade(&store);
                move |revision| {
                    let store = store.upgrade().unwrap();
                    events.borrow_mut().push((
                        revision,
                        store.scripts_still_selected(&pinned, "/repo", None),
                    ));
                }
            }));
            assert!(
                store
                    .remove(LOCAL.into(), 0, no_references())
                    .await
                    .is_err()
            );
            assert!(events.borrow().is_empty());
            let retain = || -> RetainReferences { Rc::new(|_, _| Ok(ReferenceLease::new(|| {}))) };
            edit.script = Some(source.replace("Hello", "Updated").parse().unwrap());
            store
                .update(
                    LOCAL.into(),
                    edit.clone(),
                    CatalogTimestamp::fixture(EPOCH),
                    1,
                    || Ok(()),
                    retain(),
                )
                .await
                .unwrap();
            assert_eq!(events.borrow().as_slice(), &[(2, true)]);
            edit.scope = scoped("/other", None, false, "Fixture").scope;
            store
                .update(
                    LOCAL.into(),
                    edit,
                    CatalogTimestamp::fixture(EPOCH),
                    2,
                    || Ok(()),
                    retain(),
                )
                .await
                .unwrap();
            store.remove(LOCAL.into(), 3, retain()).await.unwrap();
            assert_eq!(
                events.borrow().as_slice(),
                &[(2, true), (3, false), (4, false)]
            );
            drop(subscription);
            store
                .create(preamble(REMOTE), 4, no_references())
                .await
                .unwrap();
            assert_eq!(events.borrow().len(), 3);
        })
        .await;
}
mod conversion;
mod recovery;
mod startup;
