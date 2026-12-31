import { expect, test } from 'bun:test';
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { Window } from 'happy-dom';

const read = path => readFileSync(new URL(path, import.meta.url), 'utf8');
const config = JSON.parse(read('../src-tauri/tauri.conf.json'));

test('only the bundled launcher receives narrowly enumerated native permissions', () => {
  const capability = JSON.parse(read('../src-tauri/capabilities/launcher.json'));
  expect(config.bundle.iOS).toBeUndefined();
  expect(config.identifier).toBe('com.garconcode.garcon');
  expect(config.version).toBe('../../package.json');
  expect(config.build.frontendDist).toBe('../dist');
  expect(config.app.withGlobalTauri).toBe(false);
  expect(config.app.security.capabilities).toEqual(['launcher']);
  expect(capability.remote).toBeUndefined();
  expect(capability.local).toBe(true);
  expect(capability.windows).toEqual(['main']);
  expect(capability.permissions).toEqual(['allow-server-choices', 'allow-connect-server', 'allow-cancel-chooser', 'allow-remove-recent', 'allow-retry-connection', 'allow-cancel-connection', 'allow-show-connection']);
  expect(read('../src-tauri/build.rs')).toContain('AppManifest::new().commands');
});

test('server pages retain browser file drag and drop instead of native path events', () => {
  for (const owner of ['host.rs', 'lib.rs']) {
    expect(read(`../src-tauri/src/${owner}`)).toContain('.disable_drag_drop_handler()');
  }
});

test('Apple HTTP allowance has exactly the WebView transport key and its WebContent allowance', async () => {
  const window = new Window();
  try {
    const plist = new window.DOMParser().parseFromString(read('../src-tauri/Info.plist'), 'application/xml');
    const entries = dict => [...dict.children].map(entry => entry.tagName === 'key' ? entry.textContent : entry.tagName);
    const root = plist.querySelector('plist > dict');
    expect(entries(root)).toEqual(['NSAppTransportSecurity', 'dict']);
    expect(entries(root.children[1])).toEqual(['NSAllowsArbitraryLoadsInWebContent', 'true']);
  } finally { await window.happyDOM.close(); }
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
    if (path === '../ios/Config/Info.plist') following(dict, 'ITSAppUsesNonExemptEncryption', 'false');
  }));
}

test('Tauri excludes mobile code except the desktop build guard', () => {
  const pattern = String.raw`target_os = "(ios|android)"|cfg(_attr|!)?\((any\(|not\()?mobile|mobile_entry_point|ios_|android_|IosWindowState|SingleWebview|objc2|jni`;
  const result = Bun.spawnSync(['git', 'grep', '-nE', pattern, '--', 'src-tauri', ':!src-tauri/Cargo.lock'], {
    cwd: fileURLToPath(new URL('../', import.meta.url)),
  });
  expect(result.exitCode).toBe(0);
  expect(result.stdout.toString().trim()).toMatch(/^src-tauri\/src\/lib\.rs:\d+:#\[cfg\(mobile\)\]$/);
  expect(read('../src-tauri/src/lib.rs')).toMatch(/#\[cfg\(mobile\)\]\r?\ncompile_error!\("The Tauri host is desktop only"\);/);
});
