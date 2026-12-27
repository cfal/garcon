use super::*;

#[tokio::test(start_paused = true)]
async fn counts_two_step_exchanges_and_wait_for_the_second_invocation() {
    #[derive(Default)]
    struct Capture(RefCell<Vec<String>>);

    impl Logger for Capture {
        fn debug(&self, _: &str) {}
        fn info(&self, line: &str) {
            self.0.borrow_mut().push(line.to_owned());
        }
        fn warn(&self, _: &str) {}
        fn error(&self, _: &str) {}
    }

    LocalSet::new()
        .run_until(async {
            let ports = Rc::new(Fake::default());
            let origin = origin("synthetic-origin");
            let logger = Rc::new(Capture::default());
            let usage = Rc::new(ScriptUsage::with_logger(logger.clone()));
            let scripts = ScriptInvocations::with_usage(ports.clone(), None, usage);
            let need = ScriptStepReply::Need { chat_data: None, index: 0, call: ScriptCall::ChatId };
            let returned = done(ScriptReturn::Value(ScriptValue::Bool(true)));
            ports.replies.borrow_mut().extend([
                need.clone(),
                returned.clone(),
                done(ScriptReturn::Silent),
            ]);
            ports.pause.set(true);
            assert!(scripts.enqueue(&origin, 1, "", Ok("return chat_id()")));
            wait_for(&ports, || ports.requests.borrow().len() == 1).await;
            assert!(scripts.enqueue(&origin, 2, "", Ok("return")));
            tokio::time::advance(Duration::from_millis(120)).await;
            ports.pause.set(false);
            ports.gate.notify_one();
            wait_for(&ports, || ports.results.borrow().len() == 2).await;
            let requests = ports.requests.borrow();
            let request_bytes = requests[..2].iter()
                .map(|(_, request)| serde_json::to_vec(request).unwrap().len())
                .sum::<usize>();
            let reply_bytes = serde_json::to_vec(&need).unwrap().len()
                + serde_json::to_vec(&returned).unwrap().len();
            let lines = logger.0.borrow().join("\n");
            assert!(lines.contains(&format!(
                "steps: 2, request_bytes: {request_bytes}, reply_bytes: {reply_bytes}, elapsed_micros: 120000"
            )));
            assert!(lines.contains("started: 2, cancelled: 0, refused: 0, wait_micros: 120000"));
            assert!(!lines.contains("return chat_id()"));
            assert!(!lines.contains("synthetic-origin"));
        })
        .await;
}
