#[cfg(any(desktop, target_os = "ios", target_os = "android", test))]
use crate::connection::ConnectionTarget;
use crate::{
    connection::{ConnectionAttempt, ConnectionStatus},
    deployment::Deployment,
    platform::ConnectionMode,
    selection::{SavedServer, ServerSelection},
};
use serde::Serialize;
use std::collections::BTreeMap;
#[cfg(any(target_os = "ios", target_os = "android", test))]
use url::Url;

#[cfg(any(target_os = "ios", test))]
pub(crate) fn parse_background_color(value: &str) -> Option<[u8; 3]> {
    let hex = value.strip_prefix('#')?;
    if hex.len() != 6 || !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    let [_, red, green, blue] = u32::from_str_radix(hex, 16).ok()?.to_be_bytes();
    Some([red, green, blue])
}

#[cfg(any(desktop, target_os = "ios"))]
pub(crate) const CHOOSER_UPDATE_EVENT: &str = "garcon-chooser-update";

#[cfg(any(target_os = "ios", target_os = "android", test))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SingleWebviewCapture {
    pub id: u64,
    pub generation: u64,
    pub document_generation: u64,
}

#[cfg(any(target_os = "ios", test))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ShortcutUpdate {
    pub active: bool,
    pub capture: SingleWebviewCapture,
    pub shortcut_generation: u64,
}

#[cfg(any(target_os = "ios", test))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct KeyboardMessageOutcome {
    pub accepted: bool,
    pub update: Option<ShortcutUpdate>,
}

#[cfg(any(target_os = "ios", test))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct CommittedPageLoadOutcome {
    pub refresh_launcher: bool,
    pub return_to_launcher: bool,
}

#[cfg(any(target_os = "ios", target_os = "android", test))]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PendingReload {
    capture: SingleWebviewCapture,
    target: Url,
    dispatched: bool,
    from_termination: bool,
}

#[cfg(target_os = "android")]
impl PendingReload {
    pub(crate) fn matches_android_target(&self, window: &WindowState, url: &Url) -> bool {
        window.windows.contains_key(&self.capture.id)
            && self.capture.generation == window.generation
            && self.capture.document_generation == window.document_generation
            && self.dispatched
            && !self.from_termination
            && self.target[..url::Position::AfterQuery] == url[..url::Position::AfterQuery]
    }

    pub(crate) fn android(capture: SingleWebviewCapture, target: Url) -> Self {
        Self {
            capture,
            target,
            dispatched: true,
            from_termination: false,
        }
    }
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ServerChoices {
    pub generation: u64,
    pub recents: Vec<SavedServer>,
    pub last_url: Option<String>,
    pub current_url: Option<String>,
    pub can_cancel: bool,
    pub connection: Option<ConnectionStatus>,
}

#[derive(Clone)]
pub(crate) struct ServerWindow {
    pub deployment: Deployment,
    pub name: Option<String>,
    #[cfg(any(desktop, test))]
    pub titlebar_hidden: bool,
}

impl ServerWindow {
    pub(crate) fn display_name(&self) -> &str {
        self.name
            .as_deref()
            .unwrap_or_else(|| self.deployment.url().host_str().unwrap_or("Garcon"))
    }

    #[cfg(any(desktop, test))]
    pub(crate) fn title(&self) -> String {
        format!("{} \u{2014} Garcon", self.display_name())
    }
}

#[cfg(not(target_os = "ios"))]
pub(crate) fn window_label(id: u64) -> String {
    format!("server-{id}")
}

#[cfg(target_os = "linux")]
pub(crate) fn window_id(label: &str) -> Option<u64> {
    label.strip_prefix("server-")?.parse().ok()
}

pub(crate) struct Switcher {
    pub selection: Result<ServerSelection, String>,
    #[cfg(any(not(target_os = "ios"), test))]
    desktop: WindowState,
    #[cfg(any(target_os = "ios", test))]
    pub ios_windows: BTreeMap<String, WindowState>,
}

#[cfg(any(not(target_os = "ios"), test))]
impl std::ops::Deref for Switcher {
    type Target = WindowState;
    fn deref(&self) -> &WindowState {
        &self.desktop
    }
}
#[cfg(any(not(target_os = "ios"), test))]
impl std::ops::DerefMut for Switcher {
    fn deref_mut(&mut self) -> &mut WindowState {
        &mut self.desktop
    }
}

#[cfg(any(target_os = "ios", test))]
pub(crate) fn first_application_scene<T>(
    mut scenes: impl Iterator<Item = T>,
    is_application: impl Fn(&T) -> bool,
    window_count: impl Fn(&T) -> usize,
    is_owned: impl Fn(&T) -> bool,
) -> Option<T> {
    scenes.find(|scene| is_application(scene) && window_count(scene) == 0 && !is_owned(scene))
}

#[derive(Default)]
pub(crate) struct WindowState {
    #[cfg(any(target_os = "android", test))]
    pending_restore: Option<ConnectionTarget>,
    #[cfg(target_os = "android")]
    pub android: crate::android_webview::Session,
    #[cfg(any(target_os = "ios", test))]
    pub scene_id: Option<String>,
    #[cfg(any(target_os = "ios", test))]
    pub closing: bool,
    #[cfg(any(target_os = "ios", test))]
    pub opened_from: Option<String>,
    #[cfg(any(target_os = "ios", test))]
    pub termination_history: Option<std::time::Instant>,
    pub generation: u64,
    #[cfg(any(desktop, target_os = "ios", target_os = "android", test))]
    next_window_id: u64,
    pub windows: BTreeMap<u64, ServerWindow>,
    pub chooser_source: Option<u64>,
    pub focused_window: Option<u64>,
    pub attempt: Option<ConnectionAttempt>,
    pub chooser_open: bool,
    #[cfg(any(desktop, test))]
    pub chooser_focused: bool,
    #[cfg(any(target_os = "ios", target_os = "android", test))]
    pub chooser_return_pending: bool,
    #[cfg(any(target_os = "ios", test))]
    forget_scene_on_local_commit: bool,
    #[cfg(any(target_os = "ios", target_os = "android", test))]
    pub committed_url: Option<Url>,
    #[cfg(any(target_os = "ios", target_os = "android", test))]
    pub document_url: Option<Url>,
    #[cfg(any(target_os = "ios", target_os = "android", test))]
    pub provisional_url: Option<Url>,
    #[cfg(any(target_os = "ios", target_os = "android", test))]
    pub navigation_pending: bool,
    #[cfg(any(target_os = "ios", test))]
    pub desired_steer_shortcut: bool,
    #[cfg(any(target_os = "ios", target_os = "android", test))]
    pub reload_pending: Option<PendingReload>,
    #[cfg(any(target_os = "ios", target_os = "android", test))]
    pub document_generation: u64,
    #[cfg(target_os = "ios")]
    pub external_launch_gate: crate::external_links::LaunchGate,
    #[cfg(any(target_os = "ios", test))]
    pub steer_shortcut_generation: u64,
}

impl Switcher {
    pub(crate) fn new(selection: Result<ServerSelection, String>) -> Self {
        Self {
            selection,
            #[cfg(any(not(target_os = "ios"), test))]
            desktop: WindowState::new(),
            #[cfg(any(target_os = "ios", test))]
            ios_windows: BTreeMap::new(),
        }
    }
    #[cfg(any(target_os = "android", test))]
    pub(crate) fn begin_android(
        &mut self,
        generation: u64,
        deployment: Deployment,
        name: Option<String>,
        dev: Option<&Url>,
    ) -> Result<u64, String> {
        self.check_generation(generation)?;
        if self.chooser_return_pending {
            self.windows.clear();
            self.clear_mobile_navigation_state();
            self.chooser_open = true;
        }
        self.chooser_return_pending = false;
        self.clear_restore();
        self.desktop
            .begin_single_webview(&mut self.selection, generation, deployment, name, dev)
    }
    pub(crate) fn for_window(&mut self, label: &str) -> Result<&mut WindowState, String> {
        #[cfg(target_os = "ios")]
        return self
            .ios_windows
            .get_mut(label)
            .ok_or_else(|| "Window closed.".into());
        #[cfg(not(target_os = "ios"))]
        {
            let _ = label;
            Ok(&mut self.desktop)
        }
    }
    #[cfg(any(not(target_os = "ios"), test))]
    pub(crate) fn choices(&self, mode: ConnectionMode) -> Result<ServerChoices, String> {
        self.desktop
            .choices_for(self.selection.as_ref().map_err(Clone::clone)?, mode)
    }
    #[cfg(any(desktop, test))]
    pub(crate) fn begin(
        &mut self,
        generation: u64,
        deployment: Deployment,
        name: Option<String>,
    ) -> Result<u64, String> {
        self.desktop
            .begin_for(&mut self.selection, generation, deployment, name)
    }

    #[cfg(any(not(target_os = "ios"), test))]
    pub(crate) fn cancel_chooser(
        &mut self,
        generation: u64,
        mode: ConnectionMode,
    ) -> Result<u64, String> {
        if mode == ConnectionMode::SingleWebview {
            return Err("The single server window cannot be cancelled.".into());
        }
        self.check_generation(generation)?;
        self.selection.as_ref().map_err(Clone::clone)?;
        let target = self.cancel_target().ok_or("No server page is open.")?;
        self.generation += 1;
        self.chooser_open = false;
        Ok(target)
    }
}
impl WindowState {
    #[cfg(any(target_os = "ios", target_os = "android", test))]
    fn begin_single_webview(
        &mut self,
        selection: &mut Result<ServerSelection, String>,
        generation: u64,
        deployment: Deployment,
        name: Option<String>,
        dev_url: Option<&Url>,
    ) -> Result<u64, String> {
        if crate::platform::is_reserved_launcher_origin(deployment.url(), dev_url) {
            return Err("The selected URL is reserved for the Garcon launcher.".into());
        }
        self.begin_for(selection, generation, deployment, name)
    }
    #[cfg(any(target_os = "android", test))]
    pub(crate) fn snapshot_android(&mut self) {
        if !self.chooser_return_pending
            && self.attempt.is_none()
            && let Some(server) = self.windows.values().next_back()
            && let Some(url) = self
                .document_url
                .as_ref()
                .filter(|u| server.deployment.allows(u))
        {
            self.pending_restore = Some(ConnectionTarget {
                server: server.clone(),
                url: url.clone(),
                #[cfg(any(desktop, test))]
                placement: None,
            });
        }
        self.reset_single_webview_to_launcher();
    }
    #[cfg(any(target_os = "android", test))]
    pub(crate) fn consume_restore(&mut self) -> Option<u64> {
        let target = self.pending_restore.take()?;
        Some(self.start_attempt(target, None))
    }
    #[cfg(any(target_os = "android", test))]
    pub(crate) fn clear_restore(&mut self) {
        self.pending_restore = None;
    }
    #[cfg(any(target_os = "android", test))]
    pub(crate) fn can_allow_launcher_subresources(&self) -> bool {
        self.active_deployment().is_none() || self.chooser_return_pending || self.attempt.is_some()
    }
    #[cfg(any(target_os = "android", test))]
    pub(crate) fn fail_single_webview_attempt(&mut self, message: String) {
        let mut attempt = self.attempt.take();
        self.reset_single_webview_to_launcher();
        if let Some(a) = attempt.as_mut() {
            a.failure = Some(message);
        }
        self.attempt = attempt;
    }
    fn new() -> Self {
        Self {
            chooser_open: true,
            ..Self::default()
        }
    }
    pub(crate) fn active_deployment(&self) -> Option<&Deployment> {
        self.windows
            .values()
            .next_back()
            .map(|window| &window.deployment)
    }

    #[cfg(any(target_os = "ios", target_os = "android", test))]
    pub(crate) fn commit_document(&mut self) -> u64 {
        #[cfg(any(target_os = "ios", test))]
        {
            self.forget_scene_on_local_commit = false;
            self.steer_shortcut_generation += 1;
            self.desired_steer_shortcut = false;
        }
        self.document_generation += 1;
        self.document_generation
    }

    #[cfg(any(target_os = "ios", test))]
    fn attached(&self) -> bool {
        self.scene_id.is_some() && !self.closing
    }
    #[cfg(any(target_os = "ios", test))]
    pub(crate) fn can_request_chooser(&self) -> bool {
        !self.closing
            && !self.chooser_return_pending
            && self.active_committed_deployment().is_some()
    }
    #[cfg(any(target_os = "ios", test))]
    pub(crate) fn stage_chooser_return(&mut self) -> Option<u64> {
        if !self.can_request_chooser() {
            return None;
        }
        if self.reload_pending.take().is_some() {
            self.generation += 1;
        }
        self.provisional_url = None;
        self.navigation_pending = false;
        self.chooser_return_pending = true;
        self.forget_scene_on_local_commit = true;
        self.steer_shortcut_generation += 1;
        self.generation += 1;
        Some(self.generation)
    }

    #[cfg(any(target_os = "ios", test))]
    pub(crate) fn cancel_chooser_return(
        &mut self,
        generation: u64,
        document_generation: u64,
    ) -> Option<bool> {
        if !self.chooser_return_pending
            || self.generation != generation
            || self.document_generation != document_generation
        {
            return None;
        }
        self.chooser_return_pending = false;
        self.generation += 1;
        Some(self.desired_steer_shortcut)
    }

    #[cfg(any(target_os = "ios", test))]
    pub(crate) fn finalize_chooser_return(&mut self, generation: u64) -> Option<u64> {
        if self.windows.is_empty() || !self.chooser_return_pending || self.generation != generation
        {
            return None;
        }
        Some(self.reset_single_webview_to_launcher().0)
    }

    #[cfg(any(target_os = "ios", target_os = "android", test))]
    fn clear_mobile_navigation_state(&mut self) {
        self.committed_url = None;
        self.document_url = None;
        self.provisional_url = None;
        self.navigation_pending = false;
        self.reload_pending = None;
    }
    #[cfg(any(target_os = "ios", target_os = "android", test))]
    pub(crate) fn reset_single_webview_to_launcher(&mut self) -> (u64, u64) {
        self.windows.clear();
        self.attempt = None;
        self.chooser_source = None;
        self.focused_window = None;
        self.chooser_open = true;
        #[cfg(any(desktop, test))]
        {
            self.chooser_focused = false;
        }
        self.chooser_return_pending = false;
        self.clear_mobile_navigation_state();
        self.commit_document();
        self.generation += 1;
        (self.generation, self.document_generation)
    }

    #[cfg(any(target_os = "ios", test))]
    pub(crate) fn termination_recovery_is_current(
        &self,
        generation: u64,
        document_generation: u64,
    ) -> bool {
        self.generation == generation && self.document_generation == document_generation
    }

    #[cfg(any(target_os = "ios", test))]
    pub(crate) fn active_capture(&self) -> Option<SingleWebviewCapture> {
        self.windows
            .keys()
            .next_back()
            .map(|id| SingleWebviewCapture {
                id: *id,
                generation: self.generation,
                document_generation: self.document_generation,
            })
    }

    #[cfg(any(target_os = "ios", test))]
    fn active_committed_deployment(&self) -> Option<(u64, Deployment, Url)> {
        if self.attempt.is_some() || self.chooser_open {
            return None;
        }
        let (id, window) = self.windows.iter().next_back()?;
        let committed = self
            .committed_url
            .as_ref()
            .filter(|url| window.deployment.allows(url))?
            .clone();
        Some((*id, window.deployment.clone(), committed))
    }

    #[cfg(any(target_os = "ios", test))]
    pub(crate) fn mark_reload_dispatched(&mut self, capture: SingleWebviewCapture) -> bool {
        if let Some(pending) = &mut self.reload_pending
            && pending.capture == capture
        {
            pending.dispatched = true;
            return true;
        }
        false
    }

    #[cfg(any(target_os = "ios", test))]
    pub(crate) fn reconcile_load_state(&mut self, loading: Option<bool>) -> Option<ShortcutUpdate> {
        if loading != Some(false) {
            return None;
        }
        self.provisional_url = None;
        self.navigation_pending = false;
        if self
            .reload_pending
            .as_ref()
            .is_some_and(|pending| pending.dispatched && !pending.from_termination)
        {
            self.reload_pending = None;
            self.generation += 1;
            self.steer_shortcut_generation += 1;
            let active = self.desired_steer_shortcut;
            let shortcut_generation = self.steer_shortcut_generation;
            return self.active_capture().and_then(|capture| {
                (!self.chooser_return_pending).then_some(ShortcutUpdate {
                    active,
                    capture,
                    shortcut_generation,
                })
            });
        }
        None
    }

    #[cfg(any(target_os = "ios", test))]
    pub(crate) fn can_dispatch_steer_shortcut(&self, current_url: Option<&Url>) -> bool {
        if self.chooser_return_pending || self.reload_pending.is_some() {
            return false;
        }
        let Some((_, deployment, _)) = self.active_committed_deployment() else {
            return false;
        };
        current_url
            .is_some_and(|url| deployment.allows(url) && self.provisional_url.as_ref() != Some(url))
    }

    #[cfg(any(target_os = "ios", test))]
    pub(crate) fn reload_target(&self, current_url: Option<&Url>) -> Option<Url> {
        let (_, deployment, committed) = self.active_committed_deployment()?;
        if let Some(pending) = &self.reload_pending
            && deployment.allows(&pending.target)
        {
            return Some(pending.target.clone());
        }
        let fallback = self
            .document_url
            .clone()
            .filter(|url| deployment.allows(url))
            .unwrap_or(committed);
        Some(
            current_url
                .filter(|url| deployment.allows(url) && self.provisional_url.as_ref() != Some(*url))
                .cloned()
                .unwrap_or(fallback),
        )
    }

    #[cfg(any(target_os = "ios", test))]
    fn is_same_document_fragment(current: &Url, destination: &Url) -> bool {
        if destination.fragment().is_none() {
            return false;
        }
        let mut current = current.clone();
        current.set_fragment(None);
        let mut destination = destination.clone();
        destination.set_fragment(None);
        current == destination
    }

    #[cfg(any(target_os = "ios", test))]
    pub(crate) fn note_in_mount_navigation(
        &mut self,
        current_url: Option<&Url>,
        destination: &Url,
    ) {
        if self.chooser_return_pending {
            return;
        }
        let Some((_, deployment, committed)) = self.active_committed_deployment() else {
            return;
        };
        if !deployment.allows(destination) {
            return;
        }
        if let Some(target) = self
            .reload_pending
            .as_ref()
            .map(|pending| pending.target.clone())
        {
            self.document_url = Some(target.clone());
            self.provisional_url = (destination != &target).then(|| destination.clone());
            return;
        }
        if self.navigation_pending {
            let live = self
                .document_url
                .clone()
                .filter(|url| deployment.allows(url))
                .unwrap_or(committed);
            self.document_url = Some(live.clone());
            self.provisional_url = (destination != &live).then(|| destination.clone());
            return;
        }
        if current_url.is_some_and(|url| {
            url == destination
                && deployment.allows(url)
                && self.provisional_url.as_ref() != Some(url)
        }) {
            self.document_url = Some(destination.clone());
            self.provisional_url = None;
            self.navigation_pending = true;
            return;
        }
        let live = current_url
            .filter(|url| {
                deployment.allows(url)
                    && *url != destination
                    && self.provisional_url.as_ref() != Some(*url)
            })
            .cloned()
            .or_else(|| {
                self.document_url
                    .clone()
                    .filter(|url| deployment.allows(url))
            })
            .unwrap_or(committed);
        if Self::is_same_document_fragment(&live, destination) {
            self.document_url = Some(destination.clone());
            self.provisional_url = None;
            return;
        }
        self.document_url = Some(live.clone());
        self.provisional_url = (destination != &live).then(|| destination.clone());
        self.navigation_pending = true;
    }

    #[cfg(any(target_os = "ios", test))]
    pub(crate) fn is_trusted_active_message(
        &self,
        main_frame: bool,
        source: &Url,
        dev_url: Option<&Url>,
    ) -> bool {
        main_frame
            && !crate::platform::is_reserved_launcher_origin(source, dev_url)
            && self.provisional_url.as_ref() != Some(source)
            && self
                .active_committed_deployment()
                .is_some_and(|(_, deployment, _)| deployment.allows(source))
    }

    #[cfg(any(target_os = "ios", test))]
    pub(crate) fn keyboard_message(
        &mut self,
        main_frame: bool,
        payload: &str,
        source: &Url,
        dev_url: Option<&Url>,
    ) -> KeyboardMessageOutcome {
        if !self.is_trusted_active_message(main_frame, source, dev_url) {
            return KeyboardMessageOutcome::default();
        }
        let active = match payload {
            "on" => true,
            "off" => false,
            _ => return KeyboardMessageOutcome::default(),
        };
        self.steer_shortcut_generation += 1;
        self.desired_steer_shortcut = active;
        let update = self.active_capture().and_then(|capture| {
            let shortcut_generation = self.steer_shortcut_generation;
            (!self.chooser_return_pending && self.reload_pending.is_none()).then_some(
                ShortcutUpdate {
                    active,
                    capture,
                    shortcut_generation,
                },
            )
        });
        KeyboardMessageOutcome {
            accepted: true,
            update,
        }
    }

    #[cfg(any(target_os = "ios", test))]
    pub(crate) fn shortcut_update_is_current(&self, update: ShortcutUpdate) -> bool {
        if self.chooser_return_pending || self.reload_pending.is_some() {
            return false;
        }
        let Some((id, _, _)) = self.active_committed_deployment() else {
            return false;
        };
        id == update.capture.id
            && self.generation == update.capture.generation
            && self.document_generation == update.capture.document_generation
            && self.steer_shortcut_generation == update.shortcut_generation
    }

    #[cfg(any(target_os = "ios", test))]
    pub(crate) fn external_destination(
        &self,
        capture: SingleWebviewCapture,
        target: &Url,
    ) -> Option<Url> {
        if self.chooser_return_pending || self.reload_pending.is_some() {
            return None;
        }
        let (id, deployment, committed) = self.active_committed_deployment()?;
        if id != capture.id
            || self.generation != capture.generation
            || self.document_generation != capture.document_generation
        {
            return None;
        }
        crate::external_links::destination(&deployment, committed.as_str(), target.as_str())
    }

    #[cfg(any(target_os = "ios", test))]
    pub(crate) fn start_reload(&mut self, target: Url) -> Option<SingleWebviewCapture> {
        let (_, deployment, _) = self.active_committed_deployment()?;
        if !deployment.allows(&target) {
            return None;
        }
        self.document_url = Some(target.clone());
        if self.provisional_url.as_ref() == Some(&target) {
            self.provisional_url = None;
        }
        self.navigation_pending = false;
        if self.chooser_return_pending {
            self.chooser_return_pending = false;
            self.generation += 1;
        }
        self.generation += 1;
        let capture = self.active_capture()?;
        self.reload_pending = Some(PendingReload {
            capture,
            target,
            dispatched: false,
            from_termination: false,
        });
        Some(capture)
    }

    #[cfg(any(target_os = "ios", test))]
    pub(crate) fn fail_termination_reload(&mut self, capture: SingleWebviewCapture) -> bool {
        if self.document_generation != capture.document_generation
            || !self
                .reload_pending
                .as_ref()
                .is_some_and(|p| p.from_termination && p.capture == capture)
        {
            return false;
        }
        self.reset_single_webview_to_launcher();
        true
    }

    #[cfg(any(target_os = "ios", test))]
    pub(crate) fn cancel_reload(&mut self, capture: SingleWebviewCapture) -> Option<bool> {
        let pending = self.reload_pending.as_ref()?;
        if pending.from_termination || pending.capture != capture {
            return None;
        }
        self.reload_pending = None;
        self.generation += 1;
        Some(self.desired_steer_shortcut)
    }

    #[cfg(any(target_os = "ios", test))]
    pub(crate) fn cancel_single_webview_attempt(&mut self, id: u64) -> Result<bool, String> {
        let Some(attempt) = self.attempt.as_ref() else {
            return Ok(false);
        };
        if attempt.id != id {
            return Err("The connection attempt changed.".into());
        }
        self.cancel_attempt(id)?;
        Ok(true)
    }

    #[cfg(any(target_os = "ios", test))]
    pub(crate) fn cancel_attempt_if_current(&mut self, id: u64, generation: u64) -> bool {
        if self.generation != generation
            || self.attempt.as_ref().is_none_or(|attempt| attempt.id != id)
        {
            return false;
        }
        self.cancel_attempt(id).is_ok()
    }

    #[cfg(any(target_os = "ios", test))]
    pub(crate) fn timeout_single_webview_attempt(&mut self, id: u64, generation: u64) -> bool {
        if self.generation != generation
            || self.attempt.as_ref().is_none_or(|attempt| attempt.id != id)
        {
            return false;
        }
        let Some(attempt) = self.attempt_mut(id) else {
            return false;
        };
        if attempt.failure.is_some() {
            return false;
        }
        attempt.failure = Some("The server did not respond in time.".into());
        attempt.timed_out = true;
        self.generation += 1;
        true
    }

    #[cfg(any(target_os = "ios", test))]
    fn orphaned_remote_commit(&mut self) -> CommittedPageLoadOutcome {
        if let Some(id) = self.attempt.as_ref().map(|attempt| attempt.id) {
            let _ = self.cancel_attempt(id);
        }
        self.windows.clear();
        self.clear_mobile_navigation_state();
        self.chooser_source = None;
        self.focused_window = None;
        self.chooser_open = true;
        self.chooser_return_pending = false;
        self.generation += 1;
        CommittedPageLoadOutcome {
            refresh_launcher: true,
            return_to_launcher: true,
        }
    }

    #[cfg(any(target_os = "ios", test))]
    pub(crate) fn handle_committed_page_load(
        &mut self,
        url: &Url,
        dev_url: Option<&Url>,
    ) -> CommittedPageLoadOutcome {
        self.navigation_pending = false;
        self.commit_document();
        if crate::platform::is_local_launcher_url(url, dev_url) {
            self.clear_mobile_navigation_state();
            if self.chooser_return_pending {
                let generation = self.generation;
                let refresh_launcher = self.finalize_chooser_return(generation).is_some();
                return CommittedPageLoadOutcome {
                    refresh_launcher,
                    return_to_launcher: false,
                };
            }
            if !self.windows.is_empty() || self.attempt.is_some() {
                if let Some(id) = self.attempt.as_ref().map(|attempt| attempt.id) {
                    let _ = self.cancel_attempt(id);
                }
                self.windows.clear();
                self.committed_url = None;
                self.chooser_source = None;
                self.focused_window = None;
                self.chooser_open = true;
                self.chooser_return_pending = false;
                self.generation += 1;
                return CommittedPageLoadOutcome {
                    refresh_launcher: true,
                    return_to_launcher: false,
                };
            }
            self.chooser_open = true;
            return CommittedPageLoadOutcome::default();
        }
        if self
            .attempt
            .as_ref()
            .is_some_and(|attempt| attempt.failure.is_some())
        {
            return self.orphaned_remote_commit();
        }
        let attempt_matches = self.attempt.as_ref().and_then(|attempt| {
            attempt
                .target
                .server
                .deployment
                .allows(url)
                .then_some(attempt.id)
        });
        if self.attempt.is_some() && attempt_matches.is_none() {
            return self.orphaned_remote_commit();
        }
        if self.attempt.is_none() {
            let committed_matches = self.committed_url.as_ref().is_some_and(|committed| {
                self.active_deployment().is_some_and(|deployment| {
                    deployment.allows(committed) && deployment.allows(url)
                })
            });
            if !committed_matches {
                return self.orphaned_remote_commit();
            }
        }
        if let Some(id) = attempt_matches {
            let _ = self.complete_attempt(id);
        }
        if self.chooser_return_pending {
            self.chooser_return_pending = false;
            self.generation += 1;
        }
        if self.reload_pending.take().is_some() {
            self.generation += 1;
        }
        self.committed_url = Some(url.clone());
        self.document_url = Some(url.clone());
        self.provisional_url = None;
        CommittedPageLoadOutcome::default()
    }

    fn choices_for(
        &self,
        selection: &ServerSelection,
        mode: ConnectionMode,
    ) -> Result<ServerChoices, String> {
        let current = self.chooser_source.and_then(|id| self.windows.get(&id));
        Ok(ServerChoices {
            generation: self.generation,
            recents: selection.saved_servers(),
            last_url: selection.last_url(),
            current_url: current.map(|window| window.deployment.url().to_string()),
            can_cancel: mode != ConnectionMode::SingleWebview && self.cancel_target().is_some(),
            connection: self.attempt.as_ref().map(ConnectionAttempt::status),
        })
    }

    pub(crate) fn check_generation(&self, generation: u64) -> Result<(), String> {
        if generation != self.generation || self.attempt.is_some() {
            return Err("The server selection changed. Reopen the chooser and try again.".into());
        }
        Ok(())
    }

    #[cfg(any(desktop, target_os = "ios", target_os = "android", test))]
    fn begin_for(
        &mut self,
        selection: &mut Result<ServerSelection, String>,
        generation: u64,
        deployment: Deployment,
        name: Option<String>,
    ) -> Result<u64, String> {
        self.check_generation(generation)?;
        let name = selection
            .as_mut()
            .map_err(|e| e.clone())?
            .select_named(&deployment, name)?;
        let url = deployment.url().clone();
        Ok(self.start_named_attempt(deployment, name, url))
    }
    #[cfg(any(desktop, target_os = "ios", target_os = "android", test))]
    fn start_named_attempt(
        &mut self,
        deployment: Deployment,
        name: Option<String>,
        url: url::Url,
    ) -> u64 {
        self.start_attempt(
            ConnectionTarget {
                server: ServerWindow {
                    deployment,
                    name,
                    #[cfg(any(desktop, test))]
                    titlebar_hidden: false,
                },
                url,
                #[cfg(any(desktop, test))]
                placement: None,
            },
            None,
        )
    }
    #[cfg(any(desktop, test))]
    pub(crate) fn begin_reload(
        &mut self,
        source: u64,
        target: ConnectionTarget,
    ) -> Result<u64, String> {
        if self.attempt.is_some() || self.chooser_open {
            return Err("Another server action is open.".into());
        }
        let server = self
            .windows
            .get(&source)
            .ok_or("The server window was closed.")?;
        if !server.deployment.allows(&target.url) {
            return Err("The current page is outside this server.".into());
        }
        self.chooser_source = Some(source);
        Ok(self.start_attempt(target, Some(source)))
    }

    #[cfg(any(desktop, target_os = "ios", target_os = "android", test))]
    fn start_attempt(&mut self, target: ConnectionTarget, source: Option<u64>) -> u64 {
        self.next_window_id += 1;
        let id = self.next_window_id;
        #[cfg(any(target_os = "ios", target_os = "android", test))]
        {
            self.clear_mobile_navigation_state();
        }
        self.windows.insert(id, target.server.clone());
        self.attempt = Some(ConnectionAttempt::new(id, target, source));
        #[cfg(any(target_os = "ios", target_os = "android", test))]
        self.commit_document();
        self.generation += 1;
        self.chooser_open = true;
        id
    }

    #[cfg(any(desktop, target_os = "ios", target_os = "android", test))]
    pub(crate) fn attempt(&self, id: u64) -> Result<&ConnectionAttempt, String> {
        self.attempt
            .as_ref()
            .filter(|attempt| attempt.id == id)
            .ok_or_else(|| "The connection attempt changed.".into())
    }

    #[cfg(any(desktop, target_os = "ios", target_os = "android", test))]
    pub(crate) fn attempt_mut(&mut self, id: u64) -> Option<&mut ConnectionAttempt> {
        self.attempt.as_mut().filter(|attempt| attempt.id == id)
    }

    #[cfg(any(desktop, target_os = "ios", target_os = "android", test))]
    pub(crate) fn cancel_attempt(&mut self, id: u64) -> Result<(), String> {
        self.attempt(id)?;
        self.attempt = None;
        self.windows.remove(&id);
        #[cfg(any(target_os = "ios", target_os = "android", test))]
        {
            self.clear_mobile_navigation_state();
        }
        #[cfg(any(target_os = "ios", target_os = "android", test))]
        self.commit_document();
        self.generation += 1;
        self.chooser_open = true;
        Ok(())
    }

    #[cfg(any(desktop, target_os = "ios", target_os = "android", test))]
    pub(crate) fn retry_attempt(&mut self, id: u64) -> Result<u64, String> {
        let attempt = self.attempt(id)?;
        if !attempt.can_retry() {
            return Err("The native window is still opening.".into());
        }
        let target = attempt.target.clone();
        let source = attempt.source;
        self.cancel_attempt(id)?;
        Ok(self.start_attempt(target, source))
    }

    #[cfg(any(desktop, target_os = "ios", target_os = "android", test))]
    pub(crate) fn complete_attempt(&mut self, id: u64) -> Result<Option<u64>, String> {
        let source = self.attempt(id)?.source;
        self.attempt = None;
        #[cfg(any(target_os = "ios", target_os = "android", test))]
        self.commit_document();
        self.chooser_open = false;
        self.generation += 1;
        Ok(source)
    }

    #[cfg(any(desktop, test))]
    pub(crate) fn allows_navigation(&self, id: u64, destination: &url::Url) -> bool {
        self.windows
            .get(&id)
            .is_some_and(|window| window.deployment.allows(destination))
    }

    #[cfg(any(desktop, test))]
    pub(crate) fn request_chooser(&mut self, source: Option<u64>) -> bool {
        if self.attempt.is_some()
            || self.chooser_open
            || source.is_some_and(|id| !self.windows.contains_key(&id))
        {
            return false;
        }
        self.generation += 1;
        self.chooser_source = source;
        self.chooser_open = true;
        true
    }

    pub(crate) fn is_live_window(&self, id: u64) -> bool {
        self.windows.contains_key(&id) && self.attempt.as_ref().is_none_or(|a| a.id != id)
    }
    pub(crate) fn cancel_target(&self) -> Option<u64> {
        [self.chooser_source, self.focused_window]
            .into_iter()
            .flatten()
            .chain(self.windows.keys().rev().copied())
            .find(|id| self.is_live_window(*id))
    }
    #[cfg(any(desktop, test))]
    pub(crate) fn retire(&mut self, id: u64) -> bool {
        if self.windows.remove(&id).is_none() {
            return false;
        }
        if let Some(attempt) = self.attempt_mut(id) {
            attempt.failure = Some("The server window closed before it was ready.".into());
        }
        if self.focused_window == Some(id) {
            self.focused_window = None;
        }
        let source_closed = self.chooser_source == Some(id);
        if source_closed {
            self.chooser_source = None;
        }
        if self.attempt.is_none()
            && (self.windows.is_empty() || (self.chooser_open && source_closed))
        {
            self.generation += 1;
            self.chooser_open = true;
            return true;
        }
        false
    }
}

#[cfg(any(target_os = "ios", test))]
pub(crate) enum Termination {
    ReloadActive {
        capture: SingleWebviewCapture,
        target: Url,
    },
    ReturnToLauncher {
        generation: u64,
        document_generation: u64,
    },
}
#[cfg(any(target_os = "ios", test))]
impl Switcher {
    pub(crate) fn register_ios_window(&mut self, label: &str, scene_id: Option<String>) {
        self.ios_windows.insert(label.into(), WindowState::new());
        if let Some(id) = scene_id {
            self.set_ios_window_scene_id(label, id);
        }
    }
    pub(crate) fn set_ios_window_scene_id(&mut self, label: &str, id: String) -> Option<String> {
        let w = self.ios_windows.get_mut(label)?;
        w.scene_id = Some(id.clone());
        let stale = self
            .ios_windows
            .iter()
            .find(|(other, w)| other.as_str() != label && w.scene_id.as_ref() == Some(&id))
            .map(|(other, _)| other.clone());
        if let Some(other) = &stale {
            self.unregister_ios_window(other);
        }
        stale
    }
    pub(crate) fn unregister_ios_window(&mut self, label: &str) {
        self.ios_windows.remove(label);
    }
    pub(crate) fn has_other_attached_window(&self, label: &str) -> bool {
        self.ios_windows
            .iter()
            .any(|(id, w)| id != label && w.attached())
    }
    pub(crate) fn can_dispatch_ios_close(&mut self, label: &str) -> bool {
        if !self.ios_windows.get(label).is_some_and(|w| w.closing) {
            return false;
        }
        if self.has_other_attached_window(label) {
            return true;
        }
        self.rollback_ios_close(label);
        false
    }
    pub(crate) fn begin_ios_close(&mut self, label: &str) -> bool {
        if !self.has_other_attached_window(label) {
            return false;
        }
        let Some(w) = self.ios_windows.get_mut(label).filter(|w| w.attached()) else {
            return false;
        };
        w.closing = true;
        true
    }
    pub(crate) fn rollback_ios_close(&mut self, label: &str) -> bool {
        let Some(w) = self.ios_windows.get_mut(label) else {
            return false;
        };
        w.closing = false;
        w.active_committed_deployment().is_some()
    }
    pub(crate) fn ios_focus_target(&self, label: &str) -> Option<String> {
        let chooser = self.ios_windows.get(label)?;
        let eligible = |id: &str| {
            id != label
                && self.ios_windows.get(id).is_some_and(|w| {
                    w.attached()
                        && !w.chooser_return_pending
                        && w.active_committed_deployment().is_some()
                })
        };
        self.ios_windows
            .keys()
            .filter(|id| eligible(id))
            .min_by_key(|id| self.ios_windows[*id].scene_id != chooser.opened_from)
            .cloned()
    }
    fn can_cancel_ios_chooser(&self, label: &str, multiple: bool) -> bool {
        multiple
            && self.ios_windows.get(label).is_some_and(|w| {
                w.attached()
                    && w.chooser_open
                    && w.active_deployment().is_none()
                    && self.has_other_attached_window(label)
            })
    }
    pub(crate) fn begin_ios_chooser_cancel(
        &mut self,
        label: &str,
        generation: u64,
        multiple: bool,
    ) -> Result<Option<String>, String> {
        self.selection.as_ref().map_err(Clone::clone)?;
        let w = self.ios_windows.get(label).ok_or("Window closed.")?;
        w.check_generation(generation)?;
        if !self.can_cancel_ios_chooser(label, multiple) {
            return Err("The single server window cannot be cancelled.".into());
        }
        let w = self.ios_windows.get_mut(label).ok_or("Window closed.")?;
        w.closing = true;
        w.generation += 1;
        Ok(self.ios_focus_target(label))
    }
    pub(crate) fn ios_choices(&self, label: &str, multiple: bool) -> Result<ServerChoices, String> {
        let window = self.ios_windows.get(label).ok_or("Window closed.")?;
        let mut choices = window.choices_for(
            self.selection.as_ref().map_err(Clone::clone)?,
            ConnectionMode::SingleWebview,
        )?;
        choices.can_cancel = self.can_cancel_ios_chooser(label, multiple);
        Ok(choices)
    }
    pub(crate) fn begin_ios(
        &mut self,
        label: &str,
        generation: u64,
        deployment: Deployment,
        name: Option<String>,
        dev_url: Option<&Url>,
    ) -> Result<(u64, u64), String> {
        let w = self
            .ios_windows
            .get_mut(label)
            .filter(|w| !w.closing)
            .ok_or("Window closed.")?;
        let id =
            w.begin_single_webview(&mut self.selection, generation, deployment, name, dev_url)?;
        Ok((id, w.generation))
    }
    pub(crate) fn begin_ios_restore(
        &mut self,
        label: &str,
        scene_id: &str,
        dev_url: Option<&Url>,
    ) -> Option<(u64, Url, u64)> {
        let w = self.ios_windows.get_mut(label)?;
        if w.closing
            || w.scene_id.as_deref() != Some(scene_id)
            || w.active_deployment().is_some()
            || !w.chooser_open
        {
            return None;
        }
        let saved = self.selection.as_ref().ok()?.saved_scene(scene_id)?;
        let deployment = Deployment::parse(&saved.deployment_url).ok()?;
        if crate::platform::is_reserved_launcher_origin(deployment.url(), dev_url) {
            return None;
        }
        let target = Url::parse(&saved.last_url)
            .ok()
            .filter(|url| deployment.allows(url))
            .unwrap_or_else(|| deployment.url().clone());
        let id = w.start_named_attempt(deployment, saved.name.clone(), target.clone());
        Some((id, target, w.generation))
    }
    pub(crate) fn commit_ios_page(
        &mut self,
        label: &str,
        url: &Url,
        dev_url: Option<&Url>,
    ) -> Option<CommittedPageLoadOutcome> {
        let w = self.ios_windows.get_mut(label)?;
        let forget =
            w.forget_scene_on_local_commit && crate::platform::is_local_launcher_url(url, dev_url);
        let outcome = w.handle_committed_page_load(url, dev_url);
        if forget {
            let _ = self.forget_ios_scene(label);
        }
        Some(outcome)
    }
    pub(crate) fn snapshot_ios_route(
        &mut self,
        label: &str,
        url: Option<&Url>,
        loading: Option<bool>,
    ) {
        let Some(w) = self.ios_windows.get_mut(label) else {
            return;
        };
        if w.closing || w.chooser_return_pending || w.reload_pending.is_some() {
            return;
        }
        if loading == Some(false) {
            w.navigation_pending = false;
        }
        if w.navigation_pending {
            return;
        }
        let Some((id, d, _)) = w.active_committed_deployment() else {
            return;
        };
        let Some(target) =
            url.filter(|url| d.allows(url) && w.provisional_url.as_ref() != Some(*url))
        else {
            return;
        };
        w.document_url = Some(target.clone());
        let (Some(scene), Ok(selection)) = (&w.scene_id, &mut self.selection) else {
            return;
        };
        let name = w.windows[&id].name.clone();
        let _ = selection.save_scene(scene, &d, target, name);
    }
    pub(crate) fn forget_ios_scene(&mut self, label: &str) -> Result<(), String> {
        if let Some(id) = self
            .ios_windows
            .get(label)
            .and_then(|w| w.scene_id.as_deref())
        {
            self.selection
                .as_mut()
                .map_err(|e| e.clone())?
                .remove_scene(id)?;
        }
        Ok(())
    }
    pub(crate) fn handle_ios_content_process_terminate(
        &mut self,
        label: &str,
        now: std::time::Instant,
    ) -> Option<Termination> {
        let w = self.ios_windows.get_mut(label)?;
        w.forget_scene_on_local_commit = false;
        let rapid = w
            .termination_history
            .replace(now)
            .is_some_and(|last| now.saturating_duration_since(last).as_secs() < 15);
        if !rapid
            && !w.closing
            && !w.chooser_return_pending
            && let Some(target) = w.reload_target(None)
            && let Some(capture) = w.start_reload(target.clone())
        {
            w.reload_pending.as_mut()?.from_termination = true;
            return Some(Termination::ReloadActive { capture, target });
        }
        let (generation, document_generation) = w.reset_single_webview_to_launcher();
        Some(Termination::ReturnToLauncher {
            generation,
            document_generation,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> (Switcher, std::path::PathBuf) {
        let directory =
            std::env::temp_dir().join(format!("garcon-native-{name}-{}", std::process::id()));
        (
            Switcher::new(ServerSelection::load(directory.join("servers.json"))),
            directory,
        )
    }

    #[test]
    fn android_selection_preempts_return_and_restore() {
        let (mut host, path) = fixture("android-early-selection");
        for returning in [true, false] {
            open(&mut host, "https://first.test/", None);
            if returning {
                host.chooser_return_pending = true;
            } else {
                host.snapshot_android();
                assert!(host.pending_restore.is_some());
            }
            let next = Deployment::parse("https://second.test/").unwrap();
            let id = host
                .begin_android(host.generation, next.clone(), None, None)
                .unwrap();
            assert_eq!(host.windows.len(), 1);
            assert!(host.active_deployment().unwrap().allows(next.url()));
            assert!(!host.chooser_return_pending);
            assert!(host.consume_restore().is_none());
            host.cancel_attempt(id).unwrap();
        }
        std::fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn android_recreation_and_failed_attempt_preserve_launcher_access() {
        let (mut host, path) = fixture("android-restore");
        let d = Deployment::parse("https://example.org/m/").unwrap();
        assert!(
            host.begin_android(
                0,
                Deployment::parse("http://ipc.localhost/").unwrap(),
                None,
                None
            )
            .is_err()
        );
        open(&mut host, d.url().as_str(), None);
        assert!(!host.can_allow_launcher_subresources());
        host.document_url = Some(d.url().join("chat").unwrap());
        host.snapshot_android();
        assert!(host.can_allow_launcher_subresources());
        let id = host.consume_restore().unwrap();
        assert!(host.consume_restore().is_none());
        assert_eq!(host.attempt(id).unwrap().target.url.path(), "/m/chat");
        host.fail_single_webview_attempt("offline".into());
        assert!(host.can_allow_launcher_subresources());
        assert!(host.attempt(id).unwrap().can_retry());
        host.cancel_attempt(id).unwrap();
        open(&mut host, d.url().as_str(), None);
        host.snapshot_android();
        host.clear_restore();
        assert!(host.consume_restore().is_none());
        std::fs::remove_dir_all(path).unwrap();
    }
    fn open(host: &mut Switcher, url: &str, name: Option<&str>) -> u64 {
        let id = host
            .begin(
                host.generation,
                Deployment::parse(url).unwrap(),
                name.map(str::to_string),
            )
            .unwrap();
        host.handle_committed_page_load(&Url::parse(url).unwrap(), None);
        id
    }

    #[test]
    fn ios_scene_restore_survives_disconnect_and_rejects_reserved_or_wrong_scenes() {
        let (mut host, dir) = fixture("scene-restore");
        host.register_ios_window("main", Some("one".into()));
        let d = Deployment::parse("https://a.test/m/").unwrap();
        let chat = d.url().join("chat/9").unwrap();
        host.begin_ios("main", 0, d.clone(), Some("First".into()), None)
            .unwrap();
        host.ios_windows
            .get_mut("main")
            .unwrap()
            .handle_committed_page_load(d.url(), None);
        host.snapshot_ios_route("main", Some(&chat), None);
        host.unregister_ios_window("main");
        host.register_ios_window("ios-2", Some("one".into()));
        assert!(host.begin_ios_restore("ios-2", "other", None).is_none());
        if tauri::is_dev() {
            assert!(
                host.begin_ios_restore("ios-2", "one", Some(d.url()))
                    .is_none()
            );
        }
        host.register_ios_window("sibling", Some("two".into()));
        host.begin_ios_chooser_cancel("ios-2", 0, true).unwrap();
        assert!(host.ios_windows["ios-2"].closing);
        assert!(!host.ios_choices("ios-2", true).unwrap().can_cancel);
        assert!(host.begin_ios_restore("ios-2", "one", None).is_none());
        host.rollback_ios_close("ios-2");
        let (id, target, generation) = host.begin_ios_restore("ios-2", "one", None).unwrap();
        assert_eq!(target, chat);
        let w = host.ios_windows.get_mut("ios-2").unwrap();
        assert!(w.timeout_single_webview_attempt(id, generation));
        let next = w.retry_attempt(id).unwrap();
        assert_eq!(w.attempt(next).unwrap().target.url, target);
        w.cancel_attempt(next).unwrap();
        host.forget_ios_scene("ios-2").unwrap();
        assert!(host.begin_ios_restore("ios-2", "one", None).is_none());
        drop(host);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn external_only_setup_waits_for_one_application_scene_owner() {
        let (mut host, dir) = fixture("external-only-setup");
        let select = |host: &Switcher, scenes: &[(&'static str, usize)]| {
            first_application_scene(
                scenes.iter().copied(),
                |scene| scene.0 != "external",
                |scene| scene.1,
                |scene| {
                    host.ios_windows
                        .values()
                        .any(|w| w.scene_id.as_deref() == Some(scene.0))
                },
            )
        };
        let external = ("external", 0);
        assert!(select(&host, &[external]).is_none());
        assert!(host.ios_windows.is_empty());
        let application = ("application", 0);
        let (id, _) = select(&host, &[external, application]).unwrap();
        assert_eq!(id, "application");
        host.register_ios_window("main", Some(id.into()));
        assert!(select(&host, &[external, application, ("busy", 1)]).is_none());
        assert_eq!(host.ios_windows.len(), 1);
        assert_eq!(
            host.ios_windows.values().filter(|w| w.attached()).count(),
            1
        );
        assert_eq!(host.ios_windows["main"].scene_id.as_deref(), Some(id));
        drop(host);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn ios_scene_reassignment_and_async_close_exclude_phantom_windows() {
        let (mut host, dir) = fixture("scene-reassignment");
        host.register_ios_window("main", Some("a".into()));
        host.register_ios_window("pending", None);
        assert_eq!(
            host.ios_windows.values().filter(|w| w.attached()).count(),
            1
        );
        assert!(!host.begin_ios_close("main"));
        host.register_ios_window("stale", Some("b".into()));
        host.register_ios_window("second", Some("b".into()));
        assert!(!host.ios_windows.contains_key("stale"));
        assert_eq!(
            host.set_ios_window_scene_id("pending", "b".into())
                .as_deref(),
            Some("second")
        );
        host.register_ios_window("chooser", Some("c".into()));
        host.ios_windows.get_mut("chooser").unwrap().opened_from = Some("b".into());
        for label in ["main", "pending"] {
            let d = Deployment::parse("https://a.test/").unwrap();
            host.begin_ios(label, 0, d.clone(), None, None).unwrap();
            host.ios_windows
                .get_mut(label)
                .unwrap()
                .handle_committed_page_load(d.url(), None);
        }
        assert_eq!(host.ios_focus_target("chooser").as_deref(), Some("pending"));
        host.set_ios_window_scene_id("pending", "replacement".into());
        assert_eq!(host.ios_focus_target("chooser").as_deref(), Some("main"));
        host.set_ios_window_scene_id("pending", "b".into());
        host.register_ios_window("replacement", Some("b".into()));
        let d = Deployment::parse("https://a.test/").unwrap();
        host.begin_ios("replacement", 0, d.clone(), None, None)
            .unwrap();
        host.commit_ios_page("replacement", d.url(), None).unwrap();
        assert_eq!(
            host.ios_focus_target("chooser").as_deref(),
            Some("replacement")
        );
        host.unregister_ios_window("replacement");
        assert_eq!(host.ios_focus_target("chooser").as_deref(), Some("main"));
        host.register_ios_window("pending", Some("b".into()));
        host.begin_ios("pending", 0, d.clone(), None, None).unwrap();
        host.commit_ios_page("pending", d.url(), None).unwrap();
        assert!(host.begin_ios_close("pending"));
        assert!(host.can_dispatch_ios_close("pending"));
        assert_eq!(host.ios_focus_target("chooser").as_deref(), Some("main"));
        assert!(host.begin_ios_close("main"));
        assert!(!host.ios_choices("chooser", true).unwrap().can_cancel);
        assert!(!host.begin_ios_close("chooser"));
        assert!(
            host.begin_ios_chooser_cancel("chooser", 1, true)
                .unwrap_err()
                .contains("selection changed")
        );
        assert!(host.rollback_ios_close("pending"));
        assert!(host.ios_choices("chooser", true).unwrap().can_cancel);
        assert_eq!(host.ios_focus_target("chooser").as_deref(), Some("pending"));
        assert_eq!(
            host.begin_ios_chooser_cancel("chooser", 0, true)
                .unwrap()
                .as_deref(),
            Some("pending")
        );
        assert!(host.ios_windows["chooser"].closing);
        assert_eq!(host.ios_windows["chooser"].generation, 1);
        drop(host);
        std::fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn closing_remote_does_not_reload_after_content_termination() {
        let (mut host, dir) = fixture("closing-termination");
        host.register_ios_window("main", Some("one".into()));
        host.register_ios_window("other", Some("two".into()));
        let deployment = Deployment::parse("https://a.test/").unwrap();
        host.begin_ios("main", 0, deployment.clone(), None, None)
            .unwrap();
        host.commit_ios_page("main", deployment.url(), None)
            .unwrap();
        assert!(host.begin_ios_close("main"));
        assert!(host.ios_windows["main"].closing);
        assert!(matches!(
            host.handle_ios_content_process_terminate("main", std::time::Instant::now()),
            Some(Termination::ReturnToLauncher { .. })
        ));
        drop(host);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn ios_termination_reloads_only_valid_spa_snapshots_and_preserves_scene_on_failure() {
        let (mut host, dir) = fixture("termination-route");
        let d = Deployment::parse("https://a.test/mount/").unwrap();
        let chat = d.url().join("chat/9").unwrap();
        for (label, dispatched) in [("offline", false), ("stalled", true)] {
            host.register_ios_window(label, Some(label.into()));
            host.begin_ios(label, 0, d.clone(), None, None).unwrap();
            host.ios_windows
                .get_mut(label)
                .unwrap()
                .handle_committed_page_load(d.url(), None);
            host.snapshot_ios_route(label, Some(&chat), None);
            host.snapshot_ios_route(label, Some(&d.url().join("/outside").unwrap()), None);
            host.ios_windows.get_mut(label).unwrap().navigation_pending = true;
            host.snapshot_ios_route(label, Some(d.url()), None);
            let Some(Termination::ReloadActive { capture, target }) =
                host.handle_ios_content_process_terminate(label, std::time::Instant::now())
            else {
                panic!()
            };
            assert_eq!(target, chat);
            let w = host.ios_windows.get_mut(label).unwrap();
            if dispatched {
                assert!(w.mark_reload_dispatched(capture));
            }
            assert!(w.reconcile_load_state(Some(false)).is_none());
            assert!(w.cancel_reload(capture).is_none());
            assert!(w.fail_termination_reload(capture));
            assert!(w.chooser_open);
            assert!(w.handle_committed_page_load(&chat, None).return_to_launcher);
            assert_eq!(
                host.selection
                    .as_ref()
                    .unwrap()
                    .saved_scene(label)
                    .unwrap()
                    .last_url,
                chat.as_str()
            );
        }
        drop(host);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn ios_recovery_after_the_crash_window_starts_a_new_reload() {
        let (mut host, dir) = fixture("crash-expiry");
        host.register_ios_window("main", None);
        let d = Deployment::parse("https://a.test/mount/").unwrap();
        host.begin_ios("main", 0, d.clone(), None, None).unwrap();
        let chat = d.url().join("chat/9").unwrap();
        let now = std::time::Instant::now();
        for seconds in [0, 15] {
            host.ios_windows
                .get_mut("main")
                .unwrap()
                .handle_committed_page_load(d.url(), None);
            host.snapshot_ios_route("main", Some(&chat), None);
            let Some(Termination::ReloadActive { target, .. }) = host
                .handle_ios_content_process_terminate(
                    "main",
                    now + std::time::Duration::from_secs(seconds),
                )
            else {
                panic!()
            };
            assert_eq!(target, chat);
        }
        drop(host);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn ios_crash_recovery_and_chooser_admission_are_isolated() {
        let (mut host, dir) = fixture("scene-isolation");
        host.register_ios_window("main", Some("a".into()));
        assert!(!host.ios_choices("main", true).unwrap().can_cancel);
        host.register_ios_window("ios-2", Some("b".into()));
        assert!(host.ios_choices("main", true).unwrap().can_cancel);
        assert!(!host.ios_choices("main", false).unwrap().can_cancel);
        let d = Deployment::parse("https://a.test/m/").unwrap();
        host.begin_ios("main", 0, d.clone(), None, None).unwrap();
        assert!(!host.ios_choices("main", true).unwrap().can_cancel);
        host.ios_windows
            .get_mut("main")
            .unwrap()
            .handle_committed_page_load(d.url(), None);
        host.begin_ios(
            "ios-2",
            0,
            Deployment::parse("https://b.test/").unwrap(),
            None,
            None,
        )
        .unwrap();
        let now = std::time::Instant::now();
        let Some(Termination::ReloadActive { capture, target }) =
            host.handle_ios_content_process_terminate("main", now)
        else {
            panic!()
        };
        assert_eq!(target, *d.url());
        assert_eq!(host.ios_windows["main"].generation, capture.generation);
        let w = host.ios_windows.get_mut("main").unwrap();
        w.handle_committed_page_load(&target, None);
        assert!(!w.fail_termination_reload(capture));
        assert_eq!(w.termination_history, Some(now));
        let Some(Termination::ReturnToLauncher {
            generation,
            document_generation,
        }) = host.handle_ios_content_process_terminate("main", now)
        else {
            panic!()
        };
        assert!(
            host.ios_windows["main"]
                .termination_recovery_is_current(generation, document_generation)
        );
        assert!(host.ios_windows["ios-2"].attempt.is_some());
        assert!(matches!(
            host.handle_ios_content_process_terminate("ios-2", now),
            Some(Termination::ReturnToLauncher { .. })
        ));
        drop(host);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn opens_independent_windows_including_duplicate_servers() {
        let (mut host, directory) = fixture("windows");
        let a = open(&mut host, "https://a.test/mount/", Some("Work"));
        let b = open(&mut host, "https://b.test/", None);
        let duplicate = open(&mut host, "https://a.test/mount/", None);
        assert_ne!(a, duplicate);
        assert_eq!(host.windows.len(), 3);
        for id in [a, duplicate] {
            assert!(
                host.allows_navigation(id, &url::Url::parse("https://a.test/mount/chat").unwrap())
            );
            assert!(!host.allows_navigation(id, &url::Url::parse("https://b.test/").unwrap()));
        }
        assert!(host.allows_navigation(b, &url::Url::parse("https://b.test/").unwrap()));
        assert_eq!(host.windows[&a].title(), "Work \u{2014} Garcon");
        assert_eq!(host.windows[&duplicate].title(), "a.test \u{2014} Garcon");
        assert!(host.request_chooser(Some(a)));
        assert!(!host.request_chooser(Some(b)));
        assert_eq!(host.cancel_target(), Some(a));
        let revision = host.generation;
        assert!(host.check_generation(revision - 1).is_err());
        host.chooser_open = false;
        assert!(!host.retire(a));
        assert!(!host.allows_navigation(a, &url::Url::parse("https://a.test/mount/").unwrap()));
        assert!(!host.request_chooser(Some(a)));
        assert_eq!(host.windows.len(), 2);
        assert!(!host.retire(b));
        assert!(host.retire(duplicate));
        assert!(host.chooser_open);
        assert!(host.cancel_target().is_none());
        drop(host);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn opening_duplicate_servers_preserves_existing_window_names() {
        for (index, (old_name, saved_name)) in [
            (Some("Old"), Some("New")),
            (None, Some("New")),
            (Some("Old"), None),
        ]
        .into_iter()
        .enumerate()
        {
            let (mut host, directory) = fixture(&format!("window-name-{index}"));
            let old = open(&mut host, "https://a.test/", old_name);
            host.windows.get_mut(&old).unwrap().titlebar_hidden = true;
            let newer = open(&mut host, "https://a.test/", saved_name);
            assert_eq!(host.windows[&old].name.as_deref(), old_name);
            assert_eq!(host.windows[&newer].name.as_deref(), saved_name);
            assert!(host.windows[&old].titlebar_hidden);
            assert!(!host.windows[&newer].titlebar_hidden);
            drop(host);
            let selection = ServerSelection::load(directory.join("servers.json")).unwrap();
            assert_eq!(selection.saved_servers()[0].name.as_deref(), saved_name);
            drop(selection);
            std::fs::remove_dir_all(directory).unwrap();
        }
    }

    #[test]
    fn closing_the_chooser_source_fences_its_snapshot_and_preserves_cancel() {
        let (mut host, directory) = fixture("source-close");
        let a = open(&mut host, "https://a.test/", None);
        let b = open(&mut host, "https://b.test/", None);
        assert!(host.request_chooser(Some(a)));
        let revision = host.generation;
        assert!(host.retire(a));
        assert!(host.check_generation(revision).is_err());
        assert!(
            host.choices(ConnectionMode::Switcher)
                .unwrap()
                .current_url
                .is_none()
        );
        assert_eq!(host.cancel_target(), Some(b));
        drop(host);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn cancelling_the_chooser_fences_queued_admission_before_persistence() {
        let (mut host, directory) = fixture("cancel-chooser");
        assert!(
            host.cancel_chooser(host.generation, ConnectionMode::Switcher)
                .is_err()
        );
        assert_eq!(host.generation, 0);
        let source = open(&mut host, "https://source.test/", None);
        assert!(host.request_chooser(Some(source)));
        let generation = host.generation;
        let saved = std::fs::read(directory.join("servers.json")).unwrap();
        assert_eq!(
            host.cancel_chooser(generation, ConnectionMode::Switcher)
                .unwrap(),
            source
        );
        assert!(
            host.begin(
                generation,
                Deployment::parse("https://queued.test/abandoned/").unwrap(),
                Some("Abandoned".into()),
            )
            .is_err()
        );
        assert!(!host.chooser_open);
        assert!(host.attempt.is_none());
        assert_eq!(host.windows.keys().copied().collect::<Vec<_>>(), [source]);
        assert_eq!(
            std::fs::read(directory.join("servers.json")).unwrap(),
            saved
        );
        assert!(
            host.cancel_chooser(generation, ConnectionMode::Switcher)
                .is_err()
        );
        assert!(host.request_chooser(Some(source)));
        assert!(
            host.begin(
                host.generation,
                Deployment::parse("https://queued.test/accepted/").unwrap(),
                None,
            )
            .is_ok()
        );
        let generation = host.generation;
        assert!(
            host.cancel_chooser(generation, ConnectionMode::Switcher)
                .is_err()
        );
        assert_eq!(host.generation, generation);
        assert!(host.attempt.is_some());
        drop(host);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn title_uses_only_the_hostname_unless_named() {
        let window = ServerWindow {
            deployment: Deployment::parse("https://a.example.com:8443/tools/garcon/").unwrap(),
            name: None,
            titlebar_hidden: false,
        };
        assert_eq!(window.title(), "a.example.com \u{2014} Garcon");
    }

    #[test]
    fn cancellation_prefers_source_then_focus_then_latest_non_candidate_window() {
        let server = ServerWindow {
            deployment: Deployment::parse("https://synthetic.test/").unwrap(),
            name: None,
            titlebar_hidden: false,
        };
        let mut host = Switcher::new(Err("Synthetic settings".into()));
        for id in 1..=3 {
            host.windows.insert(id, server.clone());
        }
        host.attempt = Some(ConnectionAttempt::new(
            3,
            ConnectionTarget {
                url: server.deployment.url().clone(),
                server,
                placement: None,
            },
            None,
        ));
        for (source, focused, expected) in [
            (Some(1), Some(2), Some(1)),
            (None, Some(1), Some(1)),
            (Some(99), Some(1), Some(1)),
            (Some(3), Some(1), Some(1)),
            (None, Some(3), Some(2)),
            (Some(99), Some(99), Some(2)),
            (None, None, Some(2)),
        ] {
            host.chooser_source = source;
            host.focused_window = focused;
            assert_eq!(host.cancel_target(), expected);
        }
        host.windows.remove(&1);
        host.windows.remove(&2);
        assert_eq!(host.cancel_target(), None);
        host.attempt = None;
        assert_eq!(host.cancel_target(), Some(3));
    }

    #[test]
    fn reload_retry_preserves_captured_page_and_never_rewrites_saved_names() {
        for (index, (old_name, saved_name)) in [
            (Some("Old"), Some("New")),
            (None, Some("New")),
            (Some("Old"), None),
        ]
        .into_iter()
        .enumerate()
        {
            let (mut host, directory) = fixture(&format!("managed-reload-{index}"));
            let source = open(&mut host, "https://a.test/mount/", old_name);
            host.windows.get_mut(&source).unwrap().titlebar_hidden = true;
            let sibling = open(&mut host, "https://a.test/mount/", saved_name);
            let target = ConnectionTarget {
                server: host.windows[&source].clone(),
                url: url::Url::parse("https://a.test/mount/chat/example?q=1#latest").unwrap(),
                placement: None,
            };
            let candidate = host.begin_reload(source, target.clone()).unwrap();
            assert!(host.windows.contains_key(&source));
            assert!(host.begin_reload(sibling, target).is_err());
            assert!(!host.request_chooser(Some(sibling)));
            assert!(host.retry_attempt(candidate).is_err());
            host.attempt_mut(candidate).unwrap().prepared = true;
            let retry = host.retry_attempt(candidate).unwrap();
            assert_ne!(retry, candidate);
            assert!(host.attempt_mut(candidate).is_none());
            assert!(host.complete_attempt(candidate).is_err());
            assert!(!host.retire(candidate));
            assert_eq!(
                host.attempt(retry).unwrap().target.url.as_str(),
                "https://a.test/mount/chat/example?q=1#latest"
            );
            assert!(host.windows[&retry].titlebar_hidden);
            assert_eq!(host.windows[&retry].name.as_deref(), old_name);
            assert_eq!(host.complete_attempt(retry).unwrap(), Some(source));
            assert!(!host.retire(source));
            assert!(host.windows.contains_key(&sibling));
            drop(host);
            let selection = ServerSelection::load(directory.join("servers.json")).unwrap();
            assert_eq!(selection.saved_servers()[0].name.as_deref(), saved_name);
            drop(selection);
            std::fs::remove_dir_all(directory).unwrap();
        }
    }

    #[test]
    fn cancellation_fences_late_events_even_when_source_was_closed() {
        let (mut host, directory) = fixture("cancel-attempt");
        let source = open(&mut host, "https://a.test/", None);
        let target = ConnectionTarget {
            server: host.windows[&source].clone(),
            url: url::Url::parse("https://a.test/chat").unwrap(),
            placement: None,
        };
        let mut escaped = target.clone();
        escaped.url = url::Url::parse("https://other.test/").unwrap();
        assert!(host.begin_reload(source, escaped).is_err());
        let candidate = host.begin_reload(source, target).unwrap();
        assert_eq!(host.cancel_target(), Some(source));
        assert!(!host.retire(source));
        assert_eq!(host.cancel_target(), None);
        host.cancel_attempt(candidate).unwrap();
        assert!(host.attempt_mut(candidate).is_none());
        assert!(host.retry_attempt(candidate).is_err());
        assert!(host.complete_attempt(candidate).is_err());
        assert!(!host.retire(candidate));
        assert!(host.chooser_open);
        assert!(host.windows.is_empty());
        drop(host);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn failed_window_retirement_preserves_siblings_and_allows_retry() {
        let (mut host, directory) = fixture("window-creation-failure");
        let sibling = open(&mut host, "https://a.test/", None);
        assert!(host.request_chooser(Some(sibling)));
        let deployment = Deployment::parse("https://b.test/").unwrap();
        let failed = host
            .begin(host.generation, deployment.clone(), None)
            .unwrap();
        let revision = host.generation;
        assert!(!host.retire(failed));
        assert!(host.attempt(failed).unwrap().failure.is_some());
        assert_eq!(host.generation, revision);
        assert!(!host.allows_navigation(failed, deployment.url()));
        assert!(host.windows.contains_key(&sibling));
        let retry = host.retry_attempt(failed).unwrap();
        assert_ne!(retry, failed);
        assert!(!host.request_chooser(Some(sibling)));
        assert!(
            host.begin(
                revision,
                Deployment::parse("https://b.test/").unwrap(),
                None
            )
            .is_err()
        );
        assert!(host.windows.contains_key(&sibling));
        assert!(host.windows.contains_key(&retry));
        drop(host);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn failed_persistence_does_not_admit_or_retire_windows() {
        let (mut host, directory) = fixture("failed-open");
        let a = open(&mut host, "https://a.test/", None);
        let revision = host.generation;
        std::fs::create_dir(directory.join("servers.json.new")).unwrap();
        assert!(
            host.begin(
                revision,
                Deployment::parse("https://b.test/").unwrap(),
                None
            )
            .is_err()
        );
        assert_eq!(host.generation, revision);
        assert_eq!(host.windows.len(), 1);
        assert!(host.windows.contains_key(&a));
        assert!(host.attempt.is_none());
        drop(host);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn ios_failed_chooser_return_preserves_active_state_and_allows_retry() {
        let (mut host, directory) = fixture("ios-chooser-return");
        let id = open(&mut host, "https://a.test/mount/", Some("Work"));
        let recents = host.choices(ConnectionMode::Switcher).unwrap().recents;
        let saved = std::fs::read(directory.join("servers.json")).unwrap();
        let generation = host.generation;
        let staged = host.stage_chooser_return().unwrap();
        assert!(host.chooser_return_pending);
        assert!(host.windows.contains_key(&id));
        assert_eq!(host.stage_chooser_return(), None);
        let document = host.document_generation;
        assert_eq!(host.cancel_chooser_return(staged, document), Some(false));
        assert!(!host.chooser_return_pending);
        assert!(host.windows.contains_key(&id));
        assert_eq!(host.cancel_chooser_return(staged, document), None);
        let retry = host.stage_chooser_return().unwrap();
        assert!(retry > staged);
        assert_eq!(host.finalize_chooser_return(staged), None);
        assert!(host.windows.contains_key(&id));
        host.commit_document();
        assert_eq!(host.finalize_chooser_return(retry), Some(retry + 1));
        assert!(host.windows.is_empty());
        assert!(host.attempt.is_none());
        assert!(host.chooser_open);
        assert!(!host.chooser_return_pending);
        assert_eq!(host.chooser_source, None);
        assert_eq!(host.focused_window, None);
        assert!(!host.chooser_focused);
        assert!(
            host.begin(
                generation,
                Deployment::parse("https://stale.test/").unwrap(),
                None
            )
            .is_err()
        );
        let choices = host.choices(ConnectionMode::Switcher).unwrap();
        assert_eq!(choices.recents.len(), recents.len());
        assert_eq!(choices.recents[0].url, recents[0].url);
        assert_eq!(choices.recents[0].name, recents[0].name);
        assert_eq!(choices.current_url, None);
        assert!(!choices.can_cancel);
        assert_eq!(
            std::fs::read(directory.join("servers.json")).unwrap(),
            saved
        );
        assert_eq!(host.finalize_chooser_return(retry), None);
        assert!(
            host.begin(
                host.generation,
                Deployment::parse("https://b.test/").unwrap(),
                None
            )
            .is_ok()
        );
        assert!(!host.windows.contains_key(&id));
        drop(host);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn ios_document_commit_fences_old_external_and_shortcut_revisions() {
        let (mut host, directory) = fixture("ios-document-generation");
        let _ = open(&mut host, "https://a.test/mount/", None);
        let document = host.document_generation;
        let shortcut = host.steer_shortcut_generation;
        host.commit_document();
        assert_eq!(host.document_generation, document + 1);
        assert_eq!(host.steer_shortcut_generation, shortcut + 1);
        assert_ne!(host.document_generation, document);
        assert_ne!(host.steer_shortcut_generation, shortcut);
        drop(host);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn ios_background_colors_are_exact_rgb_hex() {
        assert_eq!(
            super::parse_background_color("#00aBff"),
            Some([0, 171, 255])
        );
        for invalid in [
            "abc123",
            "#123",
            "#12345678",
            "#+12345",
            "#zzzzzz",
            "#é1234",
        ] {
            assert_eq!(super::parse_background_color(invalid), None);
        }
    }

    #[test]
    fn ios_uncommitted_frames_and_external_requests_are_rejected() {
        let (mut host, directory) = fixture("ios-uncommitted-admission");
        let deployment = Deployment::parse("https://a.test/mount/").unwrap();
        let source = deployment.url().clone();
        let external = Url::parse("https://outside.test/guide").unwrap();
        host.begin(host.generation, deployment, None).unwrap();
        let pending_capture = host.active_capture().unwrap();
        assert!(!host.is_trusted_active_message(true, &source, None));
        assert!(!host.keyboard_message(true, "on", &source, None).accepted);
        assert!(
            host.external_destination(pending_capture, &external)
                .is_none()
        );
        host.handle_committed_page_load(&source, None);
        let capture = host.active_capture().unwrap();
        assert!(host.is_trusted_active_message(true, &source, None));
        assert!(!host.is_trusted_active_message(false, &source, None));
        assert!(!host.keyboard_message(false, "on", &source, None).accepted);
        for rejected in [
            Url::parse("https://outside.test/").unwrap(),
            Url::parse("https://tauri.localhost/help").unwrap(),
        ] {
            assert!(!host.is_trusted_active_message(true, &rejected, None));
            assert!(!host.keyboard_message(true, "on", &rejected, None).accepted);
        }
        let outcome = host.keyboard_message(true, "on", &source, None);
        assert!(outcome.accepted);
        let update = outcome.update.unwrap();
        assert!(host.shortcut_update_is_current(update));
        assert_eq!(
            host.external_destination(capture, &external),
            Some(external.clone())
        );
        host.handle_committed_page_load(&source.join("chat/1").unwrap(), None);
        assert!(!host.desired_steer_shortcut);
        assert!(!host.shortcut_update_is_current(update));
        assert!(host.external_destination(capture, &external).is_none());
        drop(host);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn ios_pending_transitions_keep_latest_desired_shortcut() {
        let (mut host, directory) = fixture("ios-pending-shortcut");
        let source = Url::parse("https://a.test/mount/").unwrap();
        open(&mut host, source.as_str(), None);
        let generation = host.stage_chooser_return().unwrap();
        let document = host.document_generation;
        for (payload, desired) in [("on", true), ("off", false), ("on", true)] {
            let outcome = host.keyboard_message(true, payload, &source, None);
            assert!(outcome.accepted);
            assert_eq!(outcome.update, None);
            assert_eq!(host.desired_steer_shortcut, desired);
        }
        assert_eq!(host.cancel_chooser_return(generation, document + 1), None);
        assert!(host.chooser_return_pending);
        assert_eq!(host.cancel_chooser_return(generation, document), Some(true));
        let reload = host.start_reload(source.clone()).unwrap();
        for (payload, desired) in [("off", false), ("on", true), ("off", false)] {
            assert!(host.keyboard_message(true, payload, &source, None).accepted);
            assert_eq!(host.desired_steer_shortcut, desired);
        }
        assert_eq!(host.cancel_reload(reload), Some(false));
        let reload = host.start_reload(source.clone()).unwrap();
        assert!(host.keyboard_message(true, "on", &source, None).accepted);
        assert!(host.desired_steer_shortcut);
        host.handle_committed_page_load(&source.join("chat/next").unwrap(), None);
        assert!(host.reload_pending.is_none());
        assert!(!host.desired_steer_shortcut);
        assert_eq!(host.cancel_reload(reload), None);
        assert_eq!(
            host.committed_url.as_ref().map(Url::as_str),
            Some("https://a.test/mount/chat/next")
        );
        drop(host);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn ios_attempt_timeout_rolls_back_and_retry_commits() {
        let (mut host, directory) = fixture("ios-attempt-timeout");
        let deployment = Deployment::parse("https://a.test/mount/").unwrap();
        let source = deployment.url().clone();
        let id = host.begin(host.generation, deployment, None).unwrap();
        let generation = host.generation;
        assert!(host.committed_url.is_none());
        assert!(!host.cancel_attempt_if_current(id, generation + 1));
        assert!(host.cancel_attempt_if_current(id, generation));
        assert!(host.attempt.is_none());
        assert!(host.windows.is_empty());
        assert!(host.chooser_open);
        assert!(host.committed_url.is_none());
        let retry = host
            .begin(
                host.generation,
                Deployment::parse(source.as_str()).unwrap(),
                None,
            )
            .unwrap();
        assert_ne!(retry, id);
        host.handle_committed_page_load(&source, None);
        assert!(host.attempt.is_none());
        assert_eq!(host.committed_url, Some(source));
        assert!(!host.chooser_open);
        drop(host);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn ios_last_sibling_disconnect_and_late_launcher_commit_forget_closed_scene() {
        let (mut host, dir) = fixture("late-scene-close");
        let d = Deployment::parse("https://a.test/mount/").unwrap();
        host.register_ios_window("main", Some("a".into()));
        host.register_ios_window("other", Some("b".into()));
        host.begin_ios("main", 0, d.clone(), None, None).unwrap();
        host.commit_ios_page("main", d.url(), None).unwrap();
        host.snapshot_ios_route("main", Some(d.url()), None);
        assert!(host.begin_ios_close("main"));
        host.unregister_ios_window("other");
        assert!(!host.can_dispatch_ios_close("main"));
        let w = host.ios_windows.get_mut("main").unwrap();
        assert!(!w.closing);
        let generation = w.stage_chooser_return().unwrap();
        assert_eq!(
            w.cancel_chooser_return(generation, w.document_generation),
            Some(false)
        );
        assert!(host.selection.as_ref().unwrap().saved_scene("a").is_some());
        let launcher = Url::parse("tauri://localhost/").unwrap();
        assert!(
            host.commit_ios_page("main", &launcher, None)
                .unwrap()
                .refresh_launcher
        );
        assert!(host.selection.as_ref().unwrap().saved_scene("a").is_none());
        assert!(host.begin_ios_restore("main", "a", None).is_none());
        drop(host);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn ios_stopped_provisional_navigation_allows_spa_snapshot_for_recovery() {
        let (mut host, dir) = fixture("stopped-spa-route");
        let d = Deployment::parse("https://a.test/mount/").unwrap();
        let failed = d.url().join("failed").unwrap();
        let chat = d.url().join("chat/9").unwrap();
        host.register_ios_window("main", Some("a".into()));
        host.begin_ios("main", 0, d.clone(), None, None).unwrap();
        host.commit_ios_page("main", d.url(), None).unwrap();
        host.ios_windows
            .get_mut("main")
            .unwrap()
            .note_in_mount_navigation(Some(d.url()), &failed);
        host.snapshot_ios_route("main", Some(&chat), Some(true));
        assert!(host.ios_windows["main"].navigation_pending);
        host.snapshot_ios_route("main", Some(&failed), Some(false));
        assert_eq!(
            host.ios_windows["main"].document_url.as_ref(),
            Some(d.url())
        );
        host.ios_windows
            .get_mut("main")
            .unwrap()
            .note_in_mount_navigation(Some(d.url()), &failed);
        host.snapshot_ios_route("main", Some(&chat), Some(false));
        let Some(Termination::ReloadActive { target, .. }) =
            host.handle_ios_content_process_terminate("main", std::time::Instant::now())
        else {
            panic!()
        };
        assert_eq!(target, chat);
        drop(host);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn ios_late_launcher_commit_reconciles_timeout_and_remote_retry() {
        let (mut host, directory) = fixture("ios-late-launcher");
        let source = Url::parse("https://a.test/mount/").unwrap();
        open(&mut host, source.as_str(), None);
        let generation = host.stage_chooser_return().unwrap();
        let document = host.document_generation;
        assert_eq!(
            host.cancel_chooser_return(generation, document),
            Some(false)
        );
        assert!(!host.windows.is_empty());
        let outcome =
            host.handle_committed_page_load(&Url::parse("tauri://localhost/").unwrap(), None);
        assert!(outcome.refresh_launcher);
        assert!(host.windows.is_empty());
        assert!(host.attempt.is_none());
        assert!(host.chooser_open);
        assert!(host.committed_url.is_none());
        host.begin(
            host.generation,
            Deployment::parse(source.as_str()).unwrap(),
            None,
        )
        .unwrap();
        host.handle_committed_page_load(&source, None);
        assert!(host.attempt.is_none());
        assert_eq!(host.committed_url, Some(source.clone()));
        assert!(!host.chooser_open);
        let generation = host.stage_chooser_return().unwrap();
        let document = host.document_generation;
        assert_eq!(
            host.cancel_chooser_return(generation, document),
            Some(false)
        );
        host.handle_committed_page_load(&source.join("chat/superseding").unwrap(), None);
        assert!(!host.chooser_return_pending);
        assert_eq!(
            host.committed_url.as_ref().map(Url::as_str),
            Some("https://a.test/mount/chat/superseding")
        );
        drop(host);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn ios_late_launcher_cancels_uncommitted_attempt_and_enables_retry() {
        let (mut host, directory) = fixture("ios-late-launcher-attempt");
        host.begin(
            host.generation,
            Deployment::parse("https://a.test/mount/").unwrap(),
            None,
        )
        .unwrap();
        let outcome =
            host.handle_committed_page_load(&Url::parse("tauri://localhost/").unwrap(), None);
        assert!(outcome.refresh_launcher);
        assert!(host.attempt.is_none());
        assert!(host.windows.is_empty());
        assert!(host.chooser_open);
        assert!(host.committed_url.is_none());
        assert!(
            host.begin(
                host.generation,
                Deployment::parse("https://a.test/mount/").unwrap(),
                None,
            )
            .is_ok()
        );
        drop(host);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn ios_spa_route_preserves_dispatch_and_reload_target() {
        let (mut host, directory) = fixture("ios-spa-route");
        open(&mut host, "https://a.test/mount/", None);
        let live = Url::parse("https://a.test/mount/chat/B").unwrap();
        assert!(host.can_dispatch_steer_shortcut(Some(&live)));
        assert_eq!(host.reload_target(Some(&live)), Some(live.clone()));
        let outside = Url::parse("https://a.test/other/").unwrap();
        assert!(!host.can_dispatch_steer_shortcut(Some(&outside)));
        assert_eq!(
            host.reload_target(Some(&outside)),
            host.committed_url.clone()
        );
        assert_eq!(host.reload_target(None), host.committed_url.clone());
        drop(host);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn ios_orphaned_remote_commits_return_to_launcher_without_crossing_attempts() {
        let (mut host, directory) = fixture("ios-orphaned-remote");
        let a = Deployment::parse("https://a.test/mount/").unwrap();
        let a_url = a.url().clone();
        let id = host.begin(host.generation, a, None).unwrap();
        let generation = host.generation;
        assert!(host.cancel_attempt_if_current(id, generation));
        let outcome = host.handle_committed_page_load(&a_url, None);
        assert!(outcome.return_to_launcher);
        assert!(outcome.refresh_launcher);
        assert!(host.chooser_open);
        assert!(host.committed_url.is_none());
        let a = Deployment::parse("https://a.test/mount/").unwrap();
        host.begin(host.generation, a, None).unwrap();
        let generation = host.generation;
        assert!(host.cancel_attempt_if_current(id + 1, generation));
        host.begin(
            host.generation,
            Deployment::parse("https://b.test/mount/").unwrap(),
            None,
        )
        .unwrap();
        let outcome = host.handle_committed_page_load(&a_url, None);
        assert!(outcome.return_to_launcher);
        assert!(host.attempt.is_none());
        assert!(host.windows.is_empty());
        assert!(host.chooser_open);
        assert!(host.committed_url.is_none());
        drop(host);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn ios_chooser_rollback_preserves_desired_shortcut_without_messages() {
        let (mut host, directory) = fixture("ios-chooser-shortcut-preservation");
        let source = Url::parse("https://a.test/mount/").unwrap();
        open(&mut host, source.as_str(), None);
        let update = host
            .keyboard_message(true, "on", &source, None)
            .update
            .unwrap();
        let generation = host.stage_chooser_return().unwrap();
        let document = host.document_generation;
        assert!(host.desired_steer_shortcut);
        assert_eq!(host.cancel_chooser_return(generation, document), Some(true));
        assert!(!host.shortcut_update_is_current(update));
        drop(host);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn ios_in_mount_commit_cancels_pending_chooser_return() {
        let (mut host, directory) = fixture("ios-in-mount-chooser-cancel");
        let source = Url::parse("https://a.test/mount/").unwrap();
        open(&mut host, source.as_str(), None);
        host.stage_chooser_return().unwrap();
        assert!(host.chooser_return_pending);
        host.handle_committed_page_load(&source.join("chat/direct").unwrap(), None);
        assert!(!host.chooser_return_pending);
        assert_eq!(
            host.committed_url.as_ref().map(Url::as_str),
            Some("https://a.test/mount/chat/direct")
        );
        drop(host);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn ios_same_document_shortcut_revision_and_reload_fences_are_independent() {
        let (mut host, directory) = fixture("ios-shortcut-revisions");
        let source = Url::parse("https://a.test/mount/").unwrap();
        let external = Url::parse("https://outside.test/guide").unwrap();
        open(&mut host, source.as_str(), None);
        let on = host
            .keyboard_message(true, "on", &source, None)
            .update
            .unwrap();
        let off = host
            .keyboard_message(true, "off", &source, None)
            .update
            .unwrap();
        assert!(!host.shortcut_update_is_current(on));
        assert!(host.shortcut_update_is_current(off));
        let capture = host.active_capture().unwrap();
        let reload = host.start_reload(source.clone()).unwrap();
        assert!(host.external_destination(capture, &external).is_none());
        let outcome = host.keyboard_message(true, "on", &source, None);
        assert!(outcome.accepted);
        assert_eq!(outcome.update, None);
        assert!(host.desired_steer_shortcut);
        assert_eq!(host.cancel_reload(reload), Some(true));
        assert!(host.external_destination(capture, &external).is_none());
        drop(host);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn ios_timeout_marks_retryable_failure_and_cancel_cleans_retry() {
        let (mut host, directory) = fixture("ios-timeout-retry");
        let id = host
            .begin(
                host.generation,
                Deployment::parse("https://a.test/mount/").unwrap(),
                None,
            )
            .unwrap();
        let generation = host.generation;
        assert!(host.timeout_single_webview_attempt(id, generation));
        let status = host
            .choices(ConnectionMode::SingleWebview)
            .unwrap()
            .connection
            .unwrap();
        assert_eq!(
            status.message.as_deref(),
            Some("The server did not respond in time.")
        );
        assert!(status.can_retry);
        assert!(!status.can_show);
        assert!(host.attempt(id).unwrap().failure.is_some());
        let retry = host.retry_attempt(id).unwrap();
        assert_ne!(retry, id);
        assert!(host.attempt(retry).unwrap().failure.is_none());
        host.cancel_attempt(retry).unwrap();
        assert!(host.attempt.is_none());
        assert!(host.windows.is_empty());
        assert!(host.chooser_open);
        drop(host);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn ios_cancel_connection_is_idempotent_and_fenced_by_attempt_id() {
        let (mut host, directory) = fixture("ios-idempotent-cancel");
        let id = host
            .begin(
                host.generation,
                Deployment::parse("https://a.test/mount/").unwrap(),
                None,
            )
            .unwrap();
        assert_eq!(host.cancel_single_webview_attempt(id), Ok(true));
        assert!(host.attempt.is_none());
        assert!(host.windows.is_empty());
        assert_eq!(host.cancel_single_webview_attempt(id), Ok(false));
        let next = host
            .begin(
                host.generation,
                Deployment::parse("https://b.test/mount/").unwrap(),
                None,
            )
            .unwrap();
        assert_ne!(next, id);
        assert_eq!(
            host.cancel_single_webview_attempt(id),
            Err("The connection attempt changed.".into())
        );
        assert_eq!(host.attempt.as_ref().map(|attempt| attempt.id), Some(next));
        assert!(host.windows.contains_key(&next));
        drop(host);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn ios_timeout_allows_launcher_reload_and_reconciles_attempt() {
        let (mut host, directory) = fixture("ios-timeout-launcher-reload");
        let id = host
            .begin(
                host.generation,
                Deployment::parse("https://a.test/mount/").unwrap(),
                None,
            )
            .unwrap();
        let generation = host.generation;
        assert!(host.timeout_single_webview_attempt(id, generation));
        assert_eq!(host.generation, generation + 1);
        assert!(!host.timeout_single_webview_attempt(id, generation));
        let launcher = Url::parse("tauri://localhost/").unwrap();
        assert_eq!(
            crate::platform::single_webview_navigation(
                host.active_deployment(),
                host.chooser_return_pending,
                host.attempt.is_some(),
                &launcher,
                None,
            ),
            crate::platform::SingleWebviewNavigation::Allow
        );
        let outcome = host.handle_committed_page_load(&launcher, None);
        assert!(outcome.refresh_launcher);
        assert!(host.attempt.is_none());
        assert!(host.windows.is_empty());
        assert!(host.committed_url.is_none());
        assert!(host.chooser_open);
        drop(host);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn ios_timeout_late_remote_commit_returns_to_launcher() {
        let (mut host, directory) = fixture("ios-timeout-late-remote");
        let deployment = Deployment::parse("https://a.test/mount/").unwrap();
        let source = deployment.url().clone();
        let id = host.begin(host.generation, deployment, None).unwrap();
        let generation = host.generation;
        assert!(host.timeout_single_webview_attempt(id, generation));
        assert_eq!(host.generation, generation + 1);
        assert!(!host.timeout_single_webview_attempt(id, generation));
        let outcome = host.handle_committed_page_load(&source, None);
        assert_eq!(
            outcome,
            crate::switcher::CommittedPageLoadOutcome {
                refresh_launcher: true,
                return_to_launcher: true,
            }
        );
        assert!(host.attempt.is_none());
        assert!(host.windows.is_empty());
        assert!(host.committed_url.is_none());
        assert!(host.chooser_open);
        drop(host);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn ios_spa_route_remains_dispatchable_without_document_commit() {
        let (mut host, directory) = fixture("ios-spa-live-route");
        let committed = Url::parse("https://a.test/mount/").unwrap();
        let live = Url::parse("https://a.test/mount/chat/A1").unwrap();
        open(&mut host, committed.as_str(), None);
        assert!(host.provisional_url.is_none());
        assert!(host.can_dispatch_steer_shortcut(Some(&live)));
        assert_eq!(host.reload_target(Some(&live)), Some(live));
        drop(host);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn ios_provisional_full_navigation_blocks_steering_and_reload_target() {
        let (mut host, directory) = fixture("ios-provisional-full-navigation");
        let a = Url::parse("https://a.test/mount/").unwrap();
        let a1 = Url::parse("https://a.test/mount/chat/A1").unwrap();
        let b = Url::parse("https://a.test/mount/chat/B").unwrap();
        open(&mut host, a.as_str(), None);
        host.note_in_mount_navigation(Some(&a1), &b);
        assert_eq!(host.provisional_url, Some(b.clone()));
        assert!(!host.can_dispatch_steer_shortcut(Some(&b)));
        assert_eq!(host.reload_target(Some(&b)), Some(a1.clone()));
        assert!(!host.keyboard_message(true, "on", &b, None).accepted);
        assert!(host.can_dispatch_steer_shortcut(Some(&a1)));
        assert_eq!(host.reload_target(Some(&a1)), Some(a1.clone()));
        host.note_in_mount_navigation(Some(&a1), &b);
        host.handle_committed_page_load(&b, None);
        assert!(host.provisional_url.is_none());
        assert_eq!(host.document_url, Some(b.clone()));
        assert!(host.can_dispatch_steer_shortcut(Some(&b)));
        assert_eq!(host.reload_target(Some(&b)), Some(b));
        drop(host);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn ios_fragment_and_chained_provisional_routes_never_replace_live_route() {
        let (mut host, directory) = fixture("ios-fragment-chained-provisional");
        let a = Url::parse("https://a.test/mount/").unwrap();
        let a1 = Url::parse("https://a.test/mount/chat/A1").unwrap();
        let fragment = Url::parse("https://a.test/mount/chat/A1#section").unwrap();
        let b = Url::parse("https://a.test/mount/chat/B").unwrap();
        let c = Url::parse("https://a.test/mount/chat/C").unwrap();
        open(&mut host, a.as_str(), None);
        host.note_in_mount_navigation(Some(&a1), &fragment);
        assert!(host.provisional_url.is_none());
        assert!(host.can_dispatch_steer_shortcut(Some(&fragment)));
        assert_eq!(host.reload_target(Some(&fragment)), Some(fragment.clone()));
        host.note_in_mount_navigation(Some(&a1), &b);
        host.note_in_mount_navigation(Some(&b), &c);
        assert_eq!(host.reload_target(Some(&c)), Some(a1.clone()));
        host.stage_chooser_return().unwrap();
        assert!(!host.can_dispatch_steer_shortcut(Some(&a1)));
        let generation = host.generation;
        let document = host.document_generation;
        host.cancel_chooser_return(generation, document);
        host.start_reload(a1.clone()).unwrap();
        assert!(!host.can_dispatch_steer_shortcut(Some(&a1)));
        drop(host);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn ios_same_url_reload_preserves_live_spa_route() {
        let (mut host, directory) = fixture("ios-same-url-reload");
        let a = Url::parse("https://a.test/mount/").unwrap();
        let a1 = Url::parse("https://a.test/mount/chat/A1").unwrap();
        open(&mut host, a.as_str(), None);
        host.note_in_mount_navigation(Some(&a1), &a1);
        assert!(host.provisional_url.is_none());
        assert_eq!(host.document_url, Some(a1.clone()));
        assert!(host.can_dispatch_steer_shortcut(Some(&a1)));
        assert!(host.keyboard_message(true, "on", &a1, None).accepted);
        assert_eq!(host.reload_target(Some(&a1)), Some(a1.clone()));
        host.start_reload(a1.clone());
        assert_eq!(host.reload_target(Some(&a1)), Some(a1.clone()));
        host.note_in_mount_navigation(Some(&a1), &a1);
        assert!(host.provisional_url.is_none());
        let capture = host.active_capture().unwrap();
        host.cancel_reload(capture);
        assert!(host.can_dispatch_steer_shortcut(Some(&a1)));
        assert_eq!(host.reload_target(Some(&a1)), Some(a1));
        drop(host);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn ios_failed_provisional_load_settles_before_spa_navigation() {
        let (mut host, directory) = fixture("ios-failed-provisional-settle");
        let a = Url::parse("https://a.test/mount/").unwrap();
        let a1 = Url::parse("https://a.test/mount/chat/A1").unwrap();
        let b = Url::parse("https://a.test/mount/chat/B").unwrap();
        open(&mut host, a.as_str(), None);
        host.note_in_mount_navigation(Some(&a1), &b);
        assert_eq!(host.provisional_url, Some(b.clone()));
        host.reconcile_load_state(Some(true));
        assert_eq!(host.provisional_url, Some(b.clone()));
        assert!(!host.can_dispatch_steer_shortcut(Some(&b)));
        assert!(!host.keyboard_message(true, "on", &b, None).accepted);
        host.reconcile_load_state(Some(false));
        assert!(host.provisional_url.is_none());
        assert!(host.can_dispatch_steer_shortcut(Some(&b)));
        assert!(host.keyboard_message(true, "on", &b, None).accepted);
        assert_eq!(host.reload_target(Some(&b)), Some(b));
        drop(host);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn ios_reload_redirect_and_timeout_preserve_validated_target() {
        let (mut host, directory) = fixture("ios-reload-redirect-timeout");
        let a = Url::parse("https://a.test/mount/").unwrap();
        let a1 = Url::parse("https://a.test/mount/chat/A1").unwrap();
        let b = Url::parse("https://a.test/mount/chat/B").unwrap();
        open(&mut host, a.as_str(), None);
        let reload1 = host.start_reload(a1.clone()).unwrap();
        host.note_in_mount_navigation(Some(&a1), &b);
        assert_eq!(host.provisional_url, Some(b.clone()));
        let retry_target = host.reload_target(Some(&b)).unwrap();
        assert_eq!(retry_target, a1);
        let reload2 = host.start_reload(retry_target).unwrap();
        assert_eq!(host.cancel_reload(reload1), None);
        assert_eq!(host.cancel_reload(reload2), Some(false));
        host.reconcile_load_state(Some(true));
        assert!(!host.can_dispatch_steer_shortcut(Some(&b)));
        assert_eq!(host.reload_target(Some(&b)), Some(a1.clone()));
        host.reconcile_load_state(Some(false));
        assert!(host.can_dispatch_steer_shortcut(Some(&a1)));
        assert_eq!(host.reload_target(Some(&a1)), Some(a1));
        drop(host);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn stopped_reload_restores_shortcut_when_ipad_opens_another_chooser() {
        let (mut host, dir) = fixture("ipad-shortcut-reconcile");
        let url = Url::parse("https://a.test/").unwrap();
        open(&mut host, url.as_str(), None);
        assert!(host.keyboard_message(true, "on", &url, None).accepted);
        let capture = host.start_reload(url).unwrap();
        assert!(host.mark_reload_dispatched(capture));
        let update = host.reconcile_load_state(Some(false)).unwrap();
        assert!(host.can_request_chooser());
        assert!(!host.chooser_return_pending);
        assert!(update.active && host.shortcut_update_is_current(update));
        drop(host);
        std::fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn ios_settled_reload_retires_timeout_before_later_navigation() {
        let (mut host, directory) = fixture("ios-settled-reload-retires-timeout");
        let a = Url::parse("https://a.test/mount/").unwrap();
        let a1 = Url::parse("https://a.test/mount/chat/A1").unwrap();
        let login = Url::parse("https://a.test/mount/login").unwrap();
        open(&mut host, a.as_str(), None);
        assert!(host.keyboard_message(true, "on", &a1, None).accepted);
        let reload = host.start_reload(a1.clone()).unwrap();
        assert!(host.reconcile_load_state(Some(false)).is_none());
        assert!(host.reload_pending.is_some());
        assert!(!host.mark_reload_dispatched(SingleWebviewCapture {
            generation: reload.generation + 1,
            ..reload
        }));
        assert!(!host.mark_reload_dispatched(SingleWebviewCapture {
            document_generation: reload.document_generation + 1,
            ..reload
        }));
        assert!(host.reconcile_load_state(Some(false)).is_none());
        assert!(host.mark_reload_dispatched(reload));
        assert!(host.reconcile_load_state(None).is_none());
        assert!(host.reload_pending.is_some());
        assert!(host.reconcile_load_state(Some(true)).is_none());
        assert!(host.reload_pending.is_some());
        let before_retire = host.generation;
        let update = host.reconcile_load_state(Some(false)).unwrap();
        assert!(update.active);
        assert_eq!(host.generation, before_retire + 1);
        assert!(host.reload_pending.is_none());
        assert!(host.shortcut_update_is_current(update));
        host.note_in_mount_navigation(Some(&a1), &login);
        assert!(host.navigation_pending);
        assert_eq!(host.provisional_url, Some(login.clone()));
        assert!(host.reconcile_load_state(Some(true)).is_none());
        assert_eq!(host.cancel_reload(reload), None);
        drop(host);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn ios_in_flight_redirects_preserve_live_route_even_when_current_url_matches_redirect() {
        let (mut host, directory) = fixture("ios-in-flight-redirects");
        let a = Url::parse("https://a.test/mount/").unwrap();
        let a1 = Url::parse("https://a.test/mount/chat/A1").unwrap();
        let a2 = Url::parse("https://a.test/mount/chat/A2").unwrap();
        let b = Url::parse("https://a.test/mount/chat/B").unwrap();
        let c = Url::parse("https://a.test/mount/chat/C").unwrap();
        open(&mut host, a.as_str(), None);
        host.note_in_mount_navigation(Some(&a1), &b);
        for current in [&b, &c] {
            host.note_in_mount_navigation(Some(current), &c);
            assert_eq!(host.document_url, Some(a1.clone()));
            assert_eq!(host.provisional_url, Some(c.clone()));
            assert!(host.navigation_pending);
            assert!(!host.can_dispatch_steer_shortcut(Some(&c)));
            assert!(!host.keyboard_message(true, "on", &c, None).accepted);
            assert_eq!(host.reload_target(Some(&c)), Some(a1.clone()));
        }
        host.reconcile_load_state(Some(false));
        assert!(!host.navigation_pending);
        host.note_in_mount_navigation(Some(&a2), &b);
        assert_eq!(host.document_url, Some(a2.clone()));
        assert_eq!(host.reload_target(Some(&b)), Some(a2.clone()));
        host.reconcile_load_state(Some(false));
        host.note_in_mount_navigation(Some(&a1), &a1);
        assert!(host.navigation_pending);
        assert!(host.provisional_url.is_none());
        assert_eq!(host.document_url, Some(a1.clone()));
        host.note_in_mount_navigation(Some(&c), &c);
        assert_eq!(host.document_url, Some(a1.clone()));
        assert_eq!(host.provisional_url, Some(c.clone()));
        assert!(!host.can_dispatch_steer_shortcut(Some(&c)));
        assert_eq!(host.reload_target(Some(&c)), Some(a1.clone()));
        assert!(host.reconcile_load_state(None).is_none());
        assert_eq!(host.provisional_url, Some(c.clone()));
        assert!(host.navigation_pending);
        assert!(
            host.start_reload(Url::parse("https://outside.test/").unwrap())
                .is_none()
        );
        drop(host);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn ios_cancel_is_unavailable_without_hiding_the_only_server_window() {
        let (mut host, directory) = fixture("ios-cancel");
        let id = open(&mut host, "https://a.test/mount/", None);
        let generation = host.generation;
        assert!(
            !host
                .choices(ConnectionMode::SingleWebview)
                .unwrap()
                .can_cancel
        );
        assert!(
            host.cancel_chooser(generation, ConnectionMode::SingleWebview)
                .is_err()
        );
        assert_eq!(host.generation, generation);
        assert!(host.windows.contains_key(&id));
        assert!(!host.chooser_open);
        drop(host);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn ios_process_termination_resets_active_and_reload_state() {
        let (mut host, directory) = fixture("ios-process-active");
        let url = Url::parse("https://a.test/mount/chat/A1").unwrap();
        open(&mut host, url.as_str(), None);
        assert!(host.keyboard_message(true, "on", &url, None).accepted);
        host.start_reload(url.clone()).unwrap();
        let generation = host.generation;
        let document = host.document_generation;
        let recovery = host.reset_single_webview_to_launcher();
        assert!(host.windows.is_empty());
        assert!(host.attempt.is_none());
        assert!(host.chooser_open);
        assert!(!host.chooser_return_pending);
        assert!(host.committed_url.is_none());
        assert!(host.document_url.is_none());
        assert!(host.provisional_url.is_none());
        assert!(!host.navigation_pending);
        assert!(host.reload_pending.is_none());
        assert!(!host.desired_steer_shortcut);
        assert_eq!(host.generation, generation + 1);
        assert_eq!(host.document_generation, document + 1);
        assert_eq!(recovery, (host.generation, host.document_generation));
        assert!(host.termination_recovery_is_current(recovery.0, recovery.1));
        drop(host);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn ios_process_termination_resets_pending_attempt() {
        let (mut host, directory) = fixture("ios-process-pending");
        let id = host
            .begin(
                host.generation,
                Deployment::parse("https://a.test/mount/").unwrap(),
                None,
            )
            .unwrap();
        assert!(host.attempt.is_some());
        host.reset_single_webview_to_launcher();
        assert!(!host.windows.contains_key(&id));
        assert!(host.attempt.is_none());
        assert!(host.chooser_open);
        assert!(host.reload_pending.is_none());
        drop(host);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn ios_process_termination_reloads_an_already_local_launcher() {
        let (mut host, directory) = fixture("ios-process-local");
        let launcher = Url::parse("tauri://localhost/").unwrap();
        host.handle_committed_page_load(&launcher, None);
        let generation = host.generation;
        assert!(host.windows.is_empty());
        host.reset_single_webview_to_launcher();
        assert_eq!(host.generation, generation + 1);
        assert!(host.chooser_open);
        assert!(host.windows.is_empty());
        drop(host);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn ios_document_commit_fences_stale_termination_recovery() {
        let (mut host, directory) = fixture("ios-process-document-fence");
        open(&mut host, "https://a.test/mount/", None);
        let recovery = host.reset_single_webview_to_launcher();
        assert!(host.termination_recovery_is_current(recovery.0, recovery.1));
        host.commit_document();
        assert!(!host.termination_recovery_is_current(recovery.0, recovery.1));
        assert_eq!(host.generation, recovery.0);
        assert_eq!(host.document_generation, recovery.1 + 1);
        drop(host);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn ios_launcher_navigation_allows_none_current_url_after_recovery() {
        let (mut host, directory) = fixture("ios-process-launcher-none-current");
        open(&mut host, "https://a.test/mount/", None);
        host.reset_single_webview_to_launcher();
        let launcher = Url::parse("tauri://localhost/").unwrap();
        assert_eq!(
            crate::platform::single_webview_navigation(
                host.active_deployment(),
                host.chooser_return_pending,
                host.attempt.is_some(),
                &launcher,
                None,
            ),
            crate::platform::SingleWebviewNavigation::Allow
        );
        let document = host.document_generation;
        host.note_in_mount_navigation(None, &launcher);
        assert!(host.active_deployment().is_none());
        assert!(host.committed_url.is_none());
        assert_eq!(host.document_generation, document);
        drop(host);
        std::fs::remove_dir_all(directory).unwrap();
    }
}
