use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::rc::{Rc, Weak};
use std::time::Duration;

use base64::{Engine, engine::general_purpose::STANDARD};
use bytes::Bytes;
use garcon_base::subscription::Subscription;
use garcon_contract::browser::is_valid_browser_id as valid_id;
use garcon_contract::browser::{
    BROWSER_MAX_FRAME_BASE64_BYTES, BROWSER_MAX_JPEG_BYTES, BrowserEvent, BrowserFrame,
    BrowserHolder, BrowserInputEvent, BrowserInputRequest, BrowserMouseAction,
    BrowserPreviewHeader, BrowserResizeRequest, BrowserStreamClientMessage,
    BrowserStreamServerMessage, BrowserTabTarget, BrowserWatchRequest,
};
use garcon_contract::error_codes::ErrorCode;
use garcon_contract::executors::parse_executor_id;
use garcon_interface::errors::AgentIntegrationErrorCode;
use garcon_interface::errors::executor_disconnect::as_agent_call_error;
use garcon_interface::execution_runtime::ExecutorAvailability;
use garcon_interface::{
    browser::{BrowserEventSink, BrowserFrameSink, ExecutionBrowserService},
    domain_error::{DomainError, as_domain_error},
};
use garcon_remote_client::executor_manager::ExecutorManager;
use indexmap::IndexMap;
use tokio::task::spawn_local;

use crate::ws::PrimaryPeer;

pub const CONTROLLER_CONNECTION: &str = "controller";
const MAX_WATCHES: usize = 8;
const MAX_PENDING_INPUTS: usize = 64;

struct PendingInput {
    epoch: u64,
    socket: Weak<PrimaryPeer>,
    request: BrowserInputRequest,
}

#[derive(Default)]
struct InputQueue {
    pending: RefCell<VecDeque<PendingInput>>,
    epoch: Cell<u64>,
}

impl InputQueue {
    fn invalidate(&self) {
        self.epoch.set(self.epoch.get() + 1);
        self.pending.borrow_mut().clear();
    }

    fn enqueue(&self, mut input: PendingInput) -> bool {
        let mut pending = self.pending.borrow_mut();
        if let Some(last) = pending.back_mut()
            && Weak::ptr_eq(&last.socket, &input.socket)
            && last.request.target == input.request.target
        {
            match (&last.request.event, &mut input.request.event) {
                (
                    BrowserInputEvent::Mouse {
                        action: BrowserMouseAction::Move,
                        ..
                    },
                    BrowserInputEvent::Mouse {
                        action: BrowserMouseAction::Move,
                        ..
                    },
                ) => {
                    *last = input;
                    return true;
                }
                (
                    BrowserInputEvent::Wheel {
                        delta_x: before_x,
                        delta_y: before_y,
                        modifiers: before,
                        ..
                    },
                    BrowserInputEvent::Wheel {
                        delta_x,
                        delta_y,
                        modifiers,
                        ..
                    },
                ) if before == modifiers => {
                    let original = (*delta_x, *delta_y);
                    *delta_x += before_x;
                    *delta_y += before_y;
                    if input.request.event.validate().is_ok() {
                        *last = input;
                        return true;
                    }
                    if let BrowserInputEvent::Wheel {
                        delta_x, delta_y, ..
                    } = &mut input.request.event
                    {
                        (*delta_x, *delta_y) = original;
                    }
                }
                _ => {}
            }
        }
        if pending.len() >= MAX_PENDING_INPUTS {
            return false;
        }
        pending.push_back(input);
        true
    }
}

type Broadcast = Rc<dyn Fn(&Bytes)>;

struct ExecutorEntry {
    service: RefCell<Option<Rc<dyn ExecutionBrowserService>>>,
    sink: RefCell<Option<Rc<HubSink>>>,
    subscribing: tokio::sync::Mutex<()>,
    inputs: RefCell<HashMap<String, Weak<InputQueue>>>,
    readiness: Cell<u64>,
    subscribed_before: Cell<bool>,
    generation: Cell<u64>,
    watched: RefCell<IndexMap<String, WatchDemand>>,
    holders: RefCell<HashMap<String, BrowserHolder>>,
    runtime_id: RefCell<Option<String>>,
}

struct WatchDemand {
    frames: Rc<HubSink>,
    attempt: Option<Rc<()>>,
    latest: Rc<RefCell<Option<PreviewFrame>>>,
    viewers: usize,
    runtime_id: Option<String>,
}

impl WatchDemand {
    fn is_pending(&self, attempt: &Rc<()>) -> bool {
        self.attempt
            .as_ref()
            .is_some_and(|current| Rc::ptr_eq(current, attempt))
    }
}

impl ExecutorEntry {
    fn rejects_watch(&self, tab_id: &str, requested: Option<&str>) -> bool {
        let Some(requested) = requested else {
            return false;
        };
        self.watched
            .borrow()
            .get(tab_id)
            .and_then(|watch| watch.runtime_id.as_deref())
            .is_some_and(|id| id != requested)
            || self.service.borrow().is_some()
                && self
                    .runtime_id
                    .borrow()
                    .as_deref()
                    .is_some_and(|id| id != requested)
    }
}

#[derive(Default)]
struct ViewerTab {
    generation: Rc<()>,
    counted: bool,
    watch_id: String,
    socket: Weak<PrimaryPeer>,
    key: (String, String),
}

impl Drop for ViewerTab {
    fn drop(&mut self) {
        if self.counted
            && let Some(peer) = self.socket.upgrade()
        {
            peer.browser_preview.unwatch(&self.key);
        }
    }
}

struct Resize {
    executor_id: String,
    resize_id: String,
    request: BrowserResizeRequest,
    watch: Option<Weak<()>>,
}

struct ResizeQueue {
    entry: Rc<ExecutorEntry>,
    readiness: u64,
    pending: RefCell<Option<Resize>>,
}

impl ResizeQueue {
    fn retired(&self) -> bool {
        self.entry.readiness.get() != self.readiness
    }

    fn fail_retired(&self, socket: &PrimaryPeer, active: Resize) {
        active.unavailable(socket);
        if let Some(pending) = self.pending.take() {
            pending.unavailable(socket);
        }
    }
}

impl Resize {
    fn watch_retired(&self) -> bool {
        self.watch
            .as_ref()
            .is_some_and(|watch| watch.strong_count() == 0)
    }

    fn unavailable(self, socket: &PrimaryPeer) {
        self.reply(
            socket,
            Err(DomainError::new(
                ErrorCode::BROWSER_UNAVAILABLE,
                "The browser primary session is unavailable.",
                503,
                true,
            )
            .into()),
        );
    }

    fn superseded(self, socket: &PrimaryPeer) {
        self.reply(
            socket,
            Err(DomainError::new(
                ErrorCode::BROWSER_ACTION_FAILED,
                "Browser resize superseded.",
                422,
                false,
            )
            .into()),
        );
    }

    fn reply(self, socket: &PrimaryPeer, result: garcon_interface::resources::ExecutorResult<()>) {
        let Self {
            executor_id,
            resize_id,
            request,
            ..
        } = self;
        let BrowserTabTarget { runtime_id, tab_id } = request.target;
        let (code, message, retryable) = match result {
            Ok(()) => (None, None, false),
            Err(error) => {
                let domain = as_domain_error(error.as_ref());
                let code = domain.map_or(ErrorCode::BROWSER_UNAVAILABLE, |domain| domain.code);
                let message =
                    domain.map_or_else(|| error.to_string(), |domain| domain.message.clone());
                (
                    Some(code.as_str().to_owned()),
                    Some(message.chars().take(1024).collect()),
                    domain.is_none_or(|domain| domain.retryable)
                        || retry_subscription(error.as_ref()),
                )
            }
        };
        if socket.is_open() && !socket.principal_expired() {
            send(
                socket,
                &BrowserStreamServerMessage::BrowserResizeResult {
                    executor_id,
                    runtime_id,
                    tab_id,
                    resize_id,
                    ok: code.is_none(),
                    code,
                    message,
                    retryable,
                },
            );
        }
    }
}

type ResizeTarget = (String, String, Option<String>);

struct Viewer {
    resizes: RefCell<HashMap<ResizeTarget, Weak<ResizeQueue>>>,
    expiry: Option<tokio::task::AbortHandle>,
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

#[derive(Clone)]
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

pub(crate) struct PreviewFrame {
    pub(crate) runtime_id: String,
    pub(crate) seq: u64,
    tab_id: String,
    width: u32,
    height: u32,
    viewport_width: f64,
    viewport_height: f64,
    jpeg: Bytes,
}

impl PreviewFrame {
    pub(crate) fn decode(frame: &BrowserFrame) -> Option<Self> {
        if !(1..=BROWSER_MAX_FRAME_BASE64_BYTES).contains(&frame.data_base64.len())
            || ![frame.viewport_width, frame.viewport_height]
                .into_iter()
                .all(|v| v.is_finite() && v >= 0.)
        {
            return None;
        }
        let jpeg = STANDARD.decode(&frame.data_base64).ok()?;
        if !(1..=BROWSER_MAX_JPEG_BYTES).contains(&jpeg.len()) {
            return None;
        }
        Some(Self {
            runtime_id: frame.runtime_id.clone(),
            seq: frame.seq,
            tab_id: frame.tab_id.clone(),
            width: frame.width,
            height: frame.height,
            viewport_width: frame.viewport_width,
            viewport_height: frame.viewport_height,
            jpeg: jpeg.into(),
        })
    }
    pub(crate) fn for_watch(&self, executor_id: &str, watch_id: &str) -> Option<Vec<u8>> {
        BrowserPreviewHeader::BrowserFrame {
            executor_id: executor_id.into(),
            runtime_id: self.runtime_id.clone(),
            tab_id: self.tab_id.clone(),
            watch_id: watch_id.into(),
            seq: self.seq,
            width: self.width,
            height: self.height,
            viewport_width: self.viewport_width,
            viewport_height: self.viewport_height,
        }
        .encode(&self.jpeg)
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
        let inventory = service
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
        let replaced = entry
            .runtime_id
            .borrow()
            .as_ref()
            .is_some_and(|id| id != &inventory.runtime_id);
        let retired: Vec<_> = entry
            .watched
            .borrow()
            .keys()
            .filter(|tab| replaced || !inventory.tabs.iter().any(|item| &item.tab_id == *tab))
            .cloned()
            .collect();
        for tab in retired {
            self.forget_tab(executor_id, &tab);
        }
        entry.service.replace(Some(Rc::clone(&service)));
        entry.runtime_id.replace(Some(inventory.runtime_id));
        entry.holders.replace(
            inventory
                .tabs
                .into_iter()
                .map(|tab| (tab.tab_id, tab.holder))
                .collect(),
        );
        entry.sink.replace(Some(Rc::clone(&sink)));
        drop(_subscribing);
        if entry.subscribed_before.replace(true) {
            self.publish(&BrowserStreamServerMessage::BrowserRuntimeChanged {
                executor_id: executor_id.to_owned(),
            });
        }
        let watched: Vec<_> = entry
            .watched
            .borrow_mut()
            .iter_mut()
            .map(|(tab, demand)| {
                let attempt = Rc::new(());
                demand.attempt = Some(attempt.clone());
                demand.frames = Rc::new(sink.as_ref().clone());
                (tab.clone(), attempt)
            })
            .collect();
        if !watched.is_empty() {
            let service = service.clone();
            spawn_local(async move {
                let generation = sink.generation;
                for (tab_id, attempt) in watched {
                    if entry.generation.get() != generation {
                        break;
                    }
                    let Some((runtime_id, frames)) = entry
                        .watched
                        .borrow()
                        .get(&tab_id)
                        .filter(|demand| demand.is_pending(&attempt))
                        .map(|demand| (demand.runtime_id.clone(), demand.frames.clone()))
                    else {
                        continue;
                    };
                    let mut request = watch_request(&tab_id, true);
                    request.target.runtime_id = runtime_id;
                    let rewatched = service.watch(request.clone(), frames).await;
                    if entry.generation.get() != generation {
                        break;
                    }
                    if !entry.watched.borrow().contains_key(&tab_id) {
                        request.watching = false;
                        let _ = service.watch(request, sink.clone()).await;
                        continue;
                    }
                    if let Some(hub) = sink.hub.upgrade() {
                        hub.settle_watch(&sink.executor_id, &tab_id, &attempt, rewatched, None);
                    }
                }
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
                        inputs: RefCell::default(),
                        readiness: Cell::default(),
                        subscribed_before: Cell::new(false),
                        generation: Cell::new(0),
                        watched: RefCell::default(),
                        holders: RefCell::default(),
                        runtime_id: RefCell::default(),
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
        if let Some(entry) = self.entries.borrow().get(executor_id) {
            entry.readiness.set(entry.readiness.get() + 1);
            for queue in entry.inputs.borrow().values().filter_map(Weak::upgrade) {
                queue.invalidate();
            }
        }
        match availability {
            ExecutorAvailability::Ready => self.subscribe_later(executor_id.to_owned()),
            ExecutorAvailability::Reconnecting | ExecutorAvailability::Offline => {
                let entry = self.entries.borrow().get(executor_id).cloned();
                if let Some(entry) = entry {
                    for demand in entry.watched.borrow_mut().values_mut() {
                        demand.attempt.take();
                    }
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
        let hub = Rc::downgrade(self);
        let entry = self.entry(&executor_id);
        let ready = entry.readiness.get();
        spawn_local(async move {
            let mut delay = Duration::from_millis(100);
            while entry.readiness.get() == ready {
                let Some(current) = hub.upgrade() else {
                    return;
                };
                if !current.executors.is_ready(&executor_id) {
                    return;
                }
                let Err(error) = current.service(&executor_id).await else {
                    return;
                };
                if !retry_subscription(error.as_ref()) {
                    return;
                }
                drop(current);
                tokio::time::sleep(delay).await;
                delay = (delay * 2).min(Duration::from_secs(2));
            }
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
                let previous = self.entries.borrow().get(executor_id).and_then(|entry| {
                    entry
                        .holders
                        .borrow_mut()
                        .insert(tab.tab_id.clone(), tab.holder)
                });
                if tab.holder != BrowserHolder::User
                    && previous.is_some_and(|holder| holder != tab.holder)
                {
                    self.invalidate_input(executor_id, &tab.tab_id);
                }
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

    fn invalidate_input(&self, executor_id: &str, tab_id: &str) {
        if let Some(entry) = self.entries.borrow().get(executor_id)
            && let Some(queue) = entry.inputs.borrow().get(tab_id).and_then(Weak::upgrade)
        {
            queue.invalidate();
        }
    }

    fn forget_tab(&self, executor_id: &str, tab_id: &str) {
        self.invalidate_input(executor_id, tab_id);
        let entry = self.entries.borrow().get(executor_id).cloned();
        if let Some(entry) = entry {
            entry.holders.borrow_mut().remove(tab_id);
            entry.watched.borrow_mut().shift_remove(tab_id);
        }
        let key = (executor_id.to_owned(), tab_id.to_owned());
        for viewer in self.viewers.borrow().values() {
            viewer
                .resizes
                .borrow_mut()
                .retain(|(executor, tab, _), _| executor != executor_id || tab != tab_id);
            viewer.tabs.borrow_mut().shift_remove(&key);
        }
    }

    fn route_frame(&self, executor_id: &str, frame: &BrowserFrame) {
        let key = (executor_id.to_owned(), frame.tab_id.clone());
        let Some(entry) = self.entries.borrow().get(executor_id).cloned() else {
            return;
        };
        let watched = entry.watched.borrow();
        let Some(demand) = watched.get(&frame.tab_id) else {
            return;
        };
        if demand.runtime_id.as_deref() != Some(&frame.runtime_id)
            || entry.runtime_id.borrow().as_deref() != Some(&frame.runtime_id)
            || frame.seq > 9_007_199_254_740_991
            || demand
                .latest
                .borrow()
                .as_ref()
                .is_some_and(|last| last.seq >= frame.seq)
            || !valid_id(&frame.runtime_id)
        {
            return;
        }
        let Some(encoded) = PreviewFrame::decode(frame) else {
            return;
        };
        demand.latest.replace(Some(encoded));
        for viewer in self.viewers.borrow().values() {
            if viewer
                .tabs
                .borrow()
                .get(&key)
                .is_some_and(|slot| slot.counted)
                && let Some(peer) = viewer.socket.upgrade()
            {
                peer.browser_preview.offer();
            }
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
        if let BrowserStreamClientMessage::BrowserResize {
            executor_id,
            runtime_id,
            tab_id,
            resize_id,
            viewport,
        } = message
        {
            let target = BrowserTabTarget {
                runtime_id: runtime_id.clone(),
                tab_id: tab_id.clone(),
            };
            if !valid_executor_id(&executor_id)
                || !valid_id(&resize_id)
                || target.validate().is_err()
            {
                send(
                    socket,
                    &BrowserStreamServerMessage::BrowserError {
                        executor_id: None,
                        tab_id: None,
                        code: ErrorCode::VALIDATION_FAILED.as_str().into(),
                        message: "Invalid browser resize target.".into(),
                    },
                );
                return;
            }
            let viewer = self.viewer(socket);
            let watch = viewer
                .tabs
                .borrow()
                .get(&(executor_id.clone(), tab_id))
                .map(|slot| Rc::downgrade(&slot.generation));
            self.resize(
                socket,
                &viewer,
                Resize {
                    executor_id,
                    resize_id,
                    request: BrowserResizeRequest { target, viewport },
                    watch,
                },
            )
            .await;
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
                watch_id,
            } => {
                self.watch(socket, &viewer, executor_id, runtime_id, tab_id, watch_id)
                    .await;
            }
            BrowserStreamClientMessage::BrowserUnwatch {
                executor_id,
                tab_id,
                watch_id,
            } => {
                if viewer
                    .tabs
                    .borrow()
                    .get(&(executor_id.clone(), tab_id.clone()))
                    .is_some_and(|slot| slot.watch_id == watch_id)
                {
                    self.unwatch(&viewer, &executor_id, &tab_id).await;
                }
            }
            BrowserStreamClientMessage::BrowserInput {
                executor_id,
                runtime_id,
                tab_id,
                event,
            } => {
                if let Err(error) = self.executors.require_executor(&executor_id) {
                    send_error(socket, &executor_id, Some(&tab_id), &error);
                    return;
                }
                let entry = self.entry(&executor_id);
                let (queue, drain) = {
                    let mut inputs = entry.inputs.borrow_mut();
                    inputs.retain(|_, queue| queue.strong_count() > 0);
                    let existing = inputs.get(&tab_id).and_then(Weak::upgrade);
                    let drain = existing.is_none();
                    let queue = existing.unwrap_or_default();
                    inputs.insert(tab_id.clone(), Rc::downgrade(&queue));
                    (queue, drain)
                };
                if !queue.enqueue(PendingInput {
                    epoch: queue.epoch.get(),
                    socket: Rc::downgrade(socket),
                    request: BrowserInputRequest {
                        target: BrowserTabTarget {
                            runtime_id,
                            tab_id: tab_id.clone(),
                        },
                        event,
                    },
                }) {
                    send_error(
                        socket,
                        &executor_id,
                        Some(&tab_id),
                        &DomainError::new(
                            ErrorCode::EXECUTOR_BUSY,
                            "Too much input is waiting for this tab.",
                            503,
                            true,
                        ),
                    );
                    return;
                }
                if !drain {
                    return;
                }
                loop {
                    let Some(input) = queue.pending.borrow_mut().pop_front() else {
                        break;
                    };
                    let Some(socket) = input.socket.upgrade() else {
                        continue;
                    };
                    let result = async {
                        let service = self.service(&executor_id).await?;
                        if input.epoch != queue.epoch.get()
                            || socket.principal_expired()
                            || !socket.is_open()
                        {
                            return Ok(());
                        }
                        service.input(input.request).await
                    }
                    .await;
                    if let Err(error) = result {
                        send_error(&socket, &executor_id, Some(&tab_id), error.as_ref());
                    }
                }
            }
            BrowserStreamClientMessage::BrowserResize { .. } => {}
        }
    }

    async fn resize(
        self: &Rc<Self>,
        socket: &Rc<PrimaryPeer>,
        viewer: &Viewer,
        mut active: Resize,
    ) {
        if active.request.viewport.validate().is_err() {
            active.reply(
                socket,
                Err(DomainError::new_validation("Invalid browser resize.").into()),
            );
            return;
        }
        if !self.executors.is_ready(&active.executor_id) {
            active.unavailable(socket);
            return;
        }
        let key = (
            active.executor_id.clone(),
            active.request.target.tab_id.clone(),
            active.request.target.runtime_id.clone(),
        );
        let queue = {
            let mut queues = viewer.resizes.borrow_mut();
            queues.retain(|_, queue| queue.upgrade().is_some_and(|queue| !queue.retired()));
            if let Some(queue) = queues.get(&key).and_then(Weak::upgrade) {
                if let Some(old) = queue.pending.replace(Some(active)) {
                    old.superseded(socket);
                }
                return;
            }
            if queues.len() >= MAX_WATCHES {
                active.reply(
                    socket,
                    Err(DomainError::new(
                        ErrorCode::EXECUTOR_BUSY,
                        "Too many pending browser resizes.",
                        503,
                        true,
                    )
                    .into()),
                );
                return;
            }
            let entry = self.entry(&active.executor_id);
            let queue = Rc::new(ResizeQueue {
                readiness: entry.readiness.get(),
                entry,
                pending: RefCell::default(),
            });
            queues.insert(key.clone(), Rc::downgrade(&queue));
            queue
        };
        let current = || {
            viewer
                .resizes
                .borrow()
                .get(&key)
                .is_some_and(|entry| entry.ptr_eq(&Rc::downgrade(&queue)))
        };
        loop {
            let service = self.service(&active.executor_id).await;
            if !socket.is_open() || socket.principal_expired() {
                return;
            }
            if queue.retired() {
                queue.fail_retired(socket, active);
                return;
            }
            if let Some(next) = queue.pending.take() {
                active.superseded(socket);
                active = next;
            }
            if !current() || active.watch_retired() {
                active.superseded(socket);
                return;
            }
            let result = match service {
                Err(error) => Err(error),
                Ok(_)
                    if active.request.target.runtime_id.as_ref().is_some_and(|id| {
                        self.entry(&active.executor_id).runtime_id.borrow().as_ref() != Some(id)
                    }) =>
                {
                    Err(DomainError::new(
                        ErrorCode::BROWSER_RUNTIME_CHANGED,
                        "The browser runtime changed. List tabs again.",
                        409,
                        false,
                    )
                    .into())
                }
                Ok(service) => service.resize(active.request.clone()).await,
            };
            if queue.retired() {
                queue.fail_retired(socket, active);
                return;
            }
            active.reply(socket, result);
            let Some(next) = queue.pending.take() else {
                return;
            };
            if !current() || next.watch_retired() || !socket.is_open() || socket.principal_expired()
            {
                next.superseded(socket);
                return;
            }
            active = next;
        }
    }

    async fn watch(
        self: &Rc<Self>,
        socket: &Rc<PrimaryPeer>,
        viewer: &Rc<Viewer>,
        executor_id: String,
        runtime_id: Option<String>,
        tab_id: String,
        watch_id: String,
    ) {
        let key = (executor_id.clone(), tab_id.clone());
        let reject_stale = || {
            let stale = self
                .entries
                .borrow()
                .get(&executor_id)
                .is_some_and(|entry| entry.rejects_watch(&tab_id, runtime_id.as_deref()));
            if stale {
                send_error(
                    socket,
                    &executor_id,
                    Some(&tab_id),
                    &DomainError::new(
                        ErrorCode::BROWSER_RUNTIME_CHANGED,
                        "The browser runtime changed. List tabs again.",
                        409,
                        false,
                    ),
                );
            }
            stale
        };
        if reject_stale() {
            return;
        }
        if !valid_id(&watch_id)
            || runtime_id.as_deref().is_some_and(|id| !valid_id(id))
            || (viewer.tabs.borrow().len() >= MAX_WATCHES
                && !viewer.tabs.borrow().contains_key(&key))
        {
            send_error(
                socket,
                &executor_id,
                Some(&tab_id),
                &DomainError::new(
                    ErrorCode::VALIDATION_FAILED,
                    "Invalid browser watch or watch limit exceeded.",
                    422,
                    false,
                ),
            );
            return;
        }
        if let Some(slot) = viewer.tabs.borrow_mut().get_mut(&key) {
            if slot.watch_id == watch_id {
                return;
            }
            if slot.counted {
                slot.generation = Rc::new(());
                slot.watch_id.clone_from(&watch_id);
                if let Some(demand) = self.entry(&executor_id).watched.borrow().get(&tab_id) {
                    socket
                        .browser_preview
                        .watch(key, watch_id, demand.latest.clone());
                }
                return;
            }
        }
        let slot = ViewerTab {
            watch_id: watch_id.clone(),
            socket: Rc::downgrade(socket),
            key: key.clone(),
            generation: Rc::new(()),
            counted: false,
        };
        let generation = Rc::downgrade(&slot.generation);
        viewer.tabs.borrow_mut().insert(key.clone(), slot);
        let still_watching = || generation.strong_count() != 0;
        let mut delay = Duration::from_millis(100);
        let service = loop {
            match self.service(&executor_id).await {
                Ok(service) => break service,
                Err(error) => {
                    if !still_watching() {
                        return;
                    }
                    if retry_subscription(error.as_ref()) && self.executors.is_ready(&executor_id) {
                        tokio::time::sleep(delay).await;
                        if !still_watching() {
                            return;
                        }
                        if socket.principal_expired() || !socket.is_open() {
                            self.closed(socket);
                            return;
                        }
                        delay = (delay * 2).min(Duration::from_secs(2));
                        continue;
                    }
                    viewer.tabs.borrow_mut().shift_remove(&key);
                    send_error(socket, &executor_id, Some(&tab_id), error.as_ref());
                    return;
                }
            }
        };
        if socket.principal_expired() || !socket.is_open() {
            self.closed(socket);
            return;
        }
        if !still_watching() {
            return;
        }
        if reject_stale() {
            viewer.tabs.borrow_mut().shift_remove(&key);
            return;
        }
        let entry = self.entry(&executor_id);
        let runtime_id = runtime_id.or_else(|| entry.runtime_id.borrow().clone());
        let Some(sink) = entry.sink.borrow().clone() else {
            viewer.tabs.borrow_mut().shift_remove(&key);
            return;
        };
        viewer.tabs.borrow_mut()[&key].counted = true;
        let attempt = Rc::new(());
        let frames = {
            let mut watched = entry.watched.borrow_mut();
            let demand = watched
                .entry(tab_id.clone())
                .or_insert_with(|| WatchDemand {
                    frames: Rc::new(sink.as_ref().clone()),
                    attempt: Some(attempt.clone()),
                    viewers: 0,
                    runtime_id: runtime_id.clone(),
                    latest: Rc::default(),
                });
            demand.viewers += 1;
            socket
                .browser_preview
                .watch(key.clone(), watch_id, demand.latest.clone());
            if demand.viewers > 1 {
                return;
            }
            demand.frames.clone()
        };
        let mut request = watch_request(&tab_id, true);
        request.target.runtime_id = runtime_id;
        let generation = entry.generation.get();
        let result = service.watch(request, frames.clone()).await;
        if socket.principal_expired() || !socket.is_open() {
            self.closed(socket);
        }
        if entry.generation.get() != generation {
            return;
        }
        if !entry.watched.borrow().contains_key(&tab_id) {
            let _ = service.watch(watch_request(&tab_id, false), frames).await;
            return;
        }
        self.settle_watch(&executor_id, &tab_id, &attempt, result, None);
    }

    fn settle_watch(
        self: &Rc<Self>,
        executor_id: &str,
        tab_id: &str,
        attempt: &Rc<()>,
        result: garcon_interface::resources::ExecutorResult<()>,
        retry_delay: Option<Duration>,
    ) {
        let Some(entry) = self.entries.borrow().get(executor_id).cloned() else {
            return;
        };
        {
            let mut watched = entry.watched.borrow_mut();
            let Some(demand) = watched
                .get_mut(tab_id)
                .filter(|demand| demand.is_pending(attempt))
            else {
                return;
            };
            demand.attempt = None;
        }
        if let Err(error) = result {
            let transient = as_domain_error(error.as_ref()).map_or_else(
                || as_agent_call_error(error.as_ref()).is_some(),
                |domain| {
                    domain.retryable
                        && domain.code != ErrorCode::BROWSER_TAB_NOT_FOUND
                        && domain.code != ErrorCode::BROWSER_RUNTIME_CHANGED
                },
            );
            if !transient || retry_delay.is_none() {
                let key = (executor_id.to_owned(), tab_id.to_owned());
                for viewer in self.viewers.borrow().values() {
                    if !viewer
                        .tabs
                        .borrow()
                        .get(&key)
                        .is_some_and(|slot| slot.counted)
                    {
                        continue;
                    }
                    if !transient {
                        viewer.tabs.borrow_mut().shift_remove(&key);
                    }
                    if let Some(socket) = viewer.socket.upgrade()
                        && socket.is_open()
                        && !socket.principal_expired()
                    {
                        send_error(&socket, executor_id, Some(tab_id), error.as_ref());
                    }
                }
            }
            if transient {
                let delay = retry_delay.unwrap_or(Duration::from_millis(100));
                let next = Rc::new(());
                if let Some(demand) = entry.watched.borrow_mut().get_mut(tab_id) {
                    demand.attempt = Some(next.clone());
                }
                let hub = Rc::downgrade(self);
                let generation = entry.generation.get();
                let executor_id = executor_id.to_owned();
                let tab_id = tab_id.to_owned();
                spawn_local(async move {
                    tokio::time::sleep(delay).await;
                    if entry.generation.get() != generation {
                        return;
                    }
                    let Some((runtime, frames)) = entry
                        .watched
                        .borrow()
                        .get(&tab_id)
                        .filter(|demand| demand.is_pending(&next))
                        .map(|demand| (demand.runtime_id.clone(), demand.frames.clone()))
                    else {
                        return;
                    };
                    let Some(service) = entry.service.borrow().clone() else {
                        return;
                    };
                    let mut request = watch_request(&tab_id, true);
                    request.target.runtime_id = runtime;
                    let result = service.watch(request, frames).await;
                    if entry.generation.get() != generation {
                        return;
                    }
                    if !entry.watched.borrow().contains_key(&tab_id) {
                        Self::stop_if_unwatched(entry, &tab_id).await;
                    } else if let Some(hub) = hub.upgrade() {
                        hub.settle_watch(
                            &executor_id,
                            &tab_id,
                            &next,
                            result,
                            Some((delay * 2).min(Duration::from_secs(2))),
                        );
                    }
                });
                return;
            }
            entry.watched.borrow_mut().shift_remove(tab_id);
            let generation = entry.generation.get();
            let retired = tab_id.to_owned();
            spawn_local(async move {
                if entry.generation.get() == generation {
                    Self::stop_if_unwatched(entry, &retired).await;
                }
            });
        }
    }

    async fn unwatch(&self, viewer: &Rc<Viewer>, executor_id: &str, tab_id: &str) {
        let key = (executor_id.to_owned(), tab_id.to_owned());
        if !viewer
            .tabs
            .borrow_mut()
            .shift_remove(&key)
            .is_some_and(|slot| slot.counted)
        {
            return;
        }
        if let Some(entry) = self.release_watch(executor_id, tab_id) {
            Self::stop_if_unwatched(entry, tab_id).await;
        }
    }

    fn release_watch(&self, executor_id: &str, tab_id: &str) -> Option<Rc<ExecutorEntry>> {
        let entry = self.entries.borrow().get(executor_id).cloned()?;
        let last = {
            let mut watched = entry.watched.borrow_mut();
            match watched.get_mut(tab_id) {
                Some(demand) if demand.viewers > 1 => {
                    demand.viewers -= 1;
                    false
                }
                Some(_) => {
                    watched.shift_remove(tab_id);
                    true
                }
                None => false,
            }
        };
        last.then_some(entry)
    }

    async fn stop_if_unwatched(entry: Rc<ExecutorEntry>, tab_id: &str) {
        if entry.watched.borrow().contains_key(tab_id) {
            return;
        }
        let service = entry.service.borrow().clone();
        let frames = entry.sink.borrow().clone();
        if let (Some(service), Some(frames)) = (service, frames) {
            let _ = service.watch(watch_request(tab_id, false), frames).await;
        }
    }

    fn viewer(self: &Rc<Self>, socket: &Rc<PrimaryPeer>) -> Rc<Viewer> {
        Rc::clone(
            self.viewers
                .borrow_mut()
                .entry(Rc::as_ptr(socket))
                .or_insert_with(|| {
                    let expiry = match &socket.principal {
                        crate::websocket_auth::BrowserPrincipal::Local => None,
                        crate::websocket_auth::BrowserPrincipal::Authenticated(claims) => {
                            let now = std::time::SystemTime::now()
                                .duration_since(std::time::UNIX_EPOCH)
                                .unwrap_or_default();
                            let delay =
                                Duration::from_millis(claims.expires_at_ms).saturating_sub(now);
                            let weak = Rc::downgrade(self);
                            let peer = Rc::downgrade(socket);
                            Some(
                                spawn_local(async move {
                                    tokio::time::sleep(delay).await;
                                    if let (Some(hub), Some(socket)) =
                                        (weak.upgrade(), peer.upgrade())
                                    {
                                        hub.closed(&socket);
                                    }
                                })
                                .abort_handle(),
                            )
                        }
                    };
                    Rc::new(Viewer {
                        resizes: RefCell::default(),
                        expiry,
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
        let keys: Vec<_> = viewer
            .tabs
            .borrow()
            .iter()
            .filter(|(_, slot)| slot.counted)
            .map(|(key, _)| key.clone())
            .collect();
        viewer.resizes.borrow_mut().clear();
        viewer.tabs.borrow_mut().clear();
        for (executor_id, tab_id) in keys {
            if let Some(entry) = self.release_watch(&executor_id, &tab_id) {
                let generation = entry.generation.get();
                spawn_local(async move {
                    if entry.generation.get() == generation {
                        Self::stop_if_unwatched(entry, &tab_id).await;
                    }
                });
            }
        }
    }
}

impl Drop for Viewer {
    fn drop(&mut self) {
        if let Some(expiry) = self.expiry.take() {
            expiry.abort();
        }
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

fn retry_subscription(error: &(dyn std::error::Error + 'static)) -> bool {
    as_domain_error(error)
        .is_some_and(|domain| domain.retryable || domain.code == ErrorCode::EXECUTOR_BUSY)
        || as_agent_call_error(error).is_some_and(|call| {
            call.retryable || call.code == AgentIntegrationErrorCode::EXECUTOR_BUSY
        })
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
mod tests;
