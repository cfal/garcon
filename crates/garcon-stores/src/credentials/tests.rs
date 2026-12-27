use std::{cell::Cell, path::PathBuf};

use super::*;

const CANARY: &str = "synthetic-credential-canary-7c1d";

fn provider_key() -> CredentialSlot {
    CredentialSlot::ProviderApiKey {
        provider_id: "synthetic_provider".into(),
        endpoint_id: "synthetic_provider_openai".into(),
    }
}

fn generation(byte: u8) -> CredentialGeneration {
    CredentialGeneration::parse(&format!("{byte:02x}").repeat(32)).unwrap()
}

fn secret(value: &str) -> SensitiveString {
    SensitiveString::new(value.into())
}

async fn open(root: &Path) -> Rc<CredentialStore> {
    CredentialStore::open(root, CredentialNamespace::ApiProviders)
        .await
        .unwrap()
}

fn owner(root: &Path) -> (PathBuf, serde_json::Value) {
    let settings = root.join("settings.json");
    let committed = serde_json::json!({"version": 1});
    std::fs::write(
        &settings,
        format!("{}\n", serde_json::to_string_pretty(&committed).unwrap()),
    )
    .unwrap();
    (settings, committed)
}

fn stored_files(store: &CredentialStore) -> Vec<String> {
    let mut names: Vec<_> = std::fs::read_dir(store.directory.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

#[tokio::test]
async fn creates_immutable_generations_bound_to_their_slot() {
    let root = tempfile::tempdir().unwrap();
    let store = open(root.path()).await;
    let first = store
        .create(&provider_key(), &secret(CANARY))
        .await
        .unwrap();
    let second = store
        .create(&provider_key(), &secret("synthetic-other"))
        .await
        .unwrap();
    assert_ne!(first.reference(), second.reference());
    assert_eq!(
        store
            .read(&provider_key(), first.reference())
            .await
            .unwrap()
            .expose(),
        CANARY
    );
    let file = store
        .directory
        .path()
        .join(format!("{}.json", first.reference().generation()));
    assert!(file.starts_with(root.path().join("credentials/v1/api-providers")));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&file).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    let header = CredentialSlot::ProviderHeader {
        provider_id: "synthetic_provider".into(),
        endpoint_id: "synthetic_provider_openai".into(),
        name: "x-synthetic".into(),
    };
    let mismatch = store.read(&header, first.reference()).await.unwrap_err();
    assert_eq!(mismatch.kind(), io::ErrorKind::InvalidData);
    assert!(!mismatch.to_string().contains(CANARY));
    let other_endpoint = CredentialSlot::ProviderApiKey {
        provider_id: "synthetic_provider".into(),
        endpoint_id: "other_endpoint".into(),
    };
    assert!(
        store
            .read(&other_endpoint, first.reference())
            .await
            .is_err()
    );
}

#[tokio::test]
async fn an_envelope_with_a_repeated_member_is_unreadable() {
    let root = tempfile::tempdir().unwrap();
    let store = open(root.path()).await;
    let candidate = store
        .create(&provider_key(), &secret(CANARY))
        .await
        .unwrap();
    let path = store
        .directory
        .path()
        .join(stored_files(&store).into_iter().next().unwrap());
    let stored = std::fs::read_to_string(&path).unwrap();
    for (member, repeated) in [
        ("\"value\"", "\"value\":\"synthetic-other\","),
        ("\"value\"", "\"val\\u0075e\":\"synthetic-other\","),
        ("\"providerId\"", "\"providerId\":\"synthetic_other\","),
    ] {
        let ambiguous = stored.replacen(member, &format!("{repeated}{member}"), 1);
        assert_ne!(ambiguous, stored);
        std::fs::write(&path, ambiguous).unwrap();
        let error = store
            .read(&provider_key(), candidate.reference())
            .await
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData, "{repeated}");
    }
    std::fs::write(&path, stored).unwrap();
    assert!(
        store
            .read(&provider_key(), candidate.reference())
            .await
            .is_ok()
    );
}

#[tokio::test]
async fn rejects_foreign_namespaces_and_invalid_values() {
    let root = tempfile::tempdir().unwrap();
    let store = open(root.path()).await;
    assert_eq!(
        store
            .create(&CredentialSlot::TelegramBotToken, &secret(CANARY))
            .await
            .err()
            .unwrap()
            .kind(),
        io::ErrorKind::InvalidInput
    );
    for value in [String::new(), "x".repeat(MAX_CREDENTIAL_VALUE_BYTES + 1)] {
        assert!(
            store
                .create(&provider_key(), &secret(&value))
                .await
                .is_err()
        );
    }
    assert!(stored_files(&store).is_empty());
}

#[tokio::test]
async fn every_encoded_credential_is_readable_and_oversized_envelopes_are_refused_before_writing() {
    let root = tempfile::tempdir().unwrap();
    let store = open(root.path()).await;
    let readable = [
        "x".repeat(MAX_CREDENTIAL_VALUE_BYTES),
        "\t".repeat(MAX_CREDENTIAL_VALUE_BYTES),
        "\"".repeat(MAX_CREDENTIAL_VALUE_BYTES),
        "\u{e9}".repeat(MAX_CREDENTIAL_VALUE_BYTES / 2),
    ];
    for value in readable {
        let candidate = store
            .create(&provider_key(), &secret(&value))
            .await
            .unwrap();
        assert_eq!(
            store
                .read(&provider_key(), candidate.reference())
                .await
                .unwrap()
                .expose(),
            value
        );
    }
    let written = stored_files(&store);
    let escaped = "\u{1}".repeat(MAX_CREDENTIAL_VALUE_BYTES);
    let refused = store
        .create(&provider_key(), &secret(&escaped))
        .await
        .err()
        .unwrap();
    assert_eq!(refused.kind(), io::ErrorKind::InvalidInput);
    for name in [
        "h".repeat(MAX_SLOT_IDENTIFIER_BYTES),
        "h".repeat(MAX_SLOT_IDENTIFIER_BYTES + 1),
    ] {
        let slot = CredentialSlot::ProviderHeader {
            provider_id: "synthetic_provider".into(),
            endpoint_id: "synthetic_provider_openai".into(),
            name: name.clone(),
        };
        match store.create(&slot, &secret(CANARY)).await {
            Ok(candidate) => {
                assert_eq!(name.len(), MAX_SLOT_IDENTIFIER_BYTES);
                assert_eq!(
                    store
                        .read(&slot, candidate.reference())
                        .await
                        .unwrap()
                        .expose(),
                    CANARY
                );
            }
            Err(error) => {
                assert!(name.len() > MAX_SLOT_IDENTIFIER_BYTES);
                assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
            }
        }
    }
    let mut after = stored_files(&store);
    after.retain(|name| !written.contains(name));
    assert_eq!(after.len(), 1);
}

#[tokio::test]
async fn missing_malformed_and_unexpected_entries_fail_closed() {
    let root = tempfile::tempdir().unwrap();
    let store = open(root.path()).await;
    let missing = CredentialReference::new(generation(7));
    let error = store.read(&provider_key(), &missing).await.unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::NotFound);
    let path = store
        .directory
        .path()
        .join(format!("{}.json", missing.generation()));
    for content in [
        "not json".to_owned(),
        r#"{"version":1,"slot":{"type":"provider-api-key","providerId":"synthetic_provider","endpointId":"synthetic_provider_openai"},"value":"synthetic\ud800key"}"#.to_owned(),
        format!(r#"{{"version":2,"slot":{{"type":"provider-api-key","providerId":"synthetic_provider","endpointId":"synthetic_provider_openai"}},"value":"{CANARY}"}}"#),
        r#"{"version":1,"slot":{"type":"provider-api-key","providerId":"synthetic_provider","endpointId":"synthetic_provider_openai"},"value":""}"#.to_owned(),
        format!(r#"{{"version":1,"slot":{{"type":"provider-api-key","providerId":"synthetic_provider","endpointId":"synthetic_provider_openai"}},"value":"{CANARY}","extra":true}}"#),
    ] {
        std::fs::write(&path, content).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
        let error = store.read(&provider_key(), &missing).await.unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(!error.to_string().contains(CANARY));
    }
}

#[tokio::test]
async fn generation_collisions_retry_with_a_fresh_generation() {
    let root = tempfile::tempdir().unwrap();
    let calls = Rc::new(Cell::new(0u8));
    let store = CredentialStore::open_with(
        root.path(),
        CredentialNamespace::ApiProviders,
        Rc::new({
            let calls = calls.clone();
            move || {
                calls.set(calls.get() + 1);
                Ok(generation(if calls.get() <= 2 { 1 } else { 2 }))
            }
        }),
    )
    .await
    .unwrap();
    let first = store
        .create(&provider_key(), &secret("synthetic-a"))
        .await
        .unwrap();
    let second = store
        .create(&provider_key(), &secret("synthetic-b"))
        .await
        .unwrap();
    assert_eq!(calls.get(), 3);
    assert_ne!(first.reference(), second.reference());
    assert_eq!(
        store
            .read(&provider_key(), first.reference())
            .await
            .unwrap()
            .expose(),
        "synthetic-a"
    );
    let exhausted = store
        .create(&provider_key(), &secret("synthetic-c"))
        .await
        .err()
        .unwrap();
    assert_eq!(exhausted.kind(), io::ErrorKind::AlreadyExists);
}

#[tokio::test]
async fn cleanup_skips_retained_and_reachable_generations() {
    let root = tempfile::tempdir().unwrap();
    let store = open(root.path()).await;
    let reference = async |value: &str| {
        store
            .create(&provider_key(), &secret(value))
            .await
            .unwrap()
            .reference()
            .clone()
    };
    let kept = reference("synthetic-kept").await;
    let in_flight = store
        .create(&provider_key(), &secret("synthetic-held"))
        .await
        .unwrap();
    let held = in_flight.reference().clone();
    let orphan = reference("synthetic-orphan").await;
    std::fs::write(store.directory.path().join("unrelated.txt"), "x").unwrap();
    let reader = store.retain([&held]);
    let (settings, committed) = owner(root.path());
    let owner = CommittedOwner::new(&settings, &committed).unwrap();
    assert_eq!(
        store
            .sweep(&owner, &HashSet::from([kept.generation()]))
            .await
            .unwrap(),
        1
    );
    assert!(store.read(&provider_key(), &orphan).await.is_err());
    let orphan = reference("synthetic-orphan").await;
    drop(in_flight);
    let reachable = HashSet::from([kept.generation()]);
    assert_eq!(store.sweep(&owner, &reachable).await.unwrap(), 1);
    assert!(store.read(&provider_key(), &orphan).await.is_err());
    assert!(store.read(&provider_key(), &held).await.is_ok());
    assert_eq!(
        store
            .discard_if_current(&owner, [held.clone()])
            .await
            .unwrap(),
        0
    );
    drop(reader);
    assert_eq!(
        store
            .discard_if_current(&owner, [held.clone(), held.clone()])
            .await
            .unwrap(),
        1
    );
    assert!(store.read(&provider_key(), &kept).await.is_ok());
    assert!(stored_files(&store).contains(&"unrelated.txt".to_owned()));
}

#[tokio::test]
async fn initial_settings_are_never_published_over_credentials_restored_meanwhile() {
    use garcon_base::json_file_store::testing::{change_before_rename, hold_rename};

    for displaced in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let store = open(root.path()).await;
        let settings = root.path().join("api-providers.json");
        let namespace = store.directory.path().to_owned();
        let restored = change_before_rename(hold_rename(&settings, 0), || {
            if displaced {
                std::fs::rename(&namespace, root.path().join("displaced")).unwrap();
                std::fs::create_dir(&namespace).unwrap();
            }
            std::fs::write(namespace.join(format!("{:064x}.json", 7)), "{}").unwrap();
        });
        let initial = serde_json::json!({});
        let (loaded, ()) = tokio::join!(
            store.load_owner(&settings, &initial, async || {
                Ok(None::<((), StoredContents)>)
            }),
            restored
        );
        assert!(loaded.is_err(), "displaced: {displaced}");
        assert!(!settings.exists());
        let files = std::fs::read_dir(root.path())
            .unwrap()
            .filter(|entry| entry.as_ref().unwrap().path().is_file())
            .count();
        assert_eq!(files, 0);
    }
}

#[tokio::test]
async fn cleanup_keeps_every_credential_once_the_settings_file_was_replaced() {
    let root = tempfile::tempdir().unwrap();
    let store = open(root.path()).await;
    let (settings, committed) = owner(root.path());
    let owner = CommittedOwner::new(&settings, &committed).unwrap();
    let reference = store
        .create(&provider_key(), &secret(CANARY))
        .await
        .unwrap()
        .reference()
        .clone();
    for replaced in [Some("{\"version\": 2}"), Some("{"), None] {
        match replaced {
            Some(text) => std::fs::write(&settings, text).unwrap(),
            None => std::fs::remove_file(&settings).unwrap(),
        }
        store.sweep(&owner, &HashSet::new()).await.unwrap_err();
        store
            .discard_if_current(&owner, [reference.clone()])
            .await
            .unwrap_err();
        assert!(store.read(&provider_key(), &reference).await.is_ok());
    }
}

#[tokio::test]
async fn a_settings_file_replaced_during_cleanup_stops_the_next_removal() {
    let root = tempfile::tempdir().unwrap();
    let store = open(root.path()).await;
    let (settings, committed) = owner(root.path());
    let owner = CommittedOwner::new(&settings, &committed).unwrap();
    let total = REMOVAL_BATCH * 5;
    for index in 0..total {
        std::fs::write(
            store.directory.path().join(format!("{index:064x}.json")),
            "synthetic",
        )
        .unwrap();
    }
    let count = || stored_files(&store).len();
    let replaced = async {
        while count() == total {
            tokio::task::yield_now().await;
        }
        std::fs::write(&settings, "{}").unwrap();
        count()
    };
    let reachable = HashSet::new();
    let (swept, remaining) = tokio::join!(store.sweep(&owner, &reachable), replaced);
    swept.unwrap_err();
    assert!(remaining > REMOVAL_BATCH, "{remaining}");
    assert!(count() >= remaining - REMOVAL_BATCH);
}

#[tokio::test]
async fn namespaces_share_a_config_root_without_sharing_cleanup() {
    let root = tempfile::tempdir().unwrap();
    let providers = open(root.path()).await;
    let telegram = CredentialStore::open(root.path(), CredentialNamespace::Telegram)
        .await
        .unwrap();
    let token = telegram
        .create(&CredentialSlot::TelegramBotToken, &secret(CANARY))
        .await
        .unwrap()
        .reference()
        .clone();
    let (settings, committed) = owner(root.path());
    let owner = CommittedOwner::new(&settings, &committed).unwrap();
    assert_eq!(providers.sweep(&owner, &HashSet::new()).await.unwrap(), 0);
    assert_eq!(
        telegram
            .read(&CredentialSlot::TelegramBotToken, &token)
            .await
            .unwrap()
            .expose(),
        CANARY
    );
}

#[test]
fn references_parse_only_the_exact_generation_shape() {
    let generation = generation(0xab);
    let reference = CredentialReference::new(generation);
    let value = reference.to_value();
    assert_eq!(value["generation"], "ab".repeat(32));
    assert_eq!(CredentialReference::parse(&value), Some(reference.clone()));
    assert_eq!(serde_json::to_value(&reference).unwrap(), value);
    for invalid in [
        serde_json::json!({"generation": "AB".repeat(32)}),
        serde_json::json!({"generation": "ab".repeat(31)}),
        serde_json::json!({"generation": "../secret"}),
        serde_json::json!({"generation": "ab".repeat(32), "path": "x"}),
        serde_json::json!("ab".repeat(32)),
    ] {
        assert_eq!(CredentialReference::parse(&invalid), None, "{invalid}");
    }
    assert!(!format!("{generation:?}").contains("ab"));
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_restrictive_umask_still_creates_owner_readable_credentials_and_settings() {
    use std::os::unix::fs::PermissionsExt;

    const CHILD_DIR: &str = "GARCON_RESTRICTIVE_UMASK_TEST_DIR";
    const NAME: &str = "credentials::tests::a_restrictive_umask_still_creates_owner_readable_credentials_and_settings";
    let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
    if let Some(dir) = std::env::var_os(CHILD_DIR) {
        let root = std::path::PathBuf::from(dir);
        let store = open(&root).await;
        let candidate = store
            .create(&provider_key(), &secret(CANARY))
            .await
            .unwrap();
        assert_eq!(
            store
                .read(&provider_key(), candidate.reference())
                .await
                .unwrap()
                .expose(),
            CANARY
        );
        let file = store.directory.path().join(
            candidate
                .reference()
                .generation()
                .file_name()
                .unwrap()
                .as_str(),
        );
        assert_eq!(mode(&file), 0o600);
        for directory in [
            root.join("credentials"),
            root.join("credentials/v1"),
            store.directory.path().to_path_buf(),
        ] {
            assert_eq!(mode(&directory), 0o700, "{}", directory.display());
        }
        let settings = root.join("settings.json");
        let json = garcon_base::json_file_store::JsonFileStore::default();
        assert!(
            json.create_private_json(&settings, &[1], async || Ok(()))
                .await
                .unwrap()
        );
        assert_eq!(mode(&settings), 0o600);
        garcon_base::json_file_store::AtomicJsonWriter::write_json(&json, &settings, &[2])
            .await
            .unwrap();
        assert_eq!(mode(&settings), 0o600);
        assert_eq!(std::fs::read_to_string(&settings).unwrap(), "[\n  2\n]\n");
        return;
    }
    let root = tempfile::tempdir().unwrap();
    let mut child = tokio::process::Command::new("/bin/sh");
    child
        .args([
            "-ec",
            "umask 0477; exec \"$@\"",
            "garcon-restrictive-umask-test",
        ])
        .arg(std::env::current_exe().unwrap())
        .args(["--exact", NAME, "--nocapture"])
        .env(CHILD_DIR, root.path());
    garcon_cases::child_test::run_passing_child_test(child).await;
}

#[tokio::test]
async fn an_undeletable_orphan_does_not_stop_a_sweep_from_removing_the_others() {
    for (entry_limit, orphans) in [(1, 4), (SCAN_BATCH, 4), (SCAN_BATCH, REMOVAL_BATCH + 4)] {
        let root = tempfile::tempdir().unwrap();
        let store = open(root.path()).await;
        let (settings, committed) = owner(root.path());
        let owner = CommittedOwner::new(&settings, &committed).unwrap();
        for index in 0..orphans {
            drop(
                store
                    .create(&provider_key(), &secret(&format!("synthetic-{index}")))
                    .await
                    .unwrap(),
            );
        }
        for name in ["00".repeat(32), "ff".repeat(32)] {
            std::fs::create_dir(store.directory.path().join(format!("{name}.json"))).unwrap();
        }
        assert!(
            store
                .sweep_in_batches(&owner, &HashSet::new(), entry_limit)
                .await
                .is_err()
        );
        assert_eq!(stored_files(&store).len(), 2);
        assert!(
            std::fs::read_dir(store.directory.path())
                .unwrap()
                .all(|entry| entry.unwrap().path().is_dir())
        );
    }
}

#[tokio::test]
async fn a_sweep_reaches_orphans_beyond_a_full_batch_of_reachable_generations() {
    let root = tempfile::tempdir().unwrap();
    let store = open(root.path()).await;
    let mut generations = Vec::new();
    for index in 0..5 {
        let candidate = store
            .create(&provider_key(), &secret(&format!("synthetic-{index}")))
            .await
            .unwrap();
        generations.push(candidate.reference().generation());
    }
    generations.sort_by_key(|generation| generation.file_name().unwrap());
    let orphan = *generations.last().unwrap();
    let reachable: HashSet<_> = generations[..4].iter().copied().collect();
    let (settings, committed) = owner(root.path());
    let owner = CommittedOwner::new(&settings, &committed).unwrap();
    assert_eq!(
        store.sweep_in_batches(&owner, &reachable, 2).await.unwrap(),
        1
    );
    let remaining = stored_files(&store);
    assert_eq!(remaining.len(), 4);
    assert!(!remaining.contains(&orphan.file_name().unwrap().as_str().to_owned()));
}
