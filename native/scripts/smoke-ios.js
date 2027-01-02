import assert from 'node:assert/strict';
import { cp, mkdir, mkdtemp, rm } from 'node:fs/promises';
import { resolve } from 'node:path';
import { recordSmoke } from './smoke-recording.js';
import { bundleId, findSimulatorApp, validateSimulatorApp } from './ios-app.js';
import { artifacts, PageLoads, run, runSwiftTests, runUITest, simctl, withSimulators } from './ios-simulator.js';

const root = resolve(import.meta.dir, '..');
const app = findSimulatorApp(root);

await validateSimulatorApp(app);
await mkdir(artifacts, { recursive: true });
const cwd = await mkdtemp(resolve(artifacts, 'launcher-'));
try {
  await cp(resolve(root, 'tests/ios'), cwd, { recursive: true });
  await run(cwd, 'xcodegen', 'generate');
  await withSimulators(async (device, family) => {
    await simctl('uninstall', device, bundleId);
    await simctl('install', device, app);
    await using _ = recordSmoke(family.toLowerCase(), device);
    await exerciseLauncher(device, family);
  });
} finally {
  await rm(cwd, { recursive: true, force: true }).catch(() => {});
}

async function exerciseLauncher(device, family) {
  const isIPad = family === 'iPad';
  const pages = new PageLoads();
  const held = new Set();
  const hold = () => {
    const position = pages.shown.length;
    if (held.has(position)) return false;
    held.add(position);
    console.log(`HOLD ${family} load ${position}`);
    return true;
  };
  const server = Bun.serve({
    hostname: '127.0.0.1', port: 0, idleTimeout: 0,
    fetch(request) {
      const path = new URL(request.url).pathname;
      if (path === '/requests') return pages.answer(request);
      if (path !== '/mount/') return new Response(null, { status: 404 });
      const label = ['Reload fixture', 'Return from reload'][pages.shown.length] ?? 'Restored fixture';
      pages.add(label);
      if (hold()) return new Promise(() => {});
      return new Response(`<meta name="viewport" content="width=device-width"><button hidden>${label}</button>
        <a href="https://docs.example.test/guide" target="_blank">External guide</a>
        <input type="file" aria-label="Select fixture file">
        <button hidden id="close">Close window</button>
        <input id="paste-field" aria-label="Paste field" autocomplete="off" autocapitalize="off" spellcheck="false">
        <button id="copy-fixture">Copy fixture text</button>
        <button id="copy-status">Clipboard not copied</button>
        <button id="steer-on">Start steering</button>
        <button id="steer-status">Steer off</button>
        <button id="paste-status">Paste idle</button>
        <button id="check-status">Unchecked</button>
        <script type="module">
          const host = window.__GARCON_NATIVE__;
          if (host.version !== 1 || host.titlebar || !host.keyboard
            || typeof host.closeWindow !== '${isIPad ? 'function' : 'undefined'}'
            || typeof host.keyboard.setSteerShortcutActive !== 'function'
            || typeof host.keyboard.paste !== 'function') throw Error('Invalid native bridge');
          if (window.__TAURI_INTERNALS__ !== undefined || window.ipc !== undefined) throw Error('Unexpected IPC');
          const button = document.querySelector('button');
          button.hidden = false;
          button.onclick = () => {
            if (button.textContent === 'Reload fixture') return host.lifecycle.requestReload();
            if (host.closeWindow) {
              const close = document.querySelector('#close');
              close.onclick = host.closeWindow;
              close.hidden = false;
            }
            host.requestServerChooser();
          };
          const show = (id, label) => { document.getElementById(id).textContent = label; };
          const keyboard = window.webkit.messageHandlers.garconKeyboard;
          const answered = (callback) => {
            window.addEventListener('garcon-native-keyboard-env', callback, { once: true });
            keyboard.postMessage('environment');
          };
          const copied = 'fixture clipboard text';
          const field = document.querySelector('#paste-field');
          let pasted = 0;
          const askPasteAgain = (next) => {
            host.keyboard.paste();
            answered(next);
          };
          document.querySelector('#copy-fixture').onclick = () => {
            field.value = copied;
            field.focus();
            field.setSelectionRange(0, copied.length);
            show('copy-status', document.execCommand('copy') ? 'Clipboard copied' : 'Clipboard copy refused');
            field.value = '';
          };
          field.addEventListener('keydown', (event) => {
            if (!event.ctrlKey || event.metaKey || event.altKey || event.shiftKey) return;
            if (event.key === 'Enter') show('steer-status', 'Steer leaked to the page');
            if (event.key.toLowerCase() !== 'v') return;
            event.preventDefault();
            show('paste-status', 'Paste requested');
            host.keyboard.paste();
          });
          field.addEventListener('paste', () => {
            pasted += 1;
            show('paste-status', 'Pasted ' + pasted);
            if (pasted !== 1) return;
            askPasteAgain(() => setTimeout(() => askPasteAgain(() => show('check-status', 'Paste checked')), 300));
          });
          document.querySelector('#steer-on').onclick = () => {
            host.keyboard.setSteerShortcutActive(true);
            answered(() => show('steer-status', 'Steer on'));
          };
          let steered = 0;
          window.addEventListener('garcon-native-key', (event) => {
            if (event.detail?.action !== 'steer-or-submit') return;
            steered += 1;
            show('steer-status', 'Steered ' + steered);
            askPasteAgain(() => show('check-status', 'Steer checked'));
          });
        </script>`, { headers: { 'Content-Type': 'text/html', 'Cache-Control': 'no-store' } });
    },
  });
  const gateway = Bun.serve({
    hostname: '127.0.0.1', port: 0, idleTimeout: 0,
    fetch: () => {
      const status = pages.shown.includes(502) ? 503 : 502;
      pages.add(status);
      if (hold()) return new Promise(() => {});
      return new Response('Gateway unavailable', { status });
    },
  });
  const stalled = Bun.serve({
    hostname: '127.0.0.1', port: 0,
    idleTimeout: 0,
    fetch: () => new Promise(() => {}),
  });
  try {
    await runUITest(cwd, device, 'LauncherTests', resolve(artifacts, `ios-${family}.xcresult`), {
      fixtureURL: `http://127.0.0.1:${server.port}/mount/`,
      requestsURL: `http://127.0.0.1:${server.port}/requests`,
      failureURL: `http://127.0.0.1:${gateway.port}/failure/`,
      isIPad: String(isIPad),
      stalledURL: `http://127.0.0.1:${stalled.port}/`,
    });
    console.log(`LOADS ${family} ${pages.loads}`);
    assert.deepEqual(pages.loads, ['Reload fixture', 'Return from reload', 'Restored fixture', 502, 503, 'Restored fixture'],
      'Every connection must load its page exactly once');
  } finally {
    gateway.stop(true);
    stalled.stop(true);
    server.stop(true);
  }
}
