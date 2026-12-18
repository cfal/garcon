use std::{path::Path, rc::Rc, time::Duration};

use garcon_agent_antigravity::{
    account::AntigravityAccount,
    auth::antigravity_login_environment,
    config::{AntigravityConfig, child_environment},
    models::{AntigravityCliResult, create_antigravity_catalog, run_antigravity_models},
};
use garcon_base::log::AgentLogger;
#[cfg(target_os = "linux")]
use garcon_contract::agent_auth::AgentAuthLoginStatus;
use garcon_contract::agent_execution::AgentAuthSource;
use garcon_interface::{
    diagnostics::error_metadata,
    errors::{AgentIntegrationError, AgentIntegrationErrorCode as Code},
    services::{AgentCatalogRequest, RequireNativeDiscovery},
};
use garcon_test_doubles::conformance_host;
use serde_json::{Value, json};
use tokio::{fs, time::sleep};
#[cfg(target_os = "linux")]
use tokio::{io::AsyncReadExt, process::Command};
use tokio_util::sync::CancellationToken;

use crate::support::{bounded, environment, executable};

fn logger(root: &Path) -> Rc<dyn AgentLogger> {
    conformance_host("antigravity", root).unwrap().logger
}

fn catalog_request(strict: bool, require_native_discovery: bool) -> AgentCatalogRequest {
    AgentCatalogRequest {
        strict,
        require_native_discovery: require_native_discovery.then_some(RequireNativeDiscovery),
        signal: CancellationToken::new(),
        timeout_ms: None,
        dispatch_deadline: None,
    }
}

fn error_code(error: Box<dyn std::error::Error>) -> Code {
    error.downcast::<AgentIntegrationError>().unwrap().code
}

#[tokio::test]
async fn puts_native_default_first_independently_of_discovered_ids() {
    use garcon_interface::services::AgentCatalog;

    bounded(async {
        let root = tempfile::tempdir().unwrap();
        for (stdout, expected) in [
            ("", vec![("default", "Default")]),
            (
                "model-a\tModel A\ndefault\tOther",
                vec![("default", "Default"), ("model-a", "Model A")],
            ),
        ] {
            let catalog = create_antigravity_catalog(
                Rc::new(move || {
                    Box::pin(async move {
                        Ok(AntigravityCliResult {
                            stdout: stdout.into(),
                            stderr: String::new(),
                            exit_code: Some(0),
                        })
                    })
                }),
                logger(root.path()),
            );
            let snapshot = catalog.snapshot(catalog_request(true, true)).await.unwrap();
            assert_eq!(snapshot.default_model, "default");
            assert_eq!(
                snapshot
                    .models
                    .iter()
                    .map(|model| (model.value.as_str(), model.label.as_str()))
                    .collect::<Vec<_>>(),
                expected
            );
        }
    })
    .await;
}

#[tokio::test]
async fn accepts_a_successful_listing_with_a_diagnostic_on_stderr() {
    use garcon_interface::services::AgentCatalog;

    bounded(async {
        let root = tempfile::tempdir().unwrap();
        let catalog = create_antigravity_catalog(
            Rc::new(|| {
                Box::pin(async {
                    Ok(AntigravityCliResult {
                        stdout: "m\tModel\n".into(),
                        stderr: "Using current profile".into(),
                        exit_code: Some(0),
                    })
                })
            }),
            logger(root.path()),
        );
        let snapshot = catalog.snapshot(catalog_request(true, true)).await.unwrap();
        assert_eq!(
            snapshot
                .models
                .iter()
                .map(|model| model.value.as_str())
                .collect::<Vec<_>>(),
            ["default", "m"]
        );
    })
    .await;
}

#[tokio::test]
async fn does_not_offer_default_for_an_unlaunchable_cli_or_invalid_auth_method() {
    bounded(async {
        let root = tempfile::tempdir().unwrap();
        let binary = root.path().join("agy");
        executable(
            &binary,
            &format!("#!{}\n", root.path().join("missing-interpreter").display()),
        );
        let detail = format!(
            "Cannot launch Antigravity CLI on this executor: ENOENT: no such file or directory, posix_spawn '{}'",
            binary.display()
        );
        let invalid = "GARCON_ANTIGRAVITY_AUTH_METHOD must be one of oauth-personal, gemini-api-key, agent-platform; received invalid-method.";
        let mut reports = Vec::new();
        for (method, expected) in [
            ("oauth-personal", Code::BINARY_NOT_FOUND),
            ("gemini-api-key", Code::BINARY_NOT_FOUND),
            ("invalid-method", Code::INVALID_SETTINGS),
        ] {
            let config =
                AntigravityConfig::new(environment(&binary, Some(method), Some("test-key")));
            let account = AntigravityAccount::new(config, logger(root.path()));
            assert!(
                account
                    .catalog
                    .snapshot(catalog_request(false, false))
                    .await
                    .unwrap()
                    .models
                    .is_empty()
            );
            assert_eq!(
                error_code(
                    account
                        .catalog
                        .snapshot(catalog_request(true, false))
                        .await
                        .unwrap_err()
                ),
                expected
            );
            let status = account.auth.status(CancellationToken::new()).await.unwrap();
            let login = if method == "oauth-personal" {
                let login = account.auth.login_capabilities().launch_login.unwrap();
                let error = login.launch_login().await.unwrap_err();
                json!({ "code": error_metadata(error.as_ref()).code, "message": error.to_string() })
            } else {
                Value::Null
            };
            reports.push(json!({
                "authenticated": status.authenticated,
                "canReauth": status.can_reauth,
                "detail": status.detail,
                "login": login,
            }));
            account.stop();
        }
        assert_eq!(reports, [
            json!({"authenticated": false, "canReauth": false, "detail": detail,
                   "login": {"code": "BINARY_NOT_FOUND", "message": detail}}),
            json!({"authenticated": false, "canReauth": false, "detail": detail, "login": null}),
            json!({"authenticated": false, "canReauth": false, "detail": invalid, "login": null}),
        ]);
    })
    .await;
}

#[tokio::test]
async fn keeps_default_on_listing_failure_but_does_not_claim_native_discovery_succeeded() {
    bounded(async {
        let root = tempfile::tempdir().unwrap();
        let binary = root.path().join("agy");
        executable(&binary, "#!/bin/sh\nprintf 'Fetching available models...\\nError: Please sign in.\\n' >&2\nexit 7\n");
        let config = AntigravityConfig::new(environment(&binary, None, None));
        let account = AntigravityAccount::new(config, logger(root.path()));
        for strict in [false, true] {
            let models = account.catalog.snapshot(catalog_request(strict, false)).await.unwrap().models;
            assert_eq!(models.iter().map(|model| model.value.as_str()).collect::<Vec<_>>(), ["default"]);
        }
        let error = account.catalog.snapshot(catalog_request(true, true)).await.unwrap_err();
        assert_eq!(error.to_string(), "agy models exited with code 7: Please sign in.");
        assert_eq!(error_code(error), Code::UNAVAILABLE);
    }).await;
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn model_listing_timeout_includes_child_pipe_drain() {
    bounded(async {
        let root = tempfile::tempdir().unwrap();
        let binary = root.path().join("agy");
        executable(
            &binary,
            r#"#!/bin/sh
printf 'Fetching available models...\n'
setsid sh -c ': > "$0.left"; exec sleep 3' "$0" &
while [ ! -f "$0.left" ]; do sleep 0.01; done
exit 0
"#,
        );
        let config = AntigravityConfig::new(environment(&binary, None, None));
        let error = run_antigravity_models(&config, Duration::from_millis(500))
            .await
            .unwrap_err();
        assert_eq!(error.to_string(), "agy models timed out after 500 ms");
    })
    .await;
}

#[tokio::test]
async fn model_listing_exit_sweeps_descendants_that_hold_its_pipes() {
    bounded(async {
        let root = tempfile::tempdir().unwrap();
        let binary = root.path().join("agy");
        executable(
            &binary,
            "#!/bin/sh\nprintf 'model-a\\tModel A\\n'\n(trap '' TERM; exec sleep 30) &\nexit 0\n",
        );
        let config = AntigravityConfig::new(environment(&binary, None, None));
        let listing = run_antigravity_models(&config, Duration::from_secs(5))
            .await
            .unwrap();
        assert_eq!(listing.stdout, "model-a\tModel A\n");
        assert_eq!(listing.exit_code, Some(0));
    })
    .await;
}

#[tokio::test]
async fn shares_first_listing_reuses_it_and_prefers_native_default() {
    bounded(async {
        let root = tempfile::tempdir().unwrap();
        let binary = root.path().join("agy");
        let script = "#!/bin/sh\nprintf 'run\\n' >> \"$(dirname \"$0\")/runs\"\nprintf 'model-a\\tModel A\\ndefault\\tOther\\n'\nprintf 'diagnostic\\n' >&2\n";
        executable(&binary, script);
        let config = AntigravityConfig::new(environment(&binary, None, None));
        let account = AntigravityAccount::new(config, logger(root.path()));
        let list = || account.catalog.snapshot(catalog_request(true, false));
        let snapshots = tokio::try_join!(list(), list()).unwrap();
        for snapshot in [snapshots.0, snapshots.1, list().await.unwrap()] {
            assert_eq!(snapshot.default_model, "default");
            assert_eq!(snapshot.models.iter().map(|model| (model.value.as_str(), model.label.as_str())).collect::<Vec<_>>(),
                [("default", "Default"), ("model-a", "Model A")]);
        }
        assert_eq!(fs::read_to_string(root.path().join("runs")).await.unwrap(), "run\n");
    }).await;
}

#[tokio::test]
async fn account_stop_waits_for_the_login_child_to_finish_its_last_write() {
    use garcon_agent_antigravity::AntigravityAgentIntegration;
    use garcon_interface::integration::AgentIntegrationDefinition;
    use std::pin::pin;

    bounded(async {
        let root = tempfile::tempdir().unwrap();
        let binary = root.path().join("agy");
        executable(&binary, r#"#!/bin/sh
cd "$(dirname "$0")" || exit 1
trap 'printf terminating > terminating; while [ ! -f allow-exit ]; do sleep 0.01; done; printf saved > account-state; exit 0' TERM
printf 'Visit https://accounts.example/login\n'
while :; do sleep 0.01; done
"#);
        let mut host = conformance_host("antigravity", root.path()).unwrap();
        host.environment = environment(&binary, Some("oauth-personal"), None);
        let integration = AntigravityAgentIntegration.create(host);
        integration.lifecycle.start().await.unwrap();
        let launch = integration.auth.as_ref().unwrap().login_capabilities().launch_login.unwrap();
        assert!(launch.launch_login().await.unwrap().launched);

        let mut stop = pin!(integration.lifecycle.stop());
        let waited = futures::poll!(&mut stop).is_pending();
        while !fs::try_exists(root.path().join("terminating")).await.unwrap() {
            sleep(Duration::from_millis(5)).await;
        }
        let state = root.path().join("account-state");
        assert!(!state.exists());
        fs::write(root.path().join("allow-exit"), "").await.unwrap();
        if waited {
            stop.await.unwrap();
        }
        while !fs::try_exists(&state).await.unwrap() {
            sleep(Duration::from_millis(5)).await;
        }
        assert!(waited, "stop returned while the login child could still write");
        assert_eq!(fs::read(state).await.unwrap(), b"saved");
    }).await;
}

#[cfg(unix)]
#[tokio::test]
async fn runtime_stop_signals_and_joins_the_model_listing_child() {
    use garcon_agent_antigravity::AntigravityAgentIntegration;
    use garcon_interface::integration::AgentIntegrationDefinition;
    use std::pin::pin;

    bounded(async {
        let root = tempfile::tempdir().unwrap();
        let binary = root.path().join("agy");
        executable(&binary, r#"#!/bin/sh
cd "$(dirname "$0")" || exit 1
test "$1" = models || exit 2
trap 'printf terminating > terminating; while [ ! -f allow-exit ]; do sleep 0.01; done; printf saved > state; exit 0' TERM
printf started > started
while :; do sleep 0.01; done
"#);
        let mut host = conformance_host("antigravity", root.path()).unwrap();
        host.environment = environment(&binary, Some("oauth-personal"), None);
        let integration = AntigravityAgentIntegration.create(host);
        integration.lifecycle.start().await.unwrap();
        let listing = tokio::task::spawn_local({
            let catalog = integration.catalog.clone();
            async move { catalog.snapshot(catalog_request(true, true)).await }
        });
        while !fs::try_exists(root.path().join("started")).await.unwrap() {
            sleep(Duration::from_millis(5)).await;
        }

        let mut stop = pin!(integration.lifecycle.stop());
        assert!(futures::poll!(&mut stop).is_pending());
        while !fs::try_exists(root.path().join("terminating")).await.unwrap() {
            sleep(Duration::from_millis(5)).await;
        }
        let state = root.path().join("state");
        assert!(!state.exists());
        assert!(futures::poll!(&mut stop).is_pending());
        fs::write(root.path().join("allow-exit"), "").await.unwrap();
        stop.await.unwrap();
        assert!(listing.await.unwrap().is_err());
        assert_eq!(fs::read(state).await.unwrap(), b"saved");
        assert!(integration.catalog.snapshot(catalog_request(true, true)).await.is_err());
    }).await;
}

#[tokio::test]
async fn api_key_status_runs_version_only_and_does_not_offer_login() {
    bounded(async {
        let root = tempfile::tempdir().unwrap();
        let binary = root.path().join("agy");
        executable(
            &binary,
            "#!/bin/sh\ntest \"$1\" = --version && test \"$GEMINI_API_KEY\" = test-key\n",
        );
        let config = AntigravityConfig::new(environment(&binary, None, Some(" test-key ")));
        let account = AntigravityAccount::new(config, logger(root.path()));
        let status = account.auth.status(CancellationToken::new()).await.unwrap();
        assert!(status.authenticated && !status.can_reauth);
        assert_eq!(status.source, AgentAuthSource::Environment);
        let login = account.auth.login_capabilities().launch_login.unwrap();
        assert_eq!(
            error_code(login.launch_login().await.unwrap_err()),
            Code::OPERATION_UNSUPPORTED
        );

        let config = AntigravityConfig::new(environment(
            &binary,
            Some("agent-platform"),
            Some("test-key"),
        ));
        let env = child_environment(&config, &Default::default()).unwrap();
        assert!(!env.contains_key("GEMINI_API_KEY"));
        assert_eq!(env["AGY_CLI_DISABLE_AUTO_UPDATE"].as_deref(), Some("true"));
        let login_env = antigravity_login_environment(&config).unwrap();
        assert!(!login_env.contains_key(std::ffi::OsStr::new("DISPLAY")));
        assert!(!login_env.contains_key(std::ffi::OsStr::new("WAYLAND_DISPLAY")));

        let obsolete = AntigravityConfig::new(environment(
            &binary,
            Some("oauth-business"),
            Some("test-key"),
        ));
        let error = child_environment(&obsolete, &Default::default()).unwrap_err();
        assert_eq!(error_code(error), Code::INVALID_SETTINGS);
        let error = antigravity_login_environment(&obsolete).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("oauth-business is no longer supported; use oauth-personal")
        );
    })
    .await;
}

#[tokio::test]
async fn disappearing_binary_after_authentication_has_no_selectable_models() {
    bounded(async {
        let root = tempfile::tempdir().unwrap();
        let binary = root.path().join("agy");
        executable(&binary, "#!/bin/sh\ntest \"$1\" = --version\n");
        let config = AntigravityConfig::new(environment(
            &binary,
            Some("gemini-api-key"),
            Some("test-key"),
        ));
        let account = AntigravityAccount::new(config, logger(root.path()));
        assert!(
            account
                .auth
                .status(CancellationToken::new())
                .await
                .unwrap()
                .authenticated
        );
        fs::remove_file(&binary).await.unwrap();
        assert!(
            account
                .catalog
                .snapshot(catalog_request(false, false))
                .await
                .unwrap()
                .models
                .is_empty()
        );
        assert_eq!(
            error_code(
                account
                    .catalog
                    .snapshot(catalog_request(true, true))
                    .await
                    .unwrap_err()
            ),
            Code::BINARY_NOT_FOUND
        );
        account.stop();
    })
    .await;
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn retries_native_discovery_after_the_executable_is_no_longer_busy() {
    bounded(async {
        let root = tempfile::tempdir().unwrap();
        let binary = root.path().join("agy");
        executable(
            &binary,
            "#!/bin/sh\nprintf 'fixture-model\\tFixture Model\\n'\n",
        );
        use std::process::Stdio;

        let mut writer = Command::new("/bin/sh")
            .args([
                "-c",
                "exec 3>>\"$1\"; printf '!'; read -r _ || :",
                "hold-open",
            ])
            .arg(&binary)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        assert_eq!(writer.stdout.take().unwrap().read_u8().await.unwrap(), b'!');
        let config = AntigravityConfig::new(environment(&binary, None, None));
        let account = AntigravityAccount::new(config, logger(root.path()));
        assert_eq!(
            account
                .catalog
                .snapshot(catalog_request(false, false))
                .await
                .unwrap()
                .models[0]
                .value,
            "default"
        );
        let error = account
            .catalog
            .snapshot(catalog_request(true, true))
            .await
            .unwrap_err();
        let error = error.downcast::<AgentIntegrationError>().unwrap();
        assert_eq!(error.code, Code::UNAVAILABLE);
        assert!(error.retryable);
        drop(writer.stdin.take());
        assert!(writer.wait().await.unwrap().success());
        let snapshot = account
            .catalog
            .snapshot(catalog_request(true, true))
            .await
            .unwrap();
        assert_eq!(
            snapshot
                .models
                .iter()
                .map(|model| model.value.as_str())
                .collect::<Vec<_>>(),
            ["default", "fixture-model"]
        );
        account.stop();
    })
    .await;
}

#[cfg(target_os = "linux")]
async fn complete_login(account: &AntigravityAccount) {
    let login = account.auth.login_capabilities();
    let launch = login.launch_login.unwrap();
    let complete = login.complete_login.unwrap();
    let status = login.login_status.unwrap();
    let session_id = launch.launch_login().await.unwrap().session_id;
    complete
        .complete_login(&session_id, "synthetic-code")
        .await
        .unwrap();
    loop {
        match status.login_status(Some(&session_id)).await.unwrap() {
            AgentAuthLoginStatus::Running { .. } => sleep(Duration::from_millis(5)).await,
            AgentAuthLoginStatus::Succeeded { .. } => break,
            outcome => panic!("unexpected login outcome: {outcome:?}"),
        }
    }
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn fences_unfinished_model_and_headless_auth_probes_across_successful_login() {
    bounded(async {
        let root = tempfile::tempdir().unwrap();
        let binary = root.path().join("agy");
        executable(&binary, include_str!("../fixtures/account-login.sh"));
        let config = AntigravityConfig::new(environment(&binary, None, None));
        let account = AntigravityAccount::new(config, logger(root.path()));
        let before = tokio::task::spawn_local({
            let catalog = account.catalog.clone();
            async move { catalog.snapshot(catalog_request(false, false)).await }
        });
        let old_auth = tokio::task::spawn_local({
            let auth = account.auth.clone();
            async move { auth.status(CancellationToken::new()).await }
        });
        for marker in ["models-started", "auth-started"] {
            while !fs::try_exists(root.path().join(marker)).await.unwrap() {
                sleep(Duration::from_millis(5)).await;
            }
        }
        complete_login(&account).await;
        let snapshot = account
            .catalog
            .snapshot(catalog_request(false, false))
            .await
            .unwrap();
        assert_eq!(
            snapshot
                .models
                .iter()
                .map(|model| model.value.as_str())
                .collect::<Vec<_>>(),
            ["default", "new-model"]
        );
        assert!(
            account
                .auth
                .status(CancellationToken::new())
                .await
                .unwrap()
                .authenticated
        );
        fs::write(root.path().join("release"), "").await.unwrap();
        assert!(!old_auth.await.unwrap().unwrap().authenticated);
        before.await.unwrap().unwrap();
        let launch = account.auth.login_capabilities().launch_login.unwrap();
        launch.launch_login().await.unwrap();
        assert!(
            account
                .auth
                .status(CancellationToken::new())
                .await
                .unwrap()
                .authenticated
        );
        account.stop();
    })
    .await;
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn clears_the_model_listing_cooldown_on_successful_in_app_sign_in() {
    bounded(async {
        let root = tempfile::tempdir().unwrap();
        let binary = root.path().join("agy");
        executable(&binary, include_str!("../fixtures/account-login.sh"));
        let config = AntigravityConfig::new(environment(&binary, None, None));
        let account = AntigravityAccount::new(config, logger(root.path()));
        fs::write(root.path().join("fail-models"), "")
            .await
            .unwrap();
        for _ in 0..2 {
            let error = account
                .catalog
                .snapshot(catalog_request(true, true))
                .await
                .unwrap_err();
            assert_eq!(error_code(error), Code::UNAVAILABLE);
        }
        let calls = root.path().join("models-calls");
        assert_eq!(fs::read_to_string(&calls).await.unwrap(), "models\n");
        complete_login(&account).await;
        let snapshot = account
            .catalog
            .snapshot(catalog_request(true, true))
            .await
            .unwrap();
        assert_eq!(
            snapshot
                .models
                .iter()
                .map(|model| model.value.as_str())
                .collect::<Vec<_>>(),
            ["default", "new-model"]
        );
        assert_eq!(
            fs::read_to_string(&calls).await.unwrap(),
            "models\nmodels\n"
        );
        account.stop();
    })
    .await;
}
