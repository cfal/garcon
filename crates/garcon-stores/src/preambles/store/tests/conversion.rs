use super::*;

struct Interrupt(Cell<usize>);

#[async_trait::async_trait(?Send)]
impl AtomicBytesWriter for Interrupt {
    async fn write_bytes(
        &self,
        path: &Path,
        payload: &[u8],
    ) -> std::result::Result<(), AtomicWriteFailure> {
        JsonFileStore::default().write_bytes(path, payload).await?;
        if self.0.get() == 1 {
            std::process::exit(71);
        }
        self.0.set(self.0.get() - 1);
        Ok(())
    }
}

fn entries() -> Vec<Preamble> {
    let mut text = preamble(LOCAL);
    text.definition.content = "  café\r\nline two\n".into();
    let mut script = preamble(REMOTE);
    script.definition.content.clear();
    script.built_in = false;
    script.definition.script = Some(garcon_contract::preambles::ScriptSource::stored(
        "obsolete()\n",
    ));
    vec![text, script]
}

#[tokio::test]
async fn conversion_survives_each_interrupted_write() {
    const ROOT: &str = "PREAMBLE_CONVERSION_ROOT";
    const STEP: &str = "PREAMBLE_CONVERSION_STEP";
    if let Some(root) = std::env::var_os(ROOT) {
        let step = std::env::var(STEP).unwrap().parse().unwrap();
        PreambleStore::open_with_writer(root, Rc::new(Interrupt(Cell::new(step))))
            .await
            .unwrap();
        panic!("conversion ended before interruption");
    }
    let case = std::thread::current().name().unwrap().to_owned();
    for version in [1, 2] {
        for step in 1..=5 {
            let root = tempfile::tempdir().unwrap();
            let path = root.path().join("preambles.json");
            let mut file = json!({"version":version,"revision":17,"preambles":entries()});
            if version == 2 {
                file["retiredPreambleIds"] = json!(["22222222-2222-4222-8222-222222222222"]);
            }
            let bytes = serde_json::to_vec(&file).unwrap();
            fs::write(&path, &bytes).await.unwrap();
            super::import::seed(
                root.path(),
                vec![super::import::snippet("invalid", "review")],
            )
            .await;
            let child = tokio::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", &case, "--nocapture"])
                .env(ROOT, root.path())
                .env(STEP, step.to_string())
                .output()
                .await
                .unwrap();
            assert_eq!(child.status.code(), Some(71), "{child:?}");
            if step < 5 {
                assert_eq!(fs::read(&path).await.unwrap(), bytes);
            }
            for _ in 0..2 {
                let store = PreambleStore::open(root.path()).await.unwrap();
                assert_eq!(store.revision(), 17);
                assert_eq!(&store.snapshot().preambles[..2], entries());
                assert!(store.resolve_reference("review").is_some());
                assert_eq!(
                    std::fs::read_dir(root.path().join("preambles"))
                        .unwrap()
                        .count(),
                    3
                );
                assert_eq!(store.lifetime_id_count(), version + 2);
                assert_eq!(
                    fs::read(root.path().join(format!("preambles.v{version}.json")))
                        .await
                        .unwrap(),
                    bytes
                );
            }
        }
    }
}

#[tokio::test]
async fn conversion_refuses_conflicting_files() {
    for name in [
        "preambles.v2.json",
        &format!("preambles/{LOCAL}/content.txt"),
    ] {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("preambles.json");
        let bytes = serde_json::to_vec(
            &json!({"version":2,"revision":5,"preambles":entries(),"retiredPreambleIds":[]}),
        )
        .unwrap();
        fs::write(&path, &bytes).await.unwrap();
        let conflict = root.path().join(name);
        fs::create_dir_all(conflict.parent().unwrap())
            .await
            .unwrap();
        fs::write(&conflict, "different").await.unwrap();
        let store = PreambleStore::open(root.path()).await.unwrap();
        assert_eq!(store.snapshot().preambles, entries());
        assert!(store.snapshot().read_only_reason.unwrap().contains(name));
        assert_eq!(fs::read(path).await.unwrap(), bytes);
        assert_eq!(fs::read(conflict).await.unwrap(), b"different");
    }
}

#[tokio::test]
async fn failed_directory_flush_leaves_conversion_repeatable() {
    use garcon_base::json_file_store::testing::fail_next_directory_sync;
    run_local(async {
        for name in [
            String::new(),
            "preambles".into(),
            format!("preambles/{LOCAL}"),
            format!("preambles/{REMOTE}"),
        ] {
            let root = tempfile::tempdir().unwrap();
            let catalog = root.path().join("preambles.json");
            let raw = serde_json::to_vec(&json!({"version":1,"revision":19,"preambles":entries()}))
                .unwrap();
            fs::write(&catalog, &raw).await.unwrap();
            let failure = fail_next_directory_sync(&root.path().join(name));
            let store = PreambleStore::open(root.path()).await.unwrap();
            assert_eq!(store.snapshot().preambles, entries());
            let error = store
                .remove(LOCAL.into(), 0, no_references())
                .await
                .unwrap_err()
                .to_string();
            assert!(
                error.contains("convert") && error.contains("preambles.json"),
                "{error}"
            );
            drop(failure);
            assert_eq!(fs::read(catalog).await.unwrap(), raw);
            let restored = PreambleStore::open(root.path()).await.unwrap();
            assert_eq!(restored.revision(), 19);
            assert_eq!(restored.snapshot().preambles, entries());
        }
    })
    .await;
}

#[tokio::test]
async fn converts_full_catalog_with_maximum_length_text() {
    let root = tempfile::tempdir().unwrap();
    let mut rows: Vec<_> = (0..PREAMBLE_CATALOG_MAX_COUNT)
        .map(|i| {
            let mut entry = preamble(&format!("00000000-0000-4000-8000-{i:012}"));
            entry.definition.enabled = false;
            entry.definition.content =
                "x".repeat(garcon_contract::preambles::PREAMBLE_CONTENT_MAX_LENGTH);
            entry
        })
        .collect();
    rows[0].definition.content.clear();
    rows[0].built_in = false;
    rows[0].definition.script = Some(
        "preamble(name='Test', groups={'default': {'guidance': 'Hello'}})\n"
            .parse()
            .unwrap(),
    );
    let raw = serde_json::to_vec(
        &json!({"version":2,"revision":27,"preambles":rows,"retiredPreambleIds":[]}),
    )
    .unwrap();
    fs::write(root.path().join("preambles.json"), &raw)
        .await
        .unwrap();
    for _ in 0..2 {
        let store = PreambleStore::open(root.path()).await.unwrap();
        assert_eq!(store.snapshot().preambles, rows);
        assert_eq!(store.revision(), 27);
    }
    assert_eq!(
        fs::read(root.path().join("preambles.v2.json"))
            .await
            .unwrap(),
        raw
    );
}
