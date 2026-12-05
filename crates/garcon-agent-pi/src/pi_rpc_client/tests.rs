use tokio::{
    task::LocalSet,
    time::{advance, timeout},
};

use super::*;

#[tokio::test(start_paused = true)]
async fn arms_the_response_timeout_as_the_write_settles() {
    LocalSet::new()
        .run_until(async {
            let state = Rc::new(State {
                options: PiRpcClientOptions {
                    on_event: Rc::new(|_| {}),
                    on_malformed: Rc::new(|_| {}),
                    on_stdout_overflow: Rc::new(|_| {}),
                },
                pending: RefCell::default(),
                next_id: Cell::new(0),
                disposed: Cell::new(false),
                stdout_overflow: Cell::new(false),
                killed: Rc::default(),
            });
            let (response, receiver) = oneshot::channel();
            state.pending.borrow_mut().insert(
                "garcon-1".to_owned(),
                PendingRequest {
                    command: "steer".to_owned(),
                    observe: None,
                    response,
                    timer: None,
                    write_attempted: false,
                },
            );
            let (writes, lines) = mpsc::unbounded_channel();
            writes
                .send(WriteLine {
                    id: "garcon-1".to_owned(),
                    bytes: b"{\"type\":\"steer\"}\n".to_vec(),
                    timeout_ms: Some(500),
                })
                .unwrap();
            let (stdin, process) = tokio::io::duplex(64);
            let writer = write_lines(state, Some(Box::new(stdin)), lines);
            tokio::pin!(writer);
            assert!(futures::poll!(&mut writer).is_pending());

            // Advances the clock before the timeout task first polls.
            advance(Duration::from_secs(1)).await;
            let failure = timeout(Duration::from_millis(250), receiver).await;
            assert_eq!(
                failure.unwrap().unwrap().unwrap_err().to_string(),
                "Pi steer response timed out after 500ms"
            );
            drop(writes);
            drop(process);
        })
        .await;
}

#[tokio::test]
async fn a_panicking_observer_rejects_its_request_and_the_reader_continues() {
    let events = Rc::new(RefCell::new(Vec::new()));
    let state = State {
        options: PiRpcClientOptions {
            on_event: Rc::new({
                let events = events.clone();
                move |event| events.borrow_mut().push(event["type"].clone())
            }),
            on_malformed: Rc::new(|_| {}),
            on_stdout_overflow: Rc::new(|_| {}),
        },
        pending: RefCell::default(),
        next_id: Cell::new(0),
        disposed: Cell::new(false),
        stdout_overflow: Cell::new(false),
        killed: Rc::default(),
    };
    let (response, receiver) = oneshot::channel();
    state.pending.borrow_mut().insert(
        "garcon-1".to_owned(),
        PendingRequest {
            command: "prompt".to_owned(),
            observe: Some(Box::new(|_| Ok(()))),
            response,
            timer: None,
            write_attempted: true,
        },
    );
    let fault = test_fault::arm_once("pi_rpc_client.observe");
    state.handle_line(r#"{"type":"response","id":"garcon-1","success":true}"#);
    drop(fault);
    state.handle_line(r#"{"type":"agent_settled"}"#);

    assert_eq!(
        receiver.await.unwrap().unwrap_err().to_string(),
        "pi_rpc_client.observe panicked: test fault at pi_rpc_client.observe"
    );
    assert_eq!(*events.borrow(), ["agent_settled"]);
}

#[tokio::test]
async fn a_panicking_malformed_output_handler_does_not_unwind_the_reader() {
    let events = Rc::new(RefCell::new(Vec::new()));
    let state = State {
        options: PiRpcClientOptions {
            on_event: Rc::new({
                let events = events.clone();
                move |event| events.borrow_mut().push(event["type"].clone())
            }),
            on_malformed: Rc::new(|_| {}),
            on_stdout_overflow: Rc::new(|_| {}),
        },
        pending: RefCell::default(),
        next_id: Cell::new(0),
        disposed: Cell::new(false),
        stdout_overflow: Cell::new(false),
        killed: Rc::default(),
    };
    let fault = test_fault::arm_once("pi_rpc_client.on_malformed");
    state.handle_line("{not json");
    drop(fault);
    state.handle_line(r#"{"type":"agent_settled"}"#);
    assert_eq!(*events.borrow(), ["agent_settled"]);
}
