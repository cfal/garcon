use std::{
    cell::{Cell, RefCell},
    io,
    path::Path,
    rc::Rc,
};

use async_trait::async_trait;
use garcon_base::{
    json_file_store::{
        JsonFileStore,
        testing::{fail_directory_sync, hold_rename},
    },
    reference_retention::{ReferenceLease, RetainReferences},
};
use garcon_chats::{
    chat_id_allocator::ChatIdAllocator,
    registry_contracts::{ChatRegistryEntry, ChatRegistrySnapshot},
    registry_entry_codec::normalize_chat_registry_entry,
    store::{
        ChatMutationDurability, ChatRegistry, ChatRegistryOptions, ChatRegistryPatch,
        ChatRegistryProjectPathUpdate, ChatRemovalReason, NativeSessionLookupResult,
        NewChatRegistryEntry, ReconciledDurability, RegistryDurability, RegistryError,
        RegistryEvent, RegistryWriteFailure, RegistryWriter,
    },
};
use garcon_contract::{
    agent_integration::AgentSettingsEnvelope,
    chat_id::{ChatId, parse_chat_id},
    chat_modes::PermissionMode,
    error_codes::ErrorCode,
    script_permissions::{ScriptPermissions, ScriptPreset},
    trimmed_string::NonEmptyTrimmedString,
    ws_events::ChatProjectPathUpdatedPayload,
};
use garcon_interface::transcript::AgentNativeSessionRef;
use garcon_js::{
    OptionalNullable,
    clock::ManualClock,
    json::{Opaque, from_str},
};
use indexmap::IndexMap;
use serde_json::{Value, json};
use tokio::sync::oneshot;
use tokio::task::LocalSet;

const LOCAL: &str = "1783725900000200";
const REMOTE: &str = "1783725900000201";
const THIRD: &str = "1783725900000202";
const EXECUTOR: &str = "3502b645-222b-49d2-ac39-1c91f9fb1174";
const TIME: &str = "2026-01-01T00:00:00.000Z";
const REFUSED_EXECUTOR: &str = "7d0c2a51-5b7e-4c3a-9f1e-2b6d8c4a0e93";

fn directory() -> tempfile::TempDir {
    tempfile::Builder::new()
        .prefix("chat-registry-")
        .tempdir()
        .unwrap()
}

fn id(chat: &str) -> ChatId {
    parse_chat_id(&json!(chat)).unwrap()
}

fn fixture(chat: &str) -> ChatRegistryEntry {
    let opaque: Opaque =
        from_str(r#"{"b":1.0,"10":"ten","2":"two","big":9007199254740993,"exp21":1e21,"zero":-0}"#)
            .unwrap();
    let mut raw = json!({
        "agentId": "codex", "agentOwnershipEpoch": "fixture-epoch", "model": "fixture-model", "projectPath": "/workspace/project",
        "preambleSelection": { "revision": 0, "orderedPreambleIds": [] }, "parentChatId": null, "lineage": null,
        "agentSettingsById": { "codex": { "ownerId": "codex", "schemaVersion": 1 } }, "agentSessionId": "fixture-session",
        "carryOverSegments": [], "nativeSeedReceipt": null, "carryOverMigrationQuarantine": null,
    });
    raw["agentSettingsById"]["codex"]["values"] = (*opaque).clone();
    if chat == REMOTE {
        raw["executorId"] = json!(EXECUTOR);
        raw["parentChatId"] = json!(LOCAL);
        raw["lineage"] = json!({ "sourceChatId": LOCAL, "kind": "fork", "transcriptViewId": "fixture-view", "ordinal": 1 });
        raw["nativeSession"] = json!({ "ownerId": "codex", "schemaVersion": 1 });
        raw["nativeSession"]["value"] = (*opaque).clone();
        raw["apiProviderId"] = json!("fixture-provider");
        raw["modelEndpointId"] = json!("fixture-endpoint");
        raw["modelProtocol"] = json!("openai-compatible");
        raw["tags"] = json!(["fixture", "review"]);
        raw["permissionMode"] = json!("acceptEdits");
        raw["thinkingMode"] = json!("low");
        raw["pendingPreambleBoundary"] =
            json!({ "kind": "new-chat", "ownershipEpoch": "fixture-epoch" });
        raw["carryOverSegments"] = json!([{
            "id": "9df00801-0000-1000-9000-000000000009", "agentId": "codex", "model": "source-model",
            "capturedAt": TIME, "storedMessageCount": 2, "visibleMessageCount": 1, "trailingHandoff": null,
        }]);
    }
    normalize_chat_registry_entry(raw.as_object().unwrap(), chat).unwrap()
}

fn add(registry: &Rc<ChatRegistry>, chat: &str) {
    assert!(
        registry
            .add_chat(NewChatRegistryEntry {
                id: id(chat),
                entry: fixture(chat)
            })
            .unwrap()
    );
}

#[tokio::test]
async fn current_registries_interoperate_through_both_real_writers() {
    LocalSet::new()
        .run_until(async {
            let bun_directory = directory();
            let rust_directory = directory();
            let from_bun: Opaque = from_str(include_str!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/fixtures/registry-disk-write.json"
            )))
            .unwrap();
            tokio::fs::write(
                bun_directory.path().join("chats.json"),
                from_bun["file"].as_str().unwrap(),
            )
            .await
            .unwrap();
            tokio::fs::write(
                bun_directory.path().join("workspace-version.json"),
                b"{\"version\":10}\n",
            )
            .await
            .unwrap();
            let bun_registry = ChatRegistry::open(bun_directory.path()).await.unwrap();
            assert!(bun_registry.loaded_from_disk());
            assert_eq!(bun_registry.list_chat_ids(), [id(LOCAL), id(REMOTE)]);
            assert!(bun_registry.has_chat(LOCAL));
            assert!(bun_registry.get_chat(REMOTE).is_some());
            assert!(!bun_registry.has_chat("toString"));
            assert!(bun_registry.get_chat("__proto__").is_none());
            assert_eq!(
                bun_registry.lookup_native_session("fixture-session", Some("codex"), None),
                NativeSessionLookupResult::Found { chat_id: id(LOCAL) }
            );
            assert_eq!(
                bun_registry.lookup_native_session(
                    "fixture-session",
                    Some("codex"),
                    Some(EXECUTOR)
                ),
                NativeSessionLookupResult::Found {
                    chat_id: id(REMOTE)
                }
            );

            let native = ChatRegistry::open(rust_directory.path()).await.unwrap();
            assert!(!native.loaded_from_disk());
            tokio::fs::write(
                rust_directory.path().join("workspace-version.json"),
                b"{\"version\":10}\n",
            )
            .await
            .unwrap();
            add(&native, LOCAL);
            add(&native, REMOTE);
            native
                .update_chat_flushed(
                    LOCAL,
                    ChatRegistryPatch {
                        last_read_at: Some(OptionalNullable::some(TIME.into())),
                        ..Default::default()
                    },
                )
                .await
                .unwrap()
                .unwrap();
            let rust_bytes = tokio::fs::read_to_string(native.path()).await.unwrap();
            assert_eq!(
                rust_bytes,
                from_bun["file"].as_str().unwrap(),
                "new entries through both writers"
            );
            let reloaded_rust = ChatRegistry::open(rust_directory.path()).await.unwrap();
            assert_eq!(
                reloaded_rust.snapshot().iter().collect::<Vec<_>>(),
                bun_registry.snapshot().iter().collect::<Vec<_>>()
            );

            bun_registry
                .update_chat_phased(
                    REMOTE,
                    ChatRegistryPatch {
                        tags: Some(vec!["fixture".into(), "next".into()]),
                        ..Default::default()
                    },
                )
                .await
                .unwrap();
            bun_registry.flush().await.unwrap();
            let rewritten: Opaque = from_str(include_str!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/fixtures/registry-disk-rewrite.json"
            )))
            .unwrap();
            reloaded_rust
                .update_chat_phased(
                    REMOTE,
                    ChatRegistryPatch {
                        tags: Some(vec!["fixture".into(), "next".into()]),
                        ..Default::default()
                    },
                )
                .await
                .unwrap();
            reloaded_rust.flush().await.unwrap();
            assert_eq!(
                tokio::fs::read_to_string(reloaded_rust.path())
                    .await
                    .unwrap(),
                rewritten["file"].as_str().unwrap()
            );
            assert_eq!(
                tokio::fs::read_to_string(bun_registry.path())
                    .await
                    .unwrap(),
                rewritten["file"].as_str().unwrap(),
                "updated loaded entries in both directions"
            );
            let reloaded = ChatRegistry::open(rust_directory.path()).await.unwrap();
            assert_eq!(reloaded.get_chat(REMOTE).unwrap().tags, ["fixture", "next"]);
            assert_eq!(
                reloaded.get_chat(REMOTE).unwrap().parent_chat_id,
                Some(id(LOCAL))
            );
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                assert_eq!(
                    reloaded.path().metadata().unwrap().permissions().mode() & 0o777,
                    0o600
                );
            }
        })
        .await;
}

#[test]
fn allocation_is_monotonic_across_rollback_and_never_claims_an_existing_id() {
    let clock = Rc::new(ManualClock::new(1_783_725_900_000));
    let allocator = ChatIdAllocator::new(clock.clone());
    assert_eq!(
        allocator.allocate(|_| false).unwrap().as_str(),
        "1783725900000000"
    );
    assert_eq!(
        allocator
            .allocate(|candidate| candidate == "1783725900000001")
            .unwrap()
            .as_str(),
        "1783725900000002"
    );
    clock.advance(-1_000);
    assert_eq!(
        allocator.allocate(|_| false).unwrap().as_str(),
        "1783725900000003"
    );
}

#[derive(Clone, Copy)]
enum Fault {
    None,
    BeforeRename,
    AfterRename,
}

struct FaultWriter(Cell<Fault>);

#[async_trait(?Send)]
impl RegistryWriter for FaultWriter {
    async fn write(
        &self,
        path: &Path,
        snapshot: &ChatRegistrySnapshot,
    ) -> Result<(), RegistryWriteFailure> {
        let fault = self.0.replace(Fault::None);
        let fail = |renamed| RegistryWriteFailure {
            renamed,
            cause: Box::new(io::Error::other(if renamed {
                "synthetic sync failure"
            } else {
                "synthetic rename failure"
            })),
        };
        if matches!(fault, Fault::BeforeRename) {
            return Err(fail(false));
        }
        if matches!(fault, Fault::AfterRename) {
            let next = path.with_extension("fixture-tmp");
            let mut bytes = serde_json::to_vec_pretty(snapshot).unwrap();
            bytes.push(b'\n');
            tokio::fs::write(&next, bytes).await.unwrap();
            tokio::fs::rename(&next, path).await.unwrap();
            return Err(fail(true));
        }
        JsonFileStore::default().write(path, snapshot).await
    }
}

#[tokio::test]
async fn dropping_a_scoped_listener_removes_only_its_registration() {
    LocalSet::new()
        .run_until(async {
            let directory = directory();
            let registry = ChatRegistry::open(directory.path()).await.unwrap();
            let calls = Rc::new(Cell::new(0));
            let listener = Rc::new({
                let calls = calls.clone();
                move |_: &RegistryEvent| {
                    calls.set(calls.get() + 1);
                    Ok(())
                }
            });
            let first = registry.subscribe(listener.clone());
            let second = registry.subscribe(listener);
            add(&registry, LOCAL);
            assert_eq!(calls.get(), 2);
            drop(first);
            add(&registry, REMOTE);
            assert_eq!(calls.get(), 3);
            drop(second);
            add(&registry, THIRD);
            assert_eq!(calls.get(), 3);
            registry.flush().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn shutdown_flush_seals_an_idle_registry_before_the_future_is_polled() {
    LocalSet::new()
        .run_until(async {
            let directory = directory();
            let registry = ChatRegistry::open(directory.path()).await.unwrap();
            let progress = Rc::new(garcon_chats::ShutdownFlushProgress::new(
                garcon_chats::ShutdownFlushPhase::DrainingWrites,
            ));
            let flush = registry.flush_on_shutdown(progress);
            let result = registry.add_chat(NewChatRegistryEntry {
                id: id(LOCAL),
                entry: fixture(LOCAL),
            });
            assert!(matches!(
                result,
                Err(RegistryError::Domain(error)) if error.code == ErrorCode::SERVER_SHUTTING_DOWN
            ));
            flush.await.unwrap();
            assert!(
                !ChatRegistry::open(directory.path())
                    .await
                    .unwrap()
                    .has_chat(LOCAL)
            );
        })
        .await;
}

#[tokio::test]
async fn executor_handoff_preserves_launch_and_chat_restrictions() {
    LocalSet::new()
        .run_until(async {
            let root = directory();
            let registry = ChatRegistry::open(root.path()).await.unwrap();
            let launch: ScriptPermissions = serde_json::from_value(json!({
                "rules": { "read_chats": "allow" }
            }))
            .unwrap();
            let chat: ScriptPermissions = serde_json::from_value(json!({
                "rules": { "read_chats": "deny" }
            }))
            .unwrap();
            let mut entry = fixture(LOCAL);
            entry.script_permissions = launch.clone();
            entry.chat_script_permissions = chat.clone();
            registry
                .add_chat(NewChatRegistryEntry {
                    id: id(LOCAL),
                    entry,
                })
                .unwrap();
            registry.flush().await.unwrap();
            let registry = ChatRegistry::open(root.path()).await.unwrap();
            let source = registry.script_policy(LOCAL).unwrap();
            assert_eq!(source.launch_script_restriction, launch);
            assert_eq!(source.chat_script_permissions, chat);
            let effective = launch.intersect(&chat);
            assert_eq!(source.script_permissions, effective);
            registry
                .install_agent_ownership(
                    LOCAL,
                    None,
                    "/workspace/moved".into(),
                    ChatRegistryPatch::default(),
                )
                .await
                .unwrap();
            let relocated = registry.script_policy(LOCAL).unwrap();
            assert_eq!(relocated.launch_script_restriction, launch);
            assert_eq!(relocated.chat_script_permissions, chat);
            assert_eq!(relocated.script_permissions, effective);
            registry
                .install_agent_ownership(
                    LOCAL,
                    Some(EXECUTOR.into()),
                    "/remote".into(),
                    ChatRegistryPatch::default(),
                )
                .await
                .unwrap();
            let destination = registry.script_policy(LOCAL).unwrap();
            assert_ne!(destination.revision, source.revision);
            assert_eq!(destination.executor_id, EXECUTOR);
            assert_eq!(destination.launch_script_restriction, launch);
            assert_eq!(destination.chat_script_permissions, chat);
            assert_eq!(destination.script_permissions, effective);
            let reopened = ChatRegistry::open(root.path()).await.unwrap();
            let current = reopened.script_policy(LOCAL).unwrap();
            assert_eq!(current.executor_id, EXECUTOR);
            assert_eq!(current.launch_script_restriction, launch);
            assert_eq!(current.chat_script_permissions, chat);
            assert_eq!(current.script_permissions, effective);
            let path = registry.path();
            let mut old: Value = from_str(&tokio::fs::read_to_string(path).await.unwrap()).unwrap();
            old["sessions"][LOCAL]["launchScriptRestriction"] = json!({"mode":"custom","rules":{"start_chat":"deny"}});
            old["sessions"][LOCAL]["chatScriptPermissions"] = json!({"mode":"custom","rules":{"delete_chat":"deny"}});
            tokio::fs::write(path, old.to_string()).await.unwrap();
            let migrated = ChatRegistry::open(root.path()).await.unwrap();
            let policy = migrated.script_policy(LOCAL).unwrap();
            assert_eq!(policy.launch_script_restriction, ScriptPermissions::Preset(ScriptPreset::ReadOnly));
            assert_eq!(policy.chat_script_permissions, ScriptPermissions::EXECUTOR);
            let cleaned = tokio::fs::read(path).await.unwrap();
            assert_eq!(garcon_js::json::from_slice::<Value>(&cleaned).unwrap()["sessions"][LOCAL]["launchScriptRestriction"], "read-only");
            ChatRegistry::open(root.path()).await.unwrap();
            assert_eq!(tokio::fs::read(path).await.unwrap(), cleaned);
            let mut raw = serde_json::to_value(fixture(LOCAL)).unwrap();
            for old in [json!({"mode":"global"}), json!({"mode":"bypass"}), json!({"mode":"custom"}), json!({"mode":"custom","rules":{"start_chat":"global"}})] {
                raw["scriptPermissions"] = old;
                let inherited = normalize_chat_registry_entry(raw.as_object().unwrap(), LOCAL).unwrap();
                assert_eq!(inherited.chat_script_permissions, ScriptPermissions::EXECUTOR);
            }
            raw["scriptPermissions"] = json!({"mode":"off"});
            let normalized =
                normalize_chat_registry_entry(raw.as_object().unwrap(), LOCAL).unwrap();
            assert_eq!(normalized.script_permissions, ScriptPermissions::EXECUTOR);
            assert_eq!(normalized.chat_script_permissions, ScriptPermissions::OFF);
            assert!(
                serde_json::to_value(normalized)
                    .unwrap()
                    .get("scriptPermissions")
                    .is_none()
            );
        })
        .await;
}

#[tokio::test]
async fn chat_script_permissions_compare_save_and_fail_closed() {
    LocalSet::new()
        .run_until(async {
            let root = directory();
            let writer = Rc::new(FaultWriter(Cell::new(Fault::None)));
            let registry = ChatRegistry::open_with_options(
                root.path(),
                ChatRegistryOptions {
                    writer: writer.clone(),
                    save_delay: std::time::Duration::from_secs(3600),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
            add(&registry, LOCAL);
            registry.flush().await.unwrap();
            let events = Rc::new(RefCell::new(Vec::new()));
            let sink = events.clone();
            let _subscription = registry.subscribe(Rc::new(move |event| {
                sink.borrow_mut().push(event.clone());
                Ok(())
            }));
            let initial = registry.script_policy(LOCAL).unwrap();
            assert_eq!(initial.revision, 0);
            assert_eq!(initial.chat_script_permissions, ScriptPermissions::EXECUTOR);
            assert!(
                registry
                    .set_chat_script_permissions(LOCAL, 1, ScriptPermissions::OFF)
                    .await
                    .is_err()
            );
            assert!(events.borrow().is_empty());

            writer.0.set(Fault::BeforeRename);
            assert!(
                registry
                    .set_chat_script_permissions(LOCAL, 0, ScriptPermissions::OFF)
                    .await
                    .is_err()
            );
            assert_eq!(registry.script_policy(LOCAL).unwrap().revision, 0);
            assert!(events.borrow().is_empty());

            let updated = registry
                .set_chat_script_permissions(LOCAL, 0, ScriptPermissions::OFF)
                .await
                .unwrap()
                .unwrap();
            assert!(updated.changed);
            assert_eq!(updated.durability, RegistryDurability::Durable);
            let authority = registry.script_policy(LOCAL).unwrap();
            assert_eq!(authority.revision, 1);
            assert_eq!(authority.chat_script_permissions, ScriptPermissions::OFF);
            assert_eq!(authority.script_permissions, ScriptPermissions::OFF);
            assert_eq!(
                authority.launch_script_restriction,
                ScriptPermissions::EXECUTOR
            );
            assert!(matches!(
                &events.borrow()[..],
                [RegistryEvent::ChatScriptPermissionsUpdated(chat)] if chat.as_str() == LOCAL
            ));
            let stored: Value =
                from_str(&tokio::fs::read_to_string(registry.path()).await.unwrap()).unwrap();
            assert_eq!(
                stored["sessions"][LOCAL]["chatScriptPermissions"],
                json!("off")
            );
            assert!(
                stored["sessions"][LOCAL]
                    .get("launchScriptRestriction")
                    .is_none()
            );

            let unchanged = registry
                .set_chat_script_permissions(LOCAL, 1, ScriptPermissions::OFF)
                .await
                .unwrap()
                .unwrap();
            assert!(!unchanged.changed);
            assert_eq!(registry.script_policy(LOCAL).unwrap().revision, 1);
            assert_eq!(events.borrow().len(), 1);

            let inherited = registry
                .set_chat_script_permissions(LOCAL, 1, ScriptPermissions::default())
                .await
                .unwrap()
                .unwrap();
            assert!(inherited.changed);
            assert_eq!(registry.script_policy(LOCAL).unwrap().revision, 2);
            assert_eq!(events.borrow().len(), 2);
            let stored: Value =
                from_str(&tokio::fs::read_to_string(registry.path()).await.unwrap()).unwrap();
            assert!(
                stored["sessions"][LOCAL]
                    .get("chatScriptPermissions")
                    .is_none()
            );
            let reopened = ChatRegistry::open(root.path()).await.unwrap();
            assert_eq!(
                reopened
                    .script_policy(LOCAL)
                    .unwrap()
                    .chat_script_permissions,
                ScriptPermissions::EXECUTOR
            );
            assert!(
                reopened
                    .set_chat_script_permissions(REMOTE, 0, ScriptPermissions::OFF)
                    .await
                    .unwrap()
                    .is_none()
            );

            for malformed in [
                json!(null),
                json!({"mode": "invalid"}),
                json!({"mode": "custom", "rules": null}),
                json!({"mode": "custom", "rules": {"read_chat": null}}),
                json!({"mode": "custom", "rules": {"chat_id": "ask"}}),
                json!({"mode": "custom", "rules": {"retired_rule": "allow"}}),
            ] {
                let mut raw = serde_json::to_value(fixture(LOCAL)).unwrap();
                raw["chatScriptPermissions"] = malformed;
                let normalized =
                    normalize_chat_registry_entry(raw.as_object().unwrap(), LOCAL).unwrap();
                assert_eq!(normalized.chat_script_permissions, ScriptPermissions::OFF);
                assert_eq!(
                    serde_json::to_value(normalized).unwrap()["chatScriptPermissions"],
                    json!("off")
                );
            }
            reopened.drain().await;
            registry.drain().await;
        })
        .await;
}

#[tokio::test]
async fn phased_faults_separate_rejected_intents_from_renamed_uncertain_candidates() {
    LocalSet::new().run_until(async {
        let directory = directory();
        let writer = Rc::new(FaultWriter(Cell::new(Fault::None)));
        let options = ChatRegistryOptions { writer: writer.clone(), ..Default::default() };
        let registry = ChatRegistry::open_with_options(directory.path(), options).await.unwrap();
        add(&registry, REMOTE);
        registry.flush().await.unwrap();
        let events = Rc::new(RefCell::new(Vec::new()));
        let sink = events.clone();
        let _subscription = registry.subscribe(Rc::new(move |event| { sink.borrow_mut().push(event.clone()); Ok(()) }));
        let patch = || ChatRegistryPatch { tags: Some(vec!["new-tag".into()]), api_provider_id: Some(NonEmptyTrimmedString::new("candidate-provider")), ..Default::default() };
        writer.0.set(Fault::BeforeRename);
        assert!(matches!(registry.update_chat_phased(REMOTE, patch()).await, Err(RegistryError::Write(error)) if !error.renamed));
        assert_eq!(registry.get_chat(REMOTE).unwrap().tags, ["fixture", "review"]);
        assert!(!registry.references_api_provider("candidate-provider"));
        assert!(events.borrow().is_empty());

        writer.0.set(Fault::AfterRename);
        assert_eq!(registry.update_chat_phased(REMOTE, patch()).await.unwrap().unwrap().durability, RegistryDurability::Unknown);
        assert_eq!(registry.chat_mutation_durability(REMOTE), ChatMutationDurability::Unknown);
        assert!(registry.references_api_provider("fixture-provider"));
        assert!(registry.references_api_provider("candidate-provider"));
        assert!(matches!(registry.update_chat_phased(REMOTE, patch()).await, Err(RegistryError::DurabilityUnknown(_))));
        assert!(matches!(&events.borrow()[..], [RegistryEvent::ChatTagsUpdated(_)]));
        assert_eq!(registry.reconcile_unknown_durability(REMOTE).await, ReconciledDurability::Confirmed);
        assert!(!registry.references_api_provider("fixture-provider"));
        assert!(registry.references_api_provider("candidate-provider"));

        writer.0.set(Fault::AfterRename);
        let observed = ChatProjectPathUpdatedPayload { chat_id: REMOTE.into(), project_path: "/workspace/next".into(), effective_project_key: "/workspace/next".into(), previous_project_path: "/workspace/project".into() };
        assert_eq!(registry.update_observed_project_path(REMOTE, observed).await.unwrap().unwrap().durability, RegistryDurability::Unknown);
        assert_eq!(registry.get_chat(REMOTE).unwrap().project_path, "/workspace/project");
        let disk: Value = from_str(&tokio::fs::read_to_string(registry.path()).await.unwrap()).unwrap();
        assert_eq!(disk["sessions"][REMOTE]["projectPath"], "/workspace/next");
        assert!(matches!(&events.borrow()[..], [
            RegistryEvent::ChatTagsUpdated(_),
            RegistryEvent::ChatDurabilityConfirmed(chat)
        ] if chat.as_str() == REMOTE));
        assert_eq!(registry.reconcile_unknown_durability(REMOTE).await, ReconciledDurability::Confirmed);
        registry.remove_chat(REMOTE, ChatRemovalReason::UserDeletion).unwrap();
        assert!(registry.references_api_provider("candidate-provider"));
        registry.flush().await.unwrap();
        assert!(!registry.references_api_provider("candidate-provider"));
    }).await;
}

#[tokio::test]
async fn parent_cycles_are_rejected_and_never_rewrite_lineage_or_native_lookups() {
    LocalSet::new().run_until(async {
        let directory = directory();
        let registry = ChatRegistry::open(directory.path()).await.unwrap();
        add(&registry, LOCAL);
        add(&registry, REMOTE);
        add(&registry, THIRD);
        assert_eq!(registry.lookup_native_session("fixture-session", None, None), NativeSessionLookupResult::Ambiguous);
        let error = registry.set_delegation_parent_phased(LOCAL, Some(id(REMOTE))).await.unwrap_err();
        assert!(matches!(error, RegistryError::Domain(error) if error.code.as_str() == "CHAT_PARENT_CYCLE"));
        registry.set_delegation_parent_phased(REMOTE, None).await.unwrap().unwrap();
        let entry = registry.get_chat(REMOTE).unwrap();
        assert_eq!(entry.parent_chat_id, None);
        assert_eq!(entry.lineage.unwrap().source_chat_id, id(LOCAL));
        registry.remove_chat(THIRD, ChatRemovalReason::UserDeletion).unwrap();
        assert_eq!(registry.lookup_native_session("fixture-session", None, None), NativeSessionLookupResult::Found { chat_id: id(LOCAL) });
        registry.flush().await.unwrap();
    }).await;
}

type RenameGate = (oneshot::Sender<()>, oneshot::Receiver<()>);

#[derive(Default)]
struct PausedWriter {
    gate: RefCell<Option<RenameGate>>,
    allow_write: Cell<bool>,
}

#[async_trait(?Send)]
impl RegistryWriter for PausedWriter {
    async fn write(
        &self,
        path: &Path,
        snapshot: &ChatRegistrySnapshot,
    ) -> Result<(), RegistryWriteFailure> {
        let gate = self.gate.take();
        if let Some((entered, proceed)) = gate {
            entered.send(()).unwrap();
            proceed.await.unwrap();
            if !self.allow_write.get() {
                return Err(RegistryWriteFailure {
                    renamed: false,
                    cause: Box::new(io::Error::other("synthetic refused rename")),
                });
            }
        }
        JsonFileStore::default().write(path, snapshot).await
    }
}

#[tokio::test]
async fn a_late_rename_failure_cannot_roll_back_a_newer_chat_revision() {
    LocalSet::new()
        .run_until(async {
            let dir = directory();
            let writer = Rc::new(PausedWriter::default());
            let registry = ChatRegistry::open_with_options(
                dir.path(),
                ChatRegistryOptions {
                    writer: writer.clone(),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
            add(&registry, LOCAL);
            registry.flush().await.unwrap();
            let (entered, at_rename) = oneshot::channel();
            let (release, proceed) = oneshot::channel();
            writer.gate.replace(Some((entered, proceed)));
            let updating = registry.clone();
            let rejected = tokio::task::spawn_local(async move {
                updating
                    .update_chat_flushed(
                        LOCAL,
                        ChatRegistryPatch {
                            model: Some("earlier".into()),
                            ..Default::default()
                        },
                    )
                    .await
            });
            at_rename.await.unwrap();
            assert_eq!(registry.get_chat(LOCAL).unwrap().model, "fixture-model");
            registry
                .update_chat(
                    LOCAL,
                    ChatRegistryPatch {
                        model: Some("newer".into()),
                        ..Default::default()
                    },
                )
                .unwrap();
            release.send(()).unwrap();
            assert!(matches!(
                rejected.await.unwrap(),
                Err(RegistryError::Write(_))
            ));
            assert_eq!(registry.get_chat(LOCAL).unwrap().model, "newer");
            registry.flush().await.unwrap();
            assert_eq!(
                ChatRegistry::open(dir.path())
                    .await
                    .unwrap()
                    .get_chat(LOCAL)
                    .unwrap()
                    .model,
                "newer"
            );
        })
        .await;
}

#[tokio::test]
async fn malformed_or_legacy_registry_files_are_not_rewritten() {
    let dir = directory();
    let file = dir.path().join("chats.json");
    for (bytes, message) in [
        ("{invalid", "chats.json is not valid JSON"),
        (
            r#"{"version":5,"sessions":{}}"#,
            "Unsupported chat registry version: 5",
        ),
        (
            r#"{"version":6,"sessions":[]}"#,
            "Invalid chats.json: sessions must be an object",
        ),
    ] {
        tokio::fs::write(&file, bytes).await.unwrap();
        let Err(error) = ChatRegistry::open(dir.path()).await else {
            panic!("invalid registry opened")
        };
        assert_eq!(error.to_string(), message);
        assert_eq!(tokio::fs::read_to_string(&file).await.unwrap(), bytes);
    }
}

async fn on_disk(registry: &ChatRegistry) -> Value {
    from_str(&tokio::fs::read_to_string(registry.path()).await.unwrap()).unwrap()
}

fn invalid_message(error: RegistryError) -> String {
    match error {
        RegistryError::Invalid(message) => message,
        other => panic!("expected an invalid-entry error, got {other}"),
    }
}

#[tokio::test]
async fn new_chats_with_missing_or_inconsistent_fields_are_refused() {
    LocalSet::new()
        .run_until(async {
            let root = directory();
            let registry = ChatRegistry::open(root.path()).await.unwrap();
            add(&registry, LOCAL);
            let refused = |chat: &str, change: &dyn Fn(&mut ChatRegistryEntry)| {
                let mut entry = fixture(chat);
                change(&mut entry);
                invalid_message(
                    registry
                        .add_chat(NewChatRegistryEntry {
                            id: id(chat),
                            entry,
                        })
                        .unwrap_err(),
                )
            };
            assert_eq!(
                refused(THIRD, &|entry| entry.agent_id.clear()),
                "Agent not specified"
            );
            assert_eq!(
                refused(THIRD, &|entry| entry.executor_id =
                    OptionalNullable::some("not-an-executor".into())),
                "Invalid executor ID"
            );
            assert_eq!(
                refused(THIRD, &|entry| entry.model.clear()),
                "Model not specified"
            );
            assert_eq!(
                refused(THIRD, &|entry| entry.project_path.clear()),
                "Project path not specified"
            );
            assert_eq!(
                refused(LOCAL, &|_| {}),
                format!("Chat with ID {LOCAL} already exists")
            );
            assert_eq!(
                refused(REMOTE, &|entry| entry.agent_id = "claude".into()),
                format!("Native session owner mismatch for {REMOTE}")
            );
            assert_eq!(
                refused(THIRD, &|entry| entry.parent_chat_id = Some(id(THIRD))),
                format!("Chat {THIRD} cannot be its own parent")
            );
            assert!(!registry.has_chat(THIRD));
            assert!(!registry.has_chat(REMOTE));
        })
        .await;
}

#[tokio::test]
async fn patches_with_a_foreign_native_session_or_malformed_settings_are_refused() {
    LocalSet::new()
        .run_until(async {
            let root = directory();
            let registry = ChatRegistry::open(root.path()).await.unwrap();
            add(&registry, LOCAL);
            add(&registry, REMOTE);
            let foreign = ChatRegistryPatch {
                native_session: Some(Some(AgentNativeSessionRef {
                    owner_id: "claude".into(),
                    schema_version: 1,
                    value: Opaque::from_value(json!({})),
                })),
                ..Default::default()
            };
            assert_eq!(
                invalid_message(registry.update_chat(REMOTE, foreign).unwrap_err()),
                format!("Native session owner mismatch for {REMOTE}")
            );
            for (owner, schema_version, values) in [
                ("claude", 1, json!({})),
                ("codex", 0, json!({})),
                ("codex", 1, json!([])),
            ] {
                let settings = ChatRegistryPatch {
                    agent_settings_by_id: Some(IndexMap::from([(
                        "codex".to_owned(),
                        AgentSettingsEnvelope {
                            owner_id: owner.into(),
                            schema_version,
                            values: Opaque::from_value(values),
                        },
                    )])),
                    ..Default::default()
                };
                assert_eq!(
                    invalid_message(registry.update_chat(LOCAL, settings).unwrap_err()),
                    format!("Invalid agent settings for {LOCAL}")
                );
            }
            assert_eq!(
                registry
                    .get_chat(REMOTE)
                    .unwrap()
                    .native_session
                    .unwrap()
                    .owner_id,
                "codex"
            );
            assert_eq!(
                registry.get_chat(LOCAL).unwrap().agent_settings_by_id["codex"].schema_version,
                1
            );
        })
        .await;
}

#[tokio::test]
async fn an_ownership_install_inherits_its_provider_without_authorizing_new_selections() {
    LocalSet::new()
        .run_until(async {
            let root = directory();
            let retain: RetainReferences = Rc::new(|next, current| {
                if next
                    .iter()
                    .any(|id| id == "candidate" && !current.contains(id))
                {
                    return Err("provider unavailable for new selections".into());
                }
                Ok(ReferenceLease::new(|| {}))
            });
            let registry = ChatRegistry::open_with_options(
                root.path(),
                ChatRegistryOptions {
                    retain_provider_references: Some(retain),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
            add(&registry, LOCAL);
            registry.flush().await.unwrap();
            registry
                .update_chat_flushed(LOCAL, provider_patch())
                .await
                .unwrap_err();
            assert!(!registry.references_api_provider("candidate"));
            registry
                .install_agent_ownership(
                    LOCAL,
                    Some(EXECUTOR.into()),
                    "/workspace/next".into(),
                    provider_patch(),
                )
                .await
                .unwrap()
                .unwrap();
            let reopened = ChatRegistry::open(root.path()).await.unwrap();
            for store in [registry, reopened] {
                let entry = store.get_chat(LOCAL).unwrap();
                assert_eq!(entry.executor_id.as_deref(), Some(EXECUTOR));
                assert_eq!(entry.api_provider_id.as_deref(), Some("candidate"));
                assert!(store.references_api_provider("candidate"));
            }
        })
        .await;
}

#[tokio::test]
async fn an_execution_target_needs_an_executor_id_and_a_project_path() {
    LocalSet::new()
        .run_until(async {
            let root = directory();
            let registry = ChatRegistry::open(root.path()).await.unwrap();
            add(&registry, LOCAL);
            for (executor, project) in [
                (Some("not-an-executor".to_owned()), "/workspace/next"),
                (None, "   "),
            ] {
                let error = registry
                    .install_agent_ownership(
                        LOCAL,
                        executor,
                        project.into(),
                        ChatRegistryPatch::default(),
                    )
                    .await
                    .unwrap_err();
                assert_eq!(invalid_message(error), "Invalid execution target");
            }
            assert_eq!(
                registry.get_chat(LOCAL).unwrap().project_path,
                "/workspace/project"
            );
        })
        .await;
}

#[tokio::test]
async fn project_path_updates_must_name_their_chat_and_are_saved_before_they_return() {
    LocalSet::new()
        .run_until(async {
            let root = directory();
            let registry = ChatRegistry::open(root.path()).await.unwrap();
            add(&registry, LOCAL);
            let payload = |chat: &str| ChatProjectPathUpdatedPayload {
                chat_id: chat.into(),
                project_path: "/workspace/next".into(),
                effective_project_key: "/workspace/next".into(),
                previous_project_path: "/workspace/project".into(),
            };
            let update = |chat: &str| ChatRegistryProjectPathUpdate {
                path: payload(chat),
                native_session: OptionalNullable::ABSENT,
            };
            assert!(
                registry
                    .update_project_path(THIRD, update(THIRD))
                    .await
                    .unwrap()
                    .is_none()
            );
            assert_eq!(
                invalid_message(
                    registry
                        .update_project_path(LOCAL, update(REMOTE))
                        .await
                        .unwrap_err()
                ),
                format!("Project path update identity mismatch: {LOCAL}")
            );
            assert_eq!(
                invalid_message(
                    registry
                        .update_observed_project_path(LOCAL, payload(REMOTE))
                        .await
                        .unwrap_err()
                ),
                format!("Project path update identity mismatch: {LOCAL}")
            );
            assert_eq!(
                registry.get_chat(LOCAL).unwrap().project_path,
                "/workspace/project"
            );

            let updated = registry
                .update_project_path(LOCAL, update(LOCAL))
                .await
                .unwrap()
                .unwrap();
            assert_eq!(updated.entry.project_path, "/workspace/next");
            let disk: Value =
                from_str(&tokio::fs::read_to_string(registry.path()).await.unwrap()).unwrap();
            assert_eq!(disk["sessions"][LOCAL]["projectPath"], "/workspace/next");
        })
        .await;
}

#[tokio::test]
async fn project_path_changes_keep_mode_and_flush_or_restore_together() {
    LocalSet::new()
        .run_until(async {
            let root = directory();
            let writer = Rc::new(FaultWriter(Cell::new(Fault::None)));
            let registry = ChatRegistry::open_with_options(
                root.path(),
                ChatRegistryOptions {
                    writer: writer.clone(),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
            let mut entry = fixture(LOCAL);
            entry.permission_mode = PermissionMode::ManualBypass;
            assert!(
                registry
                    .add_chat(NewChatRegistryEntry {
                        id: id(LOCAL),
                        entry
                    })
                    .unwrap()
            );
            registry.flush().await.unwrap();
            let update = || ChatRegistryProjectPathUpdate {
                path: ChatProjectPathUpdatedPayload {
                    chat_id: LOCAL.into(),
                    project_path: "/next".into(),
                    effective_project_key: "/next".into(),
                    previous_project_path: "/workspace/project".into(),
                },
                native_session: OptionalNullable::ABSENT,
            };
            writer.0.set(Fault::BeforeRename);
            assert!(registry.update_project_path(LOCAL, update()).await.is_err());
            let current = registry.get_chat(LOCAL).unwrap();
            assert_eq!(current.project_path, "/workspace/project");
            assert_eq!(current.permission_mode, PermissionMode::ManualBypass);
            let disk = on_disk(&registry).await;
            assert_eq!(disk["sessions"][LOCAL]["projectPath"], "/workspace/project");
            assert_eq!(disk["sessions"][LOCAL]["permissionMode"], "manualBypass");
            let saved = registry
                .update_project_path(LOCAL, update())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(saved.entry.permission_mode, PermissionMode::ManualBypass);
            assert_eq!(saved.entry.project_path, "/next");
            let disk = on_disk(&registry).await;
            assert_eq!(disk["sessions"][LOCAL]["projectPath"], "/next");
            assert_eq!(disk["sessions"][LOCAL]["permissionMode"], "manualBypass");
        })
        .await;
}

#[tokio::test]
async fn a_flushed_update_that_cannot_be_written_restores_the_previous_entry() {
    LocalSet::new()
        .run_until(async {
            let root = directory();
            let writer = Rc::new(FaultWriter(Cell::new(Fault::None)));
            let options = ChatRegistryOptions {
                writer: writer.clone(),
                ..Default::default()
            };
            let registry = ChatRegistry::open_with_options(root.path(), options)
                .await
                .unwrap();
            add(&registry, LOCAL);
            registry.flush().await.unwrap();
            writer.0.set(Fault::BeforeRename);
            let error = registry
                .update_chat_flushed(
                    LOCAL,
                    ChatRegistryPatch {
                        model: Some("next-model".into()),
                        ..Default::default()
                    },
                )
                .await
                .unwrap_err();
            assert!(matches!(error, RegistryError::Write(ref failure) if !failure.renamed));
            assert_eq!(registry.get_chat(LOCAL).unwrap().model, "fixture-model");
            assert_eq!(
                registry.chat_mutation_durability(LOCAL),
                ChatMutationDurability::Confirmed
            );
            assert_eq!(
                on_disk(&registry).await["sessions"][LOCAL]["model"],
                "fixture-model"
            );
            registry.flush().await.unwrap();
            assert_eq!(registry.get_chat(LOCAL).unwrap().model, "fixture-model");
            assert_eq!(
                on_disk(&registry).await["sessions"][LOCAL]["model"],
                "fixture-model"
            );
        })
        .await;
}

#[tokio::test]
async fn an_unknown_save_stays_unknown_until_a_later_save_succeeds() {
    LocalSet::new()
        .run_until(async {
            let root = directory();
            let writer = Rc::new(FaultWriter(Cell::new(Fault::None)));
            let options = ChatRegistryOptions {
                writer: writer.clone(),
                ..Default::default()
            };
            let registry = ChatRegistry::open_with_options(root.path(), options)
                .await
                .unwrap();
            assert_eq!(
                registry.chat_mutation_durability(THIRD),
                ChatMutationDurability::Unavailable
            );
            assert_eq!(
                registry.reconcile_unknown_durability(THIRD).await,
                ReconciledDurability::Unavailable
            );
            add(&registry, LOCAL);
            registry.flush().await.unwrap();
            writer.0.set(Fault::AfterRename);
            let patch = ChatRegistryPatch {
                tags: Some(vec!["unconfirmed".into()]),
                ..Default::default()
            };
            assert_eq!(
                registry
                    .update_chat_phased(LOCAL, patch)
                    .await
                    .unwrap()
                    .unwrap()
                    .durability,
                RegistryDurability::Unknown
            );
            writer.0.set(Fault::BeforeRename);
            assert_eq!(
                registry.reconcile_unknown_durability(LOCAL).await,
                ReconciledDurability::StillUnknown
            );
            assert_eq!(
                registry.chat_mutation_durability(LOCAL),
                ChatMutationDurability::Unknown
            );
            assert_eq!(
                registry.reconcile_unknown_durability(LOCAL).await,
                ReconciledDurability::Confirmed
            );
            assert_eq!(
                registry.chat_mutation_durability(LOCAL),
                ChatMutationDurability::Confirmed
            );
            assert_eq!(registry.get_chat(LOCAL).unwrap().tags, ["unconfirmed"]);
            assert_eq!(
                on_disk(&registry).await["sessions"][LOCAL]["tags"],
                json!(["unconfirmed"])
            );
        })
        .await;
}

#[tokio::test]
async fn a_removed_remote_chat_keeps_its_executor_referenced_until_the_removal_is_saved() {
    LocalSet::new()
        .run_until(async {
            let root = directory();
            let requests = Rc::new(RefCell::new(Vec::new()));
            let released = Rc::new(RefCell::new(Vec::new()));
            let retain: RetainReferences = Rc::new({
                let requests = requests.clone();
                let released = released.clone();
                move |next: &[String], previous: &[String]| {
                    if next.iter().any(|executor| executor == REFUSED_EXECUTOR) {
                        return Err("the executor is being deleted".into());
                    }
                    let request = (next.to_vec(), previous.to_vec());
                    requests.borrow_mut().push(request.clone());
                    let released = released.clone();
                    Ok(ReferenceLease::new(move || {
                        released.borrow_mut().push(request);
                    }))
                }
            });
            let writer = Rc::new(FaultWriter(Cell::new(Fault::None)));
            let options = ChatRegistryOptions {
                writer: writer.clone(),
                retain_executor_references: Some(retain),
                ..Default::default()
            };
            let registry = ChatRegistry::open_with_options(root.path(), options)
                .await
                .unwrap();
            add(&registry, LOCAL);
            add(&registry, REMOTE);
            registry.flush().await.unwrap();
            assert!(on_disk(&registry).await["sessions"].get(REMOTE).is_some());
            let executor = vec![EXECUTOR.to_owned()];
            assert_eq!(
                *requests.borrow(),
                [
                    (Vec::<String>::new(), Vec::new()),
                    (executor.clone(), Vec::new())
                ]
            );
            assert_eq!(released.borrow().len(), 2, "an added chat releases at once");

            assert!(
                registry
                    .remove_chat(REMOTE, ChatRemovalReason::UserDeletion)
                    .unwrap()
            );
            assert_eq!(
                requests.borrow().last(),
                Some(&(Vec::new(), executor.clone()))
            );
            assert_eq!(released.borrow().len(), 2, "the removal holds its executor");
            assert!(on_disk(&registry).await["sessions"].get(REMOTE).is_some());

            writer.0.set(Fault::BeforeRename);
            assert!(matches!(
                registry.flush().await,
                Err(RegistryError::Write(ref failure)) if !failure.renamed
            ));
            assert_eq!(
                released.borrow().len(),
                2,
                "a refused save keeps the executor"
            );
            assert!(on_disk(&registry).await["sessions"].get(REMOTE).is_some());

            writer.0.set(Fault::AfterRename);
            assert!(matches!(
                registry.flush().await,
                Err(RegistryError::Write(ref failure)) if failure.renamed
            ));
            assert_eq!(
                released.borrow().len(),
                2,
                "an unconfirmed save keeps the executor"
            );

            registry.flush().await.unwrap();
            assert_eq!(released.borrow().len(), 3);
            assert_eq!(released.borrow().last(), Some(&(Vec::new(), executor)));
            assert!(on_disk(&registry).await["sessions"].get(REMOTE).is_none());

            let mut refused = fixture(REMOTE);
            refused.executor_id = OptionalNullable::some(REFUSED_EXECUTOR.into());
            assert!(matches!(
                registry.add_chat(NewChatRegistryEntry {
                    id: id(REMOTE),
                    entry: refused,
                }),
                Err(RegistryError::Reference(_))
            ));
            assert!(!registry.has_chat(REMOTE));
        })
        .await;
}

#[tokio::test]
async fn removing_an_absent_chat_changes_nothing() {
    LocalSet::new()
        .run_until(async {
            let root = directory();
            let registry = ChatRegistry::open(root.path()).await.unwrap();
            add(&registry, LOCAL);
            assert!(
                !registry
                    .remove_chat(THIRD, ChatRemovalReason::UserDeletion)
                    .unwrap()
            );
            assert!(
                !registry
                    .remove_chat(&format!(" {LOCAL}"), ChatRemovalReason::UserDeletion)
                    .unwrap()
            );
            assert!(registry.has_chat(LOCAL));
        })
        .await;
}

#[tokio::test]
async fn blank_routing_ids_heal_in_memory_until_the_next_registry_write() {
    LocalSet::new()
        .run_until(async {
            let dir = directory();
            let path = dir.path().join("chats.json");
            let mut entry = json!(fixture(LOCAL));
            entry["apiProviderId"] = json!("");
            entry["modelEndpointId"] = json!(" \t ");
            let original = json!({"version": 6, "sessions": {(LOCAL): entry}}).to_string();
            tokio::fs::write(&path, &original).await.unwrap();
            let registry = ChatRegistry::open(dir.path()).await.unwrap();
            let loaded = registry.get_chat(LOCAL).unwrap();
            assert!(loaded.api_provider_id.is_none());
            assert!(loaded.model_endpoint_id.is_none());
            assert_eq!(tokio::fs::read_to_string(path).await.unwrap(), original);
            registry
                .update_chat(
                    LOCAL,
                    ChatRegistryPatch {
                        tags: Some(vec!["updated".into()]),
                        ..Default::default()
                    },
                )
                .unwrap();
            registry.flush().await.unwrap();
            let disk = on_disk(&registry).await;
            for field in ["apiProviderId", "modelEndpointId"] {
                assert_eq!(disk["sessions"][LOCAL].get(field), Some(&Value::Null));
            }
        })
        .await;
}

#[tokio::test]
async fn script_launch_survives_restart_and_edits_until_reparenting() {
    LocalSet::new()
        .run_until(async {
            let root = directory();
            let registry = ChatRegistry::open(root.path()).await.unwrap();
            add(&registry, LOCAL);
            add(&registry, THIRD);
            let mut entry = fixture(REMOTE);
            let launch = garcon_chats::registry_contracts::ScriptLaunch {
                parent_chat_id: id(LOCAL),
                reference: Some("job-1".into()),
                turn_id: "turn-1".into(),
            };
            entry.script_launch = Some(launch.clone());
            registry
                .add_chat(NewChatRegistryEntry {
                    id: id(REMOTE),
                    entry,
                })
                .unwrap();
            registry.flush().await.unwrap();
            registry.drain().await;
            let registry = ChatRegistry::open(root.path()).await.unwrap();
            assert_eq!(
                registry.get_chat(REMOTE).unwrap().script_launch,
                Some(launch.clone())
            );
            registry
                .update_chat(
                    REMOTE,
                    ChatRegistryPatch {
                        tags: Some(vec!["filed".into()]),
                        ..Default::default()
                    },
                )
                .unwrap();
            registry.flush().await.unwrap();
            registry.drain().await;
            let registry = ChatRegistry::open(root.path()).await.unwrap();
            assert_eq!(
                registry.get_chat(REMOTE).unwrap().script_launch,
                Some(launch)
            );
            let events = Rc::new(RefCell::new(Vec::new()));
            let _subscription = registry.subscribe(Rc::new({
                let events = events.clone();
                let registry = Rc::downgrade(&registry);
                move |event| {
                    let current = registry.upgrade().unwrap().get_chat(REMOTE).unwrap();
                    assert!(current.script_launch.is_none());
                    events.borrow_mut().push(event.clone());
                    Ok(())
                }
            }));
            registry
                .set_delegation_parent_phased(REMOTE, Some(id(THIRD)))
                .await
                .unwrap()
                .unwrap();
            assert!(matches!(events.borrow().as_slice(),
                [RegistryEvent::ChatParentUpdated(first)] if first == &id(REMOTE)));
            registry.drain().await;
            let registry = ChatRegistry::open(root.path()).await.unwrap();
            let child = registry.get_chat(REMOTE).unwrap();
            assert_eq!(child.parent_chat_id, Some(id(THIRD)));
            assert!(child.script_launch.is_none());
            registry.drain().await;
        })
        .await;
}

#[test]
fn script_launch_cannot_claim_a_different_parent() {
    let mut raw = serde_json::to_value(fixture(REMOTE)).unwrap();
    raw["scriptLaunch"] = json!({"parentChatId": THIRD, "reference":"job-1", "turnId":"turn-1"});
    assert!(normalize_chat_registry_entry(raw.as_object().unwrap(), REMOTE).is_err());
}

#[tokio::test]
async fn parent_deletion_detaches_all_children_before_reuse_and_across_restart() {
    LocalSet::new()
        .run_until(async {
            let root = directory();
            let writer = Rc::new(PausedWriter::default());
            let registry = ChatRegistry::open_with_options(
                root.path(),
                ChatRegistryOptions {
                    writer: writer.clone(),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
            add(&registry, LOCAL);
            let mut child = fixture(REMOTE);
            child.script_launch = Some(garcon_chats::registry_contracts::ScriptLaunch {
                parent_chat_id: id(LOCAL),
                reference: Some("job-1".into()),
                turn_id: "turn-1".into(),
            });
            registry
                .add_chat(NewChatRegistryEntry {
                    id: id(REMOTE),
                    entry: child,
                })
                .unwrap();
            let mut other = fixture(THIRD);
            other.parent_chat_id = Some(id(LOCAL));
            registry
                .add_chat(NewChatRegistryEntry {
                    id: id(THIRD),
                    entry: other,
                })
                .unwrap();
            registry.flush().await.unwrap();
            let (entered, at_write) = oneshot::channel();
            let (release, proceed) = oneshot::channel();
            writer.gate.replace(Some((entered, proceed)));
            let updating = registry.clone();
            let pending = tokio::task::spawn_local(async move {
                updating
                    .update_chat_flushed(
                        REMOTE,
                        ChatRegistryPatch {
                            model: Some("changed".into()),
                            ..Default::default()
                        },
                    )
                    .await
            });
            at_write.await.unwrap();
            registry
                .remove_chat(LOCAL, ChatRemovalReason::UserDeletion)
                .unwrap();
            for child in [REMOTE, THIRD] {
                assert_eq!(registry.parent_revision(child), Some(1));
                assert_eq!(registry.get_chat(child).unwrap().parent_chat_id, None);
            }
            release.send(()).unwrap();
            assert!(matches!(
                pending.await.unwrap(),
                Err(RegistryError::Write(_))
            ));
            assert!(registry.get_chat(REMOTE).unwrap().script_launch.is_none());
            registry.flush().await.unwrap();
            let saved = on_disk(&registry).await;
            for child in [REMOTE, THIRD] {
                assert!(saved["sessions"][child]["parentChatId"].is_null());
                assert!(saved["sessions"][child].get("scriptLaunch").is_none());
            }
            registry.drain().await;
            let registry = ChatRegistry::open(root.path()).await.unwrap();
            add(&registry, LOCAL);
            for child in [REMOTE, THIRD] {
                let entry = registry.get_chat(child).unwrap();
                assert_eq!(entry.parent_chat_id, None);
                assert_eq!(entry.script_launch, None);
            }
            assert_eq!(
                registry
                    .get_chat(REMOTE)
                    .unwrap()
                    .lineage
                    .unwrap()
                    .source_chat_id,
                id(LOCAL)
            );
            registry.flush().await.unwrap();
            registry.drain().await;
        })
        .await;
}

#[tokio::test]
async fn delegation_distinguishes_invalid_and_absent_children() {
    let root = directory();
    let registry = ChatRegistry::open(root.path()).await.unwrap();
    assert!(matches!(
        registry.set_delegation_parent_phased("invalid", None).await,
        Err(RegistryError::Codec(_))
    ));
    assert!(
        registry
            .set_delegation_parent_phased(THIRD, None)
            .await
            .unwrap()
            .is_none()
    );
    registry.drain().await;
}

#[tokio::test]
async fn pending_parent_write_cannot_attach_to_a_replacement_parent() {
    LocalSet::new().run_until(async {
        let root = directory();
        let writer = Rc::new(PausedWriter::default());
        writer.allow_write.set(true);
        let registry = ChatRegistry::open_with_options(root.path(), ChatRegistryOptions {
            writer: writer.clone(), ..Default::default()
        }).await.unwrap();
        add(&registry, LOCAL);
        add(&registry, THIRD);
        registry.flush().await.unwrap();
        let (entered, at_write) = oneshot::channel();
        let (release, proceed) = oneshot::channel();
        writer.gate.replace(Some((entered, proceed)));
        let updating = registry.clone();
        let pending = tokio::task::spawn_local(async move {
            updating.set_delegation_parent_phased(THIRD, Some(id(LOCAL))).await
        });
        at_write.await.unwrap();
        registry.remove_chat(LOCAL, ChatRemovalReason::UserDeletion).unwrap();
        add(&registry, LOCAL);
        release.send(()).unwrap();
        let error = pending.await.unwrap().unwrap_err();
        assert!(matches!(error, RegistryError::Domain(cause) if cause.code == ErrorCode::STALE_CHAT_OWNERSHIP));
        assert_eq!(registry.get_chat(THIRD).unwrap().parent_chat_id, None);
        registry.flush().await.unwrap();
        registry.drain().await;
        let reopened = ChatRegistry::open(root.path()).await.unwrap();
        assert_eq!(reopened.get_chat(THIRD).unwrap().parent_chat_id, None);
        reopened.drain().await;
    }).await;
}

#[test]
fn loading_an_orphaned_launch_drops_membership_before_parent_id_reuse() {
    let mut entry = fixture(REMOTE);
    entry.script_launch = Some(garcon_chats::registry_contracts::ScriptLaunch {
        parent_chat_id: id(LOCAL),
        reference: Some("job-1".into()),
        turn_id: "turn-1".into(),
    });
    let mut raw = serde_json::to_value(ChatRegistrySnapshot::empty()).unwrap();
    raw["sessions"][REMOTE] = serde_json::to_value(entry).unwrap();
    let parsed = garcon_chats::registry_entry_codec::parse_registry(&raw).unwrap();
    let (_, child) = parsed.lookup(REMOTE).unwrap();
    assert_eq!(child.parent_chat_id, None);
    assert_eq!(child.script_launch, None);
}

#[tokio::test]
async fn preamble_notifications_follow_visible_selection_changes() {
    LocalSet::new()
        .run_until(async {
            let root = directory();
            let writer = Rc::new(FaultWriter(Cell::new(Fault::None)));
            let registry = ChatRegistry::open_with_options(
                root.path(),
                ChatRegistryOptions {
                    writer: writer.clone(),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
            add(&registry, LOCAL);
            registry.flush().await.unwrap();
            let revisions = Rc::new(RefCell::new(Vec::new()));
            let _subscription = registry.subscribe(Rc::new({
                let revisions = revisions.clone();
                let registry = Rc::downgrade(&registry);
                move |event| {
                    if let RegistryEvent::ChatPreambleSelectionUpdated(chat) = event {
                        assert_eq!(chat, &id(LOCAL));
                        let current = registry.upgrade().unwrap().get_chat(chat).unwrap();
                        revisions
                            .borrow_mut()
                            .push(current.preamble_selection.revision);
                    }
                    Ok(())
                }
            }));
            let patch = |revision| ChatRegistryPatch {
                preamble_selection: Some(garcon_contract::preambles::ChatPreambleSelection {
                    revision,
                    ordered_preamble_ids: Vec::new(),
                }),
                ..Default::default()
            };
            writer.0.set(Fault::BeforeRename);
            assert!(registry.update_chat_phased(LOCAL, patch(1)).await.is_err());
            assert!(revisions.borrow().is_empty());
            registry
                .update_chat_phased(LOCAL, patch(1))
                .await
                .unwrap()
                .unwrap();
            assert_eq!(*revisions.borrow(), [1]);
            registry
                .update_chat_phased(LOCAL, patch(1))
                .await
                .unwrap()
                .unwrap();
            assert_eq!(*revisions.borrow(), [1]);
            writer.0.set(Fault::AfterRename);
            let uncertain = registry
                .update_chat_phased(LOCAL, patch(2))
                .await
                .unwrap()
                .unwrap();
            assert_eq!(uncertain.durability, RegistryDurability::Unknown);
            assert_eq!(*revisions.borrow(), [1, 2]);
            registry.drain().await;
        })
        .await;
}

#[tokio::test]
async fn missing_parent_can_only_be_reaffirmed_without_changing_membership() {
    LocalSet::new().run_until(async {
        let root = directory();
        let registry = ChatRegistry::open(root.path()).await.unwrap();
        add(&registry, REMOTE);
        add(&registry, THIRD);
        registry.flush().await.unwrap();
        let revision = registry.parent_revision(REMOTE);
        let unchanged = registry.set_delegation_parent_phased(REMOTE, Some(id(LOCAL))).await.unwrap().unwrap();
        assert!(!unchanged.changed);
        assert_eq!(registry.parent_revision(REMOTE), revision);
        assert!(unchanged.entry.entry.script_launch.is_none());
        let error = registry.set_delegation_parent_phased(THIRD, Some(id(LOCAL))).await.unwrap_err();
        assert!(matches!(error, RegistryError::Domain(cause) if cause.code == ErrorCode::PARENT_CHAT_NOT_FOUND));
        assert!(registry.get_chat(THIRD).unwrap().parent_chat_id.is_none());
        registry.drain().await;
    }).await;
}

async fn run_registry_case<T>(case: impl Future<Output = T>) -> T {
    LocalSet::new()
        .run_until(tokio::time::timeout(
            std::time::Duration::from_secs(15),
            case,
        ))
        .await
        .unwrap()
}

fn assert_candidate(view: &ChatRegistry) {
    let chat = view.get_chat(REMOTE).unwrap();
    assert_eq!(chat.api_provider_id.as_deref(), Some("candidate"));
    assert_eq!(chat.tags, ["candidate"]);
    assert!(view.references_api_provider("candidate"));
    assert!(!view.references_api_provider("fixture-provider"));
}

async fn provider_registry(root: &Path) -> Rc<ChatRegistry> {
    let registry = ChatRegistry::open_with_options(
        root,
        ChatRegistryOptions {
            save_delay: std::time::Duration::from_secs(3600),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    add(&registry, LOCAL);
    add(&registry, REMOTE);
    registry.flush().await.unwrap();
    registry
}

fn provider_patch() -> ChatRegistryPatch {
    ChatRegistryPatch {
        api_provider_id: Some(NonEmptyTrimmedString::new("candidate")),
        tags: Some(vec!["candidate".into()]),
        ..Default::default()
    }
}

fn shutdown(
    registry: &Rc<ChatRegistry>,
) -> impl Future<Output = Result<(), RegistryError>> + use<> {
    registry.flush_on_shutdown(Rc::new(garcon_chats::ShutdownFlushProgress::new(
        garcon_chats::ShutdownFlushPhase::DrainingWrites,
    )))
}

#[tokio::test]
async fn registry_outcomes_live_rename_fences_ownership_until_shutdown_flush() {
    run_registry_case(live_rename_fences_ownership_until_shutdown_flush()).await;
}

async fn live_rename_fences_ownership_until_shutdown_flush() {
    let root = directory();
    let registry = provider_registry(root.path()).await;
    let original = registry.chat_ownership(REMOTE, EXECUTOR).unwrap();
    let incarnation = registry.chat_incarnation(REMOTE).unwrap();
    let calls = Rc::new(Cell::new(0));
    let count = calls.clone();
    let _subscription = registry.subscribe(Rc::new(move |event| {
        if matches!(event, RegistryEvent::ChatTagsUpdated(_)) {
            count.set(count.get() + 1);
        }
        Ok(())
    }));
    let fault = fail_directory_sync(registry.path().parent().unwrap());
    let result = registry.update_chat_flushed(REMOTE, provider_patch()).await;
    drop(fault);
    let disk = ChatRegistry::open(root.path()).await.unwrap();
    let durability = registry.chat_mutation_durability(REMOTE);
    let owner = registry.chat_ownership(REMOTE, EXECUTOR);
    let live = registry.get_chat(REMOTE).unwrap();
    let before = calls.get();
    assert!(matches!(result, Err(RegistryError::Write(error)) if error.renamed));
    assert_eq!(
        disk.get_chat(REMOTE).unwrap().api_provider_id.as_deref(),
        Some("candidate")
    );
    assert!(registry.references_api_provider("fixture-provider"));
    assert!(registry.references_api_provider("candidate"));
    shutdown(&registry).await.unwrap();
    let after = ChatRegistry::open(root.path()).await.unwrap();
    let saved = after.get_chat(REMOTE).unwrap();
    let current = registry.chat_ownership(REMOTE, EXECUTOR).unwrap();
    assert_eq!(registry.chat_incarnation(REMOTE), Some(incarnation));
    assert_eq!(saved.agent_ownership_epoch, live.agent_ownership_epoch);
    assert_eq!(saved.executor_id, live.executor_id);
    assert_eq!(
        registry.chat_mutation_durability(REMOTE),
        ChatMutationDurability::Confirmed
    );
    assert_eq!((before, calls.get()), (0, 0));
    assert_eq!(durability, ChatMutationDurability::Unknown);
    assert!(owner.is_none());
    assert_ne!(current, original);
    assert_candidate(&disk);
    assert_candidate(&after);
    assert_candidate(&registry);
    assert_eq!(saved.api_provider_id, live.api_provider_id);
    assert_eq!(saved.tags, live.tags);
}

#[tokio::test]
async fn registry_outcomes_shutdown_waits_for_detached_write() {
    run_registry_case(shutdown_waits_for_detached_write()).await;
}

async fn shutdown_waits_for_detached_write() {
    use garcon_chats::{ShutdownFlushPhase, ShutdownFlushProgress};
    use tokio::time::Instant;

    let root = directory();
    let registry = provider_registry(root.path()).await;
    let original = registry.chat_ownership(REMOTE, EXECUTOR).unwrap();
    let gate = hold_rename(registry.path(), 0);
    let updating = registry.clone();
    let mut waiter = tokio::task::spawn_local(async move {
        updating.update_chat_flushed(REMOTE, provider_patch()).await
    });
    tokio::select! {
        reached = gate.entered => reached.unwrap(),
        result = &mut waiter => panic!("write finished before gate {result:?}"),
    }
    waiter.abort();
    assert!(waiter.await.unwrap_err().is_cancelled());
    let progress = Rc::new(ShutdownFlushProgress::new(
        ShutdownFlushPhase::TakingWriteLock,
    ));
    let mut final_write = std::pin::pin!(registry.flush_on_shutdown(progress.clone()));
    assert!(futures::poll!(&mut final_write).is_pending());
    assert_eq!(
        progress.sample(Instant::now()).phase,
        ShutdownFlushPhase::DrainingWrites
    );
    let original_disk = ChatRegistry::open(root.path()).await.unwrap();
    assert!(original_disk.references_api_provider("fixture-provider"));
    assert_eq!(
        original_disk
            .get_chat(REMOTE)
            .unwrap()
            .api_provider_id
            .as_deref(),
        Some("fixture-provider")
    );
    let final_gate = hold_rename(registry.path(), 0);
    gate.release.send(Ok(())).unwrap();
    tokio::select! {
        result = &mut final_write => panic!("shutdown finished before final rename {result:?}"),
        reached = final_gate.entered => reached.unwrap(),
    }
    let sample = progress.sample(Instant::now());
    assert_eq!(sample.phase, ShutdownFlushPhase::WritingFinalSnapshot);
    assert_eq!(sample.stage, "rename_wait");
    final_gate.release.send(Ok(())).unwrap();
    final_write.await.unwrap();
    let disk = ChatRegistry::open(root.path()).await.unwrap();
    assert_eq!(registry.chat_ownership(REMOTE, EXECUTOR), Some(original));
    assert_candidate(&registry);
    assert_candidate(&disk);
}

#[tokio::test]
async fn registry_outcomes_observer_failure_preserves_commit() {
    let calls = observer_failure().await;
    assert_eq!(calls.iter().filter(|name| **name == "failed").count(), 1);
}

#[tokio::test]
async fn observer_failure_continues_to_recording_listener() {
    assert_eq!(observer_failure().await, ["failed", "recorded"]);
}

async fn observer_failure() -> Vec<&'static str> {
    run_registry_case(record_observer_failure()).await
}

async fn record_observer_failure() -> Vec<&'static str> {
    let root = directory();
    let registry = provider_registry(root.path()).await;
    let owner = registry.chat_ownership(REMOTE, EXECUTOR).unwrap();
    let calls = Rc::new(RefCell::new(Vec::new()));
    let failed = calls.clone();
    let _first = registry.subscribe(Rc::new(move |event| {
        if matches!(event, RegistryEvent::ChatTagsUpdated(id) if id.as_str() == REMOTE) {
            failed.borrow_mut().push("failed");
            return Err(io::Error::other("observer failure").into());
        }
        Ok(())
    }));
    let recorded = calls.clone();
    let _second = registry.subscribe(Rc::new(move |event| {
        if matches!(event, RegistryEvent::ChatTagsUpdated(id) if id.as_str() == REMOTE) {
            recorded.borrow_mut().push("recorded");
        }
        Ok(())
    }));
    let result = registry.update_chat_flushed(REMOTE, provider_patch()).await;
    let before = calls.borrow().clone();
    let check_commit = async || {
        let disk = ChatRegistry::open(root.path()).await.unwrap();
        assert_eq!(
            registry.chat_ownership(REMOTE, EXECUTOR).as_ref(),
            Some(&owner)
        );
        assert_eq!(
            registry.chat_mutation_durability(REMOTE),
            ChatMutationDurability::Confirmed
        );
        assert_candidate(&registry);
        assert_candidate(&disk);
    };
    check_commit().await;
    registry.flush().await.unwrap();
    check_commit().await;
    assert!(matches!(result, Err(RegistryError::Listener(_))));
    assert_eq!(*calls.borrow(), before);
    before
}

#[tokio::test]
async fn registry_outcomes_recheck_the_session_between_observers() {
    use garcon_chats::store::WriteOutcome;
    run_registry_case(async {
        let root = directory();
        let registry = provider_registry(root.path()).await;
        let weak = Rc::downgrade(&registry);
        let _first = registry.subscribe(Rc::new(move |event| {
            if matches!(event, RegistryEvent::ChatTagsUpdated(_)) {
                weak.upgrade()
                    .unwrap()
                    .update_chat(
                        REMOTE,
                        ChatRegistryPatch {
                            agent_session_id: Some(Some("replacement-session".into())),
                            ..Default::default()
                        },
                    )
                    .unwrap();
            }
            Ok(())
        }));
        let _second = registry.subscribe(Rc::new(|event| {
            assert!(!matches!(event, RegistryEvent::ChatTagsUpdated(_)));
            Ok(())
        }));
        let result = registry.update_chat_outcome(REMOTE, provider_patch()).await;
        assert!(matches!(
            result,
            WriteOutcome::Replaced {
                written: Some(RegistryDurability::Durable),
                ..
            }
        ));
        registry.flush().await.unwrap();
        let disk = ChatRegistry::open(root.path()).await.unwrap();
        assert_eq!(
            disk.get_chat(REMOTE).unwrap().agent_session_id.as_deref(),
            Some("replacement-session")
        );
    })
    .await;
}

#[tokio::test]
async fn registry_outcomes_live_observer_errors_preserve_registration_and_edits() {
    run_registry_case(async {
        let root = directory();
        let registry = ChatRegistry::open(root.path()).await.unwrap();
        let calls = Rc::new(Cell::new(0));
        let recorder = calls.clone();
        let _first =
            registry.subscribe(Rc::new(
                |_| Err(io::Error::other("observer failure").into()),
            ));
        let _second = registry.subscribe(Rc::new(move |_| {
            recorder.set(recorder.get() + 1);
            Ok(())
        }));
        add(&registry, LOCAL);
        registry
            .update_chat(
                LOCAL,
                ChatRegistryPatch {
                    tags: Some(vec!["edited".into()]),
                    ..Default::default()
                },
            )
            .unwrap()
            .unwrap();
        assert_eq!(calls.get(), 2);
        registry.flush().await.unwrap();
        let disk = ChatRegistry::open(root.path()).await.unwrap();
        assert_eq!(disk.get_chat(LOCAL).unwrap().tags, ["edited"]);
        assert_eq!(calls.get(), 2);
    })
    .await;
}

#[tokio::test]
async fn failing_live_listener_cannot_forward_a_read_to_a_successor_or_supersede_a_newer_read() {
    run_registry_case(async {
        for replace in [false, true] {
            let root = directory();
            let registry = ChatRegistry::open(root.path()).await.unwrap();
            add(&registry, LOCAL);
            let read = |time: &str| ChatRegistryPatch {
                last_read_at: Some(OptionalNullable::some(time.into())),
                ..Default::default()
            };
            let newer = "2026-01-02T00:00:00.000Z";
            let owner = registry.clone();
            let _first = registry.subscribe(Rc::new(move |event| {
                if let RegistryEvent::ChatReadUpdated(_, value) = event
                    && value.as_deref() == Some(TIME)
                {
                    if replace {
                        owner
                            .remove_chat(LOCAL, ChatRemovalReason::UserDeletion)
                            .unwrap();
                        add(&owner, LOCAL);
                    } else {
                        owner.update_chat(LOCAL, read(newer)).unwrap();
                    }
                    return Err(io::Error::other("observer failure").into());
                }
                Ok(())
            }));
            let reads = Rc::new(RefCell::new(Vec::new()));
            let sink = reads.clone();
            let _second = registry.subscribe(Rc::new(move |event| {
                if let RegistryEvent::ChatReadUpdated(_, value) = event {
                    sink.borrow_mut().push(value.clone());
                }
                Ok(())
            }));
            registry.update_chat(LOCAL, read(TIME)).unwrap().unwrap();
            if replace {
                assert!(reads.borrow().is_empty());
            } else {
                assert_eq!(
                    reads.borrow().as_slice(),
                    [OptionalNullable::some(newer.to_owned())]
                );
            }
            registry.drain().await;
        }
    })
    .await;
}

#[tokio::test]
async fn covering_save_confirms_once_and_stops_delivery_on_replacement() {
    run_registry_case(async {
        let root = directory();
        let registry = provider_registry(root.path()).await;
        let fault = fail_directory_sync(registry.path().parent().unwrap());
        assert!(
            registry
                .update_chat_flushed(REMOTE, provider_patch())
                .await
                .is_err()
        );
        drop(fault);
        assert_eq!(
            registry.chat_mutation_durability(REMOTE),
            ChatMutationDurability::Unknown
        );
        let calls = Rc::new(Cell::new(0));
        let first = calls.clone();
        let owner = registry.clone();
        let _first = registry.subscribe(Rc::new(move |event| {
            if let RegistryEvent::ChatDurabilityConfirmed(chat) = event {
                assert_eq!(chat.as_str(), REMOTE);
                assert_eq!(
                    owner.chat_mutation_durability(REMOTE),
                    ChatMutationDurability::Confirmed
                );
                first.set(first.get() + 1);
                owner
                    .remove_chat(REMOTE, ChatRemovalReason::UserDeletion)
                    .unwrap();
                add(&owner, REMOTE);
                return Err(io::Error::other("confirmation observer failed").into());
            }
            Ok(())
        }));
        let _second = registry.subscribe(Rc::new(|event| {
            assert!(!matches!(event, RegistryEvent::ChatDurabilityConfirmed(_)));
            Ok(())
        }));
        registry.flush().await.unwrap();
        registry.flush().await.unwrap();
        assert_eq!(calls.get(), 1);
    })
    .await;
}

#[derive(Default)]
struct SnapshotWriter(RefCell<Option<ChatRegistrySnapshot>>);

#[async_trait(?Send)]
impl RegistryWriter for SnapshotWriter {
    async fn write(
        &self,
        _: &Path,
        snapshot: &ChatRegistrySnapshot,
    ) -> Result<(), RegistryWriteFailure> {
        self.0.replace(Some(snapshot.clone()));
        Ok(())
    }
}

#[tokio::test]
async fn flushed_edits_share_unchanged_registry_entries_with_captured_snapshots() {
    run_registry_case(async {
        let root = directory();
        let writer = Rc::new(SnapshotWriter::default());
        let registry = ChatRegistry::open_with_options(
            root.path(),
            ChatRegistryOptions {
                writer: writer.clone(),
                save_delay: std::time::Duration::from_secs(3600),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        let entry = fixture(LOCAL);
        for offset in 0..1024 {
            let chat = (1_783_725_900_000_200_u64 + offset).to_string();
            assert!(
                registry
                    .add_chat(NewChatRegistryEntry {
                        id: id(&chat),
                        entry: entry.clone()
                    })
                    .unwrap()
            );
        }
        let captured = registry.snapshot();
        registry
            .update_chat_flushed(
                LOCAL,
                ChatRegistryPatch {
                    tags: Some(vec!["edited".into()]),
                    ..Default::default()
                },
            )
            .await
            .unwrap()
            .unwrap();
        let staged = writer.0.take().unwrap();
        let live = registry.snapshot();
        assert!(captured.lookup(LOCAL).unwrap().1.tags.is_empty());
        assert_eq!(staged.lookup(LOCAL).unwrap().1.tags, ["edited"]);
        assert_eq!(live.lookup(LOCAL).unwrap().1.tags, ["edited"]);
        for (chat, old) in captured.iter() {
            if chat.as_str() != LOCAL {
                assert!(std::ptr::eq(old, staged.lookup(chat.as_str()).unwrap().1));
                assert!(std::ptr::eq(old, live.lookup(chat.as_str()).unwrap().1));
            }
        }
        registry
            .update_chat_flushed(LOCAL, ChatRegistryPatch::default())
            .await
            .unwrap()
            .unwrap();
        assert!(Rc::ptr_eq(&live, &registry.snapshot()));
        registry.drain().await;
    })
    .await;
}

#[tokio::test]
async fn workflow_ids_and_display_parents_survive_reopen_without_chat_authority() {
    LocalSet::new()
        .run_until(async {
            let root = directory();
            let registry = ChatRegistry::open(root.path()).await.unwrap();
            let clock = Rc::new(ManualClock::new(1_783_725_900_000));
            let allocator = ChatIdAllocator::for_registry(clock.clone(), registry.clone());
            let run = allocator.allocate(|_| false).unwrap();
            let reservation = registry.reserve_workflow_run(run.clone()).unwrap();
            assert!(registry.id_in_use(&run));
            assert!(!registry.has_entry(&run));
            assert!(registry.reserve_workflow_run(run.clone()).is_err());
            assert!(
                registry
                    .add_chat(NewChatRegistryEntry {
                        id: run.clone(),
                        entry: fixture(LOCAL)
                    })
                    .is_err()
            );
            drop(reservation);
            assert!(!registry.id_in_use(&run));
            let record = workflow_record();
            registry
                .register_workflow_run(run.clone(), record.clone())
                .await
                .unwrap();
            assert!(registry.has_entry(&run));
            assert!(!registry.has_chat(&run));
            assert!(
                registry
                    .add_chat(NewChatRegistryEntry {
                        id: run.clone(),
                        entry: fixture(LOCAL)
                    })
                    .is_err()
            );
            let child = allocator.allocate(|_| false).unwrap();
            let mut pending = registry
                .reserve_workflow_child(child.clone(), &run)
                .unwrap();
            pending.bind_owner = true;
            assert!(registry.remove_workflow_run(&run).await.is_err());
            let new_child = || NewChatRegistryEntry {
                id: child.clone(),
                entry: fixture(LOCAL),
            };
            assert!(registry.add_chat(new_child()).is_err());
            assert!(!registry.has_chat(&child));
            let other_id = allocator.allocate(|_| false).unwrap();
            let other = registry
                .reserve_workflow_child(other_id.clone(), &run)
                .unwrap();
            let pending_run = registry
                .reserve_workflow_run(id("1783725900000003"))
                .unwrap();
            let probe = ChatIdAllocator::for_registry(clock.clone(), registry.clone());
            assert_eq!(
                probe
                    .allocate(|_| panic!("duplicate collision check"))
                    .unwrap()
                    .as_str(),
                "1783725900000004"
            );
            drop(pending_run);
            assert!(registry.register_chat(new_child(), Some(&other)).is_err());
            drop(other);
            assert!(!registry.id_in_use(&other_id));
            registry.register_chat(new_child(), Some(&pending)).unwrap();
            drop(pending);
            add(&registry, LOCAL);
            assert!(
                registry
                    .register_workflow_run(id(LOCAL), record.clone())
                    .await
                    .is_err()
            );
            registry.flush().await.unwrap();
            let reopened = ChatRegistry::open(root.path()).await.unwrap();
            assert_eq!(reopened.snapshot().workflow_runs[&run], record);
            assert!(reopened.snapshot().workflow_child(&run, &child).is_ok());
            let mut broken = on_disk(&reopened).await;
            for (field, value) in [
                ("projectPath", "/elsewhere"),
                ("agentOwnershipEpoch", "replacement"),
            ] {
                let mut moved = broken.clone();
                moved["sessions"][child.as_str()][field] = Value::from(value);
                let snapshot = garcon_chats::registry_entry_codec::parse_registry(&moved).unwrap();
                assert!(snapshot.workflow_child(&run, &child).is_err());
            }
            broken["workflowRuns"][run.as_str()]["parentChatId"] = Value::from(THIRD);
            let repaired = garcon_chats::registry_entry_codec::parse_registry(&broken).unwrap();
            assert_eq!(repaired.workflow_runs[&run], record);
            broken["workflowRuns"][run.as_str()]["parentChatId"] = Value::from(child.as_str());
            let repaired = garcon_chats::registry_entry_codec::parse_registry(&broken).unwrap();
            assert_eq!(repaired.workflow_runs[&run], record);
            assert_eq!(reopened.snapshot().workflow_parents[&child], run);
            assert!(
                reopened
                    .snapshot()
                    .lookup(&child)
                    .unwrap()
                    .1
                    .parent_chat_id
                    .is_none()
            );
            assert!(!reopened.snapshot().workflow_parents.contains_key(LOCAL));
            let allocator = ChatIdAllocator::for_registry(clock, reopened.clone());
            assert_eq!(
                allocator.allocate(|_| false).unwrap().as_str(),
                "1783725900000002"
            );
            reopened.remove_workflow_run(&run).await.unwrap();
            let detached = ChatRegistry::open(root.path()).await.unwrap();
            assert!(detached.snapshot().workflow_parents.is_empty());
            assert!(detached.has_chat(&child));
            assert!(!detached.has_entry(&run));
            let rolled_back = ChatIdAllocator::for_registry(
                Rc::new(ManualClock::new(1_783_725_899_000)),
                detached,
            );
            rolled_back.observe_committed_run(1_783_725_900_000_000);
            rolled_back.observe_committed_run(0);
            assert_eq!(
                rolled_back.allocate(|_| false).unwrap().as_str(),
                "1783725900000002"
            );
        })
        .await;
}

fn workflow_record() -> garcon_chats::registry_contracts::WorkflowRunEntry {
    garcon_chats::registry_contracts::WorkflowRunEntry {
        parent_chat_id: None,
        definition_id: Some("definition".into()),
        project_path: "/workspace/project".into(),
        executor_id: "local".into(),
        title: "Review".into(),
    }
}

#[tokio::test]
async fn client_ids_block_collisions_without_advancing_controller_allocations() {
    run_registry_case(async {
        let root = directory();
        let registry = ChatRegistry::open(root.path()).await.unwrap();
        let clock = Rc::new(ManualClock::new(1_783_725_900_000));
        let maximum = "9007199254740991";
        add(&registry, maximum);
        add(&registry, "9007199254740990");
        add(&registry, "1783725900000000");
        registry.flush().await.unwrap();
        let raw = serde_json::to_value(registry.snapshot().as_ref()).unwrap();
        assert!(raw.get("allocationHighWater").is_none());
        drop(registry);

        let registry = ChatRegistry::open(root.path()).await.unwrap();
        let allocator = ChatIdAllocator::for_registry(clock.clone(), registry.clone());
        let generated = allocator.allocate(|_| false).unwrap();
        assert_eq!(generated.as_str(), "1783725900000001");
        add(&registry, &generated);
        registry
            .remove_chat(maximum, ChatRemovalReason::UserDeletion)
            .unwrap();
        registry.flush().await.unwrap();
        drop(allocator);
        drop(registry);

        clock.advance(-1000);
        let registry = ChatRegistry::open(root.path()).await.unwrap();
        registry
            .remove_chat(&generated, ChatRemovalReason::UserDeletion)
            .unwrap();
        registry.flush().await.unwrap();
        drop(registry);
        let registry = ChatRegistry::open(root.path()).await.unwrap();
        let allocator = ChatIdAllocator::for_registry(clock.clone(), registry.clone());
        let run = allocator.allocate(|_| false).unwrap();
        assert_eq!(run.as_str(), "1783725900000002");
        registry
            .register_workflow_run(run.clone(), workflow_record())
            .await
            .unwrap();
        registry.remove_workflow_run(&run).await.unwrap();
        drop(allocator);
        drop(registry);
        let registry = ChatRegistry::open(root.path()).await.unwrap();
        let allocator = ChatIdAllocator::for_registry(clock, registry);
        assert_eq!(
            allocator.allocate(|_| false).unwrap().as_str(),
            "1783725900000003"
        );
    })
    .await;
}

#[tokio::test]
async fn deleted_chat_advances_next_run_after_restart_and_clock_rollback() {
    run_registry_case(async {
        let root = directory();
        let registry = ChatRegistry::open(root.path()).await.unwrap();
        let clock = Rc::new(ManualClock::new(1_783_725_900_000));
        let allocator = ChatIdAllocator::for_registry(clock.clone(), registry.clone());
        let run = allocator.allocate(|_| false).unwrap();
        registry
            .register_workflow_run(run, workflow_record())
            .await
            .unwrap();
        let chat = allocator.allocate(|_| false).unwrap();
        add(&registry, &chat);
        registry.flush().await.unwrap();
        registry
            .remove_chat(&chat, ChatRemovalReason::UserDeletion)
            .unwrap();
        registry.flush().await.unwrap();
        drop(allocator);
        drop(registry);
        clock.advance(-1000);
        let reopened = ChatRegistry::open(root.path()).await.unwrap();
        let allocator = ChatIdAllocator::for_registry(clock, reopened.clone());
        allocator.observe_committed_run(1_783_725_900_000_000);
        let next = allocator.allocate(|_| false).unwrap();
        assert_eq!(next.as_str(), "1783725900000002");
        reopened
            .register_workflow_run(next, workflow_record())
            .await
            .unwrap();
        let raw = serde_json::to_value(reopened.snapshot().as_ref()).unwrap();
        assert!(raw.get("allocationHighWater").is_none());
    })
    .await;
}

#[tokio::test]
async fn workflow_ownership_survives_regrouping_and_restart_but_not_replacement_or_detachment() {
    run_registry_case(async {
        let root = directory();
        let registry = ChatRegistry::open(root.path()).await.unwrap();
        let run = id("1783725900000000");
        registry
            .register_workflow_run(run.clone(), workflow_record())
            .await
            .unwrap();
        let reservation = registry.reserve_workflow_child(id(LOCAL), &run).unwrap();
        registry
            .register_chat(
                NewChatRegistryEntry {
                    id: id(LOCAL),
                    entry: fixture(LOCAL),
                },
                Some(&reservation),
            )
            .unwrap();
        for (child, parent) in [(REMOTE, LOCAL), (THIRD, REMOTE)] {
            let mut entry = fixture(LOCAL);
            entry.parent_chat_id = Some(id(parent));
            registry
                .add_delegated_chat(NewChatRegistryEntry {
                    id: id(child),
                    entry,
                })
                .unwrap();
        }
        let unrelated = "1783725900000203";
        add(&registry, unrelated);
        registry
            .set_delegation_parent_phased(unrelated, Some(id(LOCAL)))
            .await
            .unwrap()
            .unwrap();
        registry
            .set_delegation_parent_phased(REMOTE, None)
            .await
            .unwrap()
            .unwrap();
        registry.flush().await.unwrap();
        let reopened = ChatRegistry::open(root.path()).await.unwrap();
        assert_eq!(
            reopened.workflow_owned_branch(&run),
            [id(LOCAL), id(REMOTE), id(THIRD)]
        );
        assert_eq!(reopened.snapshot().workflow_parents.len(), 1);
        let mut raw = serde_json::to_value(reopened.snapshot().as_ref()).unwrap();
        raw["workflowDescendants"][LOCAL] = json!(run);
        assert!(garcon_chats::registry_entry_codec::parse_registry(&raw).is_err());
        reopened
            .remove_chat(REMOTE, ChatRemovalReason::UserDeletion)
            .unwrap();
        add(&reopened, REMOTE);
        reopened.flush().await.unwrap();
        let replaced = ChatRegistry::open(root.path()).await.unwrap();
        assert_eq!(replaced.workflow_owned_branch(&run), [id(LOCAL), id(THIRD)]);
        replaced.remove_workflow_run(&run).await.unwrap();
        let detached = ChatRegistry::open(root.path()).await.unwrap();
        assert!(detached.workflow_owned_branch(&run).is_empty());
        assert!(detached.has_chat(unrelated));
        assert!(detached.has_chat(THIRD));
    })
    .await;
}

#[test]
fn overlapping_aliases_reserve_before_lookup_even_across_clock_rollback() {
    let clock = Rc::new(ManualClock::new(1_783_725_900_000));
    let chats = Rc::new(ChatIdAllocator::new(clock.clone()));
    let workflows = chats.clone();
    let reserved = chats
        .allocate(|candidate| {
            assert_eq!(candidate, "1783725900000000");
            clock.advance(-1_000);
            assert_eq!(
                workflows.allocate(|_| false).unwrap().as_str(),
                "1783725900000001"
            );
            false
        })
        .unwrap();
    assert_eq!(reserved.as_str(), "1783725900000000");
    assert_eq!(
        chats.allocate(|_| false).unwrap().as_str(),
        "1783725900000002"
    );
    assert_eq!(
        workflows
            .allocate(|candidate| candidate < "1783725900010004")
            .unwrap()
            .as_str(),
        "1783725900010004"
    );
}

#[tokio::test]
async fn workflow_save_confirms_only_the_installed_executor_after_an_uncertain_move() {
    run_registry_case(async {
        let root = directory();
        let writer = Rc::new(FaultWriter(Cell::new(Fault::None)));
        let registry = ChatRegistry::open_with_options(
            root.path(),
            ChatRegistryOptions {
                writer: writer.clone(),
                save_delay: std::time::Duration::from_secs(3600),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        let mut entry = fixture(LOCAL);
        entry.script_permissions = ScriptPermissions::OFF;
        registry
            .add_chat(NewChatRegistryEntry {
                id: id(LOCAL),
                entry,
            })
            .unwrap();
        registry.flush().await.unwrap();
        let run = id(THIRD);
        let record = garcon_chats::registry_contracts::WorkflowRunEntry {
            parent_chat_id: None,
            definition_id: Some("definition".into()),
            executor_id: EXECUTOR.into(),
            project_path: "/remote".into(),
            title: "Example".into(),
        };
        writer.0.set(Fault::AfterRename);
        let moved = registry
            .install_agent_ownership(
                LOCAL,
                Some(EXECUTOR.into()),
                "/remote".into(),
                ChatRegistryPatch {
                    permission_mode: Some(PermissionMode::Plan),
                    ..Default::default()
                },
            )
            .await;
        assert!(moved.is_err());
        assert!(registry.script_policy(LOCAL).is_none());
        assert!(registry.chat_ownership(LOCAL, EXECUTOR).is_none());
        writer.0.set(Fault::BeforeRename);
        assert!(
            registry
                .register_workflow_run(run.clone(), record.clone())
                .await
                .is_err()
        );
        assert!(registry.script_policy(LOCAL).is_none());
        registry
            .register_workflow_run(run.clone(), record)
            .await
            .unwrap();
        let reopened = ChatRegistry::open(root.path()).await.unwrap();
        for store in [registry, reopened] {
            assert!(store.snapshot().workflow_runs.contains_key(&run));
            assert!(store.script_policy(&run).is_none());
            assert!(store.chat_ownership(LOCAL, EXECUTOR).is_some());
            let authority = store.script_policy(LOCAL).unwrap();
            assert_eq!(authority.executor_id, EXECUTOR);
            assert_eq!(authority.script_permissions, ScriptPermissions::OFF);
            assert_eq!(
                store.get_chat(LOCAL).unwrap().permission_mode,
                PermissionMode::Plan
            );
            store.drain().await;
        }
    })
    .await;
}
