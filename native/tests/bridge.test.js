import { expect, test } from 'bun:test';
import { Window } from 'happy-dom';
import { runInNewContext } from 'node:vm';

const bridge = await Bun.file(new URL('../shared/bridge/bridge.js', import.meta.url)).text();
const androidPolicy = await Bun.file(new URL('../android/app/src/main/kotlin/com/garconcode/garcon/policy/NavigationPolicy.kt', import.meta.url)).text();
const platform = await Bun.file(new URL('../src-tauri/src/platform.rs', import.meta.url)).text();

function fixture({ childFrame = false, platform = 'desktop', canCloseWindow = platform === 'desktop', ...options } = {}) {
  const windowMessages = [];
  const destinations = [];
  const messages = [];
  const window = new EventTarget();
  window.top = childFrame ? {} : window;
  const policies = [];
  const colors = [];
  window.webkit = { messageHandlers: {
    garconWindow: { postMessage: value => windowMessages.push(value) },
    garconKeyboard: { postMessage: value => messages.push(value) },
    garconPointerPolicy: { postMessage: value => policies.push(JSON.parse(value)) },
  } };
  window.location = { assign: url => destinations.push(url) };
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
    const { window, destinations } = fixture({ platform, canCloseWindow });
    const host = window.__GARCON_NATIVE__;
    expect(Object.keys(host).sort()).toEqual([...base, ...members].sort());
    expect(host.version).toBe(1);
    expect(Object.isFrozen(host)).toBe(true);
    expect(Object.isFrozen(host.lifecycle)).toBe(true);
    host.requestServerChooser();
    host.lifecycle.requestReload();
    host.lifecycle.reportReady();
    expect(destinations).toEqual([
      'garcon-host://switch-server/', 'garcon-host://reload-server/', 'garcon-host://page-ready/',
    ]);
    expect(fixture({ platform, canCloseWindow, childFrame: true }).window.__GARCON_NATIVE__).toBeUndefined();
  }
  expect(() => fixture({ platform: 'unknown' })).toThrow('Unsupported native bridge platform');
});

test('Android captures the appearance handler before page scripts replace it', () => {
  const { window, colors } = fixture({ platform: 'android' });
  window.garconAppearance = null;
  delete window.webkit;
  window.__GARCON_NATIVE__.appearance.setBackgroundColor('#ABCDEF');
  expect(colors).toEqual(['#abcdef']);
});

test('desktop bridge preserves titlebar ordering and validates requests', () => {
  const { window, destinations } = fixture();
  const host = window.__GARCON_NATIVE__;
  expect(Object.isFrozen(host.titlebar)).toBe(true);
  host.requestServerChooser();
  host.titlebar.requestHidden(true);
  host.titlebar.requestHidden(false);
  host.lifecycle.requestReload('https://ignored.test/');
  host.lifecycle.reportReady();
  expect(destinations).toEqual(['garcon-host://switch-server/', 'garcon-host://hide-titlebar/', 'garcon-host://show-titlebar/', 'garcon-host://reload-server/', 'garcon-host://page-ready/']);
  expect(() => host.titlebar.requestHidden('yes')).toThrow('Expected titlebar visibility');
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

test('iOS keyboard paste posts one message per call and carries no arguments or reply', () => {
  const { window, destinations, messages, windowMessages, policies } = fixture({ platform: 'ios' });
  const { keyboard } = window.__GARCON_NATIVE__;
  expect(keyboard.paste()).toBeUndefined();
  expect(keyboard.paste()).toBeUndefined();
  expect(messages).toEqual(['environment', 'paste', 'paste']);
  expect(Object.isFrozen(keyboard)).toBe(true);
  expect(destinations).toEqual([]);
  expect(windowMessages).toEqual([]);
  expect(policies).toEqual([]);
  for (const platform of ['desktop', 'android']) {
    expect(fixture({ platform }).window.__GARCON_NATIVE__.keyboard).toBeUndefined();
  }
});

test('iOS keyboard paste survives an app that has no keyboard handler', () => {
  const { window, messages } = fixture({ platform: 'ios' });
  delete window.webkit.messageHandlers.garconKeyboard;
  expect(() => window.__GARCON_NATIVE__.keyboard.paste()).not.toThrow();
  delete window.webkit;
  expect(() => window.__GARCON_NATIVE__.keyboard.paste()).not.toThrow();
  expect(messages).toEqual(['environment']);
});

test('navigation sentinels match desktop, Swift, Kotlin and bridge destinations', async () => {
  const swiftMessages = await Bun.file(new URL('../ios/Garcon/Session/BridgeMessage.swift', import.meta.url)).text();
  const swiftNavigation = await Bun.file(new URL('../ios/Garcon/Policy/NavigationPolicy.swift', import.meta.url)).text();
  for (const name of ['garconKeyboard', 'garconAppearance', 'garconPointerPolicy', 'garconWindow']) {
    expect(swiftMessages).toContain('"' + name + '"');
    expect(bridge).toContain(name);
  }
  expect(bridge).toContain('messageHandlers?.garconKeyboard?.postMessage');
  const { window, destinations } = fixture();
  const host = window.__GARCON_NATIVE__;
  host.closeWindow();
  host.requestServerChooser();
  host.lifecycle.requestReload();
  host.lifecycle.reportReady();
  const requests = [
    ['CLOSE_WINDOW_REQUEST', 'garcon-host://close-window/'],
    ['CHOOSER_REQUEST', 'garcon-host://switch-server/'],
    ['RELOAD_REQUEST', 'garcon-host://reload-server/'],
    ['READY_REQUEST', 'garcon-host://page-ready/'],
  ];
  expect(destinations).toEqual(requests.map(([, url]) => url));
  for (const [name, url] of requests) {
    expect(swiftNavigation).toContain('"' + url + '"');
    expect(androidPolicy.includes('"' + url + '"')).toBe(name !== 'CLOSE_WINDOW_REQUEST');
    expect(platform).toContain(`pub(crate) const ${name}: &str = "${url}";`);
  }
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
    window.__GARCON_NATIVE__.closeWindow();
    expect(destinations).toEqual(options.platform === 'ios' ? [] : ['garcon-host://close-window/']);
    expect(windowMessages).toEqual(options.platform === 'ios' ? ['close'] : []);
  }
  expect(fixture({ platform: 'ios' }).window.__GARCON_NATIVE__.closeWindow).toBeUndefined();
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
