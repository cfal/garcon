import assert from 'node:assert/strict';
import { cp, mkdir, mkdtemp, rm } from 'node:fs/promises';
import { resolve } from 'node:path';
import { bundleId, findSimulatorApp, validateSimulatorApp } from './ios-app.js';
import { artifacts, run, runUITest, simctl, withSimulator } from './ios-simulator.js';

const root = resolve(import.meta.dir, '..');
const app = findSimulatorApp(root);

await validateSimulatorApp(app, root);
await mkdir(artifacts, { recursive: true });
const catalog = JSON.parse(await simctl('list', '--json'));
for (const family of ['iPhone', 'iPad']) {
  await withSimulator(catalog, family, `ios-${family}`, async device => {
    await simctl('install', device, app);
    for (const phase of ['cold-launch', 'relaunch']) {
      const launched = await simctl('launch', device, bundleId);
      const pid = launched.match(/: (\d+)$/)?.[1];
      assert.ok(pid, `Missing process id: ${launched}`);
      for (let tick = 0; tick < 5; tick++) {
        await Bun.sleep(1000);
        const processes = await simctl('spawn', device, 'launchctl', 'list');
        assert.ok(processes.split('\n').some(line => line.startsWith(`${pid}\t`) && line.includes(bundleId)), 'Simulator app exited after launch');
      }
      const path = resolve(artifacts, `ios-${family}-${phase}.png`);
      await simctl('io', device, 'screenshot', path);
      await simctl('terminate', device, bundleId);
    }
    await exerciseLauncher(device, family);
    console.log(family, 'simulator launcher checks passed');
  });
}

async function exerciseLauncher(device, family) {
  const cwd = await mkdtemp(resolve(artifacts, 'launcher-'));
  await cp(resolve(root, 'tests/ios'), cwd, { recursive: true });
  const isIPad = family === 'iPad';
  let visits = 0;
  const server = Bun.serve({
    hostname: '127.0.0.1', port: 0,
    fetch(request) {
      if (new URL(request.url).pathname !== '/mount/') return new Response(null, { status: 404 });
      const visit = visits++;
      const label = ['Reload fixture', 'Return from reload'][visit] ?? 'Restored fixture';
      return new Response(`<meta name="viewport" content="width=device-width"><button hidden>${label}</button>
        <a href="https://docs.example.test/guide" target="_blank">External guide</a>
        <input type="file" aria-label="Select fixture file">
        <button hidden id="close">Close window</button>
        <script type="module">
          const host = window.__GARCON_NATIVE__;
          if (host.version !== 1 || host.titlebar || !host.keyboard
            || typeof host.closeWindow !== '${isIPad ? 'function' : 'undefined'}'
            || typeof host.keyboard.setSteerShortcutActive !== 'function') throw Error('Invalid native bridge');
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
  let stalledRequests = 0;
  const stalled = Bun.serve({
    hostname: '127.0.0.1', port: 0,
    idleTimeout: 0,
    fetch(request) {
      if (request.method !== 'GET' || new URL(request.url).pathname !== '/') return new Response(null, { status: 404 });
      stalledRequests++;
      return new Promise(() => {});
    },
  });
  try {
    await Bun.write(resolve(cwd, 'Fixture.swift'), `let fixtureURL = "http://127.0.0.1:${server.port}/mount/"
let writtenURL = fixtureURL
let failureURL = "http://127.0.0.1:${gateway.port}/failure/"
let hasScenes = true
let isIPad = ${isIPad}
let stalledURL = "http://127.0.0.1:${stalled.port}/"
`);
    await run(cwd, 'xcodegen', 'generate');
    await runUITest(cwd, device, 'LauncherTests', resolve(artifacts, `ios-${family}.xcresult`));
    assert.ok(stalledRequests >= 2, `Expected Retry to issue a second root GET, observed ${stalledRequests}`);
  } finally {
    gateway.stop(true);
    stalled.stop(true);
    server.stop(true);
    await rm(cwd, { recursive: true, force: true }).catch(() => {});
  }
}
