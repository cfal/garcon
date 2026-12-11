use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};
use std::time::Duration;

use bytes::Bytes;
use garcon_base::domain_error::{DomainError, as_domain_error};
use garcon_base::subscription::Subscription;
use garcon_contract::browser::{
    BrowserEvent, BrowserFrame, BrowserInputRequest, BrowserResizeRequest,
    BrowserStreamClientMessage, BrowserStreamServerMessage, BrowserTabTarget, BrowserWatchRequest,
};
use garcon_contract::error_codes::ErrorCode;
use garcon_contract::executors::parse_executor_id;
use garcon_interface::browser::{BrowserEventSink, BrowserFrameSink, ExecutionBrowserService};
use garcon_interface::execution_runtime::ExecutorAvailability;
use garcon_remote_client::executor_manager::ExecutorManager;
use indexmap::IndexMap;
use tokio::task::spawn_local;
use tokio::time::Instant;

use crate::ws::PrimaryPeer;

pub const CONTROLLER_CONNECTION: &str = "controller";
const FRAME_ACK_TIMEOUT: Duration = Duration::from_secs(2);

type Broadcast = Rc<dyn Fn(&Bytes)>;

struct ExecutorEntry {
    service: RefCell<Option<Rc<dyn ExecutionBrowserService>>>,
    sink: RefCell<Option<Rc<HubSink>>>,
    subscribing: tokio::sync::Mutex<()>,
    subscribed_before: Cell<bool>,
    generation: Cell<u64>,
    watched: RefCell<IndexMap<String, usize>>,
}

#[derive(Default)]
struct ViewerTab {
    in_flight: Option<(u64, Instant)>,
    pending: Option<(u64, Bytes)>,
}

struct Viewer {
    socket: Weak<PrimaryPeer>,
    tabs: RefCell<IndexMap<(String, String), ViewerTab>>,
}

pub struct BrowserHub {
    executors: Rc<ExecutorManager>,
    broadcast: RefCell<Option<Broadcast>>,
    entries: RefCell<IndexMap<String, Rc<ExecutorEntry>>>,
    viewers: RefCell<HashMap<*const PrimaryPeer, Rc<Viewer>>>,
    availability: RefCell<Option<Subscription>>,
}

struct HubSink {
    hub: Weak<BrowserHub>,
    executor_id: String,
    generation: u64,
}

impl BrowserEventSink for HubSink {
    fn connection_id(&self) -> &str {
        CONTROLLER_CONNECTION
    }

    fn send_event(&self, event: &BrowserEvent) {
        if let Some(hub) = self.hub.upgrade()
            && hub.is_current(&self.executor_id, self.generation)
        {
            hub.route_event(&self.executor_id, event);
        }
    }
}

impl BrowserFrameSink for HubSink {
    fn route_id(&self) -> &str {
        CONTROLLER_CONNECTION
    }

    fn offer_frame(&self, frame: &BrowserFrame) -> bool {
        if let Some(hub) = self.hub.upgrade()
            && hub.is_current(&self.executor_id, self.generation)
        {
            hub.route_frame(&self.executor_id, frame);
        }
        true
    }
}

impl BrowserHub {
    pub fn new(executors: Rc<ExecutorManager>) -> Rc<BrowserHub> {
        let hub = Rc::new(BrowserHub {
            executors,
            broadcast: RefCell::default(),
            entries: RefCell::default(),
            viewers: RefCell::default(),
            availability: RefCell::default(),
        });
        let weak = Rc::downgrade(&hub);
        let subscription =
            hub.executors
                .on_availability_changed(Rc::new(move |executor_id, availability| {
                    if let Some(hub) = weak.upgrade() {
                        hub.availability_changed(executor_id, availability);
                    }
                }));
        hub.availability.replace(Some(subscription));
        for snapshot in hub.executors.list() {
            if snapshot.executor_services.browser && hub.executors.is_ready(&snapshot.id) {
                hub.subscribe_later(snapshot.id.to_string());
            }
        }
        hub
    }

    pub fn bind_broadcast(&self, broadcast: Broadcast) {
        self.broadcast.replace(Some(broadcast));
    }

    pub async fn service(
        self: &Rc<Self>,
        executor_id: &str,
    ) -> Result<Rc<dyn ExecutionBrowserService>, Box<dyn std::error::Error>> {
        if !valid_executor_id(executor_id) {
            return Err(DomainError::new_validation("A valid executorId is required.").into());
        }
        let existing = self.entries.borrow().get(executor_id).cloned();
        if let Some(service) = existing.and_then(|entry| entry.service.borrow().clone()) {
            return Ok(service);
        }
        let runtime = self.executors.require_executor(executor_id)?;
        let entry = self.entry(executor_id);
        let _subscribing = entry.subscribing.lock().await;
        if let Some(service) = entry.service.borrow().clone() {
            return Ok(service);
        }
        let service = runtime.get_browser_service(None).await?;
        let generation = entry.generation.get() + 1;
        entry.generation.set(generation);
        let sink = Rc::new(HubSink {
            hub: Rc::downgrade(self),
            executor_id: executor_id.to_owned(),
            generation,
        });
        service
            .subscribe(Rc::clone(&sink) as Rc<dyn BrowserEventSink>, None)
            .await?;
        if entry.generation.get() != generation {
            return Err(DomainError::new(
                ErrorCode::BROWSER_UNAVAILABLE,
                "The executor disconnected while its browser was being subscribed.",
                503,
                true,
            )
            .into());
        }
        entry.service.replace(Some(Rc::clone(&service)));
        entry.sink.replace(Some(Rc::clone(&sink)));
        let watched: Vec<String> = entry.watched.borrow().keys().cloned().collect();
        for tab_id in watched {
            let rewatched = service
                .watch(watch_request(&tab_id, true), sink.clone())
                .await;
            if let Err(error) = rewatched
                && as_domain_error(error.as_ref()).is_some_and(|error| {
                    matches!(
                        error.code.as_str(),
                        "BROWSER_TAB_NOT_FOUND" | "BROWSER_RUNTIME_CHANGED"
                    )
                })
            {
                self.forget_tab(executor_id, &tab_id);
            }
        }
        if entry.subscribed_before.replace(true) {
            self.publish(&BrowserStreamServerMessage::BrowserRuntimeChanged {
                executor_id: executor_id.to_owned(),
            });
        }
        Ok(service)
    }

    fn entry(&self, executor_id: &str) -> Rc<ExecutorEntry> {
        Rc::clone(
            self.entries
                .borrow_mut()
                .entry(executor_id.to_owned())
                .or_insert_with(|| {
                    Rc::new(ExecutorEntry {
                        service: RefCell::default(),
                        sink: RefCell::default(),
                        subscribing: tokio::sync::Mutex::new(()),
                        subscribed_before: Cell::new(false),
                        generation: Cell::new(0),
                        watched: RefCell::default(),
                    })
                }),
        )
    }

    fn is_current(&self, executor_id: &str, generation: u64) -> bool {
        self.entries
            .borrow()
            .get(executor_id)
            .is_some_and(|entry| entry.generation.get() == generation)
    }

    fn availability_changed(
        self: &Rc<Self>,
        executor_id: &str,
        availability: ExecutorAvailability,
    ) {
        match availability {
            ExecutorAvailability::Ready => self.subscribe_later(executor_id.to_owned()),
            ExecutorAvailability::Reconnecting | ExecutorAvailability::Offline => {
                let entry = self.entries.borrow().get(executor_id).cloned();
                if let Some(entry) = entry {
                    entry.service.borrow_mut().take();
                    entry.sink.borrow_mut().take();
                    entry.generation.set(entry.generation.get() + 1);
                }
            }
            ExecutorAvailability::Disposed => {
                if let Some(entry) = self.entries.borrow_mut().shift_remove(executor_id) {
                    entry.generation.set(entry.generation.get() + 1);
                }
                for viewer in self.viewers.borrow().values() {
                    viewer
                        .tabs
                        .borrow_mut()
                        .retain(|(executor, _), _| executor != executor_id);
                }
            }
        }
    }

    fn subscribe_later(self: &Rc<Self>, executor_id: String) {
        let hub = Rc::clone(self);
        spawn_local(async move {
            let _ = hub.service(&executor_id).await;
        });
    }

    fn publish(&self, message: &BrowserStreamServerMessage) {
        let broadcast = self.broadcast.borrow().clone();
        if let (Some(broadcast), Ok(bytes)) = (broadcast, serde_json::to_vec(message)) {
            broadcast(&Bytes::from(bytes));
        }
    }

    fn route_event(&self, executor_id: &str, event: &BrowserEvent) {
        let message = match event {
            BrowserEvent::TabUpdated { runtime_id, tab } => {
                BrowserStreamServerMessage::BrowserTabUpdated {
                    executor_id: executor_id.to_owned(),
                    runtime_id: runtime_id.clone(),
                    tab: tab.clone(),
                }
            }
            BrowserEvent::TabClosed {
                runtime_id,
                tab_id,
                reason,
            } => {
                self.forget_tab(executor_id, tab_id);
                BrowserStreamServerMessage::BrowserTabClosed {
                    executor_id: executor_id.to_owned(),
                    runtime_id: runtime_id.clone(),
                    tab_id: tab_id.clone(),
                    reason: *reason,
                }
            }
        };
        self.publish(&message);
    }

    fn forget_tab(&self, executor_id: &str, tab_id: &str) {
        let entry = self.entries.borrow().get(executor_id).cloned();
        if let Some(entry) = entry {
            entry.watched.borrow_mut().shift_remove(tab_id);
        }
        let key = (executor_id.to_owned(), tab_id.to_owned());
        for viewer in self.viewers.borrow().values() {
            viewer.tabs.borrow_mut().shift_remove(&key);
        }
    }

    fn route_frame(&self, executor_id: &str, frame: &BrowserFrame) {
        let key = (executor_id.to_owned(), frame.tab_id.clone());
        let watching: Vec<Rc<Viewer>> = self
            .viewers
            .borrow()
            .values()
            .filter(|viewer| viewer.tabs.borrow().contains_key(&key))
            .cloned()
            .collect();
        if watching.is_empty() {
            return;
        }
        let Ok(bytes) = serde_json::to_vec(&BrowserStreamServerMessage::frame(executor_id, frame))
        else {
            return;
        };
        let bytes = Bytes::from(bytes);
        for viewer in watching {
            if let Some(slot) = viewer.tabs.borrow_mut().get_mut(&key) {
                slot.pending = Some((frame.seq, bytes.clone()));
            }
            viewer.flush(&key);
        }
    }

    pub(crate) async fn message(
        self: &Rc<Self>,
        socket: &Rc<PrimaryPeer>,
        message: Option<BrowserStreamClientMessage>,
    ) {
        if !socket.is_open() {
            return;
        }
        let Some(message) = message else {
            send(
                socket,
                &BrowserStreamServerMessage::BrowserError {
                    executor_id: None,
                    tab_id: None,
                    code: ErrorCode::VALIDATION_FAILED.as_str().to_owned(),
                    message: "Invalid browser stream message.".to_owned(),
                },
            );
            return;
        };
        if socket.principal_expired() {
            self.closed(socket);
            send(
                socket,
                &BrowserStreamServerMessage::BrowserError {
                    executor_id: None,
                    tab_id: None,
                    code: ErrorCode::AUTH_SESSION_INVALID.as_str().to_owned(),
                    message: "The browser session expired. Sign in again to use browser tabs."
                        .to_owned(),
                },
            );
            return;
        }
        let (executor_id, tab_id) = message_target(&message);
        if !valid_executor_id(executor_id)
            || (BrowserTabTarget {
                runtime_id: None,
                tab_id: tab_id.to_owned(),
            })
            .validate()
            .is_err()
        {
            send(
                socket,
                &BrowserStreamServerMessage::BrowserError {
                    executor_id: None,
                    tab_id: None,
                    code: ErrorCode::VALIDATION_FAILED.as_str().to_owned(),
                    message: "The browser stream message names no valid executor and tab."
                        .to_owned(),
                },
            );
            return;
        }
        let viewer = self.viewer(socket);
        match message {
            BrowserStreamClientMessage::BrowserWatch {
                executor_id,
                runtime_id,
                tab_id,
            } => {
                self.watch(socket, &viewer, executor_id, runtime_id, tab_id)
                    .await;
            }
            BrowserStreamClientMessage::BrowserUnwatch {
                executor_id,
                tab_id,
            } => self.unwatch(&viewer, &executor_id, &tab_id).await,
            BrowserStreamClientMessage::BrowserFrameAck {
                executor_id,
                tab_id,
                seq,
            } => {
                let key = (executor_id, tab_id);
                if let Some(slot) = viewer.tabs.borrow_mut().get_mut(&key)
                    && slot.in_flight.is_some_and(|(sent, _)| sent <= seq)
                {
                    slot.in_flight = None;
                }
                viewer.flush(&key);
            }
            BrowserStreamClientMessage::BrowserInput {
                executor_id,
                runtime_id,
                tab_id,
                event,
            } => {
                let result = async {
                    self.service(&executor_id)
                        .await?
                        .input(BrowserInputRequest {
                            target: BrowserTabTarget {
                                runtime_id,
                                tab_id: tab_id.clone(),
                            },
                            event,
                        })
                        .await
                }
                .await;
                if let Err(error) = result {
                    send_error(socket, &executor_id, Some(&tab_id), error.as_ref());
                }
            }
            BrowserStreamClientMessage::BrowserResize {
                executor_id,
                runtime_id,
                tab_id,
                viewport,
            } => {
                let result = async {
                    self.service(&executor_id)
                        .await?
                        .resize(BrowserResizeRequest {
                            target: BrowserTabTarget {
                                runtime_id,
                                tab_id: tab_id.clone(),
                            },
                            viewport,
                        })
                        .await
                }
                .await;
                if let Err(error) = result {
                    send_error(socket, &executor_id, Some(&tab_id), error.as_ref());
                }
            }
        }
    }

    async fn watch(
        self: &Rc<Self>,
        socket: &Rc<PrimaryPeer>,
        viewer: &Rc<Viewer>,
        executor_id: String,
        runtime_id: Option<String>,
        tab_id: String,
    ) {
        let key = (executor_id.clone(), tab_id.clone());
        if viewer.tabs.borrow().contains_key(&key) {
            return;
        }
        viewer
            .tabs
            .borrow_mut()
            .insert(key.clone(), ViewerTab::default());
        let still_watching = || viewer.tabs.borrow().contains_key(&key);
        let service = match self.service(&executor_id).await {
            Ok(service) => service,
            Err(error) => {
                viewer.tabs.borrow_mut().shift_remove(&key);
                send_error(socket, &executor_id, Some(&tab_id), error.as_ref());
                return;
            }
        };
        if !still_watching() {
            return;
        }
        *self
            .entry(&executor_id)
            .watched
            .borrow_mut()
            .entry(tab_id.clone())
            .or_default() += 1;
        let mut request = watch_request(&tab_id, true);
        request.target.runtime_id = runtime_id;
        let Some(frames) = self.frame_sink(&executor_id) else {
            self.unwatch(viewer, &executor_id, &tab_id).await;
            return;
        };
        let result = service.watch(request, Rc::clone(&frames)).await;
        if let Err(error) = result {
            self.unwatch(viewer, &executor_id, &tab_id).await;
            send_error(socket, &executor_id, Some(&tab_id), error.as_ref());
            return;
        }
        let unwatched = self
            .entries
            .borrow()
            .get(&executor_id)
            .is_none_or(|entry| !entry.watched.borrow().contains_key(&tab_id));
        if !still_watching() && unwatched {
            let _ = service.watch(watch_request(&tab_id, false), frames).await;
        }
    }

    async fn unwatch(&self, viewer: &Rc<Viewer>, executor_id: &str, tab_id: &str) {
        let key = (executor_id.to_owned(), tab_id.to_owned());
        if viewer.tabs.borrow_mut().shift_remove(&key).is_none() {
            return;
        }
        self.release_watch(executor_id, tab_id).await;
    }

    async fn release_watch(&self, executor_id: &str, tab_id: &str) {
        let Some(entry) = self.entries.borrow().get(executor_id).cloned() else {
            return;
        };
        let last = {
            let mut watched = entry.watched.borrow_mut();
            match watched.get_mut(tab_id) {
                Some(count) if *count > 1 => {
                    *count -= 1;
                    false
                }
                Some(_) => {
                    watched.shift_remove(tab_id);
                    true
                }
                None => false,
            }
        };
        let service = entry.service.borrow().clone();
        let frames = entry.sink.borrow().clone();
        if let (true, Some(service), Some(frames)) = (last, service, frames) {
            let _ = service.watch(watch_request(tab_id, false), frames).await;
        }
    }

    fn frame_sink(&self, executor_id: &str) -> Option<Rc<dyn BrowserFrameSink>> {
        let entry = self.entries.borrow().get(executor_id).cloned()?;
        let sink = entry.sink.borrow().clone()?;
        Some(sink)
    }

    fn viewer(&self, socket: &Rc<PrimaryPeer>) -> Rc<Viewer> {
        Rc::clone(
            self.viewers
                .borrow_mut()
                .entry(Rc::as_ptr(socket))
                .or_insert_with(|| {
                    Rc::new(Viewer {
                        socket: Rc::downgrade(socket),
                        tabs: RefCell::default(),
                    })
                }),
        )
    }

    pub(crate) fn closed(self: &Rc<Self>, socket: &Rc<PrimaryPeer>) {
        let Some(viewer) = self.viewers.borrow_mut().remove(&Rc::as_ptr(socket)) else {
            return;
        };
        let keys: Vec<(String, String)> = viewer.tabs.borrow().keys().cloned().collect();
        viewer.tabs.borrow_mut().clear();
        let hub = Rc::clone(self);
        spawn_local(async move {
            for (executor_id, tab_id) in keys {
                hub.release_watch(&executor_id, &tab_id).await;
            }
        });
    }

    pub(crate) fn drained(&self, socket: &Rc<PrimaryPeer>) {
        let viewer = self.viewers.borrow().get(&Rc::as_ptr(socket)).cloned();
        if let Some(viewer) = viewer {
            let keys: Vec<(String, String)> = viewer.tabs.borrow().keys().cloned().collect();
            for key in keys {
                viewer.flush(&key);
            }
        }
    }
}

impl Viewer {
    fn flush(self: &Rc<Self>, key: &(String, String)) {
        let Some(socket) = self.socket.upgrade() else {
            return;
        };
        let mut tabs = self.tabs.borrow_mut();
        let Some(slot) = tabs.get_mut(key) else {
            return;
        };
        if let Some((_, sent)) = slot.in_flight
            && sent.elapsed() < FRAME_ACK_TIMEOUT
        {
            if slot.pending.is_some() {
                let viewer = Rc::downgrade(self);
                let key = key.clone();
                let due = sent + FRAME_ACK_TIMEOUT;
                spawn_local(async move {
                    tokio::time::sleep_until(due).await;
                    if let Some(viewer) = viewer.upgrade() {
                        viewer.flush(&key);
                    }
                });
            }
            return;
        }
        let Some((seq, bytes)) = slot.pending.take() else {
            return;
        };
        if !socket.has_room_for(bytes.len()) {
            slot.pending = Some((seq, bytes));
            return;
        }
        socket.send(bytes);
        slot.in_flight = Some((seq, Instant::now()));
    }
}

fn watch_request(tab_id: &str, watching: bool) -> BrowserWatchRequest {
    BrowserWatchRequest {
        target: BrowserTabTarget {
            runtime_id: None,
            tab_id: tab_id.to_owned(),
        },
        watching,
    }
}

fn send(socket: &PrimaryPeer, message: &BrowserStreamServerMessage) {
    if let Ok(bytes) = serde_json::to_vec(message) {
        socket.send(Bytes::from(bytes));
    }
}

fn valid_executor_id(executor_id: &str) -> bool {
    parse_executor_id(&serde_json::Value::String(executor_id.to_owned())).is_some()
}

fn message_target(message: &BrowserStreamClientMessage) -> (&str, &str) {
    match message {
        BrowserStreamClientMessage::BrowserWatch {
            executor_id,
            tab_id,
            ..
        }
        | BrowserStreamClientMessage::BrowserUnwatch {
            executor_id,
            tab_id,
        }
        | BrowserStreamClientMessage::BrowserFrameAck {
            executor_id,
            tab_id,
            ..
        }
        | BrowserStreamClientMessage::BrowserInput {
            executor_id,
            tab_id,
            ..
        }
        | BrowserStreamClientMessage::BrowserResize {
            executor_id,
            tab_id,
            ..
        } => (executor_id, tab_id),
    }
}

fn send_error(
    socket: &PrimaryPeer,
    executor_id: &str,
    tab_id: Option<&str>,
    error: &(dyn std::error::Error + 'static),
) {
    let (code, message) = as_domain_error(error).map_or_else(
        || {
            (
                ErrorCode::BROWSER_UNAVAILABLE.as_str().to_owned(),
                error.to_string(),
            )
        },
        |domain: &DomainError| (domain.code.as_str().to_owned(), domain.message.clone()),
    );
    send(
        socket,
        &BrowserStreamServerMessage::BrowserError {
            executor_id: Some(executor_id.to_owned()),
            tab_id: tab_id.map(str::to_owned),
            code,
            message,
        },
    );
}

#[cfg(test)]
#[path = "browser_hub/tests.rs"]
mod tests;
