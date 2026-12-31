import { expect, test } from 'bun:test';
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { resolve } from 'node:path';

const read = path => readFileSync(new URL(path, import.meta.url), 'utf8');
const workflow = Bun.YAML.parse(read('../../.github/workflows/native-app.yml'));

const previewJobs = Object.entries(workflow.jobs)
  .filter(([id]) => !['ios-device', 'ios-upgrade', 'android-kotlin'].includes(id))
  .map(([, job]) => job);

test('Swift simulator and device gates run on Xcode 27 without Rust', () => {
  for (const id of ['ios', 'ios-device']) {
    const job = workflow.jobs[id];
    expect(job['runs-on']).toBe('xcode-27');
    expect(JSON.stringify(job)).not.toMatch(/rust-cache|rust-toolchain|tauri ios|bun run build/);
    expect(job.steps.some(step => step.name === 'Select newest installed Xcode 27')).toBe(true);
  }
  const suite = workflow.jobs.ios.steps.find(step => step.env?.FAMILIES);
  expect(suite.env.FAMILIES).toBe('iPhone iPad');
  expect(suite.run).toContain('xcodebuild test');
  expect(suite.run).toContain('ios/build/Tests');
  expect(suite.run).toContain('max_by(.version)');
  expect(suite.run).toContain('Missing ');
  expect(workflow.jobs.ios['timeout-minutes']).toBe(90);
  expect(workflow.jobs['ios-upgrade']['timeout-minutes']).toBe(90);
  expect(suite.run).toContain('-resultBundlePath "artifacts/ios-swift-${family}.xcresult"');
  expect(suite.run).not.toContain('artifacts/ios-${family}.xcresult');
  expect(read('../scripts/smoke-ios.js')).toContain('`ios-${family}.xcresult`');
  const launchDiagnostics = workflow.jobs.ios.steps.find(step => step.with?.name === 'native-ios-launch');
  expect(launchDiagnostics['if']).toBe('always()');
  expect(launchDiagnostics.with.path).toContain('native/artifacts/*.xcresult');
  expect(workflow.jobs.ios.steps.some(step => step.with?.name === 'garcon-native-ios-simulator')).toBe(true);
  const { steps } = workflow.jobs['ios-upgrade'];
  const build = steps.findIndex(step => step.run?.includes('tauri ios build'));
  const smoke = steps.findIndex(step => step.run === 'bun scripts/smoke-ios-upgrade.js');
  expect(steps[build].run).toContain('cd "$RUNNER_TEMP/$source/native"');
  for (const [id, commit] of [['baseline', '159aefc988'], ['legacy', '2f7c8628e1']]) {
    const restore = steps.findIndex(step => step.id === id);
    expect(steps[restore].uses).toBe('actions/cache/restore@v4');
    expect(steps[restore].with.key).toBe('ios-tauri-baseline-' + commit);
    expect(steps.find(step => step.with?.path === id).with['persist-credentials']).toBe(false);
    expect(restore).toBeLessThan(build);
    const save = steps.findIndex(step => step.uses === 'actions/cache/save@v4' && step.with.path === steps[restore].with.path);
    expect(save).toBeGreaterThan(build);
    expect(save).toBeLessThan(smoke);
    expect(steps[save].if).toBe("steps." + id + ".outputs.cache-hit != 'true'");
  }
});

test('iOS Swift tests shut down each simulator and only smoke runs after a failed Swift test', () => {
  const job = workflow.jobs.ios;
  const { steps } = job;
  const archive = steps.find(step => step.name === 'Archive simulator app');
  expect(archive.id).toBe('archive');
  const suite = steps.find(step => step.name === 'Run Swift tests on iPhone and iPad');
  const names = [
    'Launch and relaunch in an isolated simulator',
    'Validate simulator archive',
    'Upload simulator app',
  ];
  const index = name => steps.findIndex(step => step.name === name);
  expect(index('Archive simulator app')).toBeLessThan(index(suite.name));
  expect(index(suite.name)).toBeLessThan(index(names[0]));
  expect(index(names[0])).toBeLessThan(index(names[1]));
  expect(index(names[1])).toBeLessThan(index(names[2]));
  const smoke = steps[index(names[0])];
  expect(smoke.if).toBe("${{ !cancelled() && steps.archive.outcome == 'success' }}");
  expect(smoke['continue-on-error']).toBeUndefined();
  for (const name of [names[1], names[2]]) {
    const step = steps[index(name)];
    expect(step.if).toBeUndefined();
    expect(step['continue-on-error']).toBeUndefined();
  }
  expect(suite['timeout-minutes']).toBe(45);
  expect(suite['if']).toBeUndefined();
  expect(suite['continue-on-error']).toBeUndefined();
  expect(job['continue-on-error']).toBeUndefined();
  expect(suite.run.trimEnd().endsWith('exit "$status"')).toBe(true);
  expect(steps[index('Upload simulator app')].with['if-no-files-found']).toBe('error');
});

test.skipIf(process.platform === 'win32')('iOS Swift test run shuts down iPhone before iPad and ignores shutdown failures', () => {
  const suite = workflow.jobs.ios.steps.find(step => step.name === 'Run Swift tests on iPhone and iPad');
  const cwd = mkdtempSync(resolve(tmpdir(), 'garcon-ios-workflow-'));
  try {
    const bin = resolve(cwd, 'bin');
    mkdirSync(bin);
    writeFileSync(resolve(bin, 'xcrun'), `#!/usr/bin/env bash
if [[ "$2" == list ]]; then
  printf '%s\\n' '{"devices":{"com.apple.CoreSimulator.SimRuntime.iOS-27-0":[{"udid":"udid-phone","name":"iPhone 17"},{"udid":"udid-pad","name":"iPad Pro"}]}}'
  exit 0
fi
if [[ "$2" == shutdown ]]; then
  printf 'shutdown:%s\\n' "$3" >> "$CALL_LOG"
  if [[ "\${FAIL_SHUTDOWN:-}" == 1 ]]; then exit 1; fi
  exit 0
fi
exit 0
`, { mode: 0o755 });
    writeFileSync(resolve(bin, 'xcodebuild'), `#!/usr/bin/env bash
if [[ "$*" == *id=udid-phone* ]]; then
  printf 'test:udid-phone\\n' >> "$CALL_LOG"
  if [[ "\${FAIL_FAMILY:-}" == phone ]]; then exit 1; fi
  exit 0
fi
if [[ "$*" == *id=udid-pad* ]]; then
  printf 'test:udid-pad\\n' >> "$CALL_LOG"
  exit 0
fi
exit 0
`, { mode: 0o755 });
    const run = patch => {
      const log = resolve(cwd, 'calls.log');
      writeFileSync(log, '');
      const result = Bun.spawnSync(['bash', '-c', suite.run], {
        cwd,
        timeout: 15_000,
        env: { ...process.env, PATH: bin + ':/usr/bin:/bin', TMPDIR: cwd, CALL_LOG: log, FAMILIES: suite.env.FAMILIES, ...patch },
      });
      return {
        code: result.exitCode,
        output: result.stdout.toString() + result.stderr.toString(),
        calls: readFileSync(log, 'utf8').trim().split('\n'),
      };
    };
    const ok = run({ FAIL_SHUTDOWN: '1' });
    expect(ok.code, ok.output).toBe(0);
    expect(ok.calls).toEqual(['test:udid-phone', 'shutdown:udid-phone', 'test:udid-pad', 'shutdown:udid-pad']);
    const failed = run({ FAIL_FAMILY: 'phone', FAIL_SHUTDOWN: '1' });
    expect(failed.code, failed.output).toBe(1);
    expect(failed.calls).toEqual(['test:udid-phone', 'shutdown:udid-phone', 'test:udid-pad', 'shutdown:udid-pad']);
  } finally {
    rmSync(cwd, { recursive: true, force: true });
  }
});

test('standalone Android validates Kotlin and both release formats without native tooling or uploads', () => {
  const job = workflow.jobs['android-kotlin'];
  expect(job['runs-on']).toBe('ubuntu-24.04');
  expect(job['continue-on-error']).toBeUndefined();
  expect(job.steps.at(-1).run).toBe('native/android/gradlew -p native/android --no-daemon :app:testDebugUnitTest :app:lintRelease :app:assembleRelease :app:bundleRelease');
  expect(JSON.stringify(job)).not.toMatch(/rust|cargo|ndk|tauri|upload-artifact/i);
});

test('Linux desktop CI lints the native host after building launcher assets', () => {
  const { steps } = workflow.jobs.desktop;
  const launcher = steps.findIndex(step => step.name === 'Build launcher and icons');
  expect(launcher).toBeGreaterThanOrEqual(0);
  expect(steps[launcher + 1]).toMatchObject({
    if: "runner.os == 'Linux'",
    'working-directory': '.',
    run: 'cargo clippy --locked --manifest-path native/src-tauri/Cargo.toml --all-targets -- -D warnings',
  });
});

test('CI builds all five platform families without distribution secrets', () => {
  const desktop = workflow.jobs.desktop.strategy.matrix.include;
  expect(desktop.map(row => row.target)).toEqual([
    'x86_64-unknown-linux-gnu', 'x86_64-pc-windows-msvc',
    'aarch64-apple-darwin', 'x86_64-apple-darwin',
  ]);
  expect(desktop.filter(row => row.target.endsWith('-apple-darwin')).map(row => row.runner)).toEqual(['macos-15', 'macos-15-intel']);
  expect(workflow.permissions).toEqual({ contents: 'read' });
  for (const trigger of [workflow.on.push, workflow.on.pull_request]) {
    expect(trigger.paths).toContain('web/src/app.html');
    expect(trigger.paths).toContain('web/src/lib/native/**');
    expect(trigger.paths).toContain('contract/ws-auth.ts');
    expect(trigger.paths).toContain('bunfig.toml');
    expect(trigger.paths).not.toContain('codemagic.yaml');
    expect(trigger.paths).toContain('docs/brand/garcon-jade.svg');
  }
  const android = workflow.jobs.android.steps.find(step => step.name === 'Build Android APK');
  const androidSetup = workflow.jobs.android.steps.find(step => step.uses === 'android-actions/setup-android@v3');
  expect(androidSetup.with.packages).toBe('platform-tools');
  const androidSdk = workflow.jobs.android.steps.find(step => step.name === 'Install pinned Android SDK and NDK');
  expect(androidSdk.run).toContain("'platforms;android-37.0'");
  expect(android.run).toContain('--debug --apk');
  expect(android.run).toContain('--target aarch64 --target x86_64');
  const ios = workflow.jobs.ios.steps.find(step => step.name === 'Build unsigned simulator app');
  expect(ios.run).toContain('ios/build/App');
  expect(ios.run).toContain('CODE_SIGNING_ALLOWED=NO');
  expect(read('../../.github/workflows/native-app.yml')).not.toContain('secrets.');
  const device = workflow.jobs['ios-device'];
  expect(device['runs-on']).toBe('xcode-27');
  expect(device.env).toBeUndefined();
  const selectXcode = device.steps.find(step => step.name === 'Select newest installed Xcode 27');
  if (process.platform !== 'win32') {
    const apps = mkdtempSync(resolve(tmpdir(), 'garcon-xcode-select-'));
    try {
      const envFile = resolve(apps, 'github.env');
      const select = () => Bun.spawnSync(['bash', '-c', `
find() { shift; command find "$APPS" "$@"; }
sudo() { [[ "$1" == xcode-select && "$2" == -s && -d "$3" ]] && printf '%s' "$3"; }
${selectXcode.run}`], { env: { ...process.env, APPS: apps, GITHUB_ENV: envFile } });
      for (const name of ['27.3_beta', '27.3_RC', '27.3_Release_Candidate', '28']) {
        mkdirSync(resolve(apps, `Xcode_${name}.app/Contents/Developer`), { recursive: true });
      }
      const absent = select();
      expect(absent.exitCode).toBe(1);
      expect(absent.stderr.toString()).toContain('No Xcode 27 installation found');
      for (const names of [['27'], ['27.0', '27.1', '27.2']]) {
        for (const name of names) mkdirSync(resolve(apps, `Xcode_${name}.app/Contents/Developer`), { recursive: true });
        rmSync(envFile, { force: true });
        const check = select();
        const expected = resolve(apps, `Xcode_${names.at(-1)}.app/Contents/Developer`);
        expect(check.exitCode, check.stderr.toString()).toBe(0);
        expect(check.stdout.toString()).toBe(expected);
        expect(readFileSync(envFile, 'utf8').trim()).toBe('DEVELOPER_DIR=' + expected);
      }
    } finally {
      rmSync(apps, { recursive: true, force: true });
    }
  }
  expect(device.steps.at(-1).run).toBe('bun native/scripts/ios-device.ts');
  expect(device.steps.some(step => step.uses === 'Swatinem/rust-cache@v2')).toBe(false);
  expect(device.steps.some(step => step.run === 'bash native/scripts/ios-prepare.sh')).toBe(true);
  expect(JSON.stringify(device)).not.toContain('RELEASE_ENV="$GITHUB_ENV"');
  expect(JSON.stringify(device)).not.toMatch(/upload-artifact|signing|secrets\./);
  expect(device.steps.some(step => step.run?.includes('-archivePath native/ios/build/Garcon.xcarchive CODE_SIGNING_ALLOWED=NO'))).toBe(true);
  for (const job of previewJobs) {
    expect(job['continue-on-error']).toBeUndefined();
    const upload = job.steps.find(step => step.uses === 'actions/upload-artifact@v4');
    expect(upload.with['if-no-files-found']).toBe('error');
  }
});

test('mobile safety and artifact gates precede uploads without signing secrets', () => {
  for (const job of previewJobs) {
    const steps = job.steps;
    const upload = steps.findIndex(step => step.uses === 'actions/upload-artifact@v4');
    const validate = steps.findIndex(step => step.run?.includes('distribution preview'));
    expect(validate).toBeGreaterThan(-1);
    expect(validate).toBeLessThan(upload);
  }
  const android = workflow.jobs.android.steps;
  expect(android.find(step => step.name === 'Upload debug APK').with.name).toBe('native-android-debug');
  expect(android.find(step => step.name === 'Android fail-closed and callback-gap regressions').with.script).toContain('connectedUniversalDebugAndroidTest');
  expect(android.find(step => step.name === 'Prepare tracked Android safety tests').run).toContain('test:android:prepare');
  expect(workflow.jobs.ios.steps.find(step => step.name === 'Launch and relaunch in an isolated simulator').run).toContain('test:ios-launch');
});
