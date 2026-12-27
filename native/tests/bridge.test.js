import { expect, test } from 'bun:test';
import { runInNewContext } from 'node:vm';

const bridge = await Bun.file(new URL('../src-tauri/bridge.js', import.meta.url)).text();
const iosHost = await Bun.file(new URL('../src-tauri/src/ios_webview.rs', import.meta.url)).text();
const platform = await Bun.file(new URL('../src-tauri/src/platform.rs', import.meta.url)).text();

function fixture(hidden = false, childFrame = false, options = {}) {
  const { singleWebview = false, origin = 'https://selected.test/mount/', devOrigin = null } = options;
  const destinations = [];
  const messages = [];
  const window = new EventTarget();
  const location = new URL(origin);
  window.top = childFrame ? {} : window;
  window.webkit = { messageHandlers: { garconKeyboard: { postMessage: value => messages.push(value) } } };
  window.location = {
    assign: url => destinations.push(url),
    origin: location.origin,
    protocol: location.protocol,
    hostname: location.hostname,
    port: location.port,
  };
  runInNewContext(`${bridge}(${hidden}, ${singleWebview}, ${JSON.stringify(devOrigin)});`, { window });
  return {
    window, destinations, messages,
    publish(detail) { window.dispatchEvent(Object.assign(new Event('garcon-titlebar-state'), { detail })); },
  };
}

test('desktop bridge exposes only fixed chooser and titlebar requests on the top frame', () => {
  const { window, destinations } = fixture();
  const host = window.__GARCON_NATIVE__;
  expect(Object.isFrozen(host)).toBe(true);
  expect(Object.isFrozen(host.titlebar)).toBe(true);
  expect(Object.isFrozen(host.lifecycle)).toBe(true);
  expect('keyboard' in host).toBe(false);
  host.requestServerChooser();
  host.titlebar.requestHidden(true);
  host.titlebar.requestHidden(false);
  host.lifecycle.requestReload('https://ignored.test/');
  host.lifecycle.reportReady();
  expect(destinations).toEqual(['garcon-host://switch-server/', 'garcon-host://hide-titlebar/', 'garcon-host://show-titlebar/', 'garcon-host://reload-server/', 'garcon-host://page-ready/']);
  expect(() => host.titlebar.requestHidden('yes')).toThrow('Expected titlebar visibility');
  expect(fixture(false, true).window.__GARCON_NATIVE__).toBeUndefined();
});

test('iOS bridge exposes chooser and lifecycle without desktop titlebar controls', () => {
  const { window, destinations } = fixture(false, false, { singleWebview: true });
  const host = window.__GARCON_NATIVE__;
  expect(Object.isFrozen(host)).toBe(true);
  expect(Object.isFrozen(host.lifecycle)).toBe(true);
  expect('titlebar' in host).toBe(false);
  expect(host.version).toBe(1);
  host.requestServerChooser();
  host.lifecycle.requestReload();
  host.lifecycle.reportReady();
  expect(destinations).toEqual([
    'garcon-host://switch-server/', 'garcon-host://reload-server/', 'garcon-host://page-ready/',
  ]);
  expect(fixture(false, true, { singleWebview: true }).window.__GARCON_NATIVE__).toBeUndefined();
});

test('iOS keyboard bridge deduplicates activation transitions and validates input', () => {
  const { window, destinations, messages } = fixture(false, false, { singleWebview: true });
  const keyboard = window.__GARCON_NATIVE__.keyboard;
  expect(Object.isFrozen(keyboard)).toBe(true);
  keyboard.setSteerShortcutActive(false);
  keyboard.setSteerShortcutActive(true);
  keyboard.setSteerShortcutActive(true);
  keyboard.setSteerShortcutActive(false);
  keyboard.setSteerShortcutActive(false);
  keyboard.setSteerShortcutActive(true);
  expect(messages).toEqual(['on', 'off', 'on']);
  expect(destinations).toEqual([]);
  expect(() => keyboard.setSteerShortcutActive('yes')).toThrow('Expected keyboard shortcut state');
});

test('bridge handler name and navigation sentinels match the Rust host constants', () => {
  expect(iosHost).toContain('const KEYBOARD_MESSAGE_HANDLER: &str = "garconKeyboard";');
  expect(bridge).toContain('messageHandlers?.garconKeyboard?.postMessage');
  for (const [name, url] of [
    ['CHOOSER_REQUEST', 'garcon-host://switch-server/'],
    ['RELOAD_REQUEST', 'garcon-host://reload-server/'],
    ['READY_REQUEST', 'garcon-host://page-ready/'],
  ]) {
    expect(platform).toContain(`pub(crate) const ${name}: &str = "${url}";`);
    expect(bridge).toContain(`window.location.assign('${url}')`);
  }
  expect(platform).not.toContain('steer-shortcut-on');
  expect(platform).not.toContain('steer-shortcut-off');
});

test('Rust steering event matches the live web receiver and unsubscribe behavior', async () => {
  const { subscribeNativeKeyboard } = await import('../../web/src/lib/native/native-keyboard.ts');
  const { window } = fixture(false, false, { singleWebview: true });
  const eventSource = iosHost.match(/const STEER_EVENT: &str = "([^"]+)";/)?.[1];
  expect(eventSource).toBeDefined();
  let deliveries = 0;
  const unsubscribe = subscribeNativeKeyboard(window, () => { deliveries++; });
  runInNewContext(eventSource, { window, CustomEvent });
  expect(deliveries).toBe(1);
  unsubscribe();
  runInNewContext(eventSource, { window, CustomEvent });
  expect(deliveries).toBe(1);
});

test('iOS bridge never activates on bundled or exact development launcher origins', () => {
  for (const origin of [
    'tauri://localhost/', 'tauri://localhost/index.html',
    'http://tauri.localhost/', 'https://tauri.localhost/index.html',
  ]) {
    const page = fixture(false, false, { singleWebview: true, origin });
    expect(page.window.__GARCON_NATIVE__, origin).toBeUndefined();
  }
  const development = fixture(false, false, {
    singleWebview: true,
    origin: 'http://127.0.0.1:1430/',
    devOrigin: 'http://127.0.0.1:1430',
  });
  expect(development.window.__GARCON_NATIVE__).toBeUndefined();
});

test('iOS launcher origin checks do not suppress remote deployments or lookalikes', () => {
  for (const origin of [
    'https://tauri.localhost.evil.test/', 'tauri://localhost.evil.test/',
    'http://127.0.0.1:1431/', 'https://127.0.0.1:1430/', 'http://localhost:1430/',
  ]) {
    const page = fixture(false, false, {
      singleWebview: true, origin, devOrigin: 'http://127.0.0.1:1430',
    });
    expect(page.window.__GARCON_NATIVE__, origin).toBeDefined();
    expect(page.window.__GARCON_NATIVE__.titlebar).toBeUndefined();
  }
});

test('titlebar subscriptions report host state, failures and cleanup without optimistic changes', () => {
  const page = fixture(true);
  const snapshots = [];
  const titlebar = page.window.__GARCON_NATIVE__.titlebar;
  const unsubscribe = titlebar.subscribe(value => snapshots.push(value));
  expect(snapshots).toEqual([{ hidden: true, failed: false }]);
  titlebar.requestHidden(false);
  expect(snapshots).toHaveLength(1);
  page.publish({ hidden: true, failed: true });
  page.publish({ hidden: false, failed: false });
  page.publish({ hidden: 'false', failed: false });
  expect(snapshots).toEqual([
    { hidden: true, failed: false }, { hidden: true, failed: true }, { hidden: false, failed: false },
  ]);
  expect(Object.isFrozen(snapshots[2])).toBe(true);
  unsubscribe();
  page.publish({ hidden: true, failed: false });
  expect(snapshots).toHaveLength(3);
  const current = [];
  titlebar.subscribe(value => current.push(value))();
  expect(current).toEqual([{ hidden: true, failed: false }]);
});
