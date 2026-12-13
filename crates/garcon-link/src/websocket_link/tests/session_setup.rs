use std::{
    cell::{Cell, RefCell},
    io,
    rc::Rc,
    time::Duration,
};

use crate::{
    fault_points,
    link_handshake::LinkRole,
    message_session::SessionError,
    websocket_link::{WebSocketLink, WebSocketLinkOptions},
};
use garcon_base::executor_secret::create_executor_secret;
use garcon_base::panic_containment::test_fault;
use tokio::{sync::mpsc, task::LocalSet, time::timeout};

async fn reconnect_survives_one_setup_failure(
    controller_dials: bool,
    controller_fails: bool,
    attachment_fails: bool,
) {
    let secret = create_executor_secret().unwrap();
    let attachment_gates = Rc::new(RefCell::new(Vec::new()));
    let mut options = WebSocketLinkOptions::new(LinkRole::Controller, secret.clone());
    options.executor_id = Some("22222222-2222-4222-8222-222222222222".into());
    options.no_tls = true;
    options.redial_delays_ms = Some(vec![20]);
    let controller = WebSocketLink::new(options).unwrap();
    let mut options = WebSocketLinkOptions::new(LinkRole::Worker, secret);
    options.no_tls = true;
    options.redial_delays_ms = Some(vec![20]);
    let worker = WebSocketLink::new(options).unwrap();
    let _controller_errors =
        controller.on_error(Rc::new(|error| eprintln!("controller: {error:?}")));
    let _worker_errors = worker.on_error(Rc::new(|error| eprintln!("worker: {error:?}")));
    let (failing, peer) = if controller_fails {
        (&controller, &worker)
    } else {
        (&worker, &controller)
    };
    let subscriptions = Rc::new(RefCell::new(Vec::new()));
    let peer_subscriptions = subscriptions.clone();
    let _peer = peer
        .on_session(Rc::new(move |session| {
            let send = Rc::downgrade(&session);
            peer_subscriptions
                .borrow_mut()
                .push(session.on_message(Rc::new(move |message| {
                    send.upgrade().unwrap().send(message.to_owned())
                })));
            Ok(())
        }))
        .unwrap();
    let (retire, mut retired) = mpsc::unbounded_channel();
    let (recover, mut recovered) = mpsc::unbounded_channel();
    let (deliver, mut delivered) = mpsc::unbounded_channel();
    let failure = Rc::new(io::Error::other("Synthetic one-time setup failure")) as SessionError;
    let first = Cell::new(true);
    let _setup = failing
        .on_session(Rc::new({
            let failure = failure.clone();
            move |session| {
                if first.replace(false) {
                    let retired = retire.clone();
                    let previous = Rc::downgrade(&session);
                    subscriptions
                        .borrow_mut()
                        .push(session.on_failure(Rc::new(move |error| {
                            retired.send((previous.upgrade().unwrap(), error)).unwrap();
                        })));
                    if !attachment_fails {
                        return Err(failure.clone());
                    }
                    attachment_gates.borrow_mut().push(test_fault::fail(
                        fault_points::SESSION_ATTACHMENT,
                        &session.id,
                    ));
                } else {
                    let deliver = deliver.clone();
                    subscriptions
                        .borrow_mut()
                        .push(session.on_message(Rc::new(move |message| {
                            deliver.send(message.to_owned()).unwrap();
                            Ok(())
                        })));
                    recover.send(session).unwrap();
                }
                Ok(())
            }
        }))
        .unwrap();
    let (listener, dialer) = if controller_dials {
        (&worker, &controller)
    } else {
        (&controller, &worker)
    };
    let address = listener.listen(0, "0.0.0.0", None).await.unwrap();
    dialer.dial(&address).unwrap();
    let (old, error) = timeout(Duration::from_secs(5), retired.recv())
        .await
        .expect("failed session did not retire")
        .unwrap();
    if attachment_fails {
        assert_eq!(error.to_string(), "Injected session attachment failure");
    } else {
        assert!(Rc::ptr_eq(&failure, &error));
    }
    assert!(!old.connected());
    let session = timeout(Duration::from_secs(10), recovered.recv())
        .await
        .expect("retired session did not reauthenticate")
        .unwrap();
    timeout(Duration::from_secs(5), session.ready())
        .await
        .expect("replacement did not attach")
        .unwrap();
    assert!(Rc::ptr_eq(&session, &failing.current().unwrap()));
    assert_ne!(old.id, session.id);
    session.send("Synthetic recovered delivery".into()).unwrap();
    assert_eq!(
        timeout(Duration::from_secs(5), delivered.recv())
            .await
            .expect("replacement did not echo")
            .unwrap(),
        "Synthetic recovered delivery"
    );
    assert!(peer.current().unwrap().connected());
    controller.dispose().await;
    worker.dispose().await;
}

#[tokio::test]
async fn reconnect_survives_a_controller_listener_exception() {
    reconnect_after_setup_failure(true, false).await;
}

#[tokio::test]
async fn reconnect_survives_a_controller_attachment_exception() {
    reconnect_after_setup_failure(true, true).await;
}

#[tokio::test]
async fn reconnect_survives_a_worker_listener_exception() {
    reconnect_after_setup_failure(false, false).await;
}

#[tokio::test]
async fn reconnect_survives_a_worker_attachment_exception() {
    reconnect_after_setup_failure(false, true).await;
}

async fn reconnect_after_setup_failure(controller_fails: bool, attachment_fails: bool) {
    LocalSet::new()
        .run_until(async {
            for controller_dials in [false, true] {
                eprintln!("controller_dials={controller_dials}, controller_fails={controller_fails}, attachment_fails={attachment_fails}");
                reconnect_survives_one_setup_failure(controller_dials, controller_fails, attachment_fails).await;
            }
        })
        .await;
}
