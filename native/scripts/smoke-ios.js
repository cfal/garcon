import { PNG } from 'pngjs';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { cp, mkdir, mkdtemp, rm } from 'node:fs/promises';
import { resolve } from 'node:path';
import { bundleId, checkScreen, chooseSimulator, findSimulatorApp, validateSimulatorApp } from './ios-app.js';

const root = resolve(import.meta.dir, '..');
const app = findSimulatorApp(root);
await validateSimulatorApp(app, root);
const artifacts = resolve(root, 'artifacts');
await mkdir(artifacts, { recursive: true });
const log = [];

async function simctl(...args) {
  const child = Bun.spawn(['xcrun', 'simctl', ...args], { stdout: 'pipe', stderr: 'pipe' });
  const output = new Response(child.stdout).text();
  const errors = new Response(child.stderr).text();
  const code = await child.exited;
  const text = await output;
  const stderr = (await errors).trim();
  log.push(`simctl ${args[0]} exited ${code}`);
  if (code !== 0) throw new Error(`simctl ${args[0]} failed (${code}): ${stderr}`);
  return text.trim();
}

const catalog = JSON.parse(await simctl('list', '--json'));
for (const family of ['iPhone', 'iPad']) {
  const { runtime, deviceType } = chooseSimulator(catalog, family);
  let device;
  try {
    device = await simctl('create', `Garcon-isolated-smoke-${process.pid}`, deviceType, runtime);
    await simctl('boot', device);
    await simctl('bootstatus', device, '-b');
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
      checkScreen(PNG.sync.read(readFileSync(path)));
      await simctl('terminate', device, bundleId);
    }
    await exerciseLauncher(device, family);
    console.log(family, 'simulator launcher checks passed');
  } catch (error) {
    if (device) await simctl('io', device, 'screenshot', resolve(artifacts, `ios-${family}-failure.png`)).catch(() => {});
    throw error;
  } finally {
    try {
      if (device) {
        try { await simctl('shutdown', device); } finally { await simctl('delete', device); }
      }
    } finally { await Bun.write(resolve(artifacts, 'ios-launch.log'), log.join('\n')); }
  }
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
        <button hidden id="close">Close window</button>
        <script type="module">
          const host = window.__GARCON_NATIVE__;
          if (host.version !== 1 || host.titlebar || !host.keyboard
            || typeof host.closeWindow !== '${isIPad ? 'function' : 'undefined'}'
            || typeof host.keyboard.setSteerShortcutActive !== 'function') throw Error('Invalid native bridge');
          const internals = window.__TAURI_INTERNALS__;
          if (!internals) throw Error('Missing native internals');
          let denied = false;
          try { await internals.invoke('server_choices'); } catch { denied = true; }
          if (!denied) throw Error('Remote invocation was not denied');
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
let isIPad = ${isIPad}
let stalledURL = "http://127.0.0.1:${stalled.port}/"
`);
    const bundle = resolve(artifacts, `ios-${family}.xcresult`);
    await rm(bundle, { recursive: true, force: true });
    for (const cmd of [['xcodegen', 'generate'], ['xcodebuild', 'test', '-project', 'Launcher.xcodeproj',
      '-scheme', 'Harness', '-destination', `platform=iOS Simulator,id=${device}`, '-parallel-testing-enabled', 'NO', '-resultBundlePath', bundle]]) {
      const proc = Bun.spawn(cmd, { cwd, stdout: 'inherit', stderr: 'inherit' });
      assert.equal(await proc.exited, 0, 'Simulator interaction failed');
    }
    assert.ok(stalledRequests >= 2, `Expected Retry to issue a second root GET, observed ${stalledRequests}`);
  } finally {
    stalled.stop(true);
    server.stop(true);
  }
}
