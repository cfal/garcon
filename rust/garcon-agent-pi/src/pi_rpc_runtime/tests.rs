use garcon_agents_common::direct::conformance_host::conformance_host;
use tokio::task::LocalSet;

use super::*;
use crate::config::create_pi_config;

#[tokio::test]
async fn retires_an_already_exited_process_after_the_callers_stack() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let host = conformance_host("pi", root.path()).unwrap();
            let config = Rc::new(create_pi_config(host.environment));
            let models = Rc::new(PiModelCatalogService::new(config.clone()));
            let runtime = PiRpcRuntime::new(config, host.logger, models);
            let process =
                PiProcess::supervise(Command::new("sh").args(["-c", "exit 0"]).spawn().unwrap());
            let mut exit = process.exit_receiver();
            assert_eq!(*exit.wait_for(Option::is_some).await.unwrap(), Some(0));

            let id = "pi-finished-session";
            let session = Rc::new(RefCell::new(PiRpcSession {
                generation: 0,
                state: SessionState::Active,
                id: id.to_owned(),
                chat_id: "chat-1".to_owned(),
                native_path: None,
                model: "fake/model".to_owned(),
                thinking: None,
                process: Some(process),
                client: None,
                turn: None,
                native_run_open: false,
                conversation_observed: true,
                delivery_reservations: 0,
                pending_finish: false,
                start_time: 0,
                last_activity_at: 0,
                exit_promise: None,
            }));
            runtime
                .0
                .sessions
                .borrow_mut()
                .insert(id.to_owned(), session.clone());
            runtime.0.live.borrow_mut().push(session.clone());

            let retired = runtime.retire(&session, "test release", PiRetireOptions::default());
            assert_eq!(session.borrow().state, SessionState::Retiring);
            assert!(session.borrow().process.is_some());
            assert!(runtime.session(id).is_some());
            assert_eq!(runtime.0.live.borrow().len(), 1);

            retired.await.unwrap();
            assert!(session.borrow().process.is_none());
            assert!(runtime.session(id).is_none());
            assert!(runtime.0.live.borrow().is_empty());
        })
        .await;
}
