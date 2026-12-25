import { afterEach, expect, test } from 'bun:test';
import { existsSync } from 'node:fs';
import { mkdir, mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';

import { packageBundles, removeTemporaryDmgs, runCommand } from '../scripts/bundle.js';

const NATIVE_ROOT = resolve(import.meta.dir, '..');
const TARGET = 'aarch64-apple-darwin';
const BUNDLES = 'app,dmg';
const CARGO_DIR = '/synthetic/cargo-target';
const MACOS_BUNDLE_DIR = resolve(CARGO_DIR, TARGET, 'release/bundle/macos');
const BUILD_ARGS = ['build', '--ci', '--no-sign', '--target', TARGET, '--bundles', BUNDLES, '--', '--locked'];
const BUNDLE_ARGS = ['bundle', '--ci', '--no-sign', '--target', TARGET, '--bundles', BUNDLES];

const temporaryDirs = [];

afterEach(async () => {
  await Promise.all(temporaryDirs.splice(0).map(dir => rm(dir, { recursive: true, force: true })));
});

async function temporaryDir() {
  const dir = await mkdtemp(join(tmpdir(), 'native-bundle-test-'));
  temporaryDirs.push(dir);
  return dir;
}

function busyOutput(target = TARGET) {
  const script = `/synthetic/src-tauri/target/${target}/release/bundle/dmg/bundle_dmg.sh`;
  return [
    '\x1b[1m     Running\x1b[0m bundle_dmg.sh',
    `\x1b[31mfailed to bundle project: error running bundle_dmg.sh\x1b[0m: \`failed to run ${script}: hdiutil: create failed - \x1b[1mResource busy\x1b[0m\``,
    `       Error failed to bundle project: error running bundle_dmg.sh: \`failed to run ${script}: hdiutil: create failed - Resource busy\``,
  ].join('\r\n');
}

const DIFFERENT_DMG_FAILURE = `failed to bundle project: error running bundle_dmg.sh: \`failed to run /synthetic/bundle_dmg.sh: hdiutil: create failed - Operation not permitted\``;

function harness(results) {
  const calls = [];
  const captures = [];
  const waits = [];
  const cleans = [];
  const events = [];
  const remaining = [...results];
  return {
    calls,
    captures,
    waits,
    cleans,
    events,
    run: async (args, runOptions) => {
      calls.push(args);
      captures.push(runOptions?.capture);
      events.push(args[0]);
      if (remaining.length === 0) throw new Error(`unexpected extra command: ${args.join(' ')}`);
      const next = remaining.shift();
      return typeof next === 'function' ? next(args) : next;
    },
    wait: async ms => {
      waits.push(ms);
      events.push('wait');
    },
    clean: async dir => {
      cleans.push(dir);
      events.push('clean');
    },
  };
}

function options(h, overrides = {}) {
  return {
    target: TARGET,
    bundles: BUNDLES,
    platform: 'darwin',
    cargoTargetDir: CARGO_DIR,
    run: h.run,
    wait: h.wait,
    clean: h.clean,
    ...overrides,
  };
}

test('success at once runs only tauri build with cargo --locked', async () => {
  const h = harness([{ code: 0, output: busyOutput() }]);
  const code = await packageBundles(options(h));
  expect(code).toBe(0);
  expect(h.calls).toEqual([BUILD_ARGS]);
  expect(h.waits).toEqual([]);
  expect(h.cleans).toEqual([]);
  expect(h.events).toEqual(['build']);
});

test('busy, then success repeats only tauri bundle after a wait and cleanup', async () => {
  const h = harness([{ code: 11, output: busyOutput() }, { code: 0, output: 'bundled' }]);
  const code = await packageBundles(options(h));
  expect(code).toBe(0);
  expect(h.calls).toEqual([BUILD_ARGS, BUNDLE_ARGS]);
  expect(h.waits.length).toBe(1);
  expect(h.waits[0]).toBeGreaterThan(0);
  expect(h.waits[0]).toBeLessThanOrEqual(30000);
  expect(h.cleans).toEqual([MACOS_BUNDLE_DIR]);
  expect(h.events).toEqual(['build', 'wait', 'clean', 'bundle']);
});

test('busy twice, then success runs one build and two bundles', async () => {
  const h = harness([
    { code: 11, output: busyOutput() },
    { code: 12, output: busyOutput() },
    { code: 0, output: 'bundled' },
  ]);
  const code = await packageBundles(options(h));
  expect(code).toBe(0);
  expect(h.calls).toEqual([BUILD_ARGS, BUNDLE_ARGS, BUNDLE_ARGS]);
  expect(h.waits.length).toBe(2);
  expect(h.cleans).toEqual([MACOS_BUNDLE_DIR, MACOS_BUNDLE_DIR]);
  expect(h.events).toEqual(['build', 'wait', 'clean', 'bundle', 'wait', 'clean', 'bundle']);
});

test('busy three times fails with the last exit code after at most two bundle repeats', async () => {
  const h = harness([
    { code: 21, output: busyOutput() },
    { code: 22, output: busyOutput() },
    { code: 23, output: busyOutput() },
  ]);
  const code = await packageBundles(options(h));
  expect(code).toBe(23);
  expect(h.calls).toEqual([BUILD_ARGS, BUNDLE_ARGS, BUNDLE_ARGS]);
  expect(h.waits.length).toBe(2);
  expect(h.cleans).toEqual([MACOS_BUNDLE_DIR, MACOS_BUNDLE_DIR]);
});

test('a different error ends the step at once without repeating', async () => {
  const h = harness([{ code: 42, output: DIFFERENT_DMG_FAILURE }]);
  const code = await packageBundles(options(h));
  expect(code).toBe(42);
  expect(h.calls).toEqual([BUILD_ARGS]);
  expect(h.waits).toEqual([]);
  expect(h.cleans).toEqual([]);
});

test('busy then a different error ends at once after the first repeat', async () => {
  const h = harness([
    { code: 11, output: busyOutput() },
    { code: 43, output: DIFFERENT_DMG_FAILURE },
  ]);
  const code = await packageBundles(options(h));
  expect(code).toBe(43);
  expect(h.calls).toEqual([BUILD_ARGS, BUNDLE_ARGS]);
  expect(h.waits.length).toBe(1);
  expect(h.cleans).toEqual([MACOS_BUNDLE_DIR]);
  expect(h.events).toEqual(['build', 'wait', 'clean', 'bundle']);
});

test('never repeats on non-macOS platforms or when dmg is not a bundle token', async () => {
  for (const [platform, bundles] of [
    ['linux', 'deb,appimage'],
    ['win32', 'nsis'],
    ['linux', 'app,dmg'],
    ['darwin', 'app'],
    ['darwin', 'not-dmg'],
  ]) {
    const h = harness([{ code: 9, output: busyOutput() }]);
    const code = await packageBundles(options(h, { platform, bundles }));
    expect(code, `${platform} ${bundles}`).toBe(9);
    expect(h.calls).toEqual([['build', '--ci', '--no-sign', '--target', TARGET, '--bundles', bundles, '--', '--locked']]);
    expect(h.waits).toEqual([]);
    expect(h.cleans).toEqual([]);
  }
});

test('bare hdiutil busy text without the bundle_dmg.sh failure line does not repeat', async () => {
  const h = harness([{ code: 7, output: 'hdiutil: create failed - Resource busy\n' }]);
  expect(await packageBundles(options(h))).toBe(7);
  expect(h.calls).toEqual([BUILD_ARGS]);
});

test('matches busy only in the output of the attempt that just failed', async () => {
  const h = harness([
    { code: 11, output: busyOutput() },
    { code: 12, output: `previous line mentioned Resource busy\ndifferent failure now\n` },
  ]);
  expect(await packageBundles(options(h))).toBe(12);
  expect(h.calls).toEqual([BUILD_ARGS, BUNDLE_ARGS]);
});

test('default cleanup deletes leftover rw.*.dmg files in bundle/macos before the repeat', async () => {
  const root = await temporaryDir();
  const macosDir = join(root, TARGET, 'release', 'bundle', 'macos');
  await mkdir(macosDir, { recursive: true });
  const stale = join(macosDir, 'rw.1234.Garcon.dmg');
  const keep = join(macosDir, 'Garcon.dmg');
  await writeFile(stale, 'stale image');
  await writeFile(keep, 'keep');

  const h = harness([{ code: 11, output: busyOutput() }, { code: 0, output: 'bundled' }]);
  const run = async (args, runOptions) => {
    if (args[0] === 'bundle') {
      expect(existsSync(stale)).toBe(false);
      expect(existsSync(keep)).toBe(true);
    }
    return h.run(args, runOptions);
  };
  const code = await packageBundles(options(h, { run, clean: undefined, cargoTargetDir: root }));
  expect(code).toBe(0);
  expect(existsSync(stale)).toBe(false);
  expect(existsSync(keep)).toBe(true);
});

test('removeTemporaryDmgs removes only rw.*.dmg regular files and tolerates a missing directory', async () => {
  const dir = await temporaryDir();
  for (const name of ['rw.1.Garcon.dmg', 'rw.2.test.dmg', 'Garcon.dmg', 'other.txt']) {
    await writeFile(join(dir, name), name);
  }
  await mkdir(join(dir, 'rw.3.folder.dmg'));
  await removeTemporaryDmgs(dir);
  for (const gone of ['rw.1.Garcon.dmg', 'rw.2.test.dmg']) expect(existsSync(join(dir, gone))).toBe(false);
  for (const kept of ['Garcon.dmg', 'other.txt', 'rw.3.folder.dmg']) expect(existsSync(join(dir, kept))).toBe(true);
  await expect(removeTemporaryDmgs(join(dir, 'missing'))).resolves.toBeUndefined();
});

test('empty cargoTargetDir and empty CARGO_TARGET_DIR fall back to src-tauri/target', async () => {
  const previous = process.env.CARGO_TARGET_DIR;
  try {
    process.env.CARGO_TARGET_DIR = '';
    const h = harness([{ code: 11, output: busyOutput() }, { code: 0, output: 'bundled' }]);
    expect(await packageBundles(options(h, { cargoTargetDir: '' }))).toBe(0);
    const expected = resolve(NATIVE_ROOT, 'src-tauri/target', TARGET, 'release', 'bundle', 'macos');
    expect(h.cleans).toEqual([expected]);

    const envDir = '/synthetic/env-target';
    process.env.CARGO_TARGET_DIR = envDir;
    const h2 = harness([{ code: 11, output: busyOutput() }, { code: 0, output: 'bundled' }]);
    expect(await packageBundles(options(h2, { cargoTargetDir: '' }))).toBe(0);
    expect(h2.cleans).toEqual([resolve(envDir, TARGET, 'release', 'bundle', 'macos')]);
  } finally {
    if (previous === undefined) delete process.env.CARGO_TARGET_DIR;
    else process.env.CARGO_TARGET_DIR = previous;
  }
});

function fakeChild() {
  let outController;
  let exitedResolve;
  let exitedDone = false;
  const stdout = new ReadableStream({ start(c) { outController = c; } });
  const stderr = new ReadableStream({ start(c) { c.close(); } });
  const exited = new Promise(r => {
    exitedResolve = code => { exitedDone = true; r(code); };
  });
  return {
    stdout,
    stderr,
    exited,
    get exitedDone() { return exitedDone; },
    push(text) { outController.enqueue(Buffer.from(text)); },
    finish(code) { outController.close(); exitedResolve(code); },
  };
}

test('packageBundles requests captured output only when repeats are possible', async () => {
  const mac = harness([{ code: 0, output: 'ok' }]);
  await packageBundles(options(mac));
  expect(mac.captures).toEqual([true]);

  const linux = harness([{ code: 0, output: '' }]);
  await packageBundles(options(linux, { platform: 'linux', bundles: 'deb,appimage' }));
  expect(linux.captures).toEqual([false]);

  const appOnly = harness([{ code: 0, output: '' }]);
  await packageBundles(options(appOnly, { bundles: 'app' }));
  expect(appOnly.captures).toEqual([false]);
});

test('runCommand uses inherited stdio untouched when capture is false', async () => {
  const seenOptions = [];
  const writes = [];
  const child = { exited: Promise.resolve(7) };
  const result = await runCommand(['build', '--ci'], {
    capture: false,
    spawn: (_command, opts) => { seenOptions.push(opts); return child; },
    writeOut: () => { writes.push('out'); },
    writeErr: () => { writes.push('err'); },
  });
  expect(seenOptions).toEqual([{ cwd: NATIVE_ROOT, stdout: 'inherit', stderr: 'inherit' }]);
  expect(writes).toEqual([]);
  expect(result).toEqual({ code: 7, output: '' });
});

test('runCommand captures and forwards child output live before the process exits when capture is true', async () => {
  const child = fakeChild();
  const seenOptions = [];
  const live = [];
  let firstWrite;
  const wrote = new Promise(r => { firstWrite = r; });
  const promise = runCommand(['build', '--ci'], {
    capture: true,
    spawn: (_command, opts) => { seenOptions.push(opts); return child; },
    writeOut: bytes => { live.push(bytes.toString()); firstWrite(); },
    writeErr: () => {},
  });
  child.push('live progress line');
  await wrote;
  expect(live.join('')).toBe('live progress line');
  expect(child.exitedDone).toBe(false);
  expect(seenOptions[0].stdout).toBe('pipe');
  expect(seenOptions[0].stderr).toBe('pipe');
  child.finish(0);
  const result = await promise;
  expect(child.exitedDone).toBe(true);
  expect(result.code).toBe(0);
  expect(result.output).toContain('live progress line');
});

test('Build native packages workflow step runs the bundle script for every desktop target', async () => {
  const workflow = Bun.YAML.parse(await Bun.file(resolve(import.meta.dir, '../../.github/workflows/native-app.yml')).text());
  const step = workflow.jobs.desktop.steps.find(s => s.name === 'Build native packages');
  expect(step.run).toBe("bun scripts/bundle.js '${{ matrix.target }}' '${{ matrix.bundles }}'");
  expect(step.if).toBeUndefined();
  expect(step['continue-on-error']).toBeUndefined();
});
