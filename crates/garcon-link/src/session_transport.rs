use garcon_base::{
    listener_set::ListenerSet,
    panic_containment::test_fault::{self, Reached},
    subscription::Subscription,
};
use std::cell::RefCell;
use std::future::{Future, pending};
use std::rc::{Rc, Weak};

use futures::FutureExt;
use futures::channel::oneshot;
use futures::future::Shared;

use crate::fault_points;
use crate::message_queue_budget::MessageQueueBudget;
use crate::message_session::{
    AvailabilityChanged, InvalidSessionLimits, MessageSession, MessageSessionAttachment,
    MessageSessionOptions, SessionError, SessionFailed, SessionSocket,
};
use crate::noise_ws::NoiseConnection;
use crate::rpc_lane::RpcLane;
use crate::session_socket::SESSION_MESSAGE_BYTES;

pub type MessageListener = Rc<dyn Fn(&str) -> Result<(), SessionError>>;

type Message = dyn Fn(&str) -> Result<(), SessionError>;
type Failed = dyn Fn(SessionError);
type Availability = dyn Fn(bool);

type ReadyResult = Result<(), SessionError>;

struct Events {
    ready: RefCell<Option<oneshot::Sender<ReadyResult>>>,
    messages: ListenerSet<Message>,
    failures: ListenerSet<Failed>,
    availability: ListenerSet<Availability>,
    failure: RefCell<Option<SessionError>>,
}

impl Events {
    fn settle(&self, result: ReadyResult) {
        if let Some(sender) = self.ready.borrow_mut().take() {
            let _ = sender.send(result);
        }
    }

    fn failed(&self, error: SessionError) {
        *self.failure.borrow_mut() = Some(Rc::clone(&error));
        self.settle(Err(Rc::clone(&error)));
        let _: Result<(), std::convert::Infallible> =
            self.failures.iter_live().try_for_each(|callback| {
                callback(Rc::clone(&error));
                Ok(())
            });
        self.messages.clear();
        self.failures.clear();
        self.availability.clear();
    }

    fn changed(&self, connected: bool) {
        if connected {
            self.settle(Ok(()));
        }
        let _: Result<(), std::convert::Infallible> =
            self.availability.iter_live().try_for_each(|callback| {
                callback(connected);
                Ok(())
            });
    }

    fn deliver(&self, body: &str) -> Result<(), SessionError> {
        self.messages
            .iter_live()
            .try_for_each(|callback| callback(body))
    }
}

pub struct SessionTransportOptions {
    pub max_queued_bytes: Option<usize>,
    pub max_queued_frames: Option<usize>,
    pub budget: Option<Rc<MessageQueueBudget>>,
    pub executor_id: String,
    pub lane: RpcLane,
    pub primary_session_id: Option<String>,
    #[cfg(any(test, feature = "test-support"))]
    pub faults: Option<Rc<dyn crate::message_session::SessionFaults>>,
}

impl Default for SessionTransportOptions {
    fn default() -> Self {
        Self {
            max_queued_bytes: None,
            max_queued_frames: None,
            budget: None,
            executor_id: "local".to_owned(),
            lane: RpcLane::Primary,
            primary_session_id: None,
            #[cfg(any(test, feature = "test-support"))]
            faults: None,
        }
    }
}

pub struct SessionTransport {
    owned_subscriptions: RefCell<Vec<Subscription>>,
    producer_turn_socket: RefCell<Weak<NoiseConnection>>,
    pub id: String,
    pub peer_runtime_id: String,
    pub executor_id: String,
    pub lane: RpcLane,
    pub primary_session_id: String,
    pub channel: Rc<MessageSession>,
    events: Rc<Events>,
    ready: Shared<oneshot::Receiver<ReadyResult>>,
}

impl SessionTransport {
    pub fn new(
        id: String,
        peer_runtime_id: String,
        retired: SessionFailed,
        options: SessionTransportOptions,
    ) -> Result<Rc<Self>, InvalidSessionLimits> {
        let (sender, receiver) = oneshot::channel();
        let events = Rc::new(Events {
            ready: RefCell::new(Some(sender)),
            messages: ListenerSet::default(),
            failures: ListenerSet::default(),
            availability: ListenerSet::default(),
            failure: RefCell::default(),
        });
        let channel = MessageSession::new(MessageSessionOptions {
            deliver: Rc::new({
                let events = Rc::clone(&events);
                move |body| events.deliver(&body)
            }),
            failed: Rc::new({
                let events = Rc::clone(&events);
                move |error| {
                    events.failed(Rc::clone(&error));
                    retired(error);
                }
            }),
            availability_changed: Some(Rc::new({
                let events = Rc::clone(&events);
                move |connected| events.changed(connected)
            })),
            max_queued_bytes: options.max_queued_bytes,
            max_queued_frames: options.max_queued_frames,
            max_frame_bytes: Some(SESSION_MESSAGE_BYTES),
            budget: options.budget,
            lane: options.lane,
            #[cfg(any(test, feature = "test-support"))]
            faults: options.faults,
        })?;
        Ok(Rc::new(Self {
            owned_subscriptions: RefCell::default(),
            producer_turn_socket: RefCell::default(),
            primary_session_id: options.primary_session_id.unwrap_or_else(|| id.clone()),
            id,
            peer_runtime_id,
            executor_id: options.executor_id,
            lane: options.lane,
            channel,
            events,
            ready: receiver.shared(),
        }))
    }

    pub fn connected(&self) -> bool {
        self.channel.connected()
    }

    pub fn ready(&self) -> impl Future<Output = ReadyResult> + use<> {
        let ready = self.ready.clone();
        async move {
            match ready.await {
                Ok(result) => result,
                Err(_) => pending().await,
            }
        }
    }

    pub fn attach(
        &self,
        socket: Rc<dyn SessionSocket>,
    ) -> Result<MessageSessionAttachment, SessionError> {
        if test_fault::reach_blocking(fault_points::SESSION_ATTACHMENT, &self.id) == Reached::Fail {
            return Err(Rc::new(std::io::Error::other(
                "Injected session attachment failure",
            )));
        }
        self.channel.attach(socket)
    }

    pub fn send(&self, body: String) -> Result<(), SessionError> {
        self.channel.send(body)
    }

    pub(crate) fn set_producer_turn_socket(&self, socket: Weak<NoiseConnection>) {
        self.producer_turn_socket.replace(socket);
    }

    pub(crate) fn defer_after_producer_message(&self) {
        if let Some(socket) = self.producer_turn_socket.borrow().upgrade() {
            socket.defer_next_message();
        }
    }

    pub fn close(&self, error: Option<SessionError>) {
        self.channel.close(error);
    }

    pub(crate) fn retain_subscription(&self, subscription: Subscription) {
        self.owned_subscriptions.borrow_mut().push(subscription);
    }

    pub fn on_message(&self, listener: MessageListener) -> Subscription {
        self.events.messages.subscribe_unique(listener)
    }

    pub fn on_failure(&self, listener: SessionFailed) -> Subscription {
        let unsubscribe = self.events.failures.subscribe_unique(Rc::clone(&listener));
        let failure = self.events.failure.borrow().clone();
        if let Some(error) = failure {
            listener(error);
        }
        unsubscribe
    }

    pub fn on_availability(&self, listener: AvailabilityChanged) -> Subscription {
        self.events.availability.subscribe_unique(listener)
    }
}

#[cfg(test)]
mod tests {
    use crate::message_session::MessageContinuityError;

    use super::*;

    struct ReadySocket;

    impl SessionSocket for ReadySocket {
        fn send(&self, _encoded: String) -> Result<(), SessionError> {
            Ok(())
        }
        fn close(&self) {}
    }

    #[tokio::test]
    async fn transport_becomes_ready_when_the_authenticated_socket_attaches() {
        let transport = SessionTransport::new(
            "id".to_owned(),
            "peer".to_owned(),
            Rc::new(|_| {}),
            SessionTransportOptions::default(),
        )
        .unwrap();
        assert!(transport.ready().now_or_never().is_none());
        let changed = Rc::new(RefCell::new(Vec::new()));
        let observed = Rc::clone(&changed);
        let _off = transport.on_availability(Rc::new(move |connected| {
            observed.borrow_mut().push(connected)
        }));
        let socket = transport.attach(Rc::new(ReadySocket)).unwrap();
        assert!(transport.connected());
        transport.ready().await.unwrap();
        assert_eq!(*changed.borrow(), [true]);
        socket.disconnected();
        assert_eq!(*changed.borrow(), [true, false]);
        assert!(!transport.connected());
        assert!(transport.attach(Rc::new(ReadySocket)).is_err());
    }

    #[tokio::test]
    async fn retirement_before_attachment_rejects_readiness() {
        let transport = SessionTransport::new(
            "id".to_owned(),
            "peer".to_owned(),
            Rc::new(|_| {}),
            SessionTransportOptions::default(),
        )
        .unwrap();
        let failure: SessionError = Rc::new(MessageContinuityError("synthetic failure"));
        transport.close(Some(Rc::clone(&failure)));
        let error = transport.ready().await.unwrap_err();
        assert!(Rc::ptr_eq(&failure, &error));
    }
}
