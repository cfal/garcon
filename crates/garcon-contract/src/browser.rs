use serde::{Deserialize, Serialize};
use url::{Host, Url};

pub const BROWSER_MAX_TABS: usize = 8;
pub const BROWSER_MAX_URL_BYTES: usize = 8 * 1024;
pub const BROWSER_MAX_TEXT_BYTES: usize = 64 * 1024;
pub const BROWSER_MAX_EXPRESSION_BYTES: usize = 64 * 1024;
pub const BROWSER_MAX_EVALUATE_RESULT_BYTES: usize = 64 * 1024;
pub const BROWSER_MAX_SNAPSHOT_CHARS: usize = 20_000;
pub const BROWSER_MAX_WAIT_MS: u32 = 30_000;
pub const BROWSER_MAX_UPLOAD_PATHS: usize = 32;
pub const BROWSER_MAX_SELECT_VALUES: usize = 64;
pub const BROWSER_MAX_POLICY_SITES: usize = 200;
pub const BROWSER_MAX_PATTERN_BYTES: usize = 256;
pub const BROWSER_MAX_TAB_DOWNLOADS: usize = 10;
const MAX_KEY_BYTES: usize = 64;
const MAX_REF_BYTES: usize = 32;
pub const BROWSER_MAX_ID_BYTES: usize = 128;
pub const BROWSER_MAX_FRAME_BASE64_BYTES: usize = 1536 * 1024;
pub const BROWSER_MAX_JPEG_BYTES: usize = BROWSER_MAX_FRAME_BASE64_BYTES / 4 * 3;
pub const BROWSER_MAX_FRAME_SEQ: u64 = (1 << 53) - 1;
const MAX_PREVIEW_HEADER_BYTES: usize = 4096;
const MAX_PATH_BYTES: usize = 4096;
const MAX_COORDINATE: f64 = 100_000.0;
pub const BROWSER_MAX_PHYSICAL_PIXELS: f64 = 3840.0 * 2160.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BrowserHolder {
    None,
    User,
    Agent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BrowserOpener {
    User,
    Agent,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BrowserViewport {
    #[serde(deserialize_with = "integral")]
    pub width: u32,
    #[serde(deserialize_with = "integral")]
    pub height: u32,
    pub device_scale_factor: f64,
}

impl BrowserViewport {
    pub const DEFAULT: BrowserViewport = BrowserViewport {
        width: 1280,
        height: 800,
        device_scale_factor: 1.0,
    };

    pub fn validate(&self) -> Result<(), BrowserContractError> {
        let valid = (200..=3840).contains(&self.width)
            && (150..=2400).contains(&self.height)
            && self.device_scale_factor.is_finite()
            && (0.5..=3.0).contains(&self.device_scale_factor)
            && self.physical_pixels() <= BROWSER_MAX_PHYSICAL_PIXELS;
        valid.then_some(()).ok_or_else(|| {
            BrowserContractError::new(
                "Viewport must be 200-3840 by 150-2400 CSS pixels at a scale of 0.5-3, and at most 3840x2160 physical pixels.",
            )
        })
    }

    pub fn physical_pixels(&self) -> f64 {
        f64::from(self.width) * f64::from(self.height) * self.device_scale_factor.powi(2)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BrowserDialogKind {
    Alert,
    Confirm,
    Prompt,
    Beforeunload,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserDialog {
    #[serde(deserialize_with = "crate::ws_protocol::wire_id")]
    pub dialog_id: String,
    pub kind: BrowserDialogKind,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_prompt: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum BrowserDownloadState {
    InProgress,
    Completed,
    Canceled,
    Denied,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserDownload {
    pub id: String,
    pub file_name: String,
    pub url: String,
    pub state: BrowserDownloadState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserTab {
    pub tab_id: String,
    pub url: String,
    pub title: String,
    pub loading: bool,
    pub can_go_back: bool,
    pub can_go_forward: bool,
    pub holder: BrowserHolder,
    pub opened_by: BrowserOpener,
    pub viewport: BrowserViewport,
    pub dialog: Option<BrowserDialog>,
    pub downloads: Vec<BrowserDownload>,
    #[serde(deserialize_with = "integral")]
    pub created_at_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserList {
    pub runtime_id: String,
    pub available: bool,
    pub unavailable_reason: Option<String>,
    #[serde(deserialize_with = "integral")]
    pub max_tabs: u32,
    pub tabs: Vec<BrowserTab>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BrowserAgentTab {
    pub tab_id: String,
    pub holder: BrowserHolder,
    pub dialog_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BrowserAgentList {
    pub runtime_id: String,
    pub available: bool,
    pub unavailable_reason: Option<String>,
    #[serde(deserialize_with = "integral")]
    pub max_tabs: u32,
    pub tabs: Vec<BrowserAgentTab>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BrowserAgentTabResponse {
    pub runtime_id: String,
    pub tab: BrowserAgentTab,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BrowserAgentAutomationResponse {
    pub runtime_id: String,
    pub tab: BrowserAgentTab,
    pub result: BrowserAutomationResult,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum BrowserActor {
    User,
    Agent { policy: BrowserAgentPolicy },
}

impl BrowserActor {
    pub fn is_agent(&self) -> bool {
        matches!(self, BrowserActor::Agent { .. })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BrowserOpenRequest {
    pub actor: BrowserActor,
    pub url: Option<String>,
    pub viewport: Option<BrowserViewport>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserTabResponse {
    pub runtime_id: String,
    pub tab: BrowserTab,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BrowserTabTarget {
    pub runtime_id: Option<String>,
    pub tab_id: String,
}

impl BrowserTabTarget {
    pub fn validate(&self) -> Result<(), BrowserContractError> {
        (is_valid_browser_id(&self.tab_id)
            && self.runtime_id.as_deref().is_none_or(is_valid_browser_id))
        .then_some(())
        .ok_or_else(|| BrowserContractError::new("A valid tabId is required."))
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BrowserCloseRequest {
    pub target: BrowserTabTarget,
    pub actor: BrowserActor,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserCloseResponse {
    pub runtime_id: String,
    pub tab_id: String,
    pub closed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
pub enum BrowserNavigation {
    Url { url: String },
    Back,
    Forward,
    Reload,
    Stop,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BrowserNavigateRequest {
    pub target: BrowserTabTarget,
    pub actor: BrowserActor,
    pub navigation: BrowserNavigation,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BrowserControlAction {
    Take,
    Release,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BrowserControlRequest {
    pub target: BrowserTabTarget,
    pub actor: BrowserActor,
    pub action: BrowserControlAction,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BrowserDialogRequest {
    #[serde(deserialize_with = "crate::ws_protocol::wire_id")]
    pub dialog_id: String,
    pub target: BrowserTabTarget,
    pub actor: BrowserActor,
    pub accept: bool,
    pub prompt_text: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BrowserWatchRequest {
    pub target: BrowserTabTarget,
    pub watching: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BrowserResizeRequest {
    pub target: BrowserTabTarget,
    pub viewport: BrowserViewport,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BrowserInputRequest {
    pub target: BrowserTabTarget,
    pub event: BrowserInputEvent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BrowserMouseAction {
    Move,
    Down,
    Up,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BrowserMouseButton {
    None,
    Left,
    Middle,
    Right,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BrowserKeyAction {
    Down,
    Up,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
pub enum BrowserInputEvent {
    #[serde(rename_all = "camelCase")]
    Mouse {
        action: BrowserMouseAction,
        x: f64,
        y: f64,
        button: BrowserMouseButton,
        #[serde(deserialize_with = "integral")]
        buttons: u8,
        #[serde(deserialize_with = "integral")]
        click_count: u8,
        #[serde(deserialize_with = "integral")]
        modifiers: u8,
    },
    #[serde(rename_all = "camelCase")]
    Wheel {
        x: f64,
        y: f64,
        delta_x: f64,
        delta_y: f64,
        #[serde(deserialize_with = "integral")]
        modifiers: u8,
    },
    #[serde(rename_all = "camelCase")]
    Key {
        action: BrowserKeyAction,
        key: String,
        code: String,
        #[serde(deserialize_with = "integral")]
        modifiers: u8,
        repeat: bool,
    },
    Text {
        text: String,
    },
}

impl BrowserInputEvent {
    pub fn validate(&self) -> Result<(), BrowserContractError> {
        let point = |x: f64, y: f64| coordinate(x) && coordinate(y);
        let valid = match self {
            BrowserInputEvent::Mouse {
                x,
                y,
                click_count,
                modifiers,
                ..
            } => point(*x, *y) && *click_count <= 3 && *modifiers <= 15,
            BrowserInputEvent::Wheel {
                x,
                y,
                delta_x,
                delta_y,
                modifiers,
            } => point(*x, *y) && point(*delta_x, *delta_y) && *modifiers <= 15,
            BrowserInputEvent::Key {
                key,
                code,
                modifiers,
                ..
            } => {
                !key.is_empty()
                    && key.len() <= MAX_KEY_BYTES
                    && code.len() <= MAX_KEY_BYTES
                    && *modifiers <= 15
            }
            BrowserInputEvent::Text { text } => {
                !text.is_empty() && text.len() <= BROWSER_MAX_TEXT_BYTES
            }
        };
        valid
            .then_some(())
            .ok_or_else(|| BrowserContractError::new("Invalid browser input event."))
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BrowserAutomationRequest {
    pub target: BrowserTabTarget,
    pub policy: BrowserAgentPolicy,
    pub action: BrowserAutomationAction,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "kebab-case", deny_unknown_fields)]
pub enum BrowserAutomationAction {
    Snapshot,
    #[serde(rename_all = "camelCase")]
    Click {
        #[serde(rename = "ref")]
        reference: String,
        button: BrowserMouseButton,
        #[serde(deserialize_with = "integral")]
        click_count: u8,
    },
    Hover {
        #[serde(rename = "ref")]
        reference: String,
    },
    Type {
        #[serde(rename = "ref")]
        reference: String,
        text: String,
        submit: bool,
    },
    Press {
        key: String,
    },
    Select {
        #[serde(rename = "ref")]
        reference: String,
        values: Vec<String>,
    },
    #[serde(rename_all = "camelCase")]
    Scroll {
        #[serde(rename = "ref")]
        reference: Option<String>,
        delta_x: f64,
        delta_y: f64,
    },
    Upload {
        #[serde(rename = "ref")]
        reference: String,
        paths: Vec<String>,
    },
    Evaluate {
        expression: String,
    },
    #[serde(rename_all = "camelCase")]
    Wait {
        text: Option<String>,
        url_includes: Option<String>,
        #[serde(deserialize_with = "integral")]
        timeout_ms: u32,
    },
    Screenshot,
}

impl BrowserAutomationAction {
    pub fn validate(&self) -> Result<(), BrowserContractError> {
        let reference = |value: &str| !value.is_empty() && value.len() <= MAX_REF_BYTES;
        let text = |value: &str| value.len() <= BROWSER_MAX_TEXT_BYTES;
        let message = match self {
            BrowserAutomationAction::Snapshot | BrowserAutomationAction::Screenshot => None,
            BrowserAutomationAction::Click {
                reference: target,
                button,
                click_count,
            } => (!reference(target)
                || *button == BrowserMouseButton::None
                || !(1..=3).contains(click_count))
            .then_some("Click needs a ref, a button and a click count of 1-3."),
            BrowserAutomationAction::Hover { reference: target } => {
                (!reference(target)).then_some("Hover needs a ref.")
            }
            BrowserAutomationAction::Type {
                reference: target,
                text: value,
                ..
            } => {
                if !reference(target) {
                    Some("Type needs a ref.")
                } else {
                    (!text(value)).then_some("Type text is longer than 64 KiB.")
                }
            }
            BrowserAutomationAction::Press { key } => (key.is_empty() || key.len() > MAX_KEY_BYTES)
                .then_some("Press needs a key such as Enter or Control+A."),
            BrowserAutomationAction::Select {
                reference: target,
                values,
            } => (!reference(target)
                || values.is_empty()
                || values.len() > BROWSER_MAX_SELECT_VALUES
                || values.iter().any(|value| value.len() > 1024))
            .then_some("Select needs a ref and 1-64 option values or labels."),
            BrowserAutomationAction::Scroll {
                reference: target,
                delta_x,
                delta_y,
            } => (target.as_deref().is_some_and(|value| !reference(value))
                || !coordinate(*delta_x)
                || !coordinate(*delta_y))
            .then_some("Scroll needs finite deltas."),
            BrowserAutomationAction::Upload {
                reference: target,
                paths,
            } => (!reference(target)
                || paths.is_empty()
                || paths.len() > BROWSER_MAX_UPLOAD_PATHS
                || paths
                    .iter()
                    .any(|path| path.is_empty() || path.len() > MAX_PATH_BYTES))
            .then_some("Upload needs a ref and 1-32 executor file paths."),
            BrowserAutomationAction::Evaluate { expression } => {
                if expression.trim().is_empty() {
                    Some("Evaluate needs an expression; the given one is empty.")
                } else {
                    (expression.len() > BROWSER_MAX_EXPRESSION_BYTES)
                        .then_some("The expression is longer than 64 KiB.")
                }
            }
            BrowserAutomationAction::Wait {
                text: wanted,
                url_includes,
                timeout_ms,
            } => (wanted.as_deref().is_none_or(str::is_empty)
                && url_includes.as_deref().is_none_or(str::is_empty)
                || wanted.as_deref().is_some_and(|value| !text(value))
                || url_includes.as_deref().is_some_and(|value| !text(value))
                || *timeout_ms == 0
                || *timeout_ms > BROWSER_MAX_WAIT_MS)
                .then_some("Wait needs text or a URL fragment and a timeout of 1-30000 ms."),
        };
        message.map_or(Ok(()), |message| Err(BrowserContractError::new(message)))
    }

    pub fn name(&self) -> &'static str {
        match self {
            BrowserAutomationAction::Snapshot => "snapshot",
            BrowserAutomationAction::Click { .. } => "click",
            BrowserAutomationAction::Hover { .. } => "hover",
            BrowserAutomationAction::Type { .. } => "type",
            BrowserAutomationAction::Press { .. } => "press",
            BrowserAutomationAction::Select { .. } => "select",
            BrowserAutomationAction::Scroll { .. } => "scroll",
            BrowserAutomationAction::Upload { .. } => "upload",
            BrowserAutomationAction::Evaluate { .. } => "evaluate",
            BrowserAutomationAction::Wait { .. } => "wait",
            BrowserAutomationAction::Screenshot => "screenshot",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum BrowserAutomationResult {
    #[serde(rename_all = "camelCase")]
    Snapshot {
        text: String,
        truncated: bool,
        #[serde(deserialize_with = "integral")]
        ref_count: u32,
    },
    Done,
    #[serde(rename_all = "camelCase")]
    Evaluated {
        value_json: Option<String>,
        truncated: bool,
    },
    #[serde(rename_all = "camelCase")]
    Screenshot {
        png_base64: String,
        #[serde(deserialize_with = "integral")]
        width: u32,
        #[serde(deserialize_with = "integral")]
        height: u32,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserAutomationResponse {
    pub runtime_id: String,
    pub tab: BrowserTab,
    pub result: BrowserAutomationResult,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum BrowserCloseReason {
    Closed,
    Crashed,
    Idle,
    BrowserExited,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserFrame {
    pub runtime_id: String,
    pub tab_id: String,
    #[serde(deserialize_with = "integral")]
    pub seq: u64,
    pub data_base64: String,
    #[serde(deserialize_with = "integral")]
    pub width: u32,
    #[serde(deserialize_with = "integral")]
    pub height: u32,
    pub viewport_width: f64,
    pub viewport_height: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "kebab-case")]
pub enum BrowserEvent {
    #[serde(rename_all = "camelCase")]
    TabUpdated { runtime_id: String, tab: BrowserTab },
    #[serde(rename_all = "camelCase")]
    TabClosed {
        runtime_id: String,
        tab_id: String,
        reason: BrowserCloseReason,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BrowserPermission {
    Allow,
    Deny,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BrowserSitePermissions {
    pub access: BrowserPermission,
    pub downloads: BrowserPermission,
    pub uploads: BrowserPermission,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BrowserSiteRule {
    pub pattern: String,
    pub access: Option<BrowserPermission>,
    pub downloads: Option<BrowserPermission>,
    pub uploads: Option<BrowserPermission>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BrowserAgentPolicy {
    pub defaults: BrowserSitePermissions,
    pub sites: Vec<BrowserSiteRule>,
}

impl Default for BrowserAgentPolicy {
    fn default() -> Self {
        BrowserAgentPolicy {
            defaults: BrowserSitePermissions {
                access: BrowserPermission::Allow,
                downloads: BrowserPermission::Allow,
                uploads: BrowserPermission::Deny,
            },
            sites: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BrowserSitePermissionKind {
    Access,
    Downloads,
    Uploads,
}

impl BrowserAgentPolicy {
    pub fn validate(&self) -> Result<(), BrowserContractError> {
        if self.sites.len() > BROWSER_MAX_POLICY_SITES {
            return Err(BrowserContractError::new(format!(
                "A browser policy has at most {BROWSER_MAX_POLICY_SITES} site rules."
            )));
        }
        let mut seen = Vec::with_capacity(self.sites.len());
        for rule in &self.sites {
            let pattern = BrowserSitePattern::parse(&rule.pattern)?;
            if seen.contains(&pattern) {
                return Err(BrowserContractError::new(format!(
                    "Duplicate site pattern: {}",
                    rule.pattern
                )));
            }
            seen.push(pattern);
        }
        Ok(())
    }

    pub fn permissions_for(&self, url: &Url) -> BrowserSitePermissions {
        let mut matches: Vec<(BrowserSitePattern, &BrowserSiteRule)> = self
            .sites
            .iter()
            .filter_map(|rule| {
                BrowserSitePattern::parse(&rule.pattern)
                    .ok()
                    .filter(|pattern| pattern.matches(url))
                    .map(|pattern| (pattern, rule))
            })
            .collect();
        matches.sort_by_key(|(pattern, _)| std::cmp::Reverse(pattern.specificity()));
        let pick = |kind: BrowserSitePermissionKind, default: BrowserPermission| {
            matches
                .iter()
                .find_map(|(_, rule)| match kind {
                    BrowserSitePermissionKind::Access => rule.access,
                    BrowserSitePermissionKind::Downloads => rule.downloads,
                    BrowserSitePermissionKind::Uploads => rule.uploads,
                })
                .unwrap_or(default)
        };
        BrowserSitePermissions {
            access: pick(BrowserSitePermissionKind::Access, self.defaults.access),
            downloads: pick(
                BrowserSitePermissionKind::Downloads,
                self.defaults.downloads,
            ),
            uploads: pick(BrowserSitePermissionKind::Uploads, self.defaults.uploads),
        }
    }

    pub fn allows(&self, url: &Url, kind: BrowserSitePermissionKind) -> bool {
        let permissions = self.permissions_for(url);
        let permission = match kind {
            BrowserSitePermissionKind::Access => permissions.access,
            BrowserSitePermissionKind::Downloads => permissions.downloads,
            BrowserSitePermissionKind::Uploads => permissions.uploads,
        };
        permission == BrowserPermission::Allow
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrowserSitePattern {
    scheme: Option<String>,
    host: String,
    wildcard: bool,
    port: Option<u16>,
}

impl BrowserSitePattern {
    pub fn parse(raw: &str) -> Result<BrowserSitePattern, BrowserContractError> {
        let invalid = || {
            BrowserContractError::new(format!(
                "Invalid site pattern \"{raw}\". Use a host such as example.com or *.example.com, optionally with http:// or https:// and a port."
            ))
        };
        let text = raw.trim().to_ascii_lowercase();
        if text.is_empty() || text.len() > BROWSER_MAX_PATTERN_BYTES {
            return Err(invalid());
        }
        let (scheme, rest) = match text.split_once("://") {
            Some((scheme @ ("http" | "https"), rest)) => (Some(scheme.to_owned()), rest),
            Some(_) => return Err(invalid()),
            None => (None, text.as_str()),
        };
        let (wildcard, rest) = rest
            .strip_prefix("*.")
            .map_or((false, rest), |rest| (true, rest));
        if rest.contains(['/', '\\', '?', '#', '@', '*']) {
            return Err(invalid());
        }
        if rest.ends_with(':') {
            return Err(invalid());
        }
        let probe = Url::parse(&format!("http://{rest}")).map_err(|_| invalid())?;
        if probe.path() != "/" {
            return Err(invalid());
        }
        let host = match probe.host() {
            Some(Host::Domain(domain)) if valid_domain(domain) => canonical_host(domain).to_owned(),
            Some(Host::Ipv4(address)) if !wildcard => address.to_string(),
            Some(Host::Ipv6(address)) if !wildcard => format!("[{address}]"),
            _ => return Err(invalid()),
        };
        let has_port = match rest.strip_prefix('[') {
            Some(bracketed) => bracketed
                .split_once(']')
                .is_some_and(|(_, after)| after.starts_with(':')),
            None => rest.contains(':'),
        };
        let port = has_port.then(|| probe.port_or_known_default()).flatten();
        Ok(BrowserSitePattern {
            scheme,
            host,
            wildcard,
            port,
        })
    }

    pub fn matches(&self, url: &Url) -> bool {
        let scheme = url.scheme();
        if !matches!(scheme, "http" | "https")
            || self
                .scheme
                .as_deref()
                .is_some_and(|wanted| wanted != scheme)
        {
            return false;
        }
        if let Some(port) = self.port
            && url.port_or_known_default() != Some(port)
        {
            return false;
        }
        let Some(host) = url.host_str().map(canonical_host) else {
            return false;
        };
        if self.wildcard {
            host.len() > self.host.len() + 1
                && host.ends_with(&self.host)
                && host[..host.len() - self.host.len()].ends_with('.')
        } else {
            host == self.host
        }
    }

    fn specificity(&self) -> (bool, usize, bool, bool) {
        (
            !self.wildcard,
            self.host.split('.').count(),
            self.scheme.is_some(),
            self.port.is_some(),
        )
    }
}

fn canonical_host(host: &str) -> &str {
    host.strip_suffix('.').unwrap_or(host)
}

fn valid_domain(domain: &str) -> bool {
    let domain = canonical_host(domain);
    !domain.is_empty() && domain.split('.').all(|label| !label.is_empty())
}

pub fn normalize_browser_url(input: &str) -> Result<String, BrowserContractError> {
    let text = input.trim();
    let unsupported =
        || BrowserContractError::new("Only http, https and about:blank URLs can be opened.");
    if text.is_empty() {
        return Err(BrowserContractError::new("A URL is required."));
    }
    if text.len() > BROWSER_MAX_URL_BYTES {
        return Err(BrowserContractError::new("The URL is longer than 8 KiB."));
    }
    if text.eq_ignore_ascii_case("about:blank") {
        return Ok("about:blank".to_owned());
    }
    let candidate = match text.split_once("://") {
        Some((scheme, _)) if scheme.eq_ignore_ascii_case("http") => text.to_owned(),
        Some((scheme, _)) if scheme.eq_ignore_ascii_case("https") => text.to_owned(),
        Some(_) => return Err(unsupported()),
        None if has_non_port_scheme(text) => return Err(unsupported()),
        None => format!("{}://{text}", default_scheme(text)),
    };
    let url = Url::parse(&candidate)
        .map_err(|_| BrowserContractError::new(format!("Invalid URL: {text}")))?;
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none_or(str::is_empty) {
        return Err(unsupported());
    }
    Ok(url.to_string())
}

pub fn is_browsable_url(url: &str) -> bool {
    url == "about:blank"
        || Url::parse(url).is_ok_and(|url| matches!(url.scheme(), "http" | "https"))
}

fn has_non_port_scheme(text: &str) -> bool {
    let Some((scheme, rest)) = text.split_once(':') else {
        return false;
    };
    let port_follows = rest
        .chars()
        .take_while(|c| !matches!(c, '/' | '?' | '#'))
        .all(|c| c.is_ascii_digit())
        && rest.chars().next().is_some_and(|c| c.is_ascii_digit());
    let scheme_like = scheme
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic())
        && scheme
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'));
    scheme_like && !port_follows && !scheme.starts_with('[')
}

fn default_scheme(text: &str) -> &'static str {
    let authority = text.split(['/', '?', '#']).next().unwrap_or_default();
    let host = if authority.starts_with('[') {
        authority
            .split_once(']')
            .map_or(authority, |(host, _)| host)
    } else {
        authority.split(':').next().unwrap_or_default()
    };
    let host = host.trim_start_matches('[').to_ascii_lowercase();
    let loopback = host == "localhost" || host.ends_with(".localhost");
    let ip = host.parse::<std::net::IpAddr>().is_ok();
    let has_port =
        !authority.starts_with('[') && authority.contains(':') || authority.contains("]:");
    if loopback || ip || has_port {
        "http"
    } else {
        "https"
    }
}

fn coordinate(value: f64) -> bool {
    value.is_finite() && value.abs() <= MAX_COORDINATE
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BrowserOpenHttpRequest {
    pub executor_id: String,
    pub url: Option<String>,
    pub viewport: Option<BrowserViewport>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserHttpTarget {
    pub executor_id: String,
    pub runtime_id: Option<String>,
    pub tab_id: String,
}

impl BrowserHttpTarget {
    pub fn tab(&self) -> BrowserTabTarget {
        BrowserTabTarget {
            runtime_id: self.runtime_id.clone(),
            tab_id: self.tab_id.clone(),
        }
    }
}

pub type BrowserCloseHttpRequest = BrowserHttpTarget;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BrowserNavigateHttpRequest {
    pub executor_id: String,
    pub runtime_id: Option<String>,
    pub tab_id: String,
    pub navigation: BrowserNavigation,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BrowserControlHttpRequest {
    pub executor_id: String,
    pub runtime_id: Option<String>,
    pub tab_id: String,
    pub action: BrowserControlAction,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BrowserDialogHttpRequest {
    #[serde(deserialize_with = "crate::ws_protocol::wire_id")]
    pub dialog_id: String,
    pub executor_id: String,
    pub runtime_id: Option<String>,
    pub tab_id: String,
    pub accept: bool,
    pub prompt_text: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserAutomateHttpRequest {
    pub executor_id: String,
    pub runtime_id: Option<String>,
    pub tab_id: String,
    #[serde(flatten)]
    pub action: BrowserAutomationAction,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BrowserPolicyDocument {
    pub policy: BrowserAgentPolicy,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case", deny_unknown_fields)]
pub enum BrowserStreamClientMessage {
    #[serde(rename_all = "camelCase")]
    BrowserWatch {
        #[serde(deserialize_with = "crate::ws_protocol::wire_id")]
        watch_id: String,
        executor_id: String,
        runtime_id: Option<String>,
        tab_id: String,
    },
    #[serde(rename_all = "camelCase")]
    BrowserUnwatch {
        executor_id: String,
        tab_id: String,
        #[serde(deserialize_with = "crate::ws_protocol::wire_id")]
        watch_id: String,
    },
    #[serde(rename_all = "camelCase")]
    BrowserInput {
        executor_id: String,
        runtime_id: Option<String>,
        tab_id: String,
        event: BrowserInputEvent,
    },
    #[serde(rename_all = "camelCase")]
    BrowserResize {
        #[serde(deserialize_with = "crate::ws_protocol::wire_id")]
        resize_id: String,
        executor_id: String,
        runtime_id: Option<String>,
        tab_id: String,
        viewport: BrowserViewport,
    },
}

pub const BROWSER_STREAM_CLIENT_MESSAGE_TYPES: &[&str] = &[
    "browser-watch",
    "browser-unwatch",
    "browser-input",
    "browser-resize",
];

pub fn is_browser_stream_client_message_type(value: &serde_json::Value) -> bool {
    value
        .as_str()
        .is_some_and(|kind| BROWSER_STREAM_CLIENT_MESSAGE_TYPES.contains(&kind))
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case", deny_unknown_fields)]
pub enum BrowserStreamServerMessage {
    #[serde(rename_all = "camelCase")]
    BrowserTabUpdated {
        executor_id: String,
        runtime_id: String,
        tab: BrowserTab,
    },
    #[serde(rename_all = "camelCase")]
    BrowserTabClosed {
        executor_id: String,
        runtime_id: String,
        tab_id: String,
        reason: BrowserCloseReason,
    },
    #[serde(rename_all = "camelCase")]
    BrowserResizeResult {
        executor_id: String,
        runtime_id: Option<String>,
        tab_id: String,
        #[serde(deserialize_with = "crate::ws_protocol::wire_id")]
        resize_id: String,
        ok: bool,
        code: Option<String>,
        message: Option<String>,
        retryable: bool,
    },
    #[serde(rename_all = "camelCase")]
    BrowserRuntimeChanged { executor_id: String },
    #[serde(rename_all = "camelCase")]
    BrowserError {
        executor_id: Option<String>,
        tab_id: Option<String>,
        code: String,
        message: String,
    },
}

pub fn is_valid_browser_id(value: &str) -> bool {
    (1..=BROWSER_MAX_ID_BYTES).contains(&value.len())
}

pub fn is_valid_dialog_id(value: &str) -> bool {
    is_valid_browser_id(value) && !value.trim().is_empty()
}

pub fn is_valid_frame_base64(value: &str) -> bool {
    if value.is_empty()
        || value.len() > BROWSER_MAX_FRAME_BASE64_BYTES
        || !value.len().is_multiple_of(4)
    {
        return false;
    }
    let body = value.trim_end_matches('=');
    let padding = value.len() - body.len();
    let tail = body.as_bytes().last().copied().unwrap_or_default();
    let valid_tail = match padding {
        0 => true,
        1 => b"AEIMQUYcgkosw048".contains(&tail),
        2 => b"AQgw".contains(&tail),
        _ => false,
    };
    valid_tail
        && body
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'/'))
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case", deny_unknown_fields)]
pub enum BrowserPreviewClientMessage {
    #[serde(rename_all = "camelCase")]
    BrowserFrameAck {
        #[serde(deserialize_with = "crate::ws_protocol::wire_id")]
        executor_id: String,
        #[serde(deserialize_with = "crate::ws_protocol::wire_id")]
        runtime_id: String,
        #[serde(deserialize_with = "crate::ws_protocol::wire_id")]
        tab_id: String,
        #[serde(deserialize_with = "crate::ws_protocol::wire_id")]
        watch_id: String,
        #[serde(deserialize_with = "frame_seq")]
        seq: u64,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case", deny_unknown_fields)]
pub enum BrowserPreviewHeader {
    #[serde(rename_all = "camelCase")]
    BrowserFrame {
        #[serde(deserialize_with = "crate::ws_protocol::wire_id")]
        executor_id: String,
        #[serde(deserialize_with = "crate::ws_protocol::wire_id")]
        runtime_id: String,
        #[serde(deserialize_with = "crate::ws_protocol::wire_id")]
        tab_id: String,
        #[serde(deserialize_with = "crate::ws_protocol::wire_id")]
        watch_id: String,
        #[serde(deserialize_with = "frame_seq")]
        seq: u64,
        #[serde(deserialize_with = "integral")]
        width: u32,
        #[serde(deserialize_with = "integral")]
        height: u32,
        viewport_width: f64,
        viewport_height: f64,
    },
}

fn frame_seq<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<u64, D::Error> {
    let seq = integral(deserializer)?;
    if seq > BROWSER_MAX_FRAME_SEQ {
        return Err(serde::de::Error::custom("invalid frame sequence"));
    }
    Ok(seq)
}

impl BrowserPreviewHeader {
    fn valid(&self) -> bool {
        let Self::BrowserFrame {
            executor_id,
            runtime_id,
            tab_id,
            watch_id,
            seq,
            viewport_width,
            viewport_height,
            ..
        } = self;
        [executor_id, runtime_id, tab_id, watch_id]
            .into_iter()
            .all(|id| is_valid_browser_id(id))
            && *seq <= BROWSER_MAX_FRAME_SEQ
            && [*viewport_width, *viewport_height]
                .into_iter()
                .all(|v| v.is_finite() && v >= 0.)
    }
    pub fn encode(&self, jpeg: &[u8]) -> Option<Vec<u8>> {
        if !self.valid() || !(1..=BROWSER_MAX_JPEG_BYTES).contains(&jpeg.len()) {
            return None;
        }
        let header = serde_json::to_vec(self).ok()?;
        if !(1..=MAX_PREVIEW_HEADER_BYTES).contains(&header.len()) {
            return None;
        }
        let mut message = Vec::with_capacity(4 + header.len() + jpeg.len());
        message.extend_from_slice(&u32::try_from(header.len()).ok()?.to_be_bytes());
        message.extend_from_slice(&header);
        message.extend_from_slice(jpeg);
        Some(message)
    }
    pub fn decode(message: &[u8]) -> Option<(Self, &[u8])> {
        let (prefix, body) = message.split_first_chunk::<4>()?;
        let size = usize::try_from(u32::from_be_bytes(*prefix)).ok()?;
        if !(1..=MAX_PREVIEW_HEADER_BYTES).contains(&size) {
            return None;
        }
        let (header, jpeg) = body.split_at_checked(size)?;
        if !(1..=BROWSER_MAX_JPEG_BYTES).contains(&jpeg.len()) {
            return None;
        }
        let parsed: Self = garcon_js::json::from_slice(header).ok()?;
        parsed.valid().then_some((parsed, jpeg))
    }
}

fn integral<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: TryFrom<u64>,
{
    struct Integral;

    impl serde::de::Visitor<'_> for Integral {
        type Value = u64;

        fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter.write_str("a non-negative integer")
        }

        fn visit_u64<E: serde::de::Error>(self, value: u64) -> Result<u64, E> {
            Ok(value)
        }

        fn visit_i64<E: serde::de::Error>(self, value: i64) -> Result<u64, E> {
            u64::try_from(value).map_err(|_| E::custom("expected a non-negative integer"))
        }

        fn visit_f64<E: serde::de::Error>(self, value: f64) -> Result<u64, E> {
            if value.fract() == 0.0 && (0.0..=9_007_199_254_740_992.0).contains(&value) {
                Ok(value as u64)
            } else {
                Err(E::custom("expected a non-negative integer"))
            }
        }
    }

    let value = deserializer.deserialize_any(Integral)?;
    T::try_from(value).map_err(|_| serde::de::Error::custom("integer out of range"))
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct BrowserContractError {
    pub message: String,
}

impl BrowserContractError {
    pub fn new(message: impl Into<String>) -> BrowserContractError {
        BrowserContractError {
            message: message.into(),
        }
    }
}

#[cfg(test)]
mod tests;
