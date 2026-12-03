//! Process counterparts to integration-tests/tests/server/cli-runtime-startup.test.ts.

use std::{fs, io::ErrorKind, path::Path, process::Output, rc::Rc, time::Duration};

use garcon_base::workspace_lease::WORKSPACE_LOCK_NAME;
use garcon_controller::workspace_lease::acquire_controller_lease;
use garcon_ipc::{Endpoint, RuntimeKind};
use garcon_ledger::{
    contracts::{LedgerNoticeDetail, LedgerRowData, LedgerRowDraft, transcript_view_id},
    store::{InitializeViewInput, TranscriptLedgerStore},
};
use serde_json::json;
use tokio::{net::TcpListener, process::Command, task::LocalSet, time::timeout};

async fn failed_start(root: &Path, port: u16) -> Output {
    let home = root.join("home");
    fs::create_dir_all(home.join("tmp")).unwrap();
    let result = timeout(
        Duration::from_secs(15),
        Command::new(env!("CARGO_BIN_EXE_garcon-controller"))
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap())
            .env("HOME", &home)
            .env("USERPROFILE", &home)
            .env("TMPDIR", home.join("tmp"))
            .arg("--config-dir")
            .arg(root.join("config"))
            .arg("--workspace-dir")
            .arg(root.join("workspace"))
            .arg("--project-base-dir")
            .arg(root)
            .args(["--bind-address", "127.0.0.1", "--port", &port.to_string()])
            .kill_on_drop(true)
            .output(),
    )
    .await
    .expect("controller did not exit after a startup failure")
    .unwrap();
    assert_eq!(
        result.status.code(),
        Some(1),
        "{}\n{}",
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr)
    );
    result
}

fn assert_missing(path: &Path) {
    assert_eq!(
        fs::symlink_metadata(path).unwrap_err().kind(),
        ErrorKind::NotFound
    );
}

#[tokio::test]
async fn startup_preserves_ledgers_if_the_chat_registry_is_missing_or_malformed() {
    for (raw, expected) in [
        (None, "Missing chats.json with existing transcript ledgers"),
        (
            Some("null"),
            "Invalid chats.json: registry must be an object",
        ),
        (Some("[]"), "Invalid chats.json: registry must be an object"),
        (
            Some(r#"{"version":5,"sessions":null}"#),
            "Unsupported chat registry version: 5",
        ),
        (
            Some(r#"{"version":6,"sessions":null}"#),
            "Invalid chats.json: sessions must be an object",
        ),
    ] {
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().join("workspace");
        fs::create_dir(&workspace).unwrap();
        fs::write(
            workspace.join("workspace-version.json"),
            r#"{"version":10}"#,
        )
        .unwrap();
        fs::write(
            workspace.join("api-provider-assignments.json"),
            r#"{"version":1,"revision":0,"assignments":{}}"#,
        )
        .unwrap();
        let registry = workspace.join("chats.json");
        if let Some(raw) = raw {
            fs::write(&registry, raw).unwrap();
        }
        let ledgers = workspace.join("transcript-ledgers");
        let chat = "1783725900000201";
        let ledger =
            TranscriptLedgerStore::new(ledgers.to_str().unwrap(), Default::default()).unwrap();
        ledger
            .initialize_current_view(
                chat,
                InitializeViewInput {
                    view_id: Some(transcript_view_id("synthetic-view").unwrap()),
                    content_start_ordinal: 1,
                    rows: &[LedgerRowDraft {
                        at: "2026-10-02T00:00:00.000Z".into(),
                        provider_meta: None,
                        data: LedgerRowData::Notice {
                            message: "Synthetic history".into(),
                            detail: LedgerNoticeDetail::Other(json!({}).into()),
                        },
                    }],
                },
            )
            .unwrap();
        ledger.close().unwrap();
        let path = ledgers.join(chat).join("ledger.sqlite");
        let before = fs::read(&path).unwrap();
        let output = failed_start(root.path(), 0).await;
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains(expected), "{raw:?}: {stderr}");
        assert_eq!(fs::read(path).unwrap(), before);
        if let Some(raw) = raw {
            assert_eq!(fs::read_to_string(registry).unwrap(), raw);
        } else {
            assert_missing(&registry);
        }
    }
}

#[tokio::test]
async fn controller_ipc_startup_failure_releases_leases_and_ignores_old_descriptor() {
    LocalSet::new()
        .run_until(async {
            for contend_ipc in [false, true] {
                let root = tempfile::tempdir().unwrap();
                let config = root.path().join("config");
                let workspace = root.path().join("workspace");
                let runtime = config.join("runtime.json");
                fs::create_dir(&config).unwrap();
                let endpoint = Endpoint::resolve(&config, RuntimeKind::Controller)
                    .await
                    .unwrap();
                let incumbent = if contend_ipc {
                    Some(endpoint.listen().await.unwrap())
                } else {
                    None
                };
                let occupied = if contend_ipc {
                    None
                } else {
                    Some(TcpListener::bind(("127.0.0.1", 0)).await.unwrap())
                };
                let port = occupied
                    .as_ref()
                    .map_or(0, |socket| socket.local_addr().unwrap().port());
                let predecessor = b"Synthetic predecessor metadata";
                if contend_ipc {
                    fs::create_dir(&runtime).unwrap();
                    fs::write(runtime.join("blocker"), predecessor).unwrap();
                } else {
                    fs::write(&runtime, predecessor).unwrap();
                }
                let output = failed_start(root.path(), port).await;
                assert!(String::from_utf8_lossy(&output.stderr).contains("Failed to start"));
                assert!(
                    !String::from_utf8_lossy(&output.stdout)
                        .contains("Published controller runtime")
                );
                if let Some(mut incumbent) = incumbent {
                    assert_eq!(fs::read(runtime.join("blocker")).unwrap(), predecessor);
                    let (client, server) = timeout(Duration::from_secs(15), async {
                        tokio::join!(
                            endpoint.connect(Some(incumbent.generation())),
                            incumbent.accept()
                        )
                    })
                    .await
                    .unwrap();
                    drop((client.unwrap(), server.unwrap()));
                    incumbent.close().await.unwrap();
                } else {
                    assert_eq!(fs::read(&runtime).unwrap(), predecessor);
                }
                assert!(!endpoint.is_present().await.unwrap());
                assert_missing(&config.join(WORKSPACE_LOCK_NAME));
                assert_missing(&workspace.join(WORKSPACE_LOCK_NAME));
                let lease = acquire_controller_lease(&config, &workspace, Rc::new(|_| {}))
                    .await
                    .unwrap();
                lease.release().await.unwrap();
            }
        })
        .await;
}
