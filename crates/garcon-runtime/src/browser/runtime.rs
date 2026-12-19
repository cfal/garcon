use garcon_base::log::PhaseTimer;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::path::Path;
use std::path::PathBuf;
use std::rc::{Rc, Weak};
use std::time::Duration;

use async_trait::async_trait;
use garcon_contract::browser::{
    BROWSER_MAX_FRAME_BASE64_BYTES, BROWSER_MAX_TABS, BrowserActor, BrowserAutomationAction,
    BrowserAutomationRequest, BrowserAutomationResponse, BrowserCloseReason, BrowserCloseRequest,
    BrowserCloseResponse, BrowserControlAction, BrowserControlRequest, BrowserDialog,
    BrowserDialogKind, BrowserDialogRequest, BrowserEvent, BrowserFrame, BrowserHolder,
    BrowserInputEvent, BrowserInputRequest, BrowserList, BrowserNavigateRequest, BrowserNavigation,
    BrowserOpenRequest, BrowserOpener, BrowserResizeRequest, BrowserSitePermissionKind,
    BrowserTabResponse, BrowserTabTarget, BrowserViewport, BrowserWatchRequest,
    normalize_browser_url,
};
use garcon_interface::resources::{ExecutorCallOptions, ExecutorResult};
use garcon_interface::{
    browser::{BrowserCall, BrowserEventSink, BrowserFrameSink, ExecutionBrowserService},
    domain_error::{DomainError, as_domain_error},
};
use garcon_js::{Clock, clock::SystemClock};
use indexmap::IndexMap;
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};
use tokio::task::spawn_local;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;
use url::Url;

use super::cdp::{CdpConnection, CdpError, CdpEvent};
use super::downloads;
use super::errors;
use super::keys;
use super::launch::{self, BrowserProcess, LaunchOptions};
use super::select_picker;
use super::tab::{
    GarconWorld, IsolatedFrame, PendingTake, PickerInstall, PickerRegistration,
    SCREENCAST_QUALITIES, Tab,
};
use crate::ChildEnvironment;

const IDLE_SHUTDOWN: Duration = Duration::from_secs(60);
const ERROR_DOCUMENT: &str = "Chromium error document";
const AGENT_IDLE_SWEEP: Duration = Duration::from_secs(60);
const FRAME_ACK_SPACING: Duration = Duration::from_millis(50);
const FRAME_RETRY_DELAY: Duration = Duration::from_millis(100);
const AGENT_LOAD_WAIT: Duration = Duration::from_secs(15);
const SCREENCAST_REDUCTIONS: usize = 4;
const MAX_UNCLAIMED_SESSIONS: usize = 64;
const SCREENCAST_MAX_WIDTH: f64 = 1920.0;
const SCREENCAST_MAX_HEIGHT: f64 = 1200.0;
const ISOLATED_WORLD: &str = "garcon";
const SESSION_LIVENESS_CHECK: Duration = Duration::from_secs(1);
const PICKER_REGISTRATION_ATTEMPTS: u32 = 2;
const TITLE_BINDING: &str = "garconTitleChanged";
const MAX_TITLE_CHARS: usize = 500;
const TITLE_WATCH_SCRIPT: &str = "(() => {
  if (window.top !== window) return;
  const installed = document.garconTitleWatch;
  if (typeof installed === 'function') {
    installed();
    return;
  }
  let last;
  let observed = null;
  let root;
  let started = false;
  const report = () => {
    const title = document.title;
    if (title !== last) { last = title; globalThis.garconTitleChanged(title); }
  };
  const titles = new MutationObserver(report);
  const structure = new MutationObserver(() => refresh());
  const watchStructure = () => {
    const element = document.documentElement;
    if (element === root) return;
    root = element;
    structure.disconnect();
    structure.observe(document, { childList: true });
    if (element) structure.observe(element, { childList: true });
  };
  const observe = () => {
    const target = document.head || document.documentElement;
    if (target !== observed) {
      titles.disconnect();
      observed = target;
      if (target) titles.observe(target, { subtree: true, childList: true, characterData: true });
    }
    report();
  };
  const start = () => {
    started = true;
    observe();
  };
  const refresh = () => {
    watchStructure();
    if (started || document.readyState !== 'loading') start();
    else document.addEventListener('DOMContentLoaded', start, { once: true });
  };
  document.garconTitleWatch = refresh;
  refresh();
})();";

pub struct BrowserRuntimeOptions {
    pub runtime_id: String,
    pub environment: Option<ChildEnvironment>,
    pub clock: Rc<dyn Clock>,
    pub temp_root: PathBuf,
}

impl BrowserRuntimeOptions {
    pub fn new(runtime_id: impl Into<String>) -> Self {
        Self {
            runtime_id: runtime_id.into(),
            environment: None,
            clock: Rc::new(SystemClock),
            temp_root: std::env::temp_dir(),
        }
    }
}

pub(super) struct Browser {
    pub connection: Rc<CdpConnection>,
    process: BrowserProcess,
    pub generation: u64,
}

#[derive(Clone)]
pub struct BrowserRuntime(pub(super) Rc<Inner>);

struct PopupAuthority {
    epoch: u64,
    origin: String,
    holder: BrowserHolder,
    policy: Option<garcon_contract::browser::BrowserAgentPolicy>,
}

struct Attaching<'a> {
    runtime: &'a BrowserRuntime,
    session: String,
    attached: bool,
}

impl Drop for Attaching<'_> {
    fn drop(&mut self) {
        let mut state = self.runtime.0.state.borrow_mut();
        state.attaching.remove(&self.session);
        if !self.attached {
            state.unclaimed_pauses.remove(&self.session);
        }
    }
}

struct InitialContext {
    target: String,
    unique: Option<String>,
    number: Option<i64>,
    worlds: HashMap<String, GarconWorld>,
}

struct PendingOpen {
    runtime: BrowserRuntime,
    browser: Rc<Browser>,
    target: Option<String>,
    registered: Option<(Rc<Tab>, u64)>,
}

impl Drop for PendingOpen {
    fn drop(&mut self) {
        if self.registered.is_none() {
            self.runtime.0.state.borrow_mut().pending_opens -= 1;
        }
        if let Some(target) = self.target.take() {
            if let Some((tab, epoch)) = self.registered.take() {
                if tab.control_epoch() == epoch {
                    if tab.handoff().is_some() {
                        tab.ownership.borrow_mut().handoff = Some(PendingTake::DiscardFailedOpen);
                    } else {
                        self.runtime.discard_failed_open(&tab);
                    }
                }
                return;
            }
            self.browser
                .connection
                .notify(None, "Target.closeTarget", json!({"targetId":target}));
        }
        if self.runtime.tab_count() == 0 {
            self.runtime.schedule_idle_shutdown();
        }
    }
}

struct TakeGuard<'a> {
    runtime: &'a BrowserRuntime,
    tab: &'a Rc<Tab>,
}

impl Drop for TakeGuard<'_> {
    fn drop(&mut self) {
        if self.tab.finish_handoff() == Some(PendingTake::DiscardFailedOpen)
            && self.tab.holder() != BrowserHolder::User
        {
            self.runtime.discard_failed_open(self.tab);
        }
    }
}

#[derive(Default, PartialEq, Eq)]
enum RuntimePhase {
    #[default]
    Running,
    ShutDown,
}

#[derive(Default)]
pub(super) struct RuntimeState {
    phase: RuntimePhase,
    browser: Option<Rc<Browser>>,
    tabs: IndexMap<String, Rc<Tab>>,
    sessions: HashMap<String, String>,
    sinks: IndexMap<String, Rc<dyn BrowserEventSink>>,
    pub downloads: HashMap<String, downloads::PendingDownload>,
    pending_popups: HashSet<String>,
    pending_opens: usize,
    attached_pages: HashMap<String, String>,
    attaching: HashMap<String, InitialContext>,
    unclaimed_pauses: HashMap<String, Vec<Value>>,
    generation: u64,
    idle_generation: u64,
}

impl RuntimeState {
    fn retire_pending_attachments(&mut self) {
        self.attached_pages.clear();
        self.attaching.clear();
        self.unclaimed_pauses.clear();
    }
}

pub(super) struct Inner {
    pub options: BrowserRuntimeOptions,
    pub base_dir: PathBuf,
    pub state: RefCell<RuntimeState>,
    launching: tokio::sync::Mutex<()>,
}

impl BrowserRuntime {
    pub fn new(options: BrowserRuntimeOptions) -> BrowserRuntime {
        let base_dir = options
            .temp_root
            .join(format!("garcon-browser-{}", options.runtime_id));
        BrowserRuntime(Rc::new(Inner {
            options,
            base_dir,
            state: RefCell::default(),
            launching: tokio::sync::Mutex::new(()),
        }))
    }

    pub fn runtime_id(&self) -> &str {
        &self.0.options.runtime_id
    }

    pub fn shutdown(&self) {
        let (browser, tabs, sinks, launched) = {
            let mut state = self.0.state.borrow_mut();
            if state.phase == RuntimePhase::ShutDown {
                return;
            }
            state.phase = RuntimePhase::ShutDown;
            state.sessions.clear();
            state.retire_pending_attachments();
            (
                state.browser.take(),
                std::mem::take(&mut state.tabs),
                std::mem::take(&mut state.sinks),
                state.generation > 0,
            )
        };
        for tab in tabs.values() {
            retire_tab(browser.as_deref(), tab);
        }
        if let Some(browser) = browser {
            browser.process.terminate();
        }
        drop(tabs);
        drop(sinks);
        if launched {
            remove_dir_later(self.0.base_dir.clone());
        }
    }

    pub(super) fn now_ms(&self) -> i64 {
        self.0.options.clock.now_ms()
    }

    pub(super) fn browser(&self) -> Option<Rc<Browser>> {
        self.0
            .state
            .borrow()
            .browser
            .clone()
            .filter(|browser| !browser.connection.is_closed())
    }

    pub(super) fn tabs(&self) -> Vec<Rc<Tab>> {
        self.0.state.borrow().tabs.values().cloned().collect()
    }

    fn tab_count(&self) -> usize {
        let state = self.0.state.borrow();
        state.tabs.len() + state.pending_popups.len() + state.pending_opens
    }

    pub(super) async fn current_url(&self, tab: &Tab) -> Result<String, DomainError> {
        let info = self
            .connection(tab)?
            .call(
                None,
                "Target.getTargetInfo",
                json!({"targetId": tab.target_id}),
            )
            .await
            .map_err(errors::from_cdp)?;
        Ok(info["targetInfo"]["url"]
            .as_str()
            .unwrap_or_default()
            .to_owned())
    }

    pub(super) async fn authorized_document(
        &self,
        tab: &Tab,
        actor: &BrowserActor,
    ) -> Result<String, DomainError> {
        let tree = self
            .connection(tab)?
            .call(Some(&tab.session_id), "Page.getFrameTree", json!({}))
            .await
            .map_err(errors::from_cdp)?;
        let frame = &tree["frameTree"]["frame"];
        if frame["id"].as_str() != Some(tab.target_id.as_str()) {
            return Err(errors::action_failed(
                "The browser document changed during authorization.",
            ));
        }
        check_agent_access(actor, &document_origin(tab, frame))?;
        let mut url = unreachable_url(tab, frame)
            .or_else(|| frame["url"].as_str())
            .unwrap_or_default()
            .to_owned();
        url.push_str(frame["urlFragment"].as_str().unwrap_or_default());
        Ok(url)
    }

    fn tab(&self, target: &BrowserTabTarget) -> Result<Rc<Tab>, DomainError> {
        target.validate().map_err(errors::validation)?;
        if target
            .runtime_id
            .as_deref()
            .is_some_and(|runtime_id| runtime_id != self.runtime_id())
        {
            return Err(errors::runtime_changed());
        }
        self.0
            .state
            .borrow()
            .tabs
            .get(&target.tab_id)
            .cloned()
            .ok_or_else(|| errors::tab_not_found(&target.tab_id))
    }

    pub(super) fn connection(&self, tab: &Tab) -> Result<Rc<CdpConnection>, DomainError> {
        self.browser()
            .filter(|browser| browser.generation == tab.browser_generation && !tab.is_closed())
            .map(|browser| Rc::clone(&browser.connection))
            .ok_or_else(|| errors::tab_not_found(&tab.id))
    }

    fn snapshot_list(&self, available: bool, reason: Option<String>) -> BrowserList {
        BrowserList {
            runtime_id: self.runtime_id().to_owned(),
            available,
            unavailable_reason: reason,
            max_tabs: BROWSER_MAX_TABS as u32,
            tabs: self.tabs().iter().map(|tab| tab.snapshot()).collect(),
        }
    }

    async fn current_list(&self) -> BrowserList {
        if self.0.state.borrow().phase == RuntimePhase::ShutDown {
            return self.snapshot_list(false, Some("The executor is shutting down.".to_owned()));
        }
        if self.browser().is_some() {
            return self.snapshot_list(true, None);
        }
        match launch::discover(self.0.options.environment.clone()).await {
            Ok(_) => self.snapshot_list(true, None),
            Err(reason) => self.snapshot_list(false, Some(reason)),
        }
    }

    pub(super) fn emit(&self, event: &BrowserEvent) {
        let sinks: Vec<_> = self.0.state.borrow().sinks.values().cloned().collect();
        for sink in sinks {
            sink.send_event(event);
        }
    }

    pub(super) fn metadata_changed(&self, tab: &Rc<Tab>) {
        if !tab.delivery.borrow_mut().queue_metadata() {
            return;
        }
        let owner = Rc::downgrade(&self.0);
        let tab = Rc::downgrade(tab);
        spawn_local(async move {
            loop {
                tokio::time::sleep(Duration::from_millis(100)).await;
                let (Some(inner), Some(tab)) = (owner.upgrade(), tab.upgrade()) else {
                    return;
                };
                if !tab.delivery.borrow_mut().consume_metadata() || tab.is_closed() {
                    tab.delivery.borrow_mut().finish_metadata();
                    return;
                }
                let runtime = BrowserRuntime(inner);
                let event = BrowserEvent::TabUpdated {
                    runtime_id: runtime.runtime_id().to_owned(),
                    tab: tab.snapshot(),
                };
                let sinks: Vec<_> = runtime.0.state.borrow().sinks.values().cloned().collect();
                for sink in sinks {
                    if !sink.offer_metadata(&event) {
                        tab.delivery.borrow_mut().queue_metadata();
                    }
                }
                if tab.delivery.borrow_mut().finish_metadata() {
                    return;
                }
            }
        });
    }

    pub(super) fn emit_tab(&self, tab: &Tab) {
        tab.delivery.borrow_mut().consume_metadata();
        if tab.is_closed() {
            return;
        }
        self.emit(&BrowserEvent::TabUpdated {
            runtime_id: self.runtime_id().to_owned(),
            tab: tab.snapshot(),
        });
    }

    async fn ensure_browser(&self) -> Result<Rc<Browser>, DomainError> {
        let _launching = self.0.launching.lock().await;
        if self.0.state.borrow().phase == RuntimePhase::ShutDown {
            return Err(errors::unavailable("The executor is shutting down."));
        }
        if let Some(browser) = self.browser() {
            PhaseTimer::start("browser-worker", "reuse").finish("ok");
            return Ok(browser);
        }
        let environment = self.0.options.environment.clone();
        let executable = launch::discover(environment.clone())
            .await
            .map_err(errors::unavailable)?;
        prepare_private_dir(self.0.base_dir.clone())
            .await
            .map_err(|error| {
                errors::unavailable(format!(
                    "Could not prepare the browser's private directory: {error}"
                ))
            })?;
        let generation = self.0.state.borrow().generation + 1;
        self.0.state.borrow_mut().generation = generation;
        let profile = self.0.base_dir.join(format!("profile-{generation}"));
        let mut profile_guard = DirGuard(Some(profile.clone()));
        let downloads_dir = downloads::staging_dir(&self.0.base_dir, generation);
        let mut staging_guard = DirGuard(Some(downloads_dir.clone()));
        for directory in [&profile, &downloads_dir] {
            tokio::fs::create_dir_all(directory)
                .await
                .map_err(|error| {
                    errors::unavailable(format!("Could not prepare the browser profile: {error}"))
                })?;
        }
        let weak = Rc::downgrade(&self.0);
        let on_exit = Box::new(move || {
            if let Some(inner) = weak.upgrade() {
                BrowserRuntime(inner).browser_exited(generation);
            }
        });
        let no_sandbox = launch::sandbox_disabled(environment.as_ref());
        let (connection, process) = launch::launch(
            LaunchOptions {
                executable,
                user_data_dir: profile,
                no_sandbox,
                environment,
            },
            on_exit,
        )
        .await
        .map_err(errors::unavailable)?;
        let browser = self.wire_browser(Rc::clone(&connection), process, generation);
        let setup = async {
            connection
                .call(None, "Target.setDiscoverTargets", json!({"discover": true}))
                .await?;
            connection.call(None,"Target.setAutoAttach",json!({"autoAttach":true,"waitForDebuggerOnStart":true,"flatten":true,"filter":[{"type":"page"},{"exclude":true}]})).await?;
            connection
                .call(
                    None,
                    "Browser.setDownloadBehavior",
                    json!({
                        "behavior": "allowAndName",
                        "downloadPath": downloads_dir.to_string_lossy(),
                        "eventsEnabled": true,
                    }),
                )
                .await
        };
        if let Err(error) = setup.await {
            return Err(errors::unavailable(format!(
                "Chromium started but could not be configured: {error}"
            )));
        }
        if self.0.state.borrow().phase == RuntimePhase::ShutDown {
            return Err(errors::unavailable("The executor is shutting down."));
        }
        profile_guard.0 = None;
        staging_guard.0 = None;
        let displaced = self
            .0
            .state
            .borrow_mut()
            .browser
            .replace(Rc::clone(&browser));
        drop(displaced);
        self.spawn_agent_idle_sweep(generation);
        Ok(browser)
    }

    fn wire_browser(
        &self,
        connection: Rc<CdpConnection>,
        process: BrowserProcess,
        generation: u64,
    ) -> Rc<Browser> {
        let weak = Rc::downgrade(&self.0);
        connection.set_event_handler(Rc::new(move |event| {
            if let Some(inner) = weak.upgrade() {
                BrowserRuntime(inner).on_event(generation, event);
            }
        }));
        let weak = Rc::downgrade(&self.0);
        connection.set_close_handler(Rc::new(move || {
            if let Some(inner) = weak.upgrade() {
                BrowserRuntime(inner).browser_exited(generation);
            }
        }));
        Rc::new(Browser {
            connection,
            process,
            generation,
        })
    }

    fn browser_exited(&self, generation: u64) {
        let current = self
            .0
            .state
            .borrow()
            .browser
            .as_ref()
            .map(|browser| browser.generation);
        if current != Some(generation) {
            return;
        }
        let retired = {
            let mut state = self.0.state.borrow_mut();
            state.retire_pending_attachments();
            state.browser.take()
        };
        if let Some(browser) = retired {
            browser.process.terminate();
        }
        let closing: Vec<Rc<Tab>> = self
            .tabs()
            .into_iter()
            .filter(|tab| tab.browser_generation == generation)
            .collect();
        for tab in closing {
            self.close_tab_locally(&tab, BrowserCloseReason::BrowserExited);
        }
        remove_dir_later(self.0.base_dir.join(format!("profile-{generation}")));
        remove_dir_later(downloads::staging_dir(&self.0.base_dir, generation));
    }

    fn discard_failed_open(&self, tab: &Rc<Tab>) {
        if let Ok(connection) = self.connection(tab) {
            connection.notify(
                None,
                "Target.closeTarget",
                json!({"targetId":tab.target_id}),
            );
        }
        self.close_tab_locally(tab, BrowserCloseReason::Closed);
    }

    pub(super) fn close_tab_locally(&self, tab: &Rc<Tab>, reason: BrowserCloseReason) {
        if !retire_tab(self.browser().as_deref(), tab) {
            return;
        }
        self.0.state.borrow_mut().tabs.shift_remove(&tab.id);
        self.0.state.borrow_mut().sessions.remove(&tab.session_id);
        downloads::forget_tab(self, &tab.id);
        self.emit(&BrowserEvent::TabClosed {
            runtime_id: self.runtime_id().to_owned(),
            tab_id: tab.id.clone(),
            reason,
        });
        if self.0.state.borrow().tabs.is_empty() {
            self.schedule_idle_shutdown();
        }
    }

    fn schedule_idle_shutdown(&self) {
        let token = self.0.state.borrow().idle_generation + 1;
        self.0.state.borrow_mut().idle_generation = token;
        let weak = Rc::downgrade(&self.0);
        spawn_local(async move {
            tokio::time::sleep(IDLE_SHUTDOWN).await;
            let Some(inner) = weak.upgrade() else {
                return;
            };
            let runtime = BrowserRuntime(inner);
            if runtime.0.state.borrow().idle_generation != token
                || !runtime.0.state.borrow().tabs.is_empty()
            {
                return;
            }
            let _launching = runtime.0.launching.lock().await;
            if runtime.tab_count() != 0 || runtime.0.state.borrow().idle_generation != token {
                return;
            }
            let generation = runtime.browser().map(|browser| browser.generation);
            if let Some(generation) = generation {
                runtime.browser_exited(generation);
            }
        });
    }

    fn spawn_agent_idle_sweep(&self, generation: u64) {
        let weak = Rc::downgrade(&self.0);
        spawn_local(async move {
            loop {
                tokio::time::sleep(AGENT_IDLE_SWEEP).await;
                let Some(inner) = weak.upgrade() else {
                    return;
                };
                let runtime = BrowserRuntime(inner);
                let Some(browser) = runtime.browser().filter(|b| b.generation == generation) else {
                    return;
                };
                let now = runtime.now_ms();
                let idle: Vec<Rc<Tab>> = runtime
                    .tabs()
                    .into_iter()
                    .filter(|tab| tab.should_close_for_inactivity(now))
                    .collect();
                for tab in idle {
                    browser.connection.notify(
                        None,
                        "Target.closeTarget",
                        json!({"targetId": tab.target_id}),
                    );
                    runtime.close_tab_locally(&tab, BrowserCloseReason::Idle);
                }
            }
        });
    }

    async fn attach_target(
        &self,
        browser: &Browser,
        target_id: &str,
        viewport: BrowserViewport,
    ) -> Result<(String, InitialContext), DomainError> {
        let connection = &browser.connection;
        let session_id = self
            .0
            .state
            .borrow_mut()
            .attached_pages
            .remove(target_id)
            .ok_or_else(|| errors::unavailable("The browser did not attach the tab."))?;
        let session = Some(session_id.as_str());
        let mut attaching = Attaching {
            runtime: self,
            session: session_id.clone(),
            attached: false,
        };
        self.0.state.borrow_mut().attaching.insert(
            session_id.clone(),
            InitialContext {
                target: target_id.into(),
                unique: None,
                number: None,
                worlds: HashMap::new(),
            },
        );
        for (method, params) in [
            ("Page.enable", json!({})),
            ("Target.setAutoAttach", iframe_attachment()),
            ("Runtime.enable", json!({})),
            ("Fetch.enable", document_interception()),
            (
                "Runtime.addBinding",
                json!({"name": TITLE_BINDING, "executionContextName": ISOLATED_WORLD}),
            ),
            (
                "Page.addScriptToEvaluateOnNewDocument",
                json!({"source": TITLE_WATCH_SCRIPT, "worldName": ISOLATED_WORLD, "runImmediately": true}),
            ),
            (
                "Emulation.setFocusEmulationEnabled",
                json!({"enabled": true}),
            ),
            ("Emulation.setDeviceMetricsOverride", metrics(viewport)),
        ] {
            self.ensure_attaching(browser, &session_id)?;
            connection
                .call(session, method, params)
                .await
                .map_err(errors::from_cdp)?;
        }
        self.ensure_attaching(browser, &session_id)?;
        enable_lifecycle_events(connection, session)
            .await
            .map_err(errors::from_cdp)?;
        self.ensure_attaching(browser, &session_id)?;
        select_picker::register(connection, session, ISOLATED_WORLD)
            .await
            .map_err(errors::from_cdp)?;
        self.ensure_attaching(browser, &session_id)?;
        let context = self
            .0
            .state
            .borrow_mut()
            .attaching
            .remove(&session_id)
            .ok_or_else(errors::cancelled)?;
        attaching.attached = true;
        Ok((session_id, context))
    }

    fn ensure_attaching(&self, browser: &Browser, session: &str) -> Result<(), DomainError> {
        let current = self
            .browser()
            .is_some_and(|current| current.generation == browser.generation);
        if current && self.0.state.borrow().attaching.contains_key(session) {
            Ok(())
        } else {
            Err(errors::cancelled())
        }
    }

    fn register_tab(
        &self,
        browser: &Browser,
        target_id: String,
        session_id: String,
        opener: BrowserOpener,
        viewport: BrowserViewport,
    ) -> Rc<Tab> {
        let id = new_tab_id();
        let created_at_ms = u64::try_from(self.now_ms()).unwrap_or_default();
        let (tab, receiver) = Tab::new(
            id.clone(),
            target_id,
            session_id.clone(),
            browser.generation,
            opener,
            viewport,
            created_at_ms,
        );
        let tab = Rc::new(tab);
        let displaced = {
            let mut state = self.0.state.borrow_mut();
            state.idle_generation += 1;
            state.sessions.insert(session_id, id.clone());
            state.tabs.insert(id, Rc::clone(&tab))
        };
        drop(displaced);
        spawn_local(run_input(
            Rc::clone(&browser.connection),
            Rc::downgrade(&tab),
            receiver,
        ));
        tab
    }

    fn on_event(&self, generation: u64, event: CdpEvent) {
        if self
            .browser()
            .is_none_or(|browser| browser.generation != generation)
        {
            return;
        }
        match event.session_id.as_deref() {
            Some(session_id) => {
                let tab_id = self.0.state.borrow().sessions.get(session_id).cloned();
                let tab = tab_id.and_then(|id| self.0.state.borrow().tabs.get(&id).cloned());
                match tab {
                    Some(tab) => self.on_tab_event(&tab, session_id, &event.method, &event.params),
                    None => {
                        if event.method == "Inspector.targetCrashed" {
                            let mut state = self.0.state.borrow_mut();
                            state.attaching.remove(session_id);
                            state.unclaimed_pauses.remove(session_id);
                            state
                                .attached_pages
                                .retain(|_, attached| attached != session_id);
                        }
                        if let Some(initial) =
                            self.0.state.borrow_mut().attaching.get_mut(session_id)
                        {
                            let params = &event.params;
                            let context = &params["context"];
                            let aux = &context["auxData"];
                            match event.method.as_str() {
                                "Runtime.executionContextCreated"
                                    if aux["frameId"] == initial.target
                                        && aux["isDefault"] == true =>
                                {
                                    initial.unique = context["uniqueId"]
                                        .as_str()
                                        .filter(|id| !id.is_empty())
                                        .map(str::to_owned);
                                    initial.number = context["id"].as_i64();
                                }
                                "Runtime.executionContextsCleared" => initial.unique = None,
                                "Runtime.executionContextDestroyed"
                                    if params["executionContextUniqueId"].as_str().map_or_else(
                                        || params["executionContextId"].as_i64() == initial.number,
                                        |id| initial.unique.as_deref() == Some(id),
                                    ) =>
                                {
                                    initial.unique = None
                                }
                                "Page.frameNavigated"
                                    if params["frame"]["id"] == initial.target =>
                                {
                                    initial.unique = None
                                }
                                "Page.frameDetached" if params["frameId"] == initial.target => {
                                    initial.unique = None
                                }
                                _ => {}
                            }
                            track_worlds(&mut initial.worlds, &event.method, params);
                        }
                        let parent = self
                            .0
                            .state
                            .borrow()
                            .tabs
                            .values()
                            .find(|tab| {
                                tab.document
                                    .borrow()
                                    .isolated_sessions
                                    .contains_key(session_id)
                            })
                            .cloned();
                        if let Some(tab) = parent {
                            match event.method.as_str() {
                                "Runtime.executionContextCreated"
                                | "Runtime.executionContextDestroyed"
                                | "Runtime.executionContextsCleared" => track_worlds(
                                    tab.document
                                        .borrow_mut()
                                        .worlds
                                        .entry(session_id.to_owned())
                                        .or_default(),
                                    &event.method,
                                    &event.params,
                                ),
                                "Inspector.targetCrashed" => renderer_crashed(&tab, session_id),
                                "Page.lifecycleEvent" if initializes_document(&event.params) => {
                                    if let Some(frame) = event.params["frameId"].as_str() {
                                        self.install_select_picker(
                                            &tab,
                                            session_id,
                                            frame,
                                            event.params["loaderId"].as_str(),
                                        );
                                    }
                                }
                                "Inspector.targetReloadedAfterCrash" => {
                                    self.set_up_isolated_session(&tab, session_id);
                                }
                                "Fetch.requestPaused"
                                | "Target.attachedToTarget"
                                | "Target.detachedFromTarget" => self.on_tab_event(
                                    &tab,
                                    session_id,
                                    &event.method,
                                    &event.params,
                                ),
                                "Page.frameNavigated"
                                | "Page.frameDetached"
                                | "Page.frameAttached" => {
                                    tab.document.borrow_mut().document_generation += 1;
                                    let frame = &event.params["frame"];
                                    if event.method == "Page.frameNavigated"
                                        && let Some(id) = frame["id"].as_str()
                                    {
                                        self.install_select_picker(
                                            &tab,
                                            session_id,
                                            id,
                                            frame["loaderId"].as_str(),
                                        );
                                    }
                                    if event.method == "Page.frameDetached"
                                        && let Some(id) = event.params["frameId"].as_str()
                                    {
                                        forget_picker_frame(&tab, session_id, id);
                                    }
                                    let origin = document_origin(&tab, frame);
                                    if let Some(session) = tab
                                        .document
                                        .borrow_mut()
                                        .isolated_sessions
                                        .get_mut(session_id)
                                    {
                                        if let Some(id) = frame["id"].as_str() {
                                            session.origins.insert(id.into(), origin);
                                        } else if let Some(id) = event.params["frameId"].as_str() {
                                            if event.method == "Page.frameDetached" {
                                                session.origins.remove(id);
                                            } else {
                                                session.origins.entry(id.into()).or_default();
                                            }
                                        }
                                    }
                                }
                                _ => {}
                            }
                        } else if event.method == "Fetch.requestPaused" {
                            let mut state = self.0.state.borrow_mut();
                            let claimable = state.attaching.contains_key(session_id)
                                || state
                                    .attached_pages
                                    .values()
                                    .any(|attached| attached == session_id);
                            let admitted = state.unclaimed_pauses.len() < MAX_UNCLAIMED_SESSIONS
                                || state.unclaimed_pauses.contains_key(session_id);
                            if claimable && admitted {
                                state
                                    .unclaimed_pauses
                                    .entry(session_id.to_owned())
                                    .or_default()
                                    .push(event.params);
                            }
                        }
                    }
                }
            }
            None => self.on_browser_event(&event.method, &event.params),
        }
    }

    fn tab_by_target(&self, target_id: &str) -> Option<Rc<Tab>> {
        self.0
            .state
            .borrow()
            .tabs
            .values()
            .find(|tab| tab.target_id == target_id)
            .cloned()
    }

    fn on_browser_event(&self, method: &str, params: &Value) {
        match method {
            "Target.targetInfoChanged" => {
                let info = &params["targetInfo"];
                let Some(tab) = info["targetId"]
                    .as_str()
                    .and_then(|id| self.tab_by_target(id))
                else {
                    return;
                };
                let url = published_url(info["url"].as_str().unwrap_or_default());
                if !url.is_empty() && tab.state.borrow().url != url {
                    tab.state.borrow_mut().url = url;
                    self.metadata_changed(&tab);
                }
            }
            "Target.attachedToTarget" => {
                let info = &params["targetInfo"];
                let (Some(id), Some(session)) =
                    (info["targetId"].as_str(), params["sessionId"].as_str())
                else {
                    return;
                };
                self.0
                    .state
                    .borrow_mut()
                    .attached_pages
                    .insert(id.into(), session.into());
                let opener = info["openerId"]
                    .as_str()
                    .and_then(|id| self.tab_by_target(id));
                if let (Some(opener), Some(target_id), Some("page")) =
                    (opener, info["targetId"].as_str(), info["type"].as_str())
                    && self.tab_by_target(target_id).is_none()
                {
                    let runtime = self.clone();
                    let target_id = target_id.to_owned();
                    let source = info["openerFrameId"].as_str().unwrap_or(&opener.target_id);
                    let authority = PopupAuthority {
                        epoch: opener.control_epoch(),
                        origin: opener.frame_origin(source).unwrap_or_default(),
                        holder: opener.holder(),
                        policy: opener.ownership.borrow().agent_policy.clone(),
                    };
                    spawn_local(
                        async move { runtime.adopt_popup(&opener, target_id, authority).await },
                    );
                }
            }
            "Target.targetCrashed" => {
                if let Some(id) = params["targetId"].as_str() {
                    let mut state = self.0.state.borrow_mut();
                    if let Some(session) = state.attached_pages.remove(id) {
                        state.unclaimed_pauses.remove(&session);
                    }
                    state.attaching.retain(|_, initial| initial.target != id);
                    drop(state);
                    for tab in self.tabs() {
                        let crashed: Vec<String> = tab
                            .document
                            .borrow()
                            .isolated_sessions
                            .iter()
                            .filter(|(_, frame)| frame.frame_id == id)
                            .map(|(session, _)| session.clone())
                            .collect();
                        for session in crashed {
                            renderer_crashed(&tab, &session);
                        }
                    }
                }
            }
            "Target.targetDestroyed" => {
                if let Some(id) = params["targetId"].as_str() {
                    let mut state = self.0.state.borrow_mut();
                    if let Some(session) = state.attached_pages.remove(id) {
                        state.unclaimed_pauses.remove(&session);
                    }
                    state.attaching.retain(|_, initial| initial.target != id);
                }
                if let Some(tab) = params["targetId"]
                    .as_str()
                    .and_then(|id| self.tab_by_target(id))
                {
                    self.close_tab_locally(&tab, BrowserCloseReason::Closed);
                }
            }
            "Target.detachedFromTarget" => {
                if let Some(session) = params["sessionId"].as_str() {
                    let mut state = self.0.state.borrow_mut();
                    state.attaching.remove(session);
                    state.unclaimed_pauses.remove(session);
                    state
                        .attached_pages
                        .retain(|_, attached| attached != session);
                }
                let tab_id = params["sessionId"]
                    .as_str()
                    .and_then(|session| self.0.state.borrow().sessions.get(session).cloned());
                let tab = tab_id.and_then(|id| self.0.state.borrow().tabs.get(&id).cloned());
                if let Some(tab) = tab {
                    self.close_tab_locally(&tab, BrowserCloseReason::Closed);
                }
            }
            "Browser.downloadWillBegin" => downloads::will_begin(self, params),
            "Browser.downloadProgress" => downloads::progress(self, params),
            _ => {}
        }
    }

    fn on_tab_event(&self, tab: &Rc<Tab>, parent_session: &str, method: &str, params: &Value) {
        if method.starts_with("Runtime.executionContext") {
            track_worlds(
                tab.document
                    .borrow_mut()
                    .worlds
                    .entry(parent_session.to_owned())
                    .or_default(),
                method,
                params,
            );
        }
        let main_frame = |frame_id: &Value| frame_id.as_str() == Some(tab.target_id.as_str());
        match method {
            "Runtime.executionContextCreated" => {
                let context = &params["context"];
                let aux = &context["auxData"];
                if main_frame(&aux["frameId"]) && aux["isDefault"] == true {
                    let mut document = tab.document.borrow_mut();
                    document.context_number = context["id"].as_i64();
                    document.main_context = context["uniqueId"]
                        .as_str()
                        .filter(|id| !id.is_empty())
                        .map(str::to_owned);
                }
            }
            "Runtime.executionContextDestroyed" => {
                let unique = params["executionContextUniqueId"].as_str();
                let current = unique.map_or_else(
                    || {
                        tab.document
                            .borrow()
                            .context_number
                            .is_some_and(|id| params["executionContextId"] == id)
                    },
                    |id| tab.document.borrow().main_context.as_deref() == Some(id),
                );
                if unique.is_none() && !current {
                    return;
                }
                let retired = if current {
                    let mut document = tab.document.borrow_mut();
                    document.context_number = None;
                    document.main_context.take()
                } else {
                    None
                };
                if let Ok(connection) = self.connection(tab) {
                    connection.retire_evaluations(&tab.session_id, unique.or(retired.as_deref()));
                }
            }
            "Runtime.executionContextsCleared" => {
                {
                    let mut document = tab.document.borrow_mut();
                    document.context_number = None;
                    document.main_context = None;
                }
                if let Ok(connection) = self.connection(tab) {
                    connection.retire_evaluations(&tab.session_id, None);
                }
            }
            "Page.screencastFrame" => self.on_frame(tab, params),
            "Target.attachedToTarget" | "Target.detachedFromTarget" => {
                if let Some(session) = params["sessionId"].as_str() {
                    tab.document.borrow_mut().document_generation += 1;
                    if method == "Target.attachedToTarget" {
                        let frame_id = params["targetInfo"]["targetId"]
                            .as_str()
                            .unwrap_or_default();
                        tab.document.borrow_mut().isolated_sessions.insert(
                            session.into(),
                            IsolatedFrame {
                                origins: HashMap::from([(frame_id.to_owned(), String::new())]),
                                parent_session: parent_session.into(),
                                frame_id: frame_id.into(),
                                ready: false,
                                renderer: 0,
                                registration: PickerRegistration::Absent,
                                registration_attempts: 0,
                            },
                        );
                        self.set_up_isolated_session(tab, session);
                    } else {
                        let document = &mut *tab.document.borrow_mut();
                        let mut detached = HashSet::from([session.to_owned()]);
                        document.isolated_sessions.retain(|id, frame| {
                            if detached.contains(&frame.parent_session) {
                                detached.insert(id.clone());
                            }
                            !detached.contains(id)
                        });
                        document.worlds.retain(|id, _| !detached.contains(id));
                    }
                }
            }
            "Fetch.requestPaused" => self.on_request_paused(tab, parent_session, params),
            "Page.frameStartedLoading" if main_frame(&params["frameId"]) => {
                if !tab.state.borrow().loading {
                    tab.state.borrow_mut().loading = true;
                    self.metadata_changed(tab);
                }
            }
            "Page.lifecycleEvent" if initializes_document(params) => {
                if let Some(frame) = params["frameId"].as_str() {
                    self.install_select_picker(
                        tab,
                        parent_session,
                        frame,
                        params["loaderId"].as_str(),
                    );
                }
            }
            "Page.frameStoppedLoading" if main_frame(&params["frameId"]) => {
                if tab.state.borrow().loading {
                    tab.state.borrow_mut().loading = false;
                    self.metadata_changed(tab);
                }
                self.resume_screencast(tab);
            }
            "Page.frameNavigated" => {
                tab.document.borrow_mut().document_generation += 1;
                let frame = &params["frame"];
                if let Some(id) = frame["id"].as_str() {
                    self.install_select_picker(tab, parent_session, id, frame["loaderId"].as_str());
                    let origin = document_origin(tab, frame);
                    tab.document.borrow_mut().frames.insert(id.into(), origin);
                }
                if main_frame(&frame["id"]) {
                    tab.invalidate_main_document();
                    tab.document.borrow_mut().refs.clear();
                    let url = frame["url"].as_str().map(published_url);
                    if tab.update(|state| {
                        if let Some(url) = url {
                            state.url = url;
                        }
                        state.title.clear();
                    }) {
                        self.metadata_changed(tab);
                    }
                    self.refresh_history(tab);
                    self.resume_screencast(tab);
                } else if let Some(frame_id) = frame["id"].as_str() {
                    tab.forget_frame_refs(frame_id);
                }
            }
            "Page.navigatedWithinDocument" if main_frame(&params["frameId"]) => {
                if let Some(url) = params["url"].as_str()
                    && tab.state.borrow().url != published_url(url)
                {
                    tab.state.borrow_mut().url = published_url(url);
                    self.metadata_changed(tab);
                }
                self.refresh_history(tab);
            }
            "Runtime.bindingCalled" if params["name"].as_str() == Some(TITLE_BINDING) => {
                let title = truncate_chars(
                    params["payload"].as_str().unwrap_or_default(),
                    MAX_TITLE_CHARS,
                );
                if tab.state.borrow().title != title {
                    tab.state.borrow_mut().title = title;
                    self.metadata_changed(tab);
                }
            }
            "Page.frameAttached" => {
                if let Some(frame_id) = params["frameId"].as_str() {
                    tab.document
                        .borrow_mut()
                        .frames
                        .entry(frame_id.to_owned())
                        .or_default();
                }
            }
            "Page.frameDetached" => {
                if main_frame(&params["frameId"]) {
                    tab.invalidate_main_document();
                }
                tab.document.borrow_mut().document_generation += 1;
                if let Some(frame_id) = params["frameId"].as_str() {
                    tab.document.borrow_mut().frames.remove(frame_id);
                    forget_picker_frame(tab, parent_session, frame_id);
                    tab.forget_frame_refs(frame_id);
                }
            }
            "Page.javascriptDialogOpening" => {
                let frame_id = params["frameId"].as_str().unwrap_or_default();
                let origin = tab
                    .document
                    .borrow()
                    .frames
                    .get(frame_id)
                    .cloned()
                    .unwrap_or_default();

                let kind = match params["type"].as_str() {
                    Some("confirm") => BrowserDialogKind::Confirm,
                    Some("prompt") => BrowserDialogKind::Prompt,
                    Some("beforeunload") => BrowserDialogKind::Beforeunload,
                    _ => BrowserDialogKind::Alert,
                };
                {
                    let mut dialog = tab.dialog.borrow_mut();
                    dialog.origin = Some((frame_id.into(), origin));
                    dialog.prompt_default = params["defaultPrompt"].as_str().map(str::to_owned);
                }
                let dialog = BrowserDialog {
                    dialog_id: uuid::Uuid::new_v4().to_string(),
                    kind,
                    message: truncate_chars(params["message"].as_str().unwrap_or_default(), 2000),
                    default_prompt: params["defaultPrompt"]
                        .as_str()
                        .filter(|_| kind == BrowserDialogKind::Prompt)
                        .map(|prompt| truncate_chars(prompt, 2000)),
                };
                if let Ok(connection) = self.connection(tab) {
                    connection.dialog_opened(&tab.session_id, &dialog.dialog_id);
                }
                if tab.set_dialog(Some(dialog)) {
                    self.emit_tab(tab);
                }
            }
            "Page.javascriptDialogClosed" => {
                if tab.set_dialog(None) {
                    self.emit_tab(tab);
                }
            }
            "Inspector.targetCrashed" => {
                if let Some(browser) = self.browser() {
                    browser.connection.notify(
                        None,
                        "Target.closeTarget",
                        json!({"targetId": tab.target_id}),
                    );
                }
                self.close_tab_locally(tab, BrowserCloseReason::Crashed);
            }
            _ => {}
        }
    }

    fn refresh_history(&self, tab: &Rc<Tab>) {
        if !tab.delivery.borrow_mut().queue_history() {
            return;
        }
        let runtime = self.clone();
        let tab = Rc::clone(tab);
        spawn_local(async move {
            while !tab.is_closed() {
                tokio::time::sleep(Duration::from_millis(100)).await;
                let revision = tab.delivery.borrow().history_revision;
                runtime.update_history(&tab).await;
                if revision == tab.delivery.borrow().history_revision {
                    break;
                }
            }
            tab.delivery.borrow_mut().history_armed = false;
        });
    }

    async fn update_history(&self, tab: &Rc<Tab>) {
        let revision = tab.delivery.borrow().history_revision;
        let Ok(connection) = self.connection(tab) else {
            return;
        };
        let Ok(history) = connection
            .call(
                Some(&tab.session_id),
                "Page.getNavigationHistory",
                json!({}),
            )
            .await
        else {
            return;
        };
        if revision != tab.delivery.borrow().history_revision || tab.is_closed() {
            return;
        }
        let index = history["currentIndex"].as_i64().unwrap_or_default();
        let count = history["entries"].as_array().map_or(0, Vec::len) as i64;
        if tab.update(|state| {
            state.can_go_back = index > 0;
            state.can_go_forward = index + 1 < count;
        }) {
            self.metadata_changed(tab);
        }
    }

    async fn adopt_popup(&self, opener: &Rc<Tab>, target_id: String, authority: PopupAuthority) {
        let Some(browser) = self.browser() else {
            return;
        };
        let close = |target_id: &str| {
            browser
                .connection
                .notify(None, "Target.closeTarget", json!({"targetId": target_id}));
        };
        if !self
            .0
            .state
            .borrow_mut()
            .pending_popups
            .insert(target_id.clone())
        {
            return;
        }
        if self.tab_count() > BROWSER_MAX_TABS {
            self.0.state.borrow_mut().pending_popups.remove(&target_id);
            if let Some(session) = self.0.state.borrow_mut().attached_pages.remove(&target_id) {
                browser
                    .connection
                    .notify(Some(&session), "Fetch.enable", json!({}));
                browser.connection.notify(
                    Some(&session),
                    "Runtime.runIfWaitingForDebugger",
                    json!({}),
                );
            }
            close(&target_id);
            return;
        }
        let viewport = opener.snapshot().viewport;
        let attached = self.attach_target(&browser, &target_id, viewport).await;
        self.0.state.borrow_mut().pending_popups.remove(&target_id);
        let adoptable = !opener.is_closed()
            && opener.control_epoch() == authority.epoch
            && self.tab_by_target(&target_id).is_none()
            && self
                .browser()
                .is_some_and(|current| current.generation == browser.generation);
        let (session_id, context) = match attached {
            Ok(attached) if adoptable => attached,
            Ok((session_id, _)) => {
                self.0
                    .state
                    .borrow_mut()
                    .unclaimed_pauses
                    .remove(&session_id);
                close(&target_id);
                return;
            }
            Err(_) => {
                close(&target_id);
                return;
            }
        };
        let opened_by = opener.snapshot().opened_by;
        let tab = self.register_tab(&browser, target_id, session_id, opened_by, viewport);
        {
            let mut document = tab.document.borrow_mut();
            document.main_context = context.unique;
            document
                .worlds
                .insert(tab.session_id.clone(), context.worlds);
            document.context_number = context.number;
            document
                .frames
                .insert(tab.target_id.clone(), authority.origin.clone());
            document.inherited_origin = Some(authority.origin);
        }
        let holder = authority.holder;
        tab.update(|state| state.holder = holder);
        {
            let mut owner = tab.ownership.borrow_mut();
            owner.agent_policy = authority.policy;
            owner.last_agent_activity_ms = opener.ownership.borrow().last_agent_activity_ms;
        }
        self.replay_unclaimed_pauses(&tab);
        browser.connection.notify(
            Some(&tab.session_id),
            "Runtime.runIfWaitingForDebugger",
            json!({}),
        );
        self.emit_tab(&tab);
        self.sync_loaded_document(&tab).await;
        self.update_history(&tab).await;
    }

    fn set_up_isolated_session(&self, tab: &Rc<Tab>, session: &str) {
        let Some(renderer) = tab
            .document
            .borrow()
            .isolated_sessions
            .get(session)
            .map(|frame| frame.renderer)
        else {
            return;
        };
        let Ok(connection) = self.connection(tab) else {
            return;
        };
        let session = session.to_owned();
        let owner = Rc::downgrade(tab);
        let runtime = Rc::downgrade(&self.0);
        spawn_local(async move {
            let Ok((tree, initialize)) =
                prepare_isolated_session(&connection, &owner, &session, renderer).await
            else {
                return;
            };
            let Some(tab) = owner.upgrade().filter(|tab| !tab.is_closed()) else {
                return;
            };
            let origin = document_origin(&tab, &tree["frameTree"]["frame"]);
            let resumed = if let Some(frame) = tab
                .document
                .borrow_mut()
                .isolated_sessions
                .get_mut(&session)
                .filter(|frame| frame.renderer == renderer)
            {
                frame.origins.insert(frame.frame_id.clone(), origin);
                frame.ready = true;
                connection.notify(Some(&session), "Runtime.runIfWaitingForDebugger", json!({}));
                Some(frame.frame_id.clone())
            } else {
                None
            };
            if initialize
                && let Some(frame) = resumed
                && let Some(inner) = runtime.upgrade()
            {
                BrowserRuntime(inner).install_select_picker(&tab, &session, &frame, None);
            }
        });
    }

    fn install_select_picker(
        &self,
        tab: &Rc<Tab>,
        session: &str,
        frame: &str,
        loader: Option<&str>,
    ) {
        let (start, pass) = {
            let document = &mut *tab.document.borrow_mut();
            let passes = &mut document.picker_passes;
            let install = document
                .picker_installs
                .entry(session.to_owned())
                .or_insert_with(|| {
                    *passes += 1;
                    PickerInstall {
                        pass: *passes,
                        ..PickerInstall::default()
                    }
                });
            let queued = install.frames.entry(frame.to_owned()).or_default();
            if let Some(loader) = loader {
                *queued = Some(loader.to_owned());
            }
            (!std::mem::replace(&mut install.running, true), install.pass)
        };
        if !start {
            return;
        }
        let Ok(connection) = self.connection(tab) else {
            tab.document.borrow_mut().picker_installs.remove(session);
            return;
        };
        let (owner, session) = (Rc::downgrade(tab), session.to_owned());
        spawn_local(async move {
            let source = select_picker::initialization();
            let live =
                || session_live(&owner, &session) && picker_pass_current(&owner, &session, pass);
            while let Some(frames) = pending_picker_frames(&owner, &session, pass) {
                let attached = |frame: &str| picker_frame_pending(&owner, &session, pass, frame);
                let world = |frame: &str| garcon_world(&owner, &session, frame);
                run_in_current_documents(
                    &connection,
                    &session,
                    &frames,
                    &source,
                    &live,
                    &attached,
                    &world,
                )
                .await;
            }
        });
    }

    async fn sync_loaded_document(&self, tab: &Rc<Tab>) {
        if let Ok(url) = self.current_url(tab).await
            && !url.is_empty()
            && tab.update(|state| state.url = published_url(&url))
        {
            self.emit_tab(tab);
        }
        let Ok(connection) = self.connection(tab) else {
            return;
        };
        self.install_select_picker(tab, &tab.session_id, &tab.target_id, None);
        let owner = Rc::downgrade(tab);
        let live = || session_live(&owner, &tab.session_id);
        let frames = std::slice::from_ref(&tab.target_id);
        run_in_current_documents(
            &connection,
            &tab.session_id,
            frames,
            TITLE_WATCH_SCRIPT,
            &live,
            &|_| true,
            &|frame| garcon_world(&owner, &tab.session_id, frame),
        )
        .await;
    }

    fn on_frame(&self, tab: &Rc<Tab>, params: &Value) {
        let ack_id = params["sessionId"].clone();
        self.schedule_frame_ack(tab, ack_id);
        let Some(data) = params["data"].as_str() else {
            return;
        };
        if !tab.is_casting() {
            return;
        }
        let metadata = &params["metadata"];
        let timestamp = metadata["timestamp"].as_f64();
        if let (Some(current), Some(previous)) =
            (timestamp, tab.capture.borrow().last_frame_timestamp)
            && current < previous
        {
            return;
        }
        if data.len() > BROWSER_MAX_FRAME_BASE64_BYTES / 2 {
            self.lower_screencast_quality(tab);
        }
        if !garcon_contract::browser::is_valid_frame_base64(data) {
            return;
        }
        if timestamp.is_some() {
            tab.capture.borrow_mut().last_frame_timestamp = timestamp;
        }
        let viewport = tab.snapshot().viewport;
        let viewport_width = metadata["deviceWidth"]
            .as_f64()
            .unwrap_or(f64::from(viewport.width));
        let viewport_height = metadata["deviceHeight"]
            .as_f64()
            .unwrap_or(f64::from(viewport.height));
        let frame = BrowserFrame {
            runtime_id: self.runtime_id().to_owned(),
            tab_id: tab.id.clone(),
            seq: tab.next_frame_seq(),
            data_base64: data.to_owned(),
            width: (viewport_width * viewport.device_scale_factor).round() as u32,
            height: (viewport_height * viewport.device_scale_factor).round() as u32,
            viewport_width,
            viewport_height,
        };
        tab.capture.borrow_mut().frame_retry.clear();
        let watchers: Vec<_> = tab
            .capture
            .borrow()
            .watchers
            .iter()
            .map(|(route_id, sink)| (route_id.clone(), Rc::clone(sink)))
            .collect();
        for (route_id, sink) in watchers {
            if !sink.offer_frame(&frame) {
                tab.capture.borrow_mut().frame_retry.insert(route_id);
            }
        }
        tab.capture.borrow_mut().last_frame = Some(frame);
        if !tab.capture.borrow().frame_retry.is_empty() {
            self.arm_frame_retry(tab);
        }
    }

    fn schedule_frame_ack(&self, tab: &Rc<Tab>, ack_id: Value) {
        let Ok(connection) = self.connection(tab) else {
            return;
        };
        let now = Instant::now();
        let due = tab
            .capture
            .borrow()
            .last_ack
            .map_or(now, |last| (last + FRAME_ACK_SPACING).max(now));
        tab.capture.borrow_mut().last_ack = Some(due);
        let session_id = tab.session_id.clone();
        let ack = move || {
            connection.notify(
                Some(&session_id),
                "Page.screencastFrameAck",
                json!({"sessionId": ack_id}),
            );
        };
        if due <= now {
            ack();
        } else {
            spawn_local(async move {
                tokio::time::sleep_until(due).await;
                ack();
            });
        }
    }

    fn arm_frame_retry(&self, tab: &Rc<Tab>) {
        if std::mem::replace(&mut tab.capture.borrow_mut().frame_retry_armed, true) {
            return;
        }
        let weak_runtime = Rc::downgrade(&self.0);
        let weak_tab = Rc::downgrade(tab);
        spawn_local(async move {
            loop {
                tokio::time::sleep(FRAME_RETRY_DELAY).await;
                let (Some(_runtime), Some(tab)) = (weak_runtime.upgrade(), weak_tab.upgrade())
                else {
                    return;
                };
                let frame = tab.capture.borrow().last_frame.clone();
                let pending: Vec<String> =
                    tab.capture.borrow().frame_retry.iter().cloned().collect();
                let (Some(frame), false) = (frame, pending.is_empty() || tab.is_closed()) else {
                    tab.capture.borrow_mut().frame_retry_armed = false;
                    return;
                };
                for route_id in pending {
                    let sink = tab.capture.borrow().watchers.get(&route_id).cloned();
                    if sink.is_none_or(|sink| sink.offer_frame(&frame)) {
                        tab.capture.borrow_mut().frame_retry.shift_remove(&route_id);
                    }
                }
            }
        });
    }

    async fn reconcile_screencast(&self, tab: &Rc<Tab>, restart: bool) -> Result<(), DomainError> {
        let _serialized = tab.screencast_lock.lock().await;
        self.reconcile_screencast_locked(tab, restart).await
    }

    async fn reconcile_screencast_locked(
        &self,
        tab: &Rc<Tab>,
        restart: bool,
    ) -> Result<(), DomainError> {
        let wanted = !tab.capture.borrow().watchers.is_empty() && !tab.is_closed();
        let connection = self.connection(tab)?;
        let session = Some(tab.session_id.as_str());
        if tab.is_casting() && (!wanted || restart) {
            tab.stop_capture();
            tab.capture.borrow_mut().frame_retry.clear();
            connection
                .call(session, "Page.stopScreencast", json!({}))
                .await
                .map_err(errors::from_cdp)?;
        }
        if wanted && !tab.is_casting() {
            tab.start_capture();
            let started = connection
                .call(session, "Page.startScreencast", screencast_params(tab))
                .await;
            if let Err(error) = started {
                let resume = tab.stop_capture();
                if !is_detached_page(&error) {
                    return Err(errors::from_cdp(error));
                }
                if resume {
                    self.resume_screencast(tab);
                }
            }
        }
        Ok(())
    }

    fn resume_screencast(&self, tab: &Rc<Tab>) {
        if tab.request_resume() {
            self.reconcile_later(tab, false);
        }
    }

    fn reconcile_later(&self, tab: &Rc<Tab>, restart: bool) {
        let runtime = self.clone();
        let tab = Rc::clone(tab);
        spawn_local(async move {
            let _ = runtime.reconcile_screencast(&tab, restart).await;
        });
    }

    fn lower_screencast_quality(&self, tab: &Rc<Tab>) {
        let next = tab.capture.borrow().screencast_quality + 1;
        if next < SCREENCAST_QUALITIES.len() + SCREENCAST_REDUCTIONS
            && !std::mem::replace(&mut tab.capture.borrow_mut().reducing_capture, true)
        {
            tab.capture.borrow_mut().screencast_quality = next;
            self.reconcile_later(tab, true);
        }
    }

    fn replay_unclaimed_pauses(&self, tab: &Rc<Tab>) {
        let pauses = self
            .0
            .state
            .borrow_mut()
            .unclaimed_pauses
            .remove(&tab.session_id)
            .unwrap_or_default();
        for params in pauses {
            self.on_request_paused(tab, &tab.session_id, &params);
        }
    }

    fn on_request_paused(&self, tab: &Rc<Tab>, session: &str, params: &Value) {
        let Ok(connection) = self.connection(tab) else {
            return;
        };
        let request_id = params["requestId"].clone();
        let url = params["request"]["url"].as_str().unwrap_or_default();
        let denied = tab
            .ownership
            .borrow()
            .agent_policy
            .as_ref()
            .is_some_and(|policy| denies(policy, url, BrowserSitePermissionKind::Access));
        let (method, params) = if denied {
            (
                "Fetch.failRequest",
                json!({"requestId": request_id, "errorReason": "BlockedByClient"}),
            )
        } else {
            ("Fetch.continueRequest", json!({"requestId": request_id}))
        };
        connection.notify(Some(session), method, params);
    }

    async fn resolve_navigation(
        &self,
        tab: &Rc<Tab>,
        actor: &BrowserActor,
        navigation: &BrowserNavigation,
    ) -> Result<ResolvedNavigation, DomainError> {
        match navigation {
            BrowserNavigation::Url { url } => {
                let url = normalize_browser_url(url).map_err(errors::validation)?;
                check_agent_access(actor, &url)?;
                Ok(ResolvedNavigation::Url(url))
            }
            BrowserNavigation::Back | BrowserNavigation::Forward => {
                let history = self
                    .connection(tab)?
                    .call(
                        Some(&tab.session_id),
                        "Page.getNavigationHistory",
                        json!({}),
                    )
                    .await
                    .map_err(errors::from_cdp)?;
                let index = history["currentIndex"].as_i64().unwrap_or_default();
                let step = if *navigation == BrowserNavigation::Back {
                    -1
                } else {
                    1
                };
                let entry = usize::try_from(index + step)
                    .ok()
                    .and_then(|target| history["entries"].as_array()?.get(target).cloned())
                    .ok_or_else(|| errors::action_failed("There is no page to go to."))?;
                let url = entry["url"].as_str().unwrap_or_default().to_owned();
                check_agent_access(actor, &url)?;
                Ok(ResolvedNavigation::History {
                    entry_id: entry["id"].clone(),
                    url,
                })
            }
            BrowserNavigation::Reload => {
                let url = if actor.is_agent() {
                    self.authorized_document(tab, actor).await?
                } else {
                    self.current_url(tab).await?
                };
                check_agent_access(actor, &url)?;
                Ok(ResolvedNavigation::Reload(url))
            }
            BrowserNavigation::Stop => Ok(ResolvedNavigation::Stop),
        }
    }

    async fn execute_navigation(
        &self,
        tab: &Rc<Tab>,
        actor: &BrowserActor,
        navigation: ResolvedNavigation,
    ) -> Result<(), DomainError> {
        let connection = self.connection(tab)?;
        let (method, params, url) = match navigation {
            ResolvedNavigation::Url(url) => ("Page.navigate", json!({"url": url}), Some(url)),
            ResolvedNavigation::History { entry_id, url } => (
                "Page.navigateToHistoryEntry",
                json!({"entryId": entry_id}),
                Some(url),
            ),
            ResolvedNavigation::Reload(url) => ("Page.reload", json!({}), Some(url)),
            ResolvedNavigation::Stop => ("Page.stopLoading", json!({}), None),
        };
        let epoch = tab.control_epoch();
        let result = if actor.is_agent() {
            connection
                .agent_call(
                    &tab.session_id,
                    &tab.session_id,
                    method,
                    params,
                    super::cdp::DEFAULT_CALL_TIMEOUT,
                )
                .await
        } else {
            connection.call(Some(&tab.session_id), method, params).await
        }
        .map_err(errors::from_cdp)?;
        let Some(url) = url else {
            return Ok(());
        };
        if actor.is_agent() {
            tab.check_agent_holder(epoch)?;
            wait_for_load(tab, tab.control_epoch()).await;
            tab.check_agent_holder(epoch)?;
            self.update_history(tab).await;
            tab.check_agent_holder(epoch)?;
        }
        let url = published_url(&url);
        let error = match result["errorText"].as_str() {
            Some("net::ERR_ABORTED") if result["isDownload"] == true => None,
            Some("") => None,
            error => error,
        };
        match error {
            Some(text) if actor.is_agent() && text.contains("ERR_BLOCKED_BY_CLIENT") => Err(
                errors::site_denied("access", &format!("{url} or a page it redirected to")),
            ),
            Some(text) => Err(errors::action_failed(format!(
                "Navigation to {url} failed: {text}"
            ))),
            None if actor.is_agent() => {
                let current = self.current_url(tab).await?;
                tab.check_agent_holder(epoch)?;
                check_agent_access(actor, &current)
            }
            None => Ok(()),
        }
    }

    fn response(&self, tab: &Tab) -> BrowserTabResponse {
        BrowserTabResponse {
            runtime_id: self.runtime_id().to_owned(),
            tab: tab.snapshot(),
        }
    }

    async fn wait_for_user_control(
        &self,
        tab: &Tab,
        connection: &CdpConnection,
    ) -> ExecutorResult<()> {
        let wait = async {
            loop {
                if let Some(dialog) = tab.snapshot().dialog
                    && connection.blocks_execution(&tab.session_id, &dialog.dialog_id)
                    && !connection.answering(&dialog.dialog_id)
                {
                    let dismissal = connection
                        .answer_dialog(
                            &tab.session_id,
                            &dialog.dialog_id,
                            json!({"accept": false}),
                            true,
                        )
                        .await;
                    let current = tab.snapshot().dialog.as_ref() == Some(&dialog);
                    match dismissal {
                        Ok(_) if current && tab.set_dialog(None) => self.emit_tab(tab),
                        Ok(_) => {}
                        Err(CdpError::Protocol { .. }) if !current => {}
                        Err(error) => return Err(errors::from_cdp(error).into()),
                    }
                    continue;
                }

                tokio::select! {
                    () = connection.execution_changed() => {}
                    _guard = tab.automation.lock(), if !connection.executing(&tab.session_id) => {
                        if !connection.executing(&tab.session_id) {
                            return Ok(());
                        }
                    }
                }
            }
        };
        tokio::time::timeout(Duration::from_secs(5), wait)
            .await
            .map_err(|_| errors::action_failed(
                "Browser work is still running. Try taking control again after it finishes or close the tab.",
            ))?
    }

    fn can_claim(&self, tab: &Tab, actor: &BrowserActor) -> Result<(), DomainError> {
        tab.can_claim(actor)?;
        if !actor.is_agent() && self.connection(tab)?.executing(&tab.session_id) {
            return Err(errors::agent_in_control());
        }
        Ok(())
    }

    pub(super) fn claim(&self, tab: &Rc<Tab>, actor: &BrowserActor) -> Result<(), DomainError> {
        self.can_claim(tab, actor)?;
        if tab.claim(actor, self.now_ms())? {
            self.emit_tab(tab);
        }
        Ok(())
    }

    fn remove_watcher(&self, tab: &Rc<Tab>, route_id: &str) {
        if tab.remove_watcher(route_id) {
            self.reconcile_later(tab, false);
        }
    }
}

enum ResolvedNavigation {
    Url(String),
    History { entry_id: Value, url: String },
    Reload(String),
    Stop,
}

fn document_interception() -> Value {
    json!({"patterns": [{"urlPattern": "*", "resourceType": "Document", "requestStage": "Request"}]})
}

fn iframe_attachment() -> Value {
    json!({"autoAttach":true,"waitForDebuggerOnStart":true,"flatten":true,"filter":[{"type":"iframe"},{"exclude":true}]})
}

fn retire_tab(browser: Option<&Browser>, tab: &Tab) -> bool {
    if !tab.mark_closed() {
        return false;
    }
    if let Some(browser) = browser
        && browser.generation == tab.browser_generation
    {
        browser.connection.retire_session(&tab.session_id);
    }
    let mut document = tab.document.borrow_mut();
    document.isolated_sessions.clear();
    document.picker_installs.clear();
    document.worlds.clear();
    true
}

fn renderer_live(owner: &Weak<Tab>, session: &str, renderer: u64) -> bool {
    session_live(owner, session)
        && owner.upgrade().is_some_and(|tab| {
            tab.document
                .borrow()
                .isolated_sessions
                .get(session)
                .is_some_and(|frame| frame.renderer == renderer)
        })
}

fn renderer_crashed(tab: &Tab, session: &str) {
    let document = &mut *tab.document.borrow_mut();
    document.picker_installs.remove(session);
    document.worlds.remove(session);
    if let Some(frame) = document.isolated_sessions.get_mut(session) {
        frame.renderer += 1;
        frame.ready = false;
    }
}

fn session_live(owner: &Weak<Tab>, session: &str) -> bool {
    owner.upgrade().is_some_and(|tab| {
        !tab.is_closed()
            && (tab.session_id == session
                || tab
                    .document
                    .borrow()
                    .isolated_sessions
                    .contains_key(session))
    })
}

fn pending_picker_frames(owner: &Weak<Tab>, session: &str, pass: u64) -> Option<Vec<String>> {
    let live = session_live(owner, session);
    let tab = owner.upgrade()?;
    let mut document = tab.document.borrow_mut();
    let install = document
        .picker_installs
        .get_mut(session)
        .filter(|install| install.pass == pass)?;
    if live && !install.frames.is_empty() {
        install.batch = std::mem::take(&mut install.frames);
        return Some(install.batch.keys().cloned().collect());
    }
    document.picker_installs.remove(session);
    None
}

fn picker_pass_current(owner: &Weak<Tab>, session: &str, pass: u64) -> bool {
    owner.upgrade().is_some_and(|tab| {
        tab.document
            .borrow()
            .picker_installs
            .get(session)
            .is_some_and(|install| install.pass == pass)
    })
}

fn initializes_document(params: &Value) -> bool {
    matches!(
        params["name"].as_str(),
        Some("init" | "firstPaint" | "DOMContentLoaded")
    )
}

fn forget_picker_frame(tab: &Tab, session: &str, frame: &str) {
    if let Some(install) = tab.document.borrow_mut().picker_installs.get_mut(session) {
        install.frames.shift_remove(frame);
        install.batch.shift_remove(frame);
    }
}

fn picker_frame_pending(owner: &Weak<Tab>, session: &str, pass: u64, frame: &str) -> bool {
    owner.upgrade().is_some_and(|tab| {
        let document = tab.document.borrow();
        let Some(install) = document
            .picker_installs
            .get(session)
            .filter(|install| install.pass == pass)
        else {
            return false;
        };
        match install.batch.get(frame) {
            None => false,
            Some(None) => true,
            Some(Some(loader)) => install
                .frames
                .get(frame)
                .is_none_or(|queued| queued.as_ref().is_none_or(|queued| queued == loader)),
        }
    })
}

async fn run_in_current_documents(
    connection: &CdpConnection,
    session: &str,
    frames: &[String],
    source: &str,
    live: &dyn Fn() -> bool,
    attached: &dyn Fn(&str) -> bool,
    world: &dyn Fn(&str) -> Option<String>,
) {
    let session = Some(session);
    for frame in frames {
        if !live() {
            return;
        }
        if !attached(frame) {
            continue;
        }
        let _ = connection
            .call(
                session,
                "Page.createIsolatedWorld",
                json!({"frameId": frame, "worldName": ISOLATED_WORLD}),
            )
            .await;
        if !live() {
            return;
        }
        if !attached(frame) {
            continue;
        }
        let Some(context) = world(frame) else {
            continue;
        };
        let _ = connection
            .call(
                session,
                "Runtime.evaluate",
                json!({"expression": source, "uniqueContextId": context}),
            )
            .await;
    }
}

fn track_worlds(worlds: &mut HashMap<String, GarconWorld>, method: &str, params: &Value) {
    match method {
        "Runtime.executionContextCreated" => {
            let context = &params["context"];
            if context["name"] == ISOLATED_WORLD
                && let Some(frame) = context["auxData"]["frameId"].as_str()
                && let Some(unique) = context["uniqueId"].as_str().filter(|id| !id.is_empty())
            {
                worlds.insert(
                    frame.to_owned(),
                    GarconWorld {
                        number: context["id"].as_i64(),
                        unique: unique.to_owned(),
                    },
                );
            }
        }
        "Runtime.executionContextDestroyed" => {
            let unique = params["executionContextUniqueId"].as_str();
            let number = params["executionContextId"].as_i64();
            worlds.retain(|_, world| match unique {
                Some(unique) => world.unique != unique,
                None => number.is_none() || world.number != number,
            });
        }
        "Runtime.executionContextsCleared" => worlds.clear(),
        _ => {}
    }
}

fn garcon_world(owner: &Weak<Tab>, session: &str, frame: &str) -> Option<String> {
    let tab = owner.upgrade()?;
    let document = tab.document.borrow();
    Some(document.worlds.get(session)?.get(frame)?.unique.clone())
}

async fn enable_lifecycle_events(
    connection: &CdpConnection,
    session: Option<&str>,
) -> Result<(), CdpError> {
    match connection
        .call(
            session,
            "Page.setLifecycleEventsEnabled",
            json!({"enabled": true}),
        )
        .await
    {
        Err(CdpError::Closed) => Err(CdpError::Closed),
        Ok(_) | Err(CdpError::Protocol { .. } | CdpError::Timeout(_)) => Ok(()),
    }
}

async fn prepare_isolated_session(
    connection: &Rc<CdpConnection>,
    owner: &Weak<Tab>,
    session: &str,
    renderer: u64,
) -> Result<(Value, bool), CdpError> {
    let live = || {
        if renderer_live(owner, session, renderer) {
            Ok(())
        } else {
            Err(CdpError::Closed)
        }
    };
    let target = Some(session);
    live()?;
    connection.call(target, "Page.enable", json!({})).await?;
    live()?;
    if let Err(CdpError::Closed) = connection.call(target, "Runtime.enable", json!({})).await {
        return Err(CdpError::Closed);
    }
    live()?;
    enable_lifecycle_events(connection, target).await?;
    live()?;
    connection
        .call(target, "Fetch.enable", document_interception())
        .await?;
    live()?;
    connection
        .call(target, "Target.setAutoAttach", iframe_attachment())
        .await?;
    live()?;
    let initialize = match picker_registration(owner, session) {
        PickerRegistration::Registered | PickerRegistration::Pending => true,
        PickerRegistration::Absent
            if registration_attempts(owner, session) >= PICKER_REGISTRATION_ATTEMPTS =>
        {
            true
        }
        PickerRegistration::Absent => {
            let settled = start_picker_registration(connection, owner, session, renderer);
            match tokio::time::timeout(select_picker::REGISTRATION_TIMEOUT, settled).await {
                Ok(Ok(Err(CdpError::Closed))) => return Err(CdpError::Closed),
                Ok(Ok(Ok(true))) => false,
                _ => true,
            }
        }
    };
    live()?;
    let tree = connection
        .call(target, "Page.getFrameTree", json!({}))
        .await?;
    Ok((tree, initialize))
}

fn picker_registration(owner: &Weak<Tab>, session: &str) -> PickerRegistration {
    owner
        .upgrade()
        .and_then(|tab| {
            tab.document
                .borrow()
                .isolated_sessions
                .get(session)
                .map(|frame| frame.registration)
        })
        .unwrap_or_default()
}

fn registration_attempts(owner: &Weak<Tab>, session: &str) -> u32 {
    owner
        .upgrade()
        .and_then(|tab| {
            tab.document
                .borrow()
                .isolated_sessions
                .get(session)
                .map(|frame| frame.registration_attempts)
        })
        .unwrap_or_default()
}

fn count_registration_attempt(owner: &Weak<Tab>, session: &str) {
    if let Some(tab) = owner.upgrade()
        && let Some(frame) = tab.document.borrow_mut().isolated_sessions.get_mut(session)
    {
        frame.registration_attempts += 1;
    }
}

fn set_picker_registration(owner: &Weak<Tab>, session: &str, registration: PickerRegistration) {
    if let Some(tab) = owner.upgrade()
        && let Some(frame) = tab.document.borrow_mut().isolated_sessions.get_mut(session)
    {
        frame.registration = registration;
    }
}

fn start_picker_registration(
    connection: &Rc<CdpConnection>,
    owner: &Weak<Tab>,
    session: &str,
    renderer: u64,
) -> oneshot::Receiver<Result<bool, CdpError>> {
    set_picker_registration(owner, session, PickerRegistration::Pending);
    let (sender, receiver) = oneshot::channel();
    let (connection, owner, session) = (Rc::clone(connection), owner.clone(), session.to_owned());
    spawn_local(async move {
        if !renderer_live(&owner, &session, renderer) {
            set_picker_registration(&owner, &session, PickerRegistration::Absent);
            return;
        }
        count_registration_attempt(&owner, &session);
        let registration =
            select_picker::register_until_settled(&connection, Some(&session), ISOLATED_WORLD);
        tokio::pin!(registration);
        let outcome = loop {
            tokio::select! {
                outcome = &mut registration => break outcome,
                () = tokio::time::sleep(SESSION_LIVENESS_CHECK) => {
                    if !session_live(&owner, &session) {
                        return;
                    }
                }
            }
        };
        let registration = if matches!(outcome, Ok(true)) {
            PickerRegistration::Registered
        } else {
            PickerRegistration::Absent
        };
        set_picker_registration(&owner, &session, registration);
        let _ = sender.send(outcome);
    });
    receiver
}

fn unreachable_url<'a>(tab: &Tab, frame: &'a Value) -> Option<&'a str> {
    if frame["id"] != tab.target_id
        || frame["url"] != "chrome-error://chromewebdata/"
        || frame.get("parentId").is_some()
    {
        return None;
    }
    frame["unreachableUrl"]
        .as_str()
        .filter(|url| !url.is_empty())
}

pub(super) fn document_origin(tab: &Tab, frame: &Value) -> String {
    if unreachable_url(tab, frame).is_some() {
        return ERROR_DOCUMENT.into();
    }
    let url = frame["url"].as_str().unwrap_or_default();
    if url.starts_with("about:") || url.starts_with("blob:") {
        if let Some(origin) = frame["securityOrigin"]
            .as_str()
            .filter(|origin| origin.starts_with("http://") || origin.starts_with("https://"))
        {
            return origin.into();
        }
        if let Some(parent) = frame["parentId"].as_str()
            && matches!(url, "about:blank" | "about:srcdoc")
        {
            return tab.frame_origin(parent).unwrap_or_default();
        }
        if url == "about:blank"
            && let Some(origin) = tab.document.borrow().inherited_origin.as_ref()
        {
            return origin.clone();
        }
    }
    url.into()
}

pub(super) fn denies(
    policy: &garcon_contract::browser::BrowserAgentPolicy,
    url: &str,
    kind: BrowserSitePermissionKind,
) -> bool {
    if url == ERROR_DOCUMENT {
        return !matches!(kind, BrowserSitePermissionKind::Access);
    }
    if url
        .get(..5)
        .is_some_and(|scheme| scheme.eq_ignore_ascii_case("data:"))
    {
        return true;
    }
    let Ok(parsed) = Url::parse(url) else {
        return true;
    };
    match parsed.scheme() {
        "http" | "https" => !policy.allows(&parsed, kind),
        "about" if parsed.path() == "blank" => {
            !matches!(kind, BrowserSitePermissionKind::Access) && !policy.allows(&parsed, kind)
        }
        "blob" => Url::parse(&parsed.origin().ascii_serialization())
            .map_or(true, |origin| !policy.allows(&origin, kind)),
        _ => true,
    }
}

fn call_signal<'a>(options: &'a Option<BrowserCall<'_>>) -> Option<&'a CancellationToken> {
    match options {
        Some(BrowserCall::Executor(options)) => options.signal.as_ref(),
        Some(BrowserCall::CancellableController { signal, .. }) => Some(signal),
        Some(BrowserCall::Controller(_)) | None => None,
    }
}

async fn cancellable<T>(
    options: &Option<BrowserCall<'_>>,
    work: impl Future<Output = ExecutorResult<T>>,
) -> ExecutorResult<T> {
    let Some(signal) = call_signal(options) else {
        return work.await;
    };
    tokio::select! {
        biased;
        () = signal.cancelled() => Err(errors::cancelled().into()),
        result = work => result,
    }
}

fn is_detached_page(error: &CdpError) -> bool {
    matches!(error, CdpError::Protocol { message, .. } if message == "Not attached to an active page")
}

fn screencast_params(tab: &Tab) -> Value {
    let viewport = tab.snapshot().viewport;
    let width = f64::from(viewport.width) * viewport.device_scale_factor;
    let height = f64::from(viewport.height) * viewport.device_scale_factor;
    let reductions = tab
        .capture
        .borrow()
        .screencast_quality
        .saturating_sub(SCREENCAST_QUALITIES.len() - 1);
    let scale = (SCREENCAST_MAX_WIDTH / width)
        .min(SCREENCAST_MAX_HEIGHT / height)
        .min(1.0)
        * 0.75_f64.powi(reductions as i32);
    json!({
        "format": "jpeg",
        "quality": SCREENCAST_QUALITIES[tab.capture.borrow().screencast_quality.min(SCREENCAST_QUALITIES.len() - 1)],
        "maxWidth": (width * scale).round(),
        "maxHeight": (height * scale).round(),
        "everyNthFrame": 1,
        "sendLastFrame": true,
    })
}

struct DirGuard(Option<PathBuf>);

impl Drop for DirGuard {
    fn drop(&mut self) {
        if let Some(path) = self.0.take() {
            remove_dir_later(path);
        }
    }
}

async fn prepare_private_dir(path: PathBuf) -> std::io::Result<()> {
    tokio::task::spawn_blocking(move || prepare_private_dir_blocking(&path))
        .await
        .map_err(std::io::Error::other)?
}

fn prepare_private_dir_blocking(path: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::MetadataExt;
    match garcon_base::private_file::directory_builder().create(path) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error),
    }
    let metadata = std::fs::symlink_metadata(path)?;
    let owner = rustix::process::geteuid().as_raw();
    if !metadata.file_type().is_dir() || metadata.uid() != owner || metadata.mode() & 0o077 != 0 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            format!(
                "{} is not a private directory owned by this user",
                path.display()
            ),
        ));
    }
    Ok(())
}

pub(super) fn check_agent_access(actor: &BrowserActor, url: &str) -> Result<(), DomainError> {
    let BrowserActor::Agent { policy } = actor else {
        return Ok(());
    };
    if denies(policy, url, BrowserSitePermissionKind::Access) {
        Err(errors::site_denied("access", url))
    } else {
        Ok(())
    }
}

pub(super) async fn wait_for_load(tab: &Tab, epoch: u64) {
    let deadline = Instant::now() + AGENT_LOAD_WAIT;
    tokio::time::sleep(Duration::from_millis(100)).await;
    while tab.state.borrow().loading
        && !tab.is_closed()
        && tab.control_epoch() == epoch
        && tab.handoff().is_none()
        && Instant::now() < deadline
    {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

fn metrics(viewport: BrowserViewport) -> Value {
    json!({
        "width": viewport.width,
        "height": viewport.height,
        "deviceScaleFactor": viewport.device_scale_factor,
        "mobile": false,
    })
}

fn new_tab_id() -> String {
    uuid::Uuid::new_v4().simple().to_string()[..12].to_owned()
}

pub(super) fn published_url(url: &str) -> String {
    let prefix = &url[..url.floor_char_boundary(garcon_contract::browser::BROWSER_MAX_URL_BYTES)];
    if let Some((scheme, body)) = prefix.split_once(':') {
        if scheme.eq_ignore_ascii_case("blob") {
            return format!("blob:[{} bytes]", url.len());
        }
        if scheme.eq_ignore_ascii_case("data") {
            let media = body
                .split([';', ','])
                .next()
                .filter(|value| {
                    value.len() <= 64
                        && value.contains('/')
                        && value
                            .bytes()
                            .all(|byte| byte.is_ascii_alphanumeric() || b"/.-+".contains(&byte))
                })
                .unwrap_or("application/octet-stream");
            return format!("data:{media},[{} bytes]", url.len());
        }
    }
    prefix.to_owned()
}

fn truncate_chars(text: &str, limit: usize) -> String {
    text.chars().take(limit).collect()
}

fn remove_dir_later(path: PathBuf) {
    let remove = move || {
        let _ = std::fs::remove_dir_all(path);
    };
    match tokio::runtime::Handle::try_current() {
        Ok(handle) => drop(handle.spawn_blocking(remove)),
        Err(_) => remove(),
    }
}

async fn run_input(
    connection: Rc<CdpConnection>,
    tab: Weak<Tab>,
    mut receiver: mpsc::Receiver<(u64, BrowserInputEvent)>,
) {
    while let Some((epoch, event)) = receiver.recv().await {
        let Some(current) = tab.upgrade() else {
            return;
        };
        if current.is_closed()
            || current.holder() != BrowserHolder::User
            || current.control_epoch() != epoch
        {
            continue;
        }
        let session_id = current.session_id.clone();
        let session = Some(session_id.as_str());
        let _ = match event {
            BrowserInputEvent::Mouse {
                action,
                x,
                y,
                button,
                buttons,
                click_count,
                modifiers,
            } => {
                let kind = match action {
                    garcon_contract::browser::BrowserMouseAction::Move => "mouseMoved",
                    garcon_contract::browser::BrowserMouseAction::Down => "mousePressed",
                    garcon_contract::browser::BrowserMouseAction::Up => "mouseReleased",
                };
                connection
                    .call(
                        session,
                        "Input.dispatchMouseEvent",
                        json!({
                            "type": kind, "x": x, "y": y, "button": button,
                            "buttons": buttons, "clickCount": click_count, "modifiers": modifiers,
                        }),
                    )
                    .await
            }
            BrowserInputEvent::Wheel {
                x,
                y,
                delta_x,
                delta_y,
                modifiers,
            } => {
                connection
                    .call(
                        session,
                        "Input.dispatchMouseEvent",
                        json!({
                            "type": "mouseWheel", "x": x, "y": y,
                            "deltaX": delta_x, "deltaY": delta_y, "modifiers": modifiers,
                        }),
                    )
                    .await
            }
            BrowserInputEvent::Key {
                action,
                key,
                code,
                modifiers,
                repeat,
            } => {
                let params = match action {
                    garcon_contract::browser::BrowserKeyAction::Down => {
                        keys::key_down_params(&key, &code, modifiers, repeat)
                    }
                    garcon_contract::browser::BrowserKeyAction::Up => {
                        keys::key_up_params(&key, &code, modifiers)
                    }
                };
                connection
                    .call(session, "Input.dispatchKeyEvent", params)
                    .await
            }
            BrowserInputEvent::Text { text } => {
                connection
                    .call(session, "Input.insertText", json!({"text": text}))
                    .await
            }
        };
    }
}

#[async_trait(?Send)]
impl ExecutionBrowserService for BrowserRuntime {
    async fn subscribe(
        &self,
        sink: Rc<dyn BrowserEventSink>,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<BrowserList> {
        let connection_id = sink.connection_id().to_owned();
        self.unsubscribe(&connection_id);
        let displaced = self.0.state.borrow_mut().sinks.insert(connection_id, sink);
        drop(displaced);
        Ok(self.current_list().await)
    }

    fn unsubscribe(&self, connection_id: &str) {
        let removed = self.0.state.borrow_mut().sinks.shift_remove(connection_id);
        drop(removed);
    }

    async fn list(&self, options: Option<BrowserCall<'_>>) -> ExecutorResult<BrowserList> {
        let mut list = cancellable(&options, async { Ok(self.current_list().await) }).await?;
        if let Some(
            BrowserCall::Controller(check) | BrowserCall::CancellableController { check, .. },
        ) = options
        {
            let policy = check()?;
            policy.validate().map_err(errors::validation)?;
            let actor = BrowserActor::Agent { policy };
            let tabs = &self.0.state.borrow().tabs;
            for entry in &mut list.tabs {
                if entry.dialog.is_some()
                    && tabs
                        .get(&entry.tab_id)
                        .is_none_or(|tab| authorize_dialog(tab, &actor).is_err())
                {
                    entry.dialog = None;
                }
            }
        }
        Ok(list)
    }

    async fn open(
        &self,
        request: BrowserOpenRequest,
        options: Option<BrowserCall<'_>>,
    ) -> ExecutorResult<BrowserTabResponse> {
        cancellable(&options, self.open_tab(request)).await
    }

    async fn close(
        &self,
        request: BrowserCloseRequest,
        _: Option<BrowserCall<'_>>,
    ) -> ExecutorResult<BrowserCloseResponse> {
        self.close_tab(request).await
    }

    async fn navigate(
        &self,
        request: BrowserNavigateRequest,
        options: Option<BrowserCall<'_>>,
    ) -> ExecutorResult<BrowserTabResponse> {
        cancellable(&options, self.navigate_tab(request)).await
    }

    async fn control(
        &self,
        request: BrowserControlRequest,
        options: Option<BrowserCall<'_>>,
    ) -> ExecutorResult<BrowserTabResponse> {
        let tab = self.tab(&request.target)?;
        if tab.handoff().is_some() {
            return Err(errors::agent_in_control().into());
        }
        let connection = self.connection(&tab)?;
        let mut handoff = None;
        if request.actor == BrowserActor::User && request.action == BrowserControlAction::Take {
            if tab.holder() == BrowserHolder::User {
                return Ok(self.response(&tab));
            }
            tab.ownership.borrow_mut().handoff = Some(PendingTake::Waiting);
            handoff = Some(TakeGuard {
                runtime: self,
                tab: &tab,
            });
            let epoch = tab.control_epoch();
            cancellable(&options, self.wait_for_user_control(&tab, &connection)).await?;
            if tab.is_closed() || connection.is_closed() || epoch != tab.control_epoch() {
                return Err(errors::tab_not_found(&tab.id).into());
            }
        } else if connection.executing(&tab.session_id) {
            return Err(errors::agent_in_control().into());
        }
        if request.actor.is_agent() && request.action == BrowserControlAction::Take {
            tab.can_claim(&request.actor)?;
            self.authorized_document(&tab, &request.actor).await?;
        }
        if call_signal(&options).is_some_and(CancellationToken::is_cancelled) {
            return Err(errors::cancelled().into());
        }
        let changed = tab.control(&request.actor, request.action, self.now_ms())?;
        drop(handoff);
        if changed {
            self.emit_tab(&tab);
        }
        Ok(self.response(&tab))
    }

    async fn dialog(
        &self,
        request: BrowserDialogRequest,
        options: Option<BrowserCall<'_>>,
    ) -> ExecutorResult<BrowserTabResponse> {
        cancellable(&options, self.answer_dialog(request)).await
    }

    async fn watch(
        &self,
        request: BrowserWatchRequest,
        frames: Rc<dyn BrowserFrameSink>,
    ) -> ExecutorResult<()> {
        let tab = self.tab(&request.target)?;
        let route_id = frames.route_id().to_owned();
        if !request.watching {
            let current = tab.capture.borrow().watchers.get(&route_id).cloned();
            let matches = current.is_some_and(|current| {
                current.stream_id() == frames.stream_id()
                    && tab
                        .capture
                        .borrow()
                        .watchers
                        .get(&route_id)
                        .is_some_and(|live| Rc::ptr_eq(live, &current))
            });
            if matches {
                self.remove_watcher(&tab, &route_id);
            }
            return Ok(());
        }
        tab.add_watcher(route_id.clone(), Rc::clone(&frames));
        let already_casting = tab.is_casting();
        self.reconcile_screencast(&tab, false).await?;
        if already_casting {
            let frame = tab.capture.borrow().last_frame.clone();
            if let Some(frame) = frame
                && !frames.offer_frame(&frame)
            {
                tab.capture.borrow_mut().frame_retry.insert(route_id);
                self.arm_frame_retry(&tab);
            }
        }
        Ok(())
    }

    fn end_frames(&self, route_id: &str) {
        for tab in self.tabs() {
            self.remove_watcher(&tab, route_id);
        }
    }

    async fn input(&self, request: BrowserInputRequest) -> ExecutorResult<()> {
        let tab = self.tab(&request.target)?;
        request.event.validate().map_err(errors::validation)?;
        self.claim(&tab, &BrowserActor::User)?;
        tab.input
            .try_send((tab.control_epoch(), request.event))
            .map_err(|_| {
                errors::action_failed("Too much input is waiting for this tab; try again.")
            })?;
        Ok(())
    }

    async fn resize(&self, request: BrowserResizeRequest) -> ExecutorResult<()> {
        let tab = self.tab(&request.target)?;
        request.viewport.validate().map_err(errors::validation)?;
        let _serialized = tab.screencast_lock.lock().await;
        if tab.handoff().is_some() || tab.holder() == BrowserHolder::Agent {
            return Err(errors::agent_in_control().into());
        }
        let changed =
            tab.capture.borrow().metrics_uncertain || tab.snapshot().viewport != request.viewport;
        if changed {
            tab.capture.borrow_mut().metrics_uncertain = true;
            self.connection(&tab)?
                .call(
                    Some(&tab.session_id),
                    "Emulation.setDeviceMetricsOverride",
                    metrics(request.viewport),
                )
                .await
                .map_err(errors::from_cdp)?;
            tab.capture.borrow_mut().metrics_uncertain = false;
            tab.update(|state| state.viewport = request.viewport);
            tab.capture.borrow_mut().screencast_quality = 0;
            self.emit_tab(&tab);
        }
        let result = self.reconcile_screencast_locked(&tab, changed).await;
        let missing_capture =
            !tab.is_closed() && !tab.is_casting() && !tab.capture.borrow().watchers.is_empty();
        match result {
            Ok(()) if missing_capture => Err(errors::unavailable(
                "The browser preview is waiting for an active page after resizing.",
            )
            .into()),
            Ok(()) => Ok(()),
            Err(mut error) => {
                if missing_capture
                    && error.code == garcon_contract::error_codes::ErrorCode::BROWSER_ACTION_FAILED
                {
                    error.retryable = true;
                }
                Err(error.into())
            }
        }
    }

    async fn automate(
        &self,
        request: BrowserAutomationRequest,
        options: Option<BrowserCall<'_>>,
    ) -> ExecutorResult<BrowserAutomationResponse> {
        let dispatched = Cell::new(false);
        let result = cancellable(&options, self.run_automation(request, &dispatched)).await;
        if dispatched.get()
            && let Err(error) = &result
            && let Some(domain) = as_domain_error(error.as_ref())
            && (400..500).contains(&domain.status)
        {
            return Err(DomainError::new(
                garcon_contract::error_codes::ErrorCode::BROWSER_ACTION_PARTIAL,
                format!(
                    "{} The action may have partially completed. Inspect the tab before retrying.",
                    domain.message
                ),
                422,
                false,
            )
            .into());
        }
        result
    }
}

impl BrowserRuntime {
    async fn open_tab(&self, request: BrowserOpenRequest) -> ExecutorResult<BrowserTabResponse> {
        let viewport = request.viewport.unwrap_or(BrowserViewport::DEFAULT);
        viewport.validate().map_err(errors::validation)?;
        let url = request
            .url
            .as_deref()
            .filter(|url| !url.trim().is_empty())
            .map(normalize_browser_url)
            .transpose()
            .map_err(errors::validation)?;
        if let Some(url) = &url {
            check_agent_access(&request.actor, url)?;
        }
        let ensure = PhaseTimer::start("browser-worker", "ensure");
        let browser = ensure.result(self.ensure_browser().await)?;
        if self.tab_count() >= BROWSER_MAX_TABS {
            return Err(errors::tab_limit().into());
        }
        self.0.state.borrow_mut().pending_opens += 1;
        let mut pending = PendingOpen {
            runtime: self.clone(),
            browser: browser.clone(),
            target: None,
            registered: None,
        };
        let creating = spawn_local(async move {
            let create = PhaseTimer::start("browser-worker", "Target.createTarget");
            let created = create
                .result(
                    pending
                        .browser
                        .connection
                        .call(None, "Target.createTarget", json!({"url": "about:blank"}))
                        .await,
                )
                .map_err(errors::from_cdp)?;
            let target_id = created["targetId"]
                .as_str()
                .ok_or_else(|| errors::unavailable("The browser did not create the tab."))?
                .to_owned();
            pending.target = Some(target_id);
            Ok::<_, DomainError>(pending)
        });
        let mut pending = tokio::time::timeout(super::cdp::DEFAULT_CALL_TIMEOUT, creating)
            .await
            .map_err(|_| errors::from_cdp(CdpError::Timeout("Target.createTarget".into())))?
            .map_err(|_| errors::cancelled())??;
        let target_id = pending.target.clone().ok_or_else(errors::cancelled)?;
        let attach = PhaseTimer::start("browser-worker", "attach");
        let (session_id, context) =
            attach.result(self.attach_target(&browser, &target_id, viewport).await)?;
        let registration = PhaseTimer::start("browser-worker", "register");
        let opener = if request.actor.is_agent() {
            BrowserOpener::Agent
        } else {
            BrowserOpener::User
        };
        let tab = self.register_tab(&browser, target_id, session_id, opener, viewport);
        {
            let mut document = tab.document.borrow_mut();
            document.main_context = context.unique;
            document
                .worlds
                .insert(tab.session_id.clone(), context.worlds);
            document.context_number = context.number;
        }
        self.0.state.borrow_mut().pending_opens -= 1;
        registration.result(tab.claim(&request.actor, self.now_ms()))?;
        pending.registered = Some((tab.clone(), tab.control_epoch()));
        self.replay_unclaimed_pauses(&tab);
        browser.connection.notify(
            Some(&tab.session_id),
            "Runtime.runIfWaitingForDebugger",
            json!({}),
        );
        let emit = PhaseTimer::start("browser-worker", "emit");
        self.emit_tab(&tab);
        emit.finish("ok");
        if let Some(url) = url {
            let navigate = PhaseTimer::start("browser-worker", "navigate");
            navigate.result(
                self.execute_navigation(&tab, &request.actor, ResolvedNavigation::Url(url))
                    .await,
            )?;
        }
        pending.target = None;
        Ok(self.response(&tab))
    }

    async fn close_tab(
        &self,
        request: BrowserCloseRequest,
    ) -> ExecutorResult<BrowserCloseResponse> {
        let tab = match self.tab(&request.target) {
            Ok(tab) => tab,
            Err(error) if error.code.as_str() == "BROWSER_TAB_NOT_FOUND" => {
                return Ok(BrowserCloseResponse {
                    runtime_id: self.runtime_id().to_owned(),
                    tab_id: request.target.tab_id,
                    closed: false,
                });
            }
            Err(error) => return Err(error.into()),
        };
        if request.actor.is_agent() {
            tab.can_claim(&request.actor)?;
        }
        if let Some(browser) = self.browser() {
            let runtime = Rc::downgrade(&self.0);
            let owner = Rc::downgrade(&tab);
            let result = browser
                .connection
                .close_target(
                    &tab.target_id,
                    request.actor.is_agent().then_some(tab.session_id.as_str()),
                    move || {
                        if let (Some(inner), Some(tab)) = (runtime.upgrade(), owner.upgrade()) {
                            BrowserRuntime(inner)
                                .close_tab_locally(&tab, BrowserCloseReason::Closed);
                        }
                    },
                )
                .await;
            if !tab.is_closed()
                && self
                    .browser()
                    .is_some_and(|live| Rc::ptr_eq(&live, &browser))
            {
                result.map_err(errors::from_cdp)?;
                return Err(
                    errors::action_failed("Chromium did not confirm closing the tab.").into(),
                );
            }
        }
        self.close_tab_locally(&tab, BrowserCloseReason::Closed);
        Ok(BrowserCloseResponse {
            runtime_id: self.runtime_id().to_owned(),
            tab_id: tab.id.clone(),
            closed: true,
        })
    }

    async fn navigate_tab(
        &self,
        request: BrowserNavigateRequest,
    ) -> ExecutorResult<BrowserTabResponse> {
        let tab = self.tab(&request.target)?;
        if request.actor.is_agent() && tab.snapshot().dialog.is_some() {
            return Err(errors::dialog_open().into());
        }
        self.can_claim(&tab, &request.actor)?;
        let resolved = self
            .resolve_navigation(&tab, &request.actor, &request.navigation)
            .await?;
        if request.actor.is_agent() {
            self.authorized_document(&tab, &request.actor).await?;
        }
        self.claim(&tab, &request.actor)?;
        self.execute_navigation(&tab, &request.actor, resolved)
            .await?;
        Ok(self.response(&tab))
    }

    async fn answer_dialog(
        &self,
        request: BrowserDialogRequest,
    ) -> ExecutorResult<BrowserTabResponse> {
        let tab = self.tab(&request.target)?;
        let Some(dialog) = tab.snapshot().dialog else {
            return Err(errors::action_failed("No JavaScript dialog is open in this tab.").into());
        };
        if dialog.dialog_id != request.dialog_id
            || self.connection(&tab)?.answering(&request.dialog_id)
        {
            return Err(errors::action_failed(
                "The JavaScript dialog has changed. Check the current dialog before answering.",
            )
            .into());
        }
        let prompt_text = match (dialog.kind, request.prompt_text) {
            (BrowserDialogKind::Prompt, Some(text)) => {
                if text.chars().count() > 64 * 1024 {
                    return Err(DomainError::new_validation(
                        "Prompt answers cannot exceed 65536 characters.",
                    )
                    .into());
                }
                Some(text)
            }
            (BrowserDialogKind::Prompt, None) => tab.dialog.borrow().prompt_default.clone(),
            (_, Some(_)) => {
                return Err(DomainError::new_validation(
                    "Only a prompt dialog takes text; answer this dialog without --text.",
                )
                .into());
            }
            (_, None) => None,
        };
        authorize_dialog(&tab, &request.actor)?;
        let generation = tab.dialog_generation();
        self.claim(&tab, &request.actor)?;
        let connection = self.connection(&tab)?;
        let mut params = json!({"accept": request.accept});
        if request.accept
            && let Some(text) = prompt_text
        {
            params["promptText"] = Value::String(text);
        }
        connection
            .answer_dialog(
                &tab.session_id,
                &request.dialog_id,
                params,
                request.actor.is_agent(),
            )
            .await
            .map_err(errors::from_cdp)?;
        if generation == tab.dialog_generation() && tab.set_dialog(None) {
            self.emit_tab(&tab);
        }
        Ok(self.response(&tab))
    }

    async fn run_automation(
        &self,
        request: BrowserAutomationRequest,
        dispatched: &Cell<bool>,
    ) -> ExecutorResult<BrowserAutomationResponse> {
        let tab = self.tab(&request.target)?;
        request.action.validate().map_err(errors::validation)?;
        request.policy.validate().map_err(errors::validation)?;
        let initial_epoch = tab.control_epoch();
        if tab.handoff().is_some() {
            return Err(errors::user_in_control().into());
        }
        let _serialized = tab.automation.lock().await;
        if initial_epoch != tab.control_epoch() || self.connection(&tab)?.executing(&tab.session_id)
        {
            return Err(
                errors::action_failed("Browser work is still running or control changed.").into(),
            );
        }
        let actor = BrowserActor::Agent {
            policy: request.policy,
        };
        if tab.snapshot().dialog.is_some() {
            return Err(errors::dialog_open().into());
        }
        tab.can_claim(&actor)?;
        self.authorized_document(&tab, &actor).await?;
        if matches!(request.action, BrowserAutomationAction::Screenshot) {
            super::automation::authorize_capture(self.connection(&tab)?.as_ref(), &tab, &actor)
                .await?;
        }
        super::automation::preflight(self, &tab, &actor, &request.action).await?;
        if matches!(request.action, BrowserAutomationAction::Press { .. }) {
            super::automation::authorize_focus(self.connection(&tab)?.as_ref(), &tab, &actor)
                .await?;
        }
        self.claim(&tab, &actor)?;
        let epoch = tab.control_epoch();
        let result =
            super::automation::run(self, &tab, &actor, &request.action, epoch, dispatched).await?;
        Ok(BrowserAutomationResponse {
            runtime_id: self.runtime_id().to_owned(),
            tab: tab.snapshot(),
            result,
        })
    }
}

fn authorize_dialog(tab: &Tab, actor: &BrowserActor) -> Result<(), DomainError> {
    tab.can_claim(actor)?;
    if !actor.is_agent() {
        return Ok(());
    }
    let frames = &tab.document.borrow().frames;
    let dialog_origin = &tab.dialog.borrow().origin;
    let Some((id, origin)) = dialog_origin.as_ref() else {
        return Err(errors::site_denied("access", "unknown dialog frame"));
    };
    if frames.get(id) != Some(origin) {
        return Err(errors::site_denied("access", "changed dialog frame"));
    }
    check_agent_access(actor, origin)?;
    check_agent_access(actor, frames.get(&tab.target_id).map_or("", String::as_str))
}

#[cfg(test)]
pub(super) mod testing {
    use super::*;

    #[test]
    fn shutdown_releases_sinks_after_publishing_the_closed_phase() {
        struct Sink(Weak<Inner>, Rc<Cell<bool>>);
        impl BrowserEventSink for Sink {
            fn connection_id(&self) -> &str {
                "reentrant"
            }
            fn send_event(&self, _: &BrowserEvent) {}
        }
        impl Drop for Sink {
            fn drop(&mut self) {
                let runtime = BrowserRuntime(self.0.upgrade().unwrap());
                assert!(runtime.0.state.borrow().phase == RuntimePhase::ShutDown);
                runtime.unsubscribe(self.connection_id());
                runtime.shutdown();
                self.1.set(true);
            }
        }
        let runtime = BrowserRuntime::new(BrowserRuntimeOptions::new("sink-release"));
        let released = Rc::new(Cell::new(false));
        let sink = Rc::new(Sink(Rc::downgrade(&runtime.0), released.clone()));
        runtime
            .0
            .state
            .borrow_mut()
            .sinks
            .insert(sink.connection_id().into(), sink);
        runtime.shutdown();
        assert!(released.get());
    }

    #[test]
    fn creates_an_owner_only_browser_base_directory() {
        use std::os::unix::fs::PermissionsExt;

        let root = tempfile::tempdir().unwrap();
        let base = root.path().join("browser");
        prepare_private_dir_blocking(&base).unwrap();

        let mode = std::fs::metadata(&base).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700);
    }

    #[test]
    fn refuses_a_symlinked_browser_base_directory() {
        let root = tempfile::tempdir().unwrap();
        let target = tempfile::tempdir().unwrap();
        let base = root.path().join("browser");
        std::os::unix::fs::symlink(target.path(), &base).unwrap();

        let error = prepare_private_dir_blocking(&base).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
        assert!(base.symlink_metadata().unwrap().is_symlink());
        assert_eq!(target.path().read_dir().unwrap().count(), 0);
    }

    pub(in crate::browser) fn buffered_pause_sessions(runtime: &BrowserRuntime) -> usize {
        runtime.0.state.borrow().unclaimed_pauses.len()
    }

    pub(in crate::browser) fn install_browser(
        runtime: &BrowserRuntime,
        connection: Rc<CdpConnection>,
        target_id: &str,
        session_id: &str,
    ) -> Rc<Tab> {
        let generation = runtime.0.state.borrow().generation + 1;
        runtime.0.state.borrow_mut().generation = generation;
        let process = launch::testing::detached_process();
        let browser = runtime.wire_browser(connection, process, generation);
        let displaced = runtime
            .0
            .state
            .borrow_mut()
            .browser
            .replace(Rc::clone(&browser));
        drop(displaced);
        runtime.register_tab(
            &browser,
            target_id.to_owned(),
            session_id.to_owned(),
            BrowserOpener::User,
            BrowserViewport::DEFAULT,
        )
    }
}
