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
        for step in 1..=4 {
            let root = tempfile::tempdir().unwrap();
            let path = root.path().join("preambles.json");
            let mut file = json!({"version":version,"revision":17,"preambles":entries()});
            if version == 2 {
                file["retiredPreambleIds"] = json!(["22222222-2222-4222-8222-222222222222"]);
            }
            let bytes = serde_json::to_vec(&file).unwrap();
            fs::write(&path, &bytes).await.unwrap();
            let child = tokio::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", &case, "--nocapture"])
                .env(ROOT, root.path())
                .env(STEP, step.to_string())
                .output()
                .await
                .unwrap();
            assert_eq!(child.status.code(), Some(71), "{child:?}");
            if step < 4 {
                assert_eq!(fs::read(&path).await.unwrap(), bytes);
            }
            for _ in 0..2 {
                let store = PreambleStore::open(root.path()).await.unwrap();
                assert_eq!(store.revision(), 17);
                assert_eq!(store.snapshot().preambles, entries());
                assert_eq!(store.lifetime_id_count(), version + 1);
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
        assert!(PreambleStore::open(root.path()).await.is_err());
        assert_eq!(fs::read(path).await.unwrap(), bytes);
        assert_eq!(fs::read(conflict).await.unwrap(), b"different");
    }
}
