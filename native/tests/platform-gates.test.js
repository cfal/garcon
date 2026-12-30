import { expect, test } from 'bun:test';
import { createHash } from 'node:crypto';
import { mkdir, mkdtemp, readFile, rm, symlink, writeFile } from 'node:fs/promises';
import { homedir } from 'node:os';
import { resolve } from 'node:path';
import { apkSignerFingerprint, checkContainer, inspectArtifact, releaseBlockers, targets } from '../scripts/distribution.js';
import { checkScreen, chooseSimulator, validateSimulatorMetadata } from '../scripts/ios-app.js';
import { instrumentGradle, prepareAndroidTests } from '../scripts/prepare-android-tests.js';

const root = resolve(import.meta.dir, '..');
const workflow = Bun.YAML.parse(await readFile(resolve(root, '../.github/workflows/native-app.yml'), 'utf8'));

async function temporary(run) {
  const parent = process.env.TMPDIR ?? resolve(homedir(), 'tmp');
  await mkdir(parent, { recursive: true });
  const path = await mkdtemp(resolve(parent, 'native-gate-'));
  try { await run(path); } finally { await rm(path, { recursive: true, force: true }); }
}

test('Android instrumentation survives regeneration without changing the production host', async () => {
  const source = 'plugins { id("com.android.application") }\nandroid { namespace = "com.garconcode.garcon" }\n';
  expect(instrumentGradle(instrumentGradle(source))).toBe(instrumentGradle(source));
  expect(() => instrumentGradle('android { namespace = "another.app" }')).toThrow('Unexpected generated Android project');
  await temporary(async app => {
    await writeFile(resolve(app, 'build.gradle.kts'), source);
    await prepareAndroidTests(app);
    await prepareAndroidTests(app);
    expect(await readFile(resolve(app, 'build.gradle.kts'), 'utf8')).toBe(instrumentGradle(source));
    for (const [from, to] of [
      ['guard-tests.gradle.kts', 'guard-tests.gradle.kts'],
      ['NavigationBoundaryTest.kt', 'src/androidTest/java/com/garconcode/garcon/NavigationBoundaryTest.kt'],
    ]) {
      expect(await readFile(resolve(app, to), 'utf8')).toBe(await readFile(resolve(root, 'android-tests', from), 'utf8'));
    }
  });
});

test('every preview target remains explicitly blocked for end-user distribution', () => {
  for (const target of Object.keys(targets)) expect(releaseBlockers(target).length).toBeGreaterThan(1);
  expect(releaseBlockers('android').join(' ')).toContain('Stable keystore');
  expect(() => releaseBlockers('__proto__')).toThrow('Unknown distribution target');
  const result = Bun.spawnSync(['bun', 'scripts/distribution.js', 'release', 'android'], { cwd: root });
  expect(result.exitCode).not.toBe(0);
  expect(result.stderr.toString()).toContain('Release blocked for android');
});

test('artifact preflight rejects empty, disguised, and symlinked artifacts and records exact SHA-256', async () => {
  await temporary(async directory => {
    const path = resolve(directory, 'synthetic.deb');
    await writeFile(path, '');
    await expect(inspectArtifact(path, 'deb')).rejects.toThrow('nonempty regular artifact');
    await writeFile(path, Buffer.alloc(1024));
    await expect(inspectArtifact(path, 'deb')).rejects.toThrow('Invalid deb container');
    const bytes = Buffer.alloc(1024);
    bytes.write('!<arch>\n');
    await writeFile(path, bytes);
    expect(await inspectArtifact(path, 'deb')).toEqual({ file: 'synthetic.deb', bytes: 1024, format: 'deb', sha256: createHash('sha256').update(bytes).digest('hex') });
    await expect(inspectArtifact(directory, 'deb')).rejects.toThrow('nonempty regular artifact');
    if (process.platform !== 'win32') {
      const link = resolve(directory, 'link.deb');
      await symlink(path, link);
      await expect(inspectArtifact(link, 'deb')).rejects.toThrow('nonempty regular artifact');
    }
  });
});

test('container checks distinguish AppImage from ELF and DMG from arbitrary content', () => {
  const head = Buffer.alloc(16);
  const tail = Buffer.alloc(512);
  head.set([0x7f, 0x45, 0x4c, 0x46]);
  expect(() => checkContainer('appimage', head, tail)).toThrow();
  head.set([0x41, 0x49, 2], 8);
  checkContainer('appimage', head, tail);
  expect(() => checkContainer('dmg', head, tail)).toThrow();
  tail.write('koly');
  checkContainer('dmg', head, tail);
  for (const format of ['nsis', 'apk', 'simulator', 'unknown']) expect(() => checkContainer(format, head, tail)).toThrow();
  head.write('MZ');
  checkContainer('nsis', head, tail);
  head.set([0x50, 0x4b, 3, 4]);
  for (const format of ['apk', 'simulator']) checkContainer(format, head, tail);
});

test('APK manifests read the pinned Build Tools 37 single-signer formats', () => {
  for (const scheme of ['V1', 'V2', 'V3.0']) {
    for (const newline of ['\n', '\r\n']) {
      const output = [
        'Verifies',
        'Number of signers: 1',
        `${scheme} Signer: certificate SHA-256 digest: ${'AB'.repeat(32)}`,
        `${scheme} Signer: public key SHA-256 digest: ${'CD'.repeat(32)}`,
        `Source Stamp Signer: certificate SHA-256 digest: ${'EF'.repeat(32)}`,
        '',
      ].join(newline);
      expect(apkSignerFingerprint(output)).toBe('ab'.repeat(32));
    }
  }
});

test('APK manifests reject incomplete, rotated, or ambiguous signer identities', () => {
  const certificate = `V3.0 Signer: certificate SHA-256 digest: ${'AB'.repeat(32)}`;
  const output = `Number of signers: 1\n${certificate}\n`;
  for (const invalid of [
    '', certificate, `${output}${certificate}\n`,
    output.replace('signers: 1', 'signers: 2'),
    `${output}Number of signers: 1\n`,
    output.replace('AB'.repeat(32), 'truncated'),
    output.replace('V3.0 Signer:', 'Signer #1'),
    output.replace('V3.0 Signer:', 'V2 Signer #1:'),
    output.replace('V3.0 Signer:', 'Source Stamp Signer:'),
    output.replace('certificate SHA-256', 'public key SHA-256'),
    `${output}V2 Signer #2: certificate SHA-256 digest: ${'CD'.repeat(32)}\n`,
    `${output}V3.1 Signer: (minSdkVersion=33, maxSdkVersion=2147483647) certificate SHA-256 digest: ${'CD'.repeat(32)}\n`,
    `${output}V3.2 Hybrid PQC Signer: (minSdkVersion=37, maxSdkVersion=2147483647) certificate SHA-256 digest: ${'CD'.repeat(32)}\n`,
    `${output}Unknown Signer: certificate SHA-256 digest: ${'CD'.repeat(32)}\n`,
  ]) {
    expect(() => apkSignerFingerprint(invalid)).toThrow('exactly one');
  }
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

test.skipIf(process.platform !== 'linux')('Android CI installs the Gradle mirror before building the APK', async () => {
  const { defaults, steps } = workflow.jobs.android;
  const script = 'scripts/android-ci.init.gradle';
  const install = steps.findIndex(step => step.run?.includes(script));
  expect(install).toBeGreaterThanOrEqual(0);
  expect(install).toBeLessThan(steps.findIndex(step => step.run?.includes('tauri android build')));

  const cwd = resolve(root, '..', defaults.run['working-directory']);
  const expected = await readFile(resolve(root, script), 'utf8');
  await temporary(async home => {
    for (const gradleUserHome of [undefined, resolve(home, 'custom')]) {
      const result = Bun.spawnSync(['bash', '-ec', steps[install].run], {
        cwd, env: { PATH: process.env.PATH, HOME: home, GRADLE_USER_HOME: gradleUserHome },
      });
      expect(result.exitCode, result.stderr.toString()).toBe(0);
      const installed = resolve(gradleUserHome ?? resolve(home, '.gradle'), 'init.d/garcon-android.gradle');
      expect(await readFile(installed, 'utf8')).toBe(expected);
    }
  });
});

test('launcher screenshot checks distinguish uncovered safe areas from clipped controls', () => {
  const width = 100;
  const height = 200;
  const data = Buffer.alloc(width * height * 4, Buffer.from([20, 23, 25, 255]));
  const rectangle = (top, bottom, left, right, color) => {
    const pixel = Buffer.from(color);
    for (let y = top; y < bottom; y++) data.fill(pixel, (y * width + left) * 4, (y * width + right) * 4);
  };
  rectangle(20, 40, 10, 90, [32, 38, 42, 255]);
  rectangle(60, 80, 10, 90, [32, 38, 42, 255]);
  rectangle(100, 120, 10, 90, [9, 107, 75, 255]);
  const screen = () => ({ width, height, data: Buffer.from(data) });
  expect(() => checkScreen(screen())).not.toThrow();
  rectangle(180, 190, 0, width, [255, 255, 255, 255]);
  expect(() => checkScreen(screen())).toThrow('Uncovered safe area');
  rectangle(180, 190, 0, width, [20, 23, 25, 255]);
  for (const [left, rightInset] of [[0, 10], [10, 0], [1, 3], [3, 1], [2, 7], [7, 2]]) {
    rectangle(100, 120, 0, width, [20, 23, 25, 255]);
    rectangle(100, 120, left, width - rightInset, [9, 107, 75, 255]);
    expect(() => checkScreen(screen())).toThrow('Clipped control');
  }
  rectangle(100, 120, 0, width, [20, 23, 25, 255]);
  rectangle(100, 120, 2, width - 6, [9, 107, 75, 255]);
  expect(() => checkScreen(screen())).not.toThrow();
});

test('mobile safety and artifact gates precede uploads without signing secrets', () => {
  for (const job of Object.values(workflow.jobs).filter(job => job !== workflow.jobs['ios-device'])) {
    const steps = job.steps;
    const upload = steps.findIndex(step => step.uses === 'actions/upload-artifact@v4');
    const validate = steps.findIndex(step => step.run?.includes('distribution preview'));
    expect(validate).toBeGreaterThan(-1);
    expect(validate).toBeLessThan(upload);
  }
  const android = workflow.jobs.android.steps;
  const smoke = android.find(step => step.name === 'Android navigation guard and lifecycle regressions').with.script;
  for (const gate of ['connectedUniversalDebugAndroidTest', 'zipalign -P 16', 'apksigner sign', 'adb shell pidof', 'UnsatisfiedLinkError']) {
    expect(smoke).toContain(gate);
  }
  expect(android.find(step => step.name === 'Upload debug APK').with.name).toBe('native-android-debug');
  expect(android.find(step => step.name === 'Prepare tracked Android safety tests').run).toContain('test:android:prepare');
  expect(workflow.jobs.ios.steps.find(step => step.name === 'Launch and relaunch in an isolated simulator').run).toContain('test:ios-launch');
});
