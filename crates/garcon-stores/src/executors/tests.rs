use std::error::Error;

use garcon_base::json_file_store::ReadJsonStateError;
use garcon_contract::error_codes::ErrorCode;
use garcon_interface::domain_error::{DomainError, as_domain_error};
use serde_json::{Value, json};

use tokio::task::LocalSet;

use super::config_store::{ExecutorConfigStore, ExecutorPublicBase, RemoteExecutorConnection};

fn create(label: &str) -> Value {
    json!({"direction":"executor-connects","label":label})
}

async fn create_private_config(path: &std::path::Path, contents: &str) {
    use tokio::io::AsyncWriteExt;

    let mut file = garcon_base::private_file::async_file_options()
        .write(true)
        .create_new(true)
        .open(path)
        .await
        .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            file.metadata().await.unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    file.write_all(contents.as_bytes()).await.unwrap();
    file.flush().await.unwrap();
}

#[tokio::test]
async fn stored_executor_policies_normalize_independently_without_replacing_pairings() {
    use garcon_contract::script_permissions::{
        CliPermissionKey, CliTargetScope, ExecutorScope, ExecutorScriptRules,
    };
    let round_trip = async {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("executors.json");
        let first = "11111111-1111-4111-8111-111111111111";
        let second = "22222222-2222-4222-8222-222222222222";
        let third = "33333333-3333-4333-8333-333333333333";
        let fourth = "44444444-4444-4444-8444-444444444444";
        let secret = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
        let outbound_secret = "BAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
        let read_only_secret = "CAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
        let denied_secret = "DAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
        let script = ExecutorScriptRules::preset(
            garcon_contract::script_permissions::ScriptPreset::Standard,
        );
        let mut read_only = ExecutorScriptRules::preset(
            garcon_contract::script_permissions::ScriptPreset::ReadOnly,
        );
        read_only.scope = ExecutorScope::AllExecutors;
        let mut denied =
            ExecutorScriptRules::preset(garcon_contract::script_permissions::ScriptPreset::Off);
        denied.scope = ExecutorScope::Direct;
        let data = json!({
            "version": 1,
            "executors": [
                {
                    "id": first, "label": "Inbound", "secret": secret,
                    "enabled": true, "noTls": false,
                    "connection": {"kind":"executor-connects","advertisedUrl":null},
                    "scriptLimits": {"allowWorkspaceReads":true},
                    "cliPermissions": {
                        "mode":"custom", "scope":"all-executors",
                        "rules": {
                            "chat_metadata":"allow", "execution":"deny", "transcripts":"global"
                        }
                    }
                },
                {
                    "id": second, "label": "Outbound", "secret": outbound_secret,
                    "enabled": false, "noTls": false,
                    "connection": {
                        "kind":"controller-connects", "targetUrl":"wss://fixture.invalid/executor"
                    },
                    "script":script, "allowControllerCli":true
                },
                {
                    "id": third, "label": "Read only", "secret": read_only_secret,
                    "enabled": true, "noTls": false,
                    "connection": {"kind":"executor-connects","advertisedUrl":null},
                    "script":read_only, "cliPermissions":{"mode":"off"}
                },
                {
                    "id": fourth, "label": "Denied", "secret": denied_secret,
                    "enabled": true, "noTls": false,
                    "connection": {"kind":"executor-connects","advertisedUrl":null},
                    "script":{"scope":"direct","rules":{"send_message":"allow"}}, "cliPermissions":{"mode":"off"}
                }
            ]
        });
        create_private_config(&path, &data.to_string()).await;
        let store = ExecutorConfigStore::open(root.path()).await.unwrap();
        let inbound = store.require(first).unwrap();
        assert_eq!(inbound.label, "Inbound");
        assert!(inbound.enabled && inbound.secret == secret);
        assert_eq!(inbound.script, ExecutorScriptRules::default());
        assert!(inbound.cli_permissions.is_complete());
        let cli = inbound.into_script_policy().effective_cli_permissions;
        assert_eq!(cli.scope, CliTargetScope::AllExecutors);
        for key in CliPermissionKey::ALL {
            assert_eq!(cli.allows(key), key == CliPermissionKey::ChatMetadata);
        }
        let outbound = store.require(second).unwrap();
        assert!(!outbound.enabled && outbound.secret == outbound_secret);
        assert_eq!(outbound.script, script);
        assert_eq!(store.require(third).unwrap().script, read_only);
        assert_eq!(store.require(fourth).unwrap().script, denied);
        assert!(
            !outbound
                .into_script_policy()
                .effective_cli_permissions
                .has_actions()
        );
        store
            .update(first.into(), json!({"label":"Renamed"}), None)
            .await
            .unwrap();
        let saved: Value =
            garcon_js::json::from_slice(&tokio::fs::read(&path).await.unwrap()).unwrap();
        for index in 0..4 {
            let item = &saved["executors"][index];
            assert!(item.get("scriptLimits").is_none());
            assert!(item.get("script").is_some() && item.get("cliPermissions").is_some());
            assert_eq!(item["connection"], data["executors"][index]["connection"]);
        }
        let reopened = ExecutorConfigStore::open(root.path()).await.unwrap();
        let after = reopened.require(first).unwrap().into_script_policy();
        assert_eq!(after.effective_cli_permissions, cli);
        assert_eq!(reopened.require(second).unwrap().script, script);
        assert_eq!(reopened.require(third).unwrap().script, read_only);
        assert_eq!(reopened.require(fourth).unwrap().script, denied);
    };
    LocalSet::new().run_until(round_trip).await;
}

#[tokio::test]
async fn new_remote_executors_use_privileged_rules_without_changing_cli_defaults() {
    use garcon_contract::script_permissions::{
        ExecutorScriptRules, WorkspaceScriptPermissions, WorkspaceScriptPolicySnapshot,
    };

    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let store = ExecutorConfigStore::open(root.path()).await.unwrap();
            let plain = store.create(create("Plain"), None).await.unwrap();
            let WorkspaceScriptPermissions {
                local_script,
                initial_script,
                initial_cli,
            } = WorkspaceScriptPermissions::default();
            let configured = store
                .create_with_defaults(
                    create("Configured"),
                    None,
                    Some(WorkspaceScriptPolicySnapshot {
                        policy_revision: "0".into(),
                        local_script,
                        initial_script,
                        initial_cli,
                    }),
                )
                .await
                .unwrap();
            assert_eq!(plain.script, ExecutorScriptRules::default());
            assert_eq!(configured.script, ExecutorScriptRules::default());
            assert!(
                !configured
                    .into_script_policy()
                    .effective_cli_permissions
                    .has_actions()
            );
            let saved: Value = garcon_js::json::from_slice(
                &tokio::fs::read(root.path().join("executors.json"))
                    .await
                    .unwrap(),
            )
            .unwrap();
            assert!(saved["executors"][0].get("script").is_none());
            assert_eq!(saved["executors"][0]["allowControllerCli"], false);
            assert_eq!(
                saved["executors"][1]["script"],
                serde_json::to_value(ExecutorScriptRules::default()).unwrap()
            );
            let reopened = ExecutorConfigStore::open(root.path()).await.unwrap();
            assert_eq!(reopened.list()[0].script, ExecutorScriptRules::default());
            assert_eq!(reopened.list()[1].script, ExecutorScriptRules::default());
        })
        .await;
}

#[tokio::test]
async fn stale_paired_permissions_do_not_restore_an_old_broad_grant() {
    use garcon_contract::script_permissions::ExecutorScriptRules;
    let root = tempfile::tempdir().unwrap();
    let mut data: Value = garcon_js::json::from_str(include_str!(
        "../../tests/fixtures/executor-config-seed.json"
    ))
    .unwrap();
    let entry = &mut data["executors"][0];
    entry["allowControllerCli"] = json!(true);
    entry["cliPermissions"] = json!({"mode":"global"});
    entry["script"] = json!({"scope":"all-executors","rules":{"delete_chat":"allow"}});
    create_private_config(&root.path().join("executors.json"), &data.to_string()).await;
    let store = ExecutorConfigStore::open(root.path()).await.unwrap();
    let saved = store.list().pop().unwrap().into_script_policy();
    assert_eq!(
        saved.script,
        ExecutorScriptRules {
            scope: garcon_contract::script_permissions::ExecutorScope::AllExecutors,
            ..ExecutorScriptRules::preset(garcon_contract::script_permissions::ScriptPreset::Off)
        }
    );
    let path = root.path().join("executors.json");
    let cleaned = tokio::fs::read(&path).await.unwrap();
    assert_eq!(
        garcon_js::json::from_slice::<Value>(&cleaned).unwrap()["executors"][0]["script"]["limit"],
        "off"
    );
    ExecutorConfigStore::open(root.path()).await.unwrap();
    assert_eq!(tokio::fs::read(path).await.unwrap(), cleaned);
    assert!(!saved.effective_cli_permissions.has_actions());
    assert!(!saved.effective_cli_permissions.allows_management);
}

#[tokio::test]
async fn original_and_rust_read_and_write_each_others_private_executor_configuration() {
    use garcon_contract::script_permissions::ExecutorScriptRules;

    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let workspace = root.path().to_str().unwrap();
            let path = root.path().join("executors.json");
            create_private_config(&path, include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/executor-config-seed.json"))).await;
            let seeded: Value = garcon_js::json::from_str(r#"{"id":"11111111-1111-4111-8111-111111111111","label":"Bun seed","enabled":true,"secret":"AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA","connection":{"kind":"executor-connects","advertisedUrl":"wss://fixture.invalid/executor/11111111-1111-4111-8111-111111111111?tag=a&tag=b"},"allowControllerCli":false,"allowExecutorManagement":true,"noTls":false,"allowUnverifiedTls":false}"#).unwrap();
            let id = seeded["id"].as_str().unwrap().to_owned();
            let store = ExecutorConfigStore::open(workspace).await.unwrap();
            let executor = store.require(&id).unwrap();
            assert_eq!(executor.script, ExecutorScriptRules::default());
            assert_eq!(serde_json::to_value(executor).unwrap(), seeded);
            assert_eq!(
                store.connection(&id, None).unwrap().connection_url,
                format!(
                    "wss://fixture.invalid/executor/{id}?tag=a&tag=b#secret={}",
                    seeded["secret"].as_str().unwrap()
                )
            );
            let updated = store
                .update(
                    id.clone(),
                    json!({"label":"Rust renamed","allowControllerCli":true}),
                    None,
                )
                .await
                .unwrap();
            assert!(updated.allow_controller_cli);
            assert!(updated.allow_executor_management);
            let rust_bytes = tokio::fs::read(&path).await.unwrap();
            let reopened = ExecutorConfigStore::open(workspace).await.unwrap();
            assert_eq!(serde_json::to_value(reopened.require(&id).unwrap()).unwrap(), serde_json::to_value(updated).unwrap());
            reopened.update(id.clone(), json!({"allowControllerCli": true}), None).await.unwrap();
            assert_eq!(tokio::fs::read(&path).await.unwrap(), rust_bytes);
            reopened.update(id.clone(), json!({"label":"Bun renamed","allowExecutorManagement": false}), None).await.unwrap();
            let expected: Value = garcon_js::json::from_str(include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/executor-config-updated.json"))).unwrap();
            let actual: Value = garcon_js::json::from_slice(&tokio::fs::read(&path).await.unwrap()).unwrap();
            assert_eq!(actual, expected);
            let mutated_by_bun = ExecutorConfigStore::open(workspace).await.unwrap().require(&id).unwrap();
            assert_eq!(mutated_by_bun.label, "Bun renamed");
            assert!(mutated_by_bun.allow_controller_cli);
            assert!(!mutated_by_bun.allow_executor_management);
            assert!(rust_bytes.ends_with(b"\n"));
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                assert_eq!(
                    tokio::fs::metadata(path)
                        .await
                        .unwrap()
                        .permissions()
                        .mode()
                        & 0o777,
                    0o600
                );
            }
        })
        .await;
}

#[tokio::test]
async fn serializes_conflicting_names_and_validates_connector_changes_before_writes() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let path = root.path().join("executors.json");
            let store = ExecutorConfigStore::open(root.path().to_str().unwrap())
                .await
                .unwrap();
            assert!(store.list().is_empty());
            assert!(!path.exists());
            let (first, conflict) = tokio::join!(
                store.create(create(" Build executor "), None),
                store.create(create("BUILD EXECUTOR"), None),
            );
            let first = first.unwrap();
            assert!(
                conflict
                    .err()
                    .unwrap()
                    .to_string()
                    .contains("label already exists")
            );
            assert_eq!(first.label, "Build executor");
            assert!(!first.allow_controller_cli && !first.allow_executor_management);
            assert!(
                store
                    .create(create("lOcAl"), None)
                    .await
                    .err()
                    .unwrap()
                    .to_string()
                    .contains("reserved")
            );
            assert_eq!(
                store
                    .connection(&first.id, Some(""))
                    .unwrap()
                    .connection_url,
                ""
            );
            let before = tokio::fs::read(&path).await.unwrap();
            let error: Box<dyn std::error::Error> =
                store.remove("local".into()).await.unwrap_err().into();
            assert_eq!(
                as_domain_error(error.as_ref()).unwrap().code,
                ErrorCode::EXECUTOR_NOT_FOUND
            );
            let changed = store
                .update(
                    first.id.clone(),
                    json!({"connection":{"direction":"controller-connects","noTls":true}}),
                    None,
                )
                .await;
            assert_eq!(
                changed.err().unwrap().to_string(),
                "Changing connection direction requires a connection URL"
            );
            let guard = Box::new(|_: &_, _: &_| Err("Active work owns this connector".into()));
            let changed = store
                .update(
                    first.id.clone(),
                    json!({"allowControllerCli":true}),
                    Some(guard),
                )
                .await;
            assert_eq!(
                changed.err().unwrap().to_string(),
                "Active work owns this connector"
            );
            assert_eq!(tokio::fs::read(&path).await.unwrap(), before);
            let disabled = store
                .update(
                    first.id.clone(),
                    json!({"label":"BUILD EXECUTOR","enabled":false}),
                    None,
                )
                .await
                .unwrap();
            assert!(!disabled.enabled);
            store.remove(first.id.clone()).await.unwrap();
            assert!(store.list().is_empty());
            let error: Box<dyn std::error::Error> = store.require(&first.id).err().unwrap().into();
            assert_eq!(
                as_domain_error(error.as_ref()).unwrap().code,
                ErrorCode::EXECUTOR_NOT_FOUND
            );
        })
        .await;
}

#[tokio::test]
async fn retains_legacy_grant_defaults_and_quarantines_retired_schema_without_exposing_secret() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let workspace = root.path().to_str().unwrap();
            let path = root.path().join("executors.json");
            let store = ExecutorConfigStore::open(workspace).await.unwrap();
            let executor = store.create(create("Fixture"), None).await.unwrap();
            let mut stored: Value =
                garcon_js::json::from_slice(&tokio::fs::read(&path).await.unwrap()).unwrap();
            let entry = stored["executors"][0].as_object_mut().unwrap();
            entry.shift_remove("allowControllerCli");
            entry.shift_remove("allowExecutorManagement");
            tokio::fs::write(&path, stored.to_string()).await.unwrap();
            let loaded = ExecutorConfigStore::open(workspace)
                .await
                .unwrap()
                .require(&executor.id)
                .unwrap();
            assert!(!loaded.allow_controller_cli && !loaded.allow_executor_management);
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                tokio::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644))
                    .await
                    .unwrap();
                assert!(
                    ExecutorConfigStore::open(workspace)
                        .await
                        .err()
                        .unwrap()
                        .to_string()
                        .contains("OS account")
                );
                tokio::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))
                    .await
                    .unwrap();
            }
            let entry = stored["executors"][0].as_object_mut().unwrap();
            let retired = entry.shift_remove("noTls").unwrap();
            entry.insert("allowInsecureDevelopment".into(), retired);
            let broken = stored.to_string();
            tokio::fs::write(&path, &broken).await.unwrap();
            let error: Box<dyn std::error::Error> = ExecutorConfigStore::open(workspace)
                .await
                .err()
                .unwrap()
                .into();
            assert!(
                error
                    .to_string()
                    .contains("rename it to noTls, preserving its boolean value")
            );
            assert!(!error.to_string().contains(&executor.secret));
            let quarantine = error
                .source()
                .unwrap()
                .downcast_ref::<garcon_base::json_file_store::CorruptStateFileError>()
                .unwrap()
                .quarantine_path
                .as_ref()
                .unwrap();
            assert!(error.to_string().contains(quarantine));
            assert_eq!(tokio::fs::read_to_string(quarantine).await.unwrap(), broken);
            assert!(!path.exists());
            let entry = stored["executors"][0].as_object_mut().unwrap();
            let no_tls = entry.shift_remove("allowInsecureDevelopment").unwrap();
            entry.insert("noTls".into(), no_tls);
            create_private_config(&path, &stored.to_string()).await;
            assert_eq!(
                ExecutorConfigStore::open(workspace)
                    .await
                    .unwrap()
                    .require(&executor.id)
                    .unwrap()
                    .secret,
                executor.secret
            );
        })
        .await;
}

#[tokio::test]
async fn url_edits_preserve_identity_and_return_detached_configuration() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let store = ExecutorConfigStore::open(root.path().to_str().unwrap())
                .await
                .unwrap();
            let original = store.create(create("Original"), None).await.unwrap();
            let url = format!(
                "ws://127.0.0.1:8080/executor/{}#secret={}",
                original.id, original.secret
            );
            store
                .update(
                    original.id.clone(),
                    json!({"connection": {
                        "direction":"executor-connects", "connectionUrl":url, "noTls":true,
                    }}),
                    None,
                )
                .await
                .unwrap();
            let renamed = store
                .update(
                    original.id.clone(),
                    json!({"label":"Renamed", "enabled":false}),
                    None,
                )
                .await
                .unwrap();
            assert_eq!(renamed.id, original.id);
            assert_eq!(renamed.secret, original.secret);
            assert_eq!(
                store
                    .connection(&original.id, Some("not a public URL"))
                    .unwrap()
                    .connection_url,
                url
            );
            let mut snapshot = store.list();
            snapshot[0].label = "Corrupted".into();
            assert_eq!(store.require(&original.id).unwrap().label, "Renamed");
            store.remove(original.id).await.unwrap();
            assert!(store.list().is_empty());
        })
        .await;
}

#[tokio::test]
async fn inbound_creation_expands_and_validates_advertised_urls_before_writing() {
    LocalSet::new().run_until(async {
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().to_str().unwrap();
        let store = ExecutorConfigStore::open(workspace).await.unwrap();
        let created = store.create(json!({
            "direction":"executor-connects", "label":"Proxied",
            "advertisedUrl":"wss://controller.test/proxy/{executorId}?route={executorId}&tag=a&tag=b",
        }), None).await.unwrap();
        let expected = format!("wss://controller.test/proxy/{}?route={}&tag=a&tag=b#secret={}", created.id, created.id, created.secret);
        assert_eq!(store.connection(&created.id, None).unwrap().connection_url, expected);
        let path = root.path().join("executors.json");
        let before = tokio::fs::read(&path).await.unwrap();
        for advertised in ["ws://controller.test", "wss://0.0.0.0/executor", "wss://controller.test/#secret=secret", "https://controller.test"] {
            assert!(store.create(json!({"direction":"executor-connects", "label":"Invalid", "advertisedUrl":advertised}), None).await.is_err(), "{advertised}");
        }
        assert_eq!(tokio::fs::read(&path).await.unwrap(), before);
        let reopened = ExecutorConfigStore::open(workspace).await.unwrap();
        assert_eq!(reopened.connection(&created.id, None).unwrap().connection_url, expected);
    }).await;
}

#[tokio::test]
async fn validates_url_expansion_transport_policy_and_canonical_credentials() {
    LocalSet::new().run_until(async {
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().to_str().unwrap();
        let store = ExecutorConfigStore::open(workspace).await.unwrap();
        let secret = "A".repeat(43);
        let connection_url = format!("wss://worker.invalid/worker?tag=a&tag=b#secret={secret}");
        let config = json!({"direction":"controller-connects","label":"Fixture","connectionUrl":connection_url,"allowUnverifiedTls":true});
        let first = store.create(config.clone(), None).await.unwrap();
        assert!(store.connection(&first.id, Some("invalid base")).unwrap().allow_unverified_tls);
        let mut conflict = config;
        conflict["label"] = json!("Another");
        assert!(store.create(conflict, None).await.err().unwrap().to_string().contains("unique IDs and shared secrets"));
        let (second, third) = tokio::join!(store.create(create("Second"), None), store.create(create("Third"), None));
        let second = second.unwrap();
        let third = third.unwrap();
        assert_ne!(second.secret, third.secret);
        let oversized = json!({"direction":"executor-connects","label":"Oversized","advertisedUrl":format!("wss://fixture.invalid/{}", "{executorId}".repeat(150))});
        assert!(store.create(oversized, None).await.err().unwrap().to_string().contains("exceeds 4096"));
        let no_tls_url = connection_url.replace("wss:", "ws:");
        let replace = json!({"connection":{"direction":"controller-connects","connectionUrl":no_tls_url,"noTls":true,"allowUnverifiedTls":true}});
        store.update(first.id.clone(), replace, None).await.unwrap();
        let reopened = ExecutorConfigStore::open(workspace).await.unwrap();
        assert_eq!(reopened.list().len(), 3);
        assert_eq!(reopened.require(&second.id).unwrap().secret, second.secret);
        assert_eq!(reopened.require(&third.id).unwrap().secret, third.secret);
        let connection = reopened.connection(&first.id, None).unwrap();
        assert!(connection.no_tls);
        assert!(!connection.allow_unverified_tls);
        assert_eq!(connection.connection_url, no_tls_url);
        let policy_only = json!({"connection":{"direction":"controller-connects","noTls":false}});
        assert!(reopened.update(first.id, policy_only, None).await.err().unwrap().to_string().contains("require TLS"));
    }).await;
}

#[tokio::test]
async fn normalized_connection_addresses_remain_usable_within_request_and_response_limits() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let store = ExecutorConfigStore::open(root.path().to_str().unwrap())
                .await
                .unwrap();
            let created = store.create(create("Worker"), None).await.unwrap();
            let path = root.path().join("executors.json");
            let before = tokio::fs::read(&path).await.unwrap();
            let connection_url = format!("wss://worker.test/{}/#secret={}", " ".repeat(1500), "A".repeat(43));
            let errors = [
                store.create(json!({
                    "direction":"controller-connects", "label":"Oversized", "connectionUrl":connection_url
                }), None).await.err().unwrap(),
                store.update(created.id, json!({
                    "connection":{"direction":"controller-connects", "connectionUrl":connection_url, "noTls":false}
                }), None).await.err().unwrap(),
            ];
            for error in errors {
                assert!(error.to_string().contains("exceeds 4096"), "{error}");
            }
            assert_eq!(tokio::fs::read(&path).await.unwrap(), before);
        })
        .await;
}

#[tokio::test]
async fn a_connection_edit_made_against_an_older_connection_is_refused() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let store = ExecutorConfigStore::open(root.path().to_str().unwrap())
                .await
                .unwrap();
            let id = store.create(create("Worker"), None).await.unwrap().id;
            let revision = |id: &str| store.browser_connection(id).unwrap().revision;
            let stale = revision(&id);
            let listener =
                |key: &str| format!("wss://worker.test/executor#secret={}A", key.repeat(42));
            store
                .update(
                    id.clone(),
                    json!({"connection":{"direction":"controller-connects","noTls":false,
                        "connectionUrl":listener("B"),"expectedRevision":stale}}),
                    None,
                )
                .await
                .unwrap();
            let first = revision(&id);
            assert_ne!(first, stale);
            store
                .update(id.clone(), json!({"label":"Renamed"}), None)
                .await
                .unwrap();
            assert_eq!(revision(&id), first);
            store
                .update(
                    id.clone(),
                    json!({"connection":{"direction":"controller-connects","noTls":false,
                        "connectionUrl":listener("C")}}),
                    None,
                )
                .await
                .unwrap();
            let saved = store.connection(&id, None).unwrap();
            for edit in [
                json!({"direction":"executor-connects","noTls":true,"expectedRevision":stale}),
                json!({"direction":"controller-connects","noTls":false,
                    "allowUnverifiedTls":true,"expectedRevision":first}),
                json!({"direction":"controller-connects","noTls":false,
                    "connectionUrl":listener("D"),"expectedRevision":first}),
            ] {
                let error: Box<dyn std::error::Error> = store
                    .update_with_public_base(
                        id.clone(),
                        json!({ "connection": edit }),
                        Some(Ok(ExecutorPublicBase::Current(
                            "https://controller.test".into(),
                        ))),
                        None,
                    )
                    .await
                    .err()
                    .unwrap()
                    .into();
                let error = as_domain_error(error.as_ref()).unwrap();
                assert_eq!(
                    (error.code, error.status),
                    (ErrorCode::EXECUTOR_CONNECTION_CHANGED, 409)
                );
                assert_eq!(store.connection(&id, None).unwrap(), saved);
            }
            let convert = |expected: Option<String>| {
                let mut connection = json!({"direction":"executor-connects","noTls":true});
                if let Some(expected) = expected {
                    connection["expectedRevision"] = json!(expected);
                }
                store.update_with_public_base(
                    id.clone(),
                    json!({ "connection": connection }),
                    Some(Ok(ExecutorPublicBase::Current(
                        "https://controller.test".into(),
                    ))),
                    None,
                )
            };
            let error = convert(None).await.err().unwrap();
            assert_eq!(
                error.to_string(),
                "Changing connection direction requires a connection URL"
            );
            assert_eq!(store.connection(&id, None).unwrap(), saved);
            convert(Some(revision(&id))).await.unwrap();
            assert_eq!(
                store.browser_connection(&id).unwrap().direction,
                garcon_contract::executors::ExecutorDirection::ExecutorConnects
            );
        })
        .await;
}

#[tokio::test]
async fn policy_only_updates_validate_the_retained_explicit_url() {
    LocalSet::new()
        .run_until(async {
            for direction in ["executor-connects", "controller-connects"] {
                let root = tempfile::tempdir().unwrap();
                let store = ExecutorConfigStore::open(root.path().to_str().unwrap())
                    .await
                    .unwrap();
                let executor = store.create(create("Explicit"), None).await.unwrap();
                let id = executor.id;
                let connection_url =
                    format!("ws://worker.test/executor#secret={}", executor.secret);
                store.update(id.clone(), json!({
                    "connection":{"direction":direction,"connectionUrl":connection_url,"noTls":true}
                }), None).await.unwrap();
                store
                    .update(
                        id.clone(),
                        json!({
                            "connection":{"direction":direction,"noTls":true}
                        }),
                        None,
                    )
                    .await
                    .unwrap();
                let before = store.connection(&id, None).unwrap();
                assert_eq!(before.connection_url, connection_url);
                let error = store
                    .update(
                        id.clone(),
                        json!({
                            "connection":{"direction":direction,"noTls":false}
                        }),
                        None,
                    )
                    .await
                    .err()
                    .unwrap();
                assert!(error.to_string().contains("require TLS"));
                let after = store.connection(&id, None).unwrap();
                assert_eq!(after.connection_url, before.connection_url);
                assert!(after.no_tls);
            }
        })
        .await;
}

#[tokio::test]
async fn arbitrary_public_urls_survive_updates_and_restart() {
    LocalSet::new()
        .run_until(async {
            let connection_url = format!(
                "wss://proxy.example.com/any-prefix?route=worker&tag=a&tag=b#secret={}",
                "A".repeat(43)
            );
            for direction in ["executor-connects", "controller-connects"] {
                let root = tempfile::tempdir().unwrap();
                let workspace = root.path().to_str().unwrap();
                let store = ExecutorConfigStore::open(workspace).await.unwrap();
                let mut input = json!({"direction":direction,"label":"Proxied worker"});
                if direction == "controller-connects" {
                    input["connectionUrl"] = json!(connection_url);
                }
                let original = store.create(input, None).await.unwrap();
                store.update(original.id.clone(), json!({
                    "connection":{"direction":direction,"connectionUrl":connection_url,"noTls":false}
                }), None).await.unwrap();
                let reopened = ExecutorConfigStore::open(workspace).await.unwrap();
                let persisted = reopened.require(&original.id).unwrap();
                assert_eq!(persisted.id, original.id);
                assert_eq!(reopened.connection(&original.id, None).unwrap().connection_url, connection_url);
            }
        })
        .await;
}

#[tokio::test]
async fn tls_verification_defaults_on_and_opt_out_survives_restart_and_rename() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let workspace = root.path().to_str().unwrap();
            let store = ExecutorConfigStore::open(workspace).await.unwrap();
            let connection_url = format!("wss://worker.example.com/executor#secret={}", "A".repeat(43));
            let executor = store.create(json!({
                "direction":"controller-connects","label":"Worker","connectionUrl":connection_url,
            }), None).await.unwrap();
            let id = executor.id;
            assert!(!store.connection(&id, None).unwrap().allow_unverified_tls);
            store.update(id.clone(), json!({"connection":{
                "direction":"controller-connects","connectionUrl":connection_url,"noTls":false,
                "allowUnverifiedTls":true,
            }}), None).await.unwrap();
            store.update(id.clone(), json!({"label":"Renamed"}), None).await.unwrap();
            let reopened = ExecutorConfigStore::open(workspace).await.unwrap();
            let connection = reopened.connection(&id, None).unwrap();
            assert_eq!(connection.connection_url, connection_url);
            assert!(!connection.no_tls);
            assert!(connection.allow_unverified_tls);
            reopened.update(id.clone(), json!({"connection":{
                "direction":"controller-connects","connectionUrl":connection_url,"noTls":false,
            }}), None).await.unwrap();
            assert!(!reopened.connection(&id, None).unwrap().allow_unverified_tls);
            reopened.update(id.clone(), json!({"connection":{
                "direction":"controller-connects","connectionUrl":connection_url.replace("wss:", "ws:"),
                "noTls":true,"allowUnverifiedTls":true,
            }}), None).await.unwrap();
            assert!(!reopened.connection(&id, None).unwrap().allow_unverified_tls);
        })
        .await;
}

#[tokio::test]
async fn renames_reject_collisions_with_disabled_executors_but_allow_their_own_capitalization() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let store = ExecutorConfigStore::open(root.path().to_str().unwrap())
                .await
                .unwrap();
            let first = store.create(create("First"), None).await.unwrap();
            let second = store.create(create("Second"), None).await.unwrap();
            store
                .update(first.id.clone(), json!({"enabled":false}), None)
                .await
                .unwrap();
            let path = root.path().join("executors.json");
            let before = tokio::fs::read(&path).await.unwrap();
            for (label, expected) in [(" FIRST ", "already exists"), ("LOCAL", "reserved")] {
                let error = store
                    .update(
                        second.id.clone(),
                        json!({
                            "label":label,"allowControllerCli":true,
                        }),
                        None,
                    )
                    .await
                    .err()
                    .unwrap();
                assert!(error.to_string().contains(expected), "{error}");
            }
            assert_eq!(tokio::fs::read(&path).await.unwrap(), before);
            let unchanged = store.require(&second.id).unwrap();
            assert_eq!(unchanged.label, second.label);
            assert!(!unchanged.allow_controller_cli);
            let changed = store
                .update(second.id.clone(), json!({"label":"SECOND"}), None)
                .await
                .unwrap();
            assert_eq!(changed.label, "SECOND");
            let (renamed, rejected) = tokio::join!(
                store.update(first.id.clone(), json!({"label":"Shared"}), None),
                store.update(second.id.clone(), json!({"label":"SHARED"}), None),
            );
            assert_eq!(renamed.unwrap().label, "Shared");
            assert!(
                rejected
                    .err()
                    .unwrap()
                    .to_string()
                    .contains("already exists")
            );
            store.remove(first.id).await.unwrap();
            let changed = store
                .update(second.id, json!({"label":"shared"}), None)
                .await
                .unwrap();
            assert_eq!(changed.label, "shared");
        })
        .await;
}

#[tokio::test]
async fn malformed_stored_connections_retain_their_validation_failure() {
    LocalSet::new()
        .run_until(async {
            for connection in [
                json!({"kind":"executor-connects"}),
                json!({"kind":"executor-connects","advertisedUrl":1}),
                json!({"kind":"controller-connects"}),
                json!({"kind":"controller-connects","targetUrl":null}),
                json!({"kind":"controller-connects","targetUrl":1}),
                json!({"kind":"unknown","targetUrl":"wss://worker.test/executor"}),
            ] {
                let root = tempfile::tempdir().unwrap();
                let workspace = root.path().to_str().unwrap();
                let path = root.path().join("executors.json");
                let store = ExecutorConfigStore::open(workspace).await.unwrap();
                store.create(create("Worker"), None).await.unwrap();
                let raw = tokio::fs::read_to_string(&path).await.unwrap();
                let mut stored = garcon_js::json::parse(&raw).unwrap();
                stored["executors"][0]["connection"] = connection;
                tokio::fs::write(&path, stored.to_string()).await.unwrap();
                let error: Box<dyn std::error::Error> = ExecutorConfigStore::open(workspace)
                    .await
                    .err()
                    .unwrap()
                    .into();
                let Some(ReadJsonStateError::Corrupt(cause)) = error.downcast_ref() else {
                    panic!("expected a corrupt state file, got {error}");
                };
                assert_eq!(
                    cause.source().unwrap().to_string(),
                    "Invalid executor connection configuration"
                );
            }
        })
        .await;
}

#[tokio::test]
async fn policy_only_updates_preserve_inherited_public_urls_across_restart_and_public_base_changes()
{
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let workspace = root.path().to_str().unwrap();
            let store = ExecutorConfigStore::open(workspace).await.unwrap();
            let executor = store
                .create(
                    create("Inherited"),
                    Some(ExecutorPublicBase::Current("https://old.test".into())),
                )
                .await
                .unwrap();
            let id = executor.id;
            store
                .update(
                    id.clone(),
                    json!({"connection":{"direction":"executor-connects","noTls":true}}),
                    None,
                )
                .await
                .unwrap();
            let reloaded = ExecutorConfigStore::open(workspace).await.unwrap();
            assert!(matches!(
                reloaded.require(&id).unwrap().connection,
                super::config_store::RemoteExecutorConnection::ExecutorConnects {
                    advertised_url: None,
                    public_base: None,
                }
            ));
            let connection = reloaded
                .connection(&id, Some("https://new.test/base"))
                .unwrap();
            assert_eq!(
                connection.connection_url,
                format!(
                    "wss://new.test/base/executor/{id}#secret={}",
                    executor.secret
                )
            );
            assert!(connection.no_tls);
        })
        .await;
}

#[tokio::test]
async fn existing_duplicate_labels_stay_readable_and_configurable_while_a_rename_repairs_them() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let workspace = root.path().to_str().unwrap();
            let store = ExecutorConfigStore::open(workspace).await.unwrap();
            let first = store.create(create("First"), None).await.unwrap();
            let second = store.create(create("Second"), None).await.unwrap();
            let path = root.path().join("executors.json");
            let mut stored: Value =
                garcon_js::json::from_slice(&tokio::fs::read(&path).await.unwrap()).unwrap();
            stored["executors"][0]["label"] = json!("Duplicate");
            stored["executors"][1]["label"] = json!(" Duplicate ");
            tokio::fs::write(&path, stored.to_string()).await.unwrap();
            let store = ExecutorConfigStore::open(workspace).await.unwrap();
            let first = store
                .update(first.id, json!({"label":"Duplicate","enabled":false}), None)
                .await
                .unwrap();
            let second = store
                .update(
                    second.id,
                    json!({"label":"Duplicate","allowExecutorManagement":true}),
                    None,
                )
                .await
                .unwrap();
            assert!(!first.enabled);
            assert!(second.allow_executor_management);
            let before = tokio::fs::read(&path).await.unwrap();
            assert!(
                store
                    .update(
                        second.id.clone(),
                        json!({"label":"DUPLICATE","allowControllerCli":true}),
                        None
                    )
                    .await
                    .is_err()
            );
            assert_eq!(tokio::fs::read(&path).await.unwrap(), before);
            assert!(!store.require(&second.id).unwrap().allow_controller_cli);
            let updated = store
                .update(second.id, json!({"label":"Repaired"}), None)
                .await
                .unwrap();
            assert_eq!(updated.label, "Repaired");
            assert_eq!(updated.secret, second.secret);
        })
        .await;
}

#[tokio::test]
async fn onboarding_public_bases_persist_until_an_address_is_advertised() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let workspace = root.path().to_str().unwrap();
            let store = ExecutorConfigStore::open(workspace).await.unwrap();
            let base = "http://workstation.lan:8080/";
            let executor = store
                .create(
                    json!({"direction":"executor-connects","label":"Lan","noTls":true}),
                    Some(ExecutorPublicBase::Onboarding(base.into())),
                )
                .await
                .unwrap();
            let id = executor.id.clone();
            store
                .update(id.clone(), json!({"label":"Renamed"}), None)
                .await
                .unwrap();
            store
                .update(
                    id.clone(),
                    json!({"connection":{"direction":"executor-connects","noTls":true}}),
                    None,
                )
                .await
                .unwrap();
            let reloaded = ExecutorConfigStore::open(workspace).await.unwrap();
            let stored = reloaded.require(&id).unwrap();
            assert_eq!(stored.connection.onboarding_public_base(), Some(base));
            let raw = tokio::fs::read_to_string(root.path().join("executors.json"))
                .await
                .unwrap();
            assert!(!raw.contains(&format!("{base}executor")));
            assert!(
                reloaded
                    .connection(&id, stored.connection.onboarding_public_base())
                    .unwrap()
                    .connection_url
                    .starts_with(&format!("ws://workstation.lan:8080/executor/{id}#secret="))
            );
            let advertised = format!("ws://advertised.lan/executor/{id}");
            store
                .update(
                    id.clone(),
                    json!({"connection":{"direction":"executor-connects","noTls":true,
                        "connectionUrl": format!("{advertised}#secret={}", executor.secret)}}),
                    None,
                )
                .await
                .unwrap();
            assert_eq!(
                store
                    .require(&id)
                    .unwrap()
                    .connection
                    .onboarding_public_base(),
                None
            );
            let current = store
                .create(
                    create("Configured"),
                    Some(ExecutorPublicBase::Current("https://public.test/".into())),
                )
                .await
                .unwrap();
            assert_eq!(current.connection.onboarding_public_base(), None);
        })
        .await;
}

#[tokio::test]
async fn an_update_records_only_a_missing_onboarding_public_base() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let store = ExecutorConfigStore::open(root.path().to_str().unwrap())
                .await
                .unwrap();
            let onboarding = |base: &str| Some(Ok(ExecutorPublicBase::Onboarding(base.to_owned())));
            let existing = store.create(create("Existing"), None).await.unwrap().id;
            let advertised = store
                .create(
                    json!({"direction":"executor-connects","label":"Advertised","noTls":true,
                        "advertisedUrl":"ws://advertised.lan/executor/{executorId}"}),
                    None,
                )
                .await
                .unwrap()
                .id;
            let base = |id: &str| match store.require(id).unwrap().connection {
                RemoteExecutorConnection::ExecutorConnects { public_base, .. } => public_base,
                RemoteExecutorConnection::ControllerConnects { .. } => panic!("not dialing"),
            };
            let update = |id: &str, label: &str, base| {
                store.update_with_public_base(id.into(), json!({"label": label}), base, None)
            };
            let unusable = Some(Err(DomainError::new_validation("No public address").into()));
            update(&existing, "Without address", unusable)
                .await
                .unwrap();
            assert_eq!(base(&existing), None);
            let oversized = format!("http://{}.lan/", "a".repeat(4096));
            update(&existing, "Oversized address", onboarding(&oversized))
                .await
                .unwrap();
            assert_eq!(store.require(&existing).unwrap().label, "Oversized address");
            assert_eq!(base(&existing), None);
            update(&existing, "First", onboarding("http://first.lan/"))
                .await
                .unwrap();
            update(&existing, "Second", onboarding("http://second.lan/"))
                .await
                .unwrap();
            assert_eq!(base(&existing).as_deref(), Some("http://first.lan/"));
            update(&advertised, "Kept", onboarding("http://first.lan/"))
                .await
                .unwrap();
            assert_eq!(base(&advertised), None);
        })
        .await;
}

#[tokio::test]
async fn a_malformed_onboarding_public_base_is_corrupt() {
    LocalSet::new()
        .run_until(async {
            for base in [
                Value::Null,
                json!("ws://not-http.test/"),
                json!(7),
                json!("http://0.0.0.0/"),
            ] {
                let root = tempfile::tempdir().unwrap();
                let workspace = root.path().to_str().unwrap();
                let store = ExecutorConfigStore::open(workspace).await.unwrap();
                store.create(create("Lan"), None).await.unwrap();
                drop(store);
                let path = root.path().join("executors.json");
                let mut file: Value =
                    garcon_js::json::from_str(&tokio::fs::read_to_string(&path).await.unwrap())
                        .unwrap();
                file["executors"][0]["connection"]["publicBase"] = base.clone();
                tokio::fs::write(&path, serde_json::to_vec(&file).unwrap())
                    .await
                    .unwrap();
                assert_eq!(
                    ExecutorConfigStore::open(workspace).await.is_ok(),
                    base.is_null(),
                    "{base}"
                );
            }
        })
        .await;
}
