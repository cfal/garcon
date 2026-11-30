use std::{cell::Cell, ffi::OsStr, fs, os::unix::fs::symlink, rc::Rc, time::Duration};

use futures::FutureExt;
use garcon_agent_codex::app_server::{
    cli::resolve_codex_cli,
    client::{
        CodexAppServerClient, CodexAppServerClientOptions, CodexAppServerEvent,
        CodexAppServerRpcError,
    },
};
use serde_json::{Value, json};
use tokio::task::LocalSet;

#[path = "../support/pinned_codex.rs"]
mod pinned_codex;

fn options(home: &str) -> CodexAppServerClientOptions {
    let mut options = CodexAppServerClientOptions::new(Rc::new(|env| {
        let command = resolve_codex_cli(env.get("GARCON_CODEX_CLI").map(String::as_str));
        async move { command }.boxed_local()
    }));
    options.env.insert("HOME".into(), home.into());
    options.env.insert("CODEX_HOME".into(), home.into());
    options
}

#[tokio::test]
async fn connects_and_handles_a_history_request_after_codex_is_installed_on_the_service_path() {
    LocalSet::new()
        .run_until(async {
            let work = tempfile::tempdir().unwrap();
            let home = work.path().canonicalize().unwrap();
            let bin = home.join("bin");
            fs::create_dir(&bin).unwrap();
            let node = std::env::split_paths(&std::env::var_os("PATH").unwrap())
                .map(|path| path.join("node"))
                .find(|path| path.is_file())
                .expect("the pinned Codex CLI requires Node");
            symlink(node.canonicalize().unwrap(), bin.join("node")).unwrap();
            fs::write(home.join("config.toml"), "[features]\nplugins = false\n").unwrap();
            let mut options = options(home.to_str().unwrap());
            options
                .env
                .insert("PATH".into(), bin.to_str().unwrap().into());
            options.shutdown_grace = Duration::from_millis(100);
            let client = CodexAppServerClient::new(options);
            let missing = client.connect().await;
            symlink(pinned_codex::binary(), bin.join("codex")).unwrap();
            let thread = "00000000-0000-0000-0000-000000000000";
            let exercise =
                async {
                    let initialized = client.connect().await?;
                    let result = client.list_thread_turns(&json!({
                    "threadId": thread, "limit": 1, "sortDirection": "asc", "itemsView": "full"
                })).await;
                    Ok::<_, Box<dyn std::error::Error>>((initialized, result))
                };
            let outcome = tokio::time::timeout(Duration::from_secs(10), exercise).await;
            client.shutdown().await.unwrap();
            let (initialized, result) = outcome.unwrap().unwrap();
            let missing = missing.unwrap_err();
            assert_eq!(
                garcon_base::errors::diagnostic_error_code(garcon_base::errors::ErrorInput::Error(
                    missing.as_ref()
                ),),
                "ENOENT",
                "{missing:?}"
            );
            assert_eq!(initialized["codexHome"], home.to_str().unwrap());
            let package: Value = garcon_js::json::from_str(include_str!(
                "../../../../integration-tests/package.json"
            ))
            .unwrap();
            let version = package["devDependencies"]["@openai/codex"]
                .as_str()
                .unwrap();
            let user_agent = initialized["userAgent"].as_str().unwrap();
            assert!(
                user_agent
                    .split(' ')
                    .next()
                    .unwrap()
                    .ends_with(&format!("/{version}"))
            );

            let failure = result.unwrap_err();
            let rpc = failure.downcast_ref::<CodexAppServerRpcError>().unwrap();
            assert_eq!(rpc.code.0, -32600.0);
            assert!(rpc.message.contains(thread));
        })
        .await;
}

#[tokio::test]
async fn waits_for_the_native_app_server_to_exit_after_terminating_slow_cleanup() {
    LocalSet::new()
        .run_until(async {
            let work = tempfile::tempdir().unwrap();
            let home = work.path().to_str().unwrap();
            let hook = work.path().join("session-end.sh");
            let started = work.path().join("hook-started");
            garcon_cases::fixtures::write_executable(
                &hook,
                format!(
                    "#!/bin/sh\nprintf started > {}\nsleep 8\n",
                    serde_json::to_string(&started).unwrap(),
                ),
                0o700,
            )
            .unwrap();
            let config = format!(
                r#"model = "mock-model"
model_provider = "mock"
[model_providers.mock]
name = "mock"
base_url = "http://127.0.0.1:9/v1"
wire_api = "responses"
[features]
hooks = true
plugins = false
[[hooks.SessionEnd]]
matcher = "other"
[[hooks.SessionEnd.hooks]]
type = "command"
command = {}
timeout = 15
"#,
                serde_json::to_string(&hook).unwrap(),
            );
            fs::write(work.path().join("config.toml"), config).unwrap();
            let mut options = options(home);
            options.env.insert(
                "GARCON_CODEX_CLI".into(),
                pinned_codex::binary().to_str().unwrap().into(),
            );
            options.env.insert(
                "PATH".into(),
                std::env::var_os("PATH")
                    .as_deref()
                    .and_then(OsStr::to_str)
                    .unwrap()
                    .into(),
            );
            let client = CodexAppServerClient::new(options);
            let exited = Rc::new(Cell::new(false));
            let _subscription = client.on_event(Rc::new({
                let exited = exited.clone();
                move |event| {
                    if matches!(event, CodexAppServerEvent::Exit(_)) {
                        exited.set(true);
                    }
                    Ok(())
                }
            }));
            let result = client
                .request(
                    "thread/start",
                    Some(&json!({
                        "model": "mock-model", "cwd": home, "approvalPolicy": "never",
                        "historyMode": "paginated", "config": {"bypass_hook_trust": true},
                    })),
                    Some(Duration::from_secs(10)),
                )
                .await;
            client.shutdown().await.unwrap();
            result.unwrap();
            assert!(started.is_file());
            assert!(exited.get());
        })
        .await;
}
