use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use garcon_contract::browser::{
    BROWSER_MAX_EVALUATE_RESULT_BYTES, BrowserActor, BrowserAutomationAction,
    BrowserAutomationResult, BrowserMouseButton, BrowserSitePermissionKind,
};
use garcon_interface::domain_error::DomainError;
use serde_json::{Value, json};
use tokio::time::Instant;

use super::cdp::{CdpConnection, DEFAULT_CALL_TIMEOUT};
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

const PREPARE_TEXT_FUNCTION: &str = "function (text, validateOnly) {
  let element = this;
  const root = element.getRootNode && element.getRootNode();
  if (!(element instanceof HTMLInputElement) && root instanceof ShadowRoot && root.host instanceof HTMLInputElement) {
    element = root.host;
  }
  if (!element.isConnected || !element.checkVisibility({ visibilityProperty: true }) || element.matches(':disabled') || element.readOnly) return 'not-text';
  for (let ancestor = element; ancestor; ancestor = ancestor.assignedSlot || ancestor.parentElement || ancestor.getRootNode().host) {
    if (ancestor.inert) return 'not-text';
  }
  const valueTypes = ['date', 'time', 'datetime-local', 'month', 'week', 'color', 'range'];
  if (element instanceof HTMLInputElement && valueTypes.includes(element.type)) {
    const candidate = element.cloneNode(false);
    candidate.value = text;
    if (candidate.value !== text) return 'rejected';
    if (validateOnly) return 'valid';
    element.value = text;
    element.dispatchEvent(new Event('input', { bubbles: true }));
    element.dispatchEvent(new Event('change', { bubbles: true }));
    return 'set';
  }
  if (element instanceof HTMLInputElement || element instanceof HTMLTextAreaElement) {
    if (element instanceof HTMLInputElement && !['text','search','email','password','tel','url','number'].includes(element.type)) return 'not-text';
    if (element.type !== 'number' && element.maxLength >= 0 && text.length > element.maxLength) return 'rejected';
    const candidate = element.cloneNode(false);
    candidate.value = text;
    if (candidate.value !== text) return 'rejected';
    if (validateOnly) return 'valid';
    element.focus();
    try { element.select(); return 'insert'; } catch (_) {}
    element.value = '';
    element.dispatchEvent(new Event('input', { bubbles: true }));
    return 'insert';
  }
  if (element.isContentEditable) {
    if (validateOnly) return 'valid';
    const range = document.createRange();
    range.selectNodeContents(element);
    const selection = window.getSelection();
    selection.removeAllRanges();
    selection.addRange(range);
    return 'editable';
  }
  return 'not-text';
}";

const SELECT_OPTIONS_FUNCTION: &str = "function (values) {
  if (!(this instanceof HTMLSelectElement)) return -1;
  const wanted = new Set(values);
  if (!this.multiple && wanted.size > 1) return -2;
  const matches = new Set();
  const missing = new Set(wanted);
  for (const option of this.options) {
    for (const name of [option.value, option.label, option.textContent.trim()]) {
      if (wanted.has(name)) {
        matches.add(option);
        missing.delete(name);
      }
    }
    if (!this.multiple && matches.size) break;
  }
  if (missing.size || !matches.size) return 0;
  for (const option of this.options) option.selected = matches.has(option);
  this.dispatchEvent(new Event('input', { bubbles: true }));
  this.dispatchEvent(new Event('change', { bubbles: true }));
  return matches.size;
}";

struct Page<'a> {
    phase: AutomationPhase<'a>,
    runtime: &'a BrowserRuntime,
    connection: Rc<CdpConnection>,
    tab: &'a Rc<Tab>,
    actor: &'a BrowserActor,
    epoch: u64,
}

enum AutomationPhase<'a> {
    Preflight,
    Dispatch(&'a Cell<bool>),
}

impl Page<'_> {
    fn fence(&self) -> Result<(), DomainError> {
        self.tab.agent_may_continue(self.epoch)
    }

    async fn call(&self, method: &str, params: Value) -> Result<Value, DomainError> {
        if matches!(self.phase, AutomationPhase::Dispatch(_)) {
            self.fence()?;
        }
        self.call_session(&self.tab.session_id, method, params)
            .await
    }

    async fn call_session(
        &self,
        session: &str,
        method: &str,
        params: Value,
    ) -> Result<Value, DomainError> {
        if self.tab.is_closed() || self.tab.control_epoch() != self.epoch {
            return Err(errors::user_in_control());
        }
        self.tab.can_claim(self.actor)?;
        if let AutomationPhase::Dispatch(dispatched) = self.phase
            && (method.starts_with("Input.")
                || matches!(
                    method,
                    "DOM.focus"
                        | "DOM.scrollIntoViewIfNeeded"
                        | "DOM.setFileInputFiles"
                        | "Runtime.callFunctionOn"
                ))
        {
            dispatched.set(true);
        }
        self.connection
            .agent_call(
                &self.tab.session_id,
                session,
                method,
                params,
                DEFAULT_CALL_TIMEOUT,
            )
            .await
            .map_err(errors::from_cdp)
    }

    fn target(&self, reference: &str) -> Result<RefTarget, DomainError> {
        let target = self
            .tab
            .document
            .borrow()
            .refs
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
        let backend = self.target(reference)?.backend_node_id;
        let _ = self
            .call(
                "DOM.scrollIntoViewIfNeeded",
                json!({"backendNodeId": backend}),
            )
            .await;
        self.current_point(reference).await
    }

    async fn current_point(&self, reference: &str) -> Result<(f64, f64), DomainError> {
        let target = self.target(reference)?;
        let backend = target.backend_node_id;
        let not_visible = || {
            errors::action_failed(format!(
                "Element {reference} is not visible. Scroll it into view or take a new snapshot."
            ))
        };
        let quads = self
            .call_session(
                &self.tab.session_id,
                "DOM.getContentQuads",
                json!({"backendNodeId": backend}),
            )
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
        self.authorize_point(point).await?;
        let mut params = json!({"type": kind, "x": point.0, "y": point.1});
        if let (Some(params), Some(extra)) = (params.as_object_mut(), extra.as_object()) {
            params.extend(extra.clone());
        }
        self.call("Input.dispatchMouseEvent", params)
            .await
            .map(drop)
    }

    async fn authorize_point(&self, point: (f64, f64)) -> Result<(), DomainError> {
        let generation = self.tab.document_generation();
        let chain = self.hit_chain(point).await?;
        if generation != self.tab.document_generation() && self.hit_chain(point).await? != chain {
            return Err(errors::site_denied("pointer input", "an unknown frame"));
        }
        Ok(())
    }

    async fn hit_chain(
        &self,
        point: (f64, f64),
    ) -> Result<Vec<(String, String, String)>, DomainError> {
        let mut chain = Vec::new();
        let unknown = || errors::site_denied("pointer input", "an unknown frame");
        let mut session = self.tab.session_id.clone();
        let mut location = point;
        for _ in 0..MAX_SNAPSHOT_FRAMES {
            let tree = self
                .call_session(&session, "Page.getFrameTree", json!({}))
                .await?;
            let root = &tree["frameTree"];
            check_agent_access(
                self.actor,
                &super::runtime::document_origin(self.tab, &root["frame"]),
            )?;
            let frame = &root["frame"];
            chain.push((
                session.clone(),
                frame["id"].as_str().ok_or_else(unknown)?.into(),
                frame["loaderId"].as_str().unwrap_or_default().into(),
            ));
            if root["childFrames"].as_array().is_none_or(Vec::is_empty)
                && self.tab.document.borrow().isolated_sessions.is_empty()
            {
                return Ok(chain);
            }
            let hit = self.call_session(&session,"DOM.getNodeForLocation",json!({"x":location.0.round() as i64,"y":location.1.round() as i64,"includeUserAgentShadowDOM":true})).await?;
            let id = hit["frameId"].as_str().ok_or_else(unknown)?;
            let mut current = id;
            for _ in 0..MAX_SNAPSHOT_FRAMES {
                if current == root["frame"]["id"] {
                    break;
                }
                check_agent_access(
                    self.actor,
                    &self.tab.frame_origin(current).ok_or_else(unknown)?,
                )?;
                let document =
                    find_frame(root, current, MAX_SNAPSHOT_FRAMES).ok_or_else(unknown)?;
                chain.push((
                    session.clone(),
                    current.into(),
                    document["loaderId"].as_str().unwrap_or_default().into(),
                ));
                current = document["parentId"].as_str().ok_or_else(unknown)?;
            }
            if current != root["frame"]["id"] {
                return Err(unknown());
            }
            let description = self
                .call_session(
                    &session,
                    "DOM.describeNode",
                    json!({"backendNodeId":hit["backendNodeId"],"depth":0}),
                )
                .await?;
            let node = &description["node"];
            let Some(child) = node["frameId"].as_str() else {
                return match node["nodeName"].as_str() {
                    None | Some("FRAME" | "IFRAME" | "FENCEDFRAME") => Err(unknown()),
                    _ => Ok(chain),
                };
            };
            check_agent_access(
                self.actor,
                &self.tab.frame_origin(child).ok_or_else(unknown)?,
            )?;
            let next = self
                .tab
                .document
                .borrow()
                .isolated_sessions
                .iter()
                .find(|(_, frame)| {
                    frame.ready && frame.parent_session == session && frame.frame_id == child
                })
                .map(|(id, _)| id.clone())
                .ok_or_else(unknown)?;
            let model = self
                .call_session(
                    &session,
                    "DOM.getBoxModel",
                    json!({"backendNodeId":hit["backendNodeId"]}),
                )
                .await?;
            let quad = &model["model"]["content"];
            if quad[0] != quad[6] || quad[1] != quad[3] || quad[2] != quad[4] || quad[5] != quad[7]
            {
                return Err(unknown());
            }
            location.0 -= quad[0].as_f64().ok_or_else(unknown)?;
            location.1 -= quad[1].as_f64().ok_or_else(unknown)?;
            session = next;
        }
        Err(unknown())
    }

    async fn authorize_focus(&self) -> Result<(), DomainError> {
        authorize_focus(&self.connection, self.tab, self.actor).await?;
        self.fence()
    }
}

pub(super) async fn authorize_focus(
    connection: &CdpConnection,
    tab: &Tab,
    actor: &BrowserActor,
) -> Result<(), DomainError> {
    let epoch = tab.control_epoch();
    let mut chain = Vec::new();
    let mut session = tab.session_id.clone();
    let mut tree = connection
        .call(Some(&session), "Page.getFrameTree", json!({}))
        .await
        .map_err(errors::from_cdp)?;
    let mut node = &tree["frameTree"];
    let unknown = || errors::site_denied("keyboard input", "an unknown frame");
    for _ in 0..MAX_SNAPSHOT_FRAMES {
        let frame = &node["frame"];
        let id = frame["id"].as_str().ok_or_else(unknown)?;
        chain.push((id.to_owned(), tab.frame_origin(id)));
        check_agent_access(actor, &super::runtime::document_origin(tab, frame))?;
        let world = connection
            .call(
                Some(&session),
                "Page.createIsolatedWorld",
                json!({"frameId":frame["id"],"worldName":"garcon-focus"}),
            )
            .await
            .map_err(errors::from_cdp)?;
        let focused = connection.agent_call(&tab.session_id,&session,"Runtime.evaluate",json!({
                "contextId":world["executionContextId"],
                "expression":"(() => { let el = document.activeElement; while (el?.shadowRoot?.activeElement) el = el.shadowRoot.activeElement; return el; })()"
            }),DEFAULT_CALL_TIMEOUT).await.map_err(errors::from_cdp)?;
        let object = focused["result"]["objectId"].as_str().ok_or_else(unknown)?;
        let description = connection
            .call(
                Some(&session),
                "DOM.describeNode",
                json!({"objectId":object,"depth":0,"pierce":true}),
            )
            .await;
        connection.notify(
            Some(&session),
            "Runtime.releaseObject",
            json!({"objectId":object}),
        );
        let description = description.map_err(errors::from_cdp)?;
        let active = &description["node"];
        if active["shadowRoots"]
            .as_array()
            .is_some_and(|roots| roots.iter().any(|root| root["shadowRootType"] == "closed"))
        {
            return Err(unknown());
        }
        if chain
            .iter()
            .any(|(id, origin)| tab.frame_origin(id) != *origin)
            || epoch != tab.control_epoch()
            || tab.is_closed()
        {
            return Err(unknown());
        }
        let Some(child) = active["frameId"].as_str() else {
            return match active["nodeName"].as_str() {
                None | Some("FRAME" | "IFRAME" | "FENCEDFRAME") => Err(unknown()),
                _ => Ok(()),
            };
        };
        if let Some(local) = node["childFrames"]
            .as_array()
            .and_then(|children| children.iter().find(|entry| entry["frame"]["id"] == child))
        {
            node = local;
            continue;
        }
        session = tab
            .document
            .borrow()
            .isolated_sessions
            .iter()
            .find(|(_, frame)| {
                frame.ready && frame.parent_session == session && frame.frame_id == child
            })
            .map(|(id, _)| id.clone())
            .ok_or_else(unknown)?;
        tree = connection
            .call(Some(&session), "Page.getFrameTree", json!({}))
            .await
            .map_err(errors::from_cdp)?;
        node = &tree["frameTree"];
        if node["frame"]["id"] != child {
            return Err(unknown());
        }
    }
    Err(unknown())
}

impl Page<'_> {
    async fn verify_editor(&self, reference: &str) -> Result<(), DomainError> {
        let focused = self.call_on(reference, "function () {
            let element = this;
            const root = element.getRootNode();
            if (root instanceof ShadowRoot && root.host instanceof HTMLInputElement) element = root.host;
            while (element.isContentEditable && element.parentElement?.isContentEditable) element = element.parentElement;
            return element.getRootNode().activeElement === element && element.ownerDocument.hasFocus()
                && !element.matches(':disabled') && !element.readOnly;
        }", json!([])).await?;
        if focused != true {
            return Err(errors::action_failed(
                "The requested field does not have focus.",
            ));
        }
        Ok(())
    }

    async fn observe_edit(&self, target: &RefTarget, text: &str) -> Result<Value, DomainError> {
        let frame = match &target.frame_id {
            Some(id) => json!(id),
            None => {
                self.call("Page.getFrameTree", json!({})).await?["frameTree"]["frame"]["id"].clone()
            }
        };
        let world = self
            .call(
                "Page.createIsolatedWorld",
                json!({"frameId":frame,"worldName":"garcon-edit"}),
            )
            .await?;
        let context = &world["executionContextId"];
        let observed = self.call("Runtime.callFunctionOn", json!({
            "executionContextId":context,
            "functionDeclaration":"function (text) {
                globalThis.finishEdit?.();
                let host = document.activeElement;
                while (host?.shadowRoot?.activeElement) host = host.shadowRoot.activeElement;
                if (!host?.isContentEditable) return false;
                const unchanged = text === '' ? !host.textContent && !host.innerText.trim() : host.innerText === text;
                const controller = new AbortController();
                const options = { capture: true, signal: controller.signal };
                let before;
                let applied = false;
                function observe(event) {
                    if (!event.isTrusted || event.target !== host) return;
                    if (text === '' ? !event.inputType.startsWith('deleteContent') : !['insertText','insertFromPaste'].includes(event.inputType)) return;
                    if (event.type === 'beforeinput') before ??= event;
                    else { applied = true; controller.abort(); }
                }
                host.addEventListener('beforeinput', observe, options);
                host.addEventListener('input', observe, options);
                globalThis.finishEdit = () => {
                    controller.abort();
                    delete globalThis.finishEdit;
                    return !before?.defaultPrevented && (applied || unchanged);
                };
                return true;
            }",
            "arguments":[{"value":text}],"returnByValue":true
        })).await?;
        if observed["result"]["value"] != true {
            return Err(errors::action_failed(
                "Could not observe the requested edit.",
            ));
        }
        Ok(context.clone())
    }

    async fn replace_selection(&self, reference: &str, text: &str) -> Result<(), DomainError> {
        if text.is_empty() {
            let delete =
                keys::parse_chord("Backspace").ok_or_else(|| errors::action_failed("Backspace"))?;
            self.press(&delete, Some(reference)).await
        } else {
            self.authorize_focus().await?;
            self.verify_editor(reference).await?;
            self.call("Input.insertText", json!({"text": text}))
                .await
                .map(drop)
        }
    }

    async fn press(&self, chord: &keys::KeyChord, editor: Option<&str>) -> Result<(), DomainError> {
        self.authorize_focus().await?;
        if let Some(reference) = editor {
            self.verify_editor(reference).await?;
        }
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
        let context = self.authorized_context().await?;
        let (x, y) = point;
        let offsets = self
            .call(
                "Runtime.evaluate",
                json!({
                    "uniqueContextId": context,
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
        wait_for_load(self.tab, self.epoch).await;
        self.fence()?;
        self.runtime
            .authorized_document(self.tab, self.actor)
            .await
            .map(|_| ())
    }

    async fn authorized_context(&self) -> Result<String, DomainError> {
        let changed =
            || errors::action_failed("The authorized browser document is no longer available.");
        let context = self
            .tab
            .document
            .borrow()
            .main_context
            .clone()
            .ok_or_else(changed)?;
        let generation = self.tab.document.borrow().main_document_generation;
        self.runtime
            .authorized_document(self.tab, self.actor)
            .await?;
        self.fence()?;
        if !self.tab.matches_context(generation, &context) {
            return Err(changed());
        }
        Ok(context)
    }

    async fn evaluate(
        &self,
        expression: &str,
        mutation: Option<&Cell<bool>>,
    ) -> Result<Value, DomainError> {
        let context = self.authorized_context().await?;
        let generation = self.tab.document.borrow().main_document_generation;
        if let Some(dispatched) = mutation {
            dispatched.set(true);
        }
        let mut result = self
            .connection
            .agent_call(
                &self.tab.session_id,
                &self.tab.session_id,
                "Runtime.evaluate",
                json!({
                    "uniqueContextId": context,
                    "expression": expression,
                    "returnByValue": true,
                    "awaitPromise": true,
                    "userGesture": true,
                }),
                EVALUATE_TIMEOUT,
            )
            .await
            .map_err(errors::from_cdp)?;
        self.fence()?;
        if !self.tab.matches_context(generation, &context) {
            return Err(errors::action_failed(
                "The browser document changed during evaluation.",
            ));
        }
        if let Some(exception) = result.get("exceptionDetails") {
            return Err(errors::action_failed(format!(
                "Evaluation threw: {}",
                exception_text(exception)
            )));
        }
        Ok(result["result"].take())
    }
}

fn rejected_value(reference: &str, text: &str) -> DomainError {
    errors::action_failed(format!(
        "Element {reference} did not accept the value {text:?}. Date and time fields take their HTML format, such as 2026-12-31 or 19:30."
    ))
}

pub(super) async fn preflight(
    runtime: &BrowserRuntime,
    tab: &Rc<Tab>,
    actor: &BrowserActor,
    action: &BrowserAutomationAction,
) -> Result<(), DomainError> {
    let page = Page {
        phase: AutomationPhase::Preflight,
        runtime,
        connection: runtime.connection(tab)?,
        tab,
        actor,
        epoch: tab.control_epoch(),
    };
    match action {
        BrowserAutomationAction::Click { reference, .. }
        | BrowserAutomationAction::Hover { reference }
        | BrowserAutomationAction::Scroll {
            reference: Some(reference),
            ..
        } => {
            let point = page.current_point(reference).await?;
            let viewport = tab.snapshot().viewport;
            if (0.0..f64::from(viewport.width)).contains(&point.0)
                && (0.0..f64::from(viewport.height)).contains(&point.1)
            {
                page.authorize_point(point).await?;
            }
        }
        BrowserAutomationAction::Type {
            reference, text, ..
        } => {
            let result = page
                .call_on(
                    reference,
                    PREPARE_TEXT_FUNCTION,
                    json!([{"value": text}, {"value": true}]),
                )
                .await?;
            match result.as_str() {
                Some("valid") => {}
                Some("rejected") => return Err(rejected_value(reference, text)),
                _ => {
                    return Err(errors::action_failed(format!(
                        "Element {reference} is not editable."
                    )));
                }
            }
        }
        BrowserAutomationAction::Select { reference, .. } => {
            page.target(reference)?;
        }
        BrowserAutomationAction::Upload { reference, paths } => {
            authorize_upload(&page, reference).await?;
            validate_upload_paths(paths).await?;
            return validate_upload_target(&page, reference).await;
        }
        BrowserAutomationAction::Scroll {
            reference: None, ..
        } => {
            let viewport = tab.snapshot().viewport;
            page.authorize_point((
                f64::from(viewport.width) / 2.,
                f64::from(viewport.height) / 2.,
            ))
            .await?;
        }
        BrowserAutomationAction::Press { key } => {
            keys::parse_chord(key).ok_or_else(|| unknown_key(key))?;
        }
        _ => {}
    }
    Ok(())
}

pub(super) async fn run(
    runtime: &BrowserRuntime,
    tab: &Rc<Tab>,
    actor: &BrowserActor,
    action: &BrowserAutomationAction,
    epoch: u64,
    dispatched: &Cell<bool>,
) -> Result<BrowserAutomationResult, DomainError> {
    let page = Page {
        phase: AutomationPhase::Dispatch(dispatched),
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
                let mask = match button {
                    BrowserMouseButton::Left => 1,
                    BrowserMouseButton::Right => 2,
                    BrowserMouseButton::Middle => 4,
                    BrowserMouseButton::None => 0,
                };
                let mut extra =
                    json!({"button": button_name(*button), "clickCount": count, "buttons": mask});
                page.mouse("mousePressed", point, extra.clone()).await?;
                extra["buttons"] = json!(0);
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
            page.call(
                "DOM.focus",
                json!({"backendNodeId": target.backend_node_id}),
            )
            .await?;
            let prepared = page
                .call_on(reference, PREPARE_TEXT_FUNCTION, json!([{"value": text}]))
                .await?;
            match prepared.as_str() {
                Some("editable") => {
                    let context = page.observe_edit(&target, text).await?;
                    let edit = page.replace_selection(reference, text).await;
                    let observed = page.call("Runtime.evaluate", json!({
                        "contextId":context,"expression":"globalThis.finishEdit()","returnByValue":true
                    })).await;
                    edit?;
                    if observed?["result"]["value"] != true {
                        return Err(rejected_value(reference, text));
                    }
                }
                Some("insert") => page.replace_selection(reference, text).await?,
                Some("set") => {}
                Some("rejected") => return Err(rejected_value(reference, text)),
                _ => {
                    return Err(errors::action_failed(format!(
                        "Element {reference} is not a text field."
                    )));
                }
            }
            if prepared == "insert" || (*submit && prepared == "set") {
                let exact = page.call_on(reference, "function (text) {
                    const root = this.getRootNode();
                    const field = root instanceof ShadowRoot && root.host instanceof HTMLInputElement ? root.host : this;
                    return field.value === text;
                }", json!([{"value": text}])).await?;
                if exact != true {
                    return Err(rejected_value(reference, text));
                }
            }
            if *submit {
                let enter =
                    keys::parse_chord("Enter").ok_or_else(|| errors::action_failed("Enter"))?;
                page.press(&enter, Some(reference)).await?;
                page.settle().await?;
            }
            Ok(BrowserAutomationResult::Done)
        }
        BrowserAutomationAction::Press { key } => {
            let chord = keys::parse_chord(key).ok_or_else(|| unknown_key(key))?;
            page.press(&chord, None).await?;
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
            if matches!(matched.as_i64(), Some(-2..=0)) {
                dispatched.set(false);
            }
            match matched.as_i64() {
                Some(-1) => Err(errors::action_failed(format!(
                    "Element {reference} is not a select element."
                ))),
                Some(-2) => Err(DomainError::new_validation(format!(
                    "Element {reference} allows one choice; give a single value or label."
                ))),
                Some(0) | None => Err(errors::action_failed(format!(
                    "Not all values or labels match options of {reference}."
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
            let script = format!(
                r#"(async (value, limit) => {{
                value = await value;
                if (value === undefined) return null;
                if (typeof value === 'bigint') value = String(value) + 'n';
                if (typeof value === 'number' && !Number.isFinite(value)) value = String(value);
                const text = JSON.stringify(value) ?? JSON.stringify(String(value));
                const end = limit + 1;
                return text.slice(0, end + Number(/[\uD800-\uDBFF]/.test(text.charAt(end - 1))));
            }})((0,eval)({}), {})"#,
                json!(expression),
                BROWSER_MAX_EVALUATE_RESULT_BYTES
            );
            let mut result = page.evaluate(&script, Some(dispatched)).await?;
            page.fence()?;
            let (value_json, truncated) = match result["value"].take() {
                Value::String(mut text) => {
                    let truncated = text.len() > BROWSER_MAX_EVALUATE_RESULT_BYTES;
                    text.truncate(text.floor_char_boundary(BROWSER_MAX_EVALUATE_RESULT_BYTES));
                    text.shrink_to_fit();
                    (Some(text), truncated)
                }
                Value::Null => (None, false),
                _ => return Err(errors::action_failed("Unexpected evaluation result.")),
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

struct SnapshotFrame {
    label: Option<String>,
    id: Option<String>,
    url: Rc<str>,
    denied: bool,
}

async fn snapshot(page: &Page<'_>) -> Result<BrowserAutomationResult, DomainError> {
    let generation = page.tab.document_generation();
    let tree = page.call("Page.getFrameTree", json!({})).await?;
    let mut frames = Vec::new();
    let mut queue = vec![(&tree["frameTree"], true)];
    let mut omitted = false;
    while let Some((node, main)) = queue.pop() {
        if frames.len() >= MAX_SNAPSHOT_FRAMES {
            omitted = true;
            break;
        }
        let frame = &node["frame"];
        if main {
            let origin = super::runtime::document_origin(page.tab, frame);
            check_agent_access(page.actor, &origin)?;
            frames.push(SnapshotFrame {
                label: None,
                id: None,
                url: origin.into(),
                denied: false,
            });
        } else {
            let url = super::runtime::document_origin(page.tab, frame);
            let denied = check_agent_access(page.actor, &url).is_err();
            let mut label = super::runtime::published_url(&url);
            if denied {
                label.push_str(" (not shown: the site policy denies agent access)");
            }
            frames.push(SnapshotFrame {
                label: Some(label),
                id: frame["id"].as_str().map(str::to_owned),
                url: url.into(),
                denied,
            });
        }
        omitted |= node["childFrames"]
            .as_array()
            .is_some_and(|children| children.len() > MAX_SNAPSHOT_FRAMES - frames.len());
        for child in node["childFrames"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default()
            .iter()
            .take(MAX_SNAPSHOT_FRAMES - frames.len())
            .rev()
        {
            queue.push((child, false));
        }
    }
    let mut trees = Vec::with_capacity(frames.len());
    let mut remaining = snapshot::MAX_NODES;
    for frame in &frames {
        let mut label = frame.label.clone();
        let mut result = match (&frame.id, frame.denied) {
            (_, true) => Value::Null,
            (None, false) => page.call("Accessibility.getFullAXTree", json!({})).await?,
            (Some(id), false) => page
                .call("Accessibility.getFullAXTree", json!({"frameId": id}))
                .await
                .unwrap_or_else(|_| {
                    omitted = true;
                    label
                        .get_or_insert_default()
                        .push_str(" (not shown: accessibility tree unavailable)");
                    Value::Null
                }),
        };
        let nodes = match result["nodes"].take() {
            Value::Array(nodes) => nodes,
            _ => Vec::new(),
        };
        remaining = remaining.saturating_sub(nodes.len());
        trees.push(FrameTree { label, nodes });
        if remaining == 0 {
            break;
        }
    }
    page.fence()?;
    let issued = page.tab.document.borrow().issued_refs;
    omitted |= trees.len() < frames.len();
    let rendered = tokio::task::spawn_blocking(move || snapshot::render(&trees, issued))
        .await
        .map_err(|_| errors::action_failed("Snapshot rendering failed."))?;
    page.fence()?;
    if generation != page.tab.document_generation() {
        return Err(errors::stale_ref("snapshot"));
    }
    let mut document = page.tab.document.borrow_mut();
    document.issued_refs = issued + rendered.refs.len();
    let refs = &mut document.refs;
    refs.clear();
    for (reference, backend_node_id, frame_index) in &rendered.refs {
        let frame = &frames[*frame_index];
        refs.insert(
            reference.clone(),
            RefTarget {
                backend_node_id: *backend_node_id,
                frame_id: frame.id.clone(),
                frame_url: Rc::clone(&frame.url),
            },
        );
    }
    Ok(BrowserAutomationResult::Snapshot {
        text: rendered.text,
        truncated: rendered.truncated || omitted,
        ref_count: u32::try_from(rendered.refs.len()).unwrap_or(u32::MAX),
    })
}

async fn validate_upload_paths(paths: &[String]) -> Result<(), DomainError> {
    for path in paths {
        if let Some(problem) = upload_file_problem(path).await {
            return Err(errors::action_failed(problem));
        }
    }
    Ok(())
}

fn not_file_input(reference: &str) -> DomainError {
    errors::action_failed(format!("Element {reference} is not a file input."))
}

async fn validate_upload_target(page: &Page<'_>, reference: &str) -> Result<(), DomainError> {
    let target = page.target(reference)?;
    let description = page
        .call(
            "DOM.describeNode",
            json!({
                "backendNodeId": target.backend_node_id, "depth": 0
            }),
        )
        .await?;
    if page.target(reference)?.backend_node_id != target.backend_node_id {
        return Err(errors::stale_ref(reference));
    }
    let node = &description["node"];
    let name = node["localName"]
        .as_str()
        .ok_or_else(|| errors::stale_ref(reference))?;
    if name == "input"
        && node["attributes"].as_array().is_some_and(|attributes| {
            attributes
                .as_chunks::<2>()
                .0
                .iter()
                .any(|[attribute_name, attribute_value]| {
                    attribute_name == "type"
                        && attribute_value
                            .as_str()
                            .is_some_and(|value| value.eq_ignore_ascii_case("file"))
                })
        })
    {
        Ok(())
    } else {
        Err(not_file_input(reference))
    }
}

async fn upload(
    page: &Page<'_>,
    reference: &str,
    paths: &[String],
) -> Result<BrowserAutomationResult, DomainError> {
    validate_upload_paths(paths).await?;
    let target = authorize_upload(page, reference).await?;
    page.call(
        "DOM.setFileInputFiles",
        json!({"files": paths, "backendNodeId": target.backend_node_id}),
    )
    .await
    .map_err(|error| {
        if error.code.as_str() == "BROWSER_ACTION_FAILED"
            && error.message == "Node is not a file input element"
        {
            if let AutomationPhase::Dispatch(dispatched) = page.phase {
                dispatched.set(false);
            }
            return not_file_input(reference);
        }
        error
    })?;
    Ok(BrowserAutomationResult::Done)
}

async fn authorize_upload(page: &Page<'_>, reference: &str) -> Result<RefTarget, DomainError> {
    let tree = page
        .call_session(&page.tab.session_id, "Page.getFrameTree", json!({}))
        .await?;
    let live = page.target(reference)?;
    let root = &tree["frameTree"];
    let mut chain = Vec::new();
    if !upload_chain(root, live.frame_id.as_deref(), &mut chain) {
        return Err(errors::stale_ref(reference));
    }
    for frame in chain {
        let origin = super::runtime::document_origin(page.tab, frame);
        check_agent_access(page.actor, &origin)?;
        if let BrowserActor::Agent { policy } = page.actor
            && denies(policy, &origin, BrowserSitePermissionKind::Uploads)
        {
            return Err(errors::site_denied("uploads", &origin));
        }
    }
    Ok(live)
}

fn upload_chain<'a>(node: &'a Value, target: Option<&str>, chain: &mut Vec<&'a Value>) -> bool {
    if chain.len() >= MAX_SNAPSHOT_FRAMES {
        return false;
    }
    chain.push(&node["frame"]);
    if target.is_none_or(|id| node["frame"]["id"] == id)
        || node["childFrames"].as_array().is_some_and(|children| {
            children
                .iter()
                .any(|child| upload_chain(child, target, chain))
        })
    {
        return true;
    }
    chain.pop();
    false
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
    let mut last_url = page.tab.snapshot().url;
    loop {
        let attempt = async {
            page.fence()?;
            let url = page
                .runtime
                .authorized_document(page.tab, page.actor)
                .await?;
            let url_seen = url_includes.is_none_or(|fragment| url.contains(fragment));
            let text_seen = match &probe {
                Some(probe) => match page.evaluate(probe, None).await {
                    Ok(result) => result["value"] == Value::Bool(true),
                    Err(error)
                        if matches!(
                            error.code.as_str(),
                            "BROWSER_USER_IN_CONTROL"
                                | "BROWSER_SITE_DENIED"
                                | "BROWSER_TAB_NOT_FOUND"
                                | "BROWSER_UNAVAILABLE"
                        ) =>
                    {
                        return Err(error);
                    }
                    Err(_) => false,
                },
                None => true,
            };
            last_url = url;
            Ok::<_, DomainError>(text_seen && url_seen)
        };
        let result = tokio::time::timeout_at(deadline, attempt).await;
        if let Ok(matched) = result
            && matched?
            && Instant::now() <= deadline
        {
            return Ok(());
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            let wanted = [
                text.map(|text| format!("text {text:?}")),
                url_includes.map(|fragment| format!("a URL containing {fragment:?}")),
            ]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" and ");
            let url = super::runtime::published_url(&last_url);
            return Err(errors::wait_timed_out(format!(
                "Waited {timeout_ms} ms without seeing {wanted}; the page is at {url}."
            )));
        }
        tokio::time::sleep((remaining / 2).clamp(Duration::from_millis(1), WAIT_POLL)).await;
    }
}

pub(super) async fn authorize_capture(
    connection: &CdpConnection,
    tab: &Tab,
    actor: &BrowserActor,
) -> Result<(), DomainError> {
    let generation = tab.document_generation();
    let mut sessions = vec![(tab.session_id.clone(), tab.target_id.clone())];
    for (id, frame) in tab
        .document
        .borrow()
        .isolated_sessions
        .iter()
        .take(MAX_SNAPSHOT_FRAMES)
    {
        if !frame.ready || frame.frame_id.is_empty() {
            return Err(errors::site_denied("screenshots", "an unknown frame"));
        }
        sessions.push((id.clone(), frame.frame_id.clone()));
    }
    let mut remaining = MAX_SNAPSHOT_FRAMES;
    for (session, frame) in sessions {
        if remaining == 0 {
            return Err(errors::action_failed(
                "Too many frames to authorize the capture.",
            ));
        }
        let tree = connection
            .call(Some(&session), "Page.getFrameTree", json!({}))
            .await
            .map_err(errors::from_cdp)?;
        if tree["frameTree"]["frame"]["id"] != frame || generation != tab.document_generation() {
            return Err(errors::site_denied(
                "screenshots",
                "an unknown or changed frame",
            ));
        }
        remaining -= authorize_frames(tab, actor, &tree, remaining)?;
    }
    Ok(())
}

fn authorize_frames(
    tab: &Tab,
    actor: &BrowserActor,
    tree: &Value,
    limit: usize,
) -> Result<usize, DomainError> {
    let mut queue = vec![&tree["frameTree"]];
    let mut count = 0;
    while let Some(node) = queue.pop() {
        count += 1;
        let frame = &node["frame"];
        let origin = super::runtime::document_origin(tab, frame);
        check_agent_access(actor, &origin)?;
        if let Some(children) = node["childFrames"].as_array() {
            if count + queue.len() + children.len() > limit {
                return Err(errors::action_failed(
                    "Too many frames to authorize the capture.",
                ));
            }
            queue.extend(children);
        }
    }
    Ok(count)
}

async fn screenshot(page: &Page<'_>) -> Result<BrowserAutomationResult, DomainError> {
    let viewport = page.tab.snapshot().viewport;
    for scale in SCREENSHOT_SCALES {
        let generation = page.tab.document_generation();
        page.fence()?;
        authorize_capture(&page.connection, page.tab, page.actor).await?;
        let metrics = page.call("Page.getLayoutMetrics", json!({})).await?;
        let visual = &metrics["cssVisualViewport"];
        let captured = page
            .call(
                "Page.captureScreenshot",
                json!({
                    "format": "png",
                    "clip": {
                        "x": visual["pageX"],
                        "y": visual["pageY"],
                        "width": viewport.width,
                        "height": viewport.height,
                        "scale": scale,
                    },
                }),
            )
            .await?;
        authorize_capture(&page.connection, page.tab, page.actor).await?;
        page.fence()?;
        if generation != page.tab.document_generation() {
            return Err(errors::action_failed(
                "The document changed during capture.",
            ));
        }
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

fn find_frame<'a>(node: &'a Value, id: &str, depth: usize) -> Option<&'a Value> {
    if node["frame"]["id"] == id {
        return Some(&node["frame"]);
    }
    if depth == 0 {
        return None;
    }
    node["childFrames"]
        .as_array()?
        .iter()
        .find_map(|child| find_frame(child, id, depth - 1))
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
