import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { cp, mkdir, mkdtemp, readFile, rm } from 'node:fs/promises';
import { resolve } from 'node:path';
import { PNG } from 'pngjs';
import { bundleId, checkScreen, findSimulatorApp, validateSimulatorApp } from './ios-app.js';
import { artifacts, PageLoads, run, runUITest, simctl, simctlWithTimeout, withSimulator } from './ios-simulator.js';

const root = resolve(import.meta.dir, '..');
const swiftApp = findSimulatorApp(root);
const routeColors = { one: [221, 238, 255], two: [255, 224, 204] };

async function readSceneRecords(device) {
  const container = await simctl('get_app_container', device, bundleId, 'data');
  const file = resolve(container, 'Library/Application Support/com.garconcode.garcon/servers.json');
  return JSON.parse(await readFile(file, 'utf8')).scenes ?? [];
}

export async function startOldApp(attempt, reachedServer, reinstall) {
  try {
    await attempt();
  } catch (error) {
    if (reachedServer()) throw error;
    console.log(`::warning::The old app never reached the server, starting over once: ${error.message}`);
    await reinstall();
    await attempt();
  }
}

export function servePages(hasScenes, label, device) {
  let phase;
  let pages;
  let screenshots = 0;
  const held = new Set();
  const hold = page => {
    const key = `${label} ${phase} ${page}`;
    if (held.has(key)) return false;
    held.add(key);
    console.log('HOLD ' + key);
    return true;
  };
  const server = Bun.serve({
    hostname: '127.0.0.1', port: 0,
    idleTimeout: 0,
    async fetch(request) {
      const path = new URL(request.url).pathname;
      if (path === '/requests') return pages.answer(request);
      if (path === '/mount/screen') {
        const route = new URL(request.url).searchParams.get('route');
        const expected = routeColors[route];
        if (!expected) return new Response('Unknown route', { status: 400 });
        const file = resolve(artifacts, `${label}-${route}-${screenshots++}.png`);
        try {
          await simctlWithTimeout(90_000, 'io', device, 'screenshot', file);
          checkScreen(PNG.sync.read(await readFile(file)), expected);
        } catch (error) {
          return new Response('Screen check failed: ' + error.message, { status: 500 });
        }
        return new Response('Screen checked ' + route);
      }
      if (path === '/mount/') {
        if (phase !== 'Seed' && hasScenes) return new Response('Lost route', { status: 409 });
        return Response.redirect(new URL('/mount/' + (phase === 'Seed' && pages.shown.includes('one') ? 'two' : 'one'), request.url), 302);
      }
      if (!['/mount/one', '/mount/two'].includes(path)) return new Response(null, { status: 404 });
      const route = path.split('/')[2];
      const headers = new Headers({ 'Content-Type': 'text/html', 'Cache-Control': 'no-store' });
      if (phase === 'Seed') headers.set('Set-Cookie', 'upgrade=preserved; Path=/mount/; Max-Age=86400; HttpOnly');
      else if (!request.headers.get('cookie')?.includes('upgrade=preserved')) return new Response('Lost cookie', { status: 403 });
      pages.add(route);
      if (hold(route)) return new Promise(() => {});
      return new Response(`<meta name="viewport" content="width=device-width"><body style="background:rgb(${routeColors[route].join(',')})">
        <script>
          if ('${phase}' === 'Seed') localStorage.setItem('upgrade', 'preserved');
          if (localStorage.getItem('upgrade') !== 'preserved') throw Error('Lost storage');
          const host = window.__GARCON_NATIVE__;
          function button(text, action) {
            const element = document.createElement('button');
            element.textContent = text;
            element.onclick = action;
            document.body.append(element);
          }
          button('${phase} ${route}', host.requestServerChooser);
          button('Check screen ${route}', async () => {
            const response = await fetch('/mount/screen?route=${route}');
            document.body.append(await response.text());
          });
        </script>`, { headers });
    },
  });
  const writtenServer = Bun.serve({
    hostname: '127.0.0.1', port: 0, idleTimeout: 0,
    fetch(request) {
      if (new URL(request.url).pathname !== '/written/') return new Response(null, { status: 404 });
      pages.add('written');
      if (hold('written')) return new Promise(() => {});
      return new Response(`<meta name="viewport" content="width=device-width">
        <button onclick="window.__GARCON_NATIVE__.requestServerChooser()">${phase} written</button>`, {
        headers: { 'Content-Type': 'text/html', 'Cache-Control': 'no-store' },
      });
    },
  });
  return {
    server, writtenServer,
    enter(next) {
      phase = next;
      pages = new PageLoads();
      return pages;
    },
  };
}

async function exercise(directory, family, hasScenes, label, device, project) {
  const twoWindows = hasScenes && family === 'iPad';
  const { server, writtenServer, enter } = servePages(hasScenes, label, device);
  try {
    const oneUrl = `http://127.0.0.1:${server.port}/mount/one`;
    const twoUrl = `http://127.0.0.1:${server.port}/mount/two`;
    const writtenUrl = `http://127.0.0.1:${writtenServer.port}/written/`;
    let seedPair;
    for (const [step, app] of [['Seed', resolve(directory, 'Garcon.app')], ['Upgraded', swiftApp], ['Rollback', resolve(directory, '../scenes/Garcon.app')]]) {
      const { loads } = enter(step === 'Upgraded' ? 'Restored' : step);
      const identifier = execFileSync('plutil', ['-extract', 'CFBundleIdentifier', 'raw', resolve(app, 'Info.plist')], { encoding: 'utf8' }).trim();
      assert.equal(identifier, bundleId, app);
      const install = () => simctl('install', device, app);
      const test = () => runUITest(project, device, 'UpgradeTests/test' + step, resolve(artifacts, label + '-' + step + '.xcresult'), {
        fixtureURL: `http://127.0.0.1:${server.port}/mount/`,
        requestsURL: `http://127.0.0.1:${server.port}/requests`,
        writtenURL: `http://127.0.0.1:${writtenServer.port}/written/`,
        isIPad: String(family === 'iPad'),
        hasScenes: String(hasScenes),
      });
      await install();
      if (step === 'Seed') {
        await startOldApp(test, () => loads.length > 0, async () => {
          await simctl('uninstall', device, bundleId);
          await install();
        });
      } else {
        await test();
      }
      if (twoWindows) {
        if (step === 'Seed') seedPair = checkSeedScenes(await readSceneRecords(device), oneUrl, twoUrl);
        if (step === 'Upgraded') checkUpgradedSceneBindings(seedPair, await readSceneRecords(device), writtenUrl);
      }
      console.log(`LOADS ${label} ${step} ${loads}`);
      if (step !== 'Rollback') checkLoads(step, twoWindows, loads);
    }
  } finally {
    writtenServer.stop(true);
    server.stop(true);
  }
}

export function checkLoads(step, twoWindows, loads) {
  if (step === 'Seed') {
    assert.deepEqual(loads, twoWindows ? ['one', 'two'] : ['one'], 'The old app must load each page exactly once');
  } else {
    const shown = twoWindows ? loads.filter(page => page !== 'one') : loads;
    assert.deepEqual(shown, [twoWindows ? 'two' : 'one', 'written'], 'The restored and the added page must load exactly once');
  }
}

export function checkSeedScenes(scenes, oneUrl, twoUrl) {
  assert.ok(Array.isArray(scenes), 'Expected saved scenes array after Seed');
  assert.equal(scenes.length, 2, 'Expected two scene bindings after Seed');
  assert.ok(scenes.every(scene => typeof scene?.id === 'string' && scene.id.length > 0), 'Scene binding id must be a non-empty string');
  assert.equal(new Set(scenes.map(scene => scene.id)).size, 2, 'Scene bindings must have different IDs');
  const one = scenes.filter(scene => scene.last_url === oneUrl);
  const two = scenes.filter(scene => scene.last_url === twoUrl);
  assert.equal(one.length, 1, 'Expected one scene binding on route one');
  assert.equal(two.length, 1, 'Expected one scene binding on route two');
  assert.equal(typeof one[0].deployment_url, 'string', 'Route one scene must record deployment_url');
  assert.ok(one[0].deployment_url.length > 0, 'Route one deployment_url must be non-empty');
  return { one: one[0], two: two[0] };
}

export function checkUpgradedSceneBindings(seed, upgradedScenes, writtenUrl) {
  assert.ok(seed && typeof seed.one?.id === 'string' && typeof seed.one.deployment_url === 'string', 'Missing Seed scene bindings');
  assert.ok(Array.isArray(upgradedScenes), 'Expected upgraded scenes array');
  assert.ok(upgradedScenes.every(scene => typeof scene?.id === 'string' && scene.id.length > 0), 'Scene IDs must be non-empty strings');
  assert.equal(new Set(upgradedScenes.map(scene => scene.id)).size, upgradedScenes.length, 'Scene IDs must be unique');
  const retained = upgradedScenes.filter(scene => scene.id === seed.one.id);
  assert.equal(retained.length, 1, 'Saved route-one scene ID missing after Upgraded');
  assert.equal(retained[0].deployment_url, seed.one.deployment_url, 'Saved route-one deployment_url changed after Upgraded');
  assert.equal(retained[0].last_url, seed.one.last_url, 'Saved route-one last_url changed after Upgraded');
  const written = upgradedScenes.filter(scene => scene.id !== seed.one.id
    && scene.deployment_url === writtenUrl && scene.last_url === writtenUrl);
  assert.equal(written.length, 1, 'Expected one scene binding for the written deployment_url and last_url');
}

if (import.meta.main) {
  await validateSimulatorApp(swiftApp);
  await mkdir(artifacts, { recursive: true });
  const scratch = await mkdtemp('/var/tmp/garcon-upgrade-');
  try {
    const project = resolve(scratch, 'launcher');
    await cp(resolve(root, 'tests/ios'), project, { recursive: true });
    await run(project, 'xcodegen', 'generate');
    for (const [name, zip] of [['scenes', resolve(artifacts, 'tauri-baseline.zip')], ['legacy', resolve(artifacts, 'tauri-legacy.zip')]]) {
      await run(scratch, 'ditto', '-x', '-k', zip, name);
      for (const family of ['iPhone', 'iPad']) {
        const label = `upgrade-${family}-${name}`;
        await withSimulator(family, label, device => exercise(resolve(scratch, name), family, name === 'scenes', label, device, project));
      }
    }
  } finally {
    await rm(scratch, { recursive: true, force: true }).catch(() => {});
  }
}
