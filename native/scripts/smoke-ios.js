import assert from 'node:assert/strict';
import { cp, mkdir, mkdtemp, rm } from 'node:fs/promises';
import { resolve } from 'node:path';
import { bundleId, findSimulatorApp, validateSimulatorApp } from './ios-app.js';
import { artifacts, run, runSwiftTests, runUITest, simctl, withSimulators } from './ios-simulator.js';

const root = resolve(import.meta.dir, '..');
const app = findSimulatorApp(root);

await validateSimulatorApp(app);
await mkdir(artifacts, { recursive: true });
const cwd = await mkdtemp(resolve(artifacts, 'launcher-'));
try {
  await cp(resolve(root, 'tests/ios'), cwd, { recursive: true });
  await run(cwd, 'xcodegen', 'generate');
  await withSimulators(async (device, family) => {
    await runSwiftTests(device, family);
    await simctl('uninstall', device, bundleId);
    await simctl('install', device, app);
    await exerciseLauncher(device, family);
  });
} finally {
  await rm(cwd, { recursive: true, force: true }).catch(() => {});
}

async function exerciseLauncher(device, family) {
  const isIPad = family === 'iPad';
  let visits = 0;
  const server = Bun.serve({
    hostname: '127.0.0.1', port: 0,
    fetch(request) {
      const path = new URL(request.url).pathname;
      if (path === '/requests') {
        return new Response(String(visits), { headers: { 'Cache-Control': 'no-store' } });
      }
      if (path !== '/mount/') return new Response(null, { status: 404 });
      const visit = visits++;
      const label = ['Reload fixture', 'Return from reload'][visit] ?? 'Restored fixture';
      return new Response(`<meta name="viewport" content="width=device-width"><button hidden>${label}</button>
        <a href="https://docs.example.test/guide" target="_blank">External guide</a>
        <input type="file" aria-label="Select fixture file">
        <button hidden id="close">Close window</button>
        <input id="paste-field" aria-label="Paste field" value="fixture clipboard text" autocomplete="off" autocapitalize="off" spellcheck="false">
        <button id="steer-on">Start steering</button>
        <button id="paste-status">Paste idle</button>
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
          const field = document.querySelector('#paste-field');
          const status = document.querySelector('#paste-status');
          const chord = (event, key) => event.ctrlKey && !event.metaKey && !event.altKey && !event.shiftKey
            && event.key.toLowerCase() === key;
          let pasted = 0;
          field.addEventListener('keydown', (event) => {
            if (chord(event, 'c')) {
              event.preventDefault();
              field.value = 'fixture clipboard text';
              field.select();
              status.textContent = document.execCommand('copy') ? 'Copied' : 'Copy refused';
              field.value = '';
            } else if (chord(event, 'v')) {
              event.preventDefault();
              field.value = '';
              host.keyboard.paste();
            }
          });
          field.addEventListener('paste', () => {
            pasted += 1;
            status.textContent = 'Pasted ' + pasted;
            host.keyboard.paste();
            setTimeout(() => host.keyboard.paste(), 1500);
          });
          document.querySelector('#steer-on').onclick = () => host.keyboard.setSteerShortcutActive(true);
          let steered = 0;
          window.addEventListener('garcon-native-key', (event) => {
            if (event.detail?.action !== 'steer-or-submit') return;
            steered += 1;
            status.textContent = 'Steered ' + steered;
            host.keyboard.paste();
          });
        </script>`, { headers: { 'Content-Type': 'text/html', 'Cache-Control': 'no-store' } });
    },
  });
  let gatewayRequests = 0;
  const gateway = Bun.serve({
    hostname: '127.0.0.1', port: 0,
    fetch: () => {
      gatewayRequests++;
      return new Response('Gateway unavailable', { status: gatewayRequests === 1 ? 502 : 503 });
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
    assert.equal(visits, 4, 'Connecting, reloading, reopening and reconnecting must load the page exactly once each');
    assert.equal(gatewayRequests, 2, 'Each connection to the failing server must ask it exactly once');
  } finally {
    gateway.stop(true);
    stalled.stop(true);
    server.stop(true);
  }
}
