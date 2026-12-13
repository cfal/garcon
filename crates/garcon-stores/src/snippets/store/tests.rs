use std::path::Path;

use garcon_base::json_file_store::{AtomicWriteFailure, WriteFileError};
use serde_json::json;
use tokio::{sync::Notify, task::LocalSet};

use super::*;
use crate::revisioned_catalog::MAX_REVISION;

const EPOCH: &str = "2026-11-28T10:20:30.000Z";

fn snippet(id: &str, short_name: &str) -> Snippet {
    Snippet {
        id: id.into(),
        definition: SnippetDefinitionInput {
            short_name: short_name.into(),
            template: "Synthetic {{arguments}}".into(),
            default_arguments: "default".into(),
        },
        created_at: EPOCH.into(),
        updated_at: EPOCH.into(),
    }
}

fn code(error: impl Into<Box<dyn Error>>) -> SnippetErrorCode {
    let error: Box<dyn Error> = error.into();
    error.downcast_ref::<SnippetDomainError>().unwrap().code
}

#[tokio::test]
async fn original_and_rust_read_each_others_sorted_catalog_writes() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let path = root.path().join("snippets.json");
                std::fs::write(&path, include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/snippets-disk-seed.json"))).unwrap();
                let bun: Value = garcon_js::json::from_str(r#"{"snapshot":{"revision":2,"snippets":[{"id":"original-2","shortName":"example2","template":"Synthetic {{arguments}}","defaultArguments":"argument-2","createdAt":"2026-11-28T10:20:30.000Z","updatedAt":"2026-11-28T10:20:30.000Z"},{"id":"original-10","shortName":"example10","template":"Synthetic {{arguments}}","defaultArguments":"argument-10","createdAt":"2026-11-28T10:20:30.000Z","updatedAt":"2026-11-28T10:20:30.000Z"}]}}"#).unwrap();
            let store = SnippetStore::open(root.path().to_str().unwrap())
                .await
                .unwrap();
            let snapshot = store.snapshot();
            assert_eq!(serde_json::to_value(&snapshot).unwrap(), bun["snapshot"]);
            assert_eq!(snapshot.snippets[0].id, "original-2");
            assert_eq!(snapshot.snippets[1].id, "original-10");
            store.remove("original-2".into(), 2).await.unwrap();
            store
                .create(snippet("rust", "example3"), 3, || Ok(()))
                .await
                .unwrap();
            assert_eq!(store.snapshot().snippets[0].id, "rust");
            let mut definition = store.get_by_short_name("example3").unwrap().definition;
            definition.short_name = "example12".into();
            store
                .update(
                    "rust".into(),
                    definition,
                    CatalogTimestamp::fixture(EPOCH),
                    4,
                    || Ok(()),
                )
                .await
                .unwrap();
            let rust = store.snapshot();
            assert_eq!(rust.revision, 5);
            assert_eq!(rust.snippets[0].id, "original-10");
            assert_eq!(rust.snippets[1].updated_at, "2026-11-28T10:20:30.001Z");
            let read: Value = garcon_js::json::from_str(r#"{"snapshot":{"revision":5,"snippets":[{"id":"original-10","shortName":"example10","template":"Synthetic {{arguments}}","defaultArguments":"argument-10","createdAt":"2026-11-28T10:20:30.000Z","updatedAt":"2026-11-28T10:20:30.000Z"},{"id":"rust","shortName":"example12","template":"Synthetic {{arguments}}","defaultArguments":"default","createdAt":"2026-11-28T10:20:30.000Z","updatedAt":"2026-11-28T10:20:30.001Z"}]}}"#).unwrap();
            assert_eq!(serde_json::to_value(rust).unwrap(), read["snapshot"]);
            let disk = fs::read_to_string(root.path().join("snippets.json"))
                .await
                .unwrap();
            assert!(disk.ends_with("}\n"));
            let reopened = SnippetStore::open(root.path().to_str().unwrap()).await.unwrap();
            assert_eq!(serde_json::to_value(reopened.snapshot()).unwrap(), read["snapshot"]);
            let disk: Value = garcon_js::json::from_str(&disk).unwrap();
            assert_eq!(disk["version"], 2);
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let mode = fs::metadata(root.path().join("snippets.json"))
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
async fn migration_skips_invalid_and_duplicate_entries_and_initializes_blank_arguments() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("snippets.json");
    let old = json!({"version":1,"revision":9,"snippets":[
        {"id":"old","shortName":"old10","template":"Synthetic","createdAt":EPOCH,"updatedAt":EPOCH},
        {"id":"new","shortName":"old2","template":"Echo {{arguments}}","defaultArguments":"discard me","createdAt":EPOCH,"updatedAt":EPOCH},
        {"id":"dup","shortName":"old10","template":"Ignored","createdAt":EPOCH,"updatedAt":EPOCH},
        {"id":"old","shortName":"xyz","template":"Ignored","createdAt":EPOCH,"updatedAt":EPOCH},
        {"id":"invalid","shortName":"BAD NAME","template":"Ignored","createdAt":EPOCH,"updatedAt":EPOCH},
        null,
    ]});
    fs::write(&path, serde_json::to_vec(&old).unwrap())
        .await
        .unwrap();
    let store = SnippetStore::open(root.path().to_str().unwrap())
        .await
        .unwrap();
    let snapshot = store.snapshot();
    assert_eq!(snapshot.revision, 9);
    assert_eq!(snapshot.snippets.len(), 2);
    assert_eq!(snapshot.snippets[0].id, "new");
    assert_eq!(snapshot.snippets[1].id, "old");
    assert!(
        snapshot
            .snippets
            .iter()
            .all(|snippet| snippet.definition.default_arguments.is_empty())
    );
    let disk: Value = json::from_slice(&fs::read(&path).await.unwrap()).unwrap();
    assert_eq!(disk["version"], 2);
    assert_eq!(disk["revision"], 9);
    assert_eq!(
        disk["snippets"],
        serde_json::to_value(snapshot.snippets).unwrap()
    );
}

#[tokio::test]
async fn migration_never_accepts_a_malformed_short_name_after_projection() {
    let rust = tempfile::tempdir().unwrap();
    let source = r#"{"version":1,"revision":3,"snippets":[{"id":"bad","shortName":"bad\ud800","template":"Synthetic","createdAt":"2026-11-28T10:20:30.000Z","updatedAt":"2026-11-28T10:20:30.000Z"},{"id":"good","shortName":"valid","template":"Fixture","createdAt":"2026-11-28T10:20:30.000Z","updatedAt":"2026-11-28T10:20:30.000Z"}]}"#;
    let rust_path = rust.path().join("snippets.json");
    fs::write(&rust_path, source).await.unwrap();
    let store = SnippetStore::open(rust.path().to_str().unwrap())
        .await
        .unwrap();
    let snapshot = store.snapshot();
    assert_eq!(snapshot.snippets.len(), 1);
    assert_eq!(snapshot.snippets[0].id, "good");
    assert_eq!(
        fs::read_to_string(&rust_path).await.unwrap(),
        concat!(
            r#"{
  "version": 2,
  "revision": 3,
  "snippets": [
    {
      "id": "good",
      "shortName": "valid",
      "template": "Fixture",
      "defaultArguments": "",
      "createdAt": "2026-11-28T10:20:30.000Z",
      "updatedAt": "2026-11-28T10:20:30.000Z"
    }
  ]
}"#,
            "\n"
        )
    );
}

#[tokio::test]
async fn count_and_revision_limits_do_not_rewrite_the_catalog() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let path = root.path().join("snippets.json");
            let entries: Vec<_> = (0..SNIPPET_MAX_COUNT)
                .map(|number| {
                    let name = format!("snippet{number}");
                    snippet(&name, &name)
                })
                .collect();
            for (revision, error) in [
                (0, SnippetErrorCode::LIMIT_REACHED),
                (MAX_REVISION, SnippetErrorCode::REVISION_EXHAUSTED),
            ] {
                let mut value = json!({"version":2,"revision":revision,"snippets":entries});
                let original = serde_json::to_vec(&value).unwrap();
                fs::write(&path, &original).await.unwrap();
                let store = SnippetStore::open(root.path().to_str().unwrap())
                    .await
                    .unwrap();
                assert_eq!(
                    code(
                        store
                            .create(snippet("new", "new"), revision, || Ok(()))
                            .await
                            .unwrap_err()
                    ),
                    error
                );
                assert_eq!(fs::read(&path).await.unwrap(), original);
                value["snippets"]
                    .as_array_mut()
                    .unwrap()
                    .push(serde_json::to_value(snippet("new", "new")).unwrap());
                fs::write(&path, serde_json::to_vec(&value).unwrap())
                    .await
                    .unwrap();
                let error = SnippetStore::open(root.path().to_str().unwrap())
                    .await
                    .err()
                    .unwrap();
                assert_eq!(
                    error.to_string(),
                    format!("snippets.json exceeds the maximum of {SNIPPET_MAX_COUNT} snippets")
                );
            }
        })
        .await;
}

#[tokio::test]
async fn revision_conflicts_precede_name_checks_and_rejected_writes_leave_disk_alone() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let path = root.path().join("snippets.json");
            let store = SnippetStore::open(root.path().to_str().unwrap())
                .await
                .unwrap();
            assert_eq!(store.snapshot().revision, 0);
            assert!(!path.exists());
            store
                .create(snippet("first", "catalog"), 0, || Ok(()))
                .await
                .unwrap();
            let bytes = fs::read(&path).await.unwrap();
            let first = store.get_by_short_name("catalog").unwrap();
            let error: Box<dyn std::error::Error> = store
                .create(snippet("second", "catalog"), 0, || {
                    panic!("do not check name for stale requests")
                })
                .await
                .unwrap_err()
                .into();
            assert_eq!(
                error.downcast_ref::<SnippetDomainError>().unwrap().code,
                SnippetErrorCode::REVISION_CONFLICT
            );
            assert!(
                error
                    .downcast_ref::<SnippetDomainError>()
                    .unwrap()
                    .retryable
            );
            assert_eq!(
                code(
                    store
                        .create(snippet("second", "catalog"), 1, || panic!(
                            "do not check a locally used name"
                        ))
                        .await
                        .unwrap_err()
                ),
                SnippetErrorCode::NAME_CONFLICT
            );
            assert_eq!(
                code(
                    store
                        .create(snippet("first", "other"), 1, || Ok(()))
                        .await
                        .unwrap_err()
                ),
                SnippetErrorCode::VALIDATION_FAILED
            );
            assert_eq!(
                code(store.remove("absent".into(), 1).await.unwrap_err()),
                SnippetErrorCode::NOT_FOUND
            );
            assert_eq!(store.snapshot().snippets, [first]);
            assert_eq!(fs::read(&path).await.unwrap(), bytes);
        })
        .await;
}

struct FaultWriter {
    rename: bool,
    started: Notify,
    finished: Notify,
}

#[async_trait::async_trait(?Send)]
impl AtomicBytesWriter for FaultWriter {
    async fn write_bytes(
        &self,
        path: &Path,
        payload: &[u8],
    ) -> std::result::Result<(), AtomicWriteFailure> {
        self.started.notify_one();
        self.finished.notified().await;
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
async fn holds_the_mutation_lock_after_cancellation_and_fences_uncertain_writes() {
    LocalSet::new()
        .run_until(async {
            for rename in [false, true] {
                let root = tempfile::tempdir().unwrap();
                let dir = root.path().to_str().unwrap();
                let writer = Rc::new(FaultWriter {
                    rename,
                    started: Notify::new(),
                    finished: Notify::new(),
                });
                let store = SnippetStore::open_with_writer(dir, writer.clone())
                    .await
                    .unwrap();
                let first = tokio::task::spawn_local({
                    let store = store.clone();
                    async move { store.create(snippet("new", "new"), 0, || Ok(())).await }
                });
                writer.started.notified().await;
                first.abort();
                assert!(first.await.unwrap_err().is_cancelled());
                let pending = tokio::task::spawn_local({
                    let store = store.clone();
                    async move { store.remove("absent".into(), 0).await }
                });
                tokio::task::yield_now().await;
                assert!(!pending.is_finished());
                writer.finished.notify_one();
                let expected_error = if rename {
                    SnippetErrorCode::CATALOG_SAVE_UNKNOWN
                } else {
                    SnippetErrorCode::NOT_FOUND
                };
                assert_eq!(code(pending.await.unwrap().unwrap_err()), expected_error);
                assert_eq!(store.snapshot().revision, u64::from(rename));
                let restarted = SnippetStore::open(dir).await.unwrap();
                assert_eq!(store.snapshot(), restarted.snapshot());
            }
        })
        .await;
}

fn plain_snippet(id: &str, name: &str) -> Snippet {
    let mut row = snippet(id, name);
    row.definition.template = format!("Template {id}");
    row.definition.default_arguments.clear();
    row
}

fn version_one_row(row: Snippet) -> Value {
    let mut row = serde_json::to_value(row).unwrap();
    row.as_object_mut().unwrap().remove("defaultArguments");
    row
}

async fn seed(root: &Path, file: Value) -> Vec<u8> {
    let bytes = serde_json::to_vec(&file).unwrap();
    fs::write(root.join("snippets.json"), &bytes).await.unwrap();
    bytes
}

async fn open(root: &Path) -> Result<Rc<SnippetStore>> {
    SnippetStore::open(root.to_str().unwrap()).await
}

fn catalog_rows(count: usize) -> Vec<Snippet> {
    (0..count)
        .map(|n| plain_snippet(&format!("snippet-{n}"), &format!("item-{n}")))
        .collect()
}

async fn assert_private_file(path: &Path) {
    let metadata = fs::metadata(path).await.unwrap();
    assert!(metadata.is_file());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(metadata.permissions().mode() & 0o777, 0o600);
    }
}

#[tokio::test]
async fn persists_sorted_mutations_private_permissions_and_revision_conflicts() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let store = open(root.path()).await.unwrap();
            let a = plain_snippet("a", "a");
            let mut b = plain_snippet("b", "b");
            store.create(b.clone(), 0, || Ok(())).await.unwrap();
            store.create(a.clone(), 1, || Ok(())).await.unwrap();
            b.definition.short_name = "c".into();
            b.definition.template = "Updated".into();
            b.updated_at = "2026-11-29T10:20:30.000Z".into();
            store
                .update(
                    b.id.clone(),
                    b.definition.clone(),
                    CatalogTimestamp::fixture(&b.updated_at),
                    2,
                    || Ok(()),
                )
                .await
                .unwrap();
            let failure: Box<dyn std::error::Error> =
                store.remove(a.id.clone(), 2).await.unwrap_err().into();
            let failure = failure.downcast_ref::<SnippetDomainError>().unwrap();
            assert_eq!(
                (failure.code, failure.status, failure.retryable),
                (SnippetErrorCode::REVISION_CONFLICT, 409, true)
            );
            let snippets = vec![a, b];
            assert_eq!(
                store.snapshot(),
                SnippetsSnapshot {
                    revision: 3,
                    snippets: snippets.clone()
                }
            );
            let path = root.path().join("snippets.json");
            assert_private_file(&path).await;
            let bytes = fs::read(path).await.unwrap();
            assert_eq!(
                json::from_slice::<Value>(&bytes).unwrap(),
                json!({"version":2,"revision":3,"snippets":snippets})
            );
        })
        .await;
}

#[tokio::test]
async fn keeps_each_snippet_update_timestamp_strictly_monotonic() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let store = open(root.path()).await.unwrap();
            let original = plain_snippet("a", "a");
            store.create(original.clone(), 0, || Ok(())).await.unwrap();
            let mut patch = original.definition;
            patch.template = "Updated".into();
            store
                .update(
                    original.id,
                    patch,
                    CatalogTimestamp::fixture(&original.updated_at),
                    1,
                    || Ok(()),
                )
                .await
                .unwrap();
            assert_eq!(
                store.snapshot().snippets[0].updated_at,
                "2026-11-28T10:20:30.001Z"
            );
        })
        .await;
}

#[tokio::test]
async fn enforces_name_uniqueness() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let store = open(root.path()).await.unwrap();
            store
                .create(plain_snippet("a", "review"), 0, || Ok(()))
                .await
                .unwrap();
            let failure = store
                .create(plain_snippet("b", "review"), 1, || Ok(()))
                .await
                .unwrap_err();
            assert_eq!(code(failure), SnippetErrorCode::NAME_CONFLICT);
            assert_eq!(store.snapshot().snippets, [plain_snippet("a", "review")]);
        })
        .await;
}

#[tokio::test]
async fn sorts_loaded_snippets_in_case_insensitive_alphanumeric_order() {
    let root = tempfile::tempdir().unwrap();
    let snippets = ["item-10", "zulu", "item-2", "alpha"].map(|name| plain_snippet(name, name));
    seed(
        root.path(),
        json!({"version":2,"revision":3,"snippets":snippets}),
    )
    .await;
    let store = open(root.path()).await.unwrap();
    let names: Vec<_> = store
        .snapshot()
        .snippets
        .into_iter()
        .map(|row| row.definition.short_name)
        .collect();
    assert_eq!(names, ["alpha", "item-2", "item-10", "zulu"]);
}

#[tokio::test]
async fn atomically_migrates_valid_version_one_rows_without_changing_logical_metadata() {
    let root = tempfile::tempdir().unwrap();
    let row = plain_snippet("a", "review");
    seed(root.path(), json!({"version":1,"revision":3,"snippets":[
        version_one_row(row.clone()), version_one_row(plain_snippet("b", "review")), {"invalid":true}
    ]})).await;
    let path = root.path().join("snippets.json");
    let store = open(root.path()).await.unwrap();
    assert_eq!(
        store.snapshot(),
        SnippetsSnapshot {
            revision: 3,
            snippets: vec![row.clone()]
        }
    );
    let migrated = fs::read(&path).await.unwrap();
    assert_eq!(
        json::from_slice::<Value>(&migrated).unwrap(),
        json!({"version":2,"revision":3,"snippets":[row]})
    );
    assert_private_file(&path).await;
    assert_eq!(
        open(root.path()).await.unwrap().snapshot(),
        store.snapshot()
    );
    assert_eq!(fs::read(path).await.unwrap(), migrated);
}

#[tokio::test]
async fn strictly_decodes_version_two_defaults() {
    let root = tempfile::tempdir().unwrap();
    let mut valid = snippet("valid", "valid");
    valid.definition.default_arguments = "API".into();
    let mut unused = plain_snippet("unused", "unused");
    unused.definition.default_arguments = "unused".into();
    seed(
        root.path(),
        json!({"version":2,"revision":4,"snippets":[
            valid, version_one_row(plain_snippet("missing", "missing")), unused
        ]}),
    )
    .await;
    assert_eq!(
        open(root.path()).await.unwrap().snapshot(),
        SnippetsSnapshot {
            revision: 4,
            snippets: vec![valid]
        }
    );
}

#[tokio::test]
async fn keeps_version_one_intact_when_its_migration_write_fails() {
    let root = tempfile::tempdir().unwrap();
    let bytes = seed(
        root.path(),
        json!({"version":1,"revision":2,"snippets":[
            version_one_row(plain_snippet("review", "review"))
        ]}),
    )
    .await;
    let id: fn() -> uuid::Uuid = uuid::Uuid::nil;
    let blocked = root.path().join(format!(
        ".snippets.json.{}.{}.tmp",
        std::process::id(),
        id()
    ));
    fs::create_dir(&blocked).await.unwrap();
    let writer = Rc::new(JsonFileStore::new(garcon_js::SystemClock, id));
    let error: Box<dyn std::error::Error> =
        SnippetStore::open_with_writer(root.path().to_str().unwrap(), writer)
            .await
            .err()
            .expect("blocked migration must fail")
            .into();
    assert!(matches!(
        error.downcast_ref::<WriteFileError>(),
        Some(WriteFileError::Io(_))
    ));
    assert_eq!(
        fs::read(root.path().join("snippets.json")).await.unwrap(),
        bytes
    );
    assert!(blocked.is_dir());
}

#[tokio::test]
async fn rejects_future_file_versions_instead_of_reinterpreting_them() {
    let root = tempfile::tempdir().unwrap();
    let bytes = seed(root.path(), json!({"version":3,"revision":0,"snippets":[]})).await;
    let error = open(root.path())
        .await
        .err()
        .expect("future version must fail");
    assert_eq!(error.to_string(), "Unsupported snippets.json version: 3");
    assert_eq!(
        fs::read(root.path().join("snippets.json")).await.unwrap(),
        bytes
    );
}

#[tokio::test]
async fn enforces_the_count_limit_without_changing_the_loaded_snapshot() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let snippets = catalog_rows(100);
            let bytes = seed(
                root.path(),
                json!({"version":2,"revision":7,"snippets":snippets}),
            )
            .await;
            let store = open(root.path()).await.unwrap();
            let error = store
                .create(plain_snippet("overflow", "overflow"), 7, || Ok(()))
                .await
                .unwrap_err();
            assert_eq!(code(error), SnippetErrorCode::LIMIT_REACHED);
            assert_eq!(
                store.snapshot(),
                SnippetsSnapshot {
                    revision: 7,
                    snippets
                }
            );
            assert_eq!(
                fs::read(root.path().join("snippets.json")).await.unwrap(),
                bytes
            );
        })
        .await;
}

#[tokio::test]
async fn rejects_an_over_cap_file_instead_of_truncating_persisted_snippets() {
    let root = tempfile::tempdir().unwrap();
    let snippets: Vec<_> = catalog_rows(101).into_iter().map(version_one_row).collect();
    let bytes = seed(
        root.path(),
        json!({"version":1,"revision":7,"snippets":snippets}),
    )
    .await;
    let error = open(root.path())
        .await
        .err()
        .expect("over-cap file must fail");
    assert_eq!(
        error.to_string(),
        "snippets.json exceeds the maximum of 100 snippets"
    );
    assert_eq!(
        fs::read(root.path().join("snippets.json")).await.unwrap(),
        bytes
    );
}

#[tokio::test]
async fn rejects_a_mutation_before_a_safe_revision_would_overflow() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let revision = 9_007_199_254_740_991;
            let bytes = seed(
                root.path(),
                json!({"version":2,"revision":revision,"snippets":[]}),
            )
            .await;
            let store = open(root.path()).await.unwrap();
            let error: Box<dyn std::error::Error> = store
                .create(plain_snippet("a", "a"), revision, || Ok(()))
                .await
                .unwrap_err()
                .into();
            let error = error.downcast_ref::<SnippetDomainError>().unwrap();
            assert_eq!(
                (error.code, error.status, error.retryable),
                (SnippetErrorCode::REVISION_EXHAUSTED, 409, false)
            );
            assert_eq!(
                store.snapshot(),
                SnippetsSnapshot {
                    revision,
                    snippets: vec![]
                }
            );
            assert_eq!(
                fs::read(root.path().join("snippets.json")).await.unwrap(),
                bytes
            );
        })
        .await;
}

#[tokio::test]
async fn keeps_the_in_memory_snapshot_unchanged_when_an_atomic_write_fails() {
    LocalSet::new().run_until(async {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("snippets.json");
        let store = open(root.path()).await.unwrap();
        fs::create_dir(&path).await.unwrap();
        let error: Box<dyn std::error::Error> = store.create(plain_snippet("a", "a"), 0, || Ok(())).await.unwrap_err().into();
        assert!(matches!(error.downcast_ref::<WriteFileError>(), Some(WriteFileError::Atomic(error)) if !error.renamed));
        assert_eq!(store.snapshot(), SnippetsSnapshot { revision: 0, snippets: vec![] });
        assert!(path.is_dir());
    }).await;
}

#[tokio::test]
async fn installs_the_candidate_and_fences_mutations_after_a_post_rename_failure() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let original = plain_snippet("a", "before");
            seed(
                root.path(),
                json!({"version":2,"revision":1,"snippets":[original]}),
            )
            .await;
            let writer = Rc::new(FaultWriter {
                rename: true,
                started: Notify::new(),
                finished: Notify::new(),
            });
            let store =
                SnippetStore::open_with_writer(root.path().to_str().unwrap(), writer.clone())
                    .await
                    .unwrap();
            let mut candidate = original;
            candidate.definition.short_name = "after".into();
            candidate.definition.template = "Updated".into();
            candidate.updated_at = "2026-11-29T10:20:30.000Z".into();
            writer.finished.notify_one();
            let error: Box<dyn std::error::Error> = store
                .update(
                    candidate.id.clone(),
                    candidate.definition.clone(),
                    CatalogTimestamp::fixture(&candidate.updated_at),
                    1,
                    || Ok(()),
                )
                .await
                .unwrap_err()
                .into();
            assert!(error.is::<SnippetCatalogCommittedUnknownError>());
            assert_eq!(
                store.snapshot(),
                SnippetsSnapshot {
                    revision: 2,
                    snippets: vec![candidate]
                }
            );
            let error = store
                .create(plain_snippet("b", "b"), 2, || {
                    panic!("fenced before validation")
                })
                .await
                .unwrap_err();
            assert_eq!(code(error), SnippetErrorCode::CATALOG_SAVE_UNKNOWN);
            let reopened = open(root.path()).await.unwrap();
            assert_eq!(reopened.snapshot(), store.snapshot());
            reopened
                .create(plain_snippet("b", "b"), 2, || Ok(()))
                .await
                .unwrap();
        })
        .await;
}

#[tokio::test]
async fn keeps_a_post_rename_snippet_name_reserved_across_catalogs() {
    use crate::snippets::service::service_tests::{
        Fixture, assert_preamble_conflict, assert_snippet_error, definition, preamble_definition,
    };
    use garcon_contract::snippets::SnippetsInvalidationReason::{Created, Updated};

    struct SyncFailure;

    #[async_trait::async_trait(?Send)]
    impl AtomicBytesWriter for SyncFailure {
        async fn write_bytes(
            &self,
            path: &Path,
            payload: &[u8],
        ) -> std::result::Result<(), AtomicWriteFailure> {
            JsonFileStore::default().write_bytes(path, payload).await?;
            let parsed: Value = garcon_js::json::from_slice(payload).unwrap();
            if parsed["revision"] == 2 {
                Err(AtomicWriteFailure::new(
                    true,
                    "injected directory sync failure".into(),
                ))
            } else {
                Ok(())
            }
        }
    }

    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let store =
                SnippetStore::open_with_writer(root.path().to_str().unwrap(), Rc::new(SyncFailure))
                    .await
                    .unwrap();
            let f = Fixture::new(root.path(), store.clone()).await;
            let initial = f
                .service
                .create(0, &definition("before", "Snippet", ""))
                .await
                .unwrap();
            let error = f
                .service
                .update(
                    1,
                    &initial.snippets[0].id,
                    &definition("shared", "Updated", ""),
                )
                .await
                .unwrap_err();
            assert_snippet_error(error, SnippetErrorCode::CATALOG_SAVE_UNKNOWN, 503);
            assert_eq!(store.snapshot().snippets[0].definition.short_name, "shared");
            assert_eq!(f.events(), [(Created, 1), (Updated, 2)]);
            let error = f
                .preambles
                .create(0, &preamble_definition("shared"))
                .await
                .unwrap_err();
            assert_preamble_conflict(error);
        })
        .await;
}
