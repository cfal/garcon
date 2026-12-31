import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { cp, mkdir, mkdtemp, readFile, rm } from 'node:fs/promises';
import { resolve } from 'node:path';
import { PNG } from 'pngjs';
import { bundleId, checkScreen, findSimulatorApp, validateSimulatorApp } from './ios-app.js';
import { artifacts, run, runUITest, simctl, withSimulator } from './ios-simulator.js';
import { checkSeedScenes, checkUpgradedSceneBindings } from './smoke-ios-upgrade-bindings.js';

const root = resolve(import.meta.dir, '..');
const swiftApp = findSimulatorApp(root);
const routeColors = { one: [221, 238, 255], two: [255, 224, 204] };

async function readSceneRecords(device) {
  const container = await simctl('get_app_container', device, bundleId, 'data');
  const file = resolve(container, 'Library/Application Support/com.garconcode.garcon/servers.json');
  return JSON.parse(await readFile(file, 'utf8')).scenes ?? [];
}

async function exercise(directory, family, hasScenes, label, device) {
  const cwd = resolve(directory, label);
  await cp(resolve(root, 'tests/ios'), cwd, { recursive: true });
  let phase = 'Seed';
  let visits = 0;
  let screenshots = 0;
  const restored = new Set();
  const server = Bun.serve({
    hostname: '127.0.0.1', port: 0,
    async fetch(request) {
      const path = new URL(request.url).pathname;
      if (path === '/mount/screen') {
        const route = new URL(request.url).searchParams.get('route');
        const expected = routeColors[route];
        if (!expected) return new Response('Unknown route', { status: 400 });
        const file = resolve(artifacts, `${label}-${route}-${screenshots++}.png`);
        await simctl('io', device, 'screenshot', file);
        checkScreen(PNG.sync.read(await readFile(file)), expected);
        return new Response('Screen checked ' + route);
      }
      if (path === '/mount/') {
        if (phase !== 'Seed' && hasScenes) return new Response('Lost route', { status: 409 });
        return Response.redirect(new URL('/mount/' + (visits++ && phase === 'Seed' ? 'two' : 'one'), request.url), 302);
      }
      if (!['/mount/one', '/mount/two'].includes(path)) return new Response(null, { status: 404 });
      const route = path.split('/')[2];
      const headers = new Headers({ 'Content-Type': 'text/html', 'Cache-Control': 'no-store' });
      if (phase === 'Seed') headers.set('Set-Cookie', 'upgrade=preserved; Path=/mount/; Max-Age=86400; HttpOnly');
      else if (!request.headers.get('cookie')?.includes('upgrade=preserved')) return new Response('Lost cookie', { status: 403 });
      if (phase === 'Restored') restored.add(route);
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
            if (response.ok) document.body.append(await response.text());
          });
        </script>`, { headers });
    },
  });
  let writtenServer;
  try {
    writtenServer = Bun.serve({
      hostname: '127.0.0.1', port: 0,
      fetch(request) {
        if (new URL(request.url).pathname !== '/written/') return new Response(null, { status: 404 });
        return new Response(`<meta name="viewport" content="width=device-width">
          <button onclick="window.__GARCON_NATIVE__.requestServerChooser()">${phase} written</button>`, {
          headers: { 'Content-Type': 'text/html', 'Cache-Control': 'no-store' },
        });
      },
    });
    await Bun.write(resolve(cwd, 'Fixture.swift'), `let fixtureURL = "http://127.0.0.1:${server.port}/mount/"
let writtenURL = "http://127.0.0.1:${writtenServer.port}/written/"
let stalledURL = fixtureURL
let failureURL = fixtureURL
let isIPad = ${family === 'iPad'}
let hasScenes = ${hasScenes}
`);
    await run(cwd, 'xcodegen', 'generate');
    const oneUrl = `http://127.0.0.1:${server.port}/mount/one`;
    const twoUrl = `http://127.0.0.1:${server.port}/mount/two`;
    const writtenUrl = `http://127.0.0.1:${writtenServer.port}/written/`;
    let seedPair;
    for (const [step, app] of [['Seed', resolve(directory, 'Garcon.app')], ['Upgraded', swiftApp], ['Rollback', resolve(directory, '../scenes/Garcon.app')]]) {
      phase = step === 'Upgraded' ? 'Restored' : step;
      const identifier = execFileSync('plutil', ['-extract', 'CFBundleIdentifier', 'raw', resolve(app, 'Info.plist')], { encoding: 'utf8' }).trim();
      assert.equal(identifier, bundleId, app);
      await simctl('install', device, app);
      await runUITest(cwd, device, 'UpgradeTests/test' + step, resolve(artifacts, label + '-' + step + '.xcresult'));
      if (hasScenes && family === 'iPad') {
        if (step === 'Seed') seedPair = checkSeedScenes(await readSceneRecords(device), oneUrl, twoUrl);
        if (step === 'Upgraded') checkUpgradedSceneBindings(seedPair, await readSceneRecords(device), writtenUrl);
      }
      if (step === 'Upgraded') {
        if (hasScenes && family === 'iPad') {
          assert.ok(restored.has('two') && [...restored].every(route => route === 'one' || route === 'two'), `Unexpected restored routes: ${[...restored].sort()}`);
        } else {
          assert.deepEqual([...restored].sort(), ['one']);
        }
      }
    }
  } finally {
    writtenServer?.stop(true);
    server.stop(true);
  }
}

await validateSimulatorApp(swiftApp, root);
await mkdir(artifacts, { recursive: true });
const scratch = await mkdtemp('/var/tmp/garcon-upgrade-');
try {
  const catalog = JSON.parse(await simctl('list', '--json'));
  for (const [name, zip] of [['scenes', resolve(artifacts, 'tauri-baseline.zip')], ['legacy', resolve(artifacts, 'tauri-legacy.zip')]]) {
    await run(scratch, 'ditto', '-x', '-k', zip, name);
    for (const family of ['iPhone', 'iPad']) {
      const label = `upgrade-${family}-${name}`;
      await withSimulator(catalog, family, label, device => exercise(resolve(scratch, name), family, name === 'scenes', label, device));
    }
  }
} finally {
  await rm(scratch, { recursive: true, force: true }).catch(() => {});
}
