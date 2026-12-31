import { cp, mkdir, mkdtemp, rm } from 'node:fs/promises';
import { resolve } from 'node:path';
import { bundleId, findSimulatorApp, validateSimulatorApp } from './ios-app.js';
import { artifacts, requirePassedTests, run, runUITest, simctl, withSimulator } from './ios-simulator.js';

const root = resolve(import.meta.dir, '..');
const app = findSimulatorApp(root);

await validateSimulatorApp(app);
await mkdir(artifacts, { recursive: true });
const catalog = JSON.parse(await simctl('list', '--json'));
const cwd = await mkdtemp(resolve(artifacts, 'launcher-'));
await cp(resolve(root, 'tests/ios'), cwd, { recursive: true });
await run(cwd, 'xcodegen', 'generate');
const failures = [];
try {
  for (const family of ['iPhone', 'iPad']) {
    try {
      await withSimulator(catalog, family, `ios-${family}`, async device => {
        const unitResult = resolve(artifacts, `ios-swift-${family}.xcresult`);
        await run(root, 'xcodebuild', 'test', '-project', 'ios/Garcon.xcodeproj', '-scheme', 'Garcon',
          '-configuration', 'debug', '-derivedDataPath', 'ios/build/Tests',
          '-destination', `platform=iOS Simulator,id=${device}`, '-resultBundlePath', unitResult, 'CODE_SIGNING_ALLOWED=NO');
        requirePassedTests(unitResult, `GarconTests ${family}`);
        await simctl('uninstall', device, bundleId);
        await simctl('install', device, app);
        await exerciseLauncher(device, family);
      });
    } catch (error) {
      failures.push(error);
      console.error(`${family}: ${error}`);
    }
  }
} finally {
  await rm(cwd, { recursive: true, force: true }).catch(() => {});
}
if (failures.length > 0) throw new AggregateError(failures, 'iOS simulator checks failed');

async function exerciseLauncher(device, family) {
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
  const stalled = Bun.serve({
    hostname: '127.0.0.1', port: 0,
    idleTimeout: 0,
    fetch: () => new Promise(() => {}),
  });
  try {
    await runUITest(cwd, device, 'LauncherTests', resolve(artifacts, `ios-${family}.xcresult`), {
      fixtureURL: `http://127.0.0.1:${server.port}/mount/`,
      writtenURL: `http://127.0.0.1:${server.port}/mount/`,
      failureURL: `http://127.0.0.1:${gateway.port}/failure/`,
      hasScenes: 'true',
      isIPad: String(isIPad),
      stalledURL: `http://127.0.0.1:${stalled.port}/`,
    });
  } finally {
    gateway.stop(true);
    stalled.stop(true);
    server.stop(true);
  }
}
