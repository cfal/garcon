use std::{
    io::{Read, Write},
    rc::Rc,
    time::Duration,
};

use garcon_agents_common::execution::runtime_events::AgentRuntimeEvent;
use garcon_executor::testing::{WorkerFixture, WorkerFixtureRelayOptions};
use garcon_link::{
    link_handshake::LinkRole,
    websocket_link::{WebSocketLink, WebSocketLinkOptions},
};
use tokio::{sync::oneshot, task::LocalSet, time::timeout};

use crate::support::remote_faults::{AGENT, LIMIT, NativeProvider, Provider, Wire, assistant_row};

const PROJECT: &str = "GARCON_CALLBACK_PEER_PROJECT";
const SECRET: &str = "GARCON_CALLBACK_PEER_SECRET";
const DIAL: &str = "GARCON_CALLBACK_PEER_DIAL";
const OUTPUT: &str = "Synthetic row from the worker-only peer";
const LISTENING: &str = "GARCON_CALLBACK_PEER_LISTENING ";
const READY: &str = "GARCON_CALLBACK_PEER_READY";
const ROW: &str = "GARCON_CALLBACK_PEER_BOUND_ROW ";
const SHUTDOWN: Duration = Duration::from_secs(10);

#[tokio::test]
#[ignore = "worker-only peer; launched by its exact selector"]
async fn serve_fixed_bound_row() {
    LocalSet::new()
        .run_until(async {
            let mut options =
                WebSocketLinkOptions::new(LinkRole::Worker, std::env::var(SECRET).unwrap());
            options.no_tls = true;
            let link = WebSocketLink::new(options).unwrap();
            let project = std::env::var(PROJECT).unwrap();
            let dial = std::env::var(DIAL).ok();

            // The mounted controller allocates the UUID after receiving the listener address.
            // The only subsequent input is EOF. A blocking stdin read must not own the LocalSet.
            let (paired, pairing) = oneshot::channel();
            let (closed, mut eof) = oneshot::channel();
            std::thread::spawn(move || {
                let mut input = std::io::stdin().lock();
                let mut line = [0; 37];
                input.read_exact(&mut line).unwrap();
                assert_eq!(line[36], b'\n');
                let id = uuid::Uuid::parse_str(std::str::from_utf8(&line[..36]).unwrap()).unwrap();
                paired.send(id.to_string()).unwrap();
                let _ = closed.send(input.read(&mut [0]).unwrap() == 0);
            });

            if dial.is_none() {
                let address = link.listen(0, "127.0.0.1", None).await.unwrap();
                announce(&format!("{LISTENING}{address}"));
            }
            let id = timeout(LIMIT, pairing).await.unwrap().unwrap();
            let wire = Wire::new(&link);
            let mut started = wire.observe("producer", "started");
            let mut rows = wire.observe("producer", "rows");
            let mut ended = wire.observe("producer", "run-ended");
            let mut native = None;
            let worker = WorkerFixture::start(
                link.clone(),
                &id,
                &project,
                Vec::new().into(),
                AGENT,
                WorkerFixtureRelayOptions::default(),
                |host| {
                    let scope = host.scope.clone();
                    let mut integration = Rc::new(Provider::new(host)).integration();
                    native = Some(NativeProvider::install(scope, &mut integration));
                    integration
                },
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
            announce(READY);

            let native = native.unwrap();
            let scenario = async {
                let launch = started.recv().await.unwrap().body["notification"].clone();
                let binding = &launch["binding"];
                assert_eq!(binding["executorId"], id);
                assert_eq!(binding["integrationId"], AGENT);
                assert_eq!(binding["kind"], "producer");
                let run = launch["event"]["runId"].as_str().unwrap();
                assert_eq!(native.publishers.borrow().len(), 1);
                native.publish(
                    0,
                    AgentRuntimeEvent::Rows {
                        rows: vec![assistant_row(OUTPUT)],
                    },
                );
                native.end(0, run.to_owned());

                let row = rows.recv().await.unwrap().body["notification"].clone();
                let end = ended.recv().await.unwrap().body["notification"].clone();
                assert_eq!(&row["binding"], binding);
                assert_eq!(&end["binding"], binding);
                assert_eq!(row["event"]["rows"][0]["message"]["content"], OUTPUT);
                assert_eq!(end["event"]["runId"], run);
                format!("{ROW}{id} {} {run}", binding["id"].as_str().unwrap())
            };
            let report = tokio::select! {
                biased;
                report = scenario => {
                    assert!(eof.await.unwrap(), "only EOF is accepted after pairing");
                    Some(report)
                }
                result = &mut eof => {
                    assert!(result.unwrap(), "only EOF is accepted after pairing");
                    None
                }
            };
            timeout(SHUTDOWN, worker.dispose()).await.unwrap();
            announce(&report.expect("EOF before the fixed row was sent"));
        })
        .await;
}

fn announce(line: &str) {
    let mut out = std::io::stdout().lock();
    writeln!(out, "\n{line}").unwrap();
    out.flush().unwrap();
}
