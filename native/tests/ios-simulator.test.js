import { expect, test } from 'bun:test';
import { chmodSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { resolve } from 'node:path';
import { checkScreen, chooseSimulator, validateSimulatorMetadata } from '../scripts/ios-app.js';
import { checkSeedScenes, checkUpgradedSceneBindings } from '../scripts/smoke-ios-upgrade-bindings.js';
import * as appExports from '../scripts/ios-app.js';

const read = path => readFileSync(new URL(path, import.meta.url), 'utf8');
const workflow = Bun.YAML.parse(read('../../.github/workflows/native-app.yml'));

test('iOS simulator fixture exercises bridge isolation and timeout recovery without immediate ready responses', () => {
  const smoke = read('../scripts/smoke-ios.js');
  expect(smoke).toContain('host.version !== 1');
  expect(smoke).toContain('host.titlebar');
  expect(smoke).toContain('host.keyboard.setSteerShortcutActive');
  expect(smoke).toContain('window.__TAURI_INTERNALS__ !== undefined');
  expect(smoke).toContain('window.ipc !== undefined');
  expect(smoke).toContain("runUITest(cwd, device, 'LauncherTests'");
  expect(smoke).toContain('lifecycle.requestReload');
  expect(smoke).toContain('requestServerChooser');
  expect(smoke).toContain('typeof host.closeWindow');
  expect(smoke).toContain('Close window');
  expect(smoke).toContain('return new Promise(() => {})');
  expect(smoke).toContain('status: gatewayRequests === 1 ? 502 : 503');
  expect(smoke).toContain('stalledRequests >= 2');
  expect(smoke).toContain('await rm(cwd, { recursive: true, force: true }).catch(() => {})');
  expect(appExports).not.toHaveProperty('marketingIcon');
  expect(appExports).not.toHaveProperty('assertOpaque');
  const diagnostics = workflow.jobs.ios.steps.find(step => step.with?.name === 'native-ios-launch');
  expect(diagnostics.with.path).toContain('native/artifacts/*.xcresult');
  expect(smoke).not.toContain('reportReady');
  expect(smoke).not.toContain('Waiting for fixture');
});

test.skipIf(process.platform === 'win32')('simulator runs warm up WebKit and keep the original failure when cleanup fails', () => {
  const cwd = mkdtempSync(resolve(tmpdir(), 'garcon-simulator-'));
  const label = 'synthetic-' + process.pid;
  const log = new URL(`../artifacts/${label}.log`, import.meta.url);
  try {
    writeFileSync(resolve(cwd, 'xcrun'), `#!/usr/bin/env bash
printf '%s\\n' "$2" >> "$CALLS"
case "$2" in
create) echo synthetic-device ;;
openurl) curl -fsS "$4loaded" >/dev/null ;;
shutdown) echo 'cleanup failed' >&2; exit 1 ;;
esac
`);
    chmodSync(resolve(cwd, 'xcrun'), 0o755);
    const calls = resolve(cwd, 'calls');
    const exercise = body => {
      rmSync(calls, { force: true });
      const result = Bun.spawnSync([process.execPath, '-e', `
import { withSimulator } from '${new URL('../scripts/ios-simulator.js', import.meta.url).pathname}';
const catalog = { runtimes: [{ version: '27.2', isAvailable: true, identifier: 'synthetic.iOS-27', supportedDeviceTypes: [{ identifier: 'phone' }] }],
  devicetypes: [{ identifier: 'phone', name: 'iPhone synthetic' }] };
await withSimulator(catalog, 'iPhone', '${label}', async device => { ${body} });`],
      { cwd, env: { ...process.env, CALLS: calls, PATH: cwd + ':' + process.env.PATH } });
      return { code: result.exitCode, output: result.stdout.toString() + result.stderr.toString(), calls: readFileSync(calls, 'utf8').trim().split('\n') };
    };
    const passed = exercise('console.log(device)');
    expect(passed.code, passed.output).toBe(0);
    expect(passed.output).toContain('synthetic-device');
    expect(passed.calls).toEqual(['create', 'boot', 'bootstatus', 'openurl', 'terminate', 'shutdown', 'delete']);
    expect(readFileSync(log, 'utf8')).toContain('simctl shutdown exited 1 cleanup failed');
    const failed = exercise("throw new Error('original failure')");
    expect(failed.code).not.toBe(0);
    expect(failed.output).toContain('original failure');
    expect(failed.calls.slice(-3)).toEqual(['io', 'shutdown', 'delete']);
  } finally {
    rmSync(cwd, { recursive: true, force: true });
    rmSync(log, { force: true });
  }
});

test.skipIf(process.platform === 'win32')('runUITest fails when the result summary reports zero passed tests', () => {
  const cwd = mkdtempSync(resolve(tmpdir(), 'garcon-uitest-'));
  try {
    writeFileSync(resolve(cwd, 'xcodebuild'), '#!/usr/bin/env bash\nexit 0\n', { mode: 0o755 });
    writeFileSync(resolve(cwd, 'xcrun'), '#!/usr/bin/env bash\nprintf \'%s\\n\' "$SUMMARY_JSON"\n', { mode: 0o755 });
    writeFileSync(resolve(cwd, 'runner.mjs'), `
import { runUITest } from '${new URL('../scripts/ios-simulator.js', import.meta.url).pathname}';
await runUITest(process.cwd(), 'synthetic-device', 'LauncherTests', process.argv[2]);
`);
    const runWith = (summary, result) => {
      const run = Bun.spawnSync([process.execPath, resolve(cwd, 'runner.mjs'), resolve(cwd, result)], {
        cwd, timeout: 15_000, env: { ...process.env, SUMMARY_JSON: summary, PATH: cwd + ':' + process.env.PATH },
      });
      return { code: run.exitCode, output: run.stdout.toString() + run.stderr.toString() };
    };
    const passed = runWith('{"passedTests":1}', 'pass.xcresult');
    expect(passed.code, passed.output).toBe(0);
    const zero = runWith('{"passedTests":0}', 'zero.xcresult');
    expect(zero.code).not.toBe(0);
    expect(zero.output).toContain('did not pass any tests');
  } finally {
    rmSync(cwd, { recursive: true, force: true });
  }
});

test.skipIf(process.platform === 'win32')('simulator runs tolerate missing Safari and failed log writes', () => {
  const cwd = mkdtempSync(resolve(tmpdir(), 'garcon-simulator-'));
  const stub = `#!/usr/bin/env bash
printf '%s\\n' "$2" >> "$CALLS"
case "$2" in
create) echo synthetic-device ;;
openurl) curl -fsS "$4loaded" >/dev/null ;;
terminate) echo 'Safari is not running' >&2; exit 1 ;;
esac
`;
  writeFileSync(resolve(cwd, 'xcrun'), stub, { mode: 0o755 });
  chmodSync(resolve(cwd, 'xcrun'), 0o755);
  const runWith = (label, body) => {
    const calls = resolve(cwd, 'calls-' + label);
    const log = resolve(import.meta.dir, `../artifacts/${label}.log`);
    const result = Bun.spawnSync([process.execPath, '-e', `
import { withSimulator } from '${new URL('../scripts/ios-simulator.js', import.meta.url).pathname}';
const catalog = { runtimes: [{ version: '27.2', isAvailable: true, identifier: 'synthetic.iOS-27', supportedDeviceTypes: [{ identifier: 'phone' }] }],
  devicetypes: [{ identifier: 'phone', name: 'iPhone synthetic' }] };
await withSimulator(catalog, 'iPhone', '${label}', async device => { ${body} });`],
    { cwd, timeout: 15_000, env: { ...process.env, CALLS: calls, PATH: cwd + ':' + process.env.PATH } });
    return {
      code: result.exitCode,
      output: result.stdout.toString() + result.stderr.toString(),
      calls: readFileSync(calls, 'utf8').trim().split('\n'),
      log,
    };
  };
  const safariLabel = `synthetic-safari-${process.pid}`;
  const failLogLabel = `synthetic-log-${process.pid}`;
  const okLogLabel = `synthetic-ok-${process.pid}`;
  const failLogDir = resolve(import.meta.dir, `../artifacts/${failLogLabel}.log`);
  const okLogDir = resolve(import.meta.dir, `../artifacts/${okLogLabel}.log`);
  try {
    const passed = runWith(safariLabel, "console.log('EXERCISED ' + device)");
    expect(passed.code, passed.output).toBe(0);
    expect(passed.output).toContain('EXERCISED synthetic-device');
    expect(passed.calls).toEqual(['create', 'boot', 'bootstatus', 'openurl', 'terminate', 'shutdown', 'delete']);
    const safariLog = readFileSync(passed.log, 'utf8');
    expect(safariLog).toContain('simctl terminate exited 1 Safari is not running');
    expect(safariLog).toMatch(/WebKit warm-up took \d+ms/);

    mkdirSync(failLogDir);
    const failed = runWith(failLogLabel, "throw new Error('original failure')");
    expect(failed.code).not.toBe(0);
    expect(failed.output).toContain('original failure');
    expect(failed.output).not.toContain('EISDIR');
    expect(failed.calls.slice(-3)).toEqual(['io', 'shutdown', 'delete']);

    mkdirSync(okLogDir);
    const succeeded = runWith(okLogLabel, "console.log('EXERCISED')");
    expect(succeeded.code, succeeded.output).toBe(0);
    expect(succeeded.output).toContain('EXERCISED');
  } finally {
    for (const label of [safariLabel, failLogLabel, okLogLabel]) {
      rmSync(resolve(import.meta.dir, `../artifacts/${label}.log`), { recursive: true, force: true });
    }
    rmSync(cwd, { recursive: true, force: true });
  }
});

test.skipIf(process.platform === 'win32')('a WebKit warm-up that never loads fails at its deadline and cleans up the simulator', () => {
  const cwd = mkdtempSync(resolve(tmpdir(), 'garcon-warmup-'));
  const label = `synthetic-warmup-${process.pid}`;
  const log = resolve(import.meta.dir, `../artifacts/${label}.log`);
  try {
    writeFileSync(resolve(cwd, 'xcrun'), `#!/usr/bin/env bash
printf '%s\\n' "$2" >> "$CALLS"
case "$2" in
create) echo synthetic-device ;;
esac
`, { mode: 0o755 });
    const calls = resolve(cwd, 'calls');
    const result = Bun.spawnSync([process.execPath, '-e', `
import { withSimulator } from '${new URL('../scripts/ios-simulator.js', import.meta.url).pathname}';
const catalog = { runtimes: [{ version: '27.2', isAvailable: true, identifier: 'synthetic.iOS-27', supportedDeviceTypes: [{ identifier: 'phone' }] }],
  devicetypes: [{ identifier: 'phone', name: 'iPhone synthetic' }] };
const start = Date.now();
try {
  await withSimulator(catalog, 'iPhone', '${label}', async () => { console.log('EXERCISE RAN'); }, 400);
  console.log('UNEXPECTED SUCCESS');
} catch (error) {
  console.log('ELAPSED=' + (Date.now() - start));
  throw error;
}`], { cwd, timeout: 5_000, env: { ...process.env, CALLS: calls, PATH: cwd + ':' + process.env.PATH } });
    const output = result.stdout.toString() + result.stderr.toString();
    expect(result.exitCode).not.toBe(0);
    expect(output).toContain('Simulator WebKit did not load a page');
    expect(output).not.toContain('EXERCISE RAN');
    expect(output).not.toContain('UNEXPECTED SUCCESS');
    const elapsed = Number(output.match(/ELAPSED=(\d+)/)?.[1]);
    expect(elapsed).toBeGreaterThanOrEqual(300);
    expect(elapsed).toBeLessThan(10_000);
    const called = readFileSync(calls, 'utf8').trim().split('\n');
    expect(called).toContain('openurl');
    expect(called).not.toContain('terminate');
    expect(called.slice(-3)).toEqual(['io', 'shutdown', 'delete']);
    expect(readFileSync(log, 'utf8')).toMatch(/WebKit warm-up took \d+ms/);
  } finally {
    rmSync(cwd, { recursive: true, force: true });
    rmSync(log, { force: true });
  }
}, 15_000);

test.skipIf(process.platform === 'win32')('simctl commands fail promptly with a clear error when they time out or trap SIGTERM', () => {
  const cwd = mkdtempSync(resolve(tmpdir(), 'garcon-simctl-timeout-'));
  try {
    writeFileSync(resolve(cwd, 'xcrun'), `#!/usr/bin/env bash
printf '%s\\n' "$2" >> "$CALLS"
if [[ "$2" == openurl ]]; then
  trap 'exit 0' TERM
  while true; do :; done
fi
printf 'synthetic-result\\n'
`, { mode: 0o755 });
    const calls = resolve(cwd, 'calls');
    const result = Bun.spawnSync([process.execPath, '-e', `
import { simctl, simctlWithTimeout } from '${new URL('../scripts/ios-simulator.js', import.meta.url).pathname}';
const start = Date.now();
try {
  await simctlWithTimeout(200, 'openurl', 'synthetic-device', 'http://127.0.0.1:1/');
  console.log('UNEXPECTED SUCCESS');
} catch (error) {
  console.log('CAUGHT=' + error.message);
  console.log('ELAPSED=' + (Date.now() - start));
}
console.log('NEXT=' + (await simctl('list', '--json')));
`], { cwd, timeout: 5_000, env: { ...process.env, CALLS: calls, PATH: cwd + ':' + process.env.PATH } });
    const output = result.stdout.toString() + result.stderr.toString();
    expect(result.exitCode, output).toBe(0);
    expect(output).toContain('CAUGHT=simctl openurl timed out after 200ms');
    expect(output).not.toContain('UNEXPECTED SUCCESS');
    const elapsed = Number(output.match(/ELAPSED=(\d+)/)?.[1]);
    expect(elapsed).toBeGreaterThanOrEqual(150);
    expect(elapsed).toBeLessThan(2_000);
    expect(output).toContain('NEXT=synthetic-result');
    expect(readFileSync(calls, 'utf8').trim().split('\n')).toEqual(['openurl', 'list']);
    const source = read('../scripts/ios-simulator.js');
    expect(source).toContain('15 * 60_000');
    expect(source).toContain("killSignal: 'SIGKILL'");
    expect(source).toMatch(/Bun\.spawn\(\['xcrun', 'simctl', \.\.\.args\], \{[^}]*timeout[^}]*killSignal/);
  } finally {
    rmSync(cwd, { recursive: true, force: true });
  }
}, 15_000);

test.skipIf(process.platform === 'win32')('simulator cleanup timeouts preserve the original error when the simulator service hangs', () => {
  const cwd = mkdtempSync(resolve(tmpdir(), 'garcon-cleanup-hang-'));
  const label = `synthetic-cleanup-${process.pid}`;
  const log = resolve(import.meta.dir, `../artifacts/${label}.log`);
  try {
    writeFileSync(resolve(cwd, 'xcrun'), `#!/usr/bin/env bash
printf '%s\\n' "$2" >> "$CALLS"
case "$2" in
create) echo synthetic-device ;;
openurl) curl -fsS "$4loaded" >/dev/null ;;
io|shutdown|delete) exec sleep 30 ;;
esac
`, { mode: 0o755 });
    const calls = resolve(cwd, 'calls');
    const result = Bun.spawnSync([process.execPath, '-e', `
import { withSimulator } from '${new URL('../scripts/ios-simulator.js', import.meta.url).pathname}';
const catalog = { runtimes: [{ version: '27.2', isAvailable: true, identifier: 'synthetic.iOS-27', supportedDeviceTypes: [{ identifier: 'phone' }] }],
  devicetypes: [{ identifier: 'phone', name: 'iPhone synthetic' }] };
const start = Date.now();
try {
  await withSimulator(catalog, 'iPhone', '${label}', async () => { throw new Error('original service failure'); }, 10_000, 250);
  console.log('UNEXPECTED SUCCESS');
} catch (error) {
  console.log('CAUGHT=' + error.message);
  console.log('ELAPSED=' + (Date.now() - start));
}`], { cwd, timeout: 5_000, env: { ...process.env, CALLS: calls, PATH: cwd + ':' + process.env.PATH } });
    const output = result.stdout.toString() + result.stderr.toString();
    expect(result.exitCode, output).toBe(0);
    expect(output).toContain('CAUGHT=original service failure');
    expect(output).not.toContain('UNEXPECTED SUCCESS');
    const elapsed = Number(output.match(/ELAPSED=(\d+)/)?.[1]);
    expect(elapsed).toBeGreaterThanOrEqual(500);
    expect(elapsed).toBeLessThan(3_000);
    expect(readFileSync(calls, 'utf8').trim().split('\n')).toEqual([
      'create', 'boot', 'bootstatus', 'openurl', 'terminate', 'io', 'shutdown', 'delete',
    ]);
    expect(readFileSync(log, 'utf8')).toContain('simctl delete timed out after 250ms');
    expect(read('../scripts/ios-simulator.js')).toContain('cleanupTimeout = 60_000');
  } finally {
    rmSync(cwd, { recursive: true, force: true });
    rmSync(log, { force: true });
  }
}, 15_000);

test.skipIf(process.platform === 'win32')('a hanging WebKit openurl stops at the warm-up deadline and cleans up promptly', () => {
  const cwd = mkdtempSync(resolve(tmpdir(), 'garcon-openurl-hang-'));
  const label = `synthetic-openurl-${process.pid}`;
  const log = resolve(import.meta.dir, `../artifacts/${label}.log`);
  try {
    writeFileSync(resolve(cwd, 'xcrun'), `#!/usr/bin/env bash
printf '%s\\n' "$2" >> "$CALLS"
case "$2" in
create) echo synthetic-device ;;
openurl) exec sleep 30 ;;
esac
`, { mode: 0o755 });
    const calls = resolve(cwd, 'calls');
    const result = Bun.spawnSync([process.execPath, '-e', `
import { withSimulator } from '${new URL('../scripts/ios-simulator.js', import.meta.url).pathname}';
const catalog = { runtimes: [{ version: '27.2', isAvailable: true, identifier: 'synthetic.iOS-27', supportedDeviceTypes: [{ identifier: 'phone' }] }],
  devicetypes: [{ identifier: 'phone', name: 'iPhone synthetic' }] };
const start = Date.now();
try {
  await withSimulator(catalog, 'iPhone', '${label}', async () => { console.log('EXERCISE RAN'); }, 500, 500);
  console.log('UNEXPECTED SUCCESS');
} catch (error) {
  console.log('CAUGHT=' + error.message);
  console.log('ELAPSED=' + (Date.now() - start));
}`], { cwd, timeout: 5_000, env: { ...process.env, CALLS: calls, PATH: cwd + ':' + process.env.PATH } });
    const output = result.stdout.toString() + result.stderr.toString();
    expect(result.exitCode, output).toBe(0);
    expect(output).toContain('CAUGHT=Simulator WebKit did not load a page');
    expect(output).not.toContain('EXERCISE RAN');
    expect(output).not.toContain('UNEXPECTED SUCCESS');
    const elapsed = Number(output.match(/ELAPSED=(\d+)/)?.[1]);
    expect(elapsed).toBeGreaterThanOrEqual(400);
    expect(elapsed).toBeLessThan(3_000);
    const called = readFileSync(calls, 'utf8').trim().split('\n');
    expect(called).toContain('openurl');
    expect(called.slice(-3)).toEqual(['io', 'shutdown', 'delete']);
  } finally {
    rmSync(cwd, { recursive: true, force: true });
    rmSync(log, { force: true });
  }
}, 15_000);

test('restored screenshot checks require the route background and reject blank or mostly black screens', () => {
  const width = 100;
  const height = 200;
  const expected = [221, 238, 255];
  const other = [255, 224, 204];
  const render = pick => {
    const data = Buffer.alloc(width * height * 4);
    for (let y = 0; y < height; y++) {
      for (let x = 0; x < width; x++) {
        const color = pick(x, y);
        const offset = (y * width + x) * 4;
        data[offset] = color[0];
        data[offset + 1] = color[1];
        data[offset + 2] = color[2];
        data[offset + 3] = 255;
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
  expect(() => checkScreen(render(solid([255, 255, 255])), expected)).toThrow('Expected route background');
  expect(() => checkScreen(render(solid([20, 23, 25])), expected)).toThrow('Expected route background');
  expect(() => checkScreen(render(solid([244, 246, 249])), expected)).toThrow('Expected route background');
  expect(() => checkScreen(render(x => x < width * .8 ? [0, 0, 0] : expected), expected)).toThrow('Expected route background');
  expect(() => checkScreen(render(x => x < width * .8 ? [0, 0, 0] : other), expected)).toThrow('Expected route background');
  expect(() => checkScreen(render(solid(other)), expected)).toThrow('Expected route background');
  expect(() => checkScreen(render((x, y) => y >= 150 ? [0, 0, 0] : expected), expected)).toThrow('Black bottom gap');
  expect(() => checkScreen(render(solid(expected)))).toThrow('Expected route background');
});

test('upgrade smoke checks persisted scene bindings', () => {
  const upgradeScript = read('../scripts/smoke-ios-upgrade.js');
  expect(upgradeScript).not.toContain('Close window');
  expect(upgradeScript).toContain("simctl('get_app_container', device, bundleId, 'data')");
  expect(upgradeScript).toContain('Library/Application Support/com.garconcode.garcon/servers.json');
  expect(upgradeScript).toContain('checkSeedScenes(');
  expect(upgradeScript).toContain('checkUpgradedSceneBindings(');
  expect(upgradeScript).toContain('restored.has(\'two\')');
  expect(upgradeScript).not.toContain("hasScenes && family === 'iPad' ? ['two'] : ['one']");
  expect(upgradeScript).toContain("assert.deepEqual([...restored].sort(), ['one'])");
  expect(upgradeScript).toContain("return new Response('Lost route', { status: 409 })");
  expect(upgradeScript).toContain("return new Response('Lost cookie', { status: 403 })");
  expect(upgradeScript).toContain("throw Error('Lost storage')");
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

test('smoke scripts do not let temporary directory cleanup failures replace test errors', () => {
  expect(read('../scripts/smoke-ios.js')).toContain('await rm(cwd, { recursive: true, force: true }).catch(() => {})');
  expect(read('../scripts/smoke-ios-upgrade.js')).toContain('await rm(scratch, { recursive: true, force: true }).catch(() => {})');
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
});
