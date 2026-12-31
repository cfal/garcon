(({ platform, titlebarHidden = false, canCloseWindow = false, hardwareKeyboardConnected = false, launcherOrigin = null } = {}) => {
  if (!['desktop', 'ios', 'android'].includes(platform)) throw new Error('Unsupported native bridge platform');
  if (window.top !== window) return;
  const localLauncher = window.location.protocol === 'tauri:'
    ? window.location.hostname === 'localhost' && window.location.port === ''
    : (window.location.protocol === 'http:' || window.location.protocol === 'https:')
      && window.location.hostname === 'tauri.localhost' && window.location.port === '';
  if (platform === 'ios' && (localLauncher || (launcherOrigin !== null && window.location.origin === launcherOrigin))) return;
  const host = {
    version: 1,
    requestServerChooser() {
      window.location.assign('garcon-host://switch-server/');
    },
    lifecycle: Object.freeze({
      requestReload() {
        window.location.assign('garcon-host://reload-server/');
      },
      reportReady() {
        window.location.assign('garcon-host://page-ready/');
      },
    }),
  };
  if (canCloseWindow && platform !== 'android') {
    host.closeWindow = () => {
      if (platform === 'ios') {
        const handler = window.webkit?.messageHandlers?.garconWindow;
        if (!handler) throw new Error('Window close is unavailable.');
        handler.postMessage('close');
      }
      else window.location.assign('garcon-host://close-window/');
    };
  }
  if (platform !== 'desktop') {
    const androidAppearance = window.garconAppearance;
    let lastColor;
    host.appearance = Object.freeze({
      setBackgroundColor(hex) {
        if (typeof hex !== 'string' || !/^#[0-9a-fA-F]{6}$/.test(hex)) return;
        const normalized = hex.toLowerCase();
        if (lastColor === normalized) return;
        lastColor = normalized;
        (platform === 'ios' ? window.webkit?.messageHandlers?.garconAppearance : androidAppearance)?.postMessage(normalized);
      },
    });
  }
  if (platform === 'ios') {
    let steerShortcutActive = false;
    let keyboardEnvSnapshot = Object.freeze({ hardwareConnected: Boolean(hardwareKeyboardConnected), softwareHeight: 0 });
    const keyboardEnvListeners = new Set();
    let lastRects;
    window.addEventListener('garcon-native-keyboard-env', ({ detail }) => {
      if (typeof detail?.hardwareConnected !== 'boolean' || !Number.isFinite(detail.softwareHeight) || detail.softwareHeight < 0) return;
      keyboardEnvSnapshot = Object.freeze({
        hardwareConnected: detail.hardwareConnected,
        softwareHeight: Math.min(0xffffffff, Math.round(detail.softwareHeight)),
      });
      for (const listener of keyboardEnvListeners) listener(keyboardEnvSnapshot);
    });
    window.addEventListener('garcon-native-contextmenu', ({ detail }) => {
      if (!Number.isFinite(detail?.x) || !Number.isFinite(detail.y)) return;
      const target = document.elementFromPoint?.(detail.x, detail.y) ?? document.body ?? document.documentElement;
      target?.dispatchEvent(new MouseEvent('contextmenu', {
        bubbles: true, cancelable: true, composed: true, view: window, button: 2, buttons: 2,
        clientX: detail.x, clientY: detail.y, screenX: detail.x, screenY: detail.y,
        ctrlKey: Boolean(detail.ctrlKey), altKey: Boolean(detail.altKey),
        shiftKey: Boolean(detail.shiftKey), metaKey: Boolean(detail.metaKey),
      }));
    });
    window.webkit?.messageHandlers?.garconKeyboard?.postMessage('environment');
    host.keyboard = Object.freeze({
      environment() { return keyboardEnvSnapshot; },
      subscribeEnvironment(listener) {
        listener(keyboardEnvSnapshot);
        keyboardEnvListeners.add(listener);
        return () => keyboardEnvListeners.delete(listener);
      },
      setPointerPolicy(rects) {
        if (rects !== null && !Array.isArray(rects)) return;
        const compact = [];
        for (const rect of rects ?? []) {
          if (!rect) continue;
          const { x, y, width, height } = rect;
          if (![x, y, width, height].every(Number.isFinite) || width <= 0 || height <= 0) continue;
          compact.push([x, y, width, height]);
          if (compact.length === 64) break;
        }
        const message = JSON.stringify({ type: 'rects', rects: rects === null ? null : compact });
        if (lastRects === message) return;
        lastRects = message;
        window.webkit?.messageHandlers?.garconPointerPolicy?.postMessage(message);
      },
      suppressContextMenu(durationMs = 1000) {
        if (!Number.isFinite(durationMs) || durationMs <= 0) return;
        durationMs = Math.max(1, Math.min(1000, Math.round(durationMs)));
        window.webkit?.messageHandlers?.garconPointerPolicy?.postMessage(JSON.stringify({ type: 'suppressMenu', durationMs }));
      },
      setSteerShortcutActive(active) {
        if (typeof active !== 'boolean') throw new TypeError('Expected keyboard shortcut state');
        if (active === steerShortcutActive) return;
        steerShortcutActive = active;
        window.webkit?.messageHandlers?.garconKeyboard?.postMessage(active ? 'on' : 'off');
      },
    });
  }
  if (platform === 'desktop') {
    let titlebarSnapshot = Object.freeze({ hidden: titlebarHidden, failed: false });
    const titlebarListeners = new Set();
    window.addEventListener('garcon-titlebar-state', ({ detail }) => {
      if (typeof detail?.hidden !== 'boolean' || typeof detail?.failed !== 'boolean') return;
      titlebarSnapshot = Object.freeze({ hidden: detail.hidden, failed: detail.failed });
      for (const listener of titlebarListeners) listener(titlebarSnapshot);
    });
    host.titlebar = Object.freeze({
      requestHidden(hidden) {
        if (typeof hidden !== 'boolean') throw new TypeError('Expected titlebar visibility');
        window.location.assign(hidden ? 'garcon-host://hide-titlebar/' : 'garcon-host://show-titlebar/');
      },
      subscribe(listener) {
        listener(titlebarSnapshot);
        titlebarListeners.add(listener);
        return () => titlebarListeners.delete(listener);
      },
    });
  }
  Object.defineProperty(window, '__GARCON_NATIVE__', {
    value: Object.freeze(host),
    writable: false,
    configurable: false,
  });
})
