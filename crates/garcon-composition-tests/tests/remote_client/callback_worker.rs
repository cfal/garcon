use std::{
    io::{Read, Write},
    process::ExitCode,
    rc::Rc,
    time::Duration,
};

use garcon_agents_common::execution::runtime_events::AgentRuntimeEvent;
use garcon_base::runtime_thread::{build_server_runtime, run_on_server_thread};
use garcon_executor::testing::{WorkerFixture, WorkerFixtureRelayOptions};
use garcon_interface::{host::AgentHost, integration::AgentIntegration};
use garcon_link::{
    link_handshake::LinkRole,
    websocket_link::{WebSocketLink, WebSocketLinkOptions},
};
use tokio::{sync::oneshot, task::LocalSet, time::timeout};

use crate::support::remote_faults::{AGENT, LIMIT, Provider, Wire, assistant_row};

mod held;

const PROJECT: &str = "GARCON_CALLBACK_PEER_PROJECT";
const SECRET: &str = "GARCON_CALLBACK_PEER_SECRET";
const DIAL: &str = "GARCON_CALLBACK_PEER_DIAL";
const LISTENING: &str = "GARCON_CALLBACK_PEER_LISTENING ";
const READY: &str = "GARCON_CALLBACK_PEER_READY";
const SHUTDOWN: Duration = Duration::from_secs(10);

struct Peer {
    id: String,
    wire: Wire,
    worker: WorkerFixture,
    eof: oneshot::Receiver<std::io::Result<()>>,
}

async fn bootstrap(
    release: Option<oneshot::Sender<()>>,
    create: impl FnOnce(AgentHost) -> AgentIntegration,
) -> Peer {
    let mut options = WebSocketLinkOptions::new(LinkRole::Worker, std::env::var(SECRET).unwrap());
    options.no_tls = true;
    let wire = Wire::new();
    wire.install(&mut options);
    let link = WebSocketLink::new(options).unwrap();
    let project = std::env::var(PROJECT).unwrap();
    let dial = std::env::var(DIAL).ok();

    let (paired, pairing) = oneshot::channel();
    let (closed, eof) = oneshot::channel();
    std::thread::spawn(move || {
        let _ = closed.send(read_input(paired, release));
    });
    if dial.is_none() {
        let address = link.listen(0, "127.0.0.1", None).await.unwrap();
        announce(&format!("{LISTENING}{address}"));
    }
    let id = timeout(LIMIT, pairing).await.unwrap().unwrap();
    wire.watch_link(&link);
    garcon_eval_client::install_host(&garcon_cases::evaluation_host()).unwrap();
    let worker = WorkerFixture::start(
        link.clone(),
        &id,
        &project,
        Vec::new().into(),
        AGENT,
        WorkerFixtureRelayOptions::default(),
        create,
    )
    .unwrap();
    if let Some(address) = dial {
        link.dial(&address).unwrap();
        assert_eq!(
            timeout(LIMIT, link.ready())
                .await
                .unwrap()
                .unwrap()
                .executor_id,
            id
        );
    }
    Peer {
        id,
        wire,
        worker,
        eof,
    }
}

fn read_input(
    paired: oneshot::Sender<String>,
    release: Option<oneshot::Sender<()>>,
) -> std::io::Result<()> {
    let mut input = std::io::stdin().lock();
    let mut line = [0; 37];
    input.read_exact(&mut line)?;
    let id = std::str::from_utf8(&line[..36]).ok().and_then(|text| {
        uuid::Uuid::parse_str(text)
            .ok()
            .filter(|id| id.hyphenated().to_string() == text)
    });
    let Some(id) = id.filter(|_| line[36] == b'\n') else {
        return Err(std::io::Error::other(
            "expected a canonical executor UUID and LF",
        ));
    };
    let _ = paired.send(id.to_string());
    let mut byte = [0];
    if let Some(release) = release {
        if input.read(&mut byte)? == 0 {
            return Ok(());
        }
        if byte[0] != held::RELEASE {
            return Err(std::io::Error::other("expected the one-shot R latch byte"));
        }
        let _ = release.send(());
    }
    if input.read(&mut byte)? != 0 {
        return Err(std::io::Error::other(
            "expected EOF, not another fixture input",
        ));
    }
    Ok(())
}

#[test]
#[ignore = "worker-only peer; launched by its exact selector"]
fn serve_held_callbacks() {
    run_peer(held::run);
}

fn run_peer(serve: impl AsyncFnOnce() + Send + 'static) {
    let status = run_on_server_thread("callback-worker", move || {
        let runtime = build_server_runtime().unwrap();
        LocalSet::new().block_on(&runtime, serve());
        ExitCode::SUCCESS
    });
    assert_eq!(status, ExitCode::SUCCESS);
}

fn announce(line: &str) {
    let mut out = std::io::stdout().lock();
    writeln!(out, "\n{line}").unwrap();
    out.flush().unwrap();
}
