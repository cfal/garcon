use std::rc::Rc;

#[cfg(unix)]
use garcon_agent_factory::factory_models::{FactoryModelCatalog, FactoryModelCatalogService};
use garcon_agent_factory::{
    config::create_factory_config,
    factory_auth::is_factory_authenticated,
    factory_env::build_factory_cli_env,
    factory_paths::{
        get_factory_auth_paths, get_factory_home, get_factory_session_discovery_index_path,
        get_factory_sessions_root, get_factory_settings_path,
    },
    factory_text::{
        convert_factory_assistant_text, is_factory_system_reminder_text,
        visible_factory_assistant_text,
    },
    factory_transcript_source::{FactoryTranscriptReader, FactoryTranscriptReference},
    native_activity::create_factory_native_activity_probe,
};
use garcon_agents_common::{
    direct::conformance_host::conformance_host,
    native_session::path_native_session::{PathNativeSessionCodec, PathNativeSessionValue},
};
use garcon_contract::chat_types::ChatMessage;
use garcon_interface::{
    host::AgentEnvironmentReader,
    native_history::{AgentNativeActivity, AgentNativeActivityProbe, AgentNativeActivityResult},
    resources::ExecutorResult,
};
use garcon_js::path::native;
use serde_json::json;

struct Environment {
    key: Option<&'static str>,
    home: String,
    binary: Option<String>,
}

impl AgentEnvironmentReader for Environment {
    fn get(&self, name: &str) -> ExecutorResult<Option<String>> {
        Ok(match name {
            "FACTORY_API_KEY" => self.key.map(str::to_owned),
            "FACTORY_HOME_OVERRIDE" => Some(self.home.clone()),
            "FACTORY_BINARY" => self.binary.clone(),
            _ => None,
        })
    }
}

#[tokio::test]
async fn treats_factory_api_key_as_authenticated() {
    let config = create_factory_config(Rc::new(Environment {
        key: Some("  synthetic-key  "),
        home: "/synthetic".into(),
        binary: None,
    }));
    assert!(is_factory_authenticated(&config).await.unwrap());
}

#[tokio::test]
async fn checks_auth_artifacts_under_factory_home_override() {
    let root = tempfile::tempdir().unwrap();
    let config = create_factory_config(Rc::new(Environment {
        key: None,
        home: root.path().to_str().unwrap().into(),
        binary: None,
    }));
    assert!(!is_factory_authenticated(&config).await.unwrap());
    let factory = root.path().join(".factory");
    tokio::fs::create_dir(&factory).await.unwrap();
    tokio::fs::write(factory.join("auth.v2.key"), "synthetic token")
        .await
        .unwrap();
    assert!(is_factory_authenticated(&config).await.unwrap());
}

#[test]
fn disables_droid_auto_update_without_enabling_airgap_by_default() {
    let inherited = [
        ("KEEP_ME", "yes"),
        ("FACTORY_AIRGAP_ENABLED", "1"),
        ("FACTORY_DROID_AUTO_UPDATE_ENABLED", "true"),
        ("FACTORYD_DISABLE_AUTO_UPDATE", "false"),
        ("DROID_DISABLE_AUTO_UPDATE", "false"),
    ]
    .map(|(key, value)| (key.into(), value.into()))
    .into();
    let actual = build_factory_cli_env(false, Some(&inherited));
    let expected: indexmap::IndexMap<String, String> = [
        ("KEEP_ME", "yes"),
        ("FACTORY_DROID_AUTO_UPDATE_ENABLED", "false"),
        ("FACTORYD_DISABLE_AUTO_UPDATE", "true"),
        ("DROID_DISABLE_AUTO_UPDATE", "true"),
    ]
    .map(|(key, value)| (key.into(), value.into()))
    .into();
    assert_eq!(actual, expected);
}

#[test]
fn enables_airgap_only_when_requested_for_custom_model_execution() {
    let inherited = [
        ("KEEP_ME".into(), "yes".into()),
        ("FACTORY_AIRGAP_ENABLED".into(), "0".into()),
    ]
    .into();
    let env = build_factory_cli_env(true, Some(&inherited));
    assert_eq!(env["KEEP_ME"], "yes");
    assert_eq!(env["FACTORY_AIRGAP_ENABLED"], "1");
    assert_eq!(env["FACTORY_DROID_AUTO_UPDATE_ENABLED"], "false");
    assert_eq!(env["FACTORYD_DISABLE_AUTO_UPDATE"], "true");
    assert_eq!(env["DROID_DISABLE_AUTO_UPDATE"], "true");
}

#[test]
fn uses_the_default_factory_home_under_the_os_home_directory() {
    let home = std::env::home_dir().unwrap().join(".factory");
    let home = home.to_str().unwrap();
    assert_eq!(get_factory_home(None).unwrap(), home);
    assert_eq!(
        get_factory_settings_path(None).unwrap(),
        native::join(&[home, "settings.json"])
    );
    assert_eq!(
        get_factory_session_discovery_index_path(None).unwrap(),
        native::join(&[home, "cache", "session-discovery-index.json"])
    );
    assert_eq!(
        get_factory_sessions_root(None).unwrap(),
        native::join(&[home, "sessions"])
    );
    assert_eq!(
        get_factory_auth_paths(None).unwrap(),
        ["auth.json", "auth.v2.file", "auth.v2.key"].map(|name| native::join(&[home, name]))
    );
}

#[test]
fn honors_factory_home_override_as_droid_home_base() {
    let directory = tempfile::tempdir().unwrap();
    let base = directory.path().to_str().unwrap();
    let home = native::join(&[base, ".factory"]);
    assert_eq!(get_factory_home(Some(base)).unwrap(), home);
    assert_eq!(
        get_factory_session_discovery_index_path(Some(base)).unwrap(),
        native::join(&[&home, "cache", "session-discovery-index.json"])
    );
    assert_eq!(
        get_factory_sessions_root(Some(base)).unwrap(),
        native::join(&[&home, "sessions"])
    );
}

#[test]
fn keeps_only_visible_assistant_text_after_droid_hidden_thinking() {
    for input in [
        "hidden reasoning</think>visible reply",
        "</think>visible reply",
        "visible reply",
    ] {
        assert_eq!(visible_factory_assistant_text(input), "visible reply");
    }
}

#[test]
fn drops_hidden_only_assistant_text() {
    assert!(
        convert_factory_assistant_text("2026-03-29T00:00:00.000Z", "hidden only</think>")
            .is_empty()
    );
}

#[test]
fn identifies_factory_system_reminders() {
    assert!(is_factory_system_reminder_text(
        "<system-reminder>internal</system-reminder>"
    ));
    assert!(is_factory_system_reminder_text(
        "<system-reminder source=\"droid\">internal</system-reminder>"
    ));
    assert!(!is_factory_system_reminder_text("real user text"));
}

fn transcript_reader(home: &std::path::Path) -> FactoryTranscriptReader {
    let config = create_factory_config(Rc::new(Environment {
        key: None,
        home: home.to_str().unwrap().into(),
        binary: None,
    }));
    FactoryTranscriptReader::new(
        Rc::new(config),
        conformance_host("factory", home).unwrap().logger,
    )
}

#[tokio::test]
async fn loads_real_factory_native_paths_directly() {
    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join("custom-path.jsonl");
    tokio::fs::write(&file, concat!(
        "{\"type\":\"message\",\"timestamp\":\"2026-03-29T00:00:00.000Z\",",
        "\"message\":{\"role\":\"user\",\"content\":[{\"type\":\"text\",\"text\":\"synthetic input\"}]}}\n",
    )).await.unwrap();
    let rows = transcript_reader(directory.path())
        .load_messages(&FactoryTranscriptReference {
            agent_session_id: Some("unrelated-name".into()),
            native_path: Some(file.to_str().unwrap().into()),
        })
        .await
        .unwrap();
    assert!(
        matches!(&rows[..], [row] if matches!(&row.value, ChatMessage::User(user) if user.content == "synthetic input"))
    );
}

#[tokio::test]
async fn does_not_load_factory_messages_without_a_real_native_path() {
    let directory = tempfile::tempdir().unwrap();
    let rows = transcript_reader(directory.path())
        .load_messages(&FactoryTranscriptReference {
            agent_session_id: Some("missing-path".into()),
            native_path: None,
        })
        .await
        .unwrap();
    assert!(rows.is_empty());
}

#[tokio::test]
async fn resolves_real_paths_when_droid_can_find_the_session_file() {
    let directory = tempfile::tempdir().unwrap();
    let sessions = directory.path().join(".factory/sessions/project");
    tokio::fs::create_dir_all(&sessions).await.unwrap();
    let file = sessions.join("session-synthetic.jsonl");
    tokio::fs::write(&file, "").await.unwrap();
    let path = transcript_reader(directory.path())
        .resolve_native_path(&FactoryTranscriptReference {
            agent_session_id: Some("synthetic".into()),
            native_path: None,
        })
        .await
        .unwrap();
    assert_eq!(path.as_deref(), file.to_str());
}

#[tokio::test]
async fn returns_null_when_no_factory_jsonl_path_is_available() {
    let directory = tempfile::tempdir().unwrap();
    let path = transcript_reader(directory.path())
        .resolve_native_path(&FactoryTranscriptReference {
            agent_session_id: Some("missing".into()),
            native_path: None,
        })
        .await
        .unwrap();
    assert_eq!(path, None);
}

#[tokio::test]
async fn reports_the_newest_visible_factory_message_and_ignores_hidden_messages() {
    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join("session.jsonl");
    let at = "2026-08-12T00:00:01.000Z";
    let visible = json!({
        "type":"message", "timestamp":at,
        "message":{"role":"assistant", "content":[{"type":"text","text":"synthetic answer"}]},
    });
    let hidden = json!({
        "type":"message", "timestamp":"2026-08-12T00:00:02.000Z", "visibility":"llm_only",
        "message":{"role":"assistant", "content":[{"type":"text","text":"hidden"}]},
    });
    tokio::fs::write(&file, format!("{visible}\n{hidden}"))
        .await
        .unwrap();
    let sessions = Rc::new(PathNativeSessionCodec::new("factory"));
    let native = sessions
        .encode(PathNativeSessionValue {
            path: Some(file.to_str().unwrap().into()),
            agent_session_id: Some("synthetic".into()),
            model_endpoint_id: None,
        })
        .unwrap();
    let probe = create_factory_native_activity_probe(sessions).unwrap();
    assert_eq!(
        probe
            .last_activity(native, Default::default())
            .await
            .unwrap(),
        AgentNativeActivityResult::Ready {
            value: AgentNativeActivity {
                last_entry_at: Some(at.into())
            }
        },
    );
}

#[cfg(unix)]
async fn catalog_for_script(script: &[u8]) -> FactoryModelCatalog {
    tokio::task::LocalSet::new()
        .run_until(async {
            let dir = tempfile::tempdir().unwrap();
            let binary = dir.path().join("droid");
            garcon_cases::fixtures::write_executable(&binary, script, 0o700).unwrap();
            let config = Rc::new(create_factory_config(Rc::new(Environment {
                key: None,
                home: dir.path().to_str().unwrap().into(),
                binary: Some(binary.to_str().unwrap().into()),
            })));
            FactoryModelCatalogService::new(config, Rc::new(garcon_js::ManualClock::new(0)))
                .get_catalog(true)
                .await
                .unwrap()
        })
        .await
}

#[cfg(unix)]
#[tokio::test]
async fn parses_hosted_and_custom_models_from_droid_help_without_airgap() {
    let catalog = catalog_for_script(br#"#!/bin/sh
test "$1:$2" = exec:--help || exit 2
test -z "${FACTORY_AIRGAP_ENABLED+x}" || exit 3
test "$FACTORY_DROID_AUTO_UPDATE_ENABLED:$FACTORYD_DISABLE_AUTO_UPDATE:$DROID_DISABLE_AUTO_UPDATE" = false:true:true || exit 4
printf '%s\n' \
  'Available Models:' \
  '  claude-opus-4-6              Claude Opus 4.6 (default)' \
  '  gpt-5.4                      GPT-5.4' \
  '' \
  'Custom Models:' \
  '  custom:Symbolic-0            Symbolic' \
  '' \
  'Model details:' \
  '  - GPT-5.4: supports reasoning: Yes; supported: [off, low, medium, high, xhigh]; default: high'
"#).await;
    assert_eq!(catalog.default_model, "claude-opus-4-6");
    assert_eq!(
        catalog
            .options
            .iter()
            .map(|model| (
                model.value.as_str(),
                model.label.as_str(),
                model.supports_images,
            ))
            .collect::<Vec<_>>(),
        [
            ("claude-opus-4-6", "Claude Opus 4.6", Some(true)),
            ("gpt-5.4", "GPT-5.4", Some(true)),
            ("custom:Symbolic-0", "Symbolic", Some(true)),
        ]
    );
    assert_eq!(
        catalog.metadata["gpt-5.4"]
            .reasoning_efforts
            .as_deref()
            .unwrap(),
        ["off", "low", "medium", "high", "xhigh"]
    );
}

#[cfg(unix)]
#[tokio::test]
async fn falls_back_to_static_models_when_droid_help_fails() {
    let catalog = catalog_for_script(b"#!/bin/sh\nprintf 'synthetic failure\\n'\nexit 1\n").await;
    let defaults = garcon_contract::models::FACTORY_MODELS.default;
    assert_eq!(catalog.default_model, defaults);
    let default = catalog
        .options
        .iter()
        .find(|model| model.value == defaults)
        .unwrap();
    assert_eq!(
        catalog.metadata[defaults].supports_images,
        default.supports_images.unwrap_or(false)
    );
}

#[cfg(unix)]
#[tokio::test]
async fn retries_catalog_discovery_after_a_missing_binary_fallback_expires() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let dir = tempfile::tempdir().unwrap();
            let binary = dir.path().join("missing-droid");
            let config = Rc::new(create_factory_config(Rc::new(Environment {
                key: None,
                home: dir.path().to_str().unwrap().into(),
                binary: Some(binary.to_str().unwrap().into()),
            })));
            let clock = Rc::new(garcon_js::ManualClock::new(0));
            let catalog = FactoryModelCatalogService::new(config, clock.clone());
            let defaults = garcon_contract::models::FACTORY_MODELS.default;
            assert_eq!(catalog.get_default_model(false).await.unwrap(), defaults);
            garcon_cases::fixtures::write_executable(
                &binary,
                b"#!/bin/sh\ntest \"$1:$2\" = exec:--help || exit 2\nprintf '%s\\n' 'Available Models:' '  synthetic-model              Synthetic model (default)'\n",
                0o700,
            )
            .unwrap();
            assert_eq!(catalog.get_default_model(false).await.unwrap(), defaults);
            clock.set(5 * 60 * 1000 + 1);
            assert_eq!(
                catalog.get_default_model(false).await.unwrap(),
                "synthetic-model",
                "an expired fallback must not reuse a settled in-flight probe"
            );
        })
        .await;
}
