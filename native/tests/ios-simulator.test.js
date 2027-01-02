import { expect, spyOn, test } from 'bun:test';
import { existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { resolve } from 'node:path';
import { checkScreen, chooseSimulator, validateSimulatorMetadata } from '../scripts/ios-app.js';
import { PageLoads } from '../scripts/ios-simulator.js';
import { checkLoads, checkSeedScenes, checkUpgradedSceneBindings, servePages, startOldApp } from '../scripts/smoke-ios-upgrade.js';

function withFakeTools(stubs, body, environment = {}) {
  const cwd = mkdtempSync(resolve(tmpdir(), 'garcon-simulator-'));
  try {
    for (const [name, stub] of Object.entries(stubs)) writeFileSync(resolve(cwd, name), '#!/usr/bin/env bash\n' + stub, { mode: 0o755 });
    const result = Bun.spawnSync([process.execPath, '-e', `
import { runSwiftTests, runUITest, simctlWithTimeout, withSimulator, withSimulators } from '${resolve(import.meta.dir, '../scripts/ios-simulator.js')}';
await ${body}`], {
      cwd,
      timeout: 30_000,
      env: { ...process.env, GARCON_IOS_ARTIFACTS: resolve(cwd, 'artifacts'), ...environment, PATH: cwd + ':' + process.env.PATH },
    });
    const calls = environment.CALLS && existsSync(resolve(cwd, environment.CALLS)) ? readFileSync(resolve(cwd, environment.CALLS), 'utf8').trim().split('\n') : [];
    return { code: result.exitCode, output: result.stdout.toString() + result.stderr.toString(), calls, artifactsCreated: existsSync(resolve(cwd, 'artifacts')) };
  } finally {
    rmSync(cwd, { recursive: true, force: true });
  }
}

const catalog = JSON.stringify({ runtimes: [{ version: '27.2', isAvailable: true, identifier: 'synthetic.iOS-27', supportedDeviceTypes: [{ identifier: 'phone' }, { identifier: 'pad' }] }], devicetypes: [{ identifier: 'phone', name: 'iPhone synthetic' }, { identifier: 'pad', name: 'iPad synthetic' }] });

function simulatorStub(overrides = {}) {
  const cases = {
    'list)': `printf '%s\\n' "$CATALOG_JSON" ;;`,
    'create)': 'echo synthetic-device ;;',
    'boot)': ': ;;',
    'bootstatus)': ': ;;',
    'openurl)': 'curl -fsS "$4loaded" >/dev/null ;;',
    'terminate)': ': ;;',
    ...overrides,
  };
  return `printf '%s\\n' "$2 $3" >> "$CALLS"
case "$2" in
${Object.entries(cases).map(([name, body]) => `${name} ${body}`).join('\n')}
esac
`;
}

const commands = calls => calls.map(call => call.split(' ')[0]);

const fakeClock = `process.getBuiltinModule('node:fs').writeFileSync('clock', '0');
(Date.now = () => Number(process.getBuiltinModule('node:fs').readFileSync('clock', 'utf8')));
Bun.sleep = async ms => {
  const fs = process.getBuiltinModule('node:fs');
  const now = Number(fs.readFileSync('clock', 'utf8'));
  fs.writeFileSync('clock', String(now + ms));
};
`;

test.skipIf(process.platform === 'win32')('a simctl command that ignores SIGTERM is killed at its limit', () => {
  const { code, output } = withFakeTools({ xcrun: "trap '' TERM\nfor _ in {1..50}; do sleep 0.1; done\n" }, "simctlWithTimeout(200, 'openurl')");
  expect(code).toBe(1);
  expect(output).toContain('simctl openurl killed by SIGKILL (limit 200ms)');
}, 30_000);

test.skipIf(process.platform === 'win32')('simulator success tolerates missing Safari and completes cleanup', () => {
  const xcrun = simulatorStub({ 'terminate)': `echo 'Safari is not running' >&2; exit 1 ;;` });
  const { code, output, calls, artifactsCreated } = withFakeTools({ xcrun }, `await withSimulator('iPhone', 'synthetic', async () => { console.log('EXERCISED'); })`, { CALLS: 'calls', CATALOG_JSON: catalog });
  expect(code, output).toBe(0);
  expect(output).toContain('EXERCISED');
  expect(artifactsCreated).toBe(true);
  expect(commands(calls)).toEqual(['list', 'create', 'boot', 'bootstatus', 'openurl', 'terminate', 'shutdown', 'delete']);
}, 30_000);

test.skipIf(process.platform === 'win32')('simulator cleanup failures preserve the exercise error', () => {
  const xcrun = simulatorStub({ 'io|shutdown|delete)': 'exit 1 ;;' });
  const { code, output, calls } = withFakeTools({ xcrun }, `await withSimulator('iPhone', 'synthetic', async () => { throw new Error('original failure'); })`, { CALLS: 'calls', CATALOG_JSON: catalog });
  expect(code).toBe(1);
  expect(output).toContain('original failure');
  expect(output).toContain('simctl io exited 1');
  expect(output).toContain('simctl shutdown exited 1');
  expect(output).toContain('simctl delete exited 1');
  expect(commands(calls)).toEqual(['list', 'create', 'boot', 'bootstatus', 'openurl', 'terminate', 'io', 'shutdown', 'delete']);
}, 30_000);

test.skipIf(process.platform === 'win32')('withSimulators runs iPad after an iPhone failure and fails the job', () => {
  const xcrun = simulatorStub();
  const { code, output, calls } = withFakeTools({ xcrun }, `await withSimulators(async (device, family) => {
  console.log('EXERCISE ' + family);
  if (family === 'iPhone') throw new Error('phone failure');
})`, { CALLS: 'calls', CATALOG_JSON: catalog });
  expect(code).toBe(1);
  expect(output).toContain('EXERCISE iPad');
  expect(output.match(/EXERCISE iPhone/g)).toHaveLength(1);
  expect(output.match(/EXERCISE iPad/g)).toHaveLength(1);
  expect(output).toContain('phone failure');
  expect(commands(calls)).toEqual([
    'list', 'create', 'boot', 'bootstatus', 'openurl', 'terminate', 'io', 'shutdown', 'delete',
    'list', 'create', 'boot', 'bootstatus', 'openurl', 'terminate', 'shutdown', 'delete',
  ]);
}, 30_000);

test.skipIf(process.platform === 'win32')('simulator boot is recreated once after a failure', () => {
  const xcrun = simulatorStub({
    'create)': `count=$(cat create-count 2>/dev/null || printf 0)
  count=$((count + 1))
  printf '%s' "$count" > create-count
  if [[ "$count" -eq 1 ]]; then echo device-one; else echo device-two; fi
  ;;`,
    'boot)': `count=$(cat boot-count 2>/dev/null || printf 0)
  count=$((count + 1))
  printf '%s' "$count" > boot-count
  if [[ "$count" -eq 1 ]]; then printf 'first crash\\n' >&2; exit 1; fi
  ;;`,
  });
  const { code, output, calls } = withFakeTools({ xcrun }, `await withSimulator('iPhone', 'synthetic', async () => { console.log('EXERCISED'); })`, { CALLS: 'calls', CATALOG_JSON: catalog });
  expect(code, output).toBe(0);
  expect(output).toContain('EXERCISED');
  expect(commands(calls)).toEqual(['list', 'create', 'boot', 'shutdown', 'delete', 'create', 'boot', 'bootstatus', 'openurl', 'terminate', 'shutdown', 'delete']);
  expect(calls.filter(call => call.startsWith('delete '))).toEqual(['delete device-one', 'delete device-two']);
  expect(calls.filter(call => call.startsWith('shutdown '))).toEqual(['shutdown device-one', 'shutdown device-two']);
  expect(calls.filter(call => call.startsWith('boot '))).toEqual(['boot device-one', 'boot device-two']);
}, 30_000);

test.skipIf(process.platform === 'win32')('simulator warm-up repeats openurl until the page loads', () => {
  const xcrun = simulatorStub({
    'openurl)': `count=$(cat url-count 2>/dev/null || printf 0)
  count=$((count + 1))
  printf '%s' "$count" > url-count
  if [[ "$count" -gt 1 ]]; then curl -fsS "$4loaded" >/dev/null; fi
  ;;`,
  });
  const { code, output, calls } = withFakeTools({ xcrun }, `${fakeClock}await withSimulator('iPad', 'synthetic', async () => {})`, { CALLS: 'calls', CATALOG_JSON: catalog });
  expect(code, output).toBe(0);
  expect(calls.filter(call => call.startsWith('openurl '))).toHaveLength(2);
}, 30_000);

test.skipIf(process.platform === 'win32')('simulator warm-up ignores a failed openurl and retries it', () => {
  const xcrun = simulatorStub({
    'openurl)': `count=$(cat url-count 2>/dev/null || printf 0)
  count=$((count + 1))
  printf '%s' "$count" > url-count
  if [[ "$count" -eq 1 ]]; then printf 'openurl timeout\\n' >&2; exit 60; fi
  curl -fsS "$4loaded" >/dev/null
  ;;`,
  });
  const { code, output, calls } = withFakeTools({ xcrun }, `${fakeClock}await withSimulator('iPad', 'synthetic', async () => { console.log('EXERCISED'); })`, { CALLS: 'calls', CATALOG_JSON: catalog });
  expect(code, output).toBe(0);
  expect(output).toContain('EXERCISED');
  expect(calls.filter(call => call.startsWith('openurl '))).toHaveLength(2);
}, 30_000);

test.skipIf(process.platform === 'win32')('simulator warm-up continues as soon as the page loads', () => {
  const xcrun = simulatorStub({ 'openurl)': `printf '%s' "$4" > url ;;` });
  const { code, output, calls } = withFakeTools({ xcrun }, `${fakeClock}const sleep = Bun.sleep;
Bun.sleep = async ms => {
  await sleep(ms);
  if (Date.now() >= 5000) await fetch(process.getBuiltinModule('node:fs').readFileSync('url', 'utf8') + 'loaded');
};
await withSimulator('iPad', 'synthetic', async () => { console.log('EXERCISED AT ' + Date.now()); })`, { CALLS: 'calls', CATALOG_JSON: catalog });
  expect(code, output).toBe(0);
  expect(output).toContain('EXERCISED AT 5000');
  expect(calls.filter(call => call.startsWith('openurl '))).toHaveLength(1);
}, 30_000);

test.skipIf(process.platform === 'win32')('simulator warm-up ends a lingering openurl as soon as the page loads', () => {
  const xcrun = simulatorStub({
    'openurl)': `echo $$ > openurl.pid
  curl -fsS "$4loaded" >/dev/null
  exec sleep 20
  ;;`,
  });
  const { code, output, calls } = withFakeTools({ xcrun }, `await withSimulator('iPhone', 'synthetic', async () => { console.log('EXERCISED'); });
const fs = process.getBuiltinModule('node:fs');
let alive = true;
try { process.kill(Number(fs.readFileSync('openurl.pid', 'utf8')), 0); } catch { alive = false; }
console.log('OPENURL_GONE ' + !alive);`, { CALLS: 'calls', CATALOG_JSON: catalog });
  expect(code, output).toBe(0);
  expect(output).toContain('EXERCISED');
  expect(output).toContain('OPENURL_GONE true');
  expect(output).toContain('simctl openurl stopped');
  expect(calls.filter(call => call.startsWith('openurl '))).toHaveLength(1);
}, 30_000);

test.skipIf(process.platform === 'win32')('simulator warm-up reports the last openurl failure when loading never succeeds', () => {
  const xcrun = simulatorStub({ 'openurl)': `printf 'openurl timeout\\n' >&2; exit 60 ;;` });
  const { code, output, calls } = withFakeTools({ xcrun }, `${fakeClock}await withSimulator('iPad', 'synthetic', async () => {})`, { CALLS: 'calls', CATALOG_JSON: catalog });
  expect(code).toBe(1);
  expect(output).toContain('Simulator WebKit did not load a page: simctl openurl exited 60 openurl timeout');
  expect(calls.filter(call => call.startsWith('openurl '))).toHaveLength(8);
}, 30_000);

test.skipIf(process.platform === 'win32')('warm-up openurl timeouts use the first limit and remaining deadline', () => {
  const xcrun = simulatorStub({ 'openurl)': `printf 'openurl timeout\\n' >&2; exit 60 ;;` });
  const { code, output } = withFakeTools({ xcrun }, `(async () => {
  const timeouts = [];
  const originalSpawn = Bun.spawn;
  Bun.spawn = (command, options) => {
    if (command.includes('openurl')) {
      timeouts.push(options.timeout);
      if (timeouts.length === 1) process.getBuiltinModule('node:fs').writeFileSync('clock', '419999');
    }
    return originalSpawn(command, options);
  };
  ${fakeClock}try {
    await withSimulator('iPad', 'synthetic', async () => {});
  } finally {
    console.log('FIRST_TIMEOUT ' + timeouts[0]);
    console.log('LAST_TIMEOUT ' + timeouts.at(-1));
  }
})()`, { CALLS: 'calls', CATALOG_JSON: catalog });
  expect(code).toBe(1);
  expect(output).toContain('Simulator WebKit did not load a page');
  expect(output).toContain('openurl timeout');
  expect(output).toMatch(/^FIRST_TIMEOUT 180000$/m);
  expect(output).toMatch(/^LAST_TIMEOUT 1$/m);
}, 30_000);

test.skipIf(process.platform === 'win32')('replacement create failure cleans only the first simulator and reports both errors', () => {
  const xcrun = simulatorStub({
    'create)': `count=0
  if [[ -f create-count ]]; then read count < create-count; fi
  count=$((count + 1))
  printf '%s' "$count" > create-count
  if [[ "$count" -eq 1 ]]; then echo device-one; else printf 'second create failed\\n' >&2; exit 1; fi
  ;;`,
    'boot)': `printf 'first crash\\n' >&2; exit 1 ;;`,
  });
  const { code, output, calls } = withFakeTools({ xcrun }, `withSimulator('iPhone', 'synthetic', async () => {})
  .catch(error => console.log('BOOT_ERROR ' + error.message))`, { CALLS: 'calls', CATALOG_JSON: catalog });
  expect(code).toBe(0);
  expect(output).toContain('BOOT_ERROR simctl boot exited 1 first crash; simctl create exited 1 second create failed');
  expect(calls.filter(call => call.startsWith('delete '))).toEqual(['delete device-one']);
  expect(calls.filter(call => call.startsWith('shutdown '))).toEqual(['shutdown device-one']);
  expect(commands(calls)).toEqual(['list', 'create', 'boot', 'shutdown', 'delete', 'create']);
}, 30_000);

test.skipIf(process.platform === 'win32')('simulator boot is not recreated after a second failure', () => {
  const xcrun = simulatorStub({
    'create)': `count=$(cat create-count 2>/dev/null || printf 0)
  count=$((count + 1))
  printf '%s' "$count" > create-count
  if [[ "$count" -eq 1 ]]; then echo device-one; else echo device-two; fi
  ;;`,
    'boot)': `count=$(cat boot-count 2>/dev/null || printf 0)
  count=$((count + 1))
  printf '%s' "$count" > boot-count
  printf 'crash %s\\n' "$count" >&2
  exit 1
  ;;`,
  });
  const { code, output, calls } = withFakeTools({ xcrun }, `withSimulator('iPhone', 'synthetic', async () => {})
  .catch(error => console.log('BOOT_ERROR ' + error.message))`, { CALLS: 'calls', CATALOG_JSON: catalog });
  expect(code).toBe(0);
  expect(output).toContain('BOOT_ERROR simctl boot exited 1 crash 1; simctl boot exited 1 crash 2');
  expect(commands(calls)).toEqual(['list', 'create', 'boot', 'shutdown', 'delete', 'create', 'boot', 'io', 'shutdown', 'delete']);
  expect(calls.filter(call => call.startsWith('delete '))).toEqual(['delete device-one', 'delete device-two']);
  expect(calls.filter(call => call.startsWith('shutdown '))).toEqual(['shutdown device-one', 'shutdown device-two']);
  expect(calls.filter(call => call.startsWith('boot '))).toEqual(['boot device-one', 'boot device-two']);
}, 30_000);

test.skipIf(process.platform === 'win32')('warm-up stops at the elapsed deadline with slow openurl commands', () => {
  const xcrun = simulatorStub({
    'openurl)': `if [[ ! -f clock ]]; then printf 0 > clock; fi
  now=$(cat clock)
  printf '%s' "$((now + 120000))" > clock
  printf 'openurl timeout\\n' >&2
  exit 60
  ;;`,
  });
  const { code, output, calls } = withFakeTools({ xcrun }, `${fakeClock}await withSimulator('iPad', 'synthetic', async () => {})`, { CALLS: 'calls', CATALOG_JSON: catalog });
  expect(code).toBe(1);
  expect(output).toContain('Simulator WebKit did not load a page');
  expect(calls.filter(call => call.startsWith('openurl '))).toHaveLength(3);
}, 30_000);

test.skipIf(process.platform === 'win32')('runUITest requires a positive passed test count and forwards fixture environment', () => {
  const stubs = {
    xcodebuild: `if [[ "$TEST_RUNNER_fixtureURL" != synthetic-url || "$TEST_RUNNER_isIPad" != false ]]; then exit 1; fi
printf '%s\\n' "$TEST_RUNNER_fixtureURL" >> "$CALLS"
`,
    xcrun: "printf '%s\\n' \"$SUMMARY_JSON\"\n",
  };
  const body = "runUITest('.', 'synthetic-device', 'LauncherTests', 'result.xcresult', { fixtureURL: 'synthetic-url', isIPad: 'false' })";
  const passed = withFakeTools(stubs, body, { SUMMARY_JSON: '{"passedTests":1}', CALLS: 'calls' });
  expect(passed.code, passed.output).toBe(0);
  expect(passed.calls).toEqual(['synthetic-url']);
  for (const summary of ['{"passedTests":0}', '{}']) {
    const failed = withFakeTools(stubs, body, { SUMMARY_JSON: summary, CALLS: 'calls' });
    expect(failed.code).not.toBe(0);
    expect(failed.output).toContain('did not pass any tests');
  }
}, 30_000);

test.skipIf(process.platform === 'win32')('runSwiftTests fails when no test passed', () => {
  const stubs = { xcodebuild: 'exit 0\n', xcrun: "printf '%s\\n' \"$SUMMARY_JSON\"\n" };
  for (const summary of ['{"passedTests":0}', '{}']) {
    const failed = withFakeTools(stubs, "runSwiftTests('synthetic-device', 'iPhone')", { SUMMARY_JSON: summary });
    expect(failed.code).not.toBe(0);
    expect(failed.output).toContain('did not pass any tests');
  }
}, 30_000);

test('restored screenshot checks require the route background and reject blank or mostly black screens', () => {
  const width = 100;
  const height = 200;
  const expected = [221, 238, 255];
  const other = [255, 224, 204];
  const render = pick => {
    const data = Buffer.alloc(width * height * 4);
    for (let y = 0; y < height; y++) {
      for (let x = 0; x < width; x++) {
        data.set(Buffer.from([...pick(x, y), 255]), (y * width + x) * 4);
      }
    }
    return { width, height, data };
  };
  const solid = color => () => color;
  expect(() => checkScreen(render(solid(expected)), expected)).not.toThrow();
  expect(() => checkScreen(render((x, y) => x > 40 && x < 60 && y > 40 && y < 70 ? [9, 107, 75] : expected), expected)).not.toThrow();
  const split = render(x => x < width * .5 ? expected : other);
  expect(() => checkScreen(split, expected)).not.toThrow();
  expect(() => checkScreen(split, other)).not.toThrow();
  const splitBlack = render((x, y) => x < width * .5 && y >= 150 ? [0, 0, 0] : x < width * .5 ? expected : other);
  expect(() => checkScreen(splitBlack, expected)).toThrow('Black bottom gap');
  for (const color of [[255, 255, 255], [20, 23, 25], [244, 246, 249], other]) {
    expect(() => checkScreen(render(solid(color)), expected)).toThrow('Expected route background');
  }
  expect(() => checkScreen(render(x => x < width * .8 ? [0, 0, 0] : expected), expected)).toThrow('Expected route background');
  expect(() => checkScreen(render(x => x < width * .8 ? [0, 0, 0] : other), expected)).toThrow('Expected route background');
  expect(() => checkScreen(render((x, y) => y >= 150 ? [0, 0, 0] : expected), expected)).toThrow('Black bottom gap');
  expect(() => checkScreen(render(solid(expected)))).toThrow('Expected route background');
});

test('scene binding checks accept retained bindings and reject lost routes, wrong IDs, wrong URLs, or changed deployments', () => {
  const oneUrl = 'http://127.0.0.1:41000/mount/one';
  const twoUrl = 'http://127.0.0.1:41000/mount/two';
  const mountUrl = 'http://127.0.0.1:41000/mount/';
  const writtenUrl = 'http://127.0.0.1:42000/written/';
  const seed = [
    { id: 'scene-one', deployment_url: mountUrl, last_url: oneUrl, name: 'Synthetic' },
    { id: 'scene-two', deployment_url: mountUrl, last_url: twoUrl, name: 'Synthetic' },
  ];
  const writtenTwo = { id: 'scene-two', deployment_url: writtenUrl, last_url: writtenUrl, name: 'Swift saved' };
  const writtenNew = { id: 'scene-three', deployment_url: writtenUrl, last_url: writtenUrl, name: 'Swift saved' };
  const pair = checkSeedScenes(seed, oneUrl, twoUrl);
  expect(pair.one.id).toBe('scene-one');
  expect(pair.two.id).toBe('scene-two');

  for (const bad of [
    [seed[0]],
    [seed[0], seed[0]],
    [seed[0], { ...seed[1], id: 'scene-one' }],
    [seed[0], { ...seed[1], last_url: oneUrl }],
  ]) expect(() => checkSeedScenes(bad, oneUrl, twoUrl)).toThrow();

  expect(() => checkUpgradedSceneBindings(pair, [seed[0], writtenTwo], writtenUrl)).not.toThrow();
  expect(() => checkUpgradedSceneBindings(pair, [seed[0], seed[1], writtenNew], writtenUrl)).not.toThrow();
  expect(() => checkUpgradedSceneBindings(pair, [seed[0], writtenNew], writtenUrl)).not.toThrow();

  const lostCases = [
    [writtenTwo],
    [seed[1], writtenTwo],
    [seed[0], seed[1]],
    [seed[0]],
    [seed[0], { ...seed[1], last_url: writtenUrl }],
    [seed[0], { ...writtenTwo, deployment_url: mountUrl }],
    [{ ...seed[0], deployment_url: 'http://127.0.0.1:41999/other/' }, writtenTwo],
    [seed[0], { ...writtenTwo, id: '' }],
    [seed[0], { ...writtenTwo, id: '' }, { ...writtenNew, id: 'scene-four' }],
    [seed[0], writtenTwo, { ...writtenNew, id: 'scene-two', last_url: twoUrl, deployment_url: mountUrl }],
    [{ ...seed[0], id: 'replacement-id' }, writtenTwo],
    [{ ...seed[0], last_url: twoUrl }, writtenTwo],
  ];
  for (const lost of lostCases) expect(() => checkUpgradedSceneBindings(pair, lost, writtenUrl)).toThrow();

  expect(() => checkUpgradedSceneBindings(pair, [seed[0], { ...writtenTwo, deployment_url: mountUrl }], writtenUrl)).toThrow('written');
  expect(() => checkUpgradedSceneBindings(pair, [{ ...seed[0], deployment_url: 'http://127.0.0.1:41999/other/' }, writtenTwo], writtenUrl)).toThrow('deployment_url');
});

test.each([
  ['counts every load without a retry', ['one', 'one'], ['one', 'one']],
  ['counts a retried page once', ['one', 'retry', 'one'], ['one']],
  ['counts a late request of a retried page once', ['retry', 'one', 'one'], ['one']],
  ['keeps the page of another window', ['two', 'retry', 'one'], ['two', 'one']],
  ['keeps an unexpected load next to a retry', ['two', 'shown', 'two', 'one', 'retry', 'one'], ['two', 'two', 'one']],
  ['counts a page again after it was shown', ['one', 'shown', 'retry', 'one'], ['one', 'one']],
  ['ends a retry when the page was shown', ['one', 'retry', 'one', 'shown', 'two', 'two'], ['one', 'two', 'two']],
])('the test server %s', (_name, steps, expected) => {
  const pages = new PageLoads();
  for (const step of steps) {
    if (['retry', 'shown'].includes(step)) pages.answer(new Request('http://127.0.0.1/requests?step=' + step));
    else pages.add(step);
  }
  expect(pages.loads).toEqual(expected);
});

test('the upgrade server repeats a page until the tests have seen it', async () => {
  const { server, writtenServer, enter } = servePages(true, 'synthetic', 'synthetic');
  const open = async (path, from = server) => new URL((await fetch(`http://127.0.0.1:${from.port}${path}`, { headers: { cookie: 'upgrade=preserved' } })).url).pathname;
  const report = async step => (await fetch(`http://127.0.0.1:${server.port}/requests?step=${step}`)).text();
  try {
    const seed = enter('Seed');
    expect(await open('/mount/')).toBe('/mount/one');
    await report('retry');
    expect(await open('/mount/')).toBe('/mount/one');
    expect(await report('shown')).toBe('1');
    expect(await open('/mount/')).toBe('/mount/two');
    checkLoads('Seed', true, seed.loads);

    const restored = enter('Restored');
    await open('/mount/two');
    expect(await report('shown')).toBe('1');
    await open('/written/', writtenServer);
    checkLoads('Upgraded', true, restored.loads);
  } finally {
    writtenServer.stop(true);
    server.stop(true);
  }
});

test.each([
  ['Seed', false, [], ['one', 'one'], ['two']],
  ['Seed', true, ['one'], ['two', 'one'], ['one', 'two', 'two']],
  ['Upgraded', false, ['one'], ['one', 'one', 'written'], ['one', 'two', 'written'], ['one', 'written', 'written']],
  ['Upgraded', true, ['one', 'written'], ['two', 'two', 'written'], ['two', 'one'], ['two', 'written', 'written']],
])('%s with two windows %p rejects missing, repeated and misplaced loads', (step, twoWindows, ...wrong) => {
  for (const loads of wrong) expect(() => checkLoads(step, twoWindows, loads)).toThrow('exactly once');
});

test('iOS archive admission rejects device apps and stale versions', () => {
  const valid = { CFBundleIdentifier: 'com.garconcode.garcon', CFBundleShortVersionString: '0.3.4', CFBundleExecutable: 'Garcon', CFBundleSupportedPlatforms: ['iPhoneSimulator'] };
  validateSimulatorMetadata(valid, '0.3.4');
  for (const patch of [
    { CFBundleIdentifier: 'synthetic.other' }, { CFBundleShortVersionString: '0.0.0' },
    { CFBundleExecutable: 'Other' }, { CFBundleSupportedPlatforms: ['iPhoneOS'] },
    { CFBundleSupportedPlatforms: ['iPhoneSimulator', 'iPhoneOS'] }, { CFBundleSupportedPlatforms: undefined },
    { CFBundleSupportedPlatforms: { 0: 'iPhoneSimulator', length: 1 } },
  ]) expect(() => validateSimulatorMetadata({ ...valid, ...patch }, '0.3.4')).toThrow('simulator bundle');
});

test('simulator gate prefers the general runtime and falls back to an older compatible runtime', () => {
  const phone = { identifier: 'phone' };
  const pad = { identifier: 'pad' };
  const devicetypes = [{ identifier: 'phone', name: 'iPhone synthetic' }, { identifier: 'pad', name: 'iPad synthetic' }];
  const normal = { version: '27.2', isAvailable: true, identifier: 'synthetic.iOS-27-2', supportedDeviceTypes: [phone, pad] };
  const special = { version: '27.2', isAvailable: true, identifier: 'synthetic.iOS-27-2-special', supportedDeviceTypes: [phone] };
  for (const runtimes of [[normal, special], [special, normal]]) {
    for (const [family, deviceType] of [['iPhone', 'phone'], ['iPad', 'pad']]) {
      expect(chooseSimulator({ runtimes, devicetypes }, family)).toEqual({ runtime: normal.identifier, deviceType });
    }
  }
  const older = { ...normal, version: '26.1', identifier: 'synthetic.iOS-26-1' };
  expect(chooseSimulator({ runtimes: [special, older], devicetypes }, 'iPad')).toEqual({ runtime: older.identifier, deviceType: 'pad' });
  const olderSpecial = { ...special, version: '26.1', identifier: 'synthetic.iOS-26-1-special' };
  expect(() => chooseSimulator({ runtimes: [special, olderSpecial], devicetypes }, 'iPad')).toThrow(
    'synthetic.iOS-27-2-special, 1 supported device types; synthetic.iOS-26-1-special, 1 supported device types');
});

test('simulator gate selects a supported iPhone type without using any existing device', () => {
  const makeRuntime = (version, isAvailable = true) => ({ version, isAvailable, identifier: `synthetic.iOS-${version}`, supportedDeviceTypes: [{ identifier: 'phone' }] });
  const catalog = {
    runtimes: [makeRuntime('17.3'), makeRuntime('17.4'), makeRuntime('17.10'), makeRuntime('26.1', false)],
    devicetypes: [{ identifier: 'other', name: 'iPhone unsupported' }, { identifier: 'phone', name: 'iPhone synthetic' }],
    devices: { ignored: [{ udid: 'existing-user-device' }] },
  };
  expect(chooseSimulator(catalog)).toEqual({ runtime: 'synthetic.iOS-17.10', deviceType: 'phone' });
  expect(() => chooseSimulator({ ...catalog, runtimes: [makeRuntime('17.3')] })).toThrow('No supported');
  expect(() => chooseSimulator({ ...catalog, devicetypes: [] })).toThrow('No compatible');
  expect(() => chooseSimulator(catalog, 'iPad')).toThrow('synthetic.iOS-17.10, 1 supported device types');
});

test.each([
  ['starts over once after a stall before the first request', [false, true], false, ['attempt', 'reinstall', 'attempt'], null],
  ['does not start over once the server was reached', [false, true], true, ['attempt'], 'attempt 1'],
  ['reports the second failure', [false, false], false, ['attempt', 'reinstall', 'attempt'], 'attempt 2'],
  ['runs a working app once', [true], false, ['attempt'], null],
])('the old app %s', async (_name, outcomes, reached, expected, failure) => {
  const steps = [];
  const attempt = async () => {
    steps.push('attempt');
    const count = steps.filter(step => step === 'attempt').length;
    if (!outcomes[count - 1]) throw new Error(`attempt ${count}`);
  };
  const log = spyOn(console, 'log').mockImplementation(() => {});
  try {
    const result = startOldApp(attempt, () => reached, async () => { steps.push('reinstall'); });
    if (failure) await expect(result).rejects.toThrow(failure);
    else await result;
    expect(log.mock.calls.flat().filter(line => line.startsWith('::warning::')))
      .toHaveLength(expected.includes('reinstall') ? 1 : 0);
  } finally {
    log.mockRestore();
  }
  expect(steps).toEqual(expected);
});
