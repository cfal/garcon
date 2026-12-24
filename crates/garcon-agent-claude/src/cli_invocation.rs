use std::{ffi::OsString, path::PathBuf, rc::Rc};

use garcon_agents_common::execution::permission_modes::provider_startup_permission_mode;
use garcon_agents_common::shared::single_query_control::{
    SingleQueryControlOptions, with_single_query_control,
};
use garcon_base::log::AgentLogger;
use garcon_interface::{abort_signal::AbortSignal, resources::ExecutorResult};
use indexmap::IndexMap;
use serde_json::Value;

use crate::{
    cli_version::ClaudeCliVersionProbe,
    single_query_process::{ClaudeSingleQueryProcessOptions, run_claude_single_query_process},
};
use garcon_contract::chat_modes::{PermissionMode, ThinkingMode};
use garcon_interface::errors::AgentIntegrationError;

use crate::{model_context::resolve_claude_model, native_fork::ClaudeNativeForkPlan};

#[derive(Default)]
pub(crate) struct ClaudeCliArgOptions<'a> {
    pub model: Option<&'a str>,
    pub permission_mode: Option<PermissionMode>,
    pub thinking_mode: Option<ThinkingMode>,
    pub prompt: Option<&'a str>,
    pub session_id: Option<&'a str>,
    pub resume_session_id: Option<&'a str>,
    pub native_fork: Option<&'a ClaudeNativeForkPlan>,
    pub stream_json: bool,
}

pub(crate) fn build_claude_cli_args(
    options: ClaudeCliArgOptions<'_>,
) -> Result<Vec<String>, AgentIntegrationError> {
    let mut args = if options.stream_json {
        [
            "--print",
            "--output-format",
            "stream-json",
            "--input-format",
            "stream-json",
            "--replay-user-messages",
            "--verbose",
        ]
        .map(str::to_owned)
        .to_vec()
    } else {
        ["--print", "--no-session-persistence"]
            .map(str::to_owned)
            .to_vec()
    };
    if let Some(model) = options.model.filter(|model| !model.is_empty()) {
        let resolved = resolve_claude_model(model)?;
        args.extend(["--model".to_owned(), resolved.model]);
        if let Some(window) = resolved.auto_compact_window {
            args.extend(["--autocompact".to_owned(), format!("{}k", window / 1000)]);
        }
    }
    let mode = provider_startup_permission_mode(options.permission_mode);
    if mode == PermissionMode::BypassPermissions {
        args.push("--dangerously-skip-permissions".to_owned());
    } else {
        args.extend(["--permission-mode", mode.as_str()].map(str::to_owned));
    }
    if options.stream_json {
        args.extend(["--permission-prompt-tool", "stdio"].map(str::to_owned));
    }
    if let Some(effort) = options
        .thinking_mode
        .filter(|value| *value != ThinkingMode::None)
    {
        args.extend(["--effort", effort.as_str()].map(str::to_owned));
    }
    if options.stream_json {
        if let Some(fork) = options.native_fork {
            if options.resume_session_id.is_some()
                || Some(fork.target_session_id.as_str()) != options.session_id
            {
                return Err(AgentIntegrationError::new(
                    garcon_interface::errors::AgentIntegrationErrorCode::INVALID_SETTINGS,
                    "Claude native fork plan does not match the initial start",
                    false,
                    None,
                ));
            }
            args.push(format!("--resume={}", fork.source_session_id));
            args.push("--fork-session".to_owned());
            args.push(format!("--resume-session-at={}", fork.checkpoint_entry_id));
            if let Some(id) = options.session_id.filter(|id| !id.is_empty()) {
                args.push(format!("--session-id={id}"));
            }
        } else if let Some(id) = options.resume_session_id.filter(|id| !id.is_empty()) {
            args.push(format!("--resume={id}"));
        } else if let Some(id) = options.session_id.filter(|id| !id.is_empty()) {
            args.push(format!("--session-id={id}"));
        }
    }
    args.extend(["-p", options.prompt.unwrap_or_default()].map(str::to_owned));
    Ok(args)
}

#[derive(Default)]
pub(crate) struct ClaudeSingleQueryOptions<'a> {
    pub proxy: crate::execution::ClaudeLaunchProxy,
    pub model: Option<String>,
    pub cwd: Option<PathBuf>,
    pub permission_mode: Option<PermissionMode>,
    pub thinking_mode: Option<ThinkingMode>,
    pub env_overrides: IndexMap<OsString, OsString>,
    pub timeout_ms: Option<&'a Value>,
    pub signal: Option<AbortSignal>,
}

pub(crate) async fn run_single_query(
    prompt: String,
    options: ClaudeSingleQueryOptions<'_>,
    executable: Rc<dyn Fn() -> ExecutorResult<OsString>>,
    logger: Rc<dyn AgentLogger>,
    version_probe: Rc<ClaudeCliVersionProbe>,
) -> ExecutorResult<String> {
    with_single_query_control(
        SingleQueryControlOptions {
            signal: options.signal,
            timeout_ms: options.timeout_ms,
        },
        |signal| async move {
            let binary = executable()?;
            version_probe.assert_compatible(&binary).await?;
            let args = build_claude_cli_args(ClaudeCliArgOptions {
                model: options.model.as_deref(),
                permission_mode: options.permission_mode,
                thinking_mode: options.thinking_mode,
                prompt: Some(&prompt),
                ..Default::default()
            })?;
            let cwd = match options.cwd.filter(|path| !path.as_os_str().is_empty()) {
                Some(path) => path,
                None => std::env::current_dir()?,
            };
            let proxy = options.proxy.resolve(signal.token()).await?;
            let _cancel_on_drop = signal.token().clone().drop_guard();
            tokio::task::spawn_local(async move {
                run_claude_single_query_process(ClaudeSingleQueryProcessOptions {
                    proxy,
                    binary,
                    args: args.into_iter().map(OsString::from).collect(),
                    model: options.model.as_deref(),
                    cwd,
                    env_overrides: options.env_overrides,
                    signal: signal.token(),
                    logger: logger.as_ref(),
                })
                .await
            })
            .await?
        },
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use garcon_cases::{CaseError, replay, unknown};
    use garcon_contract::chat_modes::{coerce_thinking_mode, is_permission_mode};
    use serde_json::json;

    fn flag_value<'a>(args: &'a [String], flag: &str) -> Option<&'a str> {
        args.windows(2)
            .find(|pair| pair[0] == flag)
            .map(|pair| pair[1].as_str())
    }

    #[test]
    fn pins_default_permission_mode_instead_of_inheriting_claude_auto_mode() {
        for mode in [
            None,
            Some(PermissionMode::Default),
            Some(PermissionMode::ManualBypass),
        ] {
            let args = build_claude_cli_args(ClaudeCliArgOptions {
                permission_mode: mode,
                stream_json: true,
                ..Default::default()
            })
            .unwrap();
            assert_eq!(flag_value(&args, "--permission-mode"), Some("default"));
            assert!(
                !args
                    .iter()
                    .any(|arg| arg == "--dangerously-skip-permissions")
            );
        }
    }

    #[test]
    fn forwards_explicit_canonical_effort_exactly_and_omits_default() {
        for (effort, expected) in [
            (ThinkingMode::Low, Some("low")),
            (ThinkingMode::Medium, Some("medium")),
            (ThinkingMode::High, Some("high")),
            (ThinkingMode::Xhigh, Some("xhigh")),
            (ThinkingMode::Max, Some("max")),
            (ThinkingMode::Ultra, Some("ultra")),
            (ThinkingMode::None, None),
        ] {
            let args = build_claude_cli_args(ClaudeCliArgOptions {
                thinking_mode: Some(effort),
                prompt: Some("hi"),
                ..Default::default()
            })
            .unwrap();
            assert_eq!(flag_value(&args, "--effort"), expected);
        }
    }

    #[test]
    fn does_not_forward_the_removed_claude_thinking_flag() {
        for thinking in [ThinkingMode::None, ThinkingMode::Low, ThinkingMode::High] {
            let args = build_claude_cli_args(ClaudeCliArgOptions {
                thinking_mode: Some(thinking),
                prompt: Some("hi"),
                ..Default::default()
            })
            .unwrap();
            assert!(!args.iter().any(|arg| matches!(
                arg.as_str(),
                "--thinking" | "adaptive" | "enabled" | "disabled"
            )));
        }
    }

    #[test]
    fn includes_stream_json_session_flags_and_effort_for_sessions() {
        let args = build_claude_cli_args(ClaudeCliArgOptions {
            model: Some("sonnet"),
            permission_mode: Some(PermissionMode::AcceptEdits),
            thinking_mode: Some(ThinkingMode::Medium),
            session_id: Some("session-1"),
            stream_json: true,
            prompt: Some(""),
            ..Default::default()
        })
        .unwrap();
        assert_eq!(
            args,
            [
                "--print",
                "--output-format",
                "stream-json",
                "--input-format",
                "stream-json",
                "--replay-user-messages",
                "--verbose",
                "--model",
                "sonnet",
                "--permission-mode",
                "acceptEdits",
                "--permission-prompt-tool",
                "stdio",
                "--effort",
                "medium",
                "--session-id=session-1",
                "-p",
                "",
            ]
        );
    }

    #[test]
    fn native_fork_flags_apply_only_to_the_initial_child_launch() {
        let source = "11111111-1111-4111-8111-111111111111";
        let target = "22222222-2222-4222-8222-222222222222";
        let checkpoint = "33333333-3333-4333-8333-333333333333";
        let fork = ClaudeNativeForkPlan {
            target_chat_id: "target-chat".into(),
            source_session_id: source.into(),
            target_session_id: target.into(),
            checkpoint_entry_id: checkpoint.into(),
            model_endpoint_id: None,
            native_seed_receipt: None,
        };
        let args = build_claude_cli_args(ClaudeCliArgOptions {
            session_id: Some(target),
            native_fork: Some(&fork),
            stream_json: true,
            prompt: Some("first child prompt"),
            ..Default::default()
        })
        .unwrap();
        assert_eq!(
            &args[args.len() - 6..],
            &[
                format!("--resume={source}"),
                "--fork-session".to_owned(),
                format!("--resume-session-at={checkpoint}"),
                format!("--session-id={target}"),
                "-p".to_owned(),
                "first child prompt".to_owned(),
            ]
        );
        let resume = build_claude_cli_args(ClaudeCliArgOptions {
            resume_session_id: Some(target),
            stream_json: true,
            prompt: Some("next child prompt"),
            ..Default::default()
        })
        .unwrap();
        assert!(resume.contains(&format!("--resume={target}")));
        assert!(!resume.iter().any(|argument| {
            argument == "--fork-session"
                || argument == &format!("--resume={source}")
                || argument == &format!("--resume-session-at={checkpoint}")
                || argument == &format!("--session-id={target}")
        }));
    }

    #[test]
    fn recorded_cli_arguments_match() {
        replay(
            concat!(env!("CARGO_MANIFEST_DIR"), "/tests/cases/cli-invocation"),
            |function, args| {
                if function != "buildClaudeCLIArgs" {
                    return Err(CaseError::unhandled(function));
                }
                let options = unknown(function, args.first())?;
                match build_claude_cli_args(ClaudeCliArgOptions {
                    model: options["model"].as_str(),
                    permission_mode: is_permission_mode(&options["permissionMode"]),
                    thinking_mode: coerce_thinking_mode(&options["thinkingMode"]),
                    prompt: options["prompt"].as_str(),
                    session_id: options["sessionId"].as_str(),
                    resume_session_id: options["resumeSessionId"].as_str(),
                    native_fork: None,
                    stream_json: options["streamJson"].as_bool().unwrap_or_default(),
                }) {
                    Ok(args) => Ok(json!(args)),
                    Err(error) => Ok(
                        json!({ "$": "error", "name": "AgentIntegrationError", "message": error.message,
                    "properties": { "code": error.code.as_str(), "retryable": error.retryable } }),
                    ),
                }
            },
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn single_query_matches_the_original_binary_arguments_environment_and_output() {
        use garcon_agents_common::execution::provider_proxy::PROXY_ENV_VARS;
        use garcon_cases::fixtures::write_executable;
        use garcon_test_doubles::conformance_host;
        use tokio::task::LocalSet;

        LocalSet::new().run_until(async {
            let root = tempfile::tempdir().unwrap();
            let executable = root.path().join("fake-claude-query");
            write_executable(&executable, r#"#!/bin/sh
if [ "$1" = --version ]; then
  printf '%s\n' '2.1.238 (Claude Code)'
  exit 0
fi
[ "$GARCON_SYNTHETIC_QUERY" = expected ] || exit 2
[ -z "${HTTP_PROXY+x}${http_proxy+x}${HTTPS_PROXY+x}${https_proxy+x}${ALL_PROXY+x}${all_proxy+x}${NO_PROXY+x}${no_proxy+x}" ] || exit 4
[ "$*" = '--print --no-session-persistence --model haiku --permission-mode default --effort high -p synthetic prompt' ] || exit 3
printf ' synthetic answer \n'
"#, 0o700).unwrap();
            let host = conformance_host("claude", root.path()).unwrap();
            let actual = run_single_query(
                "synthetic prompt".into(),
                ClaudeSingleQueryOptions {
                    proxy: crate::execution::ClaudeLaunchProxy {
                        native: host.proxy,
                        profile: Some(garcon_contract::provider_proxy::ProviderProxyPolicy::Direct),
                    },
                    model: Some("haiku".into()),
                    cwd: Some(root.path().to_owned()),
                    thinking_mode: Some(ThinkingMode::High),
                    env_overrides: PROXY_ENV_VARS
                        .into_iter()
                        .chain(["GARCON_SYNTHETIC_QUERY"])
                        .map(|name| (name.into(), "expected".into()))
                        .collect(),
                    timeout_ms: Some(&json!(3_000)),
                    ..Default::default()
                },
                Rc::new({
                    let executable = executable.clone();
                    move || Ok(executable.clone().into_os_string())
                }),
                host.logger,
                Rc::new(ClaudeCliVersionProbe::default()),
            ).await.unwrap();
            assert_eq!(actual, " synthetic answer \n");
        }).await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn uses_the_same_argument_and_environment_policy_for_a_one_shot_query() {
        use garcon_cases::fixtures::write_executable;
        use garcon_test_doubles::conformance_host;
        use tokio::task::LocalSet;

        LocalSet::new().run_until(async {
            let root = tempfile::tempdir().unwrap();
            let executable = root.path().join("fake-claude-query");
            write_executable(&executable, r#"#!/bin/sh
if [ "$1" = --version ]; then
  printf '%s\n' '2.1.238 (Claude Code)'
  exit 0
fi
[ "${CLAUDE_CODE_AUTO_COMPACT_WINDOW+present}" != present ] || exit 2
[ "$*" = '--print --no-session-persistence --model custom[1m] --autocompact 922k --permission-mode default -p Synthetic prompt' ] || exit 3
printf '%s' 'one-shot reply'
"#, 0o700).unwrap();
            let host = conformance_host("claude", root.path()).unwrap();
            let options = ClaudeSingleQueryOptions {
                model: Some("custom[922k]".into()),
                env_overrides: IndexMap::from([("CLAUDE_CODE_AUTO_COMPACT_WINDOW".into(), "600000".into())]),
                timeout_ms: Some(&json!(3_000)),
                ..Default::default()
            };
            let actual = run_single_query(
                "Synthetic prompt".into(),
                options,
                Rc::new(move || Ok(executable.clone().into_os_string())),
                host.logger,
                Rc::new(ClaudeCliVersionProbe::default()),
            ).await.unwrap();
            assert_eq!(actual, "one-shot reply");
        }).await;
    }
}
