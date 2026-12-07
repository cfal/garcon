use std::{ffi::OsStr, io, path::Path, process::Stdio};

use garcon_agents_common::lifecycle::process_control::spawn_with_child_path;
use garcon_agents_common::shared::{
    single_query_control::{SingleQueryControlOptions, with_single_query_control},
    single_query_input::capture_single_query_input_failure,
};
use garcon_agents_common::spawn_failure::spawn_failure_in_async;
use garcon_contract::chat_modes::{PermissionMode, ThinkingMode};
use garcon_interface::abort_signal::AbortSignal;
use garcon_interface::resources::ExecutorResult;
use garcon_js::trim;
use indexmap::IndexMap;
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::{history_profile::check_aborted, runtime_types::CodexProviderConfig};

use super::{
    cli::resolve_codex_cli,
    cli_process::{collect_codex_command, process_environment},
    config_overrides::append_codex_config_args,
    request_builders::{build_codex_env, codex_sandbox_settings},
};

#[derive(Default)]
pub struct CodexSingleQueryOptions {
    pub cwd: Option<String>,
    pub project_path: Option<String>,
    pub model: Option<String>,
    pub permission_mode: Option<PermissionMode>,
    pub thinking_mode: Option<ThinkingMode>,
    pub env_overrides: Option<IndexMap<String, String>>,
    pub codex_config: Option<CodexProviderConfig>,
    pub timeout_ms: Option<Value>,
    pub signal: Option<AbortSignal>,
}

pub async fn run_single_query(
    prompt: String,
    mut options: CodexSingleQueryOptions,
) -> ExecutorResult<String> {
    let timeout_ms = options.timeout_ms.take();
    let control = SingleQueryControlOptions {
        signal: options.signal.take(),
        timeout_ms: timeout_ms.as_ref(),
    };
    with_single_query_control(control, |signal| async move {
        // Cancellation can drop the wait before the temporary files are removed.
        tokio::task::spawn_local(async move {
            run_query_in_directory(prompt, options, signal.token().clone()).await
        })
        .await?
    })
    .await
}

async fn run_query_in_directory(
    prompt: String,
    options: CodexSingleQueryOptions,
    signal: CancellationToken,
) -> ExecutorResult<String> {
    let working_directory = options
        .cwd
        .as_deref()
        .filter(|path| !path.is_empty())
        .or(options
            .project_path
            .as_deref()
            .filter(|path| !path.is_empty()));
    let fallback;
    let working_directory = match working_directory {
        Some(path) => path,
        None => {
            fallback = std::env::current_dir()?;
            &fallback.to_string_lossy()
        }
    };
    let directory = tokio::task::spawn_blocking(|| {
        tempfile::Builder::new()
            .prefix("codex-single-query-")
            .tempdir()
            .map(tempfile::TempDir::keep)
    })
    .await??;
    let output_path = directory.join("last-message.txt");
    let result = async {
        let args = exec_args(working_directory, &output_path, &options)?;
        let (stdout, stderr, exit_code) = run_codex_exec(args, &prompt, &options, &signal).await?;
        check_aborted(&signal)?;
        if exit_code != 0 {
            let details = if stderr.is_empty() { &stdout } else { &stderr };
            return Err(
                format!("Codex exec failed with code {exit_code}: {}", trim(details)).into(),
            );
        }
        let message = tokio::fs::read(&output_path).await.map_or_else(
            |_| stdout,
            |bytes| String::from_utf8_lossy(&bytes).into_owned(),
        );
        Ok(trim(&message).into())
    }
    .await;
    match tokio::fs::remove_dir_all(&directory).await {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error.into()),
        _ => result,
    }
}

fn exec_args(
    working_directory: &str,
    output_path: &Path,
    options: &CodexSingleQueryOptions,
) -> ExecutorResult<Vec<String>> {
    let mut args = vec![
        "exec".into(),
        "--ephemeral".into(),
        "--skip-git-repo-check".into(),
        // Background queries can receive archived transcript text and never need workspace writes.
        "--sandbox".into(),
        "read-only".into(),
        "--cd".into(),
        working_directory.into(),
        "--output-last-message".into(),
        output_path.to_string_lossy().into_owned(),
    ];
    if let Some(model) = options.model.as_ref().filter(|model| !model.is_empty()) {
        args.extend(["--model".into(), model.clone()]);
    }
    let codex_config = options.codex_config.as_ref();
    if let Some(path) = codex_config
        .and_then(|config| config.model_catalog_path.as_ref())
        .filter(|path| !path.is_empty())
    {
        args.extend([
            "--config".into(),
            format!("model_catalog_json={}", serde_json::to_string(path)?),
        ]);
    }
    let overrides = codex_config.map(|config| Value::Object(config.config.clone()));
    append_codex_config_args(&mut args, overrides.as_ref())?;
    if let Some(effort) = options
        .thinking_mode
        .filter(|mode| *mode != ThinkingMode::None)
    {
        args.extend([
            "--config".into(),
            format!("model_reasoning_effort=\"{}\"", effort.as_str()),
        ]);
    }
    let approval =
        codex_sandbox_settings(options.permission_mode.unwrap_or(PermissionMode::Default))
            .approval_policy;
    args.extend([
        "--config".into(),
        format!("approval_policy=\"{}\"", approval.as_str()),
        "--config".into(),
        "service_tier=\"default\"".into(),
        "-".into(),
    ]);
    Ok(args)
}

async fn run_codex_exec(
    args: Vec<String>,
    prompt: &str,
    options: &CodexSingleQueryOptions,
    signal: &CancellationToken,
) -> ExecutorResult<(String, String, i32)> {
    let mut env = process_environment();
    if let Some(overrides) = build_codex_env(
        options.env_overrides.as_ref(),
        options.codex_config.as_ref(),
    ) {
        env.extend(overrides);
    }
    let executable = resolve_codex_cli(env.get("GARCON_CODEX_CLI").map(String::as_str))?;
    check_aborted(signal)?;
    let path = env.get("PATH").map(OsStr::new);
    let mut child = match spawn_with_child_path(&executable.command, path, |command| {
        command
            .args(&args)
            .env_clear()
            .envs(&env)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(cfg!(not(unix)));
    }) {
        Ok(child) => child,
        Err(error) => {
            let diagnostic_path = path.or_else(|| env.get("Path").map(OsStr::new));
            return Err(
                spawn_failure_in_async(&executable.command, diagnostic_path, error)
                    .await
                    .into(),
            );
        }
    };
    let mut stdin = child.stdin.take();
    let write = async {
        let _ = capture_single_query_input_failure(stdin.as_mut(), Some(prompt), "Codex").await;
        drop(stdin);
    };
    tokio::select! {
        biased;
        result = async { tokio::join!(write, collect_codex_command(child)).1 } => Ok(result?),
        () = signal.cancelled() => {
            check_aborted(signal)?;
            Err("Codex single query was cancelled".into())
        }
    }
}
