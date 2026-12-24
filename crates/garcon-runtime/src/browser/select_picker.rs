use std::future::Future;
use std::rc::Rc;

use serde_json::json;

use super::cdp::{CdpConnection, CdpError};

const SELECT_PICKER_FUNCTION: &str = "(popsMenuByArrowKeys) => {
  const installed = document.garconSelectPicker || window.garconSelectPickerInstall;
  if (typeof installed === 'function') {
    installed();
    return;
  }
  const supported = typeof globalThis.CSS?.supports === 'function'
    && CSS.supports('appearance', 'base-select')
    && CSS.supports('selector(::picker(select))')
    && CSS.supports('selector(select:open)')
    && typeof Animation === 'function'
    && typeof KeyframeEffect === 'function'
    && typeof OffscreenCanvas === 'function';
  if (!supported) {
    const disabled = () => {
      document.garconSelectPicker = disabled;
    };
    window.garconSelectPickerInstall = disabled;
    disabled();
    return;
  }
  const picker = '::picker(select)';
  const retirement = 'garconSelectPickerRelease';
  const geometry = ['width', 'height', 'minWidth', 'minHeight', 'boxSizing', 'paddingTop', 'paddingRight',
    'paddingBottom', 'paddingLeft', 'fontSize', 'fontFamily', 'lineHeight'];
  const closureCheckDelay = 250;
  let active = null;
  let focusing = null;
  let departing = null;
  let pressing = null;
  let pendingListeners = [];
  const hold = (select, keyframe, pseudoElement) => {
    const options = pseudoElement ? { duration: 1, fill: 'both', pseudoElement } : { duration: 1, fill: 'both' };
    const animation = new Animation(new KeyframeEffect(select, [keyframe, keyframe], options), document.timeline);
    animation.pause();
    return animation;
  };
  const customizable = (select) => getComputedStyle(select).appearance === 'base-select'
    && getComputedStyle(select, picker).appearance === 'base-select';
  const interactivity = CSS.supports('interactivity', 'inert');
  const inert = (element) => {
    if (interactivity) {
      return element.ownerDocument.defaultView.getComputedStyle(element).interactivity === 'inert';
    }
    for (let node = element; node; node = node.parentElement || node.getRootNode().host) {
      if (node.inert) return true;
    }
    return false;
  };
  const shown = (element) => element.checkVisibility({ visibilityProperty: true })
    && element.ownerDocument.defaultView.getComputedStyle(element).contentVisibility !== 'hidden';
  const scopes = (select) => {
    const targets = [select];
    for (let root = select.getRootNode(); root.nodeType === Node.DOCUMENT_FRAGMENT_NODE && root.host; root = root.host.getRootNode()) {
      targets.push(root);
    }
    return targets;
  };
  const bind = (entries) => {
    for (const [target, type, listener] of entries) target.addEventListener(type, listener, true);
    return entries;
  };
  const unbind = (entries) => {
    for (const [target, type, listener] of entries) target.removeEventListener(type, listener, true);
  };
  const framesShown = () => {
    for (let view = window; ;) {
      if (view.innerWidth === 0 || view.innerHeight === 0) return false;
      if (view.parent === view) return true;
      let frame = null;
      try {
        frame = view.frameElement;
      } catch (_) {
        return true;
      }
      if (!frame) return true;
      if (!shown(frame) || inert(frame)) return false;
      view = frame.ownerDocument.defaultView;
    }
  };
  const usable = (select) => select.isConnected && !select.multiple && select.size <= 1
    && !select.matches(':disabled') && shown(select)
    && !inert(select) && framesShown();
  const focused = () => {
    let node = document.activeElement;
    while (node?.shadowRoot?.activeElement) node = node.shadowRoot.activeElement;
    if (!node) return null;
    const fallback = node === document.body || node === document.documentElement;
    return fallback && !node.matches(':focus') ? null : node;
  };
  const current = (record) => {
    const { select } = record;
    if (!select.isConnected || !select.matches(':open') || record.refocused) return false;
    if (!usable(select) || !document.hasFocus()) return false;
    const owner = focused();
    return owner === null || select.contains(owner);
  };
  const onRefocus = (event) => {
    const record = active;
    if (record && event.isTrusted && event.composedPath()[0] === record.select && record.select.matches(':open')) {
      record.refocused = true;
      schedule();
    }
  };
  const onDeparture = (event) => {
    const record = active;
    const origin = event.composedPath()[0];
    if (record && event.isTrusted && event.relatedTarget === record.select && origin !== record.select
      && typeof origin?.nodeType === 'number' && record.select.contains(origin) && record.select.matches(':open')) {
      record.refocused = true;
      schedule();
    }
  };
  const refocusTypes = ['focus', 'focusin', 'DOMFocusIn'];
  const departureTypes = ['blur', 'focusout', 'DOMFocusOut'];
  const release = (record) => {
    if (active !== record) return;
    active = null;
    if (record.select[retirement] === record.retire) delete record.select[retirement];
    cancelAnimationFrame(record.frame);
    clearTimeout(record.timer);
    unbind(record.listeners);
    for (const animation of record.animations) animation.cancel();
  };
  const menu = (inherits) => (inherits
    ? { appearance: 'base-select', textIndent: '0px', backgroundColor: 'inherit', color: 'inherit' }
    : { appearance: 'base-select', textIndent: '0px' });
  const paint = (record, inherits) => {
    record.inherits = inherits;
    record.animations[1].effect.setKeyframes([menu(inherits), menu(inherits)]);
  };
  let swatch = null;
  const composite = (color, base) => {
    swatch ||= new OffscreenCanvas(1, 1).getContext('2d', { willReadFrequently: true });
    swatch.fillStyle = base;
    swatch.fillRect(0, 0, 1, 1);
    swatch.fillStyle = 'transparent';
    swatch.fillStyle = color;
    swatch.fillRect(0, 0, 1, 1);
    return swatch.getImageData(0, 0, 1, 1).data.subarray(0, 3);
  };
  const same = (first, second) => ['#000', '#fff'].every((base) => {
    const expected = composite(first, base);
    const actual = composite(second, base);
    return expected.every((value, index) => Math.abs(value - actual[index]) <= 1);
  });
  const adopts = (select) => {
    const own = getComputedStyle(select);
    const shown = getComputedStyle(select, picker);
    return same(own.backgroundColor, shown.backgroundColor) && same(own.color, shown.color);
  };
  const follow = (record) => {
    const inherits = opaque(getComputedStyle(record.select).backgroundColor);
    if (!inherits && !record.inherits) return;
    if (inherits) {
      if (!record.inherits) paint(record, true);
      if (adopts(record.select)) return;
    }
    paint(record, false);
  };
  const check = (record) => {
    if (active !== record) return;
    try {
      if (current(record)) {
        follow(record);
        return;
      }
    } catch (_) {}
    release(record);
  };
  const settle = () => {
    if (active) check(active);
  };
  const schedule = () => {
    const record = active;
    if (!record || record.frame) return;
    record.frame = requestAnimationFrame(() => {
      record.frame = 0;
      check(record);
    });
  };
  const watch = (record) => {
    record.timer = setTimeout(() => {
      check(record);
      if (active === record) watch(record);
    }, closureCheckDelay);
  };
  const opaque = (color) => color !== 'transparent' && !color.startsWith('rgba(') && !color.includes('/');
  const prepare = (select) => {
    if (active) release(active);
    const previous = select[retirement];
    if (typeof previous === 'function') previous();
    if (customizable(select)) return;
    const prepared = performance.now();
    const viewport = { width: innerWidth, height: innerHeight };
    const computed = getComputedStyle(select);
    const control = { appearance: 'base-select' };
    for (const property of geometry) control[property] = computed[property];
    const animations = [];
    try {
      animations.push(hold(select, control));
      animations.push(hold(select, menu(false), picker));
      if (animations[1].effect.pseudoElement === picker && customizable(select)) {
        const record = { select, animations, listeners: [], inherits: false, prepared, viewport, refocused: false, frame: 0, timer: 0 };
        follow(record);
        record.listeners = bind(scopes(select).flatMap((target) => [
          ...refocusTypes.map((type) => [target, type, onRefocus]),
          ...departureTypes.map((type) => [target, type, onDeparture]),
        ]));
        record.retire = () => release(record);
        select[retirement] = record.retire;
        active = record;
        schedule();
        watch(active);
        return;
      }
    } catch (_) {}
    for (const animation of animations) animation.cancel();
  };
  const eligible = (event) => {
    const select = event.composedPath()[0];
    return select?.localName === 'select' && select.namespaceURI === 'http://www.w3.org/1999/xhtml' && usable(select) && !select.matches(':open') ? select : null;
  };
  const arrows = ['ArrowDown', 'ArrowUp', 'ArrowLeft', 'ArrowRight'];
  const opensPicker = (event, select) => {
    if (event.isComposing) return false;
    if (arrows.includes(event.key) && getComputedStyle(select).appearance === 'base-select') return true;
    if (event.key === 'ArrowDown' || event.key === 'ArrowUp') return event.altKey || popsMenuByArrowKeys;
    if (event.key === 'F4') return !event.altKey && !event.ctrlKey;
    if (event.ctrlKey || event.metaKey) return false;
    return event.key === ' ' || (event.key === 'Enter' && !popsMenuByArrowKeys);
  };
  const accepted = (event) => event.isTrusted && !event.defaultPrevented;
  const consume = () => {
    const select = focusing;
    forget();
    if (usable(select) && !select.matches(':open')) prepare(select);
  };
  const onPendingFocus = (event) => {
    if (focusing && event.isTrusted && event.composedPath()[0] === focusing) consume();
  };
  const reaches = (select, node) => {
    for (let current = select; current; current = current.getRootNode().host) {
      if (current === node) return true;
    }
    return false;
  };
  const redirected = (event) => event.relatedTarget === null && departing !== null
    && pressing !== null && !pressing.defaultPrevented && pressing.eventPhase === Event.NONE
    && (event.type === 'focusout' || event.type === 'DOMFocusOut') && event.composedPath()[0] === departing;
  const onPendingDeparture = (event) => {
    if (!focusing || !event.isTrusted) return;
    if ((event.relatedTarget && reaches(focusing, event.relatedTarget)) || redirected(event)) consume();
  };
  const forget = () => {
    if (!focusing) return;
    unbind(pendingListeners);
    focusing = null;
    departing = null;
    pressing = null;
    pendingListeners = [];
  };
  const awaitFocus = (select, press) => {
    focusing = select;
    departing = focused();
    pressing = press;
    pendingListeners = bind(scopes(select).flatMap((target) => [
      ...refocusTypes.map((type) => [target, type, onPendingFocus]),
      ...(target === select ? [] : departureTypes.map((type) => [target, type, onPendingDeparture])),
    ]));
    setTimeout(() => {
      if (focusing === select) forget();
    });
  };
  const onMouseDown = (event) => {
    if (!accepted(event)) return;
    settle();
    forget();
    const select = event.button === 0 ? eligible(event) : null;
    if (!select) schedule();
    else if (select.matches(':focus')) prepare(select);
    else awaitFocus(select, event);
  };
  const onKeyDown = (event) => {
    if (!accepted(event)) return;
    settle();
    forget();
    const select = eligible(event);
    if (select && opensPicker(event, select)) prepare(select);
    else schedule();
  };
  const onActivity = (event) => {
    if (event.isTrusted) schedule();
  };
  const releaseActive = () => {
    if (active) release(active);
  };
  const onPageHide = (event) => {
    if (event.isTrusted) releaseActive();
  };
  const measuredBefore = (record, event) => event.timeStamp <= record.prepared
    && innerWidth === record.viewport.width && innerHeight === record.viewport.height;
  const onResize = (event) => {
    if (event.isTrusted && event.target === window && active && !measuredBefore(active, event)) {
      releaseActive();
    }
  };
  const onVisibility = (event) => {
    if (event.isTrusted && document.hidden) releaseActive();
  };
  const listeners = [
    [window, 'mousedown', onMouseDown],
    [window, 'keydown', onKeyDown],
    [window, 'focus', onPendingFocus],
    ...departureTypes.map((type) => [window, type, onPendingDeparture]),
    ...refocusTypes.map((type) => [window, type, onRefocus]),
    ...departureTypes.map((type) => [window, type, onDeparture]),
    ...['mouseup', 'click', 'keyup', 'change', 'focusout'].map((type) => [window, type, onActivity]),
    [window, 'pagehide', onPageHide],
    [window, 'resize', onResize],
  ];
  const attachedHere = (node) => node.isConnected && node.ownerDocument === document;
  const observer = new MutationObserver(() => install());
  const install = () => {
    if (active && !attachedHere(active.select)) release(active);
    if (focusing && !attachedHere(focusing)) forget();
    for (const [target, type, listener] of listeners) target.addEventListener(type, listener, true);
    document.addEventListener('visibilitychange', onVisibility, true);
    document.garconSelectPicker = install;
    observer.observe(document, { childList: true });
  };
  window.garconSelectPickerInstall = install;
  install();
}";

fn source() -> String {
    format!("({SELECT_PICKER_FUNCTION})({});", cfg!(target_os = "macos"))
}

pub(super) fn initialization() -> String {
    format!(
        "void (Object.getOwnPropertyDescriptor(document, 'garconSelectPicker') || ({SELECT_PICKER_FUNCTION})({}));",
        cfg!(target_os = "macos")
    )
}

const REGISTRATION: &str = "Page.addScriptToEvaluateOnNewDocument";

fn registration_params(world: &str) -> serde_json::Value {
    json!({"source": source(), "worldName": world, "runImmediately": true})
}

pub(super) fn register(connection: &CdpConnection, session: Option<&str>, world: &str) {
    connection.notify(session, REGISTRATION, registration_params(world));
}

pub(super) fn register_tracked(
    connection: &Rc<CdpConnection>,
    session: &str,
    world: &str,
) -> impl Future<Output = Result<(), CdpError>> + 'static {
    let reply =
        connection.send_until_reply(Some(session), REGISTRATION, registration_params(world));
    async move { reply.await.map(drop) }
}
