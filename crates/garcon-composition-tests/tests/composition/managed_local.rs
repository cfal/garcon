use std::{
    collections::BTreeMap,
    path::Path,
    process::{ExitStatus, Stdio},
    rc::Rc,
    time::Duration,
};

use garcon_base::executor_connection_url::create_executor_secret;
use garcon_contract::executors::LOCAL_EXECUTOR_ID;
use garcon_controller::{
    config::{ConfigEnvironment, ServerConfig, parse_server_config},
    server::Controller,
};
use garcon_link::{
    link_handshake::LinkRole,
    websocket_link::{WebSocketLink, WebSocketLinkOptions},
};
use garcon_remote_client::executor_manager::ExecutorManager;
use tokio::{
    io::AsyncWriteExt,
    process::{Child, ChildStdin, Command},
    sync::Notify,
    time::timeout,
};

pub(crate) const EXECUTOR: &str = env!("CARGO_BIN_EXE_garcon-composition-executor");
#[cfg(unix)]
pub(crate) const CONTROLLER: &str = env!("CARGO_BIN_EXE_garcon-composition-controller");

const READY: Duration = Duration::from_secs(30);

pub(crate) fn config(root: &Path) -> ServerConfig {
    parse_server_config(
        &[
            "--port=0".into(),
            "--bind-address=127.0.0.1".into(),
            format!("--config-dir={}", root.join("config").display()),
            format!("--workspace-dir={}", root.join("workspace").display()),
            format!("--project-base-dir={}", root.display()),
            format!("--executor-binary={EXECUTOR}"),
        ],
        &ConfigEnvironment {
            variables: &BTreeMap::new(),
            server_root: root.to_str().unwrap(),
            process_home: root.to_str().unwrap(),
        },
    )
    .unwrap()
}

pub(crate) async fn start_controller(config: ServerConfig) -> Controller {
    assert!(config.local_executor_enabled);
    Controller::start(config).await.unwrap()
}

#[cfg(unix)]
pub(crate) fn executor_with_environment(
    directory: &Path,
    environment: &[(std::ffi::OsString, std::ffi::OsString)],
) -> std::path::PathBuf {
    use std::os::unix::ffi::OsStrExt;

    let quote = |value: &[u8]| {
        let value = String::from_utf8(value.to_vec()).unwrap();
        format!("'{}'", value.replace('\'', r"'\''"))
    };
    let assignments: Vec<_> = environment
        .iter()
        .map(|(key, value)| {
            let mut assignment = key.as_bytes().to_vec();
            assignment.push(b'=');
            assignment.extend_from_slice(value.as_bytes());
            quote(&assignment)
        })
        .collect();
    let program = directory.join("managed-local-executor");
    garcon_cases::fixtures::write_executable(
        &program,
        format!(
            "#!/bin/sh\nexec /usr/bin/env -i {} {} \"$@\"\n",
            assignments.join(" "),
            quote(EXECUTOR.as_bytes()),
        ),
        0o700,
    )
    .unwrap();
    program
}

pub(crate) struct ManagedLocalWorker {
    child: Child,
    stdin: Option<ChildStdin>,
}

pub(crate) async fn bind_link() -> (Rc<WebSocketLink>, String, String) {
    let secret = create_executor_secret().unwrap();
    let mut options = WebSocketLinkOptions::new(LinkRole::Controller, secret.clone());
    options.executor_id = Some(LOCAL_EXECUTOR_ID.into());
    options.no_tls = true;
    let link = WebSocketLink::new(options).unwrap();
    let url = link.listen(0, "127.0.0.1", None).await.unwrap();
    (link, url, secret)
}

impl ManagedLocalWorker {
    pub(crate) async fn launch(
        program: &Path,
        root: &Path,
        (url, secret): (&str, &str),
        manager: &ExecutorManager,
    ) -> Self {
        let config = root.join("config");
        std::fs::create_dir_all(&config).unwrap();
        let mut child = Command::new(program)
            .arg("--managed-local")
            .arg("--config-dir")
            .arg(&config)
            .arg("--workspace-dir")
            .arg(root)
            .arg("--project-base-dir")
            .arg(root)
            .args(["--user-shell", "/bin/sh"])
            .stdin(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let mut stdin = child.stdin.take().unwrap();
        let line = format!("{}\n", serde_json::json!({ "url": url, "secret": secret }));
        stdin.write_all(line.as_bytes()).await.unwrap();
        stdin.flush().await.unwrap();
        let mut worker = Self {
            child,
            stdin: Some(stdin),
        };
        let changed = Rc::new(Notify::new());
        let _changes = manager.on_changed(Rc::new({
            let changed = changed.clone();
            move || changed.notify_one()
        }));
        let ready = async {
            while !manager.is_ready(LOCAL_EXECUTOR_ID) {
                changed.notified().await;
            }
        };
        tokio::select! {
            () = ready => {}
            status = worker.child.wait() => panic!("the managed Local worker exited before it was ready: {status:?}"),
            () = tokio::time::sleep(READY) => panic!("the managed Local worker was not ready within {READY:?}"),
        }
        worker
    }

    pub(crate) async fn stop(mut self) -> ExitStatus {
        drop(self.stdin.take());
        timeout(READY, self.child.wait())
            .await
            .expect("the managed Local worker stops at end of input")
            .unwrap()
    }
}
