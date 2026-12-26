((titlebarHidden, singleWebview = false, devOrigin = null) => {
  if (window.top !== window) return;
  const localLauncher = window.location.protocol === 'tauri:'
    ? window.location.hostname === 'localhost' && window.location.port === ''
    : (window.location.protocol === 'http:' || window.location.protocol === 'https:')
      && window.location.hostname === 'tauri.localhost' && window.location.port === '';
  if (singleWebview && (localLauncher || (devOrigin !== null && window.location.origin === devOrigin))) return;
  let titlebarSnapshot = Object.freeze({ hidden: titlebarHidden, failed: false });
  const titlebarListeners = new Set();
  window.addEventListener('garcon-titlebar-state', ({ detail }) => {
    if (typeof detail?.hidden !== 'boolean' || typeof detail?.failed !== 'boolean') return;
    titlebarSnapshot = Object.freeze({ hidden: detail.hidden, failed: detail.failed });
    for (const listener of titlebarListeners) listener(titlebarSnapshot);
  });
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
  if (singleWebview) {
    let steerShortcutActive = false;
    host.keyboard = Object.freeze({
      setSteerShortcutActive(active) {
        if (typeof active !== 'boolean') throw new TypeError('Expected keyboard shortcut state');
        if (active === steerShortcutActive) return;
        steerShortcutActive = active;
        window.location.assign(active
          ? 'garcon-host://steer-shortcut-on/'
          : 'garcon-host://steer-shortcut-off/');
      },
    });
  }
  if (!singleWebview) {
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
