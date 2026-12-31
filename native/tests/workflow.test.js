import { expect, test } from 'bun:test';
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { resolve } from 'node:path';

const read = path => readFileSync(new URL(path, import.meta.url), 'utf8');
const workflow = Bun.YAML.parse(read('../../.github/workflows/native-app.yml'));

const previewJobs = Object.entries(workflow.jobs)
  .filter(([id]) => !['ios-device', 'ios-upgrade', 'android-kotlin'].includes(id))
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
  const smoke = read('../scripts/smoke-ios.js');
  expect(smoke).toContain('xcodebuild');
  expect(smoke).toContain('ios/build/Tests');
  expect(smoke).toContain('`ios-swift-${family}.xcresult`');
  expect(smoke).toContain('`ios-${family}.xcresult`');
  expect(smoke).toContain("await simctl('uninstall'");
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
  expect(smoke.if).toBe("${{ !cancelled() && steps.archive.outcome == 'success' }}");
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
  expect(device.steps.at(-1).run).toBe('bun native/scripts/ios-device.ts');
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
  expect(workflow.jobs.ios.steps.find(step => step.name === 'Run Swift and launcher tests in isolated simulators').run).toContain('test:ios-launch');
});
