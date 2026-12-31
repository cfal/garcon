import { expect, test } from 'bun:test';
import { mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { homedir } from 'node:os';
import { resolve } from 'node:path';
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
