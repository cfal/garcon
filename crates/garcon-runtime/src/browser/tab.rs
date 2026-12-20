use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use garcon_contract::browser::{
    BROWSER_MAX_TAB_DOWNLOADS, BrowserActor, BrowserAgentPolicy, BrowserControlAction,
    BrowserDialog, BrowserDownload, BrowserFrame, BrowserHolder, BrowserInputEvent, BrowserOpener,
    BrowserTab, BrowserViewport,
};
use garcon_interface::{browser::BrowserFrameSink, domain_error::DomainError};
use indexmap::{IndexMap, IndexSet};
use tokio::sync::mpsc;

use super::errors;

const AGENT_IDLE_CLOSE: Duration = Duration::from_secs(30 * 60);
pub(super) const INPUT_QUEUE_EVENTS: usize = 512;
pub(super) const SCREENCAST_QUALITIES: [u32; 3] = [70, 50, 35];

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct RefTarget {
    pub backend_node_id: i64,
    pub frame_id: Option<String>,
    pub frame_url: Rc<str>,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum PickerRegistration {
    #[default]
    Absent,
    Pending,
    Registered,
}

pub(super) struct IsolatedFrame {
    pub origins: HashMap<String, String>,
    pub parent_session: String,
    pub frame_id: String,
    pub ready: bool,
    pub renderer: u64,
    pub registration: PickerRegistration,
    pub registration_attempts: u32,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum PendingTake {
    Waiting,
    DiscardFailedOpen,
}

#[derive(Default)]
pub(super) struct TabOwnership {
    pub agent_policy: Option<BrowserAgentPolicy>,
    pub last_agent_activity_ms: i64,
    pub control_epoch: u64,
    pub handoff: Option<PendingTake>,
    pub closed: bool,
}

#[derive(Default)]
pub(super) struct DocumentState {
    pub refs: HashMap<String, RefTarget>,
    pub issued_refs: usize,
    pub document_generation: u64,
    pub main_document_generation: u64,
    pub main_context: Option<String>,
    pub context_number: Option<i64>,
    pub isolated_sessions: IndexMap<String, IsolatedFrame>,
    pub inherited_origin: Option<String>,
    pub frames: HashMap<String, String>,
    pub picker_installs: HashMap<String, PickerInstall>,
    pub picker_passes: u64,
    pub worlds: HashMap<String, HashMap<String, GarconWorld>>,
}

pub(super) struct GarconWorld {
    pub number: Option<i64>,
    pub unique: String,
}

#[derive(Default)]
pub(super) struct PickerInstall {
    pub pass: u64,
    pub frames: IndexMap<String, Option<String>>,
    pub batch: IndexMap<String, Option<String>>,
    pub running: bool,
}

#[derive(Default, PartialEq, Eq)]
enum Metadata {
    #[default]
    Idle,
    Dirty,
    Coalescing,
}

#[derive(Default)]
pub(super) struct DeliveryState {
    metadata: Metadata,
    pub history_armed: bool,
    pub history_revision: u64,
}

impl DeliveryState {
    pub(super) fn queue_metadata(&mut self) -> bool {
        std::mem::replace(&mut self.metadata, Metadata::Dirty) == Metadata::Idle
    }

    pub(super) fn consume_metadata(&mut self) -> bool {
        if self.metadata != Metadata::Dirty {
            return false;
        }
        self.metadata = Metadata::Coalescing;
        true
    }

    pub(super) fn finish_metadata(&mut self) -> bool {
        if self.metadata == Metadata::Dirty {
            return false;
        }
        self.metadata = Metadata::Idle;
        true
    }

    pub(super) fn queue_history(&mut self) -> bool {
        self.history_revision += 1;
        !std::mem::replace(&mut self.history_armed, true)
    }
}

#[derive(Default)]
pub(super) struct DialogState {
    pub origin: Option<(String, String)>,
    pub generation: u64,
    pub prompt_default: Option<String>,
}

#[derive(Default, PartialEq, Eq)]
enum CapturePhase {
    #[default]
    Stopped,
    Running,
    ResumeRequested,
}

#[derive(Default)]
pub(super) struct CaptureState {
    pub watchers: IndexMap<String, Rc<dyn BrowserFrameSink>>,
    phase: CapturePhase,
    pub metrics_uncertain: bool,
    pub last_frame_timestamp: Option<f64>,
    pub frame_seq: u64,
    pub last_frame: Option<BrowserFrame>,
    pub frame_retry: IndexSet<String>,
    pub frame_retry_armed: bool,
    pub last_ack: Option<tokio::time::Instant>,
    pub screencast_quality: usize,
    pub reducing_capture: bool,
}

pub(super) struct Tab {
    pub capture: RefCell<CaptureState>,
    pub dialog: RefCell<DialogState>,
    pub delivery: RefCell<DeliveryState>,
    pub document: RefCell<DocumentState>,
    pub ownership: RefCell<TabOwnership>,
    pub id: String,
    pub target_id: String,
    pub session_id: String,
    pub browser_generation: u64,
    pub state: RefCell<BrowserTab>,
    pub screencast_lock: tokio::sync::Mutex<()>,
    pub downloads_lock: tokio::sync::Mutex<()>,
    pub input: mpsc::Sender<(u64, BrowserInputEvent)>,
    pub automation: tokio::sync::Mutex<()>,
}

impl Tab {
    pub(super) fn is_casting(&self) -> bool {
        self.capture.borrow().phase != CapturePhase::Stopped
    }

    pub(super) fn start_capture(&self) {
        let mut capture = self.capture.borrow_mut();
        capture.reducing_capture = false;
        capture.phase = CapturePhase::Running;
    }

    pub(super) fn stop_capture(&self) -> bool {
        let mut capture = self.capture.borrow_mut();
        std::mem::take(&mut capture.phase) == CapturePhase::ResumeRequested
    }

    pub(super) fn request_resume(&self) -> bool {
        let mut capture = self.capture.borrow_mut();
        if capture.phase == CapturePhase::Stopped {
            return !capture.watchers.is_empty();
        }
        capture.phase = CapturePhase::ResumeRequested;
        false
    }

    pub(super) fn add_watcher(&self, route_id: String, sink: Rc<dyn BrowserFrameSink>) {
        let previous = {
            let mut capture = self.capture.borrow_mut();
            if capture.watchers.is_empty() {
                capture.screencast_quality = 0;
            }
            capture.watchers.insert(route_id, sink)
        };
        drop(previous);
    }

    pub(super) fn remove_watcher(&self, route_id: &str) -> bool {
        let (removed, empty) = {
            let mut capture = self.capture.borrow_mut();
            let removed = capture.watchers.shift_remove(route_id);
            capture.frame_retry.shift_remove(route_id);
            (removed, capture.watchers.is_empty())
        };
        removed.is_some() && empty
    }

    pub(super) fn is_closed(&self) -> bool {
        self.ownership.borrow().closed
    }

    pub(super) fn mark_closed(&self) -> bool {
        let mut owner = self.ownership.borrow_mut();
        !std::mem::replace(&mut owner.closed, true)
    }

    pub(super) fn control_epoch(&self) -> u64 {
        self.ownership.borrow().control_epoch
    }

    pub(super) fn handoff(&self) -> Option<PendingTake> {
        self.ownership.borrow().handoff
    }

    pub(super) fn finish_handoff(&self) -> Option<PendingTake> {
        self.ownership.borrow_mut().handoff.take()
    }

    pub(super) fn frame_origin(&self, id: &str) -> Option<String> {
        self.document
            .borrow()
            .isolated_sessions
            .values()
            .rev()
            .find_map(|session| session.origins.get(id).cloned())
            .or_else(|| self.document.borrow().frames.get(id).cloned())
    }

    pub(super) fn new(
        id: String,
        target_id: String,
        session_id: String,
        browser_generation: u64,
        opener: BrowserOpener,
        viewport: BrowserViewport,
        created_at_ms: u64,
    ) -> (Tab, mpsc::Receiver<(u64, BrowserInputEvent)>) {
        let (input, receiver) = mpsc::channel(INPUT_QUEUE_EVENTS);
        let holder = match opener {
            BrowserOpener::User => BrowserHolder::User,
            BrowserOpener::Agent => BrowserHolder::Agent,
        };
        let tab = Tab {
            capture: RefCell::default(),
            dialog: RefCell::default(),
            delivery: RefCell::default(),
            document: RefCell::new(DocumentState {
                frames: HashMap::from([(target_id.clone(), "about:blank".into())]),
                ..Default::default()
            }),
            ownership: RefCell::default(),
            state: RefCell::new(BrowserTab {
                tab_id: id.clone(),
                url: "about:blank".to_owned(),
                title: String::new(),
                loading: false,
                can_go_back: false,
                can_go_forward: false,
                holder,
                opened_by: opener,
                viewport,
                dialog: None,
                downloads: Vec::new(),
                created_at_ms,
            }),
            id,
            target_id,
            session_id,
            browser_generation,
            screencast_lock: tokio::sync::Mutex::new(()),
            downloads_lock: tokio::sync::Mutex::new(()),
            input,
            automation: tokio::sync::Mutex::new(()),
        };
        (tab, receiver)
    }

    pub(super) fn snapshot(&self) -> BrowserTab {
        self.state.borrow().clone()
    }

    pub(super) fn should_close_for_inactivity(&self, now_ms: i64) -> bool {
        self.holder() == BrowserHolder::Agent
            && self.capture.borrow().watchers.is_empty()
            && now_ms - self.ownership.borrow().last_agent_activity_ms
                > AGENT_IDLE_CLOSE.as_millis() as i64
    }

    pub(super) fn holder(&self) -> BrowserHolder {
        self.state.borrow().holder
    }

    pub(super) fn can_claim(&self, actor: &BrowserActor) -> Result<(), DomainError> {
        if self.handoff().is_some() {
            return Err(errors::agent_in_control());
        }
        match (self.holder(), actor) {
            (BrowserHolder::Agent, BrowserActor::User) => Err(errors::agent_in_control()),
            (BrowserHolder::User, BrowserActor::Agent { .. }) => Err(errors::user_in_control()),
            _ => Ok(()),
        }
    }

    pub(super) fn claim(&self, actor: &BrowserActor, now_ms: i64) -> Result<bool, DomainError> {
        self.can_claim(actor)?;
        let next = match (self.holder(), actor) {
            (BrowserHolder::None, BrowserActor::User) => BrowserHolder::User,
            (BrowserHolder::None, BrowserActor::Agent { .. }) => BrowserHolder::Agent,
            (current, _) => current,
        };
        self.note_agent(actor, now_ms);
        Ok(self.set_holder(next))
    }

    pub(super) fn control(
        &self,
        actor: &BrowserActor,
        action: BrowserControlAction,
        now_ms: i64,
    ) -> Result<bool, DomainError> {
        match (actor, action) {
            (BrowserActor::User, BrowserControlAction::Take) => {
                Ok(self.set_holder(BrowserHolder::User))
            }
            (BrowserActor::User, BrowserControlAction::Release) => {
                Ok(self.set_holder(BrowserHolder::None))
            }
            (BrowserActor::Agent { .. }, BrowserControlAction::Take) => self.claim(actor, now_ms),
            (BrowserActor::Agent { .. }, BrowserControlAction::Release) => match self.holder() {
                BrowserHolder::User => Err(errors::user_in_control()),
                _ => {
                    self.note_agent(actor, now_ms);
                    Ok(self.set_holder(BrowserHolder::None))
                }
            },
        }
    }

    fn note_agent(&self, actor: &BrowserActor, now_ms: i64) {
        if let BrowserActor::Agent { policy } = actor {
            let mut owner = self.ownership.borrow_mut();
            owner.agent_policy = Some(policy.clone());
            owner.last_agent_activity_ms = now_ms;
        }
    }

    fn set_holder(&self, holder: BrowserHolder) -> bool {
        if holder == BrowserHolder::User {
            self.ownership.borrow_mut().agent_policy = None;
        }
        let mut state = self.state.borrow_mut();
        let changed = state.holder != holder;
        state.holder = holder;
        if changed {
            self.ownership.borrow_mut().control_epoch += 1;
        }
        changed
    }

    pub(super) fn agent_may_continue(&self, epoch: u64) -> Result<(), DomainError> {
        self.check_agent_holder(epoch)?;
        if self.handoff().is_some() {
            return Err(errors::user_in_control());
        }
        Ok(())
    }

    pub(super) fn check_agent_holder(&self, epoch: u64) -> Result<(), DomainError> {
        if self.is_closed() {
            return Err(errors::tab_not_found(&self.id));
        }
        if self.control_epoch() != epoch || self.holder() != BrowserHolder::Agent {
            return Err(errors::user_in_control());
        }
        Ok(())
    }

    pub(super) fn document_generation(&self) -> u64 {
        self.document.borrow().document_generation
    }

    pub(super) fn matches_context(&self, generation: u64, context: &str) -> bool {
        let document = self.document.borrow();
        document.main_document_generation == generation
            && document.main_context.as_deref() == Some(context)
    }

    pub(super) fn invalidate_main_document(&self) {
        let mut document = self.document.borrow_mut();
        document.main_document_generation += 1;
        document.main_context = None;
    }

    pub(super) fn forget_frame_refs(&self, frame_id: &str) {
        self.document
            .borrow_mut()
            .refs
            .retain(|_, target| target.frame_id.as_deref() != Some(frame_id));
    }

    pub(super) fn update(&self, update: impl FnOnce(&mut BrowserTab)) -> bool {
        let mut state = self.state.borrow_mut();
        let before = state.clone();
        update(&mut state);
        *state != before
    }

    pub(super) fn dialog_generation(&self) -> u64 {
        self.dialog.borrow().generation
    }

    pub(super) fn set_dialog(&self, dialog: Option<BrowserDialog>) -> bool {
        {
            let mut current = self.dialog.borrow_mut();
            current.generation += 1;
            if dialog.is_none() {
                current.prompt_default = None;
                current.origin = None;
            }
        }
        self.update(|state| state.dialog = dialog)
    }

    pub(super) fn record_download(&self, download: BrowserDownload) -> bool {
        self.update(|state| {
            match state
                .downloads
                .iter_mut()
                .find(|known| known.id == download.id)
            {
                Some(known) => *known = download,
                None => {
                    state.downloads.push(download);
                    let excess = state
                        .downloads
                        .len()
                        .saturating_sub(BROWSER_MAX_TAB_DOWNLOADS);
                    state.downloads.drain(..excess);
                }
            }
        })
    }

    pub(super) fn next_frame_seq(&self) -> u64 {
        let mut capture = self.capture.borrow_mut();
        capture.frame_seq += 1;
        capture.frame_seq
    }
}

#[cfg(test)]
mod tests {
    use garcon_contract::browser::BrowserDownloadState;

    use super::*;

    fn tab(opener: BrowserOpener) -> Tab {
        Tab::new(
            "t1".into(),
            "target".into(),
            "session".into(),
            1,
            opener,
            BrowserViewport::DEFAULT,
            0,
        )
        .0
    }

    fn agent() -> BrowserActor {
        BrowserActor::Agent {
            policy: BrowserAgentPolicy::default(),
        }
    }

    #[test]
    fn watcher_cleanup_can_reenter_capture_after_removal() {
        struct Sink(std::rc::Weak<Tab>, Rc<std::cell::Cell<bool>>);
        impl BrowserFrameSink for Sink {
            fn route_id(&self) -> &str {
                "route"
            }
            fn offer_frame(&self, _: &BrowserFrame) -> bool {
                true
            }
        }
        impl Drop for Sink {
            fn drop(&mut self) {
                let tab = self.0.upgrade().unwrap();
                assert!(!tab.remove_watcher("route"));
                self.1.set(true);
            }
        }
        let tab = Rc::new(tab(BrowserOpener::User));
        let released = Rc::new(std::cell::Cell::new(false));
        tab.add_watcher(
            "route".into(),
            Rc::new(Sink(Rc::downgrade(&tab), released.clone())),
        );
        assert!(tab.remove_watcher("route"));
        assert!(released.get());
    }

    #[test]
    fn retiring_a_dialog_invalidates_its_origin_and_prompt() {
        let tab = tab(BrowserOpener::User);
        {
            let mut dialog = tab.dialog.borrow_mut();
            dialog.origin = Some(("frame".into(), "about:blank".into()));
            dialog.prompt_default = Some("answer".into());
        }
        tab.set_dialog(None);
        let dialog = tab.dialog.borrow();
        assert_eq!(dialog.generation, 1);
        assert!(dialog.origin.is_none());
        assert!(dialog.prompt_default.is_none());
    }

    #[test]
    fn metadata_queued_during_delivery_reuses_the_active_sender() {
        let tab = tab(BrowserOpener::User);
        assert!(tab.delivery.borrow_mut().queue_metadata());
        assert!(tab.delivery.borrow_mut().consume_metadata());
        assert!(!tab.delivery.borrow_mut().queue_metadata());
        assert!(!tab.delivery.borrow_mut().finish_metadata());
        assert!(tab.delivery.borrow_mut().consume_metadata());
        assert!(tab.delivery.borrow_mut().finish_metadata());
        assert!(tab.delivery.borrow_mut().queue_metadata());
    }

    #[test]
    fn invalidating_the_main_document_fences_the_context_without_reusing_refs() {
        let tab = tab(BrowserOpener::User);
        {
            let mut document = tab.document.borrow_mut();
            document.main_context = Some("context".into());
            document.issued_refs = 7;
        }
        tab.invalidate_main_document();
        let document = tab.document.borrow();
        assert!(document.main_context.is_none());
        assert_eq!(document.main_document_generation, 1);
        assert_eq!(document.issued_refs, 7);
    }

    #[test]
    fn closing_during_take_preserves_the_pending_cleanup_once() {
        let tab = tab(BrowserOpener::Agent);
        tab.ownership.borrow_mut().handoff = Some(PendingTake::DiscardFailedOpen);
        let epoch = tab.control_epoch();
        assert!(tab.mark_closed());
        assert!(!tab.mark_closed());
        assert!(tab.check_agent_holder(epoch).is_err());
        assert!(tab.finish_handoff() == Some(PendingTake::DiscardFailedOpen));
        assert!(tab.finish_handoff().is_none());
    }

    #[test]
    fn unwatched_agent_tabs_expire_after_thirty_idle_minutes() {
        let agent_tab = tab(BrowserOpener::Agent);
        agent_tab.ownership.borrow_mut().last_agent_activity_ms = 7;
        assert!(!agent_tab.should_close_for_inactivity(1_800_007));
        assert!(agent_tab.should_close_for_inactivity(1_800_008));
        assert!(!tab(BrowserOpener::User).should_close_for_inactivity(1_800_008));
    }

    #[test]
    fn holders_arbitrate_between_people_and_agents() {
        let user_tab = tab(BrowserOpener::User);
        assert_eq!(user_tab.holder(), BrowserHolder::User);
        let refused = user_tab.claim(&agent(), 5).expect_err("agent refused");
        assert_eq!(refused.code.as_str(), "BROWSER_USER_IN_CONTROL");
        assert_eq!(refused.status, 409);
        assert!(user_tab.ownership.borrow().agent_policy.is_none());

        assert!(
            user_tab
                .control(&BrowserActor::User, BrowserControlAction::Release, 6)
                .expect("release")
        );
        assert!(user_tab.claim(&agent(), 7).expect("agent claims"));
        assert_eq!(user_tab.holder(), BrowserHolder::Agent);
        assert_eq!(user_tab.ownership.borrow().last_agent_activity_ms, 7);
        let blocked = user_tab
            .claim(&BrowserActor::User, 8)
            .expect_err("input waits for take control");
        assert_eq!(blocked.code.as_str(), "BROWSER_AGENT_IN_CONTROL");

        assert!(
            user_tab
                .control(&BrowserActor::User, BrowserControlAction::Take, 9)
                .expect("take")
        );
        assert_eq!(user_tab.holder(), BrowserHolder::User);
        assert!(
            user_tab
                .control(&agent(), BrowserControlAction::Release, 10)
                .is_err()
        );
    }

    #[test]
    fn taking_control_fences_an_agent_action_in_progress() {
        let tab = tab(BrowserOpener::Agent);
        let epoch = tab.control_epoch();
        assert!(tab.agent_may_continue(epoch).is_ok());
        tab.control(&BrowserActor::User, BrowserControlAction::Take, 1)
            .expect("take");
        let stopped = tab.agent_may_continue(epoch).expect_err("fenced");
        assert_eq!(stopped.code.as_str(), "BROWSER_USER_IN_CONTROL");
        tab.control(&BrowserActor::User, BrowserControlAction::Release, 2)
            .expect("release");
        tab.claim(&agent(), 3).expect("agent again");
        assert!(tab.agent_may_continue(epoch).is_err());
        assert!(tab.agent_may_continue(tab.control_epoch()).is_ok());
    }

    #[test]
    fn eligibility_checks_do_not_change_the_holder() {
        let tab = tab(BrowserOpener::User);
        tab.control(&BrowserActor::User, BrowserControlAction::Release, 1)
            .expect("release");
        assert!(tab.can_claim(&agent()).is_ok());
        assert_eq!(tab.holder(), BrowserHolder::None);
        assert!(tab.ownership.borrow().agent_policy.is_none());
    }

    #[test]
    fn agents_release_only_their_own_hold() {
        let agent_tab = tab(BrowserOpener::Agent);
        assert_eq!(agent_tab.holder(), BrowserHolder::Agent);
        assert!(
            agent_tab
                .control(&agent(), BrowserControlAction::Release, 1)
                .expect("release")
        );
        assert!(
            !agent_tab
                .control(&agent(), BrowserControlAction::Release, 2)
                .expect("idempotent")
        );
        assert!(
            agent_tab
                .claim(&BrowserActor::User, 3)
                .expect("user claims")
        );
    }

    #[test]
    fn downloads_keep_the_latest_ten() {
        let tab = tab(BrowserOpener::User);
        for index in 0..12 {
            tab.record_download(BrowserDownload {
                id: index.to_string(),
                file_name: "f".into(),
                url: "https://example.com/f".into(),
                state: BrowserDownloadState::InProgress,
                path: None,
            });
        }
        let ids: Vec<String> = tab
            .snapshot()
            .downloads
            .into_iter()
            .map(|download| download.id)
            .collect();
        assert_eq!(ids.first().map(String::as_str), Some("2"));
        assert_eq!(ids.len(), BROWSER_MAX_TAB_DOWNLOADS);
        assert!(!tab.record_download(BrowserDownload {
            id: "11".into(),
            file_name: "f".into(),
            url: "https://example.com/f".into(),
            state: BrowserDownloadState::InProgress,
            path: None,
        }));
    }
}
