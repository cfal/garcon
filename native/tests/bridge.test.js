import { expect, test } from 'bun:test';
import { Window } from 'happy-dom';
import { runInNewContext } from 'node:vm';

const bridge = await Bun.file(new URL('../shared/bridge/bridge.js', import.meta.url)).text();
const iosHost = await Bun.file(new URL('../src-tauri/src/ios_webview/mod.rs', import.meta.url)).text();
const androidPolicy = await Bun.file(new URL('../android/app/src/main/kotlin/com/garconcode/garcon/policy/NavigationPolicy.kt', import.meta.url)).text();
const platform = await Bun.file(new URL('../src-tauri/src/platform.rs', import.meta.url)).text();

function fixture({ childFrame = false, origin = 'https://selected.test/mount/', platform = 'desktop', canCloseWindow = platform === 'desktop', ...options } = {}) {
  const windowMessages = [];
  const destinations = [];
  const messages = [];
  const window = new EventTarget();
  const location = new URL(origin);
  window.top = childFrame ? {} : window;
  const policies = [];
  const colors = [];
  window.webkit = { messageHandlers: {
    garconWindow: { postMessage: value => windowMessages.push(value) },
    garconKeyboard: { postMessage: value => messages.push(value) },
    garconPointerPolicy: { postMessage: value => policies.push(JSON.parse(value)) },
  } };
  window.location = {
    assign: url => destinations.push(url),
    origin: location.origin,
    protocol: location.protocol,
    hostname: location.hostname,
    port: location.port,
  };
  if (platform === 'ios') window.webkit.messageHandlers.garconAppearance = { postMessage: value => colors.push(value) };
  if (platform === 'android') window.garconAppearance = { postMessage: value => colors.push(value) };
  runInNewContext(`${bridge}(${JSON.stringify({ platform, canCloseWindow, ...options })});`, { window });
  return {
    window, destinations, windowMessages, messages, policies, colors,
    publish(detail) { window.dispatchEvent(Object.assign(new Event('garcon-titlebar-state'), { detail })); },
  };
}

test('bridge exposes exactly the supported platform capabilities', () => {
  const base = ['version', 'requestServerChooser', 'lifecycle'];
  for (const [platform, canCloseWindow, members] of [
    ['desktop', true, ['closeWindow', 'titlebar']],
    ['desktop', false, ['titlebar']],
    ['ios', true, ['closeWindow', 'appearance', 'keyboard']],
    ['ios', false, ['appearance', 'keyboard']],
    ['android', true, ['appearance']],
  ]) {
    const { window } = fixture({ platform, canCloseWindow });
    expect(Object.keys(window.__GARCON_NATIVE__).sort()).toEqual([...base, ...members].sort());
  }
  expect(() => fixture({ platform: 'unknown' })).toThrow('Unsupported native bridge platform');
});

test('Android ignores the iOS launcher origin', () => {
  const { window } = fixture({ platform: 'android', origin: 'https://example.test/', launcherOrigin: 'https://example.test' });
  expect(window.__GARCON_NATIVE__.version).toBe(1);
});

test('Android captures the appearance handler before page scripts replace it', () => {
  const { window, colors } = fixture({ platform: 'android' });
  window.garconAppearance = null;
  delete window.webkit;
  window.__GARCON_NATIVE__.appearance.setBackgroundColor('#ABCDEF');
  expect(colors).toEqual(['#abcdef']);
});

test('desktop bridge exposes only fixed chooser and titlebar requests on the top frame', () => {
  const { window, destinations } = fixture();
  const host = window.__GARCON_NATIVE__;
  expect(Object.isFrozen(host)).toBe(true);
  expect(Object.isFrozen(host.titlebar)).toBe(true);
  expect(Object.isFrozen(host.lifecycle)).toBe(true);
  expect('keyboard' in host).toBe(false);
  expect('appearance' in host).toBe(false);
  host.requestServerChooser();
  host.titlebar.requestHidden(true);
  host.titlebar.requestHidden(false);
  host.lifecycle.requestReload('https://ignored.test/');
  host.lifecycle.reportReady();
  expect(destinations).toEqual(['garcon-host://switch-server/', 'garcon-host://hide-titlebar/', 'garcon-host://show-titlebar/', 'garcon-host://reload-server/', 'garcon-host://page-ready/']);
  expect(() => host.titlebar.requestHidden('yes')).toThrow('Expected titlebar visibility');
  expect(fixture({ childFrame: true }).window.__GARCON_NATIVE__).toBeUndefined();
});

test('iOS bridge exposes chooser and lifecycle without desktop titlebar controls', () => {
  const { window, destinations } = fixture({ platform: 'ios' });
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
  expect(fixture({ childFrame: true, platform: 'ios' }).window.__GARCON_NATIVE__).toBeUndefined();
});

test('iOS keyboard bridge deduplicates activation transitions and validates input', () => {
  const { window, destinations, messages } = fixture({ platform: 'ios' });
  const keyboard = window.__GARCON_NATIVE__.keyboard;
  expect(Object.isFrozen(keyboard)).toBe(true);
  keyboard.setSteerShortcutActive(false);
  keyboard.setSteerShortcutActive(true);
  keyboard.setSteerShortcutActive(true);
  keyboard.setSteerShortcutActive(false);
  keyboard.setSteerShortcutActive(false);
  keyboard.setSteerShortcutActive(true);
  expect(messages).toEqual(['environment', 'on', 'off', 'on']);
  expect(destinations).toEqual([]);
  expect(() => keyboard.setSteerShortcutActive('yes')).toThrow('Expected keyboard shortcut state');
});

test('bridge handler name and navigation sentinels match the Rust and Swift host constants', async () => {
  const swiftMessages = await Bun.file(new URL('../ios/Garcon/Session/BridgeMessage.swift', import.meta.url)).text();
  const swiftNavigation = await Bun.file(new URL('../ios/Garcon/Policy/NavigationPolicy.swift', import.meta.url)).text();
  for (const [key, name] of Object.entries({ KEYBOARD: 'garconKeyboard', APPEARANCE: 'garconAppearance', POINTER_POLICY: 'garconPointerPolicy', WINDOW: 'garconWindow' })) {
    expect(iosHost).toContain('const ' + key + '_MESSAGE_HANDLER: &str = "' + name + '";');
    expect(swiftMessages).toContain('"' + name + '"');
    expect(bridge).toContain(name);
  }
  expect(bridge).toContain('messageHandlers?.garconKeyboard?.postMessage');
  for (const [name, url] of [
    ['CLOSE_WINDOW_REQUEST', 'garcon-host://close-window/'],
    ['CHOOSER_REQUEST', 'garcon-host://switch-server/'],
    ['RELOAD_REQUEST', 'garcon-host://reload-server/'],
    ['READY_REQUEST', 'garcon-host://page-ready/'],
  ]) {
    expect(swiftNavigation).toContain('"' + url + '"');
    expect(androidPolicy.includes('"' + url + '"')).toBe(name !== 'CLOSE_WINDOW_REQUEST');
    expect(platform).toContain(`pub(crate) const ${name}: &str = "${url}";`);
    expect(bridge).toContain(`window.location.assign('${url}')`);
  }
  expect(platform).not.toContain('steer-shortcut-on');
  expect(platform).not.toContain('steer-shortcut-off');
});

test('Rust steering event matches the live web receiver and unsubscribe behavior', async () => {
  const { subscribeNativeKeyboard } = await import('../../web/src/lib/native/native-keyboard.ts');
  const { window } = fixture({ platform: 'ios' });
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

test('Swift steering event matches the live web receiver and unsubscribe behavior', async () => {
  const { subscribeNativeKeyboard } = await import('../../web/src/lib/native/native-keyboard.ts');
  const source = await Bun.file(new URL('../ios/Garcon/Session/BrowserSession.swift', import.meta.url)).text();
  const event = source.match(/dispatch\("([^"]+)", \["action": "([^"]+)"\]\)/);
  expect(event).toHaveLength(3);
  const { window } = fixture({ platform: 'ios' });
  let deliveries = 0;
  const unsubscribe = subscribeNativeKeyboard(window, () => { deliveries++; });
  runInNewContext(`window.dispatchEvent(new CustomEvent('${event[1]}', {detail: {action: '${event[2]}'}}))`, { window, CustomEvent });
  expect(deliveries).toBe(1);
  unsubscribe();
  runInNewContext(`window.dispatchEvent(new CustomEvent('${event[1]}', {detail: {action: '${event[2]}'}}))`, { window, CustomEvent });
  expect(deliveries).toBe(1);
});

test('iOS bridge never activates on bundled or exact development launcher origins', () => {
  for (const origin of [
    'tauri://localhost/', 'tauri://localhost/index.html',
    'http://tauri.localhost/', 'https://tauri.localhost/index.html',
  ]) {
    const page = fixture({ platform: 'ios', origin });
    expect(page.window.__GARCON_NATIVE__, origin).toBeUndefined();
  }
  const development = fixture({
    platform: 'ios',
    origin: 'http://127.0.0.1:1430/',
    launcherOrigin: 'http://127.0.0.1:1430',
  });
  expect(development.window.__GARCON_NATIVE__).toBeUndefined();
});

test('iOS launcher origin checks do not suppress remote deployments or lookalikes', () => {
  for (const origin of [
    'https://tauri.localhost.evil.test/', 'tauri://localhost.evil.test/',
    'http://127.0.0.1:1431/', 'https://127.0.0.1:1430/', 'http://localhost:1430/',
  ]) {
    const page = fixture({
      platform: 'ios', origin, launcherOrigin: 'http://127.0.0.1:1430',
    });
    expect(page.window.__GARCON_NATIVE__, origin).toBeDefined();
    expect(page.window.__GARCON_NATIVE__.titlebar).toBeUndefined();
  }
});

test('titlebar subscriptions report host state, failures and cleanup without optimistic changes', () => {
  const page = fixture({ titlebarHidden: true });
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

test.each([
  [true, 280],
  [false, 0],
  [false, 280],
])('iOS seeds hardwareConnected=%s before a live change with softwareHeight=%i', (connected, softwareHeight) => {
  const { window, messages } = fixture({ platform: 'ios', hardwareKeyboardConnected: connected });
  const { keyboard } = window.__GARCON_NATIVE__;
  const initial = keyboard.environment();
  expect(initial).toEqual({ hardwareConnected: connected, softwareHeight: 0 });
  expect(Object.isFrozen(initial)).toBe(true);
  const seen = [];
  const unsubscribe = keyboard.subscribeEnvironment(snapshot => seen.push(snapshot));
  expect(seen).toEqual([initial]);
  expect(messages).toEqual(['environment']);
  const detail = { hardwareConnected: !connected, softwareHeight };
  window.dispatchEvent(Object.assign(new Event('garcon-native-keyboard-env'), { detail }));
  expect(seen).toEqual([initial, detail]);
  expect(keyboard.environment()).toBe(seen[1]);
  unsubscribe();
});

test('iOS keyboard environment publishes frozen validated snapshots until unsubscribed', () => {
  const { window } = fixture({ platform: 'ios' });
  const { keyboard } = window.__GARCON_NATIVE__;
  const emit = detail => window.dispatchEvent(Object.assign(new Event('garcon-native-keyboard-env'), { detail }));
  const seen = [];
  const unsubscribe = keyboard.subscribeEnvironment(snapshot => seen.push(snapshot));
  expect(seen).toEqual([{ hardwareConnected: false, softwareHeight: 0 }]);
  expect(seen[0]).toBe(keyboard.environment());
  expect(Object.isFrozen(seen[0])).toBe(true);
  emit(null);
  emit({ hardwareConnected: 1, softwareHeight: 300 });
  for (const softwareHeight of [-1, NaN, Infinity, '4']) emit({ hardwareConnected: true, softwareHeight });
  emit({ hardwareConnected: true, softwareHeight: 301.6 });
  expect(seen.length).toBe(2);
  expect(seen[1]).toEqual({ hardwareConnected: true, softwareHeight: 302 });
  expect(Object.isFrozen(seen[1])).toBe(true);
  unsubscribe();
  emit({ hardwareConnected: false, softwareHeight: 1e20 });
  expect(seen.length).toBe(2);
  expect(keyboard.environment()).toEqual({ hardwareConnected: false, softwareHeight: 0xffffffff });
});

test('iOS pointer policy filters and caps rectangles and bounds menu suppression', () => {
  const { window, policies } = fixture({ platform: 'ios' });
  const { keyboard } = window.__GARCON_NATIVE__;
  const rect = { x: -1, y: 2, width: 3, height: 4 };
  keyboard.setPointerPolicy(undefined);
  keyboard.setPointerPolicy([null, { ...rect, width: 0 }, { ...rect, height: -1 }, { ...rect, x: Infinity }, rect]);
  keyboard.setPointerPolicy([rect]);
  expect(policies).toEqual([{ type: 'rects', rects: [[-1, 2, 3, 4]] }]);
  keyboard.setPointerPolicy(Array(70).fill(rect));
  expect(policies[1].rects).toHaveLength(64);
  keyboard.setPointerPolicy([]);
  expect(policies[2]).toEqual({ type: 'rects', rects: [] });
  for (const duration of [NaN, Infinity, 0, -1, '500', 0.2, 99.7, 2000]) keyboard.suppressContextMenu(duration);
  keyboard.suppressContextMenu();
  expect(policies.slice(3)).toEqual([1, 100, 1000, 1000].map(durationMs => ({ type: 'suppressMenu', durationMs })));
});

test('iOS pointer policy resets once and allows the previous regions to be published again', () => {
  const { window, policies } = fixture({ platform: 'ios' });
  const { keyboard } = window.__GARCON_NATIVE__;
  const regions = [{ x: 1, y: 2, width: 3, height: 4 }];
  keyboard.setPointerPolicy(regions);
  keyboard.setPointerPolicy(null);
  keyboard.setPointerPolicy(null);
  keyboard.setPointerPolicy(regions);
  expect(policies).toEqual([
    { type: 'rects', rects: [[1, 2, 3, 4]] },
    { type: 'rects', rects: null },
    { type: 'rects', rects: [[1, 2, 3, 4]] },
  ]);
});

test('iOS appearance accepts only six hex digits and deduplicates normalized colors', () => {
  const { window, colors } = fixture({ platform: 'ios' });
  const { appearance } = window.__GARCON_NATIVE__;
  expect(Object.isFrozen(appearance)).toBe(true);
  for (const value of [null, 123, '#fff', '#001122ff', 'abcdef', '#ggff00', '#ABCdef', '#abcdef', '#000000']) {
    appearance.setBackgroundColor(value);
  }
  expect(colors).toEqual(['#abcdef', '#000000']);
});

test('native secondary clicks dispatch a DOM context menu at the hit target with body fallback', async () => {
  const window = new Window({ url: 'https://selected.test/' });
  try {
    const { document, MouseEvent } = window;
    const target = document.createElement('button');
    document.body.append(target);
    document.elementFromPoint = (x, y) => x === 12 && y === 34 ? target : null;
    const events = [];
    document.addEventListener('contextmenu', event => events.push(event));
    runInNewContext(`${bridge}({ platform: 'ios' });`, { window, document, MouseEvent });
    const click = detail => window.dispatchEvent(new window.CustomEvent('garcon-native-contextmenu', { detail }));
    click({ x: NaN, y: 34 });
    click({ x: 12, y: Infinity });
    click({ x: 12, y: 34, ctrlKey: true, shiftKey: true });
    click({ x: 0, y: 0, altKey: true, metaKey: true });
    expect(events.length).toBe(2);
    expect(events[0]).toBeInstanceOf(MouseEvent);
    expect(events[0].target).toBe(target);
    expect(events[0].view).toBe(window);
    expect(events[0]).toMatchObject({
      bubbles: true, composed: true, cancelable: true, button: 2, buttons: 2,
      clientX: 12, clientY: 34, screenX: 12, screenY: 34,
      ctrlKey: true, shiftKey: true, altKey: false, metaKey: false,
    });
    expect(events[1].target).toBe(document.body);
    expect(events[1]).toMatchObject({ altKey: true, metaKey: true });
  } finally { await window.happyDOM.close(); }
});

test('close window is available to desktop and iPad remote pages only', () => {
  for (const options of [{}, { platform: 'ios', canCloseWindow: true }]) {
    const { window, destinations, windowMessages } = fixture(options);
    expect(window.__GARCON_NATIVE__.version).toBe(1);
    window.__GARCON_NATIVE__.closeWindow();
    expect(destinations).toEqual(options.platform === 'ios' ? [] : ['garcon-host://close-window/']);
    expect(windowMessages).toEqual(options.platform === 'ios' ? ['close'] : []);
    expect(fixture({ ...options, childFrame: true }).window.__GARCON_NATIVE__).toBeUndefined();
  }
  expect(fixture({ platform: 'ios' }).window.__GARCON_NATIVE__.closeWindow).toBeUndefined();
  expect(fixture({ platform: 'ios', canCloseWindow: true, origin: 'tauri://localhost/' }).window.__GARCON_NATIVE__).toBeUndefined();
});

test('an unavailable iPad close handler can be retried', () => {
  const { window, windowMessages } = fixture({ platform: 'ios', canCloseWindow: true });
  const handlers = window.webkit.messageHandlers;
  const handler = handlers.garconWindow;
  delete handlers.garconWindow;
  expect(() => window.__GARCON_NATIVE__.closeWindow()).toThrow('Window close is unavailable.');
  handlers.garconWindow = handler;
  window.__GARCON_NATIVE__.closeWindow();
  expect(windowMessages).toEqual(['close']);
});
