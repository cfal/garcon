import { expect, test } from 'bun:test';
import { mkdirSync, mkdtempSync, readFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { resolve } from 'node:path';

const read = path => readFileSync(new URL(path, import.meta.url), 'utf8');
const workflow = Bun.YAML.parse(read('../../.github/workflows/native-app.yml'));

const previewJobs = Object.entries(workflow.jobs)
  .filter(([id]) => !['ios-device', 'ios-upgrade'].includes(id))
  .map(([, job]) => job);

test('iOS simulator jobs use macOS 15 and device archives use Xcode 27 without Rust', () => {
  for (const id of ['ios', 'ios-upgrade']) {
    const job = workflow.jobs[id];
    expect(job['runs-on']).toBe('macos-15');
    expect(job['timeout-minutes']).toBe(90);
    expect(job.steps.some(step => step.name === 'Select newest installed Xcode 27')).toBe(false);
  }
  expect(JSON.stringify(workflow.jobs.ios)).not.toMatch(/rust-cache|rust-toolchain|tauri ios|bun run build/);
  const device = workflow.jobs['ios-device'];
  expect(device['runs-on']).toBe('xcode-27');
  expect(device.steps.some(step => step.name === 'Select newest installed Xcode 27')).toBe(true);
  const launchDiagnostics = workflow.jobs.ios.steps.find(step => step.with?.name === 'native-ios-launch');
  expect(launchDiagnostics['if']).toBe('always()');
  expect(launchDiagnostics.with.path).toContain('native/artifacts/*.xcresult');
  expect(workflow.jobs.ios.steps.some(step => step.with?.name === 'garcon-native-ios-simulator')).toBe(true);
  const { steps } = workflow.jobs['ios-upgrade'];
  const build = steps.findIndex(step => step.run?.includes('tauri ios build'));
  const smokeUpgrade = steps.findIndex(step => step.run === 'bun scripts/smoke-ios-upgrade.js');
  expect(steps[build].run).toContain('cd "$RUNNER_TEMP/$source/native"');
  for (const [id, commit] of [['baseline', '159aefc988'], ['legacy', '2f7c8628e1']]) {
    const restore = steps.findIndex(step => step.id === id);
    expect(steps[restore].uses).toBe('actions/cache/restore@v4');
    expect(steps[restore].with.key).toBe('ios-tauri-baseline-' + commit);
    expect(steps.find(step => step.with?.path === id).with['persist-credentials']).toBe(false);
    expect(restore).toBeLessThan(build);
    const save = steps.findIndex(step => step.uses === 'actions/cache/save@v4' && step.with.path === steps[restore].with.path);
    expect(save).toBeGreaterThan(build);
    expect(save).toBeLessThan(smokeUpgrade);
    expect(steps[save].if).toBe("steps." + id + ".outputs.cache-hit != 'true'");
  }
});

test('iOS simulator smoke is gated on the archive and precedes validation and upload', () => {
  const { steps } = workflow.jobs.ios;
  const index = name => steps.findIndex(step => step.name === name);
  expect(index('Archive simulator app')).toBeLessThan(index('Run Swift and launcher tests in isolated simulators'));
  expect(index('Run Swift and launcher tests in isolated simulators')).toBeLessThan(index('Validate simulator archive'));
  expect(index('Validate simulator archive')).toBeLessThan(index('Upload simulator app'));
  const smoke = steps[index('Run Swift and launcher tests in isolated simulators')];
  expect(smoke.if).toBeUndefined();
  expect(smoke['timeout-minutes']).toBe(45);
  expect(smoke['continue-on-error']).toBeUndefined();
  for (const name of ['Validate simulator archive', 'Upload simulator app']) {
    const step = steps[index(name)];
    expect(step.if).toBeUndefined();
    expect(step['continue-on-error']).toBeUndefined();
  }
  expect(workflow.jobs.ios['continue-on-error']).toBeUndefined();
  expect(steps[index('Upload simulator app')].with['if-no-files-found']).toBe('error');
});

test('Android verifies both formats and exercises debug and minified hosts before upload', () => {
  const job = workflow.jobs.android;
  expect(job['runs-on']).toBe('ubuntu-24.04');
  expect(JSON.stringify(job)).not.toMatch(/rust|cargo|ndk|tauri|bun run build/i);
  const steps = job.steps.map(step => step.run ?? step.with?.script ?? '');
  const buildIndex = steps.findIndex(step => step.includes(':app:testDebugUnitTest'));
  const build = steps[buildIndex];
  let previous = -1;
  for (const task of [':app:testDebugUnitTest', ':app:lintRelease', ':app:assembleRelease', ':app:bundleRelease',
    ':app:assembleDebug', ':app:assembleDebugAndroidTest']) {
    const index = build.indexOf(task);
    expect(index, task).toBeGreaterThan(previous);
    previous = index;
  }
  expect(build.split(':app:')).toHaveLength(7);
  const verify = steps.findIndex(step => step === 'bun scripts/verify-android-release.ts');
  const emulator = job.steps.findIndex(step => step.uses === 'reactivecircus/android-emulator-runner@v2');
  expect(buildIndex).toBeGreaterThan(steps.findIndex(step => step.includes('platforms;android-37.0')));
  expect(verify).toBeGreaterThan(buildIndex);
  expect(emulator).toBeGreaterThan(verify);
  const device = job.steps[emulator].with.script;
  expect(device.indexOf(':app:connectedDebugAndroidTest')).toBeGreaterThan(-1);
  expect(device.indexOf('bun scripts/android-r8-smoke.ts')).toBeGreaterThan(device.indexOf(':app:connectedDebugAndroidTest'));
  expect(steps.some(step => step.includes('distribution preview android'))).toBe(false);
  expect(steps.some(step => step.includes('bun install'))).toBe(false);
  expect(job.steps.find(step => step.name === 'Upload debug APK').with.path).toBe('native/android/app/build/outputs/apk/debug/*.apk');
});

test('Linux desktop CI lints the native host after building launcher assets', () => {
  const { steps } = workflow.jobs.desktop;
  const launcher = steps.findIndex(step => step.name === 'Build launcher and icons');
  expect(launcher).toBeGreaterThanOrEqual(0);
  expect(steps[launcher + 1]).toMatchObject({
    name: 'Lint the desktop native host',
    run: 'cargo clippy --manifest-path src-tauri/Cargo.toml --locked --all-targets -- -D warnings',
  });
  expect(steps[launcher + 1].if).toBeUndefined();
  const packages = steps.findIndex(step => step.name === 'Build native packages');
  expect(packages).toBeGreaterThan(launcher);
  const check = steps[packages + 1];
  expect(check.if).toBe("runner.os == 'macOS'");
  expect(check.run).toContain('plutil -extract NSAppTransportSecurity.NSAllowsArbitraryLoadsInWebContent raw');
  expect(check.run).toContain('= true');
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
  const ios = workflow.jobs.ios.steps.find(step => step.name === 'Build unsigned simulator app');
  expect(ios.run).toContain('ios/build/App');
  expect(ios.run).toContain('CODE_SIGNING_ALLOWED=NO');
  expect(read('../../.github/workflows/native-app.yml')).not.toContain('secrets.');
  const device = workflow.jobs['ios-device'];
  expect(device.env).toBeUndefined();
  const selectXcode = device.steps.find(step => step.name === 'Select newest installed Xcode 27');
  if (process.platform !== 'win32') {
    const apps = mkdtempSync(resolve(tmpdir(), 'garcon-xcode-select-'));
    try {
      const envFile = resolve(apps, 'github.env');
      const select = () => Bun.spawnSync(['bash', '-c', `
find() { shift; command find "$APPS" "$@"; }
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
        expect(check.stdout.toString()).toBe('');
        expect(readFileSync(envFile, 'utf8').trim()).toBe('DEVELOPER_DIR=' + expected);
      }
    } finally {
      rmSync(apps, { recursive: true });
    }
  }
  expect(device.steps.at(-1).run).toBe('bun native/scripts/ios-simulator.js');
  expect(device.steps.at(-2).run).toBe('bun native/scripts/ios-device.ts');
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
  for (const job of previewJobs.filter(job => job !== workflow.jobs.android)) {
    const steps = job.steps;
    const upload = steps.findIndex(step => step.uses === 'actions/upload-artifact@v4');
    const validate = steps.findIndex(step => step.run?.includes('distribution preview'));
    expect(validate).toBeGreaterThan(-1);
    expect(validate).toBeLessThan(upload);
  }
  const android = workflow.jobs.android.steps;
  expect(android.find(step => step.name === 'Upload debug APK').with.name).toBe('native-android-debug');
  expect(android.find(step => step.if === 'always()').with.name).toBe('native-android-safety');
  expect(workflow.jobs.ios.steps.find(step => step.name === 'Run Swift and launcher tests in isolated simulators').run).toContain('test:ios-launch');
});

test('pull requests keep one recording per platform without risking the smoke tests', () => {
  for (const [job, platforms] of Object.entries({ desktop: ['Linux'], android: ['Android'], ios: ['iPhone', 'iPad'] })) {
    const { steps } = workflow.jobs[job];
    const smoke = steps.findIndex(step => step.env?.GARCON_NATIVE_RECORD_DIR?.includes("github.event_name == 'pull_request'"));
    expect(steps[smoke].run ?? steps[smoke].with.script).toMatch(/smoke-x11|test:ios-launch|android-r8-smoke/);
    const uploads = steps.filter(step => step['continue-on-error']);
    expect(uploads.map(step => step.name)).toEqual(platforms.map(platform => `Upload ${platform} recording`));
    for (const [index, { if: condition, with: options }] of uploads.entries()) {
      expect(condition).toStartWith('always()');
      expect(options.path).toBe('${{ runner.temp }}/native-clips/native-' + platforms[index].toLowerCase() + '-*.mp4');
      expect(options.archive).toBe(false);
    }
  }
});
