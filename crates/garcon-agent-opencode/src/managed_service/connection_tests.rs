use super::*;
use crate::sdk_client::{
    PORTED_OPENCODE_SDK_VERSION as VERSION,
    tests::{accept_request, serve_json},
};
use tokio::{io::AsyncWriteExt, net::TcpListener};

async fn program(
    dir: &tempfile::TempDir,
    version: &str,
    disabled: bool,
) -> ExecutorResult<PathBuf> {
    use std::os::unix::fs::PermissionsExt;

    let cli = dir.path().join("opencode");
    tokio::fs::write(
        &cli,
        format!(
            r#"#!/bin/sh
version={version}
disabled={disabled}
cd "$(dirname "$0")" || exit 1
case "$*" in
  --version) echo "opencode v$version";;
  "debug paths state") pwd;;
  "service get disabled") echo "$disabled";;
  "service get hostname") echo 127.0.0.1;;
  "service get env") if [ ! -f saved ]; then echo '{{}}'; else echo '{{"GARCON_TEST_SAVED_SETTING":"synthetic-value","XDG_STATE_HOME":"ignored","OPENCODE_PTY_HANDOFF":"ignored"}}'; fi;;
  "serve --service") if [ "$GARCON_TEST_SAVED_SETTING" = synthetic-value ] && [ "$XDG_STATE_HOME" != ignored ] && [ -z "$OPENCODE_PTY_HANDOFF" ]; then touch applied; echo "$GARCON_TEST_SAVED_SETTING" >&2; fi
    echo "$*" >> unexpected; printf 'cannot bind %04096d' 1 >&2; exit 1;;
  *) echo "$*" >> unexpected; exit 1;;
esac
"#
        ),
    )
    .await?;
    tokio::fs::set_permissions(&cli, std::fs::Permissions::from_mode(0o700)).await?;
    Ok(cli)
}

async fn publish(
    dir: &tempfile::TempDir,
    listener: &TcpListener,
    version: &str,
) -> ExecutorResult<String> {
    let url = format!("http://{}", listener.local_addr()?);
    let data = serde_json::json!({"url":url,"id":"test","password":"fixture","version":version,"pid":std::process::id()});
    tokio::fs::write(dir.path().join("service.json"), data.to_string()).await?;
    Ok(url)
}

#[tokio::test]
async fn refuses_incompatible_or_disabled_services_before_starting() -> ExecutorResult<()> {
    for (version, disabled, registered) in [
        ("old", false, VERSION),
        (VERSION, true, VERSION),
        (VERSION, false, "old"),
    ] {
        let dir = tempfile::tempdir()?;
        let cli = program(&dir, version, disabled).await?;
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        publish(&dir, &listener, registered).await?;
        assert!(
            ManagedService::connect(cli.as_os_str(), VERSION, &AbortSignal::new())
                .await
                .is_err()
        );
        assert!(!dir.path().join("unexpected").exists());
    }
    Ok(())
}

#[tokio::test]
async fn follows_a_registration_change_during_attachment() -> ExecutorResult<()> {
    let dir = tempfile::tempdir()?;
    let cli = program(&dir, VERSION, false).await?;
    let old = TcpListener::bind("127.0.0.1:0").await?;
    let new = TcpListener::bind("127.0.0.1:0").await?;
    publish(&dir, &old, VERSION).await?;
    let signal = AbortSignal::new();
    let server = async {
        let socket = accept_request(&old, "GET /api/info ").await;
        let url = publish(&dir, &new, VERSION).await?;
        drop(socket);
        serve_json(
            &new,
            "GET /api/info ",
            &serde_json::json!({"pid":std::process::id(),"version":VERSION}).to_string(),
        )
        .await;
        Ok::<_, Box<dyn std::error::Error>>(url)
    };
    let (service, url) = tokio::try_join!(
        ManagedService::connect(cli.as_os_str(), VERSION, &signal),
        server
    )?;
    assert_eq!(service.base_url, url);
    assert!(!dir.path().join("unexpected").exists());
    Ok(())
}

#[tokio::test]
async fn refuses_same_origin_redirects() -> ExecutorResult<()> {
    let dir = tempfile::tempdir()?;
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let url = publish(&dir, &listener, VERSION).await?;
    let signal = AbortSignal::new();
    let mut attach = Box::pin(ManagedService::attach(
        dir.path().join("service.json"),
        &url,
        VERSION,
        &signal,
    ));
    let mut socket = tokio::select! {
        result=&mut attach=>return Err(result.err().ok_or("early success")?),
        socket=accept_request(&listener,"GET /api/info ")=>socket,
    };
    socket.write_all(b"HTTP/1.1 302 Found\r\nLocation: /other\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await?;
    tokio::select! {
        result=attach=>assert!(result.is_err()),
        _=listener.accept()=>return Err("redirect followed".into()),
    }
    Ok(())
}
#[tokio::test]
async fn concurrent_connections_leave_an_unresponsive_service_alone() -> ExecutorResult<()> {
    let dir = tempfile::tempdir()?;
    let cli = program(&dir, VERSION, false).await?;
    use tokio::io::{AsyncBufReadExt, BufReader};
    const CHILD: &str = "GARCON_TEST_OPENCODE_STALLED_PEER";
    if std::env::var_os(CHILD).is_some() {
        use std::io::Write;
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        writeln!(std::io::stdout(), "peer={}", listener.local_addr()?)?;
        serve_json(
            &listener,
            "GET /api/info ",
            &serde_json::json!({"pid":std::process::id(),"version":VERSION}).to_string(),
        )
        .await;
        std::io::copy(&mut std::io::stdin(), &mut std::io::sink())?;
        return Ok(());
    }
    let mut process = Command::new(std::env::current_exe()?)
        .args([
            "--nocapture",
            "concurrent_connections_leave_an_unresponsive_service_alone",
        ])
        .env(CHILD, "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;
    let mut output = BufReader::new(process.stdout.take().ok_or("missing peer output")?).lines();
    let addr = loop {
        let line = output
            .next_line()
            .await?
            .ok_or("peer stopped before listening")?;
        if let Some((_, address)) = line.split_once("peer=") {
            break address.parse::<std::net::SocketAddr>()?;
        }
    };
    let file = dir.path().join("service.json");
    let record = serde_json::json!({"id":"test","pid":process.id(),"url":format!("http://{addr}"),"password":"synthetic","version":VERSION}).to_string();
    tokio::fs::write(&file, &record).await?;
    let signal = AbortSignal::new();
    let connect = || ManagedService::connect(cli.as_os_str(), VERSION, &signal);
    let service = connect().await?;
    assert_eq!(service.base_url, format!("http://{addr}"));
    drop(service);
    let (a, b) = tokio::time::timeout(std::time::Duration::from_secs(12), async {
        tokio::join!(connect(), connect())
    })
    .await?;
    assert!(!dir.path().join("unexpected").exists());
    assert!(a.is_err() && b.is_err());
    assert!(process.try_wait()?.is_none());
    assert_eq!(tokio::fs::read_to_string(file).await?, record);
    drop(process.stdin.take());
    assert!(process.wait().await?.success());
    let failure = connect().await.err().ok_or("dead registration accepted")?;
    assert!(failure.to_string().contains("cannot bind"), "{failure}");
    assert_eq!(
        tokio::fs::read_to_string(dir.path().join("unexpected")).await?,
        "serve --service\n"
    );
    Ok(())
}

#[tokio::test]
async fn failed_contender_reports_bounded_stderr() -> ExecutorResult<()> {
    let dir = tempfile::tempdir()?;
    let cli = program(&dir, VERSION, false).await?;
    let failure = ManagedService::connect(cli.as_os_str(), VERSION, &AbortSignal::new())
        .await
        .err()
        .ok_or("unexpected connection")?
        .to_string();
    assert!(failure.contains("cannot bind"), "{failure}");
    assert!(failure.len() < 1200);
    Ok(())
}

#[tokio::test]
async fn saved_environment_is_applied_before_the_contender_starts() -> ExecutorResult<()> {
    let dir = tempfile::tempdir()?;
    let cli = program(&dir, VERSION, false).await?;
    tokio::fs::write(dir.path().join("saved"), b"").await?;
    let result = ManagedService::connect(cli.as_os_str(), VERSION, &AbortSignal::new()).await;
    assert!(dir.path().join("applied").exists());
    let message = result.err().ok_or("unexpected connection")?.to_string();
    assert!(!message.contains("synthetic-value"));
    assert!(message.contains("may contain saved settings"));
    assert!(message.contains("opencode serve --service"));
    Ok(())
}

#[tokio::test]
async fn waits_for_desktop_to_reclaim_the_same_port_during_handoff() -> ExecutorResult<()> {
    let dir = tempfile::tempdir()?;
    let cli = program(&dir, VERSION, false).await?;
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}", listener.local_addr()?);
    let ticket = serde_json::json!({"source":{"pid":123,"id":"old","url":url},"expiresAt":4102444800000_u64,
        "handoff":{"directory":"fixture","instanceID":"old","ticket":"synthetic","expiresAt":4102444800000_u64}});
    tokio::fs::write(
        dir.path().join("service.json.pty-handoff"),
        ticket.to_string(),
    )
    .await?;
    let signal = AbortSignal::new();
    let path = dir.path().join("service.json");
    let mut start = Box::pin(start_contender(cli.as_os_str(), &path, &signal));
    assert!(
        tokio::time::timeout(Duration::from_millis(300), &mut start)
            .await
            .is_err()
    );
    publish(&dir, &listener, VERSION).await?;
    tokio::time::timeout(Duration::from_secs(2), start).await??;
    assert!(!dir.path().join("unexpected").exists());
    Ok(())
}
