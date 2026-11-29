use std::net::SocketAddr;

use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
};

use super::*;

const ROUTES: &str = "/fixture/api/v1/chats";
const PROMPT: &str = "Synthetic direct prompt";
const REQUEST: &str = "run-request";
const MESSAGE: &str = "run-message";

impl Fixture {
    pub(super) async fn http(
        &self,
        method: &str,
        suffix: &str,
        body: Value,
    ) -> (u16, String, Value) {
        request(&self.controller, method, suffix, body).await
    }

    fn direct_input(&self, client_request_id: &str, client_message_id: &str) -> Value {
        json!({"chatId":CHAT,"transcriptViewId":self.view.as_str(),"command":PROMPT,
            "clientRequestId":client_request_id,"clientMessageId":client_message_id})
    }

    fn hold_resume(&self) -> (oneshot::Receiver<()>, oneshot::Sender<()>) {
        let (entered, enter) = oneshot::channel();
        let (release, held) = oneshot::channel();
        self.provider.resume_barrier.set(Some((entered, held)));
        (enter, release)
    }
}

pub(super) async fn request(
    controller: &Controller,
    method: &str,
    suffix: &str,
    body: Value,
) -> (u16, String, Value) {
    let body = if body.is_null() {
        String::new()
    } else {
        body.to_string()
    };
    request_raw(controller, method, suffix, &body).await
}

pub(super) async fn request_raw(
    controller: &Controller,
    method: &str,
    suffix: &str,
    body: &str,
) -> (u16, String, Value) {
    let address = SocketAddr::from(([127, 0, 0, 1], controller.address.port()));
    let wire = format!(
        "{method} {ROUTES}/{suffix} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len(),
    );
    let response = timeout(WAIT, async {
        let mut stream = TcpStream::connect(address).await.unwrap();
        stream.write_all(wire.as_bytes()).await.unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).await.unwrap();
        response
    })
    .await
    .unwrap();
    let (headers, json) = response.split_once("\r\n\r\n").unwrap();
    let status = headers
        .split_ascii_whitespace()
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();
    (
        status,
        headers.into(),
        garcon_js::json::from_str(json).unwrap(),
    )
}

fn check_acknowledgement(status: u16, reply: &Value) -> &str {
    assert_eq!(status, 202, "{reply}");
    assert_eq!(reply["success"], true);
    assert_eq!(reply["commandType"], "agent-run");
    assert_eq!(reply["chatId"], CHAT);
    assert_eq!(reply["clientRequestId"], REQUEST);
    assert_eq!(reply["status"], "accepted");
    reply["turnId"].as_str().unwrap()
}

#[tokio::test]
async fn returns_a_receipt_location_under_the_incoming_http_mount() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::open(true).await;
            let (idle, drained) = oneshot::channel();
            let _listener = idle_once(fixture.execution(), idle);
            let (status, headers, reply) = fixture
                .http("POST", "run", fixture.direct_input(REQUEST, MESSAGE))
                .await;
            let turn = check_acknowledgement(status, &reply);
            let location = headers
                .lines()
                .filter_map(|line| line.split_once(':'))
                .find(|(key, _)| key.eq_ignore_ascii_case("location"))
                .unwrap()
                .1
                .trim();
            assert_eq!(
                location,
                format!("{ROUTES}/turn-receipt?chatId={CHAT}&turnId={turn}")
            );
            timeout(WAIT, drained).await.unwrap().unwrap();
            fixture.close().await;
        })
        .await;
}

#[tokio::test]
async fn post_run_returns_before_agent_completion_and_persists_before_running() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::open(true).await;
            let (entered, release) = fixture.hold_resume();
            let store = fixture.store.clone();
            fixture
                .provider
                .before_resume
                .set(Some(Box::new(move |request| {
                    assert_eq!(request.prompt, PROMPT);
                    let rows = store.current_rows(CHAT).unwrap();
                    let inputs: Vec<_> = rows
                        .iter()
                        .filter_map(|row| match &row.data {
                            LedgerRowData::UserInput { detail } => Some(detail),
                            _ => None,
                        })
                        .collect();
                    let [input] = inputs.as_slice() else {
                        panic!("exactly one durable input must precede dispatch");
                    };
                    assert_eq!(input.client_message_id.as_deref(), Some(MESSAGE));
                    assert_eq!(input.message.content, PROMPT);
                })));
            let (idle, drained) = oneshot::channel();
            let _listener = idle_once(fixture.execution(), idle);
            let (status, _, reply) = fixture
                .http("POST", "run", fixture.direct_input(REQUEST, MESSAGE))
                .await;
            let turn = check_acknowledgement(status, &reply);
            timeout(WAIT, entered).await.unwrap().unwrap();
            let (status, _, receipt) = fixture
                .http(
                    "GET",
                    &format!("turn-receipt?chatId={CHAT}&turnId={turn}"),
                    Value::Null,
                )
                .await;
            assert_eq!(status, 200, "{receipt}");
            assert_eq!(receipt["state"], "pending");
            release.send(()).unwrap();
            timeout(WAIT, drained).await.unwrap().unwrap();
            fixture.close().await;
        })
        .await;
}

#[tokio::test]
async fn post_run_returns_current_execution_control_when_direct_admission_is_busy() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::open(true).await;
            let (entered, release) = fixture.hold_resume();
            let (idle, drained) = oneshot::channel();
            let _listener = idle_once(fixture.execution(), idle);
            let (status, _, reply) = fixture
                .http("POST", "run", fixture.direct_input(REQUEST, MESSAGE))
                .await;
            check_acknowledgement(status, &reply);
            timeout(WAIT, entered).await.unwrap().unwrap();
            let (status, _, queue) = fixture
                .http("GET", &format!("queue?chatId={CHAT}"), Value::Null)
                .await;
            assert_eq!(status, 200, "{queue}");
            let (status, _, error) = fixture
                .http(
                    "POST",
                    "run",
                    fixture.direct_input("busy-request", "busy-message"),
                )
                .await;
            assert_eq!(status, 409, "{error}");
            assert_eq!(error["errorCode"], "SESSION_BUSY");
            assert_eq!(error["retryable"], true);
            assert_eq!(error["control"], queue["control"]);
            assert_eq!(*fixture.provider.resumed.borrow(), [PROMPT]);
            release.send(()).unwrap();
            timeout(WAIT, drained).await.unwrap().unwrap();
            fixture.close().await;
        })
        .await;
}
