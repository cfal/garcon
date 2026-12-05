use std::{
    cell::{Cell, RefCell},
    future::poll_fn,
    pin::pin,
    sync::atomic::{AtomicBool, AtomicUsize, Ordering},
    task::Poll,
    thread,
    time::Duration,
};

use garcon_base::json_file_store::ReadJsonStateError;
use garcon_base::{errors::error_metadata, reference_retention::ReferenceLease};
use garcon_contract::settings::TranscriptSearchFeatureSettings;
use serde_json::json;
use tokio::{sync::Notify, task::LocalSet};

use super::super::SettingsFeaturePatch;
use super::*;

#[path = "tests/chat_order.rs"]
mod chat_order;

const THREAD_WAIT: Duration = Duration::from_secs(10);

fn thread_runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

#[test]
fn threaded_settings_writes_publish_durable_revisions_in_fifo_order() {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<SettingsStore>();
    assert_send_sync::<ProjectSettings>();
    assert_send_sync::<Arc<dyn SettingsWriter>>();
    assert_send_sync::<Persistence>();

    let root = tempfile::tempdir().unwrap();
    let workspace = root.path().to_str().unwrap();
    let writer = Arc::new(PausedWriter::default());
    let store = thread_runtime()
        .block_on(SettingsStore::open_with_writer(
            workspace,
            Default::default(),
            writer.clone(),
            None,
        ))
        .unwrap();
    let (published, notifications) = std::sync::mpsc::channel();
    let _subscription = store.on_change(Arc::new({
        let store = Arc::downgrade(&store);
        move |change| {
            assert_eq!(*change, SettingsChange::RemoteSettings);
            let store = store.upgrade().unwrap();
            let current = store.snapshot();
            let disk: Value = json::from_slice(&std::fs::read(&store.file_path)?)?;
            assert_eq!(
                disk["remoteSettingsVersion"],
                current.remote_settings_version
            );
            assert_eq!(&disk["ui"], current.ui.as_value());
            published.send(current.remote_settings_version).unwrap();
            Ok(())
        }
    }));
    writer.pause.store(true, Ordering::Relaxed);
    thread::scope(|scope| {
        let first = scope.spawn(|| {
            thread_runtime().block_on(async {
                let patch = json!({"theme": "dark"});
                tokio::time::timeout(
                    THREAD_WAIT,
                    store.set_ui_settings(patch.as_object().unwrap()),
                )
                .await
                .unwrap()
                .unwrap();
            })
        });
        thread_runtime().block_on(async {
            tokio::time::timeout(THREAD_WAIT, writer.started.notified())
                .await
                .unwrap();
        });
        let (queued, waiting) = std::sync::mpsc::channel();
        let store = &store;
        let second = scope.spawn(move || {
            thread_runtime().block_on(async {
                let patch = json!({"appIdentity": {"title": "Held settings fixture"}});
                let mut save = pin!(store.set_ui_settings(patch.as_object().unwrap()));
                assert!(
                    std::future::poll_fn(|cx| std::task::Poll::Ready(save.as_mut().poll(cx)))
                        .await
                        .is_pending()
                );
                queued.send(()).unwrap();
                tokio::time::timeout(THREAD_WAIT, save)
                    .await
                    .unwrap()
                    .unwrap();
                store
                    .set_ui_settings(patch.as_object().unwrap())
                    .await
                    .unwrap();
            })
        });
        waiting.recv_timeout(THREAD_WAIT).unwrap();
        assert_eq!(store.snapshot().remote_settings_version, 0);
        assert!(notifications.try_recv().is_err());
        writer.pause.store(false, Ordering::Relaxed);
        writer.proceed.notify_one();
        first.join().unwrap();
        second.join().unwrap();
    });
    assert_eq!(notifications.try_iter().collect::<Vec<_>>(), [1, 2, 3]);
    let reopened = thread_runtime()
        .block_on(SettingsStore::open(workspace, Default::default()))
        .unwrap();
    assert_eq!(reopened.snapshot().remote_settings_version, 3);
    assert_eq!(
        reopened.ui_settings().as_value(),
        &json!({"theme": "dark", "appIdentity": {"title": "Held settings fixture"}})
    );
}

#[test]
fn threaded_uncertain_settings_keep_both_provider_references_until_confirmation() {
    use garcon_base::reference_retention::SendReferenceWrites;
    let root = tempfile::tempdir().unwrap();
    let workspace = root.path().to_str().unwrap();
    let writer = Arc::new(FaultWriter::default());
    let writes = Arc::new(SendReferenceWrites::default());
    let keys = Arc::new(Mutex::new(Vec::new()));
    let options = SettingsStoreOptions {
        retain_provider_references: Some(Arc::new({
            let writes = writes.clone();
            let keys = keys.clone();
            move |next, previous| {
                let ids: Vec<_> = next.iter().chain(previous).cloned().collect();
                keys.lock().unwrap().push(ids.clone());
                Ok(writes.retain(ids))
            }
        })),
        ..Default::default()
    };
    let store = thread_runtime()
        .block_on(SettingsStore::open_with_writer(
            workspace,
            options,
            writer.clone(),
            None,
        ))
        .unwrap();
    let select = |id| json!({"chatTitle": {"apiProviderId": id}});
    thread_runtime().block_on(async {
        store
            .set_ui_settings(select("old").as_object().unwrap())
            .await
            .unwrap();
    });
    let seen = Arc::new(AtomicUsize::new(0));
    let _stop = store.on_change(Arc::new({
        let seen = seen.clone();
        let writes = writes.clone();
        move |_| {
            assert!(!writes.contains("old") && !writes.contains("candidate"));
            seen.fetch_add(1, Ordering::Relaxed);
            Ok(())
        }
    }));
    *writer.failure.lock().unwrap() = Some(true);
    thread::scope(|scope| {
        scope
            .spawn(|| {
                thread_runtime().block_on(async {
                    assert!(
                        store
                            .set_ui_settings(select("candidate").as_object().unwrap())
                            .await
                            .is_err()
                    );
                })
            })
            .join()
            .unwrap();
        assert!(store.references_api_provider("old"));
        assert!(store.references_api_provider("candidate"));
        assert_eq!(seen.load(Ordering::Relaxed), 0);
        *writer.failure.lock().unwrap() = None;
        scope
            .spawn(|| {
                thread_runtime()
                    .block_on(store.confirm_durability())
                    .unwrap()
            })
            .join()
            .unwrap();
    });
    assert_eq!(seen.load(Ordering::Relaxed), 1);
    assert!(
        keys.lock()
            .unwrap()
            .last()
            .unwrap()
            .iter()
            .any(|id| id == "old")
    );
    assert!(!store.references_api_provider("old"));
    assert!(store.references_api_provider("candidate"));
}

#[derive(Default)]
struct PausedWriter {
    pause: AtomicBool,
    held_search: Mutex<Option<String>>,
    started: Notify,
    proceed: Notify,
    real: JsonFileStore,
}

#[async_trait::async_trait(?Send)]
impl SettingsWriter for PausedWriter {
    async fn write(&self, path: &str, settings: &ProjectSettings) -> Result<(), WriteFailure> {
        if self.pause.load(Ordering::Relaxed) {
            *self.held_search.lock().unwrap() =
                settings.saved_chat_searches.first().map(|s| s.id.clone());
            self.started.notify_one();
            self.proceed.notified().await;
        }
        self.real.write(path, settings).await
    }
}

fn saved_search_fixture() -> SavedChatSearch {
    SavedChatSearch {
        id: "fixture".into(),
        title: None,
        query: "tag:fixture".into(),
        show_as_sidebar_pill: true,
        show_in_sidebar_menu: false,
        show_in_search_dialog: false,
        created_at: "2026-11-28T00:00:00.000Z".into(),
        updated_at: "2026-11-28T00:00:00.000Z".into(),
    }
}

#[tokio::test]
async fn a_cancelled_catalog_waiter_does_not_cancel_the_settings_write() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let writer = Arc::new(PausedWriter::default());
            let store = LocalSettingsStore::open_with_writer(
                root.path().to_str().unwrap(),
                Default::default(),
                writer.clone(),
            )
            .await
            .unwrap();
            writer.pause.store(true, Ordering::Relaxed);
            let waiter = tokio::task::spawn_local({
                let store = store.clone();
                async move { store.add_saved_search(saved_search_fixture()).await }
            });
            writer.started.notified().await;
            assert!(store.saved_searches().is_empty());
            waiter.abort();
            assert!(waiter.await.unwrap_err().is_cancelled());
            writer.proceed.notify_one();
            store.drain_catalog_mutations().await;
            let reopened =
                LocalSettingsStore::open(root.path().to_str().unwrap(), Default::default())
                    .await
                    .unwrap();
            assert_eq!(reopened.saved_searches()[0].id, "fixture");
        })
        .await;
}

#[tokio::test]
async fn a_polled_catalog_request_keeps_its_place_ahead_of_a_later_settings_save() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let writer = Arc::new(PausedWriter::default());
            let store = LocalSettingsStore::open_with_writer(
                root.path().to_str().unwrap(),
                Default::default(),
                writer.clone(),
            )
            .await
            .unwrap();
            writer.pause.store(true, Ordering::Relaxed);
            let mut catalog = pin!(store.add_saved_search(saved_search_fixture()));
            let replacement = json!({"ui": {}, "paths": {}, "chatNames": {}});
            let mut later_save = pin!(store.save_settings(&replacement));
            let mut entered = pin!(writer.started.notified());
            poll_fn(|cx| {
                assert!(catalog.as_mut().poll(cx).is_pending());
                assert!(
                    entered.as_mut().poll(cx).is_pending(),
                    "the ready durability check must not start a write inline"
                );
                assert!(later_save.as_mut().poll(cx).is_pending());
                assert!(
                    entered.as_mut().poll(cx).is_pending(),
                    "the later settings save overtook the earlier catalog request"
                );
                Poll::Ready(())
            })
            .await;
            entered.await;
            assert_eq!(
                writer.held_search.lock().unwrap().as_deref(),
                Some("fixture"),
                "the earlier catalog request must reach the held writer first"
            );
            assert!(
                store.saved_searches().is_empty(),
                "the held write is not published"
            );

            writer.pause.store(false, Ordering::Relaxed);
            writer.proceed.notify_one();
            catalog.await.unwrap();
            assert_eq!(store.saved_searches()[0].id, "fixture");
            later_save.await.unwrap();
            assert!(store.saved_searches().is_empty());
            store.drain_catalog_mutations().await;
        })
        .await;
}

#[derive(Default)]
struct FaultWriter {
    failure: Mutex<Option<bool>>,
    writes: AtomicUsize,
    real: JsonFileStore,
}

#[async_trait::async_trait(?Send)]
impl SettingsWriter for FaultWriter {
    async fn write(&self, path: &str, settings: &ProjectSettings) -> Result<(), WriteFailure> {
        self.writes.fetch_add(1, Ordering::Relaxed);
        let failure = *self.failure.lock().unwrap();
        if let Some(renamed) = failure {
            if renamed {
                self.real.write(path, settings).await?;
            }
            return Err(WriteFailure {
                renamed,
                source: "synthetic write failure".into(),
            });
        }
        self.real.write(path, settings).await
    }
}

#[tokio::test]
async fn fences_provider_references_and_holds_events_until_an_uncertain_write_is_confirmed() {
    let root = tempfile::tempdir().unwrap();
    let workspace = root.path().to_str().unwrap();
    let writer = Arc::new(FaultWriter::default());
    let guard_active = Rc::new(Cell::new(false));
    let shared_active = Arc::new(AtomicBool::new(false));
    let store = LocalSettingsStore::open_with_writer(
        workspace,
        LocalSettingsStoreOptions {
            retain_provider_references: Some(Rc::new({
                let guard_active = Rc::clone(&guard_active);
                let shared_active = shared_active.clone();
                move |_, _| {
                    assert!(shared_active.load(Ordering::Relaxed));
                    assert!(!guard_active.replace(true));
                    let guard_active = Rc::clone(&guard_active);
                    Ok(ReferenceLease::new(move || {
                        assert!(guard_active.replace(false))
                    }))
                }
            })),
            shared: SettingsStoreOptions {
                retain_provider_references: Some(Arc::new({
                    let shared_active = shared_active.clone();
                    move |_, _| {
                        assert!(!shared_active.swap(true, Ordering::Relaxed));
                        let shared_active = shared_active.clone();
                        Ok(garcon_base::reference_retention::SendReferenceLease::new(
                            move || {
                                assert!(shared_active.swap(false, Ordering::Relaxed));
                            },
                        ))
                    }
                })),
                ..Default::default()
            },
            ..Default::default()
        },
        writer.clone(),
    )
    .await
    .unwrap();
    let select = |id| json!({ "chatTitle": { "apiProviderId": id } });
    let notifications = Rc::new(RefCell::new(Vec::new()));
    let stop = store.on_change({
        let notifications = Rc::clone(&notifications);
        Rc::new(move |event| {
            assert!(!shared_active.load(Ordering::Relaxed));
            assert!(
                !guard_active.get(),
                "provider write guard reaches the listener"
            );
            notifications.borrow_mut().push(event.clone());
            Ok(())
        })
    });
    assert!(
        store
            .shared()
            .set_ui_settings(select("bypass").as_object().unwrap())
            .await
            .is_err()
    );
    store
        .set_ui_settings(select("old").as_object().unwrap())
        .await
        .unwrap();
    assert_eq!(&*notifications.borrow(), &[SettingsChange::RemoteSettings]);
    notifications.borrow_mut().clear();
    *writer.failure.lock().unwrap() = Some(false);
    assert!(
        store
            .set_ui_settings(select("never").as_object().unwrap())
            .await
            .is_err()
    );
    assert!(!store.references_api_provider("never"));
    assert!(store.references_api_provider("old"));
    *writer.failure.lock().unwrap() = Some(true);
    assert!(
        store
            .set_ui_settings(select("candidate").as_object().unwrap())
            .await
            .is_err()
    );
    assert_eq!(
        store.ui_settings()["chatTitle"]["apiProviderId"],
        "candidate"
    );
    assert!(store.references_api_provider("old"));
    assert!(store.references_api_provider("candidate"));
    assert!(notifications.borrow().is_empty());
    assert!(store.confirm_durability().await.is_err());
    assert!(notifications.borrow().is_empty());
    *writer.failure.lock().unwrap() = None;
    store.confirm_durability().await.unwrap();
    assert_eq!(&*notifications.borrow(), &[SettingsChange::RemoteSettings]);
    assert!(!store.references_api_provider("old"));
    assert!(store.references_api_provider("candidate"));
    store.confirm_durability().await.unwrap();
    drop(stop);
    store
        .set_feature_settings(SettingsFeaturePatch::default())
        .await
        .unwrap();
    assert_eq!(notifications.borrow().len(), 1);
}

#[tokio::test]
async fn serializes_settings_writes_on_one_cache_and_preserves_unrelated_fields() {
    let root = tempfile::tempdir().unwrap();
    let workspace = root.path().to_str().unwrap();
    let store = LocalSettingsStore::open(workspace, LocalSettingsStoreOptions::default())
        .await
        .unwrap();
    assert!(!root.path().join("project-settings.json").exists());
    let patch = json!({"arbitraryUiPreference":{"1":1.0,"0":false},"appIdentity":{"title":" Tool & Team "}});
    let (ui, features) = tokio::join!(
        store.set_ui_settings(patch.as_object().unwrap()),
        store.set_feature_settings(SettingsFeaturePatch {
            transcript_search: Some(TranscriptSearchFeatureSettings { enabled: true }),
            ..Default::default()
        })
    );
    ui.unwrap();
    features.unwrap();
    let stored = LocalSettingsStore::open(workspace, LocalSettingsStoreOptions::default())
        .await
        .unwrap();
    assert!(stored.feature_settings().transcript_search.enabled);
    assert_eq!(stored.snapshot().remote_settings_version, 2);
    assert_eq!(stored.ui_settings()["appIdentity"]["title"], "Tool & Team");
    assert_eq!(
        stored.ui_settings()["arbitraryUiPreference"]["1"].as_f64(),
        Some(1.0)
    );
    let source_text = tokio::fs::read_to_string(root.path().join("project-settings.json"))
        .await
        .unwrap();
    assert!(source_text.contains("\"0\": false,\n      \"1\": 1\n"));
}

#[tokio::test]
async fn invalid_ui_generation_selection_uses_the_validation_error_class() {
    let root = tempfile::tempdir().unwrap();
    let store = LocalSettingsStore::open(
        root.path().to_str().unwrap(),
        LocalSettingsStoreOptions::default(),
    )
    .await
    .unwrap();
    let patch = json!({ "chatTitle": { "executorId": 42 } });
    let error = store
        .set_ui_settings(patch.as_object().unwrap())
        .await
        .unwrap_err();
    let metadata = error_metadata(error.as_ref());
    assert_eq!(metadata.name, "ValidationDomainError");
    assert_eq!(metadata.code, Some("VALIDATION_FAILED"));
    assert_eq!(error.to_string(), "Invalid executor ID");
    assert!(!root.path().join("project-settings.json").exists());
}

#[tokio::test]
async fn quarantines_non_object_settings_and_remains_fail_closed() {
    for bytes in [b"null".as_slice(), b"[]".as_slice()] {
        assert_non_object_settings_are_quarantined(bytes).await;
    }
}

async fn assert_non_object_settings_are_quarantined(bytes: &[u8]) {
    let root = tempfile::tempdir().unwrap();
    let workspace = root.path().to_str().unwrap();
    let file = root.path().join("project-settings.json");
    tokio::fs::write(&file, bytes).await.unwrap();
    let error = LocalSettingsStore::open(workspace, LocalSettingsStoreOptions::default())
        .await
        .err()
        .unwrap();
    let Some(ReadJsonStateError::Corrupt(error)) = error.downcast_ref::<ReadJsonStateError>()
    else {
        panic!("{error}");
    };
    let source = error.source().unwrap();
    assert_eq!(
        source.to_string(),
        "Project settings state must be a JSON object"
    );
    assert_eq!(error_metadata(source).name, "TypeError");
    assert!(!file.exists());
    assert!(
        LocalSettingsStore::open(workspace, LocalSettingsStoreOptions::default())
            .await
            .is_err()
    );
    let mut files = tokio::fs::read_dir(workspace).await.unwrap();
    let error_copy = files.next_entry().await.unwrap().unwrap();
    assert!(
        error_copy
            .file_name()
            .to_string_lossy()
            .starts_with("project-settings.json.corrupt-")
    );
    assert_eq!(tokio::fs::read(error_copy.path()).await.unwrap(), bytes);
}

#[tokio::test]
async fn only_pinned_order_changes_bump_remote_settings_and_chat_names_use_byte_limits() {
    let root = tempfile::tempdir().unwrap();
    let store = LocalSettingsStore::open(
        root.path().to_str().unwrap(),
        LocalSettingsStoreOptions::default(),
    )
    .await
    .unwrap();
    let events = Rc::new(RefCell::new(Vec::new()));
    let _stop = store.on_change({
        let events = events.clone();
        Rc::new(move |change| {
            events.borrow_mut().push(change.clone());
            Ok(())
        })
    });
    let chat = "1000000000000001";
    store.ensure_in_normal(chat).await.unwrap();
    assert_eq!(store.snapshot().remote_settings_version, 0);
    assert!(store.toggle_pin(chat).await.unwrap());
    assert_eq!(store.snapshot().remote_settings_version, 1);
    assert!(store.toggle_archive(chat).await.unwrap());
    assert!(store.confirm_archive_state(chat).await.unwrap());
    assert_eq!(store.snapshot().remote_settings_version, 2);
    assert!(!store.toggle_archive(chat).await.unwrap());
    assert_eq!(store.snapshot().remote_settings_version, 2);
    assert_eq!(
        events
            .borrow()
            .iter()
            .filter(|event| **event == SettingsChange::RemoteSettings)
            .count(),
        2,
    );
    let limit = garcon_contract::chat_title_contracts::CHAT_TITLE_MAX_BYTES;
    let at_limit = "\u{e9}".repeat(limit / 2);
    let invalid = format!("{at_limit}a");
    assert!(
        store
            .set_session_name(chat, &at_limit)
            .await
            .unwrap()
            .changed
    );
    assert!(store.set_session_name(chat, &invalid).await.is_err());
    assert_eq!(store.chat_name(chat).as_deref(), Some(at_limit.as_str()));
}

#[tokio::test]
async fn merges_executor_path_patches_and_preserves_recents_and_other_executors() {
    let root = tempfile::tempdir().unwrap();
    let store = LocalSettingsStore::open(
        root.path().to_str().unwrap(),
        LocalSettingsStoreOptions::default(),
    )
    .await
    .unwrap();
    let executor = "11111111-1111-4111-8111-111111111111";
    let other = "22222222-2222-4222-8222-222222222222";
    store.record_chat_startup(&json!({"executorId":executor,"projectPath":" /preserve/spaces ","agentId":"codex","model":"m"})).await;
    let patch = json!({"byExecutor":{
        (executor): {"defaultPath":"/chosen","pinnedPaths":["/one"]},
        (other): {"pinnedPaths":["/two"]},
    }});
    store
        .set_path_settings(patch.as_object().unwrap())
        .await
        .unwrap();
    assert_eq!(
        store.path_settings()["byExecutor"][executor],
        json!({
            "defaultPath":"/chosen","recentPaths":[" /preserve/spaces "],"pinnedPaths":["/one"],
        })
    );
    let bad = json!({"byExecutor":{(executor):{"recentPaths":[]}}});
    assert!(
        store
            .set_path_settings(bad.as_object().unwrap())
            .await
            .is_err()
    );
    store.forget_executor(executor).await.unwrap();
    assert!(store.path_settings()["byExecutor"].get(executor).is_none());
    assert_eq!(
        store.path_settings()["byExecutor"][other]["pinnedPaths"],
        json!(["/two"])
    );
    assert!(store.snapshot().recent_agent_settings.is_empty());
}

#[tokio::test]
async fn bun_and_rust_mutate_each_others_settings_without_losing_owned_fields() {
    let root = tempfile::tempdir().unwrap();
    let workspace = root.path().to_str().unwrap();
    let oracle = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/oracles/settings-disk.ts"
    );
    let run_bun = |action| async move {
        let output = tokio::process::Command::new("bun")
            .args([oracle, action, workspace])
            .kill_on_drop(true)
            .output()
            .await
            .unwrap();
        assert!(
            output.status.success(),
            "{action}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    run_bun("write").await;
    let store = LocalSettingsStore::open(workspace, LocalSettingsStoreOptions::default())
        .await
        .unwrap();
    assert_eq!(store.ui_settings()["appIdentity"]["title"], "Bun Title");
    assert_eq!(
        store.snapshot().chat_names["1000000000000001"],
        "Original chat"
    );
    assert_eq!(
        store.snapshot().recent_agent_settings[0].model,
        "fixture-model"
    );
    assert_eq!(
        store.snapshot().chat_folders[0].filter.tags,
        ["fixture-tag"]
    );
    assert_eq!(
        store.snapshot().saved_chat_searches[0].query,
        "fixture search"
    );
    assert_eq!(
        store.path_settings()["recentProjectPaths"],
        json!(["/fixture/project"])
    );
    let patch = json!({"appIdentity":{"title":" Rust Title "}});
    store
        .set_ui_settings(patch.as_object().unwrap())
        .await
        .unwrap();
    assert!(
        store
            .set_session_name("1000000000000002", "  Rust chat  ")
            .await
            .unwrap()
            .changed
    );
    assert!(
        !store
            .set_session_name("1000000000000002", "Rust chat")
            .await
            .unwrap()
            .changed
    );
    assert!(
        !store
            .set_session_name_if_absent("1000000000000002", "Other")
            .await
            .unwrap()
    );
    assert!(store.toggle_pin("1000000000000002").await.unwrap());
    store
        .record_chat_startup(&json!({
            "agentId":"codex", "model":"rust-model", "projectPath":"/fixture/rust",
            "permissionMode":"acceptEdits", "thinkingMode":"high",
        }))
        .await;
    drop(store);
    run_bun("verify-and-update").await;
    let store = LocalSettingsStore::open(workspace, LocalSettingsStoreOptions::default())
        .await
        .unwrap();
    assert_eq!(store.ui_settings()["appIdentity"]["title"], "Rust Title");
    assert!(store.feature_settings().transcript_search.enabled);
    assert_eq!(store.snapshot().remote_settings_version, 5);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = tokio::fs::metadata(root.path().join("project-settings.json"))
            .await
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }
}

// `setArchived` with a writer that fails after the rename. The plain cases are
// in `chat_order_state_tests.rs`.
mod desired_archive_state {
    use garcon_contract::chat_order_contracts::{
        PersistedChatOrderGroup, PersistedChatOrderGroup::*,
    };
    use serde_json::{Value, json};

    use super::*;
    use crate::settings::{ChatOrderStateMutationResult, SettingsChange};

    const KNOWN: [&str; 3] = ["a", "b", "c"];

    fn order(normal: &[&str]) -> Value {
        json!({
            "ui": {}, "paths": {}, "chatNames": {},
            "pinnedChatIds": [], "normalChatIds": normal, "archivedChatIds": [],
        })
    }

    fn state(result: &ChatOrderStateMutationResult) -> (PersistedChatOrderGroup, bool) {
        let ChatOrderStateMutationResult::Saved(response) = result else {
            panic!("the mutation is saved: {result:?}");
        };
        (response.order_group, response.changed)
    }

    async fn uncertain_store(workspace: &str, writer: Arc<FaultWriter>) -> Rc<LocalSettingsStore> {
        let store = LocalSettingsStore::open_with_writer(
            workspace,
            LocalSettingsStoreOptions::default(),
            writer.clone(),
        )
        .await
        .unwrap();
        store.save_settings(&order(&["a"])).await.unwrap();
        store
    }

    fn list_events(store: &Rc<LocalSettingsStore>) -> (Rc<RefCell<Vec<String>>>, Subscription) {
        let events = Rc::new(RefCell::new(Vec::new()));
        let stop = store.on_change({
            let events = events.clone();
            Rc::new(move |change| {
                events.borrow_mut().push(match change {
                    SettingsChange::List { reason, chat_id } => format!("{reason}:{chat_id}"),
                    SettingsChange::RemoteSettings => "remote".to_owned(),
                    other => format!("{other:?}"),
                });
                Ok(())
            })
        });
        (events, stop)
    }

    #[tokio::test]
    async fn confirms_archive_state_after_an_uncertain_operation_write() {
        enum Operation {
            Archive,
            Unarchive,
            PinArchived,
        }
        for operation in [
            Operation::Archive,
            Operation::Unarchive,
            Operation::PinArchived,
        ] {
            let root = tempfile::tempdir().unwrap();
            let workspace = root.path().to_str().unwrap();
            let writer = Arc::new(FaultWriter::default());
            let store =
                LocalSettingsStore::open_with_writer(workspace, Default::default(), writer.clone())
                    .await
                    .unwrap();
            let archived = matches!(operation, Operation::Archive);
            let mut initial = order(if archived { &["a"] } else { &[] });
            if !archived {
                initial["archivedChatIds"] = json!(["a"]);
            }
            store.save_settings(&initial).await.unwrap();
            *writer.failure.lock().unwrap() = Some(true);

            let result = match operation {
                Operation::Archive | Operation::Unarchive => store.toggle_archive("a").await,
                Operation::PinArchived => store.toggle_pin("a").await,
            };
            assert!(result.is_err());
            assert_eq!(store.is_archived("a"), archived);
            let writes_after_mutation = writer.writes.load(Ordering::Relaxed);
            *writer.failure.lock().unwrap() = None;

            assert_eq!(store.confirm_archive_state("a").await.unwrap(), archived);
            assert_eq!(
                writer.writes.load(Ordering::Relaxed),
                writes_after_mutation + 1
            );
            let reopened = LocalSettingsStore::open(workspace, Default::default())
                .await
                .unwrap();
            assert_eq!(reopened.is_archived("a"), archived);
        }
    }

    #[tokio::test]
    async fn reconciles_a_post_rename_archive_failure_before_evaluating_a_later_setter() {
        LocalSet::new()
            .run_until(async {
                let root = tempfile::tempdir().unwrap();
                let workspace = root.path().to_str().unwrap();
                let writer = Arc::new(FaultWriter::default());
                let store = uncertain_store(workspace, writer.clone()).await;
                let (events, _stop) = list_events(&store);

                *writer.failure.lock().unwrap() = Some(true);
                assert!(
                    store
                        .set_archived("a".to_owned(), true, |id| KNOWN.contains(&id))
                        .await
                        .is_err()
                );
                assert!(events.borrow().is_empty());
                *writer.failure.lock().unwrap() = None;
                assert_eq!(
                    state(
                        &store
                            .set_archived("a".to_owned(), false, |id| KNOWN.contains(&id))
                            .await
                            .unwrap(),
                    ),
                    (Normal, true)
                );

                store.drain_catalog_mutations().await;
                drop(store);
                drop(_stop);
                let reopened =
                    LocalSettingsStore::open(workspace, LocalSettingsStoreOptions::default())
                        .await
                        .unwrap();
                assert!(!reopened.is_archived("a"));
                assert_eq!(reopened.snapshot().normal_chat_ids, ["a"]);
                assert_eq!(
                    &*events.borrow(),
                    &["archive-toggled:a", "archive-toggled:a"]
                );
            })
            .await;
    }

    #[tokio::test]
    async fn publishes_a_recovered_legacy_archive_mutation_before_a_desired_state_no_op() {
        LocalSet::new()
            .run_until(async {
                let root = tempfile::tempdir().unwrap();
                let writer = Arc::new(FaultWriter::default());
                let store = uncertain_store(root.path().to_str().unwrap(), writer.clone()).await;
                let (events, _stop) = list_events(&store);

                *writer.failure.lock().unwrap() = Some(true);
                assert!(store.toggle_archive("a").await.is_err());
                assert!(events.borrow().is_empty());
                *writer.failure.lock().unwrap() = None;
                assert_eq!(
                    state(
                        &store
                            .set_archived("a".to_owned(), true, |id| KNOWN.contains(&id))
                            .await
                            .unwrap(),
                    ),
                    (Archived, false)
                );
                assert_eq!(&*events.borrow(), &["archive-toggled:a"]);
                store.drain_catalog_mutations().await;
            })
            .await;
    }

    #[derive(Default)]
    struct PausedFaultWriter {
        failure: Mutex<Option<bool>>,
        pause: AtomicBool,
        started: Notify,
        proceed: Notify,
        real: JsonFileStore,
    }

    #[async_trait::async_trait(?Send)]
    impl SettingsWriter for PausedFaultWriter {
        async fn write(&self, path: &str, settings: &ProjectSettings) -> Result<(), WriteFailure> {
            let failure = *self.failure.lock().unwrap();
            if let Some(renamed) = failure {
                if renamed {
                    self.real.write(path, settings).await?;
                }
                return Err(WriteFailure {
                    renamed,
                    source: "synthetic write failure".into(),
                });
            }
            if self.pause.swap(false, Ordering::Relaxed) {
                self.started.notify_one();
                self.proceed.notified().await;
            }
            self.real.write(path, settings).await
        }
    }

    fn settings_file(workspace: &str) -> std::path::PathBuf {
        std::path::Path::new(workspace).join("project-settings.json")
    }

    fn on_disk(workspace: &str) -> Value {
        garcon_js::json::from_slice(&std::fs::read(settings_file(workspace)).unwrap()).unwrap()
    }

    fn title_events(store: &Rc<LocalSettingsStore>) -> (Rc<RefCell<Vec<String>>>, Subscription) {
        let events = Rc::new(RefCell::new(Vec::new()));
        let stop = store.on_change({
            let events = events.clone();
            Rc::new(move |change| {
                if let SettingsChange::SessionName { chat_id, title } = change {
                    events.borrow_mut().push(format!("{chat_id}={title}"));
                }
                Ok(())
            })
        });
        (events, stop)
    }

    #[tokio::test]
    async fn retains_the_durability_fence_when_a_migrated_reload_fails_after_rename() {
        LocalSet::new()
            .run_until(async {
                let root = tempfile::tempdir().unwrap();
                let workspace = root.path().to_str().unwrap();
                let writer = Arc::new(FaultWriter::default());
                let store = LocalSettingsStore::open_with_writer(
                    workspace,
                    LocalSettingsStoreOptions::default(),
                    writer.clone(),
                )
                .await
                .unwrap();
                std::fs::write(
                    settings_file(workspace),
                    serde_json::to_vec(&json!({
                        "ui": {}, "paths": {}, "chatNames": {"abc": "Desired"},
                        "pinnedChatIds": ["abc"],
                    }))
                    .unwrap(),
                )
                .unwrap();

                *writer.failure.lock().unwrap() = Some(true);
                assert!(store.reload().await.is_err());
                assert!(store.set_session_name("abc", "Desired").await.is_err());

                *writer.failure.lock().unwrap() = None;
                let update = store.set_session_name("abc", "Desired").await.unwrap();
                assert_eq!((update.title.as_str(), update.changed), ("Desired", false));
            })
            .await;
    }

    #[tokio::test]
    async fn discards_pending_notifications_when_explicit_reload_adopts_different_state() {
        LocalSet::new()
            .run_until(async {
                let root = tempfile::tempdir().unwrap();
                let workspace = root.path().to_str().unwrap();
                let writer = Arc::new(FaultWriter::default());
                let store = LocalSettingsStore::open_with_writer(
                    workspace,
                    LocalSettingsStoreOptions::default(),
                    writer.clone(),
                )
                .await
                .unwrap();
                let (events, _stop) = title_events(&store);

                *writer.failure.lock().unwrap() = Some(true);
                assert!(store.set_session_name("abc", "A").await.is_err());
                let mut external = on_disk(workspace);
                external["chatNames"]["abc"] = json!("B");
                std::fs::write(
                    settings_file(workspace),
                    serde_json::to_vec(&external).unwrap(),
                )
                .unwrap();
                *writer.failure.lock().unwrap() = None;

                store.reload().await.unwrap();
                store.confirm_durability().await.unwrap();

                assert_eq!(store.chat_name("abc").as_deref(), Some("B"));
                assert!(events.borrow().is_empty());
                assert_eq!(on_disk(workspace)["chatNames"]["abc"], "B");
            })
            .await;
    }

    #[tokio::test]
    async fn serializes_explicit_reload_behind_durability_confirmation() {
        LocalSet::new()
            .run_until(async {
                let root = tempfile::tempdir().unwrap();
                let workspace = root.path().to_str().unwrap();
                let writer = Arc::new(PausedFaultWriter::default());
                let store = LocalSettingsStore::open_with_writer(
                    workspace,
                    LocalSettingsStoreOptions::default(),
                    writer.clone(),
                )
                .await
                .unwrap();
                let (events, _stop) = title_events(&store);

                *writer.failure.lock().unwrap() = Some(true);
                assert!(store.set_session_name("abc", "A").await.is_err());
                *writer.failure.lock().unwrap() = None;
                writer.pause.store(true, Ordering::Relaxed);
                let confirmation = tokio::task::spawn_local({
                    let store = store.clone();
                    async move { store.confirm_durability().await }
                });
                let deadline = std::time::Duration::from_secs(5);
                tokio::time::timeout(deadline, writer.started.notified())
                    .await
                    .expect("confirmation entered its write");
                let mut external = on_disk(workspace);
                external["chatNames"]["abc"] = json!("B");
                std::fs::write(
                    settings_file(workspace),
                    serde_json::to_vec(&external).unwrap(),
                )
                .unwrap();
                let mut reload = std::pin::pin!(store.reload());
                tokio::select! {
                    biased;
                    result = &mut reload => panic!("reload did not wait for confirmation: {result:?}"),
                    () = std::future::ready(()) => {}
                }

                writer.proceed.notify_one();
                tokio::time::timeout(deadline, confirmation).await.unwrap().unwrap().unwrap();
                tokio::time::timeout(deadline, reload).await.unwrap().unwrap();

                assert_eq!(store.chat_name("abc").as_deref(), Some("A"));
                assert_eq!(&*events.borrow(), &["abc=A"]);
                let update = store.set_session_name("abc", "B").await.unwrap();
                assert_eq!((update.title.as_str(), update.changed), ("B", true));
                assert_eq!(on_disk(workspace)["chatNames"]["abc"], "B");
            })
            .await;
    }

    #[tokio::test]
    async fn reconciles_a_post_rename_title_failure_before_evaluating_a_later_setter() {
        LocalSet::new()
            .run_until(async {
                let root = tempfile::tempdir().unwrap();
                let workspace = root.path().to_str().unwrap();
                let writer = Arc::new(FaultWriter::default());
                let store = LocalSettingsStore::open_with_writer(
                    workspace,
                    LocalSettingsStoreOptions::default(),
                    writer.clone(),
                )
                .await
                .unwrap();
                store.set_session_name("abc", "Original").await.unwrap();
                let (events, _stop) = title_events(&store);

                *writer.failure.lock().unwrap() = Some(true);
                assert!(store.set_session_name("abc", "Replacement").await.is_err());
                assert!(events.borrow().is_empty());
                *writer.failure.lock().unwrap() = None;
                let update = store.set_session_name("abc", "Original").await.unwrap();
                assert_eq!((update.title.as_str(), update.changed), ("Original", true));

                assert_eq!(on_disk(workspace)["chatNames"]["abc"], "Original");
                assert_eq!(&*events.borrow(), &["abc=Replacement", "abc=Original"]);
            })
            .await;
    }

    #[tokio::test]
    async fn publishes_a_recovered_title_change_before_a_same_value_retry_returns() {
        LocalSet::new()
            .run_until(async {
                let root = tempfile::tempdir().unwrap();
                let writer = Arc::new(FaultWriter::default());
                let store = LocalSettingsStore::open_with_writer(
                    root.path().to_str().unwrap(),
                    LocalSettingsStoreOptions::default(),
                    writer.clone(),
                )
                .await
                .unwrap();
                let (events, _stop) = title_events(&store);

                *writer.failure.lock().unwrap() = Some(true);
                assert!(store.set_session_name("abc", "Desired").await.is_err());
                *writer.failure.lock().unwrap() = None;
                let update = store.set_session_name("abc", "Desired").await.unwrap();

                assert_eq!((update.title.as_str(), update.changed), ("Desired", false));
                assert_eq!(&*events.borrow(), &["abc=Desired"]);
            })
            .await;
    }

    #[tokio::test]
    async fn keeps_cached_settings_unchanged_when_a_mutation_save_fails() {
        LocalSet::new()
            .run_until(async {
                let root = tempfile::tempdir().unwrap();
                let workspace = root.path().to_str().unwrap();
                let store =
                    LocalSettingsStore::open(workspace, LocalSettingsStoreOptions::default())
                        .await
                        .unwrap();
                store
                    .set_ui_settings(json!({"theme": "light"}).as_object().unwrap())
                    .await
                    .unwrap();
                let file = settings_file(workspace);
                std::fs::remove_file(&file).unwrap();
                std::fs::create_dir(&file).unwrap();

                assert!(
                    store
                        .set_ui_settings(json!({"theme": "dark"}).as_object().unwrap())
                        .await
                        .is_err()
                );
                assert_eq!(store.ui_settings()["theme"], "light");
            })
            .await;
    }

    #[tokio::test]
    async fn reconciles_a_post_rename_pin_failure_before_evaluating_a_later_setter() {
        LocalSet::new()
            .run_until(async {
                let root = tempfile::tempdir().unwrap();
                let workspace = root.path().to_str().unwrap();
                let writer = Arc::new(FaultWriter::default());
                let store = uncertain_store(workspace, writer.clone()).await;
                let (events, _stop) = list_events(&store);

                *writer.failure.lock().unwrap() = Some(true);
                assert!(
                    store
                        .set_pinned("a".to_owned(), true, |id| KNOWN.contains(&id))
                        .await
                        .is_err()
                );
                assert!(events.borrow().is_empty());
                *writer.failure.lock().unwrap() = None;
                assert_eq!(
                    state(
                        &store
                            .set_pinned("a".to_owned(), false, |id| KNOWN.contains(&id))
                            .await
                            .unwrap(),
                    ),
                    (Normal, true)
                );

                store.drain_catalog_mutations().await;
                drop(store);
                drop(_stop);
                let reopened =
                    LocalSettingsStore::open(workspace, LocalSettingsStoreOptions::default())
                        .await
                        .unwrap();
                assert!(reopened.snapshot().pinned_chat_ids.is_empty());
                assert_eq!(reopened.snapshot().normal_chat_ids, ["a"]);
                assert_eq!(
                    &*events.borrow(),
                    &["remote", "pinned-toggled:a", "remote", "pinned-toggled:a"]
                );
            })
            .await;
    }

    #[tokio::test]
    async fn publishes_a_recovered_legacy_pin_mutation_before_a_desired_state_no_op() {
        LocalSet::new()
            .run_until(async {
                let root = tempfile::tempdir().unwrap();
                let writer = Arc::new(FaultWriter::default());
                let store = uncertain_store(root.path().to_str().unwrap(), writer.clone()).await;
                let (events, _stop) = list_events(&store);

                *writer.failure.lock().unwrap() = Some(true);
                assert!(store.toggle_pin("a").await.is_err());
                assert!(events.borrow().is_empty());
                *writer.failure.lock().unwrap() = None;
                assert_eq!(
                    state(
                        &store
                            .set_pinned("a".to_owned(), true, |id| KNOWN.contains(&id))
                            .await
                            .unwrap(),
                    ),
                    (Pinned, false)
                );
                assert_eq!(&*events.borrow(), &["remote", "pinned-toggled:a"]);
                store.drain_catalog_mutations().await;
            })
            .await;
    }

    fn write_raw(workspace: &str, data: Value) {
        std::fs::write(
            settings_file(workspace),
            serde_json::to_vec_pretty(&data).unwrap(),
        )
        .unwrap();
    }

    #[tokio::test]
    async fn loads_and_returns_a_settings_file() {
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().to_str().unwrap();
        write_raw(
            workspace,
            json!({"ui": {"theme": "dark"}, "paths": {"lastDir": "/home"},
                "chatNames": {"123": "my chat"}}),
        );
        let store = LocalSettingsStore::open(workspace, LocalSettingsStoreOptions::default())
            .await
            .unwrap();

        let settings = store.reload().await.unwrap();

        assert_eq!(settings.ui["theme"], "dark");
        assert_eq!(settings.paths["lastDir"], "/home");
        assert_eq!(settings.chat_names["123"], "my chat");
    }

    #[tokio::test]
    async fn persists_after_save() {
        LocalSet::new()
            .run_until(async {
                let root = tempfile::tempdir().unwrap();
                let store = LocalSettingsStore::open(
                    root.path().to_str().unwrap(),
                    LocalSettingsStoreOptions::default(),
                )
                .await
                .unwrap();
                store
                    .save_settings(&json!({"ui": {}, "paths": {}, "chatNames": {"a": "title a"}}))
                    .await
                    .unwrap();

                let loaded = store.reload().await.unwrap();
                assert_eq!(loaded.chat_names["a"], "title a");
            })
            .await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn writes_owner_only_settings_files() {
        use std::os::unix::fs::PermissionsExt;
        LocalSet::new()
            .run_until(async {
                let root = tempfile::tempdir().unwrap();
                let workspace = root.path().to_str().unwrap();
                let store =
                    LocalSettingsStore::open(workspace, LocalSettingsStoreOptions::default())
                        .await
                        .unwrap();
                store
                    .save_settings(&json!({"ui": {}, "paths": {}, "chatNames": {}}))
                    .await
                    .unwrap();
                assert_eq!(
                    std::fs::metadata(settings_file(workspace))
                        .unwrap()
                        .permissions()
                        .mode()
                        & 0o777,
                    0o600
                );
            })
            .await;
    }

    #[tokio::test]
    async fn strips_unknown_top_level_fields_during_load() {
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().to_str().unwrap();
        write_raw(
            workspace,
            json!({"ui": {"theme": "dark"}, "paths": {}, "chatNames": {}, "version": 3,
                "chatSortOrder": "date", "projects": {}}),
        );
        let store = LocalSettingsStore::open(workspace, LocalSettingsStoreOptions::default())
            .await
            .unwrap();

        let settings = store.reload().await.unwrap();

        let value = serde_json::to_value(&*settings).unwrap();
        let keys: Vec<&str> = value
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert!(!keys.contains(&"chatSortOrder"));
        assert!(!keys.contains(&"projects"));
        assert_eq!(settings.remote_settings_version, 0);
        assert_eq!(settings.ui["theme"], "dark");
    }

    #[tokio::test]
    async fn returns_empty_settings_for_missing_file() {
        let root = tempfile::tempdir().unwrap();
        let store = LocalSettingsStore::open(root.path().to_str().unwrap(), Default::default())
            .await
            .unwrap();

        let snapshot = store.reload().await.unwrap();

        assert_eq!(
            serde_json::to_value(&*snapshot).unwrap(),
            json!({
                "features": {"transcriptSearch": {"enabled": false}, "agentCommands": {
                    "enabled": true, "chatIdDiscovery": true, "sendMessage": true,
                    "startAgent": true, "resumeAgent": true, "schedule": true, "tickets": true
                }},
                "ui": {}, "paths": {}, "chatNames": {}, "remoteSettingsVersion": 0,
                "pinnedChatIds": [], "normalChatIds": [], "archivedChatIds": [],
                "recentAgentSettings": [], "executionDefaults": {
                    "global": {"permissionMode": "default", "thinkingMode": "none", "agentSettingsById": {}},
                    "byAgent": {}
                },
                "chatFolders": [], "savedChatSearches": []
            })
        );
        assert!(!settings_file(root.path().to_str().unwrap()).exists());
    }

    #[tokio::test]
    async fn normalizes_invalid_execution_defaults_on_load() {
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().to_str().unwrap();
        write_raw(
            workspace,
            json!({"executionDefaults": {
                "global": {"permissionMode": "bogus", "thinkingMode": "very-hard",
                    "agentSettingsById": {"invalid": true}},
                "byAgent": {"codex": {"permissionMode": "manualBypass", "thinkingMode": "medium",
                    "agentSettingsById": {"codex": {"ownerId": "wrong", "schemaVersion": 1, "values": {}}}}}
            }}),
        );
        let store = LocalSettingsStore::open(workspace, Default::default())
            .await
            .unwrap();

        let snapshot = store.reload().await.unwrap();

        assert_eq!(
            serde_json::to_value(&snapshot.execution_defaults).unwrap(),
            json!({
                "global": {"permissionMode": "default", "thinkingMode": "none", "agentSettingsById": {}},
                "byAgent": {"codex": {"permissionMode": "manualBypass", "thinkingMode": "medium"}}
            })
        );
    }
}
