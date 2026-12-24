use garcon_agent_antigravity::{
    acp_policy::{antigravity_mode_for_permission_mode, antigravity_prompt},
    auth::validate_antigravity_login_code,
    config::resolve_auth_method,
    models::{AntigravityCliResult, antigravity_cli_failure, parse_antigravity_models},
};
use garcon_cases::{CaseError, replay, text, unknown};
use garcon_contract::chat_modes::PermissionMode;
use garcon_interface::{errors::AgentIntegrationError, resources::ExecutorResult};
use serde::Serialize;
use serde_json::{Value, json};

fn undeliverable(error: impl std::fmt::Display) -> CaseError {
    CaseError::undeliverable(error.to_string())
}

fn wire(value: impl Serialize) -> Result<Value, CaseError> {
    garcon_js::json::from_slice(&serde_json::to_vec(&value).map_err(undeliverable)?)
        .map_err(undeliverable)
}

fn result(value: ExecutorResult<impl Serialize>) -> Result<Value, CaseError> {
    match value {
        Ok(value) => wire(value),
        Err(error) => {
            let error = error
                .downcast::<AgentIntegrationError>()
                .map_err(undeliverable)?;
            Ok(json!({
                "$": "error", "name": "AgentIntegrationError", "message": error.message,
                "properties": {
                    "code": error.code.as_str(), "retryable": error.retryable,
                    "details": garcon_cases::markers::undefined(),
                },
            }))
        }
    }
}

fn required_text<'a>(function: &str, arg: Option<&'a Value>) -> Result<&'a str, CaseError> {
    text(function, arg)?.ok_or_else(|| CaseError::undeliverable("expected a string"))
}

fn dispatch(function: &str, args: &[Value]) -> Result<Value, CaseError> {
    let string = || required_text(function, args.first());
    match function {
        "resolveAuthMethod" => result(resolve_auth_method(
            text(function, args.first())?,
            args.get(1)
                .and_then(Value::as_bool)
                .ok_or_else(|| CaseError::undeliverable("expected a boolean"))?,
        )),
        "antigravityPrompt" => {
            let request = unknown(function, args.first())?;
            let command = request
                .get("command")
                .and_then(Value::as_str)
                .ok_or_else(|| CaseError::undeliverable("expected a command"))?;
            let images = request
                .get("images")
                .map(|images| serde_json::from_value(images.clone()))
                .transpose()
                .map_err(undeliverable)?
                .unwrap_or_else(Vec::new);
            result(antigravity_prompt(command, &images))
        }
        "antigravityModeForPermissionMode" => wire(antigravity_mode_for_permission_mode(
            serde_json::from_value::<PermissionMode>(Value::from(string()?))
                .map_err(undeliverable)?,
        )),
        "parseAntigravityModels" => wire(parse_antigravity_models(string()?)),
        "validateAntigravityLoginCode" => wire(validate_antigravity_login_code(string()?)),
        "antigravityCliFailure" => {
            let supplied = unknown(function, args.first())?;
            wire(antigravity_cli_failure(&AntigravityCliResult {
                stdout: required_text(function, supplied.get("stdout"))?.into(),
                stderr: required_text(function, supplied.get("stderr"))?.into(),
                exit_code: supplied
                    .get("exitCode")
                    .and_then(Value::as_i64)
                    .map(i32::try_from)
                    .transpose()
                    .map_err(undeliverable)?,
            }))
        }
        _ => Err(CaseError::unhandled(function)),
    }
}

#[test]
fn recorded_antigravity_config_models_auth_and_prompt_cases_match() {
    replay(
        concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/cases/config-models-auth"
        ),
        dispatch,
    );
}

#[test]
fn prefers_an_explicit_auth_method_then_an_api_key_then_google_sign_in() {
    assert_eq!(
        resolve_auth_method(Some("oauth-personal"), true).unwrap(),
        "oauth-personal"
    );
    assert_eq!(
        resolve_auth_method(Some("agent-platform"), true).unwrap(),
        "agent-platform"
    );
    assert_eq!(resolve_auth_method(None, true).unwrap(), "gemini-api-key");
    assert_eq!(resolve_auth_method(None, false).unwrap(), "oauth-personal");
    assert!(
        resolve_auth_method(Some("password"), false)
            .unwrap_err()
            .to_string()
            .contains("GARCON_ANTIGRAVITY_AUTH_METHOD must be one of")
    );
    let obsolete = resolve_auth_method(Some("oauth-business"), true).unwrap_err();
    assert!(
        obsolete
            .to_string()
            .contains("oauth-business is no longer supported; use oauth-personal")
    );
}

#[test]
fn reads_tab_separated_ids_and_labels_and_ignores_status_lines() {
    let models = parse_antigravity_models(concat!(
        "Fetching available models...\n",
        "gemini-test-pro-high\tGemini Test Pro (High)\n",
        "gemini-test-pro-low\tGemini Test Pro (Low)\n",
        "gemini-test-pro-low\tDuplicate\n",
        "gemini-test-flash-xhigh\tGemini Test Flash (XHigh)\n",
        "gemini-test-orchestrator-neon\tOrchestrator (Neon)\n"
    ));
    assert_eq!(
        models
            .iter()
            .map(|m| (m.value.as_str(), m.label.as_str()))
            .collect::<Vec<_>>(),
        [
            ("gemini-test-pro", "Gemini Test Pro"),
            ("gemini-test-flash", "Gemini Test Flash"),
            ("gemini-test-orchestrator-neon", "Orchestrator (Neon)"),
        ]
    );
}

#[test]
fn accepts_a_bare_code_or_the_final_callback_url() {
    assert_eq!(validate_antigravity_login_code("4/synthetic-code"), None);
    assert_eq!(
        validate_antigravity_login_code("https://antigravity.google/oauth-callback?code=synthetic"),
        None
    );
    assert!(validate_antigravity_login_code("two words").is_some());
}

#[cfg(unix)]
mod environment {
    use std::{env, os::unix::fs::symlink, process::Command, rc::Rc};

    use garcon_agent_antigravity::{
        auth::antigravity_login_environment,
        config::{AntigravityConfig, child_environment},
    };
    use garcon_test_doubles::TestEnvironment;

    fn config(binary: Option<&str>, method: Option<&str>) -> AntigravityConfig {
        let mut variables = vec![("GEMINI_API_KEY", "configured-key")];
        if let Some(binary) = binary {
            variables.push(("GARCON_ANTIGRAVITY_BINARY", binary));
        }
        if let Some(method) = method {
            variables.push(("GARCON_ANTIGRAVITY_AUTH_METHOD", method));
        }
        AntigravityConfig::new(Rc::new(TestEnvironment::new(variables)))
    }

    fn with_executor_env(test: &str) -> bool {
        if env::var_os("GARCON_TEST_AGY_ENV_CHILD").is_some() {
            return true;
        }
        let root = tempfile::tempdir().unwrap();
        let executable = env::current_exe().unwrap();
        let result = Command::new(&executable)
            .args(["--exact", test, "--nocapture"])
            .current_dir(root.path())
            .env("GARCON_TEST_AGY_ENV_CHILD", &executable)
            .env("PATH", root.path())
            .env("DISPLAY", ":0")
            .env("WAYLAND_DISPLAY", "wayland-0")
            .env("GEMINI_API_KEY", "ambient-key")
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}{}",
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr)
        );
        assert!(String::from_utf8_lossy(&result.stdout).contains("1 passed"));
        false
    }

    #[test]
    fn resolves_relative_overrides_and_the_current_path_against_the_executor_not_the_chat_project()
    {
        if !with_executor_env(
            "config_models_auth::environment::resolves_relative_overrides_and_the_current_path_against_the_executor_not_the_chat_project",
        ) {
            return;
        }
        let configured = config(Some("./agy"), None);
        assert!(
            configured
                .binary()
                .unwrap_err()
                .to_string()
                .contains("Install agy")
        );
        let directory = env::current_dir().unwrap();
        let expected = directory.join("agy");
        symlink(env::var_os("GARCON_TEST_AGY_ENV_CHILD").unwrap(), &expected).unwrap();
        assert_eq!(configured.binary().unwrap(), expected.to_str().unwrap());
        assert_eq!(configured.auth_method().unwrap(), "gemini-api-key");
        assert_eq!(
            config(None, None).binary().unwrap(),
            expected.to_str().unwrap()
        );
    }

    #[test]
    fn removes_display_variables_so_the_cli_prints_its_sign_in_link() {
        if !with_executor_env(
            "config_models_auth::environment::removes_display_variables_so_the_cli_prints_its_sign_in_link",
        ) {
            return;
        }
        let config = config(None, Some("gemini-api-key"));
        let normal = child_environment(&config, &Default::default()).unwrap();
        assert_eq!(normal["DISPLAY"].as_deref(), Some(":0"));
        assert_eq!(normal["WAYLAND_DISPLAY"].as_deref(), Some("wayland-0"));
        let login = antigravity_login_environment(&config).unwrap();
        assert!(!login.contains_key(std::ffi::OsStr::new("DISPLAY")));
        assert!(!login.contains_key(std::ffi::OsStr::new("WAYLAND_DISPLAY")));
        assert_eq!(
            login[std::ffi::OsStr::new("AGY_CLI_DISABLE_AUTO_UPDATE")],
            "true"
        );
        assert_eq!(
            login[std::ffi::OsStr::new("GEMINI_API_KEY")],
            "configured-key"
        );
    }

    #[test]
    fn gives_agy_a_gemini_key_only_under_the_api_key_method() {
        if !with_executor_env(
            "config_models_auth::environment::gives_agy_a_gemini_key_only_under_the_api_key_method",
        ) {
            return;
        }
        let api =
            child_environment(&config(None, Some("gemini-api-key")), &Default::default()).unwrap();
        assert_eq!(api["GEMINI_API_KEY"].as_deref(), Some("configured-key"));
        let personal =
            child_environment(&config(None, Some("oauth-personal")), &Default::default()).unwrap();
        assert!(!personal.contains_key("GEMINI_API_KEY"));
        let platform =
            child_environment(&config(None, Some("agent-platform")), &Default::default()).unwrap();
        assert!(!platform.contains_key("GEMINI_API_KEY"));
        let obsolete =
            child_environment(&config(None, Some("oauth-business")), &Default::default())
                .unwrap_err();
        assert!(
            obsolete
                .to_string()
                .contains("oauth-business is no longer supported; use oauth-personal")
        );
    }
}
