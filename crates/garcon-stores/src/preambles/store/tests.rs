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
        "067fbed4a6107fbd817288791540c1d1597f8dbe326caa94a90a444d364089ad"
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

const CLI_CAPTAIN_ID: &str = "5eb1abe3-188b-407f-aa9d-4ca4ed065c66";
const CLI_CAPTAIN_CONTENT: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/cli-captain-content.txt"
));
const CLI_CAPTAIN_EDDE_CONTENT: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/cli-captain-edde-content.txt"
));

fn cli_captain() -> Preamble {
    let mut entry = preamble(CLI_CAPTAIN_ID);
    entry.definition = PreambleDefinition {
        enabled: false,
        title: "Garcon: Captain".into(),
        snippet_short_name: None,
        script: None,
        content: CLI_CAPTAIN_CONTENT.into(),
        scope: PreambleScope::Global,
        agent_ids: Vec::new(),
        tag_filter: PreambleTagFilter {
            mode: PreambleTagMatchMode::Any,
            tags: Vec::new(),
        },
    };
    entry
}

#[tokio::test]
async fn retires_untouched_stock_cli_captain_on_startup() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let path = root.path().join("preambles.json");
            fs::write(
                &path,
                serde_json::to_vec(
                    &json!({"version":2,"revision":7,"preambles":[cli_captain()],"retiredPreambleIds":[]}),
                )
                .unwrap(),
            )
            .await
            .unwrap();
            let workspace = root.path().to_str().unwrap();
            let store = initialize_preamble_store(workspace, &ManualClock::new(0), None)
                .await
                .unwrap();
            let snapshot = store.snapshot();
            assert_eq!(snapshot.revision, 8);
            let bundles = bundled::definitions().unwrap();
            assert_eq!(snapshot.preambles.len(), bundles.len());
            assert!(
                snapshot
                    .preambles
                    .iter()
                    .all(|entry| entry.id != CLI_CAPTAIN_ID)
            );
            let disk = json::parse(&fs::read_to_string(&path).await.unwrap()).unwrap();
            assert_eq!(disk["retiredPreambleIds"], json!([CLI_CAPTAIN_ID]));
            let restarted = initialize_preamble_store(workspace, &ManualClock::new(1000), None)
                .await
                .unwrap();
            assert_eq!(restarted.snapshot(), snapshot);
            assert_eq!(
                json::parse(&fs::read_to_string(&path).await.unwrap()).unwrap(),
                disk
            );
        })
        .await;
}

#[tokio::test]
async fn preserves_edited_stock_cli_captain_on_startup() {
    LocalSet::new()
        .run_until(async {
            let mut variants = Vec::new();
            let mut renamed = cli_captain();
            renamed.definition.title = "My control room".into();
            variants.push(("renamed", renamed));

            let mut enabled = cli_captain();
            enabled.definition.enabled = true;
            variants.push(("enabled", enabled));

            let mut aliased = cli_captain();
            aliased.definition.snippet_short_name = Some("captain".into());
            variants.push(("aliased", aliased));

            let mut scoped_entry = cli_captain();
            scoped_entry.definition.scope = scoped("/repo", None, false, "Content").scope;
            variants.push(("scoped", scoped_entry));

            let mut agent_scoped = cli_captain();
            agent_scoped.definition.agent_ids =
                vec![garcon_contract::agents::AgentId::new("codex")];
            variants.push(("agent-scoped", agent_scoped));

            let mut tagged = cli_captain();
            tagged.definition.tag_filter.tags = vec!["review".into()];
            variants.push(("tagged", tagged));

            let mut all_tags = cli_captain();
            all_tags.definition.tag_filter.mode = PreambleTagMatchMode::All;
            variants.push(("all-tags", all_tags));

            let mut edited = cli_captain();
            edited.definition.content = format!("{CLI_CAPTAIN_CONTENT} Edited.");
            variants.push(("edited", edited));

            for (name, variant) in variants {
                let root = tempfile::tempdir().unwrap();
                let path = root.path().join("preambles.json");
                fs::write(
                    &path,
                    serde_json::to_vec(
                        &json!({"version":2,"revision":5,"preambles":[variant],"retiredPreambleIds":[]}),
                    )
                    .unwrap(),
                )
                .await
                .unwrap();
                let workspace = root.path().to_str().unwrap();
                let store = initialize_preamble_store(workspace, &ManualClock::new(0), None)
                    .await
                    .unwrap();
                let snapshot = store.snapshot();
                assert_eq!(snapshot.revision, 6, "{name}");
                assert_eq!(snapshot.preambles[0], variant, "{name}");
                assert_eq!(
                    snapshot
                        .preambles
                        .iter()
                        .filter(|entry| entry.id == CLI_CAPTAIN_ID)
                        .count(),
                    1,
                    "{name}"
                );
                let disk =
                    json::parse(&fs::read_to_string(&path).await.unwrap()).unwrap();
                assert_eq!(disk["retiredPreambleIds"], json!([]), "{name}");
            }
        })
        .await;
}

#[tokio::test]
async fn retiring_stock_cli_captain_frees_a_full_catalog_slot() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let path = root.path().join("preambles.json");
            let mut entries: Vec<_> = (0..PREAMBLE_MAX_COUNT - 1)
                .map(|index| preamble(&format!("00000000-0000-4000-8000-{index:012}")))
                .collect();
            entries.push(cli_captain());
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
            let install = store
                .install_bundled(&bundles, date_parse(EPOCH).unwrap(), None)
                .await
                .unwrap();
            assert_eq!(
                (
                    install.installed,
                    install.deferred,
                    install.deferred_retirements,
                    install.revision_exhausted
                ),
                (1, bundles.len() - 1, 0, false)
            );
            let snapshot = store.snapshot();
            assert_eq!(snapshot.revision, 10);
            assert_eq!(snapshot.preambles.len(), PREAMBLE_MAX_COUNT);
            assert!(
                snapshot
                    .preambles
                    .iter()
                    .all(|entry| entry.id != CLI_CAPTAIN_ID)
            );
            assert_eq!(snapshot.preambles.last().unwrap().id, bundles[0].id);
            let disk = json::parse(&fs::read_to_string(&path).await.unwrap()).unwrap();
            assert_eq!(disk["retiredPreambleIds"], json!([CLI_CAPTAIN_ID]));
        })
        .await;
}

#[tokio::test]
async fn retires_an_earlier_untouched_stock_cli_captain_revision() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let path = root.path().join("preambles.json");
            let mut earlier = cli_captain();
            earlier.definition.content = CLI_CAPTAIN_EDDE_CONTENT.into();
            fs::write(
                &path,
                serde_json::to_vec(
                    &json!({"version":2,"revision":3,"preambles":[earlier],"retiredPreambleIds":[]}),
                )
                .unwrap(),
            )
            .await
            .unwrap();
            let store = initialize_preamble_store(
                root.path().to_str().unwrap(),
                &ManualClock::new(0),
                None,
            )
            .await
            .unwrap();
            let snapshot = store.snapshot();
            assert_eq!(snapshot.revision, 4);
            assert!(
                snapshot
                    .preambles
                    .iter()
                    .all(|entry| entry.id != CLI_CAPTAIN_ID)
            );
            let disk = json::parse(&fs::read_to_string(&path).await.unwrap()).unwrap();
            assert_eq!(disk["retiredPreambleIds"], json!([CLI_CAPTAIN_ID]));
        })
        .await;
}

#[tokio::test]
async fn exhausted_revisions_defer_stock_retirement_and_install_without_mutating() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let path = root.path().join("preambles.json");
            let original = serde_json::to_vec(&json!({
                "version":2,"revision":MAX_REVISION,
                "preambles":[cli_captain()],"retiredPreambleIds":[]
            }))
            .unwrap();
            fs::write(&path, &original).await.unwrap();
            let workspace = root.path().to_str().unwrap();
            let store = PreambleStore::open(workspace).await.unwrap();
            let bundles = bundled::definitions().unwrap();
            let result = store
                .install_bundled(&bundles, date_parse(EPOCH).unwrap(), None)
                .await
                .unwrap();
            assert_eq!(
                result,
                BundledPreambleInstallResult {
                    installed: 0,
                    deferred: bundles.len(),
                    deferred_retirements: 1,
                    revision_exhausted: true
                }
            );
            assert_eq!(store.snapshot().revision, MAX_REVISION);
            assert_eq!(store.snapshot().preambles, vec![cli_captain()]);
            assert_eq!(fs::read(&path).await.unwrap(), original);

            let restarted = initialize_preamble_store(workspace, &ManualClock::new(0), None)
                .await
                .unwrap();
            assert_eq!(restarted.snapshot().revision, MAX_REVISION);
            assert_eq!(restarted.snapshot().preambles, vec![cli_captain()]);
            assert_eq!(fs::read(&path).await.unwrap(), original);
        })
        .await;
}

#[tokio::test]
async fn retiring_stock_cli_captain_respects_the_lifetime_id_limit() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let path = root.path().join("preambles.json");
            let retired: Vec<_> = (1..PREAMBLE_ID_LIFETIME_MAX_COUNT)
                .map(|index| format!("00000000-0000-4000-8000-{index:012}"))
                .collect();
            fs::write(
                &path,
                serde_json::to_vec(&json!({
                    "version":2,"revision":5,
                    "preambles":[cli_captain()],"retiredPreambleIds":retired
                }))
                .unwrap(),
            )
            .await
            .unwrap();
            let store = PreambleStore::open(root.path().to_str().unwrap())
                .await
                .unwrap();
            assert_eq!(store.lifetime_id_count(), PREAMBLE_ID_LIFETIME_MAX_COUNT);
            let bundles = bundled::definitions().unwrap();
            let result = store
                .install_bundled(&bundles, date_parse(EPOCH).unwrap(), None)
                .await
                .unwrap();
            assert_eq!(
                result,
                BundledPreambleInstallResult {
                    installed: 0,
                    deferred: bundles.len(),
                    deferred_retirements: 0,
                    revision_exhausted: false
                }
            );
            let snapshot = store.snapshot();
            assert_eq!(snapshot.revision, 6);
            assert!(snapshot.preambles.is_empty());
            assert_eq!(store.lifetime_id_count(), PREAMBLE_ID_LIFETIME_MAX_COUNT);
            let disk = json::parse(&fs::read_to_string(&path).await.unwrap()).unwrap();
            let retired_ids = disk["retiredPreambleIds"].as_array().unwrap();
            assert_eq!(retired_ids.len(), PREAMBLE_ID_LIFETIME_MAX_COUNT);
            assert_eq!(retired_ids.last().unwrap(), &json!(CLI_CAPTAIN_ID));
        })
        .await;
}

#[tokio::test]
async fn script_opt_in_adds_manual_preambles_once_and_respects_retirement() {
    use crate::preambles::setup::install_opt_in_script_preambles;
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let workspace = root.path().to_str().unwrap();
            let clock = ManualClock::new(0);
            let store = initialize_preamble_store(workspace, &clock, None)
                .await
                .unwrap();
            let disabled = store.snapshot();
            install_opt_in_script_preambles(&store, &clock, false, None)
                .await
                .unwrap();
            assert_eq!(store.snapshot(), disabled);
            install_opt_in_script_preambles(&store, &clock, true, None)
                .await
                .unwrap();
            let enabled = store.snapshot();
            assert_eq!(enabled.preambles.len(), disabled.preambles.len() + 4);
            assert_eq!(
                &enabled.preambles[..disabled.preambles.len()],
                disabled.preambles.as_slice()
            );
            let [marker, manager, amp, captain] = &enabled.preambles[disabled.preambles.len()..]
            else {
                panic!("missing opt-in preambles")
            };
            assert_eq!(marker.id, bundled::SCRIPT_PREAMBLE_ID);
            assert!(marker.definition.script.is_none());
            assert!(!marker.definition.enabled);
            assert_eq!(captain.id, "8d6b8e31-42c6-48e5-9f31-2f3e60b7a8c4");
            assert_eq!(captain.definition.title, "Garcon: Captain");
            for (entry, name) in [
                (manager, "Garcon Manager"),
                (amp, "Garcon Amp"),
                (captain, "Garcon Captain"),
            ] {
                let definition = &entry.definition;
                assert!(!definition.enabled);
                assert_eq!(definition.scope, PreambleScope::Global);
                assert!(definition.content.is_empty());
                assert_eq!(definition.script.as_ref().unwrap().library().name, name);
            }
            let mut edit = amp.definition.clone();
            edit.title = "My specialists".into();
            store
                .update(
                    amp.id.clone(),
                    edit,
                    CatalogTimestamp::fixture(EPOCH),
                    enabled.revision,
                    || Ok(()),
                    no_references(),
                )
                .await
                .unwrap();
            let edited = store.snapshot();
            let restarted = initialize_preamble_store(workspace, &clock, None)
                .await
                .unwrap();
            install_opt_in_script_preambles(&restarted, &clock, true, None)
                .await
                .unwrap();
            assert_eq!(restarted.snapshot(), edited);
            for entry in [marker, manager, captain] {
                restarted
                    .remove(
                        entry.id.clone(),
                        restarted.snapshot().revision,
                        no_references(),
                    )
                    .await
                    .unwrap();
            }
            let retired = restarted.snapshot();
            install_opt_in_script_preambles(&restarted, &clock, true, None)
                .await
                .unwrap();
            assert_eq!(restarted.snapshot(), retired);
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
                (
                    install.installed,
                    install.deferred,
                    install.deferred_retirements,
                    install.revision_exhausted
                ),
                (1, bundles.len() - 1, 0, false)
            );
            assert_eq!(store.snapshot().revision, 10);
            assert_eq!(store.snapshot().preambles.last().unwrap().id, bundles[0].id);
            assert_eq!(
                &store.snapshot().preambles[..entries.len()],
                entries.as_slice()
            );
            let full = store.install_bundled(&bundles, now, None).await.unwrap();
            assert_eq!(
                (
                    full.installed,
                    full.deferred,
                    full.deferred_retirements,
                    full.revision_exhausted
                ),
                (0, bundles.len() - 1, 0, false)
            );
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
                "c41c23ad39aaab9a2680f911296486edf0571210542e5f04f35fa5fa2aa4663e"
            );
            assert_eq!(store.lifetime_id_count(), 6);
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
                "c9aaca3360b1f7963eeeba481fa8940aa8046c8962e176ce555843b41f6df142"
            );
            assert_eq!(reopened.lifetime_id_count(), 7);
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
            assert_eq!(json::as_number(&migrated["version"]), Some(2.0));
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
    assert!(parse_active(&json!([invalid])).is_err());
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
            assert!(std::ptr::eq(original.library(), retained.library()));
            let reopened = PreambleStore::open(root.path()).await.unwrap().snapshot();
            assert_eq!(after, reopened);
            let restored = reopened.preambles[0].definition.script.as_ref().unwrap();
            assert!(!std::ptr::eq(original.library(), restored.library()));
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
