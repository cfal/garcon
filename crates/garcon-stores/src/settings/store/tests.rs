use std::path::Path;
use std::{cell::Cell, future::poll_fn, pin::pin, task::Poll};

use garcon_base::json_file_store::ReadJsonStateError;
use garcon_interface::diagnostics::error_metadata;
use serde_json::json;
use tokio::{sync::Notify, task::LocalSet};

use super::*;
use garcon_base::json_file_store::AtomicWriteFailure;
use garcon_contract::script_permissions::ExecutorScriptRules;

mod chat_order;

#[derive(Default)]
struct PausedWriter {
    pause: Cell<bool>,
    held_search: RefCell<Option<String>>,
    started: Notify,
    proceed: Notify,
    real: JsonFileStore,
}

#[async_trait::async_trait(?Send)]
impl AtomicJsonWriter<ProjectSettings> for PausedWriter {
    async fn write_json(
        &self,
        path: &Path,
        settings: &ProjectSettings,
    ) -> Result<(), AtomicWriteFailure> {
        if self.pause.get() {
            *self.held_search.borrow_mut() =
                settings.saved_chat_searches.first().map(|s| s.id.clone());
            self.started.notify_one();
            self.proceed.notified().await;
        }
        self.real.write_json(path, settings).await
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
async fn missing_workspace_policy_defaults_local_and_initial_rules_to_privileged() {
    let root = tempfile::tempdir().unwrap();
    let store = SettingsStore::open(root.path(), Default::default())
        .await
        .unwrap();
    let policy = store.script_policy().unwrap();
    assert_eq!(policy.local_script, ExecutorScriptRules::default());
    assert_eq!(policy.initial_script, ExecutorScriptRules::default());
    assert!(policy.initial_cli.rules.is_empty());
}

#[tokio::test]
async fn stored_script_policies_fail_closed_on_missing_or_malformed_values() {
    use garcon_contract::script_permissions::ExecutorScope;

    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("project-settings.json");
    let standard =
        ExecutorScriptRules::preset(garcon_contract::script_permissions::ScriptPreset::Standard);
    let read_only =
        ExecutorScriptRules::preset(garcon_contract::script_permissions::ScriptPreset::ReadOnly);
    let denied =
        ExecutorScriptRules::preset(garcon_contract::script_permissions::ScriptPreset::Off);
    let earlier = |value: &str, start: &str| {
        let mut rules: serde_json::Map<String, Value> = [
            "chat_id",
            "chat_data",
            "list_children",
            "resume_chat",
            "stop_chat",
            "reply_parent",
            "watch_turns",
            "retire_child",
            "copy_history",
            "delete_chat",
            "send_message",
            "schedule",
            "read_tickets",
            "write_tickets",
            "list_chats",
            "search_transcripts",
            "read_chat",
            "read_chat_details",
            "add_row",
            "add_row_other",
            "chat_status",
            "discover_agents",
            "manage_chats",
            "read_schedules",
            "manage_schedules",
            "export_chat",
            "fork_chat",
        ]
        .into_iter()
        .map(|key| (key.to_owned(), json!(value)))
        .collect();
        rules.insert("start_chat".into(), json!(start));
        rules.insert("change_target".into(), json!("allow"));
        rules
    };
    let mut unreadable = earlier("allow", "allow");
    unreadable.insert("read_chat".into(), Value::Null);
    let custom_cli = json!({"scope":"all-executors","rules":{"execution":"allow"}});
    let default_cli = json!({"scope":"this-executor","rules":{}});
    let mut standard_direct = standard.clone();
    standard_direct.scope = ExecutorScope::Direct;
    let mut read_only_shared = read_only.clone();
    read_only_shared.scope = ExecutorScope::AllExecutors;
    let cases = [
        (
            json!({"localScript":{"scope":"direct","rules":{"send_message":"allow"}},"initialScript":{"scope":"this-executor","rules":{}},"initialCli":custom_cli}),
            ExecutorScriptRules {
                scope: ExecutorScope::Direct,
                ..denied.clone()
            },
            denied.clone(),
            custom_cli.clone(),
        ),
        (
            json!({"scriptsEnabled":false,"scriptDefaults":{},"localScriptLimits":{"allowWorkspaceReads":false},"cliDefaults":{}}),
            ExecutorScriptRules::default(),
            ExecutorScriptRules::default(),
            default_cli.clone(),
        ),
        (
            json!({"localScript":{"scope":"direct","rules":earlier("allow", "allow")},"initialScript":{"scope":"all-executors","rules":earlier("allow", "deny")},"initialCli":custom_cli}),
            ExecutorScriptRules {
                scope: ExecutorScope::Direct,
                ..ExecutorScriptRules::default()
            },
            read_only_shared.clone(),
            custom_cli.clone(),
        ),
        (
            json!({"localScript":{"scope":"direct","rules":earlier("deny", "ask")},"initialScript":{"scope":"this-executor","rules":earlier("deny", "deny")},"initialCli":custom_cli}),
            standard_direct.clone(),
            denied.clone(),
            custom_cli.clone(),
        ),
        (
            json!({"localScript":{"scope":"this-executor","rules":unreadable},"initialScript":standard,"initialCli":custom_cli}),
            denied.clone(),
            standard.clone(),
            custom_cli.clone(),
        ),
        (
            json!({"scriptsEnabled":true,"scriptDefaults":{"start_chat":null}}),
            denied.clone(),
            denied.clone(),
            default_cli.clone(),
        ),
        (
            json!({"scriptsEnabled":true,"scriptDefaults":"malformed"}),
            denied.clone(),
            denied.clone(),
            default_cli.clone(),
        ),
        (
            json!({"scriptsEnabled":true,"scriptDefaults":{"start_chat":"ask"}}),
            standard.clone(),
            standard.clone(),
            default_cli.clone(),
        ),
        (
            json!({"initialScript":standard,"initialCli":custom_cli}),
            denied.clone(),
            standard.clone(),
            custom_cli.clone(),
        ),
        (
            json!({"localScript":standard_direct,"initialScript":read_only_shared,"initialCli":custom_cli}),
            standard_direct.clone(),
            read_only_shared.clone(),
            custom_cli.clone(),
        ),
        (
            json!({"localScript":null,"initialScript":standard,"initialCli":custom_cli}),
            denied.clone(),
            standard.clone(),
            custom_cli.clone(),
        ),
        (
            json!({"localScript":standard,"initialScript":{"scope":"this-executor","rules":{}},"initialCli":custom_cli}),
            standard.clone(),
            denied.clone(),
            custom_cli.clone(),
        ),
        (
            Value::Null,
            denied.clone(),
            denied.clone(),
            default_cli.clone(),
        ),
        (
            json!(["malformed"]),
            denied.clone(),
            denied.clone(),
            default_cli.clone(),
        ),
        (
            json!("malformed"),
            denied.clone(),
            denied.clone(),
            default_cli.clone(),
        ),
    ];
    for (raw, local, initial, cli) in cases {
        let settings = json!({"scriptPermissions":raw,"remoteSettingsVersion":17,"ui":{"appIdentity":{"title":"Synthetic"}}});
        tokio::fs::write(&path, settings.to_string()).await.unwrap();
        let store = SettingsStore::open(root.path(), Default::default())
            .await
            .unwrap();
        assert_eq!(store.ui_settings()["appIdentity"]["title"], "Synthetic");
        let policy = store.script_policy().unwrap();
        assert_eq!(policy.policy_revision, "17");
        assert_eq!(policy.local_script, local);
        assert_eq!(policy.initial_script, initial);
        assert_eq!(serde_json::to_value(&policy.initial_cli).unwrap(), cli);
        let persisted: Value =
            garcon_js::json::from_slice(&tokio::fs::read(&path).await.unwrap()).unwrap();
        assert_eq!(
            persisted["scriptPermissions"]["localScript"],
            serde_json::to_value(&local).unwrap()
        );
        assert_eq!(
            persisted["scriptPermissions"]["initialScript"],
            serde_json::to_value(&initial).unwrap()
        );
        assert_eq!(persisted["scriptPermissions"]["initialCli"], cli);
        let cleaned = tokio::fs::read(&path).await.unwrap();
        SettingsStore::open(root.path(), Default::default())
            .await
            .unwrap();
        assert_eq!(tokio::fs::read(&path).await.unwrap(), cleaned);
    }
}

#[tokio::test]
async fn a_cancelled_catalog_waiter_does_not_cancel_the_settings_write() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let writer = Rc::new(PausedWriter::default());
            let store = SettingsStore::open_with_writer(
                root.path().to_str().unwrap(),
                Default::default(),
                writer.clone(),
            )
            .await
            .unwrap();
            writer.pause.set(true);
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
            let reopened = SettingsStore::open(root.path().to_str().unwrap(), Default::default())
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
            let writer = Rc::new(PausedWriter::default());
            let store = SettingsStore::open_with_writer(
                root.path().to_str().unwrap(),
                Default::default(),
                writer.clone(),
            )
            .await
            .unwrap();
            writer.pause.set(true);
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
                writer.held_search.borrow().as_deref(),
                Some("fixture"),
                "the earlier catalog request must reach the held writer first"
            );
            assert!(
                store.saved_searches().is_empty(),
                "the held write is not published"
            );

            writer.pause.set(false);
            writer.proceed.notify_one();
            catalog.await.unwrap();
            assert_eq!(store.saved_searches()[0].id, "fixture");
            later_save.await.unwrap();
            assert!(store.saved_searches().is_empty());
            store.drain_catalog_mutations().await;
        })
        .await;
}

#[tokio::test]
async fn held_script_policy_write_refuses_editor_reads_until_durable_release() {
    use garcon_contract::script_permissions::{
        CliDefaults, CliPermissionKey, CliPermissionValue, SetWorkspaceScriptPermissionsRequest,
    };

    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let writer = Rc::new(PausedWriter::default());
            let store = SettingsStore::open_with_writer(
                root.path().to_str().unwrap(),
                Default::default(),
                writer.clone(),
            )
            .await
            .unwrap();
            let initial = store.script_policy_editor().unwrap();
            let authority = store.script_authority_generation().unwrap();
            assert!(initial.policy.initial_cli.rules.is_empty());
            let request = SetWorkspaceScriptPermissionsRequest {
                policy_revision: initial.policy.policy_revision.clone(),
                local_script: initial.policy.local_script.clone(),
                initial_script: initial.policy.initial_script.clone(),
                initial_cli: CliDefaults {
                    rules: [(CliPermissionKey::Execution, CliPermissionValue::Allow)].into(),
                    ..Default::default()
                },
            };
            writer.pause.set(true);
            let reply = tokio::task::spawn_local({
                let store = store.clone();
                async move { store.set_script_policy_editor(request).await }
            });
            writer.started.notified().await;
            assert!(store.script_policy_editor().is_none());
            assert_eq!(store.script_policy().unwrap(), initial.policy);
            reply.abort();
            assert!(reply.await.unwrap_err().is_cancelled());
            assert!(store.script_policy_editor().is_none());
            writer.pause.set(false);
            writer.proceed.notify_one();
            store.drain_catalog_mutations().await;
            let confirmed = store.script_policy_editor().unwrap();
            assert_eq!(store.script_authority_generation().unwrap(), authority);
            assert_eq!(confirmed.policy.policy_revision, "1");
            assert_eq!(
                confirmed
                    .policy
                    .initial_cli
                    .rules
                    .get(&CliPermissionKey::Execution),
                Some(&CliPermissionValue::Allow)
            );
            assert_eq!(confirmed.policy.initial_cli.rules.len(), 1);
            assert_eq!(confirmed.policy.local_script, initial.policy.local_script);
            let reopened = SettingsStore::open(root.path().to_str().unwrap(), Default::default())
                .await
                .unwrap();
            let persisted = reopened.script_policy_editor().unwrap();
            assert_eq!(persisted.policy.policy_revision, "1");
            assert_eq!(persisted.policy.initial_cli, confirmed.policy.initial_cli);
        })
        .await;
}

#[derive(Default)]
struct FaultWriter {
    failure: Cell<Option<bool>>,
    writes: Cell<usize>,
    real: JsonFileStore,
}

#[async_trait::async_trait(?Send)]
impl AtomicJsonWriter<ProjectSettings> for FaultWriter {
    async fn write_json(
        &self,
        path: &Path,
        settings: &ProjectSettings,
    ) -> Result<(), AtomicWriteFailure> {
        self.writes.set(self.writes.get() + 1);
        if let Some(renamed) = self.failure.get() {
            if renamed {
                self.real.write_json(path, settings).await?;
            }
            return Err(AtomicWriteFailure {
                renamed,
                cause: "synthetic write failure".into(),
            });
        }
        self.real.write_json(path, settings).await
    }
}

#[tokio::test]
async fn uncertain_local_rule_change_withholds_authority_until_confirmed() {
    use garcon_contract::script_permissions::SetWorkspaceScriptPermissionsRequest;

    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let writer = Rc::new(FaultWriter::default());
            let store = SettingsStore::open_with_writer(
                root.path().to_str().unwrap(),
                Default::default(),
                writer.clone(),
            )
            .await
            .unwrap();
            let before = store.script_policy().unwrap();
            let generation = store.script_authority_generation().unwrap();
            writer.failure.set(Some(true));
            assert!(
                store
                    .set_script_policy(SetWorkspaceScriptPermissionsRequest {
                        local_script: ExecutorScriptRules::preset(
                            garcon_contract::script_permissions::ScriptPreset::Standard
                        ),
                        ..before
                    })
                    .await
                    .is_err()
            );
            assert!(store.script_policy().is_none());
            assert!(store.script_authority_generation().is_none());
            writer.failure.set(None);
            store.confirm_durability().await.unwrap();
            let confirmed = store.script_policy().unwrap();
            assert_ne!(generation, store.script_authority_generation().unwrap());
            assert_eq!(
                confirmed.local_script,
                ExecutorScriptRules::preset(
                    garcon_contract::script_permissions::ScriptPreset::Standard
                )
            );
        })
        .await;
}

#[tokio::test]
async fn fences_provider_references_and_holds_events_until_an_uncertain_write_is_confirmed() {
    let root = tempfile::tempdir().unwrap();
    let workspace = root.path().to_str().unwrap();
    let writer = Rc::new(FaultWriter::default());
    let guard_active = Rc::new(Cell::new(false));
    let store = SettingsStore::open_with_writer(
        workspace,
        SettingsStoreOptions {
            retain_provider_references: Some(Rc::new({
                let guard_active = Rc::clone(&guard_active);
                move |_, _| {
                    assert!(!guard_active.replace(true));
                    let guard_active = Rc::clone(&guard_active);
                    Ok(ReferenceLease::new(move || {
                        assert!(guard_active.replace(false))
                    }))
                }
            })),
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
            assert!(
                !guard_active.get(),
                "provider write guard reaches the listener"
            );
            notifications.borrow_mut().push(event.clone());
            Ok(())
        })
    });
    store
        .set_ui_settings(select("old").as_object().unwrap())
        .await
        .unwrap();
    assert_eq!(&*notifications.borrow(), &[SettingsChange::RemoteSettings]);
    notifications.borrow_mut().clear();
    writer.failure.set(Some(false));
    assert!(
        store
            .set_ui_settings(select("never").as_object().unwrap())
            .await
            .is_err()
    );
    assert!(!store.references_api_provider("never"));
    assert!(store.references_api_provider("old"));
    writer.failure.set(Some(true));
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
    writer.failure.set(None);
    store.confirm_durability().await.unwrap();
    assert_eq!(&*notifications.borrow(), &[SettingsChange::RemoteSettings]);
    assert!(!store.references_api_provider("old"));
    assert!(store.references_api_provider("candidate"));
    store.confirm_durability().await.unwrap();
    drop(stop);
    store.set_transcript_search_enabled(false).await.unwrap();
    assert_eq!(notifications.borrow().len(), 1);
}

#[tokio::test]
async fn serializes_settings_writes_on_one_cache_and_preserves_unrelated_fields() {
    let root = tempfile::tempdir().unwrap();
    let workspace = root.path().to_str().unwrap();
    let store = SettingsStore::open(workspace, SettingsStoreOptions::default())
        .await
        .unwrap();
    assert!(!root.path().join("project-settings.json").exists());
    let patch = json!({"arbitraryUiPreference":{"1":1.0,"0":false},"appIdentity":{"title":" Tool & Team "}});
    let (ui, features) = tokio::join!(
        store.set_ui_settings(patch.as_object().unwrap()),
        store.set_transcript_search_enabled(true)
    );
    ui.unwrap();
    features.unwrap();
    let stored = SettingsStore::open(workspace, SettingsStoreOptions::default())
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
    let store = SettingsStore::open(
        root.path().to_str().unwrap(),
        SettingsStoreOptions::default(),
    )
    .await
    .unwrap();
    let patch = json!({ "chatTitle": { "executorId": 42 } });
    let error: Box<dyn std::error::Error> = store
        .set_ui_settings(patch.as_object().unwrap())
        .await
        .unwrap_err()
        .into();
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
    let error: Box<dyn std::error::Error> =
        SettingsStore::open(workspace, SettingsStoreOptions::default())
            .await
            .err()
            .unwrap()
            .into();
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
        SettingsStore::open(workspace, SettingsStoreOptions::default())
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
    let store = SettingsStore::open(
        root.path().to_str().unwrap(),
        SettingsStoreOptions::default(),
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
    store
        .ensure_in_normal(&chat.parse().unwrap())
        .await
        .unwrap();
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
    let store = SettingsStore::open(
        root.path().to_str().unwrap(),
        SettingsStoreOptions::default(),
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
        store.snapshot().paths["byExecutor"][executor],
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
    assert!(store.snapshot().paths["byExecutor"].get(executor).is_none());
    assert_eq!(
        store.snapshot().paths["byExecutor"][other]["pinnedPaths"],
        json!(["/two"])
    );
    assert!(store.snapshot().recent_agent_settings.is_empty());
}

#[tokio::test]
async fn bun_and_rust_mutate_each_others_settings_without_losing_owned_fields() {
    let root = tempfile::tempdir().unwrap();
    let workspace = root.path().to_str().unwrap();
    tokio::fs::write(
        root.path().join("project-settings.json"),
        include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/settings-v1.json"
        )),
    )
    .await
    .unwrap();
    let store = SettingsStore::open(workspace, SettingsStoreOptions::default())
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
        store.snapshot().paths["recentProjectPaths"],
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
    let store = SettingsStore::open(workspace, SettingsStoreOptions::default())
        .await
        .unwrap();
    assert_eq!(
        store.ui_settings()["arbitraryUiPreference"],
        json!({"keep": true})
    );
    let snapshot = store.snapshot();
    assert_eq!(snapshot.remote_settings_version, 4);
    assert_eq!(snapshot.chat_names["1000000000000001"], "Original chat");
    assert_eq!(snapshot.chat_names["1000000000000002"], "Rust chat");
    assert_eq!(snapshot.pinned_chat_ids, ["1000000000000002"]);
    assert_eq!(
        snapshot
            .recent_agent_settings
            .iter()
            .map(|item| item.model.as_str())
            .collect::<Vec<_>>(),
        ["rust-model", "fixture-model"]
    );
    assert_eq!(
        store.snapshot().paths["recentProjectPaths"],
        json!(["/fixture/rust", "/fixture/project"])
    );
    assert_eq!(snapshot.chat_folders[0].filter.tags, ["fixture-tag"]);
    assert_eq!(snapshot.saved_chat_searches[0].query, "fixture search");
    assert_eq!(
        serde_json::to_value(&snapshot.execution_defaults).unwrap()["byAgent"]["codex"]["thinkingMode"],
        "high"
    );
    store.set_transcript_search_enabled(true).await.unwrap();
    drop(store);
    let store = SettingsStore::open(workspace, SettingsStoreOptions::default())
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

    async fn uncertain_store(workspace: &str, writer: Rc<FaultWriter>) -> Rc<SettingsStore> {
        let store = SettingsStore::open_with_writer(
            workspace,
            SettingsStoreOptions::default(),
            writer.clone(),
        )
        .await
        .unwrap();
        store.save_settings(&order(&["a"])).await.unwrap();
        store
    }

    fn list_events(store: &Rc<SettingsStore>) -> (Rc<RefCell<Vec<String>>>, Subscription) {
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
            let writer = Rc::new(FaultWriter::default());
            let store =
                SettingsStore::open_with_writer(workspace, Default::default(), writer.clone())
                    .await
                    .unwrap();
            let archived = matches!(operation, Operation::Archive);
            let mut initial = order(if archived { &["a"] } else { &[] });
            if !archived {
                initial["archivedChatIds"] = json!(["a"]);
            }
            store.save_settings(&initial).await.unwrap();
            writer.failure.set(Some(true));

            let result = match operation {
                Operation::Archive | Operation::Unarchive => store.toggle_archive("a").await,
                Operation::PinArchived => store.toggle_pin("a").await,
            };
            assert!(result.is_err());
            assert_eq!(store.is_archived("a"), archived);
            let writes_after_mutation = writer.writes.get();
            writer.failure.set(None);

            assert_eq!(store.confirm_archive_state("a").await.unwrap(), archived);
            assert_eq!(writer.writes.get(), writes_after_mutation + 1);
            let reopened = SettingsStore::open(workspace, Default::default())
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
                let writer = Rc::new(FaultWriter::default());
                let store = uncertain_store(workspace, writer.clone()).await;
                let (events, _stop) = list_events(&store);

                writer.failure.set(Some(true));
                assert!(
                    store
                        .set_archived("a".to_owned(), true, |id| KNOWN.contains(&id))
                        .await
                        .is_err()
                );
                assert!(events.borrow().is_empty());
                writer.failure.set(None);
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
                let reopened = SettingsStore::open(workspace, SettingsStoreOptions::default())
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
                let writer = Rc::new(FaultWriter::default());
                let store = uncertain_store(root.path().to_str().unwrap(), writer.clone()).await;
                let (events, _stop) = list_events(&store);

                writer.failure.set(Some(true));
                assert!(store.toggle_archive("a").await.is_err());
                assert!(events.borrow().is_empty());
                writer.failure.set(None);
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
        failure: Cell<Option<bool>>,
        pause: Cell<bool>,
        started: Notify,
        proceed: Notify,
        real: JsonFileStore,
    }

    #[async_trait::async_trait(?Send)]
    impl AtomicJsonWriter<ProjectSettings> for PausedFaultWriter {
        async fn write_json(
            &self,
            path: &Path,
            settings: &ProjectSettings,
        ) -> Result<(), AtomicWriteFailure> {
            if let Some(renamed) = self.failure.get() {
                if renamed {
                    self.real.write_json(path, settings).await?;
                }
                return Err(AtomicWriteFailure {
                    renamed,
                    cause: "synthetic write failure".into(),
                });
            }
            if self.pause.replace(false) {
                self.started.notify_one();
                self.proceed.notified().await;
            }
            self.real.write_json(path, settings).await
        }
    }

    fn settings_file(workspace: &str) -> std::path::PathBuf {
        std::path::Path::new(workspace).join("project-settings.json")
    }

    fn on_disk(workspace: &str) -> Value {
        garcon_js::json::from_slice(&std::fs::read(settings_file(workspace)).unwrap()).unwrap()
    }

    fn title_events(store: &Rc<SettingsStore>) -> (Rc<RefCell<Vec<String>>>, Subscription) {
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
                let writer = Rc::new(FaultWriter::default());
                let store = SettingsStore::open_with_writer(
                    workspace,
                    SettingsStoreOptions::default(),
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

                writer.failure.set(Some(true));
                assert!(store.reload().await.is_err());
                assert!(store.set_session_name("abc", "Desired").await.is_err());

                writer.failure.set(None);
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
                let writer = Rc::new(FaultWriter::default());
                let store = SettingsStore::open_with_writer(
                    workspace,
                    SettingsStoreOptions::default(),
                    writer.clone(),
                )
                .await
                .unwrap();
                let (events, _stop) = title_events(&store);

                writer.failure.set(Some(true));
                assert!(store.set_session_name("abc", "A").await.is_err());
                let mut external = on_disk(workspace);
                external["chatNames"]["abc"] = json!("B");
                std::fs::write(
                    settings_file(workspace),
                    serde_json::to_vec(&external).unwrap(),
                )
                .unwrap();
                writer.failure.set(None);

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
                let writer = Rc::new(PausedFaultWriter::default());
                let store = SettingsStore::open_with_writer(
                    workspace,
                    SettingsStoreOptions::default(),
                    writer.clone(),
                )
                .await
                .unwrap();
                let (events, _stop) = title_events(&store);

                writer.failure.set(Some(true));
                assert!(store.set_session_name("abc", "A").await.is_err());
                writer.failure.set(None);
                writer.pause.set(true);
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
                let writer = Rc::new(FaultWriter::default());
                let store = SettingsStore::open_with_writer(
                    workspace,
                    SettingsStoreOptions::default(),
                    writer.clone(),
                )
                .await
                .unwrap();
                store.set_session_name("abc", "Original").await.unwrap();
                let (events, _stop) = title_events(&store);

                writer.failure.set(Some(true));
                assert!(store.set_session_name("abc", "Replacement").await.is_err());
                assert!(events.borrow().is_empty());
                writer.failure.set(None);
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
                let writer = Rc::new(FaultWriter::default());
                let store = SettingsStore::open_with_writer(
                    root.path().to_str().unwrap(),
                    SettingsStoreOptions::default(),
                    writer.clone(),
                )
                .await
                .unwrap();
                let (events, _stop) = title_events(&store);

                writer.failure.set(Some(true));
                assert!(store.set_session_name("abc", "Desired").await.is_err());
                writer.failure.set(None);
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
                let store = SettingsStore::open(workspace, SettingsStoreOptions::default())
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
                let writer = Rc::new(FaultWriter::default());
                let store = uncertain_store(workspace, writer.clone()).await;
                let (events, _stop) = list_events(&store);

                writer.failure.set(Some(true));
                assert!(
                    store
                        .set_pinned_with_authority(
                            "a".to_owned(),
                            true,
                            |id| KNOWN.contains(&id),
                            None
                        )
                        .await
                        .is_err()
                );
                assert!(events.borrow().is_empty());
                writer.failure.set(None);
                assert_eq!(
                    state(
                        &store
                            .set_pinned_with_authority(
                                "a".to_owned(),
                                false,
                                |id| KNOWN.contains(&id),
                                None
                            )
                            .await
                            .unwrap(),
                    ),
                    (Normal, true)
                );

                store.drain_catalog_mutations().await;
                drop(store);
                drop(_stop);
                let reopened = SettingsStore::open(workspace, SettingsStoreOptions::default())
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
                let writer = Rc::new(FaultWriter::default());
                let store = uncertain_store(root.path().to_str().unwrap(), writer.clone()).await;
                let (events, _stop) = list_events(&store);

                writer.failure.set(Some(true));
                assert!(store.toggle_pin("a").await.is_err());
                assert!(events.borrow().is_empty());
                writer.failure.set(None);
                assert_eq!(
                    state(
                        &store
                            .set_pinned_with_authority(
                                "a".to_owned(),
                                true,
                                |id| KNOWN.contains(&id),
                                None
                            )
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
        let store = SettingsStore::open(workspace, SettingsStoreOptions::default())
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
                let store = SettingsStore::open(
                    root.path().to_str().unwrap(),
                    SettingsStoreOptions::default(),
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
                let store = SettingsStore::open(workspace, SettingsStoreOptions::default())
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
        let store = SettingsStore::open(workspace, SettingsStoreOptions::default())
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
        let store = SettingsStore::open(root.path().to_str().unwrap(), Default::default())
            .await
            .unwrap();

        let snapshot = store.reload().await.unwrap();

        assert_eq!(
            serde_json::to_value(&*snapshot).unwrap(),
            json!({
                "features": DEFAULT_REMOTE_FEATURE_SETTINGS,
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
        let store = SettingsStore::open(workspace, Default::default())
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
