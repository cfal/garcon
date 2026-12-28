use super::*;

const A: &str = LOCAL;
const B: &str = REMOTE;
const C: &str = "936903ad-8b98-43eb-a7d4-c17ce0dc18d8";

struct Catalog(tempfile::TempDir);

impl Catalog {
    fn new() -> Self {
        Self(tempfile::tempdir().unwrap())
    }

    fn workspace(&self) -> &str {
        self.0.path().to_str().unwrap()
    }

    fn file(&self) -> std::path::PathBuf {
        self.0.path().join("preambles.json")
    }

    async fn bytes(&self) -> Vec<u8> {
        fs::read(self.file()).await.unwrap()
    }

    async fn disk(&self) -> Value {
        let mut value: Value = json::from_slice(&self.bytes().await).unwrap();
        if value["version"] == 3 {
            for row in value["preambles"].as_array_mut().unwrap() {
                let body = fs::read_to_string(
                    self.0
                        .path()
                        .join("preambles")
                        .join(row["id"].as_str().unwrap())
                        .join("content.txt"),
                )
                .await
                .unwrap();
                row.as_object_mut().unwrap().remove("sha256").unwrap();
                assert_eq!(row.as_object_mut().unwrap().remove("kind").unwrap(), "text");
                row["content"] = body.into();
            }
        }
        value
    }

    async fn seed(&self, file: Value) -> Vec<u8> {
        let bytes = serde_json::to_vec(&file).unwrap();
        fs::write(self.file(), &bytes).await.unwrap();
        bytes
    }

    async fn open(&self) -> Rc<PreambleStore> {
        PreambleStore::open(self.workspace()).await.unwrap()
    }

    async fn reject_open(&self, message: &str) {
        let error = PreambleStore::open(self.workspace())
            .await
            .err()
            .expect("invalid file must fail");
        assert!(error.to_string().contains(message), "{error}");
    }
}

fn bundle(id: &str) -> BundledPreambleDefinition {
    let mut definition = preamble(id).definition;
    definition.enabled = false;
    BundledPreambleDefinition {
        id: id.into(),
        definition,
    }
}

fn installed(id: &str) -> Preamble {
    Preamble {
        definition: bundle(id).definition,
        ..preamble(id)
    }
}

fn legacy_row(id: &str) -> Value {
    let mut row = serde_json::to_value(preamble(id)).unwrap();
    let fields = row.as_object_mut().unwrap();
    fields.remove("agentIds");
    fields.remove("tagFilter");
    row
}

fn snapshot(revision: u64, preambles: Vec<Preamble>) -> PreamblesSnapshot {
    PreamblesSnapshot {
        restorable_preambles: Default::default(),
        revision,
        preambles,
    }
}

#[tokio::test]
async fn installs_missing_bundled_preambles_in_one_revision_and_makes_restart_reconciliation_a_no_op()
 {
    run_local(async {
        let catalog = Catalog::new();
        let store = catalog.open().await;
        let definitions = [bundle(A), bundle(B)];
        let at = date_parse(EPOCH).unwrap();
        assert_eq!(
            store.install_bundled(&definitions, at, None).await.unwrap(),
            BundledPreambleInstallResult {
                installed: 2,
                deferred: 0
            }
        );
        let expected = snapshot(1, vec![installed(A), installed(B)]);
        assert_eq!(store.snapshot(), expected);
        let bytes = catalog.bytes().await;
        let reopened = catalog.open().await;
        assert_eq!(
            reopened
                .install_bundled(&definitions, at + 1000, None)
                .await
                .unwrap(),
            BundledPreambleInstallResult {
                installed: 0,
                deferred: 0
            }
        );
        assert_eq!(reopened.snapshot(), expected);
        assert_eq!(catalog.bytes().await, bytes);
    })
    .await;
}

#[tokio::test]
async fn rejects_restoring_a_deleted_bundle_into_a_full_catalog_without_changes() {
    run_local(async {
        let catalog = Catalog::new();
        let deleted = bundled::definitions().unwrap().remove(6);
        let rows: Vec<_> = (0..PREAMBLE_MAX_COUNT)
            .map(|index| preamble(&numbered_id(index)))
            .collect();
        catalog
            .seed(json!({
                "version":2,"revision":7,"preambles":rows,"retiredPreambleIds":[deleted.id]
            }))
            .await;
        let store = catalog.open().await;
        let before = store.snapshot();
        let error = store
            .restore_bundled(
                vec![deleted.id.clone()],
                EPOCH.into(),
                CatalogTimestamp::fixture(EPOCH),
                7,
                no_references(),
            )
            .await
            .unwrap_err();
        assert_eq!(code(error), PreambleErrorCode::LIMIT_REACHED);
        assert_eq!(store.snapshot(), before);
        assert!(
            store
                .snapshot()
                .restorable_preambles
                .iter()
                .any(|entry| { entry.id == deleted.id && entry.deleted })
        );
    })
    .await;
}

#[tokio::test]
async fn restores_a_legacy_retired_id_and_reopens_with_a_lower_legacy_count() {
    run_local(async {
        let catalog = Catalog::new();
        let deleted = bundled::definitions().unwrap().remove(6);
        catalog
            .seed(json!({
                "version":2,"revision":7,"preambles":[],"retiredPreambleIds":[deleted.id]
            }))
            .await;
        let folder = catalog.0.path().join("preambles").join(&deleted.id);
        let foreign = folder.join("data.json");
        fs::create_dir_all(&folder).await.unwrap();
        fs::write(&foreign, "synthetic-data").await.unwrap();
        let store = catalog.open().await;
        let before = store.snapshot();
        let error = store
            .restore_bundled(
                vec![deleted.id.clone()],
                EPOCH.into(),
                CatalogTimestamp::fixture(EPOCH),
                7,
                no_references(),
            )
            .await
            .unwrap_err();
        assert!(error.to_string().contains(&folder.display().to_string()));
        assert_eq!(store.snapshot(), before);
        assert_eq!(
            fs::read_to_string(&foreign).await.unwrap(),
            "synthetic-data"
        );
        fs::remove_dir_all(&folder).await.unwrap();
        store
            .restore_bundled(
                vec![deleted.id.clone()],
                EPOCH.into(),
                CatalogTimestamp::fixture(EPOCH),
                7,
                no_references(),
            )
            .await
            .unwrap();
        assert!(
            store
                .snapshot()
                .preambles
                .iter()
                .any(|entry| entry.id == deleted.id)
        );
        let reopened = catalog.open().await;
        assert!(
            reopened
                .snapshot()
                .preambles
                .iter()
                .any(|entry| entry.id == deleted.id)
        );
        reopened
            .remove(deleted.id.clone(), reopened.revision(), no_references())
            .await
            .unwrap();
        assert!(
            !reopened
                .snapshot()
                .preambles
                .iter()
                .any(|entry| entry.id == deleted.id)
        );
    })
    .await;
}

#[tokio::test]
async fn preserves_active_bundled_edits_and_retired_bundled_ids_while_appending_new_entries() {
    run_local(async {
            let catalog = Catalog::new();
            let mut edited = preamble(A);
            edited.definition.title = "Customized instructions".into();
            catalog
                .seed(
                    json!({"version":2,"revision":7,"preambles":[edited],"retiredPreambleIds":[B]}),
                )
                .await;
            let store = catalog.open().await;
            let result = store
                .install_bundled(
                    &[bundle(A), bundle(B), bundle(C)],
                    date_parse(EPOCH).unwrap(),
                    None,
                )
                .await
                .unwrap();
            assert_eq!(
                result,
                BundledPreambleInstallResult {
                    installed: 1,
                    deferred: 0
                }
            );
            let expected = vec![edited, installed(C)];
            assert_eq!(store.snapshot(), snapshot(8, expected.clone()));
            assert_eq!(
                catalog.disk().await,
                json!({"version":3,"legacyRetiredCount":1,"revision":8,"preambles":expected,"retiredPreambleIds":[B]})
            );
        })
        .await;
}

#[tokio::test]
async fn rejects_duplicate_or_malformed_bundled_definitions_before_writing() {
    let catalog = Catalog::new();
    let store = catalog.open().await;
    let at = date_parse(EPOCH).unwrap();
    let error = store
        .install_bundled(&[bundle(A), bundle(A)], at, None)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("duplicate IDs"));
    let error = store
        .install_bundled(&[bundle("not-a-uuid")], at, None)
        .await
        .unwrap_err();
    assert_eq!(code(error), PreambleErrorCode::VALIDATION_FAILED);
    assert_eq!(store.snapshot(), snapshot(0, vec![]));
    assert_eq!(
        fs::metadata(catalog.file()).await.unwrap_err().kind(),
        std::io::ErrorKind::NotFound
    );
}

#[tokio::test]
async fn migrates_a_valid_version_one_catalog_at_initialization() {
    let catalog = Catalog::new();
    catalog
        .seed(json!({"version":1,"revision":7,"preambles":[legacy_row(A)]}))
        .await;
    let store = catalog.open().await;
    assert_eq!(
        catalog.disk().await,
        json!({"version":3,"revision":7,"preambles":[preamble(A)],"retiredPreambleIds":[]})
    );
    assert_eq!(store.snapshot(), snapshot(7, vec![preamble(A)]));
    assert_eq!(catalog.open().await.snapshot(), store.snapshot());
}

#[tokio::test]
async fn normalizes_legacy_version_two_filters_in_memory_and_persists_them_on_mutation() {
    run_local(async {
        let catalog = Catalog::new();
        let original = catalog.seed(json!({"version":2,"revision":7,"preambles":[legacy_row(A)],"retiredPreambleIds":[]})).await;
        let store = catalog.open().await;
        assert_eq!(store.snapshot(), snapshot(7, vec![preamble(A)]));
        assert_eq!(fs::read(catalog.0.path().join("preambles.v2.json")).await.unwrap(), original);
        store.reorder(vec![A.into()], 7, no_references()).await.unwrap();
        assert_eq!(catalog.disk().await, json!({"version":3,"revision":8,"preambles":[preamble(A)],"retiredPreambleIds":[]}));
    }).await;
}

#[tokio::test]
async fn fails_visibly_on_an_invalid_legacy_id_instead_of_rewriting_it() {
    let catalog = Catalog::new();
    let original = catalog
        .seed(json!({"version":1,"revision":1,"preambles":[preamble("legacy-id")]}))
        .await;
    catalog.reject_open("invalid preamble").await;
    assert_eq!(catalog.bytes().await, original);
}

#[tokio::test]
async fn moves_a_deleted_id_into_tombstones_atomically_and_preserves_it_across_restart() {
    run_local(async {
        let catalog = Catalog::new();
        let store = catalog.open().await;
        store.create(preamble(A), 0, no_references()).await.unwrap();
        store.create(preamble(B), 1, no_references()).await.unwrap();
        store.remove(A.into(), 2, no_references()).await.unwrap();
        assert_eq!(store.snapshot(), snapshot(3, vec![preamble(B)]));
        assert_eq!(catalog.disk().await, json!({"version":3,"revision":3,"preambles":[preamble(B)],"retiredPreambleIds":[A]}));
        let reopened = catalog.open().await;
        assert_eq!(reopened.snapshot(), store.snapshot());
        let error = reopened.create(preamble(A), 3, no_references()).await.unwrap_err();
        assert_eq!(code(error), PreambleErrorCode::ID_COLLISION);
        reopened.create(preamble(C), 3, no_references()).await.unwrap();
        assert_eq!(catalog.disk().await, json!({"version":3,"revision":4,"preambles":[preamble(B),preamble(C)],"retiredPreambleIds":[A]}));
    }).await;
}

fn aliased(id: &str) -> Preamble {
    let mut row = preamble(id);
    row.definition.snippet_short_name = Some("review".into());
    row
}

#[tokio::test]
async fn persists_unique_snippet_aliases_and_removes_an_alias_on_update() {
    run_local(async {
        let catalog = Catalog::new();
        let store = catalog.open().await;
        store.create(aliased(A), 0, no_references()).await.unwrap();
        let error = store
            .create(aliased(B), 1, no_references())
            .await
            .unwrap_err();
        assert_eq!(code(error), PreambleErrorCode::SNIPPET_NAME_CONFLICT);
        assert_eq!(store.snapshot(), snapshot(1, vec![aliased(A)]));
        store
            .update(
                A.into(),
                preamble(A).definition,
                CatalogTimestamp::fixture(EPOCH),
                1,
                || Ok(()),
                no_references(),
            )
            .await
            .unwrap();
        assert_eq!(
            store.snapshot().preambles[0].definition.snippet_short_name,
            None
        );
        store.create(aliased(B), 2, no_references()).await.unwrap();
        let file = catalog.disk().await;
        assert!(file["preambles"][0].get("snippetShortName").is_none());
        assert_eq!(file["preambles"][1]["snippetShortName"], "review");
    })
    .await;
}

#[tokio::test]
async fn rejects_persisted_duplicate_malformed_or_overlapping_tombstones() {
    let catalog = Catalog::new();
    for (active, retired, message) in [
        (vec![], vec![A, A], "invalid retired preamble ID"),
        (vec![], vec![A, "not-a-uuid"], "invalid retired preamble ID"),
        (vec![preamble(A)], vec![A], "both active and retired"),
    ] {
        let bytes = catalog
            .seed(json!({"version":2,"revision":1,"preambles":active,"retiredPreambleIds":retired}))
            .await;
        catalog.reject_open(message).await;
        assert_eq!(catalog.bytes().await, bytes);
    }
}

#[tokio::test]
async fn rejects_persisted_duplicate_snippet_aliases() {
    let catalog = Catalog::new();
    let bytes = catalog.seed(json!({"version":2,"revision":1,"preambles":[aliased(A),aliased(B)],"retiredPreambleIds":[]})).await;
    catalog.reject_open("duplicate snippet short names").await;
    assert_eq!(catalog.bytes().await, bytes);
}

#[tokio::test]
async fn rejects_generated_collisions_against_active_and_retired_ids_without_looping() {
    run_local(async {
        let catalog = Catalog::new();
        let store = catalog.open().await;
        store.create(preamble(A), 0, no_references()).await.unwrap();
        store.create(preamble(B), 1, no_references()).await.unwrap();
        store.remove(B.into(), 2, no_references()).await.unwrap();
        let calls = Rc::new(Cell::new(0));
        let bytes = catalog.bytes().await;
        for id in [A, B] {
            let error = store
                .create_with_generated_id(
                    3,
                    {
                        let calls = calls.clone();
                        move || {
                            calls.set(calls.get() + 1);
                            id.into()
                        }
                    },
                    |_| panic!("a collided identity must not build"),
                    || Ok(()),
                    no_references(),
                )
                .await
                .unwrap_err();
            assert_eq!(code(error), PreambleErrorCode::ID_COLLISION);
        }
        assert_eq!(calls.get(), 2);
        assert_eq!(store.snapshot(), snapshot(3, vec![preamble(A)]));
        assert_eq!(catalog.bytes().await, bytes);
    })
    .await;
}

#[tokio::test]
async fn rejects_malformed_records_at_the_public_store_creation_boundary() {
    run_local(async {
        let catalog = Catalog::new();
        let store = catalog.open().await;
        let mut blank = preamble(A);
        blank.definition.content = "   ".into();
        for row in [preamble("not-a-uuid"), blank] {
            assert_eq!(
                code(store.create(row, 0, no_references()).await.unwrap_err()),
                PreambleErrorCode::VALIDATION_FAILED
            );
        }
        assert_eq!(store.snapshot(), snapshot(0, vec![]));
        assert!(!catalog.file().exists());
    })
    .await;
}

#[tokio::test]
async fn requires_generated_builders_to_preserve_the_assigned_canonical_id() {
    run_local(async {
        let catalog = Catalog::new();
        let store = catalog.open().await;
        for candidate in [B, "malformed"] {
            let error = store
                .create_with_generated_id(
                    0,
                    || A.into(),
                    move |id| {
                        assert_eq!(id, A);
                        preamble(candidate)
                    },
                    || Ok(()),
                    no_references(),
                )
                .await
                .unwrap_err();
            assert_eq!(code(error), PreambleErrorCode::VALIDATION_FAILED);
        }
        assert_eq!(store.snapshot(), snapshot(0, vec![]));
        assert!(!catalog.file().exists());
    })
    .await;
}

fn numbered_id(index: usize) -> String {
    format!("00000000-0000-4000-8000-{index:012}")
}

#[tokio::test]
async fn enforces_the_lifetime_id_ceiling_without_pruning_tombstones() {
    run_local(async {
        let catalog = Catalog::new();
        let active = numbered_id(0);
        let deleted = bundled::definitions().unwrap().remove(6);
        let mut retired: Vec<_> = (1..PREAMBLE_ID_LIFETIME_MAX_COUNT - 1)
            .map(numbered_id)
            .collect();
        retired.push(deleted.id.clone());
        let original = catalog.seed(json!({"version":2,"revision":1,"preambles":[preamble(&active)],"retiredPreambleIds":retired})).await;
        let full = catalog.open().await;
        assert_eq!(full.lifetime_id_count(), PREAMBLE_ID_LIFETIME_MAX_COUNT);
        assert_eq!(code(full.create(preamble(C), 1, no_references()).await.unwrap_err()), PreambleErrorCode::ID_LIFETIME_LIMIT_REACHED);
        assert_eq!(fs::read(catalog.0.path().join("preambles.v2.json")).await.unwrap(), original);
        full.remove(active.clone(), 1, no_references()).await.unwrap();
        retired.push(active);
        assert_eq!(catalog.disk().await, json!({"version":3,"legacyRetiredCount":retired.len()-1,"revision":2,"preambles":[],"retiredPreambleIds":retired}));
        assert_eq!(full.lifetime_id_count(), PREAMBLE_ID_LIFETIME_MAX_COUNT);
        full.restore_bundled(
            vec![deleted.id.clone()],
            EPOCH.into(),
            CatalogTimestamp::fixture(EPOCH),
            2,
            no_references(),
        )
        .await
        .unwrap();
        assert_eq!(full.lifetime_id_count(), PREAMBLE_ID_LIFETIME_MAX_COUNT);
        assert!(
            full.snapshot()
                .preambles
                .iter()
                .any(|entry| entry.id == deleted.id && entry.built_in)
        );
    }).await;
}

#[tokio::test]
async fn fails_closed_when_the_persisted_file_exceeds_the_byte_bound() {
    let catalog = Catalog::new();
    catalog
        .seed(json!({"version":2,"revision":0,"preambles":[],"retiredPreambleIds":[]}))
        .await;
    let length = PREAMBLES_FILE_MAX_BYTES as u64 + 1;
    fs::OpenOptions::new()
        .write(true)
        .open(catalog.file())
        .await
        .unwrap()
        .set_len(length)
        .await
        .unwrap();
    catalog.reject_open("maximum file size").await;
    assert_eq!(fs::metadata(catalog.file()).await.unwrap().len(), length);
}

#[tokio::test]
async fn installs_the_candidate_and_fences_mutations_after_a_post_rename_failure() {
    run_local(async {
        let catalog = Catalog::new();
        catalog
            .seed(
                json!({"version":2,"revision":1,"preambles":[preamble(A)],"retiredPreambleIds":[]}),
            )
            .await;
        catalog.open().await;
        let writer = Rc::new(FaultWriter {
            rename: true,
            write_started: Notify::new(),
            release_write: Notify::new(),
        });
        let store = PreambleStore::open_with_writer(catalog.workspace(), writer.clone())
            .await
            .unwrap();
        writer.release_write.notify_one();
        let error: Box<dyn std::error::Error> = store
            .remove(A.into(), 1, no_references())
            .await
            .unwrap_err()
            .into();
        assert!(error.is::<PreambleCatalogCommittedUnknownError>());
        assert_eq!(store.snapshot(), snapshot(2, vec![]));
        assert_eq!(
            catalog.disk().await,
            json!({"version":3,"revision":2,"preambles":[],"retiredPreambleIds":[A]})
        );
        assert_eq!(
            code(
                store
                    .create(preamble(C), 2, no_references())
                    .await
                    .unwrap_err()
            ),
            PreambleErrorCode::CATALOG_SAVE_UNKNOWN
        );
        let reopened = catalog.open().await;
        assert_eq!(reopened.snapshot(), store.snapshot());
        reopened
            .create(preamble(C), 2, no_references())
            .await
            .unwrap();
        assert_eq!(reopened.snapshot(), snapshot(3, vec![preamble(C)]));
        assert_eq!(catalog.disk().await["retiredPreambleIds"], json!([A]));
    })
    .await;
}

#[tokio::test]
async fn keeps_the_old_snapshot_authoritative_on_a_pre_rename_failure() {
    run_local(async {
        let catalog = Catalog::new();
        catalog
            .seed(
                json!({"version":2,"revision":1,"preambles":[preamble(A)],"retiredPreambleIds":[]}),
            )
            .await;
        catalog.open().await;
        let bytes = catalog.bytes().await;
        let writer = Rc::new(FaultWriter {
            rename: false,
            write_started: Notify::new(),
            release_write: Notify::new(),
        });
        let store = PreambleStore::open_with_writer(catalog.workspace(), writer.clone())
            .await
            .unwrap();
        let before = store.snapshot();
        writer.release_write.notify_one();
        let error = store
            .remove(A.into(), 1, no_references())
            .await
            .unwrap_err();
        assert_eq!(error.to_string(), "simulated rename failure");
        assert_eq!(store.snapshot(), before);
        assert_eq!(catalog.bytes().await, bytes);
    })
    .await;
}
