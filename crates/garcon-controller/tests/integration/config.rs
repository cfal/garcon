#![cfg(not(windows))]

use std::collections::BTreeMap;
use std::path::Path;
use std::process::Command;

use garcon_cases::{CaseError, replay, round_tripped};
use garcon_controller::config::{
    ConfigEnvironment, ConfigError, HELP_OPTIONS, ServerConfig, help_text, is_help_requested,
    parse_server_config,
};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

fn parse(
    args: &[String],
    variables: &BTreeMap<String, String>,
) -> Result<ServerConfig, ConfigError> {
    let mut variables = variables.clone();
    variables
        .entry("HOME".into())
        .or_insert_with(|| "/fixture/home".into());
    parse_server_config(
        args,
        &ConfigEnvironment {
            variables: &variables,
            server_root: "/fixture/install",
            process_home: "/fixture/process-home",
        },
    )
}

fn owned_args(args: &[&str]) -> Vec<String> {
    args.iter().map(|arg| (*arg).to_owned()).collect()
}

fn configure(args: &[&str], variables: &[(&str, &str)]) -> Result<ServerConfig, ConfigError> {
    let variables = variables
        .iter()
        .map(|(key, value)| ((*key).into(), (*value).into()))
        .collect();
    parse(&owned_args(args), &variables)
}

fn decode<T: DeserializeOwned>(name: &str, argument: Option<&Value>) -> Result<T, CaseError> {
    let json = round_tripped(name, argument)?.ok_or_else(|| CaseError::unhandled(name))?;
    serde_json::from_value(json.into_owned())
        .map_err(|error| CaseError::undeliverable(error.to_string()))
}

fn recorded_error(error: ConfigError) -> CaseError {
    match error {
        ConfigError::Invalid(message) => CaseError::new("Error", message),
        ConfigError::Validation(error) => CaseError::new(error.kind.name(), error.message)
            .with_property("code", error.code.as_str())
            .with_property("status", error.status)
            .with_property("retryable", error.retryable),
    }
}

/// The recorded configuration omits the controller's Local executor launch options.
fn recorded_config(config: &ServerConfig) -> Value {
    json!({
        "configDir": config.config_dir.to_string_lossy(),
        "workspaceDir": config.workspace_dir.to_string_lossy(),
        "workspaceName": config.workspace_name,
        "port": config.port,
        "bindAddress": config.bind_address,
        "publicUrl": config.public_url,
        "basePath": config.base_path,
        "jwtTokenExpiry": config.jwt_token_expiry,
        "projectBasePath": config.project_base_path,
        "homeDirectoryPath": config.home_directory_path.to_string_lossy(),
        "userShell": config.user_shell,
        "maxRequestBodySize": config.max_request_body_size,
        "maxConnections": config.max_connections,
        "maxWsClients": config.max_ws_clients,
        "wsIdleTimeoutSeconds": config.ws_idle_timeout.as_secs(),
        "wsBackpressureLimit": config.ws_backpressure_limit,
        "wsMaxPayloadLength": config.ws_max_payload_length,
        "httpIdleTimeoutSeconds": config.http_idle_timeout.as_secs(),
        "maxSessions": config.max_sessions,
        "authDisabled": config.auth_disabled,
        "trustProxyEnabled": config.trust_proxy_enabled,
        "httpCompressionEnabled": config.http_compression_enabled,
        "webBuildDir": config.web_build_dir.to_string_lossy(),
    })
}

#[test]
fn recorded_configuration_cases_match() {
    const FIXTURE_PROCESS: &str = "GARCON_TEST_CONFIG_FIXTURE_PROCESS";
    if std::env::var_os(FIXTURE_PROCESS).is_none() {
        // The fixture runs at a fixed cwd, but its live HOME must not match
        // the injected process home that the config parser should use.
        let output = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "config::recorded_configuration_cases_match",
                "--nocapture",
            ])
            .current_dir("/")
            .env(FIXTURE_PROCESS, "1")
            .env("HOME", "/fixture/live-home")
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("1 passed"),
            "{stdout}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    }
    let stats = replay(
        concat!(env!("CARGO_MANIFEST_DIR"), "/tests/cases/config"),
        |function, args| {
            if function != "configFor" {
                return Err(CaseError::unhandled(function));
            }
            let arguments: Vec<String> = decode(function, args.first())?;
            let variables: BTreeMap<String, String> = decode(function, args.get(1))?;
            let config = parse(&arguments, &variables).map_err(recorded_error)?;
            Ok(recorded_config(&config))
        },
    );
    assert_eq!(stats.with_wildcards, 0);
    assert_eq!(stats.passed, stats.total);
}

#[test]
fn rejects_the_removed_runtime_origin_flag() {
    for arguments in [
        &["--runtime-origin"][..],
        &["--runtime-origin", "http://127.0.0.1:8080"],
        &["--runtime-origin=http://127.0.0.1:8080"],
    ] {
        let error = configure(arguments, &[]).unwrap_err();
        assert_eq!(
            error.to_string(),
            "--runtime-origin has been removed; the CLI connects to the private local endpoint.",
        );
    }
}

#[test]
fn trusts_forwarded_addresses_with_the_flag_or_the_environment_variable() {
    assert!(!configure(&[], &[]).unwrap().trust_proxy_enabled);
    assert!(
        configure(&["--trust-proxy"], &[])
            .unwrap()
            .trust_proxy_enabled
    );
    assert!(
        configure(&[], &[("GARCON_TRUST_PROXY", "1")])
            .unwrap()
            .trust_proxy_enabled
    );
}

#[test]
fn public_url_flags_override_environment_preserve_base_paths_and_reject_invalid_configuration() {
    let environment = [
        ("GARCON_PUBLIC_URL", "https://public.test/base"),
        ("GARCON_BASE_PATH", "/base"),
    ];
    assert_eq!(
        configure(&[], &environment).unwrap().public_url.as_deref(),
        Some("https://public.test/base/")
    );
    let config = configure(
        &[
            "--public-url",
            "https://override.test/prefix/",
            "--base-path=/prefix/",
        ],
        &environment,
    )
    .unwrap();
    assert_eq!(
        config.public_url.as_deref(),
        Some("https://override.test/prefix/")
    );
    assert_eq!(config.base_path, "/prefix");
    let error =
        configure(&["--public-url", "https://user:secret@host/"], &environment).unwrap_err();
    assert!(error.to_string().contains("no credentials"));
    let error = configure(&["--public-url", ""], &environment).unwrap_err();
    assert!(error.to_string().contains("absolute HTTP(S)"));
}

#[test]
fn normalizes_and_freezes_the_mount_with_cli_precedence_and_aligned_public_urls() {
    let environment = [("GARCON_BASE_PATH", "/tools/garcon/")];
    let config = configure(&[], &environment).unwrap();
    assert_eq!(config.base_path, "/tools/garcon");
    assert!(
        configure(&["--base-path=/"], &environment)
            .unwrap()
            .base_path
            .is_empty()
    );
    assert_eq!(config.base_path, "/tools/garcon");
    let error = configure(
        &["--base-path=/"],
        &[("GARCON_PUBLIC_URL", "https://public.test/other")],
    )
    .unwrap_err();
    assert_eq!(
        error.to_string(),
        "Public URL path must match --base-path / GARCON_BASE_PATH"
    );
    assert!(
        configure(&["--base-path=/bad//path"], &[])
            .unwrap_err()
            .to_string()
            .starts_with("Invalid base path")
    );
    assert_eq!(
        configure(&["--base-path"], &[]).unwrap_err().to_string(),
        "--base-path requires a value. Usage: --base-path <path>"
    );
}

#[test]
fn rejects_duplicate_value_flags_and_conflicting_explicit_workspace_selectors() {
    assert_eq!(
        configure(&["--config-dir", "/first", "--config-dir=/second"], &[])
            .unwrap_err()
            .to_string(),
        "Option may be specified only once: --config-dir"
    );
    assert_eq!(
        configure(
            &["--workspace", "named", "--workspace-dir", "/explicit"],
            &[]
        )
        .unwrap_err()
        .to_string(),
        "Choose only one of --workspace or --workspace-dir."
    );
}

#[test]
fn explicit_workspace_paths_override_inherited_names_and_empty_roots_are_rejected() {
    let environment = [
        ("GARCON_CONFIG_DIR", "/inherited"),
        ("GARCON_WORKSPACE_DIR", "/inherited/workspace"),
        ("GARCON_WORKSPACE", "inherited"),
    ];
    let config = configure(&["--workspace-dir", "/explicit/workspace"], &environment).unwrap();
    assert_eq!(config.workspace_dir, Path::new("/explicit/workspace"));
    assert_eq!(config.workspace_name, None);
    assert_eq!(
        configure(&["--config-dir", ""], &environment)
            .unwrap_err()
            .to_string(),
        "--config-dir must be a non-empty directory path"
    );
}

#[test]
fn preserves_env_and_cli_port_zero_for_os_assigned_binding() {
    assert_eq!(configure(&[], &[("GARCON_PORT", "0")]).unwrap().port, 0);
    assert_eq!(configure(&["--port", "0"], &[]).unwrap().port, 0);
}

#[test]
fn rejects_missing_empty_and_non_integer_port_values() {
    assert_eq!(
        configure(&["--port"], &[]).unwrap_err().to_string(),
        "--port requires a value. Usage: --port <number>"
    );
    assert_eq!(
        configure(&["--port", ""], &[]).unwrap_err().to_string(),
        "Invalid --port value: must be an integer between 0 and 65535."
    );
    assert_eq!(
        configure(&[], &[("GARCON_PORT", "3000.5")])
            .unwrap_err()
            .to_string(),
        "Invalid GARCON_PORT value: 3000.5. Must be an integer between 0 and 65535."
    );
}

#[test]
fn freezes_initialized_config_and_resolves_the_process_home_against_cwd() {
    let mut variables = BTreeMap::from([
        ("HOME".into(), "configured-home".into()),
        ("GARCON_PORT".into(), "9001".into()),
    ]);
    let config = parse(&[], &variables).unwrap();
    variables.insert("GARCON_PORT".into(), "9002".into());
    variables.insert("HOME".into(), "changed-home".into());
    assert_eq!(config.port, 9001);
    let cwd = std::env::current_dir().unwrap();
    assert_eq!(config.home_directory_path, cwd.join("configured-home"));
    assert_eq!(config.project_base_path, "/fixture/process-home");
}

#[test]
fn needs_an_explicit_config_root_when_home_is_missing() {
    let parse = |args: &[&str], variables: &[(&str, &str)], process_home: &str| {
        parse_server_config(
            &owned_args(args),
            &ConfigEnvironment {
                variables: &variables
                    .iter()
                    .map(|(key, value)| ((*key).into(), (*value).into()))
                    .collect(),
                server_root: "/fixture/install",
                process_home,
            },
        )
    };
    let process_home = "/fixture/process-home";
    let unset = parse(&[], &[], process_home).unwrap();
    let empty = parse(&[], &[("HOME", "")], process_home).unwrap();
    assert_eq!(unset, empty);
    assert_eq!(unset.config_dir, Path::new("/fixture/process-home/.garcon"));

    for (variables, home) in [
        (&[][..], ""),
        (&[("HOME", "")][..], ""),
        (&[][..], " \t"),
        (&[("HOME", "")][..], " \t"),
        (
            &[("HOME", " \t"), ("USERPROFILE", "/fixture/profile")][..],
            "/fixture/process-home",
        ),
    ] {
        let error = parse(&[], variables, home).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("set HOME or specify --config-dir")
        );
        let config = parse(&["--config-dir=/fixture/config"], variables, home).unwrap();
        assert_eq!(
            config.workspace_dir,
            Path::new("/fixture/config/workspace-default")
        );
    }
    let config = parse(
        &[
            "--config-dir=/fixture/config",
            "--workspace-dir=/fixture/workspace",
        ],
        &[],
        "",
    )
    .unwrap();
    assert_eq!(config.config_dir, Path::new("/fixture/config"));
    assert_eq!(config.workspace_dir, Path::new("/fixture/workspace"));
    assert_eq!(config.home_directory_path, Path::new("/fixture/config"));
    assert_eq!(config.project_base_path, "/fixture/config");
    let config = parse(&[], &[("GARCON_CONFIG_DIR", "/fixture/config")], "").unwrap();
    assert_eq!(
        config.workspace_dir,
        Path::new("/fixture/config/workspace-default")
    );
}

#[test]
fn rejects_explicitly_blank_project_bases() {
    for blank in ["", " \t"] {
        for result in [
            configure(&["--project-base-dir", blank], &[]),
            configure(&[], &[("GARCON_PROJECT_BASE_DIR", blank)]),
        ] {
            assert!(
                result
                    .unwrap_err()
                    .to_string()
                    .contains("--project-base-dir")
            );
        }
    }
}

#[test]
fn validates_websocket_client_limits_during_initialization() {
    for invalid in ["many", "-1", "NaN"] {
        let error = configure(&[], &[("GARCON_MAX_WS_CLIENTS", invalid)]).unwrap_err();
        assert_eq!(
            error.to_string(),
            format!(
                "Invalid GARCON_MAX_WS_CLIENTS value: {invalid}. Must be a non-negative integer."
            )
        );
    }
    assert_eq!(
        configure(&[], &[("GARCON_MAX_WS_CLIENTS", "0")])
            .unwrap_err()
            .to_string(),
        "Invalid GARCON_MAX_WS_CLIENTS value: must be at least 1."
    );
}

#[test]
fn refuses_unknown_options_by_name_without_echoing_their_values() {
    for (args, name) in [
        (
            &["--rollback-carryover-migration"][..],
            "--rollback-carryover-migration",
        ),
        (&["--port", "0", "--prot=1"][..], "--prot"),
        (
            &["--workspace-dir=/work", "--secret=private-value"][..],
            "--secret",
        ),
    ] {
        let error = configure(args, &[]).unwrap_err().to_string();
        assert_eq!(
            error,
            format!("Unknown option: {name}. Use --help for usage.")
        );
    }
    for args in [
        &["--disable-auth=true", "--trust-proxy=true"][..],
        &[
            "--port=0",
            "--bind-address",
            "127.0.0.1",
            "--without-local-executor",
        ][..],
    ] {
        assert!(configure(args, &[]).is_ok(), "{args:?}");
    }
}

#[test]
fn treats_empty_disable_auth_as_unset_so_the_cli_flag_can_apply() {
    assert!(
        configure(&["--disable-auth"], &[("GARCON_DISABLE_AUTH", "")])
            .unwrap()
            .auth_disabled
    );
}

#[test]
fn starts_the_managed_local_executor_unless_the_flag_or_environment_disables_it() {
    let enabled = |args: &[&str], variables: &[(&str, &str)]| {
        configure(args, variables).map(|config| config.local_executor_enabled)
    };
    assert!(enabled(&[], &[]).unwrap());
    assert!(enabled(&["--with-local-executor"], &[]).unwrap());
    assert!(!enabled(&["--without-local-executor"], &[]).unwrap());
    for value in ["false", "0", "off", "NO"] {
        assert!(!enabled(&[], &[("GARCON_LOCAL_EXECUTOR", value)]).unwrap());
    }
    for value in ["true", "1", "on", "yes", ""] {
        assert!(enabled(&[], &[("GARCON_LOCAL_EXECUTOR", value)]).unwrap());
    }
    assert!(
        enabled(
            &["--with-local-executor"],
            &[("GARCON_LOCAL_EXECUTOR", "false")]
        )
        .unwrap()
    );
    assert!(
        !enabled(
            &["--without-local-executor"],
            &[("GARCON_LOCAL_EXECUTOR", "true")]
        )
        .unwrap()
    );
    assert_eq!(
        enabled(&[], &[("GARCON_LOCAL_EXECUTOR", "sometimes")])
            .unwrap_err()
            .to_string(),
        "Invalid GARCON_LOCAL_EXECUTOR value: sometimes. Must be a boolean-like value."
    );
    for variables in [&[][..], &[("GARCON_LOCAL_EXECUTOR", "true")][..]] {
        assert_eq!(
            enabled(
                &["--with-local-executor", "--without-local-executor"],
                variables
            )
            .unwrap_err()
            .to_string(),
            "Choose only one of --with-local-executor or --without-local-executor."
        );
    }
}

#[test]
fn resolves_an_explicit_executor_binary_with_cli_precedence_and_rejects_blank_paths() {
    let binary = |args: &[&str], variables: &[(&str, &str)]| {
        configure(args, variables).map(|config| config.executor_binary)
    };
    let cwd = std::env::current_dir().unwrap();
    assert_eq!(binary(&[], &[]).unwrap(), None);
    assert_eq!(
        binary(&["--executor-binary", "/opt/garcon/garcon-executor"], &[]).unwrap(),
        Some("/opt/garcon/garcon-executor".into())
    );
    assert_eq!(
        binary(&["--executor-binary=bin/garcon-executor"], &[]).unwrap(),
        Some(cwd.join("bin/garcon-executor"))
    );
    assert_eq!(
        binary(&[], &[("GARCON_EXECUTOR_BINARY", "/env/garcon-executor")]).unwrap(),
        Some("/env/garcon-executor".into())
    );
    assert_eq!(
        binary(
            &["--executor-binary", "/cli/garcon-executor"],
            &[("GARCON_EXECUTOR_BINARY", "/env/garcon-executor")]
        )
        .unwrap(),
        Some("/cli/garcon-executor".into())
    );
    for blank in ["", " "] {
        let flag = format!("--executor-binary={blank}");
        for result in [
            binary(&[flag.as_str()], &[]),
            binary(&[], &[("GARCON_EXECUTOR_BINARY", blank)]),
        ] {
            assert_eq!(
                result.unwrap_err().to_string(),
                "Invalid --executor-binary value: must be a non-empty file path."
            );
        }
    }
    assert_eq!(
        binary(&["--executor-binary"], &[]).unwrap_err().to_string(),
        "--executor-binary requires a value. Usage: --executor-binary <path>"
    );
    // An explicit binary does not re-enable a disabled Local.
    let config = configure(
        &[
            "--without-local-executor",
            "--executor-binary",
            "/opt/garcon-executor",
        ],
        &[],
    )
    .unwrap();
    assert!(!config.local_executor_enabled);
    assert_eq!(
        config.executor_binary.as_deref(),
        Some(Path::new("/opt/garcon-executor"))
    );
}

#[test]
fn http_compression_defaults_to_enabled_and_accepts_false_like_values() {
    assert!(configure(&[], &[]).unwrap().http_compression_enabled);
    assert!(
        !configure(&[], &[("GARCON_HTTP_COMPRESSION", "false")])
            .unwrap()
            .http_compression_enabled
    );
    assert_eq!(
        configure(&[], &[("GARCON_HTTP_COMPRESSION", "maybe")])
            .unwrap_err()
            .to_string(),
        "Invalid GARCON_HTTP_COMPRESSION value: maybe. Must be a boolean-like value."
    );
}

#[test]
fn help_is_only_for_the_controller_and_names_the_native_binaries() {
    assert!(is_help_requested(&owned_args(&["--port", "0", "--help"])));
    assert!(is_help_requested(&owned_args(&["-h"])));
    assert!(!is_help_requested(&owned_args(&["executor", "--help"])));
    assert!(!is_help_requested(&owned_args(&["--help=true"])));
    assert_eq!(
        help_text(),
        format!("Garcon Server\n\nUsage:\n  garcon-controller [options]\n\n{HELP_OPTIONS}")
    );
    let output = Command::new(env!("CARGO_BIN_EXE_garcon-controller"))
        .arg("--help")
        .output()
        .unwrap();
    assert!(output.status.success());
    assert!(output.stderr.is_empty());
    let output = String::from_utf8(output.stdout).unwrap();
    assert_eq!(output.trim_end(), help_text().trim_end());
    assert!(output.contains("  --bind-address <host-or-ip>    Bind hostname/address."));
    for line in [
        "  --with-local-executor          Start the managed Local executor (default).",
        "  --without-local-executor       Start without a Local executor; only remote executors run chats.",
        "  --executor-binary <path>       Local executor binary. Default: garcon-executor beside this binary.",
        "  GARCON_LOCAL_EXECUTOR            Start the managed Local executor. Default: true",
        "  GARCON_EXECUTOR_BINARY           Local executor binary; PATH is never searched.",
    ] {
        assert!(output.contains(line), "{line}");
    }
    assert!(!output.contains("--no-local-executor"));
    assert!(!output.contains("--rollback-carryover-migration"));
    assert!(!output.contains("--runtime-origin"));
}
