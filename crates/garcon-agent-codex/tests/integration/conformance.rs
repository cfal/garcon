use std::rc::Rc;

use garcon_agent_codex::CodexAgentIntegration;
use garcon_contract::{agent_integration::AgentSettingsEnvelope, chat_modes::ThinkingMode};
use garcon_interface::{
    errors::{AgentIntegrationError, AgentIntegrationErrorCode},
    execution::AgentSessionConfiguration,
    host::AgentEnvironmentReader,
    integration::AgentIntegrationDefinition,
    resources::ExecutorResult,
    services::{AgentCatalogRequest, AgentSingleQueryRequest},
    testing::{AgentIntegrationConformanceOptions, run_agent_integration_conformance},
};
use garcon_test_doubles::conformance_host;
use serde_json::json;
use tokio::task::LocalSet;
use tokio_util::sync::CancellationToken;

#[tokio::test]
async fn codex_conforms_to_the_agent_integration_contract() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let definition = CodexAgentIntegration;
            let integration = definition.create(conformance_host("codex", root.path()).unwrap());
            run_agent_integration_conformance(AgentIntegrationConformanceOptions {
                integration_id: definition.integration_id(),
                integration: &integration,
            })
            .await
            .unwrap();
            assert!(integration.native_history_import.is_some());
            assert!(integration.native_activity.is_some());
            assert!(integration.native_sessions.is_some());
            assert!(integration.forking.is_some());
            assert!(integration.compaction.is_some());
            assert!(integration.single_query.is_some());
            assert!(integration.steering.is_some());
            assert!(integration.project_path_updates.is_none());
            let login = integration.auth.as_ref().unwrap().login_capabilities();
            assert!(login.launch_login.is_some());
            assert!(login.login_status.is_some());
            assert!(login.complete_login.is_none());
        })
        .await;
}

#[tokio::test]
async fn codex_defers_environment_errors_to_the_operation_that_needs_the_value() {
    struct UnavailableEnvironment;

    impl AgentEnvironmentReader for UnavailableEnvironment {
        fn get(&self, name: &str) -> ExecutorResult<Option<String>> {
            if name == "CODEX_HOME" {
                return Err("Synthetic Codex state directory read failed".into());
            }
            Ok(None)
        }
    }

    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let mut host = conformance_host("codex", root.path()).unwrap();
            host.environment = Rc::new(UnavailableEnvironment);
            let integration = CodexAgentIntegration.create(host);
            let commands = integration.commands.unwrap();
            for _ in 0..2 {
                let error = commands
                    .discover(root.path().to_str().unwrap(), CancellationToken::new())
                    .await
                    .unwrap_err();
                assert_eq!(
                    error.to_string(),
                    "Synthetic Codex state directory read failed"
                );
            }
        })
        .await;
}

#[tokio::test]
async fn defaults_new_and_generated_codex_work_to_gpt_6_2_sol() {
    let root = tempfile::tempdir().unwrap();
    let integration = CodexAgentIntegration.create(conformance_host("codex", root.path()).unwrap());
    let snapshot = integration
        .catalog
        .snapshot(AgentCatalogRequest {
            strict: false,
            require_native_discovery: None,
            signal: CancellationToken::new(),
            timeout_ms: None,
            dispatch_deadline: None,
        })
        .await
        .unwrap();
    assert_eq!(snapshot.default_model, "gpt-6.2-sol");
    assert_eq!(
        serde_json::to_value(snapshot.generation).unwrap(),
        json!({
            "priority": 30, "model": "gpt-6.2-sol",
        })
    );
    assert!(snapshot.models.into_iter().any(|model| {
        serde_json::to_value(model).unwrap()
            == json!({
                "value": "gpt-6.1-terra", "label": "GPT 6.1 Terra", "supportsImages": true,
            })
    }));
}

#[tokio::test]
async fn persistent_effort_requires_astra_6_3() {
    let root = tempfile::tempdir().unwrap();
    let integration = CodexAgentIntegration.create(conformance_host("codex", root.path()).unwrap());
    assert!(
        integration
            .descriptor
            .supported_thinking_modes
            .contains(&ThinkingMode::Persistent)
    );
    let validation = integration.configuration_validation.unwrap();
    let configuration = |model: &str| AgentSessionConfiguration {
        model: model.into(),
        permission_mode: garcon_contract::chat_modes::PermissionMode::Default,
        thinking_mode: ThinkingMode::Persistent,
        settings: integration.settings.defaults().unwrap(),
        endpoint: None,
    };
    validation
        .validate(configuration("gpt-6.3-astra"), None, None)
        .await
        .unwrap();
    for model in ["gpt-6.2-astra", "not-gpt-6.3-astra", "other:gpt-6.3-astra"] {
        let error = validation
            .validate(configuration(model), None, None)
            .await
            .unwrap_err();
        assert_eq!(
            error.downcast_ref::<AgentIntegrationError>().unwrap().code,
            AgentIntegrationErrorCode::INVALID_SETTINGS
        );
    }
}

#[tokio::test]
async fn preserves_version_1_settings_envelopes() {
    let root = tempfile::tempdir().unwrap();
    let integration = CodexAgentIntegration.create(conformance_host("codex", root.path()).unwrap());
    let defaults = integration.settings.defaults().unwrap();
    assert_eq!(
        serde_json::to_value(&defaults).unwrap(),
        json!({
            "ownerId": "codex", "schemaVersion": 1, "values": {"speed": "standard"},
        })
    );
    let parsed = integration
        .settings
        .parse(AgentSettingsEnvelope {
            values: json!({}).into(),
            ..defaults.clone()
        })
        .unwrap();
    assert_eq!(parsed.values.as_value(), &json!({}));
    let error = integration
        .settings
        .apply_patch(
            defaults.clone(),
            [("speed".to_owned(), json!("turbo").into())].into(),
        )
        .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("Invalid value for setting speed")
    );

    let settings = integration
        .settings
        .apply_patch(
            defaults,
            [("speed".to_owned(), json!("ultrafast").into())].into(),
        )
        .unwrap();
    let error = integration
        .single_query
        .unwrap()
        .run(AgentSingleQueryRequest {
            prompt: "Synthetic prompt".to_owned(),
            model: "gpt-6-sol".to_owned(),
            thinking_mode: ThinkingMode::Ultra,
            timeout_ms: None,
            settings,
            endpoint: None,
            signal: Default::default(),
        })
        .await
        .unwrap_err();
    assert_eq!(
        error.downcast_ref::<AgentIntegrationError>().unwrap().code,
        AgentIntegrationErrorCode::INVALID_SETTINGS
    );
}

#[cfg(target_os = "linux")]
#[test]
fn cancelled_single_query_does_not_create_a_working_directory() {
    use std::{
        ffi::CString,
        fs::{self, File},
        io::{self, Read},
        os::{
            fd::{AsRawFd, FromRawFd},
            unix::ffi::OsStrExt,
        },
        path::Path,
        pin::pin,
        process::Command,
    };

    use garcon_interface::abort_signal::AbortSignal;

    const CHILD_ROOT: &str = "GARCON_TEST_CANCELLED_CODEX_QUERY_ROOT";
    let Some(root) = std::env::var_os(CHILD_ROOT) else {
        let root = tempfile::tempdir().unwrap();
        let tmp = root.path().join("tmp");
        fs::create_dir(&tmp).unwrap();
        let output = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "conformance::cancelled_single_query_does_not_create_a_working_directory",
            ])
            .env(CHILD_ROOT, root.path())
            .env("TMPDIR", tmp)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stdout)
        );
        assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed"));
        return;
    };

    // SAFETY: inotify_init1 takes only flags.
    let fd = unsafe { libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC) };
    assert!(fd >= 0, "{}", io::Error::last_os_error());
    // SAFETY: fd is a valid descriptor that nothing else owns.
    let mut watch = unsafe { File::from_raw_fd(fd) };
    let tmp = CString::new(std::env::temp_dir().as_os_str().as_bytes()).unwrap();
    // SAFETY: watch stays open and tmp stays a NUL-terminated path for the call.
    let id = unsafe { libc::inotify_add_watch(watch.as_raw_fd(), tmp.as_ptr(), libc::IN_CREATE) };
    assert!(id >= 0, "{}", io::Error::last_os_error());

    tokio::runtime::Builder::new_current_thread()
        .max_blocking_threads(1)
        .enable_all()
        .build()
        .unwrap()
        .block_on(LocalSet::new().run_until(async {
            let integration =
                CodexAgentIntegration.create(conformance_host("codex", Path::new(&root)).unwrap());
            let single_query = integration.single_query.unwrap();
            for pre_cancelled in [true, false] {
                let token = CancellationToken::new();
                let mut query = pin!(single_query.run(AgentSingleQueryRequest {
                    prompt: "Synthetic prompt".to_owned(),
                    model: "gpt-6-sol".to_owned(),
                    thinking_mode: ThinkingMode::Ultra,
                    timeout_ms: None,
                    settings: integration.settings.defaults().unwrap(),
                    endpoint: None,
                    signal: AbortSignal::from_token(token.clone()),
                }));
                if !pre_cancelled {
                    assert!(futures::poll!(query.as_mut()).is_pending());
                }
                token.cancel();
                assert_eq!(
                    query.await.unwrap_err().to_string(),
                    "The operation was aborted."
                );
            }
            tokio::task::spawn_blocking(|| ()).await.unwrap();
        }));

    let result = watch.read(&mut [0; 4096]);
    assert!(
        matches!(&result, Err(error) if error.kind() == io::ErrorKind::WouldBlock),
        "a cancelled query must not create a working directory: {result:?}"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn reports_a_stalled_authentication_probe_as_a_retryable_single_query_timeout() {
    use garcon_cases::fixtures::write_executable;
    use tokio::process::Command;

    const CHILD_ROOT: &str = "GARCON_TEST_STALLED_CODEX_ROOT";
    let Some(root) = std::env::var_os(CHILD_ROOT) else {
        let root = tempfile::tempdir().unwrap();
        let cli = root.path().join("codex");
        write_executable(
            &cli,
            "#!/bin/sh\n[ \"$1 $2\" = 'login status' ] || exit 1\nexec sleep 12\n",
            0o755,
        )
        .unwrap();
        let output = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "conformance::reports_a_stalled_authentication_probe_as_a_retryable_single_query_timeout",
                "--test-threads=1",
            ])
            .env(CHILD_ROOT, root.path())
            .env("GARCON_CODEX_CLI", &cli)
            .output()
            .await
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stdout)
        );
        assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed"));
        return;
    };

    use garcon_test_doubles::TestEnvironment;

    LocalSet::new()
        .run_until(async {
            let root = std::path::Path::new(&root);
            let mut host = conformance_host("codex", root).unwrap();
            host.environment = Rc::new(TestEnvironment::new([(
                "CODEX_HOME",
                root.to_str().unwrap().to_owned(),
            )]));
            let integration = CodexAgentIntegration.create(host);
            let error = integration
                .single_query
                .unwrap()
                .run(AgentSingleQueryRequest {
                    prompt: "Synthetic prompt".to_owned(),
                    model: "gpt-6-sol".to_owned(),
                    thinking_mode: ThinkingMode::Ultra,
                    timeout_ms: None,
                    settings: integration.settings.defaults().unwrap(),
                    endpoint: None,
                    signal: Default::default(),
                })
                .await
                .unwrap_err();
            let error = error.downcast_ref::<AgentIntegrationError>().unwrap();
            assert_eq!(error.code, AgentIntegrationErrorCode::TIMEOUT);
            assert_eq!(
                error.message,
                "Codex authentication check timed out after 10000ms."
            );
            assert!(error.retryable);
        })
        .await;
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn shutdown_reaps_an_invalidated_probe_after_its_waiter_aborts() {
    use std::{path::Path, time::Duration};

    use futures::FutureExt;
    use garcon_cases::{child_test::run_passing_child_test, fixtures::write_executable};
    use garcon_test_doubles::TestEnvironment;
    use tokio::{process::Command, time::timeout};

    const CHILD_ROOT: &str = "GARCON_TEST_CODEX_PROBE_ROOT";
    let Some(root) = std::env::var_os(CHILD_ROOT) else {
        let root = tempfile::tempdir().unwrap();
        let cli = root.path().join("codex");
        write_executable(
            &cli,
            r#"#!/bin/sh
if test -f "$CODEX_HOME/pid"; then echo 'Logged in using an API key'; exit 0; fi
trap '' TERM
echo $$ > "$CODEX_HOME/pid"
exec /bin/sleep 20
"#,
            0o755,
        )
        .unwrap();
        let mut child = Command::new(std::env::current_exe().unwrap());
        child
            .args([
                "--exact",
                "conformance::shutdown_reaps_an_invalidated_probe_after_its_waiter_aborts",
            ])
            .env(CHILD_ROOT, root.path())
            .env("GARCON_CODEX_CLI", cli);
        run_passing_child_test(child).await;
        return;
    };
    LocalSet::new()
        .run_until(async {
            let root = Path::new(&root);
            let mut host = conformance_host("codex", root).unwrap();
            host.environment = Rc::new(TestEnvironment::new([(
                "CODEX_HOME",
                root.to_str().unwrap(),
            )]));
            let integration = CodexAgentIntegration.create(host);
            integration.lifecycle.start().await.unwrap();
            let auth = integration.auth.as_ref().unwrap();
            let signal = CancellationToken::new();
            let mut status = std::pin::pin!(auth.status(signal.clone()));
            let started = async {
                loop {
                    if let Ok(text) = tokio::fs::read_to_string(root.join("pid")).await
                        && let Ok(pid) = text.trim().parse::<u32>()
                    {
                        return pid;
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            };
            let pid = tokio::select! {
                pid = timeout(Duration::from_secs(5), started) => pid.unwrap(),
                result = &mut status => panic!("probe ended before cancellation: {result:?}"),
            };
            signal.cancel();
            assert!(status.await.is_err());
            auth.login_capabilities()
                .login_status
                .unwrap()
                .login_status(None)
                .await
                .unwrap();
            let mut stopping = std::pin::pin!(integration.lifecycle.stop());
            assert!(futures::poll!(&mut stopping).is_pending());
            for _ in 0..2 {
                assert!(
                    integration
                        .lifecycle
                        .start()
                        .now_or_never()
                        .unwrap()
                        .is_err()
                );
            }
            timeout(Duration::from_secs(3), stopping)
                .await
                .unwrap()
                .unwrap();
            assert!(!Path::new(&format!("/proc/{pid}")).exists());
            assert!(auth.status(CancellationToken::new()).await.is_err());
            integration.lifecycle.start().await.unwrap();
            assert!(
                auth.status(CancellationToken::new())
                    .await
                    .unwrap()
                    .authenticated
            );
            integration.lifecycle.stop().await.unwrap();
        })
        .await;
}

#[test]
fn live_codex_execution_does_not_read_complete_native_history() {
    for source in [
        include_str!("../../src/app_server/runtime/managed.rs"),
        include_str!("../../src/app_server/runtime/managed/resume.rs"),
        include_str!("../../src/app_server/runtime/turn_events.rs"),
        include_str!("../../src/app_server/turn_item_ledger.rs"),
    ] {
        assert!(!source.contains("history_loader"));
        assert!(!source.contains("history_source"));
        assert!(!source.contains("load_codex_chat_messages"));
    }
}
