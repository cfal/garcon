import { expect, test } from 'bun:test';
import { existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { resolve } from 'node:path';
import { checkScreen, chooseSimulator, validateSimulatorMetadata } from '../scripts/ios-app.js';
import { checkSeedScenes, checkUpgradedSceneBindings } from '../scripts/smoke-ios-upgrade.js';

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
    const calls = environment.CALLS ? readFileSync(resolve(cwd, environment.CALLS), 'utf8').trim().split('\n') : [];
    return { code: result.exitCode, output: result.stdout.toString() + result.stderr.toString(), calls, artifactsCreated: existsSync(resolve(cwd, 'artifacts')) };
  } finally {
    rmSync(cwd, { recursive: true, force: true });
  }
}

const catalog = `{ runtimes: [{ version: '27.2', isAvailable: true, identifier: 'synthetic.iOS-27', supportedDeviceTypes: [{ identifier: 'phone' }, { identifier: 'pad' }] }], devicetypes: [{ identifier: 'phone', name: 'iPhone synthetic' }, { identifier: 'pad', name: 'iPad synthetic' }] }`;

test.skipIf(process.platform === 'win32')('a simctl command that ignores SIGTERM is killed at its limit', () => {
  const { code, output } = withFakeTools({ xcrun: "trap '' TERM\nfor _ in {1..50}; do sleep 0.1; done\n" }, "simctlWithTimeout(200, 'openurl')");
  expect(code).toBe(1);
  expect(output).toContain('simctl openurl killed by SIGKILL (limit 200ms)');
}, 30_000);

test.skipIf(process.platform === 'win32')('simulator success tolerates missing Safari and completes cleanup', () => {
  const xcrun = `printf '%s\\n' "$2" >> "$CALLS"
case "$2" in
create) echo synthetic-device ;;
openurl) curl -fsS "$4loaded" >/dev/null ;;
terminate) echo 'Safari is not running' >&2; exit 1 ;;
esac
`;
  const { code, output, calls, artifactsCreated } = withFakeTools({ xcrun }, `withSimulator(${catalog}, 'iPhone', 'synthetic', async () => { console.log('EXERCISED'); })`, { CALLS: 'calls' });
  expect(code, output).toBe(0);
  expect(output).toContain('EXERCISED');
  expect(artifactsCreated).toBe(true);
  expect(calls).toEqual(['create', 'boot', 'bootstatus', 'openurl', 'terminate', 'shutdown', 'delete']);
}, 30_000);

test.skipIf(process.platform === 'win32')('simulator cleanup failures preserve the exercise error', () => {
  const xcrun = `printf '%s\\n' "$2" >> "$CALLS"
case "$2" in
create) echo synthetic-device ;;
openurl) curl -fsS "$4loaded" >/dev/null ;;
io|shutdown|delete) exit 1 ;;
esac
`;
  const { code, output, calls } = withFakeTools({ xcrun }, `withSimulator(${catalog}, 'iPhone', 'synthetic', async () => { throw new Error('original failure'); })`, { CALLS: 'calls' });
  expect(code).toBe(1);
  expect(output).toContain('original failure');
  expect(output).toContain('simctl io exited 1');
  expect(output).toContain('simctl shutdown exited 1');
  expect(output).toContain('simctl delete exited 1');
  expect(calls).toEqual(['create', 'boot', 'bootstatus', 'openurl', 'terminate', 'io', 'shutdown', 'delete']);
}, 30_000);

test.skipIf(process.platform === 'win32')('withSimulators runs iPad after an iPhone failure and fails the job', () => {
  const xcrun = `printf '%s\\n' "$2" >> "$CALLS"
case "$2" in
create) echo synthetic-device ;;
openurl) curl -fsS "$4loaded" >/dev/null ;;
esac
`;
  const { code, output, calls } = withFakeTools({ xcrun }, `withSimulators(${catalog}, async (device, family) => {
  console.log('EXERCISE ' + family);
  if (family === 'iPhone') throw new Error('phone failure');
})`, { CALLS: 'calls' });
  expect(code).toBe(1);
  expect(output).toContain('EXERCISE iPad');
  expect(output).toContain('phone failure');
  expect(calls).toEqual([
    'create', 'boot', 'bootstatus', 'openurl', 'terminate', 'io', 'shutdown', 'delete',
    'create', 'boot', 'bootstatus', 'openurl', 'terminate', 'shutdown', 'delete',
  ]);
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
