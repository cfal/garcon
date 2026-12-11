use std::rc::Rc;
use std::time::Duration;

use garcon_base::domain_error::DomainError;
use garcon_contract::browser::{
    BROWSER_MAX_EVALUATE_RESULT_BYTES, BrowserActor, BrowserAutomationAction,
    BrowserAutomationResult, BrowserMouseButton, BrowserSitePermissionKind,
};
use serde_json::{Value, json};
use tokio::time::Instant;

use super::cdp::CdpConnection;
use super::errors;
use super::keys;
use super::runtime::{BrowserRuntime, check_agent_access, denies, wait_for_load};
use super::snapshot::{self, FrameTree};
use super::tab::{RefTarget, Tab};

const MAX_SNAPSHOT_FRAMES: usize = 20;
const EVALUATE_TIMEOUT: Duration = Duration::from_secs(10);
const WAIT_POLL: Duration = Duration::from_millis(250);
const SETTLE_DELAY: Duration = Duration::from_millis(150);
const SCROLL_POLL: Duration = Duration::from_millis(50);
const SCROLL_START_LIMIT: Duration = Duration::from_millis(500);
const SCROLL_SETTLE_LIMIT: Duration = Duration::from_secs(2);
const SCREENSHOT_MAX_BASE64_BYTES: usize = 6 * 1024 * 1024;
const SCREENSHOT_SCALES: [f64; 5] = [1.0, 0.75, 0.5, 0.35, 0.25];

const PREPARE_TEXT_FUNCTION: &str = "function (text) {
  let element = this;
  const root = element.getRootNode && element.getRootNode();
  if (!(element instanceof HTMLInputElement) && root instanceof ShadowRoot && root.host instanceof HTMLInputElement) {
    element = root.host;
  }
  const valueTypes = ['date', 'time', 'datetime-local', 'month', 'week', 'color', 'range'];
  if (element instanceof HTMLInputElement && valueTypes.includes(element.type)) {
    element.value = text;
    element.dispatchEvent(new Event('input', { bubbles: true }));
    element.dispatchEvent(new Event('change', { bubbles: true }));
    return element.value === text || text === '' ? 'set' : 'rejected';
  }
  if (element instanceof HTMLInputElement || element instanceof HTMLTextAreaElement) {
    element.focus();
    try { element.select(); return 'insert'; } catch (_) {}
    element.value = '';
    element.dispatchEvent(new Event('input', { bubbles: true }));
    return 'insert';
  }
  if (element.isContentEditable) {
    const range = document.createRange();
    range.selectNodeContents(element);
    const selection = window.getSelection();
    selection.removeAllRanges();
    selection.addRange(range);
    return 'insert';
  }
  return 'not-text';
}";

const SELECT_OPTIONS_FUNCTION: &str = "function (values) {
  if (!(this instanceof HTMLSelectElement)) return -1;
  const wanted = new Set(values);
  if (!this.multiple && wanted.size > 1) return -2;
  let matched = 0;
  for (const option of this.options) {
    const hit = wanted.has(option.value) || wanted.has(option.label)
      || wanted.has(option.textContent.trim());
    if (hit) matched += 1;
    option.selected = hit && (this.multiple || matched === 1);
  }
  if (matched > 0) {
    this.dispatchEvent(new Event('input', { bubbles: true }));
    this.dispatchEvent(new Event('change', { bubbles: true }));
  }
  return matched;
}";

struct Page<'a> {
    runtime: &'a BrowserRuntime,
    connection: Rc<CdpConnection>,
    tab: &'a Rc<Tab>,
    actor: &'a BrowserActor,
    epoch: u64,
}

impl Page<'_> {
    fn fence(&self) -> Result<(), DomainError> {
        self.tab.agent_may_continue(self.epoch)
    }

    async fn call(&self, method: &str, params: Value) -> Result<Value, DomainError> {
        self.fence()?;
        self.connection
            .call(Some(&self.tab.session_id), method, params)
            .await
            .map_err(errors::from_cdp)
    }

    fn target(&self, reference: &str) -> Result<RefTarget, DomainError> {
        let target = self
            .tab
            .refs
            .borrow()
            .get(reference)
            .cloned()
            .ok_or_else(|| errors::stale_ref(reference))?;
        check_agent_access(self.actor, &target.frame_url)?;
        Ok(target)
    }

    async fn object_id(&self, target: &RefTarget, reference: &str) -> Result<String, DomainError> {
        let resolved = self
            .call(
                "DOM.resolveNode",
                json!({"backendNodeId": target.backend_node_id}),
            )
            .await
            .map_err(|_| errors::stale_ref(reference))?;
        resolved["object"]["objectId"]
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| errors::stale_ref(reference))
    }

    async fn call_on(
        &self,
        reference: &str,
        function: &str,
        arguments: Value,
    ) -> Result<Value, DomainError> {
        let target = self.target(reference)?;
        let object_id = self.object_id(&target, reference).await?;
        let result = self
            .call(
                "Runtime.callFunctionOn",
                json!({
                    "objectId": object_id,
                    "functionDeclaration": function,
                    "arguments": arguments,
                    "returnByValue": true,
                }),
            )
            .await;
        let _ = self
            .connection
            .call(
                Some(&self.tab.session_id),
                "Runtime.releaseObject",
                json!({"objectId": object_id}),
            )
            .await;
        let result = result?;
        if let Some(exception) = result.get("exceptionDetails") {
            return Err(errors::action_failed(exception_text(exception)));
        }
        Ok(result["result"]["value"].clone())
    }

    async fn point(&self, reference: &str) -> Result<(f64, f64), DomainError> {
        let target = self.target(reference)?;
        let backend = target.backend_node_id;
        let not_visible = || {
            errors::action_failed(format!(
                "Element {reference} is not visible. Scroll it into view or take a new snapshot."
            ))
        };
        let _ = self
            .call(
                "DOM.scrollIntoViewIfNeeded",
                json!({"backendNodeId": backend}),
            )
            .await;
        let quads = self
            .call("DOM.getContentQuads", json!({"backendNodeId": backend}))
            .await
            .map_err(|error| match error.code.as_str() {
                "BROWSER_USER_IN_CONTROL" | "BROWSER_TAB_NOT_FOUND" => error,
                _ => not_visible(),
            })?;
        quads["quads"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|quad| {
                let points: Vec<f64> = quad.as_array()?.iter().filter_map(Value::as_f64).collect();
                (points.len() == 8).then_some(points)
            })
            .find(|points| quad_area(points) > 1.0)
            .map(|points| {
                (
                    (points[0] + points[2] + points[4] + points[6]) / 4.0,
                    (points[1] + points[3] + points[5] + points[7]) / 4.0,
                )
            })
            .ok_or_else(not_visible)
    }

    async fn mouse(&self, kind: &str, point: (f64, f64), extra: Value) -> Result<(), DomainError> {
        let mut params = json!({"type": kind, "x": point.0, "y": point.1});
        if let (Some(params), Some(extra)) = (params.as_object_mut(), extra.as_object()) {
            params.extend(extra.clone());
        }
        self.call("Input.dispatchMouseEvent", params)
            .await
            .map(drop)
    }

    async fn press(&self, chord: &keys::KeyChord) -> Result<(), DomainError> {
        self.call(
            "Input.dispatchKeyEvent",
            keys::key_down_params(&chord.key, &chord.code, chord.modifiers, false),
        )
        .await?;
        self.call(
            "Input.dispatchKeyEvent",
            keys::key_up_params(&chord.key, &chord.code, chord.modifiers),
        )
        .await
        .map(drop)
    }

    async fn scroll_offsets(&self, point: (f64, f64)) -> Result<Value, DomainError> {
        let (x, y) = point;
        let offsets = self
            .call(
                "Runtime.evaluate",
                json!({
                    "expression": format!(
                        "(() => {{ const offsets = [scrollX, scrollY]; for (let node = document.elementFromPoint({x}, {y}); node; node = node.parentElement) offsets.push(node.scrollLeft, node.scrollTop); return offsets; }})()"
                    ),
                    "returnByValue": true,
                }),
            )
            .await?;
        Ok(offsets["result"]["value"].clone())
    }

    async fn settle_scroll(&self, point: (f64, f64), before: Value) -> Result<(), DomainError> {
        let started = Instant::now();
        let mut previous = before;
        let mut moved = false;
        while started.elapsed() < SCROLL_SETTLE_LIMIT {
            tokio::time::sleep(SCROLL_POLL).await;
            let current = self.scroll_offsets(point).await?;
            if current != previous {
                moved = true;
                previous = current;
            } else if moved || started.elapsed() >= SCROLL_START_LIMIT {
                break;
            }
        }
        Ok(())
    }

    async fn settle(&self) -> Result<(), DomainError> {
        tokio::time::sleep(SETTLE_DELAY).await;
        wait_for_load(self.tab).await;
        self.fence()?;
        check_agent_access(self.actor, &self.runtime.current_url(self.tab).await?)
    }

    async fn evaluate(&self, expression: &str) -> Result<Value, DomainError> {
        self.fence()?;
        let result = self
            .connection
            .call_with_timeout(
                Some(&self.tab.session_id),
                "Runtime.evaluate",
                json!({
                    "expression": expression,
                    "returnByValue": true,
                    "awaitPromise": true,
                    "userGesture": true,
                }),
                EVALUATE_TIMEOUT,
            )
            .await
            .map_err(errors::from_cdp)?;
        if let Some(exception) = result.get("exceptionDetails") {
            return Err(errors::action_failed(format!(
                "Evaluation threw: {}",
                exception_text(exception)
            )));
        }
        Ok(result["result"].clone())
    }
}

pub(super) fn preflight(
    tab: &Tab,
    actor: &BrowserActor,
    action: &BrowserAutomationAction,
) -> Result<(), DomainError> {
    let reference = match action {
        BrowserAutomationAction::Click { reference, .. }
        | BrowserAutomationAction::Hover { reference }
        | BrowserAutomationAction::Type { reference, .. }
        | BrowserAutomationAction::Select { reference, .. }
        | BrowserAutomationAction::Upload { reference, .. } => Some(reference),
        BrowserAutomationAction::Scroll { reference, .. } => reference.as_ref(),
        BrowserAutomationAction::Press { key } => {
            keys::parse_chord(key).ok_or_else(|| unknown_key(key))?;
            None
        }
        _ => None,
    };
    let Some(reference) = reference else {
        return Ok(());
    };
    let target = tab
        .refs
        .borrow()
        .get(reference)
        .cloned()
        .ok_or_else(|| errors::stale_ref(reference))?;
    check_agent_access(actor, &target.frame_url)?;
    if let (BrowserAutomationAction::Upload { .. }, BrowserActor::Agent { policy }) =
        (action, actor)
        && denies(
            policy,
            &target.frame_url,
            BrowserSitePermissionKind::Uploads,
        )
    {
        return Err(errors::site_denied("uploads", &target.frame_url));
    }
    Ok(())
}

pub(super) async fn run(
    runtime: &BrowserRuntime,
    tab: &Rc<Tab>,
    actor: &BrowserActor,
    action: &BrowserAutomationAction,
    epoch: u64,
) -> Result<BrowserAutomationResult, DomainError> {
    let page = Page {
        runtime,
        connection: runtime.connection(tab)?,
        tab,
        actor,
        epoch,
    };
    match action {
        BrowserAutomationAction::Snapshot => snapshot(&page).await,
        BrowserAutomationAction::Click {
            reference,
            button,
            click_count,
        } => {
            let point = page.point(reference).await?;
            page.mouse("mouseMoved", point, json!({})).await?;
            for count in 1..=*click_count {
                let extra =
                    json!({"button": button_name(*button), "clickCount": count, "buttons": 1});
                page.mouse("mousePressed", point, extra.clone()).await?;
                page.mouse("mouseReleased", point, extra).await?;
            }
            page.settle().await?;
            Ok(BrowserAutomationResult::Done)
        }
        BrowserAutomationAction::Hover { reference } => {
            let point = page.point(reference).await?;
            page.mouse("mouseMoved", point, json!({})).await?;
            Ok(BrowserAutomationResult::Done)
        }
        BrowserAutomationAction::Type {
            reference,
            text,
            submit,
        } => {
            let target = page.target(reference)?;
            let _ = page
                .call(
                    "DOM.focus",
                    json!({"backendNodeId": target.backend_node_id}),
                )
                .await;
            let prepared = page
                .call_on(reference, PREPARE_TEXT_FUNCTION, json!([{"value": text}]))
                .await?;
            match prepared.as_str() {
                Some("insert") => {
                    if !text.is_empty() {
                        page.call("Input.insertText", json!({"text": text})).await?;
                    }
                }
                Some("set") => {}
                Some("rejected") => {
                    return Err(errors::action_failed(format!(
                        "Element {reference} did not accept the value {text:?}. Date and time fields take their HTML format, such as 2026-12-31 or 19:30."
                    )));
                }
                _ => {
                    return Err(errors::action_failed(format!(
                        "Element {reference} is not a text field."
                    )));
                }
            }
            if *submit {
                let enter =
                    keys::parse_chord("Enter").ok_or_else(|| errors::action_failed("Enter"))?;
                page.press(&enter).await?;
                page.settle().await?;
            }
            Ok(BrowserAutomationResult::Done)
        }
        BrowserAutomationAction::Press { key } => {
            let chord = keys::parse_chord(key).ok_or_else(|| unknown_key(key))?;
            page.press(&chord).await?;
            page.settle().await?;
            Ok(BrowserAutomationResult::Done)
        }
        BrowserAutomationAction::Select { reference, values } => {
            let matched = page
                .call_on(
                    reference,
                    SELECT_OPTIONS_FUNCTION,
                    json!([{"value": values}]),
                )
                .await?;
            match matched.as_i64() {
                Some(-1) => Err(errors::action_failed(format!(
                    "Element {reference} is not a select element."
                ))),
                Some(-2) => Err(DomainError::new_validation(format!(
                    "Element {reference} allows one choice; give a single value or label."
                ))),
                Some(0) | None => Err(errors::action_failed(format!(
                    "No option of {reference} matches the given values or labels."
                ))),
                Some(_) => Ok(BrowserAutomationResult::Done),
            }
        }
        BrowserAutomationAction::Scroll {
            reference,
            delta_x,
            delta_y,
        } => {
            let point = match reference {
                Some(reference) => page.point(reference).await?,
                None => {
                    let viewport = tab.snapshot().viewport;
                    (
                        f64::from(viewport.width) / 2.0,
                        f64::from(viewport.height) / 2.0,
                    )
                }
            };
            let before = page.scroll_offsets(point).await?;
            page.mouse(
                "mouseWheel",
                point,
                json!({"deltaX": delta_x, "deltaY": delta_y}),
            )
            .await?;
            page.settle_scroll(point, before).await?;
            Ok(BrowserAutomationResult::Done)
        }
        BrowserAutomationAction::Upload { reference, paths } => {
            upload(&page, reference, paths).await
        }
        BrowserAutomationAction::Evaluate { expression } => {
            let result = page.evaluate(expression).await?;
            let value = match result.get("value") {
                Some(value) => Some(
                    serde_json::to_string(value)
                        .map_err(|error| errors::action_failed(error.to_string()))?,
                ),
                None if result["type"] == "undefined" => None,
                None => Some(format!(
                    "{:?}",
                    result["description"]
                        .as_str()
                        .or_else(|| result["type"].as_str())
                        .unwrap_or_default()
                )),
            };
            let (value_json, truncated) = match value {
                Some(value) => {
                    let (value, truncated) =
                        truncate_bytes(value, BROWSER_MAX_EVALUATE_RESULT_BYTES);
                    (Some(value), truncated)
                }
                None => (None, false),
            };
            Ok(BrowserAutomationResult::Evaluated {
                value_json,
                truncated,
            })
        }
        BrowserAutomationAction::Wait {
            text,
            url_includes,
            timeout_ms,
        } => {
            wait(&page, text.as_deref(), url_includes.as_deref(), *timeout_ms).await?;
            Ok(BrowserAutomationResult::Done)
        }
        BrowserAutomationAction::Screenshot => screenshot(&page).await,
    }
}

async fn snapshot(page: &Page<'_>) -> Result<BrowserAutomationResult, DomainError> {
    let tree = page.call("Page.getFrameTree", json!({})).await?;
    let main_url = page.runtime.current_url(page.tab).await?;
    check_agent_access(page.actor, &main_url)?;
    let mut frames: Vec<(Option<String>, Option<String>, String, bool)> = Vec::new();
    let mut queue = vec![(&tree["frameTree"], true)];
    while let Some((node, main)) = queue.pop() {
        if frames.len() >= MAX_SNAPSHOT_FRAMES {
            break;
        }
        let frame = &node["frame"];
        if main {
            frames.push((None, None, main_url.clone(), false));
        } else {
            let url = frame["url"].as_str().unwrap_or("about:blank").to_owned();
            let denied = check_agent_access(page.actor, &url).is_err();
            let label = if denied {
                format!("{url} (not shown: the site policy denies agent access)")
            } else {
                url.clone()
            };
            frames.push((
                Some(label),
                frame["id"].as_str().map(str::to_owned),
                url,
                denied,
            ));
        }
        for child in node["childFrames"].as_array().into_iter().flatten().rev() {
            queue.push((child, false));
        }
    }
    let mut trees = Vec::with_capacity(frames.len());
    for (label, frame_id, _, denied) in &frames {
        let nodes = match (frame_id, denied) {
            (_, true) => Vec::new(),
            (None, false) => {
                let result = page.call("Accessibility.getFullAXTree", json!({})).await?;
                result["nodes"].as_array().cloned().unwrap_or_default()
            }
            (Some(id), false) => page
                .call("Accessibility.getFullAXTree", json!({"frameId": id}))
                .await
                .ok()
                .and_then(|result| result["nodes"].as_array().cloned())
                .unwrap_or_default(),
        };
        trees.push(FrameTree {
            label: label.clone(),
            nodes,
        });
    }
    page.fence()?;
    let rendered = snapshot::render(&trees);
    let mut refs = page.tab.refs.borrow_mut();
    refs.clear();
    for (reference, backend_node_id, frame_index) in &rendered.refs {
        let (_, frame_id, frame_url, _) = &frames[*frame_index];
        refs.insert(
            reference.clone(),
            RefTarget {
                backend_node_id: *backend_node_id,
                frame_id: frame_id.clone(),
                frame_url: frame_url.clone(),
            },
        );
    }
    Ok(BrowserAutomationResult::Snapshot {
        text: rendered.text,
        truncated: rendered.truncated,
        ref_count: u32::try_from(rendered.refs.len()).unwrap_or(u32::MAX),
    })
}

async fn upload(
    page: &Page<'_>,
    reference: &str,
    paths: &[String],
) -> Result<BrowserAutomationResult, DomainError> {
    let target = page.target(reference)?;
    if let BrowserActor::Agent { policy } = page.actor
        && denies(
            policy,
            &target.frame_url,
            BrowserSitePermissionKind::Uploads,
        )
    {
        return Err(errors::site_denied("uploads", &target.frame_url));
    }
    for path in paths {
        upload_file_problem(path)
            .await
            .map_or(Ok(()), |problem| Err(errors::action_failed(problem)))?;
    }
    page.call(
        "DOM.setFileInputFiles",
        json!({"files": paths, "backendNodeId": target.backend_node_id}),
    )
    .await
    .map_err(|error| match error.code.as_str() {
        "BROWSER_USER_IN_CONTROL" | "BROWSER_TAB_NOT_FOUND" => error,
        _ => errors::action_failed(format!("Element {reference} is not a file input.")),
    })?;
    Ok(BrowserAutomationResult::Done)
}

async fn wait(
    page: &Page<'_>,
    text: Option<&str>,
    url_includes: Option<&str>,
    timeout_ms: u32,
) -> Result<(), DomainError> {
    let text = text.filter(|text| !text.is_empty());
    let url_includes = url_includes.filter(|fragment| !fragment.is_empty());
    let deadline = Instant::now() + Duration::from_millis(u64::from(timeout_ms));
    let probe = text.map(|text| {
        let literal = serde_json::to_string(text).unwrap_or_default();
        format!("(() => {{ const body = document.body; return !!body && body.innerText.includes({literal}); }})()")
    });
    loop {
        page.fence()?;
        let url = page.runtime.current_url(page.tab).await?;
        check_agent_access(page.actor, &url)?;
        let url_seen = url_includes.is_none_or(|fragment| url.contains(fragment));
        let text_seen = match &probe {
            Some(probe) => match page.evaluate(probe).await {
                Ok(result) => result["value"] == Value::Bool(true),
                Err(error)
                    if matches!(
                        error.code.as_str(),
                        "BROWSER_USER_IN_CONTROL" | "BROWSER_TAB_NOT_FOUND" | "BROWSER_UNAVAILABLE"
                    ) =>
                {
                    return Err(error);
                }
                Err(_) => false,
            },
            None => true,
        };
        if text_seen && url_seen {
            return Ok(());
        }
        if Instant::now() + WAIT_POLL > deadline {
            let wanted = [
                text.map(|text| format!("text {text:?}")),
                url_includes.map(|fragment| format!("a URL containing {fragment:?}")),
            ]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" and ");
            return Err(errors::wait_timed_out(format!(
                "Waited {timeout_ms} ms without seeing {wanted}; the page is at {url}."
            )));
        }
        tokio::time::sleep(WAIT_POLL).await;
    }
}

async fn screenshot(page: &Page<'_>) -> Result<BrowserAutomationResult, DomainError> {
    let viewport = page.tab.snapshot().viewport;
    for scale in SCREENSHOT_SCALES {
        let captured = page
            .call(
                "Page.captureScreenshot",
                json!({
                    "format": "png",
                    "clip": {
                        "x": 0,
                        "y": 0,
                        "width": viewport.width,
                        "height": viewport.height,
                        "scale": scale,
                    },
                }),
            )
            .await?;
        let data = captured["data"].as_str().unwrap_or_default();
        if data.len() <= SCREENSHOT_MAX_BASE64_BYTES {
            let pixels =
                |css: u32| (f64::from(css) * viewport.device_scale_factor * scale).round() as u32;
            return Ok(BrowserAutomationResult::Screenshot {
                png_base64: data.to_owned(),
                width: pixels(viewport.width),
                height: pixels(viewport.height),
            });
        }
    }
    Err(errors::action_failed(
        "The page is too detailed to screenshot within the size limit. Resize the tab smaller and try again.",
    ))
}

fn unknown_key(key: &str) -> DomainError {
    DomainError::new_validation(format!(
        "Unknown key {key}. Use a character or a key name such as Enter, Tab, Escape or ArrowDown, with optional Control+, Alt+, Meta+ or Shift+."
    ))
}

async fn upload_file_problem(path: &str) -> Option<String> {
    if !std::path::Path::new(path).is_absolute() {
        return Some(format!(
            "{path} is not an absolute path. Upload paths are files on this executor."
        ));
    }
    match tokio::fs::metadata(path).await {
        Ok(metadata) if metadata.is_file() => None,
        Ok(_) => Some(format!("{path} is not a regular file on this executor.")),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            Some(format!("{path} does not exist on this executor."))
        }
        Err(error) => Some(format!("{path} cannot be read on this executor: {error}.")),
    }
}

fn button_name(button: BrowserMouseButton) -> &'static str {
    match button {
        BrowserMouseButton::None => "none",
        BrowserMouseButton::Left => "left",
        BrowserMouseButton::Middle => "middle",
        BrowserMouseButton::Right => "right",
    }
}

fn quad_area(points: &[f64]) -> f64 {
    let mut area = 0.0;
    for index in 0..4 {
        let next = (index + 1) % 4;
        area += points[index * 2] * points[next * 2 + 1] - points[next * 2] * points[index * 2 + 1];
    }
    (area / 2.0).abs()
}

fn exception_text(exception: &Value) -> String {
    exception["exception"]["description"]
        .as_str()
        .or_else(|| exception["text"].as_str())
        .unwrap_or("Uncaught exception")
        .lines()
        .next()
        .unwrap_or_default()
        .to_owned()
}

fn truncate_bytes(mut text: String, limit: usize) -> (String, bool) {
    if text.len() <= limit {
        return (text, false);
    }
    let mut end = limit;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text.truncate(end);
    (text, true)
}
