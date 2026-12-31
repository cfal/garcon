import { expect, test } from 'bun:test';
import { readFileSync } from 'node:fs';
import { Window } from 'happy-dom';

const read = path => readFileSync(new URL(path, import.meta.url), 'utf8');
const config = JSON.parse(read('../src-tauri/tauri.conf.json'));

test('only the bundled launcher receives narrowly enumerated native permissions', () => {
  const capability = JSON.parse(read('../src-tauri/capabilities/launcher.json'));
  expect(config.identifier).toBe('com.garconcode.garcon');
  expect(config.version).toBe('../../package.json');
  expect(config.build.frontendDist).toBe('../dist');
  expect(config.app.withGlobalTauri).toBe(false);
  expect(config.app.security.capabilities).toEqual(['launcher']);
  expect(capability.remote).toBeUndefined();
  expect(capability.local).toBe(true);
  expect(capability.windows).toEqual(['main', 'ios-*']);
  expect(capability.permissions).toEqual(['allow-server-choices', 'allow-connect-server', 'allow-cancel-chooser', 'allow-remove-recent', 'allow-retry-connection', 'allow-cancel-connection', 'allow-show-connection']);
  expect(read('../src-tauri/build.rs')).toContain('AppManifest::new().commands');
});

test('remote bridge uses host navigation requests, without native command permission', () => {
  const bridge = read('../shared/bridge/bridge.js');
  expect(bridge).toContain("window.location.assign('garcon-host://switch-server/')");
  expect(bridge).not.toContain('invoke');
  expect(bridge).not.toContain('connect_server');
  const host = read('../src-tauri/src/host.rs');
  expect(host).toContain('host.request_chooser(Some(id)');
  expect(host).toContain('include_str!("../../shared/bridge/bridge.js")');
  expect(host).toMatch(/"platform":\s*"desktop"/);
  expect(host).toMatch(/"titlebarHidden":\s*server.titlebar_hidden/);
  expect(host).toMatch(/"canCloseWindow":\s*true/);
});

test('launcher viewport and short landscape layout preserve native safe-area backgrounds', () => {
  expect(read('../src/index.html')).not.toContain('viewport-fit=cover');
  const css = read('../src/launcher.css');
  expect(css).toContain('body { margin: 0; min-height: 100dvh; overflow-y: auto; }');
  expect(css).toContain('@media (pointer: coarse) and (max-height: 500px)');
});

test('server pages retain browser file drag and drop instead of native path events', () => {
  for (const owner of ['host.rs', 'lib.rs']) {
    expect(read(`../src-tauri/src/${owner}`)).toContain('.disable_drag_drop_handler()');
  }
});

test('desktop chrome keeps controls without custom recovery hotkeys or a reload dialog', () => {
  const chrome = read('../src-tauri/src/chrome.rs');
  expect(chrome).toContain('window.hide_menu()?');
  expect(chrome).not.toContain('connect_key_press_event');
  expect(chrome).toContain('header.set_show_close_button(true)');
  expect(chrome).toContain('"Open server"');
  expect(read('../src-tauri/src/lib.rs')).toContain('chrome::show_initial(');
  expect(read('../src-tauri/src/host.rs')).toContain('chrome::prepare(');
  const host = read('../src-tauri/src/host.rs');
  expect(host).not.toContain('CmdOrCtrl');
  expect(host).not.toContain('acknowledged');
  expect(host).toMatch(/^#\[tauri::command\]\r?\n(?:pub(?:\([^)]*\))? )?async fn connect_server\(/m);
  expect(host).toContain('.focused(cfg!(target_os = "linux"))');
  expect(chrome).toContain('window.as_ref().set_focus()');
});

function withPlist(name, check) {
  return async () => {
    const window = new Window();
    try {
      const plist = new window.DOMParser().parseFromString(read(name), 'application/xml');
      check(plist.querySelector('plist > dict'));
    } finally { await window.happyDOM.close(); }
  };
}

function following(dict, key, type) {
  const entries = [...dict.children];
  const index = entries.findIndex(entry => entry.tagName === 'key' && entry.textContent === key);
  expect(index, key).toBeGreaterThanOrEqual(0);
  const value = entries[index + 1];
  expect(value?.tagName, key).toBe(type);
  return value;
}

for (const path of ['../src-tauri/Info.plist', '../ios/Config/Info.plist']) {
  test('Apple HTTP allowance is limited to WebView content in ' + path, withPlist(path, dict => {
    const transport = following(dict, 'NSAppTransportSecurity', 'dict');
    expect(transport.children.length).toBe(2);
    following(transport, 'NSAllowsArbitraryLoadsInWebContent', 'true');
    following(dict, 'ITSAppUsesNonExemptEncryption', 'false');
  }));
}
