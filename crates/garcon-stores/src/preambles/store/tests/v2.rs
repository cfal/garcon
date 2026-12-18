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
        json::from_slice(&self.bytes().await).unwrap()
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
        revision,
        preambles,
    }
}

#[tokio::test]
async fn installs_missing_bundled_preambles_in_one_revision_and_makes_restart_reconciliation_a_no_op()
 {
    LocalSet::new()
        .run_until(async {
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
async fn preserves_active_bundled_edits_and_retired_bundled_ids_while_appending_new_entries() {
    LocalSet::new()
        .run_until(async {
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
                json!({"version":2,"revision":8,"preambles":expected,"retiredPreambleIds":[B]})
            );
        })
        .await;
}

fn stock_message() -> Preamble {
    let mut stock = installed("36edcbed-0d64-4d8e-b3df-3f1b1f8602b9");
    stock.definition.title = "Garcon: Inter-chat messages".into();
    stock.definition.content = include_str!("legacy-message-preamble.txt").into();
    stock
}

fn legacy_script() -> Preamble {
    let mut script = installed(bundled::SCRIPT_PREAMBLE_ID);
    script.definition = bundled::script_definition().definition;
    script.definition.title = "Garcon: Script (overlap)".into();
    script
}

#[tokio::test]
async fn unadvanceable_stock_timestamp_preserves_the_entry_without_repeated_writes() {
    LocalSet::new()
        .run_until(async {
            let catalog = Catalog::new();
            let mut script = legacy_script();
            script.updated_at = "+275760-09-13T00:00:00.000Z".into();
            let stock = stock_message();
            catalog
                .seed(json!({
                    "version":2,"revision":1,"preambles":[stock,script],"retiredPreambleIds":[]
                }))
                .await;
            let clock = ManualClock::new(date_parse(EPOCH).unwrap());
            let store = initialize_preamble_store(catalog.workspace(), &clock, None)
                .await
                .unwrap();
            let current = store.snapshot();
            assert_eq!(current.revision, 2);
            assert_eq!(current.preambles[0], script);
            assert_eq!(
                catalog.disk().await["retiredPreambleIds"],
                json!([stock.id])
            );
            let bytes = catalog.bytes().await;
            let reopened = initialize_preamble_store(catalog.workspace(), &clock, None)
                .await
                .unwrap();
            assert_eq!(reopened.snapshot(), current);
            assert_eq!(catalog.bytes().await, bytes);
        })
        .await;
}

#[tokio::test]
async fn exhausted_revision_preserves_stock_and_selections_during_startup() {
    use crate::preambles::selection::resolve_preamble_selection;
    use garcon_contract::preambles::ChatPreambleSelection;

    LocalSet::new()
        .run_until(async {
            let catalog = Catalog::new();
            let stock = stock_message();
            let script = legacy_script();
            let mut entries = vec![stock.clone(), script.clone()];
            for bundle in bundled::definitions().unwrap() {
                entries.push(Preamble {
                    definition: bundle.definition,
                    ..installed(&bundle.id)
                });
            }
            let bytes = catalog
                .seed(json!({
                    "version":2,"revision":MAX_REVISION,"preambles":entries,"retiredPreambleIds":[A]
                }))
                .await;
            let clock = ManualClock::new(date_parse(EPOCH).unwrap());
            let store = initialize_preamble_store(catalog.workspace(), &clock, None)
                .await
                .unwrap();
            let current = store.snapshot();
            assert_eq!(current, snapshot(MAX_REVISION, entries));
            let selection = ChatPreambleSelection {
                revision: 1,
                ordered_preamble_ids: vec![script.id.clone(), stock.id.clone()],
            };
            let resolved = resolve_preamble_selection(&selection, &current, "/repo", None);
            assert_eq!(resolved.eligible, [script, stock]);
            assert!(resolved.unavailable.is_empty());
            let result = store
                .install_bundled(&[bundle(A), bundle(B)], date_parse(EPOCH).unwrap(), None)
                .await
                .unwrap();
            assert_eq!(
                result,
                BundledPreambleInstallResult {
                    installed: 0,
                    deferred: 1
                }
            );
            let error = store
                .create(preamble(B), MAX_REVISION, no_references())
                .await
                .unwrap_err();
            assert_eq!(code(error), PreambleErrorCode::REVISION_EXHAUSTED);
            assert_eq!(catalog.bytes().await, bytes);
        })
        .await;
}

#[tokio::test]
async fn final_revision_applies_stock_maintenance_and_defers_script_installation() {
    LocalSet::new()
        .run_until(async {
            let catalog = Catalog::new();
            let stock = stock_message();
            catalog.seed(json!({
                "version":2,"revision":MAX_REVISION - 1,"preambles":[stock],"retiredPreambleIds":[]
            })).await;
            let at = date_parse(EPOCH).unwrap();
            let clock = ManualClock::new(at);
            let store = initialize_preamble_store(catalog.workspace(), &clock, None)
                .await
                .unwrap();
            let current = store.snapshot();
            assert_eq!(current.revision, MAX_REVISION);
            assert_eq!(
                catalog.disk().await["retiredPreambleIds"],
                json!([stock.id])
            );
            let bytes = catalog.bytes().await;
            let result = store
                .install_bundled(&[bundled::script_definition()], at, None)
                .await
                .unwrap();
            assert_eq!(
                result,
                BundledPreambleInstallResult {
                    installed: 0,
                    deferred: 1
                }
            );
            assert_eq!(store.snapshot(), current);
            assert_eq!(catalog.bytes().await, bytes);
        })
        .await;
}

#[tokio::test]
async fn enabling_stock_alone_preserves_the_selected_entry_across_restart() {
    use crate::preambles::selection::resolve_preamble_selection;
    use garcon_contract::preambles::ChatPreambleSelection;

    LocalSet::new()
        .run_until(async {
            let catalog = Catalog::new();
            let mut enabled = stock_message();
            enabled.definition.enabled = true;
            catalog
                .seed(json!({
                    "version":2,"revision":5,"preambles":[enabled],"retiredPreambleIds":[]
                }))
                .await;
            let selection = ChatPreambleSelection {
                revision: 1,
                ordered_preamble_ids: vec![enabled.id.clone()],
            };
            let clock = ManualClock::new(date_parse(EPOCH).unwrap());
            for _ in 0..2 {
                let store = initialize_preamble_store(catalog.workspace(), &clock, None)
                    .await
                    .unwrap();
                let resolved =
                    resolve_preamble_selection(&selection, &store.snapshot(), "/repo", None);
                assert_eq!(resolved.eligible, [enabled.clone()]);
                assert!(resolved.unavailable.is_empty());
                assert_eq!(catalog.disk().await["retiredPreambleIds"], json!([]));
            }
        })
        .await;
}

#[tokio::test]
async fn stock_refresh_preserves_custom_content_and_ordered_selections_across_restart() {
    use crate::preambles::selection::resolve_preamble_selection;
    use garcon_contract::preambles::ChatPreambleSelection;

    LocalSet::new()
        .run_until(async {
            let catalog = Catalog::new();
            let stock = stock_message();
            let retired = stock.id.as_str();
            let mut edited = installed("3462ad70-c497-4009-b11a-79474dfb292a");
            edited.definition.title = "Garcon: Delegated agents".into();
            edited.definition.content = "Custom instructions".into();
            let mut captain = installed("5eb1abe3-188b-407f-aa9d-4ca4ed065c66");
            captain.definition.title = "Garcon: Captain".into();
            captain.definition.content = "Custom Captain instructions".into();
            let script = legacy_script();
            let other = preamble(A);
            catalog
                .seed(json!({
                    "version":2,"revision":5,"preambles":[edited,stock,script,captain,other],
                    "retiredPreambleIds":[]
                }))
                .await;
            let clock = ManualClock::new(date_parse(EPOCH).unwrap());
            let store = initialize_preamble_store(catalog.workspace(), &clock, None)
                .await
                .unwrap();
            let refreshed = store.snapshot();
            assert_eq!(refreshed.revision, 6);
            assert_eq!(catalog.disk().await["retiredPreambleIds"], json!([retired]));
            let marker = &refreshed.preambles[1];
            assert_eq!(marker.definition, bundled::script_definition().definition);
            assert_eq!(marker.created_at, script.created_at);
            assert!(marker.updated_at > script.updated_at);
            let selection = ChatPreambleSelection {
                revision: 2,
                ordered_preamble_ids: vec![
                    other.id.clone(),
                    retired.into(),
                    edited.id.clone(),
                    captain.id.clone(),
                ],
            };
            let resolved = resolve_preamble_selection(&selection, &refreshed, "/repo", None);
            assert_eq!(resolved.eligible, [other, edited, captain]);
            assert_eq!(resolved.unavailable.len(), 1);
            assert_eq!(resolved.unavailable[0].id, retired);
            let bytes = catalog.bytes().await;
            let restarted = initialize_preamble_store(catalog.workspace(), &clock, None)
                .await
                .unwrap();
            assert_eq!(restarted.snapshot(), refreshed);
            assert_eq!(catalog.bytes().await, bytes);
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
        json!({"version":2,"revision":7,"preambles":[preamble(A)],"retiredPreambleIds":[]})
    );
    assert_eq!(store.snapshot(), snapshot(7, vec![preamble(A)]));
    assert_eq!(catalog.open().await.snapshot(), store.snapshot());
}

#[tokio::test]
async fn normalizes_legacy_version_two_filters_in_memory_and_persists_them_on_mutation() {
    LocalSet::new().run_until(async {
        let catalog = Catalog::new();
        let original = catalog.seed(json!({"version":2,"revision":7,"preambles":[legacy_row(A)],"retiredPreambleIds":[]})).await;
        let store = catalog.open().await;
        assert_eq!(store.snapshot(), snapshot(7, vec![preamble(A)]));
        assert_eq!(catalog.bytes().await, original);
        store.reorder(vec![A.into()], 7, no_references()).await.unwrap();
        assert_eq!(catalog.disk().await, json!({"version":2,"revision":8,"preambles":[preamble(A)],"retiredPreambleIds":[]}));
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
    LocalSet::new().run_until(async {
        let catalog = Catalog::new();
        let store = catalog.open().await;
        store.create(preamble(A), 0, no_references()).await.unwrap();
        store.create(preamble(B), 1, no_references()).await.unwrap();
        store.remove(A.into(), 2, no_references()).await.unwrap();
        assert_eq!(store.snapshot(), snapshot(3, vec![preamble(B)]));
        assert_eq!(catalog.disk().await, json!({"version":2,"revision":3,"preambles":[preamble(B)],"retiredPreambleIds":[A]}));
        let reopened = catalog.open().await;
        assert_eq!(reopened.snapshot(), store.snapshot());
        let error = reopened.create(preamble(A), 3, no_references()).await.unwrap_err();
        assert_eq!(code(error), PreambleErrorCode::ID_COLLISION);
        reopened.create(preamble(C), 3, no_references()).await.unwrap();
        assert_eq!(catalog.disk().await, json!({"version":2,"revision":4,"preambles":[preamble(B),preamble(C)],"retiredPreambleIds":[A]}));
    }).await;
}

fn aliased(id: &str) -> Preamble {
    let mut row = preamble(id);
    row.definition.snippet_short_name = Some("review".into());
    row
}

#[tokio::test]
async fn persists_unique_snippet_aliases_and_removes_an_alias_on_update() {
    LocalSet::new()
        .run_until(async {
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
    LocalSet::new()
        .run_until(async {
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
    LocalSet::new()
        .run_until(async {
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
    LocalSet::new()
        .run_until(async {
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
    LocalSet::new().run_until(async {
        let catalog = Catalog::new();
        let active = numbered_id(0);
        let mut retired: Vec<_> = (1..PREAMBLE_ID_LIFETIME_MAX_COUNT).map(numbered_id).collect();
        let original = catalog.seed(json!({"version":2,"revision":1,"preambles":[preamble(&active)],"retiredPreambleIds":retired})).await;
        let full = catalog.open().await;
        assert_eq!(full.lifetime_id_count(), PREAMBLE_ID_LIFETIME_MAX_COUNT);
        assert_eq!(code(full.create(preamble(C), 1, no_references()).await.unwrap_err()), PreambleErrorCode::ID_LIFETIME_LIMIT_REACHED);
        assert_eq!(catalog.bytes().await, original);
        full.remove(active.clone(), 1, no_references()).await.unwrap();
        retired.push(active);
        assert_eq!(catalog.disk().await, json!({"version":2,"revision":2,"preambles":[],"retiredPreambleIds":retired}));
        assert_eq!(full.lifetime_id_count(), PREAMBLE_ID_LIFETIME_MAX_COUNT);
    }).await;
}

#[tokio::test]
async fn accounts_for_the_exact_written_payload_including_the_trailing_newline_and_incremented_revision()
 {
    LocalSet::new()
        .run_until(async {
            let catalog = Catalog::new();
            let store = catalog.open().await;
            let mut preambles = Vec::new();
            for index in 0..3 {
                let mut row = preamble(&numbered_id(index));
                let path = catalog.0.path().join(format!("scope-{index}"));
                row.definition = scoped(path.to_str().unwrap(), None, false, &"C".repeat(30_000));
                let retain: RetainReferences = Rc::new(|_, _| Ok(ReferenceLease::new(|| {})));
                store
                    .create(row.clone(), index as u64, retain)
                    .await
                    .unwrap();
                preambles.push(row);
            }
            let file =
                json!({"version":2,"revision":3,"preambles":preambles,"retiredPreambleIds":[]});
            let expected = format!("{}\n", serde_json::to_string_pretty(&file).unwrap());
            let bytes = catalog.bytes().await;
            assert_eq!(bytes, expected.into_bytes());
            assert!(bytes.len() > 90_000);
            assert_eq!(catalog.open().await.snapshot(), snapshot(3, preambles));
        })
        .await;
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
    LocalSet::new().run_until(async {
        let catalog = Catalog::new();
        catalog.seed(json!({"version":2,"revision":1,"preambles":[preamble(A)],"retiredPreambleIds":[]})).await;
        let writer = Rc::new(FaultWriter { rename: true, write_started: Notify::new(), release_write: Notify::new() });
        let store = PreambleStore::open_with_writer(catalog.workspace(), writer.clone()).await.unwrap();
        writer.release_write.notify_one();
        let error: Box<dyn std::error::Error> = store.remove(A.into(), 1, no_references()).await.unwrap_err().into();
        assert!(error.is::<PreambleCatalogCommittedUnknownError>());
        assert_eq!(store.snapshot(), snapshot(2, vec![]));
        assert_eq!(catalog.disk().await, json!({"version":2,"revision":2,"preambles":[],"retiredPreambleIds":[A]}));
        assert_eq!(code(store.create(preamble(C), 2, no_references()).await.unwrap_err()), PreambleErrorCode::CATALOG_SAVE_UNKNOWN);
        let reopened = catalog.open().await;
        assert_eq!(reopened.snapshot(), store.snapshot());
        reopened.create(preamble(C), 2, no_references()).await.unwrap();
        assert_eq!(reopened.snapshot(), snapshot(3, vec![preamble(C)]));
        assert_eq!(catalog.disk().await["retiredPreambleIds"], json!([A]));
    }).await;
}

#[tokio::test]
async fn keeps_the_old_snapshot_authoritative_on_a_pre_rename_failure() {
    LocalSet::new().run_until(async {
        let catalog = Catalog::new();
        let bytes = catalog.seed(json!({"version":2,"revision":1,"preambles":[preamble(A)],"retiredPreambleIds":[]})).await;
        let writer = Rc::new(FaultWriter { rename: false, write_started: Notify::new(), release_write: Notify::new() });
        let store = PreambleStore::open_with_writer(catalog.workspace(), writer.clone()).await.unwrap();
        let before = store.snapshot();
        writer.release_write.notify_one();
        let error = store.remove(A.into(), 1, no_references()).await.unwrap_err();
        assert_eq!(error.to_string(), "simulated rename failure");
        assert_eq!(store.snapshot(), before);
        assert_eq!(catalog.bytes().await, bytes);
    }).await;
}
